//! Which rules already handled which files.
//!
//! A rule may leave its file in place (`copy`, `convert` with the original
//! kept) or put its result into a watched folder. Without a record, the next
//! event, scan or restart would handle those files again, and two rules
//! converting into each other would never stop. So every file a rule leaves in
//! a watched folder is remembered with the rules it went through, for as long
//! as its size and modification time stay the same.

use std::collections::HashMap;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::{fs, str};

use rocas_system::stat::Stat;

/// Small records are not worth cleaning up.
const MIN_KEPT: usize = 32;

#[derive(Debug)]
pub struct History {
    entries: HashMap<PathBuf, Entry>,
    /// `None` when the record only lives in memory.
    disk: Option<Disk>,
    /// Lines in the file on disk.
    lines: usize,
    /// Entries left by the last cleanup.
    kept: usize,
}

#[derive(Debug)]
struct Disk {
    path: PathBuf,
    file: fs::File,
}

#[derive(Debug)]
struct Entry {
    len: u64,
    modified: Option<SystemTime>,
    done: Vec<String>,
    /// Never written to disk.
    failed: Vec<String>,
}

impl Entry {
    fn new(stat: &Stat, done: Vec<String>) -> Self {
        Self {
            len: stat.len,
            modified: stat.modified,
            done,
            failed: Vec::new(),
        }
    }

    fn is_current(&self, stat: &Stat) -> bool {
        self.len == stat.len && self.modified == stat.modified
    }
}

