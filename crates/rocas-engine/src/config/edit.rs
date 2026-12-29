//! Changing `rocas.toml` for the user: only the keys that change are written
//! anew, so comments, order and layout stay.
//!
//! The scanner below knows just enough TOML to find where statements begin and
//! end. It does not have to be trusted: the result is parsed and compared with
//! what was asked for, and anything else is an error, never a damaged file.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use forgeconf::{ConfigNode, FileFormat, Table, Value};

/// The order in which the keys of a new rule are written; others follow.
const RULE_KEYS: [&str; 13] = [
    "name",
    "enabled",
    "folders",
    "patterns",
    "exclude",
    "kinds",
    "min_size",
    "max_size",
    "older_than",
    "newer_than",
    "actions",
    "destination",
    "on_conflict",
];

/// A rule as it shall be.
#[derive(Debug, Clone)]
pub struct RuleEdit {
    /// Which rule of the file it was, counted from 0; `None` for a new one.
    pub from: Option<usize>,
    pub table: Table,
}

/// What to change in the file.
#[derive(Debug, Default)]
pub struct Changes {
    /// Keys to set per section, such as `watcher`. A null removes the key.
    pub sections: Vec<(&'static str, Table)>,
    /// All rules in their new order; `None` leaves them alone.
    pub rules: Option<Vec<RuleEdit>>,
}

/// `text` with `changes` made. The error is a sentence for the user.
pub fn apply(text: &str, changes: &Changes) -> Result<String, String> {
    // Some Windows editors put this mark in front.
    if let Some(rest) = text.strip_prefix('\u{feff}') {
        return apply(rest, changes).map(|out| format!("\u{feff}{out}"));
    }
    let old = parse(text)?;
    let mut file = File::split(text);
    let mut wanted = old
        .as_table()
        .cloned()
        .unwrap_or_default();

    for (section, keys) in &changes.sections {
        let was = table_of(&old, section);
        let mut table = was.clone();
        for (key, value) in keys {
            if value.is_null() {
                table.remove(key);
            } else {
                table.insert(key.clone(), value.clone());
            }
        }
        if same_table(&was, &table) {
            continue;
        }
        file.section(section)
            .change(&was, &table);
        wanted.insert((*section).into(), ConfigNode::table(table));
    }

    if let Some(rules) = &changes.rules {
        let was = old
            .get("rules")
            .and_then(ConfigNode::as_array)
            .unwrap_or_default();
        file.set_rules(was, rules)?;
        let tables = rules
            .iter()
            .map(|rule| ConfigNode::table(rule.table.clone()))
            .collect();
        wanted.insert("rules".into(), ConfigNode::array(tables));
        if rules.is_empty() {
            wanted.remove("rules");
        }
    }

    let out = file.join();
    let result = parse(&out).map_err(|_| unsafe_edit())?;
    if !same(&result, &ConfigNode::table(wanted)) {
        return Err(unsafe_edit());
    }
    Ok(out)
}

fn unsafe_edit() -> String {
    "rocas.toml is written in a way that rocas cannot change without risk; edit it by hand".into()
}

/// The tree of a config file.
pub fn parse(text: &str) -> Result<ConfigNode, String> {
    forgeconf::parse_str(text, FileFormat::Toml).map_err(|error| error.to_string())
}

fn table_of(tree: &ConfigNode, key: &str) -> Table {
    tree.get(key)
        .and_then(ConfigNode::as_table)
        .cloned()
        .unwrap_or_default()
}

/// Whether both say the same; where they stand in a file does not count.
pub fn same(a: &ConfigNode, b: &ConfigNode) -> bool {
    match (a.value(), b.value()) {
        (Value::Null, Value::Null) => true,
        (Value::Scalar(x), Value::Scalar(y)) => {
            x == y
                && a.is_string()
                    .zip(b.is_string())
                    .is_none_or(|(a, b)| a == b)
        },
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(a, b)| same(a, b))
        },
        (Value::Table(x), Value::Table(y)) => same_table(x, y),
        _ => false,
    }
}

fn same_table(a: &Table, b: &Table) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|((a_key, a), (b_key, b))| a_key == b_key && same(a, b))
}

/// `text` as a TOML string. A Windows path goes in single quotes, where
/// backslashes mean themselves.
pub fn quote(text: &str) -> String {
    if text.contains('\\') && !text.contains(|c: char| c == '\'' || c.is_control()) {
        return format!("'{text}'");
    }
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04X}", u32::from(c));
            },
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn written_key(key: &str) -> String {
    let bare = !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
    if bare { key.to_owned() } else { quote(key) }
}

