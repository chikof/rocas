//! Decides when a file is ready: the state machine between file system events
//! and jobs.
//!
//! It is fed events and the current time, and hands back a file with its rule
//! once the file stopped changing. It does not touch the disk except through
//! [`Probe`], and never sleeps: the event loop asks [`Tracker::next_deadline`]
//! when to come back.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Instant, SystemTime};
use std::{fs, io};

use notify::event::{ModifyKind, RenameMode};
use notify::{Event, EventKind};
use rocas_system::stat::Stat;

use crate::plan::{Plan, same_path};
use crate::rule::{File, Rule};

/// Filesystem lookups, injectable so the state machine runs without a disk.
pub trait Probe {
    fn stat(&self, path: &Path) -> io::Result<Stat>;
    fn canonicalize(&self, path: &Path) -> Option<PathBuf>;
}

/// The real file system.
pub struct FsProbe;

impl Probe for FsProbe {
    fn stat(&self, path: &Path) -> io::Result<Stat> {
        Stat::of(path)
    }

    fn canonicalize(&self, path: &Path) -> Option<PathBuf> {
        fs::canonicalize(path).ok()
    }
}

/// A file that stopped changing, and the rule that takes it.
#[derive(Debug)]
pub struct Settled {
    pub path: PathBuf,
    pub stat: Stat,
    pub rule: Arc<Rule>,
    /// Taken because `max_wait` ran out while it was still changing.
    pub forced: bool,
}

/// A path whose burst of events, or retry, has not been looked at yet.
struct Pending {
    deadline: Instant,
    last_event: Instant,
}

/// A file waiting to stop changing.
struct Candidate {
    stat: Stat,
    first_seen: Instant,
    last_change: Instant,
}

impl Candidate {
    fn due(&self, plan: &Plan) -> Instant {
        (self.last_change + plan.settle).min(self.first_seen + plan.max_wait)
    }
}

pub struct Tracker {
    plan: Plan,
    /// Spellings of rocas's own config file, which is never organised.
    own: Vec<PathBuf>,
    debounce: HashMap<PathBuf, Pending>,
    candidates: HashMap<PathBuf, Candidate>,
}

impl Tracker {
    pub fn new(plan: Plan) -> Self {
        Self {
            plan,
            own: Vec::new(),
            debounce: HashMap::new(),
            candidates: HashMap::new(),
        }
    }

    pub fn plan(&self) -> &Plan {
        &self.plan
    }

    /// Excludes rocas's own config file, given by every spelling the watcher
    /// may report it under, from ever being tracked or moved.
    pub fn protect(&mut self, own: Vec<PathBuf>) {
        self.own = own;
    }

    /// Swaps in a new plan. Tracked files stay; the ones the new plan no
    /// longer wants are dropped when they come due.
    pub fn set_plan(&mut self, plan: Plan) {
        self.plan = plan;
    }

    /// Whether `path` is the config file, however it is spelled: through a
    /// symlinked directory, or after the file itself was deleted.
    fn is_own(&self, path: &Path, probe: &impl Probe) -> bool {
        let is_listed = |path: &Path| {
            self.own
                .iter()
                .any(|own| same_path(own, path))
        };
        if is_listed(path) {
            return true;
        }
        let (Some(name), Some(dir)) = (path.file_name(), path.parent()) else { return false };
        // Only a file with the config's name is worth asking the disk about.
        self.own
            .iter()
            .filter_map(|own| own.file_name())
            .any(|own| same_path(own.as_ref(), name.as_ref()))
            && probe
                .canonicalize(dir)
                .is_some_and(|dir| is_listed(&dir.join(name)))
    }

    fn wants(&self, path: &Path, probe: &impl Probe) -> bool {
        self.plan.admits(path) && !self.is_own(path, probe)
    }

