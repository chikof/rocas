//! Which files are being handled, and what happens after a job: what is
//! recorded, held, retried or looked at again.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rocas_actions::Failure;
use rocas_system::stat::Stat;

use super::roots::spellings;
use crate::history::History;
use crate::rule::Rule;
use crate::tracker::{FsProbe, Tracker};
use crate::worker::Finished;

/// The first and the longest wait before a busy file is tried again.
const FIRST_BUSY_WAIT: Duration = Duration::from_secs(1);
const LAST_BUSY_WAIT: Duration = Duration::from_secs(60);

/// What the event loop remembers about jobs: which files are being worked on,
/// which were handled before and which are waiting for another program.
pub(super) struct Jobs {
    history: History,
    pub(super) running: HashMap<PathBuf, Running>,
    /// How long each busy file was last left alone.
    busy: HashMap<PathBuf, Duration>,
}

/// A file the pool has.
pub(super) struct Running {
    rule: Arc<Rule>,
    /// The rules the file had gone through before this one.
    rules: Vec<String>,
    /// It settled again while the job ran.
    again: bool,
    /// The folders the job is putting something into right now.
    folders: Vec<PathBuf>,
    /// The files it has placed and may still change, as [`canonical`] paths.
    current: HashSet<PathBuf>,
    /// Files that settled in one of those. They are looked at again once the
    /// history knows what was placed there.
    held: HashSet<PathBuf>,
}

/// `file` in its folder as the file system names it.
fn canonical(file: &Path) -> Option<PathBuf> {
    Some(
        fs::canonicalize(file.parent()?)
            .ok()?
            .join(file.file_name()?),
    )
}

impl Running {
    /// Whether the job puts something into the canonical `folder`.
    fn places_in(&self, folder: &Path) -> bool {
        let below = self
            .rule
            .actions
            .iter()
            .any(|action| action.places_folders());
        self.folders
            .iter()
            .filter_map(|placing| fs::canonicalize(placing).ok())
            .any(|placing| if below { folder.starts_with(&placing) } else { *folder == placing })
    }
}

/// What the tracker has to do after a job.
#[derive(Debug)]
pub(super) struct After {
    /// Files that settled while they could not be handed over, and the job's
    /// own if it has to be looked at again.
    pub(super) look: Vec<PathBuf>,
    /// A busy file, and how long to leave it alone.
    pub(super) retry: Option<(PathBuf, Duration)>,
}

impl Jobs {
    pub(super) fn new(history: History) -> Self {
        Self {
            history,
            running: HashMap::new(),
            busy: HashMap::new(),
        }
    }

    /// Whether to hand the settled file to the pool. If so, it counts as
    /// running until [`finish`](Self::finish).
    pub(super) fn start(&mut self, path: &Path, stat: &Stat, rule: &Arc<Rule>) -> bool {
        if let Some(running) = self.running.get_mut(path) {
            running.again = true;
            return false;
        }
        if self
            .history
            .is_done(path, stat, &rule.name)
        {
            log::debug!("{}: '{}' was handled already", rule.name, path.display());
            return false;
        }
        if let Some(running) = self.placing_around(path) {
            running.held.insert(path.to_path_buf());
            return false;
        }
        let running = Running {
            rule: Arc::clone(rule),
            rules: self.history.rules(path, stat),
            again: false,
            folders: Vec::new(),
            current: HashSet::new(),
            held: HashSet::new(),
        };
        self.running
            .insert(path.to_path_buf(), running);
        true
    }

    /// A running job that is putting things where `file` is.
    fn placing_around(&mut self, file: &Path) -> Option<&mut Running> {
        if self
            .running
            .values()
            .all(|running| running.folders.is_empty() && running.current.is_empty())
        {
            return None;
        }
        let file = canonical(file)?;
        let folder = file.parent()?;
        self.running
            .values_mut()
            .find(|running| running.current.contains(&file) || running.places_in(folder))
    }

    /// Notes that the job for `job` is about to put something into `folder`.
    pub(super) fn placing(&mut self, job: &Path, folder: PathBuf) {
        if let Some(running) = self.running.get_mut(job)
            && !running.folders.contains(&folder)
        {
            running.folders.push(folder);
        }
    }