/// `node` on one line.
fn written(node: &ConfigNode) -> String {
    let list = |parts: Vec<String>| parts.join(", ");
    match node.value() {
        Value::Scalar(text) if node.is_string() == Some(false) => text.to_string(),
        Value::Scalar(text) => quote(text),
        Value::Array(items) => format!("[{}]", list(items.iter().map(written).collect())),
        Value::Table(table) if table.is_empty() => "{}".into(),
        Value::Table(table) => format!(
            "{{ {} }}",
            list(
                table
                    .iter()
                    .filter(|(_, value)| !value.is_null())
                    .map(|(key, value)| format!("{} = {}", written_key(key), written(value)))
                    .collect()
            )
        ),
        // TOML has no null, and the check at the end finds what is left out.
        _ => String::new(),
    }
}

/// One statement, comment or blank line, with its line ending.
struct Piece {
    text: String,
    /// The key it sets.
    key: Option<String>,
    /// Where its comment begins, if it has one after the value.
    comment: Option<usize>,
    /// The comments between the lines of its value.
    inner: Vec<String>,
}

impl Piece {
    const fn comment(text: String) -> Self {
        Self {
            text,
            key: None,
            comment: None,
            inner: Vec::new(),
        }
    }

    fn is_comment(&self) -> bool {
        self.text.trim_start().starts_with('#')
    }
}

/// A `[header]` and what stands below it; the first block has none.
struct Block {
    /// The comments right above the header, and the header.
    head: String,
    /// `["rules", "actions"]` for `[[rules.actions]]`.
    path: Vec<String>,
    body: Vec<Piece>,
    eol: &'static str,
}

impl Block {
    fn new(path: Vec<String>, head: String, eol: &'static str) -> Self {
        Self { head, path, body: Vec::new(), eol }
    }

    /// Turns the keys of `was` into those of `table`.
    fn change(&mut self, was: &Table, table: &Table) {
        let gone: Vec<&str> = was
            .keys()
            .map(|key| &**key)
            .filter(|key| !table.contains_key(*key))
            .collect();
        self.body.retain(|piece| {
            piece
                .key
                .as_deref()
                .is_none_or(|key| !gone.contains(&key))
        });
        let mut keys: Vec<&str> = table.keys().map(|key| &**key).collect();
        keys.sort_by_key(|key| {
            RULE_KEYS
                .iter()
                .position(|known| known == key)
                .unwrap_or(RULE_KEYS.len())
        });
        for key in keys {
            let value = &table[key];
            if was
                .get(key)
                .is_some_and(|old| same(old, value))
            {
                continue;
            }
            let line = format!("{} = {}", written_key(key), written(value));
            if let Some(piece) = self
                .body
                .iter_mut()
                .find(|piece| piece.key.as_deref() == Some(key))
            {
                let comment = piece
                    .comment
                    .map(|at| format!("  {}", piece.text[at..].trim_end()))
                    .unwrap_or_default();
                // On one line, a value has no room for them.
                let mut inner = String::new();
                for comment in piece.inner.drain(..) {
                    inner.push_str(&comment);
                    inner.push_str(self.eol);
                }
                piece.text = format!("{inner}{line}{comment}{}", self.eol);
                piece.comment = None;
            } else {
                let at = self
                    .body
                    .iter()
                    .rposition(|piece| piece.key.is_some())
                    .map_or(0, |last| last + 1);
                self.end_line(at);
                self.body.insert(
                    at,
                    Piece {
                        text: format!("{line}{}", self.eol),
                        key: Some(key.to_owned()),
                        comment: None,
                        inner: Vec::new(),
                    },
                );
            }
        }
    }

    /// Takes out what stands below the last key, if there is a comment in it:
    /// headings and rules switched off by hand, which are not about this block.
    fn take_tail(&mut self) -> Vec<Piece> {
        let at = self
            .body
            .iter()
            .rposition(|piece| piece.key.is_some())
            .map_or(0, |last| last + 1);
        let tail = self.body.split_off(at);
        if tail.iter().any(Piece::is_comment) { tail } else { Vec::new() }
    }

