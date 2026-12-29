//! Runs the steps of a rule one after another.
//!
//! A rule is all or nothing as far as that is possible: actions write their
//! results into a hidden work folder, and only when every action succeeded are
//! the results put in place and the originals removed. A failure leaves the
//! original where it was. What cannot be taken back is a `move`, `copy`,
//! `extract`, `trash` or `delete` that ran before the action that failed.
//!
//! A user's file is removed or replaced only while it is still in the state it
//! was in when it settled, give or take rocas's own moves. In doubt it stays.

use std::path::{Path, PathBuf};
use std::{fs, io};

use rocas_system::mover::{self, OnConflict, Placed};
use rocas_system::stat::Stat;
use rocas_system::trash;

use crate::action::{Action, Context, Failure, Item, Placing};
use crate::options::Original;
use crate::work::Work;

/// How a rule went for one file.
#[derive(Debug)]
pub struct Outcome {
    /// Every file the rule left on disk: the original if it is still there,
    /// copies, results.
    pub left: Vec<PathBuf>,
    /// Whether what is at the file's own path now may be the rule's doing: a
    /// result saved under that name, or what a `run` program made of it.
    pub own_doing: bool,
    pub result: Result<(), Failure>,
}

/// A file of the user's, or made from it, that an action is done with.
#[derive(Debug)]
struct Used {
    path: PathBuf,
    original: Original,
    /// The state it was last known in; `None` when rocas cannot vouch for it.
    known: Option<Stat>,
}

/// Whether the file is still in the state `known`, so that rocas may remove or
/// replace it.
fn unchanged(path: &Path, known: Option<Stat>) -> bool {
    known.is_some() && Stat::of(path).ok() == known
}

/// What saving a file under a path means for the files the rule is done with.
#[derive(Debug, PartialEq, Eq)]
enum Clash {
    None,
    /// The one at this index goes to the trash first.
    Trash(usize),
    /// The one at this index may be replaced.
    Replace(usize),
    /// The one at this index stays, so the file saved needs another name.
    Keep(usize),
}

/// `same` is [`mover::is_same_file`], a parameter so that tests can play a
/// filesystem that ignores case.
fn clash(
    used: &[Used],
    target: &Path,
    on_conflict: OnConflict,
    same: impl Fn(&Path, &Path) -> bool,
) -> Clash {
    let Some(at) = used
        .iter()
        .position(|used| same(&used.path, target))
    else {
        return Clash::None;
    };
    let Used { path, original, known } = &used[at];
    match original {
        Original::Keep if on_conflict == OnConflict::Overwrite => Clash::Keep(at),
        Original::Keep => Clash::None,
        _ if !unchanged(path, *known) => Clash::Keep(at),
        Original::Trash => Clash::Trash(at),
        Original::Delete => Clash::Replace(at),
    }
}

/// Deals with a file of the rule's that is about to be saved over at `target`.
/// Returns how to save there.
fn make_way(
    rule: &str,
    used: &mut Vec<Used>,
    target: &Path,
    on_conflict: OnConflict,
) -> io::Result<OnConflict> {
    Ok(match clash(used, target, on_conflict, mover::is_same_file) {
        Clash::None => on_conflict,
        Clash::Trash(at) => {
            trash::trash(&used.swap_remove(at).path)?;
            on_conflict
        },
        Clash::Replace(at) => {
            used.swap_remove(at);
            OnConflict::Overwrite
        },
        // It stays on the list: a later step must not replace it either.
        Clash::Keep(at) => {
            let why = if used[at].original == Original::Keep {
                "the rule keeps the original"
            } else {
                "it changed while the rule worked on it, or was still being written"
            };
            log::warn!(
                "{rule}: '{}' is not replaced ({why}), so the result gets another name",
                used[at].path.display()
            );
            OnConflict::Rename
        },
    })
}

/// The steps of a rule.
#[derive(Debug, Clone, Copy)]
pub struct Steps<'a> {
    /// The rule's name, for the log.
    pub rule: &'a str,
    pub actions: &'a [Box<dyn Action>],
    /// For results that no action placed.
    pub on_conflict: OnConflict,
}