    pub fn on_event(&mut self, event: Event, now: Instant, probe: &impl Probe) {
        let Event { kind, paths, .. } = event;
        match kind {
            EventKind::Create(_)
            | EventKind::Modify(
                ModifyKind::Data(_)
                | ModifyKind::Metadata(_)
                | ModifyKind::Any
                | ModifyKind::Other
                | ModifyKind::Name(RenameMode::Any | RenameMode::Other | RenameMode::To),
            ) => {
                for path in paths {
                    self.touch(path, now, probe);
                }
            },
            EventKind::Modify(ModifyKind::Name(RenameMode::Both)) => {
                let mut paths = paths.into_iter();
                if let (Some(from), Some(to)) = (paths.next(), paths.next()) {
                    self.vanish(&from);
                    self.touch(to, now, probe);
                }
            },
            EventKind::Modify(ModifyKind::Name(RenameMode::From)) | EventKind::Remove(_) => {
                for path in paths {
                    self.vanish(&path);
                }
            },
            _ => {},
        }
    }

    /// Notes activity on `path`, collapsing bursts into one later look.
    fn touch(&mut self, path: PathBuf, now: Instant, probe: &impl Probe) {
        if let Some(pending) = self.debounce.get_mut(&path) {
            pending.last_event = now;
            return;
        }
        if !self.candidates.contains_key(&path) && !self.wants(&path, probe) {
            return;
        }
        let deadline = now + self.plan.debounce;
        self.debounce
            .insert(path, Pending { deadline, last_event: now });
    }

    fn vanish(&mut self, path: &Path) {
        self.debounce.remove(path);
        self.candidates.remove(path);
    }

    /// Starts tracking `path` without an event: for scans.
    pub fn admit(&mut self, path: PathBuf, now: Instant, probe: &impl Probe) {
        // A pending look, above all a requeued one, comes on its own.
        if !self.debounce.contains_key(&path) {
            self.observe(path, now, probe);
        }
    }

    /// Looks at `path` again no earlier than `due`: for a file another program
    /// had open.
    pub fn requeue(&mut self, path: PathBuf, due: Instant) {
        self.candidates.remove(&path);
        self.debounce
            .insert(path, Pending { deadline: due, last_event: due });
    }

    /// Looks at `path` on disk: starts tracking it, or updates what is known.
    fn observe(&mut self, path: PathBuf, seen: Instant, probe: &impl Probe) {
        let stat = match probe.stat(&path) {
            Ok(stat) if stat.is_file => stat,
            _ => {
                self.candidates.remove(&path);
                return;
            },
        };
        if let Some(c) = self.candidates.get_mut(&path) {
            if c.stat != stat {
                c.stat = stat;
                c.last_change = seen;
            }
        } else if self.wants(&path, probe) {
            self.candidates.insert(
                path,
                Candidate {
                    stat,
                    first_seen: seen,
                    last_change: seen,
                },
            );
        }
    }

    /// Moves time forward: returns the files that have settled, oldest first.
    pub fn advance(&mut self, now: Instant, probe: &impl Probe) -> Vec<Settled> {
        let fired: Vec<_> = self
            .debounce
            .extract_if(|_, p| p.deadline <= now)
            .collect();
        for (path, pending) in fired {
            self.observe(path, pending.last_event, probe);
        }

        let plan = &self.plan;
        let mut due: Vec<_> = self
            .candidates
            .extract_if(|_, c| c.due(plan) <= now)
            .collect();
        // A scan sees many files at once; their age on disk orders those.
        due.sort_by(|(a_path, a), (b_path, b)| {
            (a.first_seen, a.stat.modified, a_path).cmp(&(b.first_seen, b.stat.modified, b_path))
        });

        let today = SystemTime::now();
        let mut settled = Vec::new();
        for (path, mut c) in due {
            let Ok(stat) = probe.stat(&path) else { continue };
            if !stat.is_file {
                continue;
            }
            if stat != c.stat {
                if now < c.first_seen + self.plan.max_wait {
                    c.stat = stat;
                    c.last_change = now;
                    self.candidates.insert(path, c);
                    continue;
                }
                log::warn!(
                    "'{}' was still changing after {}s (`watcher.max_wait_secs`); handling it \
                     anyway.",
                    path.display(),
                    self.plan.max_wait.as_secs()
                );
            }
            // Due while the last change is this fresh, only `max_wait` can
            // have brought it here.
            let forced = stat != c.stat || now < c.last_change + self.plan.settle;
            // The plan or the protected files may have changed since.
            if !self.wants(&path, probe) {
                continue;
            }
            let file = File {
                path: &path,
                len: stat.len,
                modified: stat.modified,
            };
            let Some(rule) = self.plan.rule_for(&file, today) else { continue };
            let rule = Arc::clone(rule);
            settled.push(Settled { path, stat, rule, forced });
        }
        settled
    }