    /// Takes every comment out of a block that is about to go.
    fn take_comments(&mut self) -> Vec<Piece> {
        let tail = self.take_tail();
        let head = self
            .head
            .split_inclusive('\n')
            .filter(|line| line.trim_start().starts_with('#'))
            .map(|line| Piece::comment(line.to_owned()));
        let mut out: Vec<Piece> = head.collect();
        for piece in self.body.drain(..) {
            if piece.is_comment() {
                out.push(piece);
                continue;
            }
            let after = piece
                .comment
                .map(|at| piece.text[at..].trim_end().to_owned());
            out.extend(
                piece
                    .inner
                    .into_iter()
                    .chain(after)
                    .map(|comment| Piece::comment(format!("{comment}{}", self.eol))),
            );
        }
        out.extend(tail);
        out
    }

    fn append(&mut self, pieces: Vec<Piece>) {
        if !pieces.is_empty() {
            self.end_line(self.body.len());
            self.body.extend(pieces);
        }
    }

    /// Ends the line before piece `at`: the last one of a file may lack it.
    fn end_line(&mut self, at: usize) {
        let eol = self.eol;
        let before = match at.checked_sub(1) {
            Some(index) => &mut self.body[index].text,
            None => &mut self.head,
        };
        if !before.is_empty() && !before.ends_with('\n') {
            before.push_str(eol);
        }
    }

    fn write(&self, out: &mut String) {
        out.push_str(&self.head);
        for piece in &self.body {
            out.push_str(&piece.text);
        }
    }
}

struct File {
    blocks: Vec<Block>,
    eol: &'static str,
}

impl File {
    fn split(text: &str) -> Self {
        let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
        let mut blocks = vec![Block::new(Vec::new(), String::new(), eol)];
        let mut at = 0;
        while at < text.len() {
            let (end, comment, inner) = statement(text, at);
            let line = &text[at..end];
            let start = line.trim_start();
            let block = blocks
                .last_mut()
                .expect("starts with one");
            if start.starts_with('[') {
                // Comments right above a header belong to it.
                let own = block
                    .body
                    .iter()
                    .rposition(|piece| !piece.text.trim_start().starts_with('#'))
                    .map_or(0, |last| last + 1);
                // A comment at the top of the file is about the file.
                let own = if block.path.is_empty() && own == 0 { block.body.len() } else { own };
                let mut head: String = block
                    .body
                    .drain(own..)
                    .map(|piece| piece.text)
                    .collect();
                head.push_str(line);
                blocks.push(Block::new(header_path(start), head, eol));
            } else {
                block.body.push(Piece {
                    text: line.to_owned(),
                    key: key_of(start),
                    comment: comment.map(|start| start - at),
                    inner,
                });
            }
            at = end;
        }
        Self { blocks, eol }
    }

    /// The block `[name]`, made if there is none: before the rules, which
    /// come last in most files.
    fn section(&mut self, name: &str) -> &mut Block {
        let at = self
            .blocks
            .iter()
            .position(|block| matches!(block.path.as_slice(), [only] if only == name));
        let at = at.unwrap_or_else(|| {
            let at = self
                .blocks
                .iter()
                .position(is_rule)
                .unwrap_or(self.blocks.len());
            let before = self.blocks[..at]
                .iter()
                .any(|block| !block.head.is_empty() || !block.body.is_empty());
            let last = &mut self.blocks[at - 1];
            last.end_line(last.body.len());
            let blank = if before && !ends_blank(last) { self.eol } else { "" };
            let head = format!("{blank}[{name}]{}", self.eol);
            self.blocks
                .insert(at, Block::new(vec![name.to_owned()], head, self.eol));
            // Keeps the rules below apart from it.
            if at + 1 < self.blocks.len() {
                self.blocks[at + 1]
                    .head
                    .insert_str(0, self.eol);
            }
            at
        });
        &mut self.blocks[at]
    }

