//! `rocas apply`: runs the rules once on the watched folders or the given
//! files, leaving the files of rocas itself alone.

use std::io::{self, Write};
use std::path::PathBuf;
use std::time::SystemTime;
use std::{fs, path};

use rocas_actions::{Context, Failure};
use rocas_engine::config::Config;
use rocas_engine::daemon::{HISTORY_FILE, LOCK_FILE};
use rocas_engine::error::AppError;
use rocas_engine::plan::Plan;
use rocas_engine::rule::File;
use rocas_system::process::Cancel;
use rocas_system::stat::Stat;
use rocas_system::{mover, paths};

use super::cancel_on_quit;
use crate::banner;

/// `rocas apply [PATH]... [--dry-run]`: runs the rules once on the files in
/// the watched folders, or on the given files and folders.
pub fn apply(
    config: &Config,
    plan: &Plan,
    paths: &[PathBuf],
    dry_run: bool,
) -> Result<(), AppError> {
    let cancel = cancel_on_quit()?;
    apply_to(config, plan, paths, dry_run, &cancel, &mut io::stdout())
}

fn apply_to(
    config: &Config,
    plan: &Plan,
    paths: &[PathBuf],
    dry_run: bool,
    cancel: &Cancel,
    out: &mut impl Write,
) -> Result<(), AppError> {
    let (files, mut failed) = collect(config, plan, paths);
    let cx = Context {
        tools: &config.tools,
        download: &config.download,
        cancel,
        placing: &|_| {},
    };
    let mut matched = 0;

    // The list is complete before the first rule runs, so results are not fed
    // back.
    for path in &files {
        if cancel.is_cancelled() {
            break;
        }
        let stat = match Stat::of(path) {
            Ok(stat) if stat.is_file => stat,
            Ok(_) => continue,
            Err(error) => {
                log::error!("Cannot read '{}': {error}", path.display());
                failed += 1;
                continue;
            },
        };
        let file = File {
            path,
            len: stat.len,
            modified: stat.modified,
        };
        let Some(rule) = plan.rule_for(&file, SystemTime::now()) else { continue };
        matched += 1;
        if dry_run {
            let _ = writeln!(out, "{}: {}: {}", path.display(), rule.name, banner::steps(rule));
            continue;
        }
        match rule.run(path, Some(stat), &cx).result {
            Ok(()) => {},
            Err(Failure::Cancelled) => break,
            Err(failure @ (Failure::Gone | Failure::Skipped(_))) => {
                log::warn!("{}: {}: {failure}", path.display(), rule.name);
            },
            Err(failure) => {
                log::error!("{}: {}: {failure}", path.display(), rule.name);
                failed += 1;
            },
        }
    }

    if cancel.is_cancelled() {
        return Err(AppError::Message("stopped".into()));
    }
    let total = files.len();
    let _ = if dry_run {
        writeln!(out, "{matched} of {total} file(s) match a rule; nothing was changed")
    } else {
        writeln!(out, "{matched} of {total} file(s) matched a rule, {failed} failed")
    };
    if failed > 0 {
        return Err(AppError::Message(format!("{failed} file(s) or folder(s) failed")));
    }
    Ok(())
}

/// The files `apply` looks at, in name order and each once, and how many
/// folders could not be read. A given folder is searched as deep as a watched
/// one would be.
fn collect(config: &Config, plan: &Plan, paths: &[PathBuf]) -> (Vec<PathBuf>, usize) {
    let watcher = &config.watcher;
    let max_depth = if watcher.recursive { watcher.max_depth.unwrap_or(usize::MAX) } else { 0 };
    let mut files = Vec::new();
    let mut unreadable = 0;
    if paths.is_empty() {
        for root in &plan.roots {
            files.extend(plan.scan(&root.path));
        }
    }
    for given in paths {
        let given = paths::expand_home(given);
        // Rules compare folders, so a relative path would match none.
        let given = path::absolute(&given).unwrap_or(given);
        if !given.is_dir() {
            files.push(given);
            continue;
        }
        let mut folders = vec![(given, 0)];
        while let Some((folder, depth)) = folders.pop() {
            let entries = match fs::read_dir(&folder) {
                Ok(entries) => entries,
                Err(error) => {
                    log::error!("Cannot read '{}': {error}", folder.display());
                    unreadable += 1;
                    continue;
                },
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if entry
                    .file_type()
                    .is_ok_and(|kind| kind.is_dir())
                {
                    if depth < max_depth {
                        folders.push((path, depth + 1));
                    }
                } else if !plan.ignores(&path) {
                    files.push(path);
                }
            }
        }
    }
    files.sort();
    files.dedup();
    let own = own_files(config);
    files.retain(|file| {
        let is_own = own
            .iter()
            .any(|own| mover::is_same_file(file, own));
        if is_own {
            log::warn!("Left alone: '{}' is one of rocas's own files", file.display());
        }
        !is_own
    });
    (files, unreadable)
}

