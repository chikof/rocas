//! A rule ready to run: conditions checked, actions compiled.

use std::borrow::Cow;
use std::cell::OnceCell;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use rocas_actions::files::PlaceConfig;
use rocas_actions::kind::Kind;
use rocas_actions::options::Short;
use rocas_actions::{Action, ActionConfig, Context, Outcome, Steps};
use rocas_system::mover::OnConflict;
use rocas_system::paths;
use rocas_system::stat::Stat;

use crate::config::{Config, RuleConfig};
use crate::pattern::Pattern;

/// What the conditions of a rule look at.
#[derive(Debug, Clone, Copy)]
pub struct File<'a> {
    pub path: &'a Path,
    pub len: u64,
    pub modified: Option<SystemTime>,
}

#[derive(Debug)]
pub struct Rule {
    /// The configured name, else one made from the conditions. Unique among
    /// the rules of a plan: the history and the log identify rules by it.
    pub name: String,
    pub actions: Vec<Box<dyn Action>>,
    /// For results that no action placed.
    on_conflict: OnConflict,
    folders: Vec<PathBuf>,
    patterns: Vec<Pattern>,
    exclude: Vec<Pattern>,
    kinds: Vec<Kind>,
    min_size: Option<u64>,
    max_size: Option<u64>,
    older_than: Option<Duration>,
    newer_than: Option<Duration>,
    /// Without any condition the rule takes nothing, as `patterns = []` did
    /// in 2.x.
    unconditional: bool,
}

impl Rule {
    /// Checks and compiles `config`. `destination` becomes a last move.
    /// The error is one sentence for the user and does not name the rule.
    pub fn compile(rule: &RuleConfig, config: &Config) -> Result<Self, String> {
        if rule.actions.is_empty() && rule.destination.is_none() {
            return Err("it does nothing; add `actions` or `destination`".into());
        }
        if let (Some(min), Some(max)) = (rule.min_size, rule.max_size)
            && min > max
        {
            return Err(format!("`min_size` ({min}) is above `max_size` ({max})"));
        }
        let on_conflict = rule
            .on_conflict
            .unwrap_or(config.misc.on_conflict);
        // `destination` is a last move.
        let destination = rule
            .destination
            .clone()
            .map(|to| ActionConfig::Move(Short(PlaceConfig::from(to))));
        let actions = rule
            .actions
            .iter()
            .chain(&destination)
            .map(|action| action.compile(on_conflict))
            .collect::<Result<Vec<_>, _>>()?;
        if let Some((_, followed)) = actions.split_last()
            && let Some(why) = followed
                .iter()
                .find_map(|action| action.ends_rule())
        {
            return Err(why.into());
        }

        let compiled = |globs: &[String]| {
            globs
                .iter()
                .map(|glob| Pattern::new(glob))
                .collect()
        };
        let unconditional = rule.folders.is_empty()
            && rule.patterns.is_empty()
            && rule.exclude.is_empty()
            && rule.kinds.is_empty()
            && rule.min_size.is_none()
            && rule.max_size.is_none()
            && rule.older_than.is_none()
            && rule.newer_than.is_none();
        Ok(Self {
            name: rule
                .name
                .clone()
                .unwrap_or_else(|| describe(rule)),
            actions,
            on_conflict,
            folders: rule
                .folders
                .iter()
                .map(|path| paths::expand_home(path))
                .collect(),
            patterns: compiled(&rule.patterns),
            exclude: compiled(&rule.exclude),
            kinds: rule.kinds.clone(),
            min_size: rule.min_size.map(|size| size.0),
            max_size: rule.max_size.map(|size| size.0),
            older_than: rule.older_than,
            newer_than: rule.newer_than,
            unconditional,
        })
    }

    /// Whether the rule has no condition and so takes no file at all.
    pub const fn never_matches(&self) -> bool {
        self.unconditional
    }