    #[expect(clippy::too_many_lines, reason = "one pass over the rules, in order")]
    fn set_rules(&mut self, was: &[ConfigNode], rules: &[RuleEdit]) -> Result<(), String> {
        let at = self
            .blocks
            .iter()
            .position(is_rule)
            .unwrap_or(self.blocks.len());
        // Each rule with the blocks below it, such as `[[rules.actions]]`.
        let mut old: Vec<Vec<Block>> = Vec::new();
        let mut index = at;
        while index < self.blocks.len() {
            if !is_rule(&self.blocks[index]) {
                index += 1;
                continue;
            }
            let block = self.blocks.remove(index);
            if block.path.len() == 1 {
                old.push(vec![block]);
            } else {
                old.last_mut()
                    .ok_or_else(unsafe_edit)?
                    .push(block);
            }
        }
        if old.len() != was.len() {
            return Err(unsafe_edit());
        }
        // What stands below a rule that goes stays, below the one before it.
        let kept: BTreeSet<usize> = rules
            .iter()
            .filter_map(|rule| rule.from)
            .collect();
        // From the last one on, so that it can pass on through several that go.
        for index in (0..old.len()).rev() {
            if kept.contains(&index) {
                continue;
            }
            let tail = old[index]
                .last_mut()
                .expect("a rule has its header")
                .take_tail();
            let before = match index.checked_sub(1) {
                Some(before) => old[before].last_mut(),
                None => self.blocks[..at].last_mut(),
            };
            before
                .expect("the first block is always there")
                .append(tail);
        }
        let mut old: Vec<Option<Vec<Block>>> = old.into_iter().map(Some).collect();
        let mut new = Vec::new();
        for rule in rules {
            let taken = rule
                .from
                .and_then(|from| Some((old.get_mut(from)?.take()?, was[from].as_table()?)));
            let (mut blocks, table) = taken.unwrap_or_else(|| {
                let head = format!("[[rules]]{}", self.eol);
                (vec![Block::new(vec!["rules".into()], head, self.eol)], const { &Table::new() })
            });
            // A changed key that has blocks of its own is written in one line.
            let changed: BTreeSet<&str> = table
                .iter()
                .filter(|(key, value)| {
                    rule.table
                        .get(&***key)
                        .is_none_or(|new| !same(new, value))
                })
                .map(|(key, _)| &**key)
                .collect();
            let mut comments = Vec::new();
            blocks.retain_mut(|block| {
                let stays = block
                    .path
                    .get(1)
                    .is_none_or(|key| !changed.contains(key.as_str()));
                if !stays {
                    comments.extend(block.take_comments());
                }
                stays
            });
            blocks
                .last_mut()
                .expect("the header of the rule stays")
                .append(comments);
            blocks[0].change(table, &rule.table);
            new.push(blocks);
        }
        // One blank line between rules that had none, as at the end of a file.
        for blocks in &mut new {
            let last = blocks
                .last_mut()
                .expect("a rule has its header");
            last.end_line(last.body.len());
        }
        let mut previous = self.blocks[..at]
            .last_mut()
            .map(|block| {
                block.end_line(block.body.len());
                ends_blank(block) || (block.head.is_empty() && block.body.is_empty())
            });
        // Rules that stayed where they were keep their spacing too.
        let moved: Vec<bool> = rules
            .iter()
            .enumerate()
            .map(|(index, rule)| rule.from != Some(index))
            .collect();
        let any_moved = moved.contains(&true) || rules.len() != was.len();
        let mut insert = at;
        for (mut blocks, moved) in new.into_iter().zip(moved) {
            if moved && previous == Some(false) && !blocks[0].head.starts_with(['\n', '\r']) {
                blocks[0].head.insert_str(0, self.eol);
            }
            previous = blocks.last().map(ends_blank);
            for block in blocks {
                self.blocks.insert(insert, block);
                insert += 1;
            }
        }
        if any_moved
            && previous == Some(false)
            && let Some(next) = self.blocks.get_mut(insert)
        {
            next.head.insert_str(0, self.eol);
        }
        Ok(())
    }

    fn join(&self) -> String {
        let mut out = String::new();
        for block in &self.blocks {
            block.write(&mut out);
        }
        out
    }
}

fn is_rule(block: &Block) -> bool {
    block
        .path
        .first()
        .is_some_and(|first| first == "rules")
}

fn ends_blank(block: &Block) -> bool {
    block
        .body
        .last()
        .is_some_and(|piece| piece.text.trim().is_empty())
}

/// The parts of `[a.b]` or `[[a.b]]`.
fn header_path(line: &str) -> Vec<String> {
    let inner = line
        .trim_start_matches('[')
        .split(']')
        .next()
        .unwrap_or_default();
    inner.split('.').map(unquoted).collect()
}

/// The key a statement sets; `None` for a comment or a blank line.
fn key_of(line: &str) -> Option<String> {
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    line.split_once('=')
        .map(|(key, _)| unquoted(key))
}

fn unquoted(key: &str) -> String {
    key.trim()
        .trim_matches(['"', '\''])
        .to_owned()
}

