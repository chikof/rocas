//! The event loop.
//!
//! One thread owns everything. Watch events, news of the jobs and requests to
//! stop or restart arrive on one channel. [`Tracker`] says when a file has
//! settled, the
//! `Pool` runs its rule and `Jobs` remembers what happened. The loop sleeps
//! in `recv`/`recv_timeout` until the next deadline, so an idle daemon never
//! wakes.

mod jobs;
mod msg;
mod reload;
mod roots;
mod state;
#[cfg(test)]
mod testing;

use std::collections::HashSet;
use std::env;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant, SystemTime};

use notify::Event;
use rocas_actions::Failure;
use rocas_system::{paths, signals};

use self::jobs::{Jobs, unhandled};
pub use self::msg::Control;
use self::msg::{Msg, new_fs, new_pool};
use self::reload::{ConfigFile, log_warnings, settings};
use self::roots::{Scope, scan, spellings};
pub use self::state::{HISTORY_FILE, LOCK_FILE};
use self::state::{open_state, remove_leftovers};
use crate::config::Config;
use crate::error::AppError;
use crate::plan::{Plan, Root};
use crate::tracker::{FsProbe, Tracker};
use crate::watch::FsWatcher;
use crate::worker::{Finished, Job, Pool, Settings};

/// The environment variable for a daemon started in place of another one, which
/// may still hold the lock.
pub const RESTARTED: &str = "ROCAS_RESTARTED";

/// How long a restarted rocas waits for the old one to let go of the lock.
const RESTART_WAIT: Duration = Duration::from_secs(10);

struct Engine {
    config: Config,
    settings: Arc<Settings>,
    tracker: Tracker,
    jobs: Jobs,
    pool: Pool,
    fs: FsWatcher,
    /// The roots of the plan that have a watch.
    watched: Vec<Root>,
    /// The roots that could not be watched at the last try, so each is
    /// reported once.
    missing: Vec<PathBuf>,
    tx: Sender<Msg>,
    loader: forgeconf::Loader<Config>,
    config_file: ConfigFile,
    /// The log, the history and the lock, in every spelling.
    state_files: Vec<PathBuf>,
    /// The separate watch carrying config events: the config directory or,
    /// while that is missing, its nearest existing ancestor. `None` when a
    /// watch root provides it or reloading is off.
    config_watch: Option<PathBuf>,
    /// The config directory does not exist yet; its ancestor is watched.
    config_waiting: bool,
    /// The last directory the config watch could not be placed on, so a
    /// persistent failure is logged once.
    config_failed: Option<PathBuf>,
    /// When the pending config reload is due; each config event pushes it out.
    reload_at: Option<Instant>,
    /// When to look for the missing roots again.
    retry_at: Option<Instant>,
    /// When to scan the roots again.
    rescan_at: Option<Instant>,
    /// The OS dropped events since the last scan.
    events_lost: bool,
    started: SystemTime,
    /// The updated program to restart into once there is nothing to do.
    restart: Option<PathBuf>,
    /// No rule is started; files only pile up in the tracker.
    paused: bool,
}

impl Engine {
    /// Keeps rocas's own files from being organised.
    fn protect_own(&mut self) {
        let own = self
            .config_file
            .paths
            .iter()
            .chain(&self.state_files)
            .cloned()
            .collect();
        self.tracker.protect(own);
    }

    fn on_fs(&mut self, res: notify::Result<Event>) {
        let event = match res {
            Ok(event) => event,
            Err(e) => {
                log::error!("Watcher error: {e}");
                return;
            },
        };
        let now = Instant::now();
        if event.need_rescan() {
            // Due at once, so a burst of these leads to one scan.
            log::info!("Some changes were not reported; scanning the watched folders again.");
            self.events_lost = true;
            self.rescan_at = Some(now);
        }
        if self.config.misc.reload && self.config_file.concerns(&event) {
            self.schedule_reload(now);
        }
        self.config_dir_changed(&event, now);
        self.check_roots(&event);
        self.scan_new_dirs(&event);
        self.jobs.forget_gone(&event.paths);
        self.tracker
            .on_event(event, now, &FsProbe);
    }

    fn on_placed(&mut self, job: &Path, left: &[PathBuf], current: &[PathBuf]) {
        let plan = self.tracker.plan();
        let look = self
            .jobs
            .placed(job, left, current, |path| plan.admits(path));
        let now = Instant::now();
        for path in look {
            self.tracker.admit(path, now, &FsProbe);
        }
    }

    fn on_done(&mut self, done: &Finished) {
        let plan = self.tracker.plan();
        let after = self
            .jobs
            .finish(done, |path| plan.admits(path));
        let now = Instant::now();
        for path in after.look {
            self.tracker.admit(path, now, &FsProbe);
        }
        if let Some((path, wait)) = after.retry {
            self.tracker.requeue(path, now + wait);
        }
    }