    /// Takes in a placing step that is done. What it put somewhere is recorded
    /// right away, so that only the files the rule goes on with stay held.
    /// Returns the held files to look at again.
    pub(super) fn placed(
        &mut self,
        job: &Path,
        left: &[PathBuf],
        current: &[PathBuf],
        admits: impl Fn(&Path) -> bool,
    ) -> HashSet<PathBuf> {
        let Some(running) = self.running.get_mut(job) else { return HashSet::new() };
        running.folders.clear();
        // The job's own path was not placed by it, and is held anyway.
        let current = current
            .iter()
            .filter(|path| *path != job);
        running.current.extend(
            current
                .clone()
                .filter_map(|path| canonical(path)),
        );
        let held = std::mem::take(&mut running.held);
        let mut rules = running.rules.clone();
        add_rule(&mut rules, &running.rule.name);
        for path in left.iter().chain(current) {
            if let Some(stat) = watched_stat(path, &admits) {
                self.history
                    .record(path, &stat, rules.clone());
            }
        }
        held
    }

    /// Takes in how a job went. `admits` says whether a path it left is in a
    /// watched folder.
    pub(super) fn finish(&mut self, done: &Finished, admits: impl Fn(&Path) -> bool) -> After {
        let Running { mut rules, again, held, .. } = self
            .running
            .remove(&done.path)
            .expect("only what start() handed out finishes");
        let mut after = After {
            look: held.into_iter().collect(),
            retry: None,
        };
        let rule = done.rule.name.as_str();
        let path = done.path.display();
        let failed = match &done.outcome.result {
            Ok(()) => false,
            Err(Failure::Gone) => {
                log::debug!("{rule}: '{path}' was gone before the rule got to it");
                false
            },
            Err(Failure::Skipped(why)) => {
                log::info!("{rule}: skipped '{path}': {why}");
                true
            },
            Err(Failure::Failed(why)) => {
                log::error!("{rule}: '{path}' failed: {why}");
                true
            },
            Err(Failure::Busy(error)) => {
                let wait = if let Some(last) = self.busy.get(&done.path) {
                    (*last * 2).min(LAST_BUSY_WAIT)
                } else {
                    log::info!(
                        "{rule}: '{path}' is in use by another program, trying again: {error}"
                    );
                    FIRST_BUSY_WAIT
                };
                self.busy
                    .insert(done.path.clone(), wait);
                after.retry = Some((done.path.clone(), wait));
                return after;
            },
            Err(Failure::Cancelled) => return after,
            Err(Failure::Changed) => {
                log::debug!("{rule}: '{path}' changed while its rule worked on it");
                false
            },
        };
        self.busy.remove(&done.path);
        // In another state than the one the rule saw, it is a new file, unless
        // the rule itself made it so: recording that stops it from looping.
        let new_file =
            !done.outcome.own_doing && Stat::of(&done.path).is_ok_and(|now| done.seen != Some(now));
        if again || new_file {
            after.look.push(done.path.clone());
        }

        add_rule(&mut rules, rule);
        for left in &done.outcome.left {
            if new_file && *left == done.path {
                continue;
            }
            // The state it is in now: a program may have changed it in place,
            // and that must not count as a new file.
            let Some(stat) = watched_stat(left, &admits) else { continue };
            if failed && *left == done.path {
                self.history
                    .record_failure(left, &stat, rule);
            } else {
                self.history
                    .record(left, &stat, rules.clone());
            }
        }
        after
    }

    /// Starts the backoff over for busy files that are gone.
    pub(super) fn forget_gone(&mut self, paths: &[PathBuf]) {
        for path in paths {
            if self.busy.contains_key(path) && fs::symlink_metadata(path).is_err() {
                self.busy.remove(path);
            }
        }
    }
}

fn add_rule(rules: &mut Vec<String>, rule: &str) {
    if !rules.iter().any(|r| r == rule) {
        rules.push(rule.to_string());
    }
}

/// The state of a file a rule left, if it is one in a watched folder.
fn watched_stat(path: &Path, admits: impl Fn(&Path) -> bool) -> Option<Stat> {
    // The rule may reach a watched folder through a link.
    let watched = admits(path)
        || spellings(path)
            .iter()
            .any(|real| admits(real));
    if !watched {
        return None;
    }
    Stat::of(path)
        .ok()
        .filter(|stat| stat.is_file)
}

