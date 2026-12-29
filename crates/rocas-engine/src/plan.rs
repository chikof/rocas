//! A [`Config`] compiled for dispatch: which folders to watch and which rule
//! takes which file.

use std::ffi::OsStr;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use rocas_system::mover::is_work;
use rocas_system::paths;

use crate::config::{Config, RuleConfig};
use crate::pattern::Pattern;
use crate::rule::{File, Rule};

/// How often to scan when only `older_than` asks for it.
const AGE_RESCAN: Duration = Duration::from_hours(1);

/// A watched folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root {
    pub path: PathBuf,
    pub recursive: bool,
}

#[derive(Debug)]
pub struct Plan {
    pub debounce: Duration,
    pub settle: Duration,
    pub max_wait: Duration,
    /// How often to scan the roots again; `None` for never.
    pub rescan: Option<Duration>,
    /// Watch paths plus the folders of the rules, without duplicates.
    pub roots: Vec<Root>,
    pub rules: Vec<Arc<Rule>>,
    /// Complete sentences naming the rule, for things that are allowed but
    /// surely not meant.
    pub warnings: Vec<String>,
    /// The trash in the data folder, as `dirs` spells it and as it really is.
    home_trash: Vec<PathBuf>,
    /// Every root as configured and, where that differs, as the file system
    /// names it: some backends report the latter.
    spellings: Vec<PathBuf>,
    /// How many folder levels below a root still count.
    max_depth: usize,
    ignore: Vec<Pattern>,
}

impl Plan {
    /// Checks the whole configuration. The error lists every problem, one per
    /// line, each naming its rule.
    pub fn compile(config: &Config) -> Result<Self, String> {
        let watcher = &config.watcher;
        let mut errors = Vec::new();
        let mut warnings = Vec::new();
        let rules = compile_rules(config, &mut errors, &mut warnings);
        let rescan = watcher.rescan.or_else(|| {
            config
                .rules
                .iter()
                .any(|rule| rule.is_on() && rule.older_than.is_some())
                .then_some(AGE_RESCAN)
        });
        if rescan.is_some_and(|every| every.is_zero()) {
            errors.push(
                "`watcher.rescan` must be longer than zero; remove it to turn it off".to_owned(),
            );
        }
        if !errors.is_empty() {
            return Err(errors.join("\n"));
        }

        let max_depth = if watcher.recursive { watcher.max_depth.unwrap_or(usize::MAX) } else { 0 };
        let folders = watched_folders(config, max_depth);
        let roots = folders
            .iter()
            .map(|(path, _)| Root {
                path: path.clone(),
                recursive: watcher.recursive,
            })
            .collect();
        let spellings = folders
            .into_iter()
            .flat_map(|(path, real)| {
                let real = real.filter(|real| *real != path);
                [Some(path), real].into_iter().flatten()
            })
            .collect();

        let settle = Duration::from_millis(watcher.settle_ms);
        Ok(Self {
            debounce: Duration::from_millis(watcher.debounce_ms),
            settle,
            // Any shorter and no file would ever count as settled.
            max_wait: Duration::from_secs(watcher.max_wait_secs).max(settle),
            rescan,
            roots,
            rules,
            warnings,
            home_trash: home_trash(),
            spellings,
            max_depth,
            ignore: watcher
                .ignore()
                .iter()
                .map(|p| Pattern::new(p))
                .collect(),
        })
    }

    /// Whether `path` lies in a watched folder, is not too deep, and is
    /// neither ignored nor rocas's own.
    pub fn admits(&self, path: &Path) -> bool {
        path.parent()
            .is_some_and(|folder| self.watches(folder))
            && !self.ignores(path)
    }

    /// Whether the name of `path` is ignored, it is in a trash or it is
    /// rocas's own, wherever it lies.
    pub fn ignores(&self, path: &Path) -> bool {
        is_work(path)
            || self.is_trash(path)
            || path.file_name().is_some_and(|name| {
                let name = name.to_string_lossy();
                self.ignore
                    .iter()
                    .any(|p| p.matches(&name))
            })
    }