    /// When the next file is due; never during a pause.
    fn next_file(&self) -> Option<Instant> {
        if self.paused { None } else { self.tracker.next_deadline() }
    }

    fn pause(&mut self, on: bool) {
        if self.paused == on {
            return;
        }
        self.paused = on;
        if on {
            log::info!("Paused");
        } else {
            log::info!("Going on");
            self.tracker.resume(Instant::now());
        }
    }

    fn next_deadline(&self) -> Option<Instant> {
        self.next_file()
            .into_iter()
            .chain(self.reload_at)
            .chain(self.retry_at)
            .chain(self.rescan_at)
            .min()
    }

    /// Runs what has come due: the config reload, missing roots, the periodic
    /// scan, then the settled files.
    fn tick(&mut self) {
        let now = Instant::now();
        let due = |at: Option<Instant>| at.is_some_and(|at| at <= now);
        if due(self.reload_at) {
            self.reload_at = None;
            self.reload();
        }
        if due(self.retry_at) {
            self.sync_watches();
        }
        if due(self.rescan_at) {
            self.rescan_at = self
                .tracker
                .plan()
                .rescan
                .map(|every| now + every);
            self.sync_watches();
            let lost = std::mem::take(&mut self.events_lost);
            let watcher = &self.config.watcher;
            let scopes: &[Scope] = if watcher.rescan.is_some() || (lost && watcher.scan_on_start) {
                &[Scope::All]
            } else if lost {
                &[Scope::Since(self.started), Scope::Aged]
            } else {
                &[Scope::Aged]
            };
            for root in &self.watched {
                for scope in scopes {
                    scan(&mut self.tracker, &root.path, *scope);
                }
            }
        }
        if self.paused {
            return;
        }
        for file in self.tracker.advance(now, &FsProbe) {
            if self
                .jobs
                .start(&file.path, &file.stat, &file.rule)
            {
                self.pool.submit(Job {
                    path: file.path,
                    seen: (!file.forced).then_some(file.stat),
                    rule: file.rule,
                    settings: Arc::clone(&self.settings),
                });
            }
        }
    }

    /// Handles messages until asked to stop, then ends the jobs. Returns the
    /// program to restart into when an update asked for that.
    fn serve(mut self, rx: &Receiver<Msg>) -> Option<PathBuf> {
        let exe = 'events: loop {
            let first = match self.next_deadline() {
                // The engine holds a sender, so the channel never closes.
                None => rx.recv().ok(),
                Some(deadline) => rx
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .ok(),
            };
            for msg in first.into_iter().chain(rx.try_iter()) {
                match msg {
                    Msg::Fs(res) => self.on_fs(res),
                    Msg::Done(done) => self.on_done(&done),
                    Msg::Placing { job, folder } => self.jobs.placing(&job, folder),
                    Msg::Placed { job, left, current } => self.on_placed(&job, &left, &current),
                    Msg::Restart(exe) => self.restart = Some(exe),
                    Msg::Pause(on) => self.pause(on),
                    Msg::Reload => {
                        // Otherwise the watch reports the change.
                        if !self.config.misc.reload {
                            self.reload();
                        }
                    },
                    Msg::Quit => {
                        log::info!("Stopping rocas");
                        break 'events None;
                    },
                }
            }
            self.tick();
            // Files that are settling would be lost to the new process, and
            // so would a pause.
            if self.restart.is_some()
                && !self.paused
                && self.jobs.running.is_empty()
                && self.tracker.next_deadline().is_none()
            {
                break self.restart.take();
            }
        };
        self.pool.stop();
        // Jobs that ended meanwhile still belong in the history.
        let mut stopped = HashSet::new();
        for msg in rx.try_iter() {
            if let Msg::Done(done) = msg {
                let plan = self.tracker.plan();
                let after = self
                    .jobs
                    .finish(&done, |path| plan.admits(path));
                stopped.extend(after.look);
                if matches!(done.outcome.result, Err(Failure::Cancelled)) {
                    stopped.insert(done.path);
                }
            }
        }
        let left = unhandled(&self.jobs, &self.tracker, stopped);
        if left > 0 {
            log::info!("{left} file(s) were left unhandled");
        }
        exe
    }
}

/// The daemon at the moment it begins to work.
pub struct Started<'a> {
    pub config: &'a Config,
    pub plan: &'a Plan,
    /// The folders that could be watched.
    pub watched: &'a [PathBuf],
    pub control: Control,
}