    /// Starts waiting anew for every file, after a pause in which nobody called
    /// [`advance`](Self::advance): the time that passed says nothing about
    /// them.
    pub fn resume(&mut self, now: Instant) {
        for candidate in self.candidates.values_mut() {
            candidate.first_seen = now;
            candidate.last_change = now;
        }
        for pending in self.debounce.values_mut() {
            pending.deadline = pending.deadline.max(now);
            pending.last_event = now;
        }
    }

    /// The files it has yet to hand out that a rule would take as they are.
    pub fn unsettled<'a>(&'a self, probe: &'a impl Probe) -> impl Iterator<Item = Settled> + 'a {
        let today = SystemTime::now();
        self.debounce
            .keys()
            .chain(self.candidates.keys())
            .filter_map(move |path| {
                let stat = probe
                    .stat(path)
                    .ok()
                    .filter(|stat| stat.is_file && self.wants(path, probe))?;
                let file = File {
                    path,
                    len: stat.len,
                    modified: stat.modified,
                };
                let rule = Arc::clone(self.plan.rule_for(&file, today)?);
                Some(Settled {
                    path: path.clone(),
                    stat,
                    rule,
                    forced: false,
                })
            })
    }

    /// When [`advance`](Tracker::advance) next has something to do; `None`
    /// when idle.
    pub fn next_deadline(&self) -> Option<Instant> {
        let debounce = self
            .debounce
            .values()
            .map(|p| p.deadline)
            .min();
        let settle = self
            .candidates
            .values()
            .map(|c| c.due(&self.plan))
            .min();
        debounce.into_iter().chain(settle).min()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::fmt::Write as _;
    use std::time::Duration;

    use notify::event::{CreateKind, DataChange, RemoveKind};

    use super::*;
    use crate::config::Config;

    #[derive(Default)]
    struct Fake {
        files: RefCell<HashMap<PathBuf, Stat>>,
        stats: Cell<usize>,
    }

    impl Fake {
        fn put(&self, path: &str, len: u64, mtime: u64) {
            let modified = SystemTime::UNIX_EPOCH + Duration::from_secs(mtime);
            self.files.borrow_mut().insert(
                path.into(),
                Stat {
                    is_file: true,
                    len,
                    modified: Some(modified),
                },
            );
        }

        fn dir(&self, path: &str) {
            self.files
                .borrow_mut()
                .insert(path.into(), Stat { is_file: false, len: 0, modified: None });
        }

        fn rm(&self, path: &str) {
            self.files
                .borrow_mut()
                .remove(Path::new(path));
        }
    }

    impl Probe for Fake {
        fn stat(&self, path: &Path) -> io::Result<Stat> {
            self.stats.set(self.stats.get() + 1);
            self.files
                .borrow()
                .get(path)
                .copied()
                .ok_or_else(|| io::ErrorKind::NotFound.into())
        }

        fn canonicalize(&self, path: &Path) -> Option<PathBuf> {
            path.to_str()
                .and_then(|p| p.strip_prefix("/link"))
                .map(|rest| PathBuf::from(format!("/real{rest}")))
        }
    }

    struct Rig {
        base: Instant,
        probe: Fake,
        tracker: Tracker,
    }

    /// Rules are named after their destination, so a job can be told apart.
    fn plan(watcher: &str, rules: &[(&str, &str)]) -> Plan {
        let mut text = format!(
            "[watcher]\ndebounce_ms = 50\nsettle_ms = 1000\nmax_wait_secs = 10\n{watcher}\n"
        );
        if !watcher.contains("watch_paths") {
            text = text.replace("[watcher]\n", "[watcher]\nwatch_paths = [\"/in\"]\n");
        }
        for (pattern, dest) in rules {
            writeln!(
                text,
                "[[rules]]\nname = \"{dest}\"\npatterns = [\"{pattern}\"]\ndestination = \
                 \"{dest}\""
            )
            .unwrap();
        }
        let config: Config =
            forgeconf::from_str(&text, forgeconf::FileFormat::Toml).expect("test config is valid");
        Plan::compile(&config).expect("test rules are valid")
    }

    fn rig_with(watcher: &str, rules: &[(&str, &str)]) -> Rig {
        Rig {
            base: Instant::now(),
            probe: Fake::default(),
            tracker: Tracker::new(plan(watcher, rules)),
        }
    }

    fn rig(rules: &[(&str, &str)]) -> Rig {
        rig_with("", rules)
    }

    fn ev(kind: EventKind, paths: &[&str]) -> Event {
        let mut e = Event::new(kind);
        for p in paths {
            e = e.add_path((*p).into());
        }
        e
    }

    fn created(path: &str) -> Event {
        ev(EventKind::Create(CreateKind::File), &[path])
    }

    fn modified(path: &str) -> Event {
        ev(EventKind::Modify(ModifyKind::Data(DataChange::Any)), &[path])
    }

    fn removed(path: &str) -> Event {
        ev(EventKind::Remove(RemoveKind::File), &[path])
    }

    fn rename(mode: RenameMode, paths: &[&str]) -> Event {
        ev(EventKind::Modify(ModifyKind::Name(mode)), paths)
    }

    fn job(from: &str, rule: &str) -> (PathBuf, String) {
        (from.into(), rule.into())
    }

    impl Rig {
        fn at(&self, ms: u64) -> Instant {
            self.base + Duration::from_millis(ms)
        }

        fn event(&mut self, ms: u64, event: Event) {
            let now = self.at(ms);
            self.tracker
                .on_event(event, now, &self.probe);
        }

        fn admit(&mut self, ms: u64, path: &str) {
            let now = self.at(ms);
            self.tracker
                .admit(path.into(), now, &self.probe);
        }

        fn advance(&mut self, ms: u64) -> Vec<(PathBuf, String)> {
            let now = self.at(ms);
            self.tracker
                .advance(now, &self.probe)
                .into_iter()
                .map(|s| (s.path, s.rule.name.clone()))
                .collect()
        }

        fn deadline(&self) -> Option<u64> {
            self.tracker
                .next_deadline()
                .map(|d| u64::try_from((d - self.base).as_millis()).unwrap())
        }
    }

    const PDF: &[(&str, &str)] = &[("*.pdf", "/docs")];

    #[test]
    fn a_new_file_is_ready_one_settle_after_its_last_event() {
        let mut r = rig(PDF);
        r.probe.put("/in/a.pdf", 10, 1);

        r.event(0, created("/in/a.pdf"));
        assert_eq!(r.deadline(), Some(50));
        assert_eq!(r.advance(50), []);
        assert_eq!(r.deadline(), Some(1000));
        assert_eq!(r.advance(999), []);
        assert_eq!(r.advance(1000), [job("/in/a.pdf", "/docs")]);
        assert_eq!(r.deadline(), None);
    }

    #[test]
    fn after_a_pause_a_file_settles_anew_and_is_not_forced() {
        let mut r = rig(PDF);
        r.probe.put("/in/a.pdf", 10, 1);
        r.event(0, created("/in/a.pdf"));
        assert_eq!(r.advance(50), []);
        // Nobody looked for an hour, and the file has just grown.
        let hour = 3_600_000;
        r.probe.put("/in/a.pdf", 20, 2);
        r.event(hour, modified("/in/a.pdf"));
        let now = r.at(hour);
        r.tracker.resume(now);
        assert_eq!(r.advance(hour + 50), []);
        assert_eq!(r.advance(hour + 1000), [job("/in/a.pdf", "/docs")]);
    }

    #[test]
    fn events_inside_the_debounce_window_collapse_into_one_stat() {
        let mut r = rig(PDF);
        r.probe.put("/in/a.pdf", 10, 1);

        for ms in 0..5 {
            r.event(ms * 10, modified("/in/a.pdf"));
        }
        r.advance(50);

        assert_eq!(r.probe.stats.get(), 1);
        assert_eq!(r.deadline(), Some(1040));
    }

    #[test]
    fn a_growing_file_waits_until_it_stops_changing() {
        let mut r = rig(PDF);
        r.probe.put("/in/a.pdf", 10, 1);
        r.event(0, created("/in/a.pdf"));
        r.advance(50);

        r.probe.put("/in/a.pdf", 20, 2);
        r.event(500, modified("/in/a.pdf"));
        assert_eq!(r.advance(550), []);
        assert_eq!(r.advance(1000), []);
        assert_eq!(r.advance(1499), []);
        assert_eq!(r.advance(1500), [job("/in/a.pdf", "/docs")]);
    }

    #[test]
    fn size_is_judged_on_the_settled_file() {
        let mut r = rig(PDF);
        let config: Config = forgeconf::from_str(
            "[watcher]\nwatch_paths = [\"/in\"]\n[[rules]]\nname = \"big\"\nmin_size = \"1 \
             KB\"\ndestination = \"/big\"\n",
            forgeconf::FileFormat::Toml,
        )
        .unwrap();
        r.tracker
            .set_plan(Plan::compile(&config).unwrap());
        r.probe.put("/in/a.pdf", 10, 1);
        r.event(0, created("/in/a.pdf"));
        r.advance(50);

        r.probe.put("/in/a.pdf", 5000, 2);
        r.event(500, modified("/in/a.pdf"));
        r.advance(550);

        assert_eq!(r.advance(1500), [job("/in/a.pdf", "big")]);
    }

    #[test]
    fn a_change_without_any_event_is_caught_when_the_file_comes_due() {
        let mut r = rig(PDF);
        r.probe.put("/in/a.pdf", 10, 1);
        r.event(0, created("/in/a.pdf"));
        r.advance(50);

        r.probe.put("/in/a.pdf", 99, 1);
        assert_eq!(r.advance(1000), []);
        assert_eq!(r.deadline(), Some(2000));
        assert_eq!(r.advance(2000), [job("/in/a.pdf", "/docs")]);
    }

    #[test]
    fn a_file_that_never_stops_changing_is_ready_after_max_wait() {
        let mut r = rig(PDF);
        r.probe.put("/in/a.pdf", 1, 1);
        r.event(0, created("/in/a.pdf"));
        r.advance(50);

        let mut ready = Vec::new();
        for step in 1..=100u64 {
            let ms = step * 100;
            r.probe
                .put("/in/a.pdf", 1 + step, 1 + step);
            r.event(ms, modified("/in/a.pdf"));
            ready.extend(r.advance(ms));
            if !ready.is_empty() {
                assert_eq!(ms, 10_000);
                break;
            }
        }
        assert_eq!(ready, [job("/in/a.pdf", "/docs")]);
    }

    #[test]
    fn only_a_file_taken_because_max_wait_ran_out_is_marked_as_forced() {
        let forced = |r: &mut Rig, ms| {
            let now = r.at(ms);
            let settled = r.tracker.advance(now, &r.probe);
            settled
                .iter()
                .map(|s| s.forced)
                .collect::<Vec<_>>()
        };
        let mut r = rig(PDF);
        r.probe.put("/in/a.pdf", 1, 1);
        r.admit(0, "/in/a.pdf");
        assert_eq!(forced(&mut r, 1000), [false]);

        r.admit(2000, "/in/a.pdf");
        // Changed again shortly before the limit.
        r.probe.put("/in/a.pdf", 2, 2);
        r.event(11_900, modified("/in/a.pdf"));
        assert_eq!(forced(&mut r, 11_950), [false; 0]);
        assert_eq!(forced(&mut r, 12_000), [true]);
    }

    #[test]
    fn an_unchanged_file_is_not_forced_when_max_wait_is_shorter_than_settle() {
        let mut r = rig(PDF);
        let config: Config = forgeconf::from_str(
            "[watcher]\nwatch_paths = [\"/in\"]\nsettle_ms = 1000\nmax_wait_secs = \
             0\n[[rules]]\npatterns = [\"*\"]\ndestination = \"/docs\"\n",
            forgeconf::FileFormat::Toml,
        )
        .unwrap();
        r.tracker
            .set_plan(Plan::compile(&config).unwrap());
        r.probe.put("/in/a.pdf", 1, 1);
        r.admit(0, "/in/a.pdf");

        let mut forced = Vec::new();
        for ms in [0, 999, 1000, 3000] {
            let now = r.at(ms);
            let settled = r.tracker.advance(now, &r.probe);
            forced.extend(settled.iter().map(|s| s.forced));
        }

        assert_eq!(forced, [false]);
        assert_eq!(r.deadline(), None);
    }

    #[test]
    fn a_deleted_file_is_dropped() {
        let mut r = rig(PDF);
        r.probe.put("/in/a.pdf", 10, 1);
        r.event(0, created("/in/a.pdf"));
        r.advance(50);

        r.probe.rm("/in/a.pdf");
        r.event(100, removed("/in/a.pdf"));

        assert_eq!(r.deadline(), None);
        assert_eq!(r.advance(5000), []);
    }

    #[test]
    fn a_file_deleted_without_an_event_is_dropped_when_due() {
        let mut r = rig(PDF);
        r.probe.put("/in/a.pdf", 10, 1);
        r.event(0, created("/in/a.pdf"));
        r.advance(50);

        r.probe.rm("/in/a.pdf");
        assert_eq!(r.advance(1000), []);
        assert_eq!(r.deadline(), None);
    }

    #[test]
    fn late_events_for_a_moved_file_are_harmless() {
        let mut r = rig(PDF);
        r.probe.put("/in/a.pdf", 10, 1);
        r.event(0, created("/in/a.pdf"));
        r.advance(50);
        assert_eq!(r.advance(1000).len(), 1);

        r.probe.rm("/in/a.pdf");
        r.event(1010, modified("/in/a.pdf"));
        r.event(1011, modified("/in/a.pdf"));

        assert_eq!(r.advance(1100), []);
        assert_eq!(r.deadline(), None);
    }

    #[test]
    fn directories_are_never_returned() {
        let mut r = rig(&[("*", "/docs")]);
        r.probe.dir("/in/sub");
        r.event(0, created("/in/sub"));

        assert_eq!(r.advance(50), []);
        assert_eq!(r.deadline(), None);
    }

    #[test]
    fn renaming_away_drops_the_file() {
        let mut r = rig(PDF);
        r.probe.put("/in/a.pdf", 10, 1);
        r.event(0, created("/in/a.pdf"));
        r.advance(50);

        r.probe.rm("/in/a.pdf");
        r.event(100, rename(RenameMode::From, &["/in/a.pdf"]));

        assert_eq!(r.deadline(), None);
    }

    #[test]
    fn a_partial_download_is_handled_after_the_rename_to_its_final_name() {
        let mut r = rig(&[("*", "/docs")]);
        r.probe.put("/in/a.pdf.part", 5, 1);
        r.event(0, created("/in/a.pdf.part"));
        assert_eq!(r.deadline(), None);

        r.probe.rm("/in/a.pdf.part");
        r.probe.put("/in/a.pdf", 50, 2);
        r.event(2000, rename(RenameMode::From, &["/in/a.pdf.part"]));
        r.event(2001, rename(RenameMode::To, &["/in/a.pdf"]));

        assert_eq!(r.deadline(), Some(2051));
        assert_eq!(r.advance(2051), []);
        assert_eq!(r.advance(3001), [job("/in/a.pdf", "/docs")]);
    }

    #[test]
    fn a_both_event_moves_tracking_to_the_new_name() {
        let mut r = rig(PDF);
        r.probe.put("/in/old.pdf", 5, 1);
        r.event(0, created("/in/old.pdf"));
        r.advance(50);

        r.probe.rm("/in/old.pdf");
        r.probe.put("/in/new.pdf", 5, 1);
        r.event(100, rename(RenameMode::Both, &["/in/old.pdf", "/in/new.pdf"]));
        r.advance(150);

        assert_eq!(r.advance(1100), [job("/in/new.pdf", "/docs")]);
    }

    #[test]
    fn ignored_names_are_never_tracked() {
        let mut r = rig(&[("*", "/docs")]);
        for name in [
            "a.part",
            "a.crdownload",
            "a.download",
            "a.partial",
            "a.tmp",
            "a.opdownload",
            ".~lock.a.odt#",
        ] {
            let path = format!("/in/{name}");
            r.probe.put(&path, 1, 1);
            r.event(0, created(&path));
        }

        assert_eq!(r.deadline(), None);
    }

    #[test]
    fn work_in_progress_is_never_tracked() {
        let mut r = rig_with("recursive = true", &[("*", "/docs")]);
        r.probe
            .put("/in/.rocas-12-0/1/a.mp4", 1, 1);

        r.event(0, created("/in/.rocas-12-0/1/a.mp4"));

        assert_eq!(r.deadline(), None);
    }

    #[test]
    fn a_file_nothing_matches_is_never_returned() {
        let mut r = rig(PDF);
        r.probe.put("/in/a.txt", 1, 1);
        r.event(0, created("/in/a.txt"));
        r.advance(50);

        assert_eq!(r.advance(1000), []);
        assert_eq!(r.deadline(), None);
    }

    #[test]
    fn the_first_matching_rule_wins() {
        let mut r = rig(&[("*.pdf", "/first"), ("*", "/second")]);
        r.probe.put("/in/a.pdf", 1, 1);
        r.probe.put("/in/a.txt", 1, 1);
        r.event(0, created("/in/a.pdf"));
        r.event(0, created("/in/a.txt"));
        r.advance(50);

        assert_eq!(r.advance(1000), [job("/in/a.pdf", "/first"), job("/in/a.txt", "/second")]);
    }

    #[test]
    fn ready_files_come_oldest_first() {
        let mut r = rig(PDF);
        r.probe.put("/in/c.pdf", 1, 3);
        r.probe.put("/in/b.pdf", 1, 1);
        r.probe.put("/in/a.pdf", 1, 2);
        r.probe.put("/in/d.pdf", 1, 1);
        for name in ["/in/a.pdf", "/in/b.pdf", "/in/c.pdf"] {
            r.admit(0, name);
        }
        r.admit(10, "/in/d.pdf");

        let order: Vec<_> = r
            .advance(2000)
            .into_iter()
            .map(|(path, _)| path)
            .collect();

        let expected = ["/in/b.pdf", "/in/a.pdf", "/in/c.pdf", "/in/d.pdf"].map(PathBuf::from);
        assert_eq!(order, expected);
    }

    #[test]
    fn the_own_config_file_is_never_tracked_but_its_neighbours_are() {
        let mut r = rig(&[("*.toml", "/docs")]);
        r.tracker
            .protect(vec!["/in/rocas.toml".into()]);
        r.probe.put("/in/rocas.toml", 1, 1);
        r.probe.put("/in/other.toml", 1, 1);

        r.event(0, created("/in/rocas.toml"));
        assert_eq!(r.deadline(), None);
        r.event(0, rename(RenameMode::Both, &["/in/rocas.toml.tmp", "/in/rocas.toml"]));
        assert_eq!(r.deadline(), None);

        r.event(0, created("/in/other.toml"));
        r.advance(50);
        assert_eq!(r.advance(1000), [job("/in/other.toml", "/docs")]);
    }

    #[test]
    fn the_own_config_file_is_recognised_through_a_symlinked_spelling() {
        let mut r = rig_with(
            "watch_paths = [\"/in\", \"/link\"]\nrecursive = true",
            &[("*.toml", "/docs")],
        );
        r.tracker
            .protect(vec!["/real/cfg/rocas.toml".into()]);
        r.probe
            .put("/link/cfg/rocas.toml", 1, 1);

        r.event(0, created("/link/cfg/rocas.toml"));

        assert_eq!(r.deadline(), None);
    }

    #[test]
    fn a_file_outside_the_roots_does_not_matter() {
        let mut r = rig(PDF);
        r.probe.put("/docs/a.pdf", 1, 1);
        r.event(0, created("/docs/a.pdf"));

        assert_eq!(r.deadline(), None);
    }

    #[test]
    fn non_recursive_roots_only_see_their_direct_children() {
        let mut r = rig(PDF);
        r.probe.put("/in/sub/a.pdf", 1, 1);
        r.event(0, created("/in/sub/a.pdf"));

        assert_eq!(r.deadline(), None);
    }

    #[test]
    fn max_depth_limits_how_deep_files_count() {
        let mut r = rig_with("recursive = true\nmax_depth = 1", PDF);
        for path in ["/in/a.pdf", "/in/x/a.pdf", "/in/x/y/a.pdf"] {
            r.probe.put(path, 1, 1);
            r.event(0, created(path));
        }
        r.advance(50);

        assert_eq!(r.advance(1050), [job("/in/a.pdf", "/docs"), job("/in/x/a.pdf", "/docs")]);
    }

    #[test]
    fn a_scanned_file_is_tracked_without_an_event() {
        let mut r = rig(PDF);
        r.probe.put("/in/a.pdf", 1, 1);

        r.admit(0, "/in/a.pdf");

        assert_eq!(r.advance(1000), [job("/in/a.pdf", "/docs")]);
    }

    #[test]
    fn a_requeued_file_is_not_looked_at_before_its_time() {
        let mut r = rig(PDF);
        r.probe.put("/in/a.pdf", 1, 1);
        r.tracker
            .requeue("/in/a.pdf".into(), r.base + Duration::from_millis(5000));
        assert_eq!(r.deadline(), Some(5000));

        r.admit(100, "/in/a.pdf");
        assert_eq!(r.advance(4999), []);
        assert_eq!(r.probe.stats.get(), 0);
        assert_eq!(r.deadline(), Some(5000));

        assert_eq!(r.advance(5000), []);
        assert_eq!(r.deadline(), Some(6000));
        assert_eq!(r.advance(6000), [job("/in/a.pdf", "/docs")]);
        assert_eq!(r.deadline(), None);
    }

    #[test]
    fn a_new_plan_drops_files_it_no_longer_wants() {
        let mut r = rig(PDF);
        r.probe.put("/in/a.pdf", 1, 1);
        r.event(0, created("/in/a.pdf"));
        r.advance(50);

        r.tracker
            .set_plan(plan("", &[("*.txt", "/docs")]));

        assert_eq!(r.advance(1000), []);
    }

    #[test]
    fn a_new_plan_changes_the_rule_of_tracked_files() {
        let mut r = rig(PDF);
        r.probe.put("/in/a.pdf", 1, 1);
        r.event(0, created("/in/a.pdf"));
        r.advance(50);

        r.tracker
            .set_plan(plan("", &[("*.pdf", "/elsewhere")]));

        assert_eq!(r.advance(1000), [job("/in/a.pdf", "/elsewhere")]);
    }

    #[test]
    fn an_idle_tracker_has_no_deadline() {
        let r = rig(PDF);
        assert_eq!(r.deadline(), None);
    }
}