/// How many files arrived that will not be handled before rocas ends: those of
/// jobs still waiting, held or still settling, and the `stopped` ones.
pub(super) fn unhandled(jobs: &Jobs, tracker: &Tracker, mut files: HashSet<PathBuf>) -> usize {
    for (path, running) in &jobs.running {
        files.insert(path.clone());
        files.extend(running.held.iter().cloned());
    }
    files.extend(
        tracker
            .unsettled(&FsProbe)
            .filter(|file| {
                !jobs
                    .history
                    .is_done(&file.path, &file.stat, &file.rule.name)
            })
            .map(|file| file.path),
    );
    files.retain(|file| fs::symlink_metadata(file).is_ok());
    files.len()
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::time::Instant;

    use rocas_actions::Outcome;

    use super::super::testing::Temp;
    use super::*;
    use crate::config::Config;
    use crate::plan::Plan;

    fn rule(name: &str, actions: &str) -> Arc<Rule> {
        let toml = format!("[[rules]]\nname = '{name}'\npatterns = ['*']\nactions = [{actions}]\n");
        let config: Config = forgeconf::from_str(&toml, forgeconf::FileFormat::Toml).unwrap();
        Arc::new(Rule::compile(&config.rules[0], &config).unwrap())
    }

    fn stat(path: &Path) -> Stat {
        Stat::of(path).unwrap()
    }

    fn finished(
        path: &Path,
        rule: &Arc<Rule>,
        left: &[&Path],
        result: Result<(), Failure>,
    ) -> Finished {
        Finished {
            path: path.to_path_buf(),
            // As if the file settled the way it is now.
            seen: Stat::of(path).ok(),
            rule: Arc::clone(rule),
            outcome: Outcome {
                left: left
                    .iter()
                    .copied()
                    .map(Path::to_path_buf)
                    .collect(),
                own_doing: false,
                result,
            },
        }
    }

    /// Hands the file out and fails it as busy; the wait in seconds.
    fn busy(jobs: &mut Jobs, path: &Path, rule: &Arc<Rule>) -> u64 {
        assert!(jobs.start(path, &stat(path), rule));
        let failure = Failure::Busy(io::Error::other("in use"));
        let after = jobs.finish(&finished(path, rule, &[path], Err(failure)), |_| true);
        after.retry.unwrap().1.as_secs()
    }

    #[test]
    fn a_busy_file_waits_twice_as_long_each_time_up_to_a_minute() {
        let temp = Temp::new();
        let file = temp.file("a");
        let rule = rule("r", "'trash'");
        let mut jobs = Jobs::new(History::in_memory());

        let waits: Vec<u64> = (0..8)
            .map(|_| busy(&mut jobs, &file, &rule))
            .collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 32, 60, 60]);

        assert!(jobs.start(&file, &stat(&file), &rule));
        jobs.finish(&finished(&file, &rule, &[&file], Ok(())), |_| true);
        fs::write(&file, "changed").unwrap();
        assert_eq!(busy(&mut jobs, &file, &rule), 1);
    }

    #[test]
    fn a_busy_file_that_is_gone_starts_over() {
        let temp = Temp::new();
        let file = temp.file("a");
        let rule = rule("r", "'trash'");
        let mut jobs = Jobs::new(History::in_memory());
        assert_eq!(busy(&mut jobs, &file, &rule), 1);

        fs::remove_file(&file).unwrap();
        jobs.forget_gone(std::slice::from_ref(&file));
        temp.file("a");

        assert_eq!(busy(&mut jobs, &file, &rule), 1);
    }

    #[test]
    fn a_file_that_settles_while_its_job_runs_is_looked_at_again_afterwards() {
        let temp = Temp::new();
        let file = temp.file("a");
        let rule = rule("r", "'trash'");
        let mut jobs = Jobs::new(History::in_memory());

        assert!(jobs.start(&file, &stat(&file), &rule));
        assert!(!jobs.start(&file, &stat(&file), &rule));
        let after = jobs.finish(&finished(&file, &rule, &[], Ok(())), |_| true);

        assert_eq!(after.look, std::slice::from_ref(&file));
        assert!(jobs.start(&file, &stat(&file), &rule));
    }

    #[test]
    fn watched_files_a_rule_leaves_inherit_the_rules_of_the_source() {
        let temp = Temp::new();
        let (source, copy, outside) = (temp.file("a"), temp.file("b"), temp.file("c"));
        let second = rule("second", "'trash'");
        let mut history = History::in_memory();
        history.record(&source, &stat(&source), vec!["first".into()]);
        let mut jobs = Jobs::new(history);

        assert!(jobs.start(&source, &stat(&source), &second));
        let done = finished(&source, &second, &[&source, &copy, &outside], Ok(()));
        jobs.finish(&done, |path| path.file_name() != outside.file_name());

        for path in [&source, &copy] {
            assert_eq!(jobs.history.rules(path, &stat(path)), ["first", "second"]);
            assert!(!jobs.start(path, &stat(path), &second));
        }
        assert!(jobs.start(&outside, &stat(&outside), &second));
    }

    #[test]
    fn a_failed_or_skipped_file_is_not_tried_again() {
        let temp = Temp::new();
        let rule = rule("r", "'trash'");
        let mut jobs = Jobs::new(History::in_memory());
        for (name, failure) in [
            ("failed", Failure::Failed("broken".into())),
            ("skipped", Failure::Skipped("name taken".into())),
        ] {
            let file = temp.file(name);
            assert!(jobs.start(&file, &stat(&file), &rule));
            jobs.finish(&finished(&file, &rule, &[&file], Err(failure)), |_| true);
            assert!(!jobs.start(&file, &stat(&file), &rule), "{name}");
        }
    }

    #[test]
    fn a_cancelled_job_is_not_recorded() {
        let temp = Temp::new();
        let file = temp.file("a");
        let rule = rule("r", "'trash'");
        let mut jobs = Jobs::new(History::in_memory());

        assert!(jobs.start(&file, &stat(&file), &rule));
        let done = finished(&file, &rule, &[&file], Err(Failure::Cancelled));
        jobs.finish(&done, |_| true);

        assert!(jobs.start(&file, &stat(&file), &rule));
    }

    #[test]
    fn a_file_changed_during_its_job_is_handled_again() {
        let temp = Temp::new();
        let rule = rule("r", "'trash'");
        for (name, result) in [("done", Ok(())), ("refused", Err(Failure::Changed))] {
            let file = temp.file(name);
            let mut jobs = Jobs::new(History::in_memory());
            assert!(jobs.start(&file, &stat(&file), &rule));
            let done = finished(&file, &rule, &[&file], result);
            fs::write(&file, "new content").unwrap();

            let after = jobs.finish(&done, |_| true);

            assert_eq!(after.look, std::slice::from_ref(&file), "{name}");
            assert!(jobs.start(&file, &stat(&file), &rule), "{name}");
        }
    }

    #[test]
    fn what_the_rule_made_of_its_file_is_not_handled_again() {
        let temp = Temp::new();
        let file = temp.file("a");
        let rule = rule("r", "'trash'");
        let mut jobs = Jobs::new(History::in_memory());
        assert!(jobs.start(&file, &stat(&file), &rule));
        let mut done = finished(&file, &rule, &[&file], Ok(()));
        done.outcome.own_doing = true;
        fs::write(&file, "edited by the program").unwrap();

        let after = jobs.finish(&done, |_| true);

        assert_eq!(after.look, Vec::<PathBuf>::new());
        assert!(!jobs.start(&file, &stat(&file), &rule));
    }

    #[test]
    fn a_file_that_was_still_changing_is_looked_at_again() {
        let temp = Temp::new();
        let file = temp.file("a");
        let rule = rule("r", "'trash'");
        let mut jobs = Jobs::new(History::in_memory());
        assert!(jobs.start(&file, &stat(&file), &rule));
        let mut done = finished(&file, &rule, &[&file], Ok(()));
        done.seen = None;

        let after = jobs.finish(&done, |_| true);

        assert_eq!(after.look, std::slice::from_ref(&file));
        assert!(jobs.start(&file, &stat(&file), &rule));
    }

    #[test]
    fn files_where_a_job_puts_things_are_held_until_it_ends() {
        let temp = Temp::new();
        let source = temp.file("a");
        fs::create_dir(temp.0.join("out")).unwrap();
        let placed = temp.file("out/b");
        let other = temp.file("c");
        let (first, second) = (rule("first", "'trash'"), rule("second", "'trash'"));
        let mut jobs = Jobs::new(History::in_memory());

        assert!(jobs.start(&source, &stat(&source), &first));
        jobs.placing(&source, temp.0.join("out"));
        assert!(!jobs.start(&placed, &stat(&placed), &second));
        assert!(!jobs.start(&placed, &stat(&placed), &second));
        assert!(jobs.start(&other, &stat(&other), &second));

        let after = jobs.finish(&finished(&source, &first, &[], Ok(())), |_| true);
        assert_eq!(after.look, std::slice::from_ref(&placed));
        assert!(jobs.start(&placed, &stat(&placed), &second));
        let after = jobs.finish(&finished(&other, &second, &[], Ok(())), |_| true);
        assert_eq!(after.look, Vec::<PathBuf>::new());
    }

    #[test]
    fn only_extract_holds_the_folders_below() {
        let temp = Temp::new();
        let source = temp.file("a");
        fs::create_dir_all(temp.0.join("out/tree")).unwrap();
        let deep = temp.file("out/tree/b");
        for (action, held) in [("'trash'", false), ("{ extract = {} }", true)] {
            let rule = rule("r", action);
            let mut jobs = Jobs::new(History::in_memory());
            assert!(jobs.start(&source, &stat(&source), &rule));
            jobs.placing(&source, temp.0.join("out"));

            assert_eq!(!jobs.start(&deep, &stat(&deep), &rule), held, "{action}");
        }
    }

    #[test]
    fn a_placing_step_that_is_done_holds_only_what_the_rule_works_on() {
        let temp = Temp::new();
        let source = temp.file("a");
        let rule = rule("r", "'trash'");
        let mut jobs = Jobs::new(History::in_memory());
        assert!(jobs.start(&source, &stat(&source), &rule));

        jobs.placing(&source, temp.0.clone());
        let (renamed, copy) = (temp.file("big-a"), temp.file("copy"));
        let unrelated = temp.file("note");
        for file in [&renamed, &copy, &unrelated] {
            assert!(!jobs.start(file, &stat(file), &rule));
        }
        let look = jobs.placed(
            &source,
            std::slice::from_ref(&copy),
            std::slice::from_ref(&renamed),
            |_| true,
        );

        assert_eq!(look, HashSet::from([renamed.clone(), copy.clone(), unrelated.clone()]));
        // What was placed is on record; the rest is free to go.
        assert!(!jobs.start(&copy, &stat(&copy), &rule));
        assert!(!jobs.start(&renamed, &stat(&renamed), &rule));
        assert!(jobs.start(&unrelated, &stat(&unrelated), &rule));
        // The program edits the renamed file in place.
        fs::write(&renamed, "edited").unwrap();
        assert!(!jobs.start(&renamed, &stat(&renamed), &rule));
        let done = finished(&source, &rule, &[&renamed, &copy], Ok(()));
        let after = jobs.finish(&done, |_| true);
        assert_eq!(after.look, std::slice::from_ref(&renamed));
        assert!(!jobs.start(&renamed, &stat(&renamed), &rule));
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_is_held_however_it_is_spelled() {
        let temp = Temp::new();
        let source = temp.file("a");
        fs::create_dir(temp.0.join("real")).unwrap();
        std::os::unix::fs::symlink(temp.0.join("real"), temp.0.join("link")).unwrap();
        let placed = temp.file("real/b");
        let rule = rule("r", "'trash'");
        let mut jobs = Jobs::new(History::in_memory());

        assert!(jobs.start(&source, &stat(&source), &rule));
        jobs.placing(&source, temp.0.join("link"));

        assert!(!jobs.start(&placed, &stat(&placed), &rule));
    }

    #[test]
    fn queued_held_and_settling_files_count_as_unhandled() {
        let temp = Temp::new();
        let (queued, held, settling) = (temp.file("a"), temp.file("b"), temp.file("c"));
        let toml = format!(
            "[watcher]\nwatch_paths = ['{}']\n[[rules]]\npatterns = ['*']\nactions = ['trash']\n",
            temp.0.display()
        );
        let config: Config = forgeconf::from_str(&toml, forgeconf::FileFormat::Toml).unwrap();
        let mut tracker = Tracker::new(Plan::compile(&config).unwrap());
        let rule = rule("r", "'trash'");
        let mut jobs = Jobs::new(History::in_memory());

        assert!(jobs.start(&queued, &stat(&queued), &rule));
        jobs.placing(&queued, temp.0.clone());
        assert!(!jobs.start(&held, &stat(&held), &rule));
        tracker.admit(settling, Instant::now(), &FsProbe);

        assert_eq!(unhandled(&jobs, &tracker, HashSet::new()), 3);
    }
}