    /// The first rule that takes `file`, unless the file is already where
    /// that rule would put it. Does not check [`admits`](Self::admits).
    pub fn rule_for(&self, file: &File<'_>, now: SystemTime) -> Option<&Arc<Rule>> {
        self.rules
            .iter()
            .find(|rule| rule.matches(file, now))
            .filter(|rule| !rule.is_home(file))
    }

    /// Every file under `root` that [`admits`](Self::admits) lets through.
    /// Unreadable folders are logged and skipped. Links to folders are not
    /// followed; only a watched folder may itself be one.
    pub fn scan(&self, root: &Path) -> Vec<PathBuf> {
        let mut files = Vec::new();
        // A new link below a watched folder is scanned like a new folder.
        if fs::symlink_metadata(root).is_ok_and(|meta| meta.is_symlink())
            && !self
                .spellings
                .iter()
                .any(|watched| same_path(watched, root))
        {
            return files;
        }
        let mut folders = vec![root.to_path_buf()];
        while let Some(folder) = folders.pop() {
            let entries = match fs::read_dir(&folder) {
                Ok(entries) => entries,
                Err(e) => {
                    log::warn!("Cannot look into '{}': {e}", folder.display());
                    continue;
                },
            };
            for entry in entries.flatten() {
                let Ok(kind) = entry.file_type() else { continue };
                let path = entry.path();
                if kind.is_dir() {
                    if self.watches(&path) && !is_work(&path) && !self.is_trash(&path) {
                        folders.push(path);
                    }
                } else if !(kind.is_symlink() && path.is_dir()) && self.admits(&path) {
                    files.push(path);
                }
            }
        }
        files
    }

    /// Whether `path` is a trash or lies in one. Taking a file from there
    /// undoes its removal, and a rule that trashes it would do so for ever.
    fn is_trash(&self, path: &Path) -> bool {
        path.components()
            .any(|part| is_trash_name(part.as_os_str()))
            || self
                .home_trash
                .iter()
                .any(|trash| below(path, trash).is_some())
    }

    /// Whether files directly in `folder` are watched.
    fn watches(&self, folder: &Path) -> bool {
        self.spellings
            .iter()
            .any(|root| below(folder, root).is_some_and(|rest| rest.count() <= self.max_depth))
    }
}

/// Compiles every rule and gives each a name of its own, noting what is wrong
/// in `errors` and what is surely not meant in `warnings`.
fn compile_rules(
    config: &Config,
    errors: &mut Vec<String>,
    warnings: &mut Vec<String>,
) -> Vec<Arc<Rule>> {
    let names: Vec<Option<&str>> = config
        .rules
        .iter()
        .map(|rule| {
            rule.name
                .as_deref()
                .filter(|name| !name.is_empty())
        })
        .collect();
    let label = |index: usize| {
        let number = index + 1;
        names[index]
            .map_or_else(|| format!("rule {number}"), |name| format!("rule {number} (\"{name}\")"))
    };
    let mut rules: Vec<Arc<Rule>> = Vec::with_capacity(config.rules.len());
    for (index, (rule, name)) in config
        .rules
        .iter()
        .zip(&names)
        .enumerate()
        .filter(|(_, (rule, _))| rule.is_on())
    {
        match Rule::compile(rule, config) {
            Ok(mut compiled) => {
                // The history tells rules apart by name.
                if name.is_none() || names[..index].contains(name) {
                    let base = compiled.name.clone();
                    let mut copy = 1;
                    while names.contains(&Some(compiled.name.as_str()))
                        || rules
                            .iter()
                            .any(|other| other.name == compiled.name)
                    {
                        copy += 1;
                        compiled.name = format!("{base} #{copy}");
                    }
                }
                if name.is_some() && names[..index].contains(name) {
                    warnings.push(format!(
                        "{}: an earlier rule has the same `name`; this one is called \"{}\" in \
                         the log.",
                        label(index),
                        compiled.name
                    ));
                }
                if compiled.never_matches() {
                    warnings.push(format!(
                        "{}: it has no condition, so it never takes a file; use `patterns = \
                         [\"*\"]` to take every file.",
                        label(index)
                    ));
                } else if let Some(first) = config.rules[..index]
                    .iter()
                    .position(|other| other.is_on() && same_conditions(other, rule))
                {
                    warnings.push(format!(
                        "{}: it never applies, because {} has the same conditions and comes \
                         first; change or remove one of them.",
                        label(index),
                        label(first)
                    ));
                }
                rules.push(Arc::new(compiled));
            },
            Err(error) => errors.push(format!("{}: {error}", label(index))),
        }
    }
    rules
}

