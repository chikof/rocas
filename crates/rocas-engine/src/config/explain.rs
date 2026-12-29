//! Wording problems of the config file for the user: keys that nothing
//! reads, and hints for load errors.

use std::borrow::Cow;
use std::ffi::OsStr;
use std::fs;

use forgeconf::{ConfigError, ConfigNode, ErrorKind, FileFormat, FromNode, Shape};
use rocas_system::paths;

use super::Config;

/// The keys of the config file that no setting reads, one sentence each in
/// file order. Empty when there is no file or it does not parse: loading
/// reports that.
pub fn unknown_keys() -> Vec<String> {
    let file = paths::config_file();
    let Ok(text) = fs::read_to_string(&file) else { return Vec::new() };
    let name = file
        .file_name()
        .map_or_else(|| file.to_string_lossy(), OsStr::to_string_lossy);
    unknown_keys_in(&text, &name)
}

fn unknown_keys_in(text: &str, file: &str) -> Vec<String> {
    let Ok(root) = forgeconf::parse_str(text, FileFormat::Toml) else { return Vec::new() };
    let mut found = Vec::new();
    find_unknown(&root, <Config as FromNode>::shape(), "", &mut found);
    found.sort();
    found
        .into_iter()
        .map(|(line, sentence)| format!("{file}:{line}: {sentence}"))
        .collect()
}

/// Walks `node` next to the shape that reads it. The option tables of actions
/// are enum payloads, which refuse unknown keys themselves.
fn find_unknown(node: &ConfigNode, shape: Shape, place: &str, found: &mut Vec<(u32, String)>) {
    match shape {
        Shape::Optional(inner) => find_unknown(node, inner(), place, found),
        Shape::List(item) => {
            for node in node.as_array().unwrap_or_default() {
                find_unknown(node, item(), place, found);
            }
        },
        Shape::Struct(info) => {
            for (key, child) in node.as_table().into_iter().flatten() {
                let key = key.as_str();
                if let Some(field) = info
                    .fields()
                    .iter()
                    .find(|field| field.key() == key || field.alias_keys().contains(&key))
                {
                    let place = if child.as_array().is_some() {
                        format!(" in [[{key}]]")
                    } else {
                        format!(" in [{key}]")
                    };
                    find_unknown(child, field.shape(), &place, found);
                    continue;
                }
                let line = child
                    .origin()
                    .map_or(0, forgeconf::Origin::line);
                let hint = closest(
                    key,
                    info.fields()
                        .iter()
                        .map(forgeconf::FieldInfo::key),
                )
                .map_or_else(String::new, |known| format!("; did you mean '{known}'?"));
                found.push((line, format!("unknown key '{key}'{place} is ignored{hint}")));
            }
        },
        _ => {},
    }
}

/// The known key `key` is most likely a typo of: at most a third of its
/// letters differ.
fn closest<'a>(key: &str, known: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let limit = (key.chars().count() / 3).max(1);
    known
        .map(|word| (distance(key, word), word))
        .filter(|(distance, _)| *distance <= limit)
        .min_by_key(|(distance, _)| *distance)
        .map(|(_, word)| word)
}

/// Edit distance in which swapping two neighbours counts once.
fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let width = b.len() + 1;
    let mut cells = vec![0; (a.len() + 1) * width];
    for i in 0..=a.len() {
        for j in 0..=b.len() {
            cells[i * width + j] = if i == 0 || j == 0 {
                i + j
            } else {
                let mut best = (cells[(i - 1) * width + j - 1] + usize::from(a[i - 1] != b[j - 1]))
                    .min(cells[(i - 1) * width + j] + 1)
                    .min(cells[i * width + j - 1] + 1);
                if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                    best = best.min(cells[(i - 2) * width + j - 2] + 1);
                }
                best
            };
        }
    }
    cells[cells.len() - 1]
}

pub(super) const QUOTE_HINT: &str = "Windows paths go into single quotes: 'C:\\Users\\me'";

/// The text of a load error, plus how to fix the common mistakes.
pub fn explain(error: &ConfigError) -> String {
    let mut text = error.to_string();
    let mut hints: Vec<Cow<'static, str>> = Vec::new();
    for leaf in error.errors() {
        let hint = match leaf.kind() {
            ErrorKind::Syntax { message, .. } if message.contains("escape") => QUOTE_HINT.into(),
            // The unit variants of `ActionConfig`: a bare word as a step.
            ErrorKind::UnknownVariant { found, expected } if *expected == ["trash", "delete"] => {
                let Some(example) = rocas_actions::example(found) else { continue };
                format!("write {example}").into()
            },
            _ => continue,
        };
        if !hints.contains(&hint) {
            hints.push(hint);
        }
    }
    for hint in hints {
        text.push('\n');
        text.push_str(&hint);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_keys_name_the_line_the_place_and_the_likely_word() {
        let text = "[misc]\non_conflicts = \"skip\"\n\n[watchers]\nrecursive = true\n\n[[rules]]\n\
                    patterns = [\"*\"]\ndestination = \"d\"\ndescription = \"mine\"\n\n[[rule]]\n\
                    patterns = [\"*\"]\n";
        assert_eq!(
            unknown_keys_in(text, "rocas.toml"),
            [
                "rocas.toml:2: unknown key 'on_conflicts' in [misc] is ignored; did you mean \
                 'on_conflict'?",
                "rocas.toml:4: unknown key 'watchers' is ignored; did you mean 'watcher'?",
                "rocas.toml:10: unknown key 'description' in [[rules]] is ignored",
                "rocas.toml:12: unknown key 'rule' is ignored; did you mean 'rules'?",
            ]
        );
        assert!(forgeconf::from_str::<Config>(text, FileFormat::Toml).is_ok());
    }

    #[test]
    fn a_full_valid_file_has_no_unknown_keys() {
        let text = r#"
            [watcher]
            watch_paths = ["~/Downloads"]
            recursive = true
            rename_timeout_ms = 50

            [tools]
            timeout = "5m"

            [download]
            max_size = "1 GB"

            [misc]
            on_conflict = "skip"

            [[rules]]
            name = "videos"
            kinds = ["video"]
            actions = [{ convert = { to = "mp4" } }, "trash"]
        "#;
        assert_eq!(unknown_keys_in(text, "rocas.toml"), [] as [&str; 0]);
    }

    #[test]
    fn a_broken_escape_points_to_single_quotes() {
        let error = forgeconf::from_str::<Config>(
            "[download]\nfolder = \"C:\\Users\\me\"\n",
            FileFormat::Toml,
        )
        .expect_err("\\U needs eight hex digits");
        let text = explain(&error);
        assert!(text.ends_with("\nWindows paths go into single quotes: 'C:\\Users\\me'"), "{text}");
    }

    #[test]
    fn a_bare_action_name_shows_how_to_write_it() {
        let error = forgeconf::from_str::<Config>(
            "[[rules]]\npatterns = [\"*\"]\nactions = [\"move\"]\n",
            FileFormat::Toml,
        )
        .expect_err("move needs a folder");
        let text = explain(&error);
        assert!(text.ends_with("\nwrite { move = \"~/Videos\" }"), "{text}");
    }
}
