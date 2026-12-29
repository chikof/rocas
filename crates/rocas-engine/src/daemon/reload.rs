//! The config file: watching it, reloading it and switching to what it says.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use notify::event::ModifyKind;
use notify::{Event, EventKind};

use super::Engine;
use super::msg::new_fs;
use super::roots::spellings;
use crate::config::{self, Config};
use crate::plan::Plan;
use crate::worker::Settings;

/// Floor for the reload debounce: editors save by writing a temporary file
/// and renaming it over the config, which takes several events.
const MIN_RELOAD_DEBOUNCE: Duration = Duration::from_millis(100);

/// The config file as the watcher reports it.
pub(super) struct ConfigFile {
    pub(super) path: PathBuf,
    dir: PathBuf,
    pub(super) paths: Vec<PathBuf>,
}

/// The deepest existing directory on the way to `dir`, `dir` itself first.
fn nearest_existing(dir: &Path) -> Option<PathBuf> {
    dir.ancestors()
        .find(|a| a.is_dir())
        .map(Path::to_path_buf)
}

impl ConfigFile {
    pub(super) fn new(path: PathBuf) -> Self {
        let dir = path
            .parent()
            .unwrap_or(Path::new("."))
            .to_path_buf();
        let paths = spellings(&path);
        Self { path, dir, paths }
    }

    /// The same file with its spellings looked up again, for after the
    /// directory came into being.
    fn refreshed(&self) -> Self {
        Self::new(self.path.clone())
    }

    /// Whether `event` created, changed, renamed or removed the file. Reading
    /// it produces access events, which must not count.
    pub(super) fn concerns(&self, event: &Event) -> bool {
        matches!(event.kind, EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_))
            && event
                .paths
                .iter()
                .any(|p| self.paths.contains(p))
    }
}

/// Logs what the configuration allows but surely does not mean.
pub(super) fn log_warnings(plan: &Plan) {
    for warning in &plan.warnings {
        log::warn!("{warning}");
    }
    for warning in config::unknown_keys() {
        log::warn!("{warning}");
    }
}

pub(super) fn settings(config: &Config) -> Arc<Settings> {
    Arc::new(Settings {
        tools: config.tools.clone(),
        download: config.download.clone(),
    })
}

impl Engine {
    /// Watches for the config file's directory, or while it does not exist
    /// yet its nearest existing ancestor, so a directory created later is
    /// noticed instead of reloads staying off. The watch is non-recursive and
    /// only added where no watch root already provides it; it moves to the
    /// next level down as each missing directory appears, so an idle daemon
    /// still never wakes.
    pub(super) fn watch_config_dir(&mut self) {
        let want = self
            .config
            .misc
            .reload
            .then(|| nearest_existing(&self.config_file.dir))
            .flatten();
        self.config_waiting = want
            .as_ref()
            .is_some_and(|dir| *dir != self.config_file.dir);
        let want = want.filter(|dir| !self.covered(dir));

        if let Some(old) = self
            .config_watch
            .take_if(|old| want.as_ref() != Some(old))
            && !self.covered(&old)
        {
            self.unwatch(&old);
        }
        let Some(dir) = want.filter(|dir| self.config_watch.as_ref() != Some(dir)) else {
            return;
        };
        match self.fs.watch(&dir, false) {
            Ok(()) => self.config_watch = Some(dir),
            Err(e) => {
                if self
                    .config_failed
                    .replace(dir.clone())
                    .as_ref()
                    != Some(&dir)
                {
                    log::warn!("Config reload unavailable: cannot watch '{}': {e}", dir.display());
                }
            },
        }
    }

    /// Whether a watch root already delivers the events of `dir`.
    fn covered(&self, dir: &Path) -> bool {
        self.watched
            .iter()
            .any(|root| root.path == dir || (root.recursive && dir.starts_with(&root.path)))
    }

    /// Moves the config watch down once a missing config directory appears,
    /// and picks up a config file that was written in the meantime.
    pub(super) fn config_dir_changed(&mut self, event: &Event, now: Instant) {
        let appeared =
            matches!(event.kind, EventKind::Create(_) | EventKind::Modify(ModifyKind::Name(_)));
        if !(self.config_waiting && appeared) {
            return;
        }
        self.watch_config_dir();
        if !self.config_waiting {
            self.config_file = self.config_file.refreshed();
            self.protect_own();
            self.schedule_reload(now);
        }
    }

    pub(super) fn schedule_reload(&mut self, now: Instant) {
        let window = Duration::from_millis(self.config.watcher.debounce_ms);
        self.reload_at = Some(now + window.max(MIN_RELOAD_DEBOUNCE));
    }

    pub(super) fn reload(&mut self) {
        let loaded = self
            .loader
            .load()
            .map_err(|e| config::explain(&e))
            .and_then(|config| {
                let plan = (config != self.config)
                    .then(|| Plan::compile(&config))
                    .transpose()?;
                Ok((config, plan))
            });
        match loaded {
            Ok((config, plan)) => {
                if let Some(plan) = plan {
                    self.apply(config, plan);
                } else {
                    // Nothing changed, but a missing folder may be back.
                    self.sync_watches();
                }
                log_warnings(self.tracker.plan());
            },
            Err(e) => {
                log::error!("Config reload failed, keeping the previous configuration:\n{e}");
            },
        }
    }

    /// Switches to a freshly loaded configuration without a restart.
    fn apply(&mut self, config: Config, plan: Plan) {
        let backend_changed = (config.watcher.poll, config.watcher.interval_millis)
            != (self.config.watcher.poll, self.config.watcher.interval_millis)
            && (config.watcher.poll || self.config.watcher.poll);
        if config.misc.workers != self.config.misc.workers {
            log::warn!("misc.workers changed; restart rocas for it to take effect.");
        }
        log::set_max_level(config.misc.log_level.filter());
        if !config.misc.reload {
            self.reload_at = None;
        }
        let rules = plan.rules.len();
        self.rescan_at = plan
            .rescan
            .map(|every| Instant::now() + every);
        self.settings = settings(&config);
        self.tracker.set_plan(plan);
        self.config = config;

        if backend_changed {
            match new_fs(&self.config, &self.tx) {
                Ok(fs) => {
                    self.fs = fs;
                    self.watched.clear();
                    self.config_watch = None;
                },
                Err(e) => log::error!("Cannot switch the watch backend: {e}"),
            }
        }
        let (added, removed) = self.sync_watches();
        log::info!(
            "Config reloaded: {rules} rule(s), {} director{} watched (+{added} -{removed})",
            self.watched.len(),
            if self.watched.len() == 1 { "y" } else { "ies" },
        );
    }
}