    /// Whether every condition holds for `file` at `now`; never for a rule
    /// that has none.
    pub fn matches(&self, file: &File<'_>, now: SystemTime) -> bool {
        if self.unconditional
            || self
                .min_size
                .is_some_and(|min| file.len < min)
            || self
                .max_size
                .is_some_and(|max| file.len > max)
        {
            return false;
        }
        if self.older_than.is_some() || self.newer_than.is_some() {
            let Some(modified) = file.modified else {
                return false;
            };
            // A time in the future counts as just changed.
            let age = now
                .duration_since(modified)
                .unwrap_or_default();
            if self
                .older_than
                .is_some_and(|limit| age <= limit)
                || self
                    .newer_than
                    .is_some_and(|limit| age >= limit)
            {
                return false;
            }
        }
        let path = file.path;
        if !self.folders.is_empty()
            && !self
                .folders
                .iter()
                .any(|folder| is_below(path, folder))
        {
            return false;
        }
        if !self.kinds.is_empty()
            && !self
                .kinds
                .iter()
                .any(|kind| kind.contains(path))
        {
            return false;
        }

        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        let full: OnceCell<Cow<'_, str>> = OnceCell::new();
        let hits = |pattern: &Pattern| {
            if pattern.wants_full_path() {
                pattern.matches(full.get_or_init(|| slashed(path)))
            } else {
                pattern.matches(&name)
            }
        };
        (self.patterns.is_empty() || self.patterns.iter().any(hits))
            && !self.exclude.iter().any(hits)
    }

    /// Whether the rule does nothing but put `file` where it is already.
    pub fn is_home(&self, file: &File<'_>) -> bool {
        matches!(self.actions.as_slice(), [action] if action.is_home(file.path))
    }

    /// Runs the actions on `file`, which settled in the state `seen`; see
    /// [`rocas_actions::run()`].
    pub fn run(&self, file: &Path, seen: Option<Stat>, cx: &Context<'_>) -> Outcome {
        let steps = Steps {
            rule: &self.name,
            actions: &self.actions,
            on_conflict: self.on_conflict,
        };
        rocas_actions::run(steps, file, seen, cx)
    }

    /// Whether running it can take long (convert, extract, download, run), so
    /// it must not hold up quick rules.
    pub fn is_slow(&self) -> bool {
        self.actions
            .iter()
            .any(|action| action.is_slow())
    }

    /// Whether a file can come to match just by getting older.
    pub const fn waits_for_age(&self) -> bool {
        self.older_than.is_some()
    }
}

/// The name of a rule that was given none, made from its conditions.
pub fn describe(rule: &RuleConfig) -> String {
    let kinds = rule
        .kinds
        .iter()
        .map(|&kind| match kind {
            Kind::Audio => kind.as_str().to_owned(),
            _ => format!("{}s", kind.as_str()),
        })
        .collect::<Vec<_>>()
        .join(", ");
    let patterns = rule.patterns.join(", ");
    let mut name = match (kinds.is_empty(), patterns.is_empty()) {
        (false, false) => format!("{kinds} matching {patterns}"),
        (false, true) => kinds,
        (true, false) => patterns,
        (true, true) => "files".to_owned(),
    };
    if !rule.folders.is_empty() {
        let folders: Vec<_> = rule
            .folders
            .iter()
            .map(|path| path.to_string_lossy())
            .collect();
        name = format!("{name} in {}", folders.join(", "));
    }
    if !rule.exclude.is_empty() {
        name = format!("{name} except {}", rule.exclude.join(", "));
    }
    if let Some(size) = rule.min_size {
        name = format!("{name} of at least {size}");
    }
    if let Some(size) = rule.max_size {
        name = format!("{name} of at most {size}");
    }
    if let Some(age) = rule.older_than {
        name = format!("{name} older than {}", span(age));
    }
    if let Some(age) = rule.newer_than {
        name = format!("{name} newer than {}", span(age));
    }
    name
}

/// "7d", "90m", "45s": the largest unit that divides the time evenly.
fn span(time: Duration) -> String {
    let seconds = time.as_secs();
    let (unit, length) = [("d", 86_400), ("h", 3_600), ("m", 60)]
        .into_iter()
        .find(|&(_, length)| seconds >= length && seconds.is_multiple_of(length))
        .unwrap_or(("s", 1));
    format!("{}{unit}", seconds / length)
}