/// Runs the daemon until it is asked to stop. Returns the program that is to
/// take over, if [`Control::restart`] was called; the lock is free by then.
///
/// `loader` re-reads the configuration whenever the config file changes;
/// `misc.reload = false` turns that off. `started` is called once, when the
/// folders are watched and the lock is held.
///
/// # Errors
///
/// Fails if rocas is already running, if the watcher or the threads cannot be
/// started, or if no folder can be watched and reloading is off.
pub fn run(
    config: Config,
    plan: Plan,
    loader: forgeconf::Loader<Config>,
    started: impl FnOnce(Started<'_>),
) -> Result<Option<PathBuf>, AppError> {
    let state_dir = config.misc.state_dir();
    // Windows cannot replace a running process, so after an update the old one
    // may still be on its way out.
    let wait = if cfg!(windows) && env::var_os(RESTARTED).is_some() {
        RESTART_WAIT
    } else {
        Duration::ZERO
    };
    // Held until the last job has ended.
    let (_instance, history) = open_state(&state_dir, wait)?;
    remove_leftovers(&plan.roots, SystemTime::now());

    let (tx, rx) = mpsc::channel();
    let quit = tx.clone();
    signals::on_quit(move || {
        let _ = quit.send(Msg::Quit);
    })?;
    let pool = new_pool(config.misc.workers, &tx)?;
    let fs = new_fs(&config, &tx)?;

    let state_files =
        [state_dir.join(HISTORY_FILE), state_dir.join(LOCK_FILE), config.misc.log_path()]
            .iter()
            .flat_map(|path| spellings(path))
            .collect();
    let rescan_at = plan
        .rescan
        .map(|every| Instant::now() + every);
    let mut engine = Engine {
        settings: settings(&config),
        config,
        tracker: Tracker::new(plan),
        jobs: Jobs::new(history),
        pool,
        fs,
        watched: Vec::new(),
        missing: Vec::new(),
        tx,
        loader,
        config_file: ConfigFile::new(paths::config_file()),
        state_files,
        config_watch: None,
        config_waiting: false,
        config_failed: None,
        reload_at: None,
        retry_at: None,
        rescan_at,
        events_lost: false,
        started: SystemTime::now(),
        restart: None,
        paused: false,
    };

    engine.protect_own();
    engine.sync_watches();
    if engine.watched.is_empty() && !engine.config.misc.reload {
        return Err(AppError::Message(format!(
            "none of the folders can be watched; fix watcher.watch_paths in '{}'",
            engine.config_file.path.display()
        )));
    }
    let watched: Vec<PathBuf> = engine
        .watched
        .iter()
        .map(|root| root.path.clone())
        .collect();
    let control = Control(engine.tx.clone());
    started(Started {
        config: &engine.config,
        plan: engine.tracker.plan(),
        watched: &watched,
        control,
    });
    log_warnings(engine.tracker.plan());
    Ok(engine.serve(&rx))
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::{fs, thread};

    use super::testing::Temp;
    use super::*;
    use crate::config;

    #[test]
    fn a_pause_holds_files_back_and_loses_none() {
        let temp = Temp::new();
        let folder = |name: &str| {
            let path = temp.0.join(name);
            fs::create_dir_all(&path).unwrap();
            path
        };
        let (inbox, done, state) = (folder("in"), folder("done"), folder("state"));
        let text = format!(
            "[watcher]\nwatch_paths = ['{}']\nsettle_ms = 50\n[misc]\nreload = false\nstate_dir = \
             '{}'\n[[rules]]\npatterns = ['*.pdf']\ndestination = '{}'\n",
            inbox.display(),
            state.display(),
            done.display()
        );
        let config: Config = forgeconf::from_str(&text, forgeconf::FileFormat::Toml).unwrap();
        let plan = Plan::compile(&config).unwrap();
        let loader = config::loader(vec![OsString::from("rocas")]);
        let user = |control: Control| {
            control.pause(true);
            // The daemon has read that before it can see the file.
            thread::sleep(Duration::from_millis(200));
            fs::write(inbox.join("a.pdf"), "x").unwrap();
            thread::sleep(Duration::from_secs(1));
            let held = inbox.join("a.pdf").exists();
            control.pause(false);
            let deadline = Instant::now() + Duration::from_secs(20);
            while !done.join("a.pdf").exists() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(20));
            }
            control.quit();
            held
        };
        thread::scope(|scope| {
            let mut held = None;
            let next = run(config, plan, loader, |daemon| {
                held = Some(scope.spawn(move || user(daemon.control)));
            });
            assert_eq!(next.unwrap(), None);
            assert!(held.unwrap().join().unwrap(), "the file was moved during the pause");
        });
        assert!(done.join("a.pdf").exists());
    }
}