/// Where the statement that begins at `start` ends, its line ending included,
/// where the comment after its value begins, and those inside the value.
fn statement(text: &str, start: usize) -> (usize, Option<usize>, Vec<String>) {
    let bytes = text.as_bytes();
    let blank = text[start..]
        .trim_start_matches([' ', '\t'])
        .starts_with('#');
    let mut depth = 0_usize;
    let mut at = start;
    let mut comment = None;
    let mut inner = Vec::new();
    while at < bytes.len() {
        match bytes[at] {
            b'#' => {
                let end = text[at..]
                    .find('\n')
                    .map_or(text.len(), |n| at + n);
                if depth == 0 && !blank {
                    comment = Some(at);
                } else if depth > 0 {
                    inner.push(text[at..end].trim_end().to_owned());
                }
                at = end;
                continue;
            },
            b'\n' if depth == 0 => return (at + 1, comment, inner),
            b'[' | b'{' => depth += 1,
            b']' | b'}' => depth = depth.saturating_sub(1),
            quote @ (b'"' | b'\'') => {
                at = string_end(bytes, at, quote);
                continue;
            },
            _ => {},
        }
        at += 1;
    }
    (bytes.len(), comment, inner)
}

/// The end of the string that begins at `at` with `quote`.
fn string_end(bytes: &[u8], at: usize, quote: u8) -> usize {
    let long = bytes[at..].starts_with(&[quote; 3]);
    let mut at = at + if long { 3 } else { 1 };
    while at < bytes.len() {
        if bytes[at] == b'\\' && quote == b'"' {
            at += 2;
        } else if long && bytes[at..].starts_with(&[quote; 3]) {
            at += 3;
            // Up to two more quotes may belong to the text.
            while bytes.get(at) == Some(&quote) {
                at += 1;
            }
            return at;
        } else if !long && bytes[at] == quote {
            return at + 1;
        } else if !long && bytes[at] == b'\n' {
            return at;
        } else {
            at += 1;
        }
    }
    bytes.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = r#"# my rocas
# do not touch

[watcher]
watch_paths = ["~/Downloads"] # the usual
settle_ms = 1000

# Bills first!
[[rules]]
name = "Bills" # from the bank
patterns = [
  "bill*", # all of them
  "*#]x",
]
destination = "~/Bills"

[[rules]]
name = "Films"
kinds = ["video"]
[[rules.actions]]
convert = "mp4"

[misc]
# keep both
on_conflict = "rename"
"#;

    fn table(text: &str) -> Table {
        parse(text)
            .unwrap()
            .as_table()
            .unwrap()
            .clone()
    }

    fn rules(text: &str) -> Vec<RuleEdit> {
        parse(text)
            .unwrap()
            .get("rules")
            .and_then(ConfigNode::as_array)
            .unwrap_or_default()
            .iter()
            .enumerate()
            .map(|(index, rule)| RuleEdit {
                from: Some(index),
                table: rule.as_table().unwrap().clone(),
            })
            .collect()
    }

    fn with_rules(text: &str, rules: Vec<RuleEdit>) -> String {
        apply(text, &Changes { sections: vec![], rules: Some(rules) }).unwrap()
    }

    #[test]
    fn nothing_to_change_changes_nothing() {
        assert_eq!(with_rules(FILE, rules(FILE)), FILE);
        assert_eq!(apply(FILE, &Changes::default()).unwrap(), FILE);
    }

    #[test]
    fn one_key_changes_and_every_comment_stays() {
        let mut all = rules(FILE);
        all[0]
            .table
            .insert("enabled".into(), ConfigNode::bare("false"));
        all[0]
            .table
            .insert("name".into(), ConfigNode::string("My bills"));
        let out = with_rules(FILE, all);
        assert_eq!(
            out,
            FILE.replace("name = \"Bills\" #", "name = \"My bills\"  #")
                .replace(
                    "destination = \"~/Bills\"\n",
                    "destination = \"~/Bills\"\nenabled = false\n"
                )
        );
    }

    #[test]
    fn rules_move_leave_and_arrive() {
        let mut all = rules(FILE);
        all.reverse();
        all.insert(
            1,
            RuleEdit {
                from: None,
                table: table("kinds = [\"audio\"]\ndestination = 'C:\\M'"),
            },
        );
        let out = with_rules(FILE, all);
        let order: Vec<_> =
            ["Films", "convert", "audio", "# Bills first!", "all of them", "[misc]"]
                .iter()
                .map(|part| out.find(part).unwrap())
                .collect();
        assert!(order.is_sorted(), "{out}");
        assert!(
            out.contains("\n\n[[rules]]\nkinds = [\"audio\"]\ndestination = 'C:\\M'\n\n"),
            "{out}"
        );

        let none = with_rules(FILE, vec![]);
        assert!(!none.contains("rules]]") && none.contains("# keep both"), "{none}");
    }

    #[test]
    fn a_changed_action_replaces_its_own_blocks() {
        let mut all = rules(FILE);
        all[1].table = table("name = \"Films\"\nkinds = [\"video\"]\nactions = [\"trash\"]");
        let out = with_rules(FILE, all);
        assert!(out.contains("kinds = [\"video\"]\nactions = [\"trash\"]\n"), "{out}");
        assert!(!out.contains("[[rules.actions]]"), "{out}");
    }

    #[test]
    fn sections_change_appear_and_lose_keys() {
        let changes = |section, text: &str| Changes {
            sections: vec![(section, table(text))],
            rules: None,
        };
        let out = apply(FILE, &changes("watcher", "recursive = true")).unwrap();
        assert!(out.contains("settle_ms = 1000\nrecursive = true\n"), "{out}");

        let mut gone = changes("watcher", "");
        gone.sections[0]
            .1
            .insert("settle_ms".into(), ConfigNode::null());
        assert_eq!(apply(FILE, &gone).unwrap(), FILE.replace("settle_ms = 1000\n", ""));

        let out = apply("", &changes("misc", "auto_update = true")).unwrap();
        assert_eq!(out, "[misc]\nauto_update = true\n");
        let out = apply(
            "[[rules]]\npatterns = [\"*\"]\ndestination = \"/x\"",
            &changes("misc", "auto_update = true"),
        )
        .unwrap();
        assert_eq!(
            out,
            "[misc]\nauto_update = true\n\n[[rules]]\npatterns = [\"*\"]\ndestination = \"/x\""
        );
    }

    #[test]
    fn comments_outlive_what_they_stood_in() {
        let text = r#"[[rules]]
name = "A"
destination = "/a"

# ===== Work files =====

[[rules]]
name = "B"
patterns = [
  "b*",
  # "c*", not now
]
# about the action
[[rules.actions]]
convert = "mp4" # small

# [[rules]]
# name = "later"
"#;
        // A leaves, B is written anew.
        let mut all = rules(text).split_off(1);
        all[0]
            .table
            .insert("patterns".into(), ConfigNode::array(vec![ConfigNode::string("x")]));
        all[0]
            .table
            .insert("actions".into(), ConfigNode::array(vec![ConfigNode::string("trash")]));
        let out = with_rules(text, all);
        for comment in [
            "# ===== Work files =====",
            "# \"c*\", not now",
            "# about the action",
            "# small",
            "# [[rules]]\n# name = \"later\"",
        ] {
            assert_eq!(out.matches(comment).count(), 1, "{comment}: {out}");
        }
        let none = with_rules(text, vec![]);
        assert!(none.contains("===== Work") && none.contains("later"), "{none}");
    }

    #[test]
    fn a_byte_order_mark_stays_in_front() {
        let mut all = rules(FILE);
        all.remove(0);
        let text = format!("\u{feff}{FILE}");
        assert_eq!(with_rules(&text, all.clone()), format!("\u{feff}{}", with_rules(FILE, all)));
    }

    #[test]
    fn windows_line_endings_stay() {
        let text = FILE.replace('\n', "\r\n");
        let mut all = rules(&text);
        all[0]
            .table
            .insert("enabled".into(), ConfigNode::bare("false"));
        all.push(RuleEdit {
            from: None,
            table: table("kinds = [\"audio\"]\ndestination = \"/m\""),
        });
        let out = with_rules(&text, all);
        assert_eq!(out.matches('\n').count(), out.matches("\r\n").count());
    }

    #[test]
    fn what_it_cannot_edit_is_refused() {
        for text in [
            "rules = [{ patterns = [\"*\"], destination = \"/x\" }]\n",
            "watcher = { settle_ms = 5 }\n",
            "watcher.settle_ms = 5\n",
        ] {
            let mut all = rules(text);
            all.push(RuleEdit {
                from: None,
                table: table("destination = \"/y\""),
            });
            let changes = Changes {
                sections: vec![("watcher", table("recursive = true"))],
                rules: Some(all),
            };
            let error = apply(text, &changes).unwrap_err();
            assert!(error.contains("by hand"), "{error}");
        }
    }

    #[test]
    fn strings_survive_quoting() {
        for text in ["plain", r"C:\new\temp", "it's \\ \"both\"", "tab\t\u{1}é", ""] {
            let tree = parse(&format!("a = {}", quote(text))).unwrap();
            assert_eq!(tree.get("a").unwrap().as_str(), Some(text));
        }
    }
}