/// `path` with `/` between its parts, as patterns are written.
fn slashed(path: &Path) -> Cow<'_, str> {
    let text = path.to_string_lossy();
    if cfg!(windows) { text.replace('\\', "/").into() } else { text }
}

/// Whether `path` lies in `folder`, at any depth.
fn is_below(path: &Path, folder: &Path) -> bool {
    let mut parts = path.components();
    folder.components().all(|wanted| {
        parts
            .next()
            .is_some_and(|part| paths::same_part(part, wanted))
    }) && parts.next().is_some()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::UNIX_EPOCH;
    use std::{env, fs, process};

    use forgeconf::FileFormat;
    use rocas_actions::extract::ExtractConfig;
    use rocas_actions::options::Original;
    use rocas_actions::size::ByteSize;

    use super::*;

    fn compile(rule: &RuleConfig) -> Result<Rule, String> {
        let config = forgeconf::from_str("", FileFormat::Toml).expect("defaults are valid");
        Rule::compile(rule, &config)
    }

    /// A rule with the conditions of `conditions` that moves into `sorted`.
    fn rule(conditions: RuleConfig) -> Rule {
        compile(&RuleConfig {
            destination: Some("sorted".into()),
            ..conditions
        })
        .expect("test rule is valid")
    }

    fn globs(globs: &[&str]) -> Vec<String> {
        globs
            .iter()
            .map(|&glob| glob.to_owned())
            .collect()
    }

    fn takes(rule: &Rule, path: impl AsRef<Path>) -> bool {
        let file = File {
            path: path.as_ref(),
            len: 1,
            modified: None,
        };
        rule.matches(&file, UNIX_EPOCH)
    }

    #[test]
    fn patterns_ignore_case_and_exclude_wins() {
        let rule = rule(RuleConfig {
            patterns: globs(&["*.jpg"]),
            exclude: globs(&["*draft*"]),
            ..RuleConfig::default()
        });
        assert!(takes(&rule, "/in/IMG_1.JPG"));
        assert!(!takes(&rule, "/in/a Draft.jpg"));
        assert!(!takes(&rule, "/in/a.png"));
    }

    #[test]
    fn a_pattern_with_a_slash_sees_the_whole_path() {
        let rule = rule(RuleConfig {
            patterns: globs(&["**/scans/*.pdf"]),
            ..RuleConfig::default()
        });
        assert!(takes(
            &rule,
            Path::new("/in")
                .join("scans")
                .join("a.pdf")
        ));
        assert!(!takes(
            &rule,
            Path::new("/in")
                .join("other")
                .join("a.pdf")
        ));
    }

    #[test]
    fn without_patterns_any_name_is_taken() {
        let rule = rule(RuleConfig {
            kinds: vec![Kind::Video],
            ..RuleConfig::default()
        });
        assert!(takes(&rule, "/in/anything at all.MKV"));
        assert!(!takes(&rule, "/in/a.txt"));
    }

    #[cfg(unix)]
    #[test]
    fn a_name_that_is_not_utf8_still_matches() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let rule = rule(RuleConfig {
            patterns: globs(&["*.pdf"]),
            ..RuleConfig::default()
        });
        assert!(takes(&rule, OsStr::from_bytes(b"/in/x\xff.pdf")));
    }

    #[test]
    fn size_limits_are_inclusive() {
        let rule = rule(RuleConfig {
            min_size: Some(ByteSize(100)),
            max_size: Some(ByteSize(200)),
            ..RuleConfig::default()
        });
        for (len, expected) in [(99, false), (100, true), (200, true), (201, false)] {
            let file = File {
                path: Path::new("/in/a"),
                len,
                modified: None,
            };
            assert_eq!(rule.matches(&file, UNIX_EPOCH), expected, "{len}");
        }
    }

    #[test]
    fn age_limits_are_strict_and_need_a_known_time() {
        let minute = Some(Duration::from_secs(60));
        let older = rule(RuleConfig {
            older_than: minute,
            ..RuleConfig::default()
        });
        let newer = rule(RuleConfig {
            newer_than: minute,
            ..RuleConfig::default()
        });
        let now = UNIX_EPOCH + Duration::from_secs(1000);
        let at = |rule: &Rule, modified| {
            let file = File {
                path: Path::new("/in/a"),
                len: 1,
                modified,
            };
            rule.matches(&file, now)
        };
        let aged = |seconds| Some(now - Duration::from_secs(seconds));

        assert!(!at(&older, aged(60)));
        assert!(at(&older, aged(61)));
        assert!(at(&newer, aged(59)));
        assert!(!at(&newer, aged(60)));
        assert!(!at(&older, None));
        assert!(!at(&newer, None));
        let future = Some(now + Duration::from_secs(5));
        assert!(!at(&older, future));
        assert!(at(&newer, future));
    }

    #[test]
    fn folders_take_files_at_any_depth_below() {
        let rule = rule(RuleConfig {
            folders: vec!["/watched/Phone".into()],
            ..RuleConfig::default()
        });
        assert!(takes(&rule, "/watched/Phone/a.jpg"));
        assert!(takes(&rule, "/watched/Phone/x/y/a.jpg"));
        assert!(!takes(&rule, "/watched/a.jpg"));
        assert!(!takes(&rule, "/watched/PhoneBackup/a.jpg"));
        assert!(!takes(&rule, "/watched/Phone"));
        assert_eq!(takes(&rule, "/watched/phone/a.jpg"), cfg!(windows));
    }

    #[test]
    fn a_tilde_folder_is_in_the_home_directory() {
        let rule = rule(RuleConfig {
            folders: vec!["~/Phone".into()],
            ..RuleConfig::default()
        });
        let home = dirs::home_dir().expect("tests run with a home directory");
        assert!(takes(&rule, home.join("Phone").join("a.jpg")));
    }

    #[test]
    fn an_unnamed_rule_is_named_after_its_conditions() {
        let name = |conditions| rule(conditions).name;
        assert_eq!(
            name(RuleConfig {
                patterns: globs(&["*.pdf", "*.docx"]),
                ..RuleConfig::default()
            }),
            "*.pdf, *.docx"
        );
        assert_eq!(
            name(RuleConfig {
                kinds: vec![Kind::Video],
                ..RuleConfig::default()
            }),
            "videos"
        );
        assert_eq!(
            name(RuleConfig {
                kinds: vec![Kind::Image, Kind::Audio],
                patterns: globs(&["IMG_*"]),
                min_size: Some(ByteSize(1_000_000)),
                older_than: Some(Duration::from_hours(7 * 24)),
                ..RuleConfig::default()
            }),
            "images, audio matching IMG_* of at least 1 MB older than 7d"
        );
        assert_eq!(
            name(RuleConfig {
                name: Some("Mine".into()),
                patterns: globs(&["*"]),
                ..RuleConfig::default()
            }),
            "Mine"
        );
    }

    #[test]
    fn rules_that_cannot_work_are_refused() {
        let everything = || RuleConfig {
            patterns: globs(&["*"]),
            ..RuleConfig::default()
        };
        let error = |rule: RuleConfig| compile(&rule).expect_err("the rule is invalid");

        assert!(error(everything()).contains("destination"));
        assert!(
            error(RuleConfig {
                min_size: Some(ByteSize(2)),
                max_size: Some(ByteSize(1)),
                destination: Some("sorted".into()),
                ..everything()
            })
            .contains("min_size")
        );
        for last in [ActionConfig::Trash, ActionConfig::Delete] {
            let then_more = RuleConfig {
                actions: vec![last.clone(), ActionConfig::Trash],
                ..everything()
            };
            assert!(error(then_more).contains("leaves no file"));
            let then_destination = RuleConfig {
                actions: vec![last],
                destination: Some("sorted".into()),
                ..everything()
            };
            assert!(error(then_destination).contains("leaves no file"));
        }
    }

    #[test]
    fn a_rule_without_conditions_takes_nothing() {
        let rule = rule(RuleConfig::default());

        assert!(rule.never_matches());
        assert!(!takes(&rule, "/in/a.txt"));
    }

    #[test]
    fn nothing_can_follow_an_extract_that_removes_the_archive() {
        let extract = |original| ActionConfig::Extract(Short(ExtractConfig { to: None, original }));
        let build = |actions, destination: Option<&str>| {
            compile(&RuleConfig {
                patterns: globs(&["*.zip"]),
                actions,
                destination: destination.map(str::to_owned),
                ..RuleConfig::default()
            })
        };
        for original in [Original::Trash, Original::Delete] {
            for result in [
                build(vec![extract(original), ActionConfig::Trash], None),
                build(vec![extract(original)], Some("sorted")),
            ] {
                let error = result.expect_err("nothing is left after the extract");
                assert!(error.contains("extract = { to = ... }"), "{error}");
            }
            assert!(build(vec![extract(original)], None).is_ok());
        }
        assert!(build(vec![extract(Original::Keep)], Some("sorted")).is_ok());
    }

    /// A temporary folder holding `docs/a.txt` and an empty `other`.
    struct Tree(PathBuf);

    impl Tree {
        fn new() -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let root = env::temp_dir().join(format!("rocas-rule-{}-{n}", process::id()));
            fs::create_dir_all(root.join("docs")).expect("temp folder is writable");
            fs::create_dir(root.join("other")).expect("temp folder is writable");
            fs::write(root.join("docs").join("a.txt"), "a").expect("temp folder is writable");
            Self(root)
        }

        fn at_home(&self, rule: &RuleConfig) -> bool {
            let path = self.0.join("docs").join("a.txt");
            let file = File { path: &path, len: 1, modified: None };
            compile(rule)
                .expect("test rule is valid")
                .is_home(&file)
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn home_means_a_plain_move_to_the_folder_the_file_is_in() {
        let tree = Tree::new();
        let docs = tree
            .0
            .join("docs")
            .display()
            .to_string();
        let to = |destination: String| RuleConfig {
            patterns: globs(&["*"]),
            destination: Some(destination),
            ..RuleConfig::default()
        };

        assert!(tree.at_home(&to(docs.clone())));
        assert!(tree.at_home(&to(".".into())));
        assert!(
            !tree.at_home(&to(tree
                .0
                .join("other")
                .display()
                .to_string()))
        );
        assert!(
            !tree.at_home(&to(tree
                .0
                .join("missing")
                .display()
                .to_string()))
        );

        let with = |action| RuleConfig {
            patterns: globs(&["*"]),
            actions: vec![action],
            ..RuleConfig::default()
        };
        let place = PlaceConfig::from(docs.clone());
        assert!(tree.at_home(&with(ActionConfig::Move(Short(place.clone())))));
        assert!(!tree.at_home(&with(ActionConfig::Copy(Short(place.clone())))));
        let renaming = PlaceConfig { name: Some("b.txt".into()), ..place };
        assert!(!tree.at_home(&with(ActionConfig::Move(Short(renaming)))));
        let copy_first = RuleConfig {
            actions: vec![ActionConfig::Copy(Short(PlaceConfig::from(docs.clone())))],
            ..to(docs)
        };
        assert!(!tree.at_home(&copy_first));
    }

    #[test]
    fn a_folder_that_ends_in_the_relative_destination_is_home() {
        let tree = Tree::new();
        let to = |destination: &str| RuleConfig {
            patterns: globs(&["*"]),
            destination: Some(destination.into()),
            ..RuleConfig::default()
        };

        assert!(tree.at_home(&to("docs")));
        assert!(tree.at_home(&to("./docs/")));
        assert!(!tree.at_home(&to("ocs")));
        assert!(!tree.at_home(&to("docs/docs")));
        assert!(!tree.at_home(&to("other")));
    }

    #[cfg(unix)]
    #[test]
    fn home_sees_through_symlinks() {
        let tree = Tree::new();
        let link = tree.0.join("link");
        std::os::unix::fs::symlink(tree.0.join("docs"), &link).expect("symlinks work");
        assert!(tree.at_home(&RuleConfig {
            patterns: globs(&["*"]),
            destination: Some(link.display().to_string()),
            ..RuleConfig::default()
        }));
    }
}