/// Runs every step on `file`, logging what each one did. `seen` is the state in
/// which the file settled; `None` means it was still changing.
pub fn run(steps: Steps<'_>, file: &Path, seen: Option<Stat>, cx: &Context<'_>) -> Outcome {
    let home = file.parent().unwrap_or(Path::new("."));
    let mut chain = Chain {
        steps,
        file,
        cx,
        work: Work::new(home),
        used: Vec::new(),
        committed: false,
        left: Vec::new(),
        moved: Vec::new(),
        own_doing: false,
    };
    let first = Item {
        path: file.to_path_buf(),
        home: home.to_path_buf(),
    };
    let result = chain.run(first, seen);
    let Chain { mut left, moved, own_doing, .. } = chain;
    // A file the rule moved or renamed and then stopped at, or kept, is left by
    // it as much as a result is.
    for path in moved
        .iter()
        .map(PathBuf::as_path)
        .chain([file])
    {
        if !left.iter().any(|known| known == path) && fs::symlink_metadata(path).is_ok() {
            left.push(path.to_path_buf());
        }
    }
    Outcome { left, own_doing, result }
}

/// An item and the state rocas vouches for. Work files need none.
type Known = (Item, Option<Stat>);

/// A rule at work on one file.
struct Chain<'a> {
    steps: Steps<'a>,
    file: &'a Path,
    cx: &'a Context<'a>,
    work: Work,
    used: Vec<Used>,
    /// Once something cannot be taken back, trying the whole rule again would
    /// do it twice.
    committed: bool,
    left: Vec<PathBuf>,
    /// Where `move` and `rename` put files.
    moved: Vec<PathBuf>,
    own_doing: bool,
}