/// The config, history, lock and log files that exist.
fn own_files(config: &Config) -> Vec<PathBuf> {
    let misc = &config.misc;
    let state = misc.state_dir();
    let log = misc.log_path();
    let rotated = (1..=misc.log_keep_files).map(|index| {
        let mut name = log.clone().into_os_string();
        name.push(format!(".{index}"));
        PathBuf::from(name)
    });
    [paths::config_file(), state.join(HISTORY_FILE), state.join(LOCK_FILE), log.clone()]
        .into_iter()
        .chain(rotated)
        .filter(|path| path.exists())
        .collect()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use forgeconf::FileFormat;

    use super::*;

    /// A temp folder holding `in/` with a few files; `out/` is the target.
    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            static N: AtomicU32 = AtomicU32::new(0);
            let root = std::env::temp_dir().join(format!(
                "rocas-commands-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(root.join("in/sub")).expect("temp folder");
            fs::create_dir_all(root.join("watched")).expect("temp folder");
            for name in ["in/b.txt", "in/a.txt", "in/sub/c.txt", "in/d.jpg", "in/e.txt.part"] {
                fs::write(root.join(name), name).expect("temp file");
            }
            Self(root)
        }

        /// The input folder is not watched: only the conditions decide.
        /// `settings` continues the `[watcher]` table.
        fn config(&self, settings: &str) -> Config {
            let text = format!(
                "[watcher]\nwatch_paths = ['{}']\n{settings}\n[[rules]]\nname = \"texts\"\n\
                 patterns = [\"*.txt*\", \"history\", \"rocas.*\"]\ndestination = '{}'\n",
                self.0.join("watched").display(),
                self.0.join("out").display(),
            );
            forgeconf::from_str(&text, FileFormat::Toml).expect("test config is valid")
        }

        fn apply(
            &self,
            settings: &str,
            paths: &[PathBuf],
            dry_run: bool,
        ) -> (Result<(), AppError>, Vec<String>) {
            let config = self.config(settings);
            let plan = Plan::compile(&config).expect("test rules are valid");
            let mut out = Vec::new();
            let result = apply_to(&config, &plan, paths, dry_run, &Cancel::default(), &mut out);
            let out = String::from_utf8(out).expect("UTF-8 output");
            (result, out.lines().map(str::to_owned).collect())
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_dry_run_lists_matches_in_name_order_and_changes_nothing() {
        let fixture = Fixture::new();
        let input = fixture.0.join("in");

        let (result, lines) =
            fixture.apply("recursive = true\n", std::slice::from_ref(&input), true);

        assert!(result.is_ok(), "{result:?}");
        let expected = [input.join("a.txt"), input.join("b.txt"), input.join("sub").join("c.txt")];
        assert_eq!(lines.len(), 4, "{lines:?}");
        for (line, path) in lines.iter().zip(&expected) {
            let start = format!("{}: texts: move to ", path.display());
            assert!(line.starts_with(&start), "{line}");
        }
        assert_eq!(lines[3], "3 of 4 file(s) match a rule; nothing was changed");
        assert!(
            expected
                .iter()
                .all(|path| path.is_file())
        );
        assert!(!fixture.0.join("out").exists());
    }

    #[test]
    fn apply_runs_the_rules_on_a_folder_and_skips_ignored_names() {
        let fixture = Fixture::new();
        let input = fixture.0.join("in");

        let (result, lines) =
            fixture.apply("recursive = true\n", std::slice::from_ref(&input), false);

        assert!(result.is_ok(), "{result:?}");
        assert_eq!(lines, ["3 of 4 file(s) matched a rule, 0 failed"]);
        for name in ["a.txt", "b.txt", "c.txt"] {
            assert!(
                fixture
                    .0
                    .join("out")
                    .join(name)
                    .is_file(),
                "{name}"
            );
        }
        assert!(!input.join("a.txt").exists());
        assert!(input.join("d.jpg").is_file());
        assert!(input.join("e.txt.part").is_file());
    }

    #[test]
    fn without_recursive_a_given_folder_is_not_searched_below() {
        let fixture = Fixture::new();
        let input = fixture.0.join("in");

        let (result, lines) = fixture.apply("", std::slice::from_ref(&input), false);

        assert!(result.is_ok(), "{result:?}");
        assert_eq!(lines, ["2 of 3 file(s) matched a rule, 0 failed"]);
        assert!(input.join("sub/c.txt").is_file());
    }

    #[test]
    fn apply_leaves_the_files_of_rocas_alone() {
        let fixture = Fixture::new();
        let input = fixture.0.join("in");
        let own = ["history", "rocas.lock", "rocas.log", "rocas.log.1"];
        for name in own {
            fs::write(input.join(name), name).expect("temp file");
        }
        let settings = format!("[misc]\nstate_dir = '{}'\n", input.display());
        let other_spelling = input
            .join("sub")
            .join("..")
            .join("history");

        let (result, lines) = fixture.apply(&settings, &[input.clone(), other_spelling], false);

        assert!(result.is_ok(), "{result:?}");
        assert_eq!(lines, ["2 of 3 file(s) matched a rule, 0 failed"]);
        for name in own {
            assert!(input.join(name).is_file(), "{name}");
        }
    }

    #[test]
    fn a_given_file_is_taken_even_when_its_name_is_ignored() {
        let fixture = Fixture::new();

        let (result, _) = fixture.apply("", &[fixture.0.join("in/e.txt.part")], false);

        assert!(result.is_ok(), "{result:?}");
        assert!(
            fixture
                .0
                .join("out/e.txt.part")
                .is_file()
        );
    }

    #[test]
    fn a_missing_file_fails_and_the_others_are_still_handled() {
        let fixture = Fixture::new();

        let (result, lines) =
            fixture.apply("", &[fixture.0.join("in/a.txt"), fixture.0.join("in/gone.txt")], false);

        assert!(result.is_err());
        assert_eq!(lines, ["1 of 2 file(s) matched a rule, 1 failed"]);
        assert!(fixture.0.join("out/a.txt").is_file());
    }
}