impl History {
    /// Reads the record at `path`, forgetting files that changed or are gone,
    /// and keeps it up to date from then on. A missing or damaged file is an
    /// empty record, never an error; only an unwritable one is.
    pub fn open(path: &Path) -> io::Result<Self> {
        let mut history = Self::in_memory();
        match fs::read(path) {
            Ok(bytes) => {
                // The last piece is empty, or a line cut short by a crash.
                let mut lines = bytes.split(|&byte| byte == b'\n');
                lines.next_back();
                history.entries = lines
                    .filter_map(|line| parse(str::from_utf8(line).ok()?))
                    .collect();
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => {},
            Err(e) => log::warn!("Cannot read '{}', starting afresh: {e}", path.display()),
        }
        history.prune();
        history.kept = history.entries.len();
        history.rewrite(path.to_path_buf())?;
        Ok(history)
    }

    /// A record that is lost when the process ends.
    pub fn in_memory() -> Self {
        Self {
            entries: HashMap::new(),
            disk: None,
            lines: 0,
            kept: 0,
        }
    }

    /// Whether `rule` already handled `file` in its current state.
    pub fn is_done(&self, file: &Path, stat: &Stat, rule: &str) -> bool {
        self.current(file, stat)
            .is_some_and(|entry| {
                entry
                    .done
                    .iter()
                    .chain(&entry.failed)
                    .any(|r| r == rule)
            })
    }

    /// The rules `file` went through in its current state.
    pub fn rules(&self, file: &Path, stat: &Stat) -> Vec<String> {
        self.current(file, stat)
            .map_or_else(Vec::new, |entry| entry.done.clone())
    }

    /// Remembers that `file`, as it is now, went through `rules`.
    pub fn record(&mut self, file: &Path, stat: &Stat, rules: Vec<String>) {
        let file = key(file);
        // A job reports what it placed, and again when it ends.
        if self
            .entries
            .get(&file)
            .is_some_and(|old| old.is_current(stat) && old.done == rules && old.failed.is_empty())
        {
            return;
        }
        let entry = Entry::new(stat, rules);
        if let Some(disk) = &mut self.disk
            && let Some(line) = line(&file, &entry)
        {
            // One write, so a crash can only cut off the last line.
            if let Err(e) = disk.file.write_all(line.as_bytes()) {
                log::warn!(
                    "Cannot write '{}', handled files are forgotten on exit: {e}. Check \
                     `misc.state_dir`.",
                    disk.path.display()
                );
                self.disk = None;
            } else {
                self.lines += 1;
            }
        }
        self.entries.insert(file, entry);
        self.clean_up_if_doubled();
    }

    /// Like [`record`](Self::record), but only until the process ends: for a
    /// rule that failed, so it is not retried over and over but gets another
    /// chance after a restart.
    pub fn record_failure(&mut self, file: &Path, stat: &Stat, rule: &str) {
        let entry = self
            .entries
            .entry(key(file))
            .or_insert_with(|| Entry::new(stat, Vec::new()));
        if !entry.is_current(stat) {
            *entry = Entry::new(stat, Vec::new());
        }
        entry.failed.push(rule.to_owned());
        self.clean_up_if_doubled();
    }

    fn current(&self, file: &Path, stat: &Stat) -> Option<&Entry> {
        self.entries
            .get(&key(file))
            .filter(|entry| entry.is_current(stat))
    }

    /// Forgets files that are gone or changed.
    fn prune(&mut self) {
        self.entries.retain(|file, entry| {
            Stat::of(file).is_ok_and(|stat| stat.is_file && entry.is_current(&stat))
        });
    }

    /// Keeps a long-running daemon's memory and file from growing without
    /// bound, at a constant cost per record on average.
    fn clean_up_if_doubled(&mut self) {
        if self.entries.len().max(self.lines) < 2 * self.kept.max(MIN_KEPT) {
            return;
        }
        self.prune();
        self.kept = self.entries.len();
        // The old handle is closed first: Windows may refuse to replace an
        // open file.
        if let Some(Disk { path, file }) = self.disk.take() {
            drop(file);
            if let Err(e) = self.rewrite(path.clone()) {
                log::warn!(
                    "Cannot rewrite '{}', handled files are forgotten on exit: {e}. Check \
                     `misc.state_dir`.",
                    path.display()
                );
            }
        }
    }

    /// Replaces the file at `path` with the current entries and appends to it
    /// from then on.
    fn rewrite(&mut self, path: PathBuf) -> io::Result<()> {
        let lines: Vec<String> = self
            .entries
            .iter()
            .filter_map(|(file, entry)| line(file, entry))
            .collect();
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let mut temporary = path.clone().into_os_string();
        temporary.push(".tmp");
        fs::write(&temporary, lines.concat())?;
        fs::rename(&temporary, &path)?;
        let file = fs::OpenOptions::new()
            .append(true)
            .open(&path)?;
        self.lines = lines.len();
        self.disk = Some(Disk { path, file });
        Ok(())
    }
}

/// The folder as the file system names it, then the file's name: every way to
/// spell the folder finds the same entry. Windows does not tell names apart by
/// case, so neither does the record there.
fn key(file: &Path) -> PathBuf {
    let canonical = file
        .parent()
        .zip(file.file_name())
        .and_then(|(folder, name)| {
            Some(
                fs::canonicalize(folder)
                    .ok()?
                    .join(name),
            )
        });
    let key = canonical.unwrap_or_else(|| file.to_path_buf());
    match key.to_str() {
        Some(text) if cfg!(windows) => text.to_lowercase().into(),
        _ => key,
    }
}

/// `size mtime path rule...`, tab-separated. `None` for what only memory can
/// hold: a name that is not UTF-8, or a time before 1970.
fn line(file: &Path, entry: &Entry) -> Option<String> {
    let modified = match entry.modified {
        Some(time) => u64::try_from(
            time.duration_since(UNIX_EPOCH)
                .ok()?
                .as_nanos(),
        )
        .ok()?
        .to_string(),
        None => "-".to_owned(),
    };
    let mut line = format!("{}\t{modified}", entry.len);
    for field in std::iter::once(file.to_str()?).chain(entry.done.iter().map(String::as_str)) {
        line.push('\t');
        for c in field.chars() {
            match c {
                '\\' => line.push_str("\\\\"),
                '\t' => line.push_str("\\t"),
                '\n' => line.push_str("\\n"),
                '\r' => line.push_str("\\r"),
                c => line.push(c),
            }
        }
    }
    line.push('\n');
    Some(line)
}

fn parse(line: &str) -> Option<(PathBuf, Entry)> {
    let mut fields = line.split('\t');
    let len = fields.next()?.parse().ok()?;
    let modified = match fields.next()? {
        "-" => None,
        nanos => Some(UNIX_EPOCH.checked_add(Duration::from_nanos(nanos.parse().ok()?))?),
    };
    let file = PathBuf::from(unescape(fields.next()?)?);
    let done = fields
        .map(unescape)
        .collect::<Option<_>>()?;
    Some((file, Entry { len, modified, done, failed: Vec::new() }))
}

fn unescape(field: &str) -> Option<String> {
    let mut text = String::with_capacity(field.len());
    let mut chars = field.chars();
    while let Some(c) = chars.next() {
        text.push(match c {
            '\\' => match chars.next()? {
                '\\' => '\\',
                't' => '\t',
                'n' => '\n',
                'r' => '\r',
                _ => return None,
            },
            c => c,
        });
    }
    Some(text)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::{env, process};

    use super::*;

    struct Temp(PathBuf);

    impl Temp {
        fn new() -> Self {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let dir = env::temp_dir().join(format!(
                "rocas-history-{}-{}",
                process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn file(&self, name: &str, content: &str) -> (PathBuf, Stat) {
            let path = self.0.join(name);
            fs::write(&path, content).unwrap();
            let stat = Stat::of(&path).unwrap();
            (path, stat)
        }

        fn record(&self) -> PathBuf {
            self.0.join("state").join("history")
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn names(rules: &[&str]) -> Vec<String> {
        rules
            .iter()
            .map(|&rule| rule.to_owned())
            .collect()
    }

    #[test]
    fn a_record_survives_reopening() {
        let temp = Temp::new();
        let (file, stat) = temp.file("a b.txt", "one");
        let rules = names(&["plain", "tab\there", "line\nbreak", r"back\slash\n"]);
        History::open(&temp.record())
            .unwrap()
            .record(&file, &stat, rules.clone());

        let history = History::open(&temp.record()).unwrap();

        assert_eq!(history.rules(&file, &stat), rules);
        assert!(history.is_done(&file, &stat, "tab\there"));
        assert!(!history.is_done(&file, &stat, "other"));
    }

    #[cfg(unix)]
    #[test]
    fn awkward_file_names_survive_reopening() {
        let temp = Temp::new();
        let (file, stat) = temp.file("a\tb\nc\\n.txt", "one");
        History::open(&temp.record())
            .unwrap()
            .record(&file, &stat, names(&["r"]));

        assert!(
            History::open(&temp.record())
                .unwrap()
                .is_done(&file, &stat, "r")
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_file_is_found_through_a_symlinked_folder() {
        let temp = Temp::new();
        let (real, linked) = (temp.0.join("real"), temp.0.join("link"));
        fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, &linked).unwrap();
        let (_, stat) = temp.file("real/a", "one");
        let mut history = History::in_memory();

        history.record(&linked.join("a"), &stat, names(&["r"]));

        assert!(history.is_done(&real.join("a"), &stat, "r"));
        assert!(history.is_done(&linked.join("a"), &stat, "r"));
    }

    #[test]
    fn a_line_cut_short_is_ignored() {
        let temp = Temp::new();
        let (a, a_stat) = temp.file("a", "one");
        let (b, b_stat) = temp.file("b", "two");
        let mut history = History::open(&temp.record()).unwrap();
        history.record(&a, &a_stat, names(&["r"]));
        history.record(&b, &b_stat, names(&["rule"]));
        drop(history);
        let bytes = fs::read(temp.record()).unwrap();
        fs::write(temp.record(), &bytes[..bytes.len() - 3]).unwrap();

        let mut history = History::open(&temp.record()).unwrap();
        assert!(history.is_done(&a, &a_stat, "r"));
        assert_eq!(history.rules(&b, &b_stat), [] as [&str; 0]);

        history.record(&b, &b_stat, names(&["again"]));
        drop(history);
        assert!(
            History::open(&temp.record())
                .unwrap()
                .is_done(&b, &b_stat, "again")
        );
    }

    #[test]
    fn a_changed_or_deleted_file_is_forgotten_on_open() {
        let temp = Temp::new();
        let (changed, changed_stat) = temp.file("a", "one");
        let (gone, gone_stat) = temp.file("b", "two");
        let mut history = History::open(&temp.record()).unwrap();
        history.record(&changed, &changed_stat, names(&["r"]));
        history.record(&gone, &gone_stat, names(&["r"]));
        drop(history);
        fs::write(&changed, "longer than before").unwrap();
        fs::remove_file(&gone).unwrap();

        let history = History::open(&temp.record()).unwrap();

        assert!(!history.is_done(&changed, &changed_stat, "r"));
        assert!(!history.is_done(&gone, &gone_stat, "r"));
        assert_eq!(fs::read(temp.record()).unwrap(), b"");
    }

    #[test]
    fn a_new_time_or_size_is_a_new_file() {
        let mut history = History::in_memory();
        let at = |nanos| Some(UNIX_EPOCH + Duration::from_secs(1) + Duration::from_nanos(nanos));
        let stat = Stat { is_file: true, len: 5, modified: at(100) };
        history.record(Path::new("a"), &stat, names(&["r"]));

        assert!(history.is_done(Path::new("a"), &stat, "r"));
        assert!(!history.is_done(Path::new("a"), &Stat { modified: at(200), ..stat }, "r"));
        assert!(!history.is_done(Path::new("a"), &Stat { len: 6, ..stat }, "r"));
    }

    #[test]
    fn recording_again_replaces_the_entry() {
        let temp = Temp::new();
        let (file, stat) = temp.file("a", "one");
        let mut history = History::open(&temp.record()).unwrap();
        history.record(&file, &stat, names(&["first"]));
        history.record(&file, &stat, names(&["second"]));

        assert_eq!(history.rules(&file, &stat), names(&["second"]));
        drop(history);
        let history = History::open(&temp.record()).unwrap();
        assert_eq!(history.rules(&file, &stat), names(&["second"]));
    }

    #[test]
    fn a_failure_is_remembered_until_the_process_ends() {
        let temp = Temp::new();
        let (file, stat) = temp.file("a", "one");
        let mut history = History::open(&temp.record()).unwrap();
        history.record_failure(&file, &stat, "broken");

        assert!(history.is_done(&file, &stat, "broken"));
        assert_eq!(history.rules(&file, &stat), [] as [&str; 0]);
        drop(history);
        assert!(
            !History::open(&temp.record())
                .unwrap()
                .is_done(&file, &stat, "broken")
        );
    }

    #[test]
    fn vanished_files_do_not_pile_up() {
        let temp = Temp::new();
        let (real, stat) = temp.file("real", "one");
        let mut history = History::open(&temp.record()).unwrap();
        history.record(&real, &stat, names(&["r"]));

        for n in 0..1000 {
            history.record(&temp.0.join(format!("gone-{n}")), &stat, names(&["r"]));
        }

        assert!(history.entries.len() < 2 * MIN_KEPT);
        assert!(
            fs::read_to_string(temp.record())
                .unwrap()
                .lines()
                .count()
                < 2 * MIN_KEPT
        );
        assert!(history.is_done(&real, &stat, "r"));
    }
}