impl Chain<'_> {
    fn run(&mut self, first: Item, seen: Option<Stat>) -> Result<(), Failure> {
        if let Some(seen) = seen {
            match Stat::of(self.file) {
                Ok(now) if now == seen => {},
                Ok(_) => return Err(Failure::Changed),
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(Failure::Gone),
                Err(e) => return Err(e.into()),
            }
        }
        let mut items = vec![(first, seen)];
        for action in self.steps.actions {
            let mut next = Vec::with_capacity(items.len());
            for (item, known) in items {
                self.step(action.as_ref(), item, known, &mut next)?;
            }
            items = next;
        }
        for (item, _) in items {
            self.save(item)?;
        }
        self.dispose();
        Ok(())
    }

    /// Runs one action on one item and adds what it goes on with to `next`.
    fn step(
        &mut self,
        action: &dyn Action,
        item: Item,
        known: Option<Stat>,
        next: &mut Vec<Known>,
    ) -> Result<(), Failure> {
        if self.cx.cancel.is_cancelled() {
            return Err(Failure::Cancelled);
        }
        let in_work = self.work.contains(&item.path);
        let vouched = in_work || unchanged(&item.path, known);
        if action.removes_input() && !vouched {
            log::warn!(
                "{}: '{}' is not removed: it changed while the rule worked on it, or was still \
                 being written",
                self.steps.rule,
                item.path.display()
            );
            return Err(Failure::Changed);
        }
        let folder = action
            .places_into(&item)
            .map_err(|failure| settle(failure, self.committed))?
            .filter(|folder| !self.work.contains(folder));
        if let Some(folder) = &folder {
            (self.cx.placing)(Placing::Into(folder));
        }
        // It may be about to overwrite an earlier input.
        let spare = match action
            .replaces(&item)
            .map_err(|failure| settle(failure, self.committed))?
        {
            Some(target) => {
                make_way(self.steps.rule, &mut self.used, &target, OnConflict::Overwrite)
                    .map_err(|error| settle(error.into(), self.committed))?
                    == OnConflict::Rename
            },
            None => false,
        };
        // Only on the file's own path can a program leave something of its own
        // there; after a `move`, what shows up there is new.
        self.own_doing |= action.may_change_input() && item.path == self.file;
        let done = if spare {
            action.run_sparing(&item, &self.work, self.cx)
        } else {
            action.run(&item, &self.work, self.cx)
        }
        .map_err(|failure| settle(failure, self.committed))?;
        log::info!("{}: {}", self.steps.rule, done.note);
        if done.incomplete {
            for used in &mut self.used {
                used.original = Original::Keep;
            }
        }
        self.committed |= !done.left.is_empty()
            || done
                .files
                .iter()
                .any(|new| *new != item && !self.work.contains(&new.path))
            || action.leaves_traces();

        // The file left its path: whatever shows up there now is new.
        if fs::symlink_metadata(self.file).is_err() {
            self.own_doing = false;
        }
        self.own_doing |= in_work
            && done
                .left
                .iter()
                .chain(done.files.iter().map(|new| &new.path))
                .any(|path| mover::is_same_file(path, self.file));

        let stays = done
            .files
            .iter()
            .any(|new| new.path == item.path);
        if folder.is_some() {
            let current: Vec<PathBuf> = done
                .files
                .iter()
                .filter(|new| !self.work.contains(&new.path))
                .map(|new| new.path.clone())
                .collect();
            (self.cx.placing)(Placing::Done { left: &done.left, current: &current });
        }
        self.left.extend(done.left);
        for new in done.files {
            let state = if new.path == item.path {
                known
            } else if self.work.contains(&new.path) {
                None
            } else {
                self.moved.push(new.path.clone());
                // rocas's own move carries the knowledge over.
                if vouched { Stat::of(&new.path).ok() } else { None }
            };
            next.push((new, state));
        }
        if let Some(original) = done.original
            && !in_work
            && !stays
        {
            self.used
                .push(Used { path: item.path, original, known });
        }
        Ok(())
    }

    /// Puts an item that is left after the last action in its place.
    fn save(&mut self, item: Item) -> Result<(), Failure> {
        if !self.work.contains(&item.path) {
            self.left.push(item.path);
            return Ok(());
        }
        let name = item
            .path
            .file_name()
            .ok_or_else(|| Failure::Failed("the result has no name".into()))?;
        // A result that takes the name of its own original is no conflict: the
        // original is on its way out.
        let target = item.home.join(name);
        (self.cx.placing)(Placing::Into(&item.home));
        let on_conflict =
            make_way(self.steps.rule, &mut self.used, &target, self.steps.on_conflict)
                .map_err(|error| settle(error.into(), self.committed))?;
        match mover::move_to(&item.path, &item.home, name, on_conflict)
            .map_err(|error| settle(error.into(), self.committed))?
        {
            Placed::At(to) => {
                log::info!("{}: saved {}", self.steps.rule, to.display());
                self.own_doing |= mover::is_same_file(&to, self.file);
                self.left.push(to);
                self.committed = true;
                Ok(())
            },
            Placed::Skipped => Err(Failure::Skipped(format!(
                "'{}' already has a file named '{}'",
                item.home.display(),
                name.display()
            ))),
        }
    }

    /// Removes the inputs whose results are saved, as the actions asked.
    fn dispose(&mut self) {
        let rule = self.steps.rule;
        for Used { path, original, known } in self.used.drain(..) {
            // `move` with `on_conflict = "overwrite"` may have put a result
            // there.
            if original == Original::Keep
                || self
                    .left
                    .iter()
                    .any(|result| mover::is_same_file(result, &path))
            {
                continue;
            }
            if !unchanged(&path, known) {
                if fs::symlink_metadata(&path).is_ok() {
                    log::warn!(
                        "{rule}: the result is saved, but '{}' is kept: it changed while the rule \
                         worked on it, or was still being written",
                        path.display()
                    );
                }
                continue;
            }
            let removed = if original == Original::Trash {
                trash::trash(&path)
            } else {
                fs::remove_file(&path)
            };
            if let Err(error) = removed {
                log::warn!(
                    "{rule}: the result is saved, but '{}' could not be removed: {error}",
                    path.display()
                );
            }
        }
    }
}