/// Whether both rules take exactly the same files.
fn same_conditions(a: &RuleConfig, b: &RuleConfig) -> bool {
    a.folders == b.folders
        && a.patterns == b.patterns
        && a.exclude == b.exclude
        && a.kinds == b.kinds
        && a.min_size == b.min_size
        && a.max_size == b.max_size
        && a.older_than == b.older_than
        && a.newer_than == b.newer_than
}

fn home_trash() -> Vec<PathBuf> {
    let Some(data) = dirs::data_dir() else {
        return Vec::new();
    };
    let real = fs::canonicalize(&data)
        .ok()
        .filter(|real| *real != data);
    [Some(data), real]
        .into_iter()
        .flatten()
        .map(|data| data.join("Trash"))
        .collect()
}

/// Whether `name` is that of a trash or of a folder Windows keeps for itself.
fn is_trash_name(name: &OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    matches!(name, ".Trash" | ".Trashes" | "System Volume Information")
        || name.eq_ignore_ascii_case("$RECYCLE.BIN")
        || name
            .strip_prefix(".Trash-")
            .is_some_and(|uid| !uid.is_empty() && uid.bytes().all(|b| b.is_ascii_digit()))
}

/// The watch paths and rule folders that need a watch of their own, each as
/// configured and as it really is, if it exists.
fn watched_folders(config: &Config, max_depth: usize) -> Vec<(PathBuf, Option<PathBuf>)> {
    let folders = config
        .watcher
        .effective_paths()
        .into_iter()
        .chain(
            config
                .rules
                .iter()
                .filter(|rule| rule.is_on())
                .flat_map(|rule| &rule.folders)
                .map(|folder| paths::expand_home(folder)),
        );
    let covers = |root: &(PathBuf, Option<PathBuf>), folder: &(PathBuf, Option<PathBuf>)| {
        let (root, folder) = match (&root.1, &folder.1) {
            (Some(root), Some(folder)) => (root, folder),
            _ => (&root.0, &folder.0),
        };
        below(folder, root).is_some_and(|rest| rest.count() <= max_depth)
    };
    let mut watched: Vec<(PathBuf, Option<PathBuf>)> = Vec::new();
    for path in folders {
        let real = fs::canonicalize(&path).ok();
        let new = (path, real);
        if !watched
            .iter()
            .any(|root| covers(root, &new))
        {
            watched.retain(|other| !covers(&new, other));
            watched.push(new);
        }
    }
    watched
}

/// Whether two spellings name the same path; on Windows case and `\\?\` make
/// no difference.
pub fn same_path(a: &Path, b: &Path) -> bool {
    below(a, b).is_some_and(|rest| rest.count() == 0)
}

/// What is left of `path` inside `root`; `None` if it is not inside.
fn below<'a>(path: &'a Path, root: &Path) -> Option<std::path::Components<'a>> {
    let mut rest = path.components();
    for wanted in root.components() {
        if !same_component(rest.next()?, wanted) {
            return None;
        }
    }
    Some(rest)
}

#[cfg(not(windows))]
fn same_component(a: Component<'_>, b: Component<'_>) -> bool {
    a == b
}