/// A busy file is only worth another try while nothing has happened yet.
fn settle(failure: Failure, committed: bool) -> Failure {
    match failure {
        Failure::Busy(_) if committed => Failure::Failed(failure.to_string()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::{env, process};

    use rocas_system::process::Cancel;

    use super::*;
    use crate::files::PlaceConfig;
    use crate::options::Short;
    use crate::registry::ActionConfig;
    use crate::settings::{DownloadConfig, ToolsConfig};

    fn temp_dir() -> PathBuf {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!("rocas-actions-{}-{n}", process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The part of a rule that is about its steps.
    #[derive(forgeconf::Config)]
    struct TestRule {
        actions: Vec<ActionConfig>,
        #[config(default)]
        on_conflict: OnConflict,
        destination: Option<String>,
    }

    impl TestRule {
        fn run(
            &self,
            file: &Path,
            seen: Option<Stat>,
            placing: &(dyn Fn(Placing<'_>) + Sync),
        ) -> Outcome {
            let destination = self
                .destination
                .clone()
                .map(|to| ActionConfig::Move(Short(PlaceConfig::from(to))));
            let actions: Vec<_> = self
                .actions
                .iter()
                .chain(&destination)
                .map(|action| {
                    action
                        .compile(self.on_conflict)
                        .unwrap()
                })
                .collect();
            let cx = Context {
                tools: &ToolsConfig::default(),
                download: &DownloadConfig::default(),
                cancel: &Cancel::default(),
                placing,
            };
            let steps = Steps {
                rule: "test",
                actions: &actions,
                on_conflict: self.on_conflict,
            };
            run(steps, file, seen, &cx)
        }
    }

    /// The rule `rule`. In it, `COPY` is a command that copies the
    /// file to the name that follows, `APPEND` one that adds to the file and
    /// `DIR` the folder.
    fn compile(dir: &Path, rule: &str) -> TestRule {
        let copy = if cfg!(windows) { "'cmd', '/C', 'copy', '{path}'" } else { "'cp', '{path}'" };
        let append = if cfg!(windows) {
            "'cmd', '/C', 'echo', 'more>>', '{path}'"
        } else {
            "'sh', '-c', 'echo more >> \"$0\"', '{path}'"
        };
        let toml = rule
            .replace("COPY", copy)
            .replace("APPEND", append)
            .replace("DIR", &dir.display().to_string());
        forgeconf::from_str(&toml, forgeconf::FileFormat::Toml).unwrap()
    }

    /// Runs one rule on a file named `name`, alone in a new folder. `seen`
    /// turns the file's state into the one it settled in. Returns the names in
    /// the folder afterwards and how it went.
    fn run_on(
        name: &str,
        rule: &str,
        seen: impl Fn(Stat) -> Option<Stat>,
    ) -> (Vec<String>, Outcome) {
        let dir = temp_dir();
        let file = dir.join(name);
        fs::write(&file, "text").unwrap();

        let outcome = compile(&dir, rule).run(&file, seen(Stat::of(&file).unwrap()), &|_| {});

        let mut names: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| {
                entry
                    .unwrap()
                    .file_name()
                    .into_string()
                    .unwrap()
            })
            .collect();
        names.sort();
        let _ = fs::remove_dir_all(&dir);
        (names, outcome)
    }

    fn run_on_a_file(rule: &str) -> (Vec<String>, Outcome) {
        run_on("a.txt", rule, Some)
    }

    /// The file was still changing when `max_wait_secs` ran out.
    fn run_forced(rule: &str) -> (Vec<String>, Outcome) {
        run_on("a.txt", rule, |_| None)
    }

    #[test]
    fn a_file_changed_during_a_run_is_not_deleted() {
        let (names, outcome) =
            run_on_a_file("actions = [{ run = { command = [APPEND] } }, 'delete']");
        assert!(matches!(outcome.result, Err(Failure::Changed)), "{:?}", outcome.result);
        assert_eq!(names, ["a.txt"]);
        assert!(outcome.own_doing);
    }

    #[test]
    fn a_changed_original_is_kept_and_its_result_gets_a_number() {
        let (names, outcome) = run_on_a_file(
            "actions = [{ run = { command = [APPEND] } }, { run = { command = [COPY, 'a.txt'], \
             output = 'a.txt', original = 'delete' } }]",
        );
        assert!(outcome.result.is_ok(), "{:?}", outcome.result);
        assert_eq!(names, ["a (1).txt", "a.txt"]);
    }

    #[test]
    fn a_file_that_was_still_changing_is_never_removed() {
        let (names, outcome) = run_forced("actions = ['delete']");
        assert!(matches!(outcome.result, Err(Failure::Changed)), "{:?}", outcome.result);
        assert_eq!(names, ["a.txt"]);

        let (names, outcome) = run_forced(
            "actions = [{ run = { command = [COPY, 'b.txt'], output = 'b.txt', original = \
             'delete' } }]",
        );
        assert!(outcome.result.is_ok(), "{:?}", outcome.result);
        assert_eq!(names, ["a.txt", "b.txt"]);
    }

    #[test]
    fn nothing_is_done_to_a_file_that_changed_since_it_settled() {
        let (names, outcome) = run_on("a.txt", "actions = [{ copy = 'DIR/sub' }]", |stat| {
            Some(Stat { len: stat.len + 1, ..stat })
        });
        assert!(matches!(outcome.result, Err(Failure::Changed)), "{:?}", outcome.result);
        assert_eq!(names, ["a.txt"]);
    }

    #[test]
    fn overwrite_does_not_replace_an_original_that_is_kept() {
        let (names, outcome) = run_on_a_file(
            "actions = [{ run = { command = [COPY, 'a.txt'], output = 'a.txt' } }]\ndestination = \
             'DIR'\non_conflict = 'overwrite'",
        );
        assert!(outcome.result.is_ok(), "{:?}", outcome.result);
        assert_eq!(names, ["a (1).txt", "a.txt"]);
    }

    #[test]
    fn a_renamed_file_is_left_by_the_rule_even_when_a_later_step_fails() {
        let (names, outcome) = run_on_a_file(
            "actions = [{ rename = 'x-{name}' }, { run = { command = ['rocas-no-such-program'] } \
             }]",
        );
        assert_eq!(names, ["x-a.txt"]);
        assert_eq!(outcome.left.len(), 1);
        assert!(outcome.left[0].ends_with("x-a.txt"));
    }

    /// The same file on a disk that ignores case, which Linux does not offer.
    fn same_ignoring_case(a: &Path, b: &Path) -> bool {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    }

    #[test]
    fn a_result_differing_only_in_case_is_recognised_as_its_original() {
        let dir = temp_dir();
        let path = dir.join("IMG.JPG");
        fs::write(&path, "text").unwrap();
        let seen = Stat::of(&path).ok();
        let target = dir.join("IMG.jpg");
        let way = |original, known| {
            let used = [Used { path: path.clone(), original, known }];
            clash(&used, &target, OnConflict::Overwrite, same_ignoring_case)
        };

        assert_eq!(way(Original::Trash, seen), Clash::Trash(0));
        assert_eq!(way(Original::Delete, seen), Clash::Replace(0));
        assert_eq!(way(Original::Delete, None), Clash::Keep(0));
        assert_eq!(way(Original::Keep, seen), Clash::Keep(0));
        let _ = fs::remove_dir_all(&dir);
    }

    // On the usual macOS and Windows disks both names are one file.
    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn a_result_differing_only_in_case_survives() {
        let (names, outcome) = run_on(
            "IMG.JPG",
            "actions = [{ run = { command = [COPY, 'IMG.jpg'], output = 'IMG.jpg', original = \
             'delete' } }]\non_conflict = 'overwrite'",
            Some,
        );
        assert!(outcome.result.is_ok(), "{:?}", outcome.result);
        // Which of the two spellings the disk keeps is its own business.
        assert_eq!(names.len(), 1, "{names:?}");
        assert!(names[0].eq_ignore_ascii_case("IMG.jpg"), "{names:?}");
    }

    #[test]
    fn every_placing_step_is_reported_before_and_after() {
        let dir = temp_dir();
        let file = dir.join("a.txt");
        fs::write(&file, "text").unwrap();
        let rule = compile(&dir, "actions = [{ copy = 'DIR/copies' }]\ndestination = 'DIR/done'");
        let reports = Mutex::new(Vec::new());
        let placing = |step: Placing<'_>| {
            reports
                .lock()
                .unwrap()
                .push(match step {
                    Placing::Into(folder) => {
                        format!("into {} {}", folder.display(), folder.join("a.txt").exists())
                    },
                    Placing::Done { left, current } => format!("left {left:?} on {current:?}"),
                });
        };
        let outcome = rule.run(&file, Stat::of(&file).ok(), &placing);

        assert!(outcome.result.is_ok(), "{:?}", outcome.result);
        let (copy, done) = (dir.join("copies").join("a.txt"), dir.join("done").join("a.txt"));
        // The rule spells its folders with `/` on every system.
        let same_slashes = |text: String| {
            text.replace("\\\\", "/")
                .replace('\\', "/")
        };
        assert_eq!(
            reports
                .into_inner()
                .unwrap()
                .into_iter()
                .map(same_slashes)
                .collect::<Vec<_>>(),
            [
                format!("into {} false", dir.join("copies").display()),
                format!("left {:?} on {:?}", [copy], [&file]),
                format!("into {} false", dir.join("done").display()),
                format!("left {:?} on {:?}", [] as [PathBuf; 0], [done]),
            ]
            .map(same_slashes)
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_program_run_after_a_move_does_not_claim_the_old_path() {
        // The program writes a new file where the moved one came from, as a
        // second download arriving during the run would.
        let arrive = if cfg!(windows) {
            "'cmd', '/C', 'echo', 'new>DIR\\a.txt'"
        } else {
            "'sh', '-c', 'echo new > \"$0\"', 'DIR/a.txt'"
        };
        let (names, outcome) = run_on_a_file(&format!(
            "actions = [{{ move = 'DIR/sub' }}, {{ run = {{ command = [{arrive}] }} }}]"
        ));
        assert!(outcome.result.is_ok(), "{:?}", outcome.result);
        assert_eq!(names, ["a.txt", "sub"]);
        assert!(!outcome.own_doing);
    }

    #[test]
    fn a_result_is_put_next_to_the_original() {
        let (names, outcome) =
            run_on_a_file("actions = [{ run = { command = [COPY, 'b.txt'], output = 'b.txt' } }]");
        assert!(outcome.result.is_ok(), "{:?}", outcome.result);
        assert_eq!(names, ["a.txt", "b.txt"]);
        assert_eq!(outcome.left.len(), 2);
    }

    #[test]
    fn a_result_with_the_name_of_a_kept_original_gets_a_number() {
        let (names, _) =
            run_on_a_file("actions = [{ run = { command = [COPY, 'a.txt'], output = 'a.txt' } }]");
        assert_eq!(names, ["a (1).txt", "a.txt"]);
    }

    #[test]
    fn a_result_takes_the_place_of_a_deleted_original() {
        let (names, outcome) = run_on_a_file(
            "actions = [{ run = { command = [COPY, 'a.txt'], output = 'a.txt', original = \
             'delete' } }]",
        );
        assert!(outcome.result.is_ok(), "{:?}", outcome.result);
        assert_eq!(names, ["a.txt"]);
        assert_eq!(outcome.left.len(), 1);
    }

    #[test]
    fn a_result_moved_onto_its_original_is_not_deleted() {
        let (names, outcome) = run_on_a_file(
            "actions = [{ run = { command = [COPY, 'a.txt'], output = 'a.txt', original = \
             'delete' } }]\ndestination = 'DIR'\non_conflict = 'overwrite'",
        );
        assert!(outcome.result.is_ok(), "{:?}", outcome.result);
        assert_eq!(names, ["a.txt"]);
    }

    #[test]
    fn a_failure_leaves_only_the_original() {
        let (names, outcome) = run_on_a_file(
            "actions = [{ run = { command = [COPY, 'b.txt'], output = 'b.txt', original = \
             'delete' } }, { run = { command = ['rocas-no-such-program'] } }]",
        );
        assert!(matches!(outcome.result, Err(Failure::Failed(_))), "{:?}", outcome.result);
        assert_eq!(names, ["a.txt"]);
        assert_eq!(outcome.left.len(), 1);
    }
}