#[cfg(windows)]
fn same_component(a: Component<'_>, b: Component<'_>) -> bool {
    use std::ffi::OsStr;
    use std::path::Prefix;

    fn same_name(a: &OsStr, b: &OsStr) -> bool {
        a.to_string_lossy()
            .chars()
            .flat_map(char::to_lowercase)
            .eq(b
                .to_string_lossy()
                .chars()
                .flat_map(char::to_lowercase))
    }

    let (Component::Prefix(a), Component::Prefix(b)) = (a, b) else {
        return same_name(a.as_os_str(), b.as_os_str());
    };
    match (a.kind(), b.kind()) {
        (Prefix::Disk(a) | Prefix::VerbatimDisk(a), Prefix::Disk(b) | Prefix::VerbatimDisk(b)) => {
            a.eq_ignore_ascii_case(&b)
        },
        (
            Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share),
            Prefix::UNC(other_server, other_share) | Prefix::VerbatimUNC(other_server, other_share),
        ) => same_name(server, other_server) && same_name(share, other_share),
        _ => a == b,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::{env, process};

    use super::*;

    const PDF: &str = "[[rules]]\npatterns = [\"*.pdf\"]\ndestination = \"/docs\"\n";

    fn config(watcher: &str, rules: &str) -> Config {
        let text = format!("[watcher]\nwatch_paths = [\"/in\"]\n{watcher}\n{rules}");
        forgeconf::from_str(&text, forgeconf::FileFormat::Toml).expect("test config is valid")
    }

    fn plan(watcher: &str, rules: &str) -> Plan {
        Plan::compile(&config(watcher, rules)).expect("test rules are valid")
    }

    #[test]
    fn a_rule_that_is_off_takes_nothing_and_blocks_nothing() {
        let off = "[[rules]]\nenabled = false\nfolders = [\"/other\"]\nolder_than = \"1d\"\n";
        // Not even its mistakes count: it does nothing, which is an error.
        let plan = plan("", &format!("{off}\n{PDF}enabled = false\n{PDF}"));
        assert_eq!(plan.rules.len(), 1);
        assert_eq!(roots(&plan), [Path::new("/in")]);
        assert_eq!(plan.rescan, None);
        assert_eq!(plan.warnings, Vec::<String>::new());
    }

    fn roots(plan: &Plan) -> Vec<&Path> {
        plan.roots
            .iter()
            .map(|root| root.path.as_path())
            .collect()
    }

    fn taker(plan: &Plan, path: &Path) -> Option<String> {
        let file = File {
            path,
            len: 1,
            modified: Some(SystemTime::UNIX_EPOCH),
        };
        plan.rule_for(&file, SystemTime::now())
            .map(|rule| rule.name.clone())
    }

    /// A new empty folder; the test removes it.
    fn temp() -> PathBuf {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let dir = env::temp_dir().join(format!(
            "rocas-plan-{}-{}",
            process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn unnamed_identical_rules_get_different_names() {
        let plan = plan("", &format!("{PDF}{PDF}{PDF}"));

        let base = plan.rules[0].name.clone();
        assert_eq!(plan.rules[1].name, format!("{base} #2"));
        assert_eq!(plan.rules[2].name, format!("{base} #3"));
    }

    #[test]
    fn a_repeated_name_is_numbered() {
        let rule = format!("{PDF}name = \"Papers\"\n");

        let plan = plan("", &format!("{rule}{rule}"));

        assert_eq!(plan.rules[0].name, "Papers");
        assert_eq!(plan.rules[1].name, "Papers #2");
    }

    #[test]
    fn every_problem_is_reported_on_its_own_line() {
        let idle = "[[rules]]\nname = \"Idle\"\npatterns = [\"*\"]\n";

        let error =
            Plan::compile(&config("rescan = \"0s\"", &format!("{idle}{idle}"))).unwrap_err();

        let lines: Vec<&str> = error.lines().collect();
        assert_eq!(lines.len(), 3, "{error}");
        assert!(lines[0].starts_with("rule 1 (\"Idle\")"), "{error}");
        assert!(lines[1].starts_with("rule 2 (\"Idle\")"), "{error}");
        assert!(lines[2].contains("`watcher.rescan`"), "{error}");
    }

    #[test]
    fn a_rule_without_conditions_takes_nothing_and_is_warned_about() {
        let plan = plan("", "[[rules]]\nname = \"old\"\npatterns = []\ndestination = \"/docs\"\n");

        assert_eq!(taker(&plan, Path::new("/in/a.pdf")), None);
        assert_eq!(plan.warnings.len(), 1);
        assert!(plan.warnings[0].starts_with("rule 1 (\"old\")"), "{}", plan.warnings[0]);
        assert!(plan.warnings[0].contains("patterns = [\"*\"]"), "{}", plan.warnings[0]);
    }

    #[test]
    fn a_rule_behind_one_with_the_same_conditions_is_warned_about() {
        let big = "[[rules]]\npatterns = [\"*.pdf\"]\nmin_size = \"1 MB\"\ndestination = \
                   \"/big\"\n";

        let plan = plan("", &format!("{PDF}{big}{PDF}"));

        assert_eq!(
            plan.warnings,
            ["rule 3: it never applies, because rule 1 has the same conditions and comes first; \
              change or remove one of them."]
        );
    }

    #[test]
    fn files_in_a_trash_are_not_admitted() {
        let plan = plan("recursive = true", PDF);

        for path in [
            "/in/.Trash/a.pdf",
            "/in/.Trashes/501/a.pdf",
            "/in/.Trash-1000/files/a.pdf",
            "/in/x/$Recycle.Bin/a.pdf",
            "/in/System Volume Information/a.pdf",
        ] {
            assert!(!plan.admits(Path::new(path)), "{path}");
            assert!(plan.ignores(Path::new(path)), "{path}");
        }
        assert!(plan.admits(Path::new("/in/.Trash-old/a.pdf")));
        assert!(plan.admits(Path::new("/in/Trash/a.pdf")));
    }

    #[test]
    fn the_trash_in_the_data_folder_is_not_admitted() {
        let data = dirs::data_dir().expect("tests run with a home directory");
        let mut config = config("recursive = true", PDF);
        config.watcher.watch_paths = vec![data.clone()];

        let plan = Plan::compile(&config).unwrap();

        assert!(
            !plan.admits(
                &data
                    .join("Trash")
                    .join("files")
                    .join("a.pdf")
            )
        );
        assert!(plan.admits(&data.join("Trashed").join("a.pdf")));
    }

    #[cfg(unix)]
    #[test]
    fn a_watched_link_is_scanned_and_a_link_below_it_is_not() {
        use std::os::unix::fs::symlink;

        let dir = temp();
        let real = dir.join("real");
        let root = dir.join("root");
        fs::create_dir(&real).unwrap();
        fs::create_dir(dir.join("outside")).unwrap();
        fs::write(real.join("a.pdf"), "x").unwrap();
        fs::write(dir.join("outside").join("b.pdf"), "x").unwrap();
        symlink(&real, &root).unwrap();
        symlink(dir.join("outside"), real.join("inner")).unwrap();
        let mut config = config("recursive = true", PDF);
        config.watcher.watch_paths = vec![root.clone()];
        let plan = Plan::compile(&config).unwrap();

        let watched = plan.scan(&root);
        let below = plan.scan(&root.join("inner"));
        let resolved = fs::canonicalize(&real)
            .unwrap()
            .join("a.pdf");
        fs::remove_dir_all(&dir).unwrap();

        assert_eq!(watched, [root.join("a.pdf")]);
        assert_eq!(below, Vec::<PathBuf>::new());
        assert!(plan.admits(&root.join("a.pdf")));
        assert!(plan.admits(&resolved));
    }

    #[test]
    fn rescans_only_when_asked_or_when_a_rule_waits_for_age() {
        let aged = format!("{PDF}older_than = \"7d\"\n");

        assert_eq!(plan("", PDF).rescan, None);
        assert_eq!(plan("", &aged).rescan, Some(Duration::from_secs(3600)));
        assert_eq!(plan("rescan = \"5m\"", &aged).rescan, Some(Duration::from_secs(300)));
    }

    #[test]
    fn rule_folders_are_watched_unless_already_covered() {
        let rules = format!("{PDF}folders = [\"/in/sub\", \"/other\", \"/in\"]\n");

        let flat = plan("", &rules);
        assert_eq!(roots(&flat), [Path::new("/in"), Path::new("/in/sub"), Path::new("/other")]);

        let deep = plan("recursive = true", &rules);
        assert_eq!(roots(&deep), [Path::new("/in"), Path::new("/other")]);
        assert!(
            deep.roots
                .iter()
                .all(|root| root.recursive)
        );
    }

    #[test]
    fn a_folder_below_max_depth_is_not_covered() {
        let rules = format!("{PDF}folders = [\"/in/a\", \"/in/a/b\"]\n");

        let plan = plan("recursive = true\nmax_depth = 1", &rules);

        assert_eq!(roots(&plan), [Path::new("/in"), Path::new("/in/a/b")]);
    }

    #[test]
    fn only_the_folder_itself_unless_recursive() {
        let plan = plan("max_depth = 5", PDF);

        assert!(plan.admits(Path::new("/in/a.pdf")));
        assert!(!plan.admits(Path::new("/in/x/a.pdf")));
        assert!(!plan.admits(Path::new("/in")));
        assert!(!plan.admits(Path::new("/elsewhere/a.pdf")));
    }

    #[test]
    fn max_depth_counts_folder_levels() {
        let plan = plan("recursive = true\nmax_depth = 1", PDF);

        assert!(plan.admits(Path::new("/in/a.pdf")));
        assert!(plan.admits(Path::new("/in/x/a.pdf")));
        assert!(!plan.admits(Path::new("/in/x/y/a.pdf")));
    }

    #[test]
    fn ignored_names_and_work_folders_are_not_admitted() {
        let plan = plan("recursive = true", PDF);

        assert!(!plan.admits(Path::new("/in/a.part")));
        assert!(!plan.admits(Path::new("/in/.~lock.a.odt#")));
        assert!(!plan.admits(Path::new("/in/.rocas-12-0/1/a.mp4")));
        assert!(!plan.admits(Path::new("/in/x/.rocas-12-0")));
        assert!(plan.admits(Path::new("/in/x/rocas-12.mp4")));
    }

    #[cfg(windows)]
    #[test]
    fn windows_spellings_of_a_path_are_the_same() {
        assert!(same_path(Path::new(r"\\?\C:\Users\Me"), Path::new("c:/users/me")));
        assert!(same_path(Path::new(r"\\?\UNC\Host\Share\a"), Path::new(r"\\host\share\A")));
        assert!(!same_path(Path::new(r"C:\a"), Path::new(r"D:\a")));
    }

    #[test]
    fn a_file_that_is_home_is_not_passed_on_to_later_rules() {
        let dir = temp();
        let docs = dir.join("docs");
        fs::create_dir(&docs).unwrap();
        fs::write(docs.join("a.pdf"), "x").unwrap();
        let rules = "[[rules]]\nname = \"pdf\"\npatterns = [\"*.pdf\"]\ndestination = \
                     \"/docs\"\n[[rules]]\nname = \"all\"\npatterns = [\"*\"]\ndestination = \
                     \"/all\"\n";
        let mut config = config("", rules);
        config.rules[0].destination = Some(docs.to_str().unwrap().to_owned());
        let plan = Plan::compile(&config).unwrap();

        let outside = taker(&plan, &dir.join("a.pdf"));
        let other = taker(&plan, &dir.join("a.txt"));
        let home = taker(&plan, &docs.join("a.pdf"));
        fs::remove_dir_all(&dir).unwrap();

        assert_eq!(outside.as_deref(), Some("pdf"));
        assert_eq!(other.as_deref(), Some("all"));
        assert_eq!(home, None);
    }

    #[test]
    fn scan_finds_admitted_files_only() {
        let dir = temp();
        for path in
            ["a.pdf", "b.part", "x/c.pdf", "x/y/d.pdf", ".rocas-1-0/1/e.pdf", ".Trash-1000/f.pdf"]
        {
            let path = dir.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "x").unwrap();
        }
        let mut config = config("recursive = true\nmax_depth = 1", PDF);
        config.watcher.watch_paths = vec![dir.clone()];

        let mut found = Plan::compile(&config)
            .unwrap()
            .scan(&dir);
        found.sort();
        fs::remove_dir_all(&dir).unwrap();

        assert_eq!(found, [dir.join("a.pdf"), dir.join("x/c.pdf")]);
    }
}
