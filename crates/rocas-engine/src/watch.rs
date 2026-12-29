//! Thin adapter over `notify`: the platform's native backend, or the poll
//! backend for network drives where native events never arrive.

use std::path::Path;
use std::time::Duration;

use notify::{
    Config,
    EventHandler,
    PollWatcher,
    RecommendedWatcher,
    RecursiveMode,
    Result,
    Watcher,
};

pub enum FsWatcher {
    Native(RecommendedWatcher),
    Poll(PollWatcher),
}

impl FsWatcher {
    /// Builds a watcher delivering raw events to `handler`. `poll` is the poll
    /// interval when the poll backend is wanted, `None` for the native one.
    pub fn new(poll: Option<Duration>, handler: impl EventHandler) -> Result<Self> {
        // A link below a watched folder leads to files nobody asked rocas to
        // touch. A watched folder that is a link is still followed.
        let config = Config::default().with_follow_symlinks(false);
        match poll {
            Some(interval) => PollWatcher::new(
                handler,
                config
                    .with_poll_interval(interval)
                    .with_compare_contents(false),
            )
            .map(Self::Poll),
            None => RecommendedWatcher::new(handler, config).map(Self::Native),
        }
    }

    pub fn watch(&mut self, path: &Path, recursive: bool) -> Result<()> {
        let mode = if recursive { RecursiveMode::Recursive } else { RecursiveMode::NonRecursive };
        match self {
            Self::Native(w) => w.watch(path, mode),
            Self::Poll(w) => w.watch(path, mode),
        }
    }

    pub fn unwatch(&mut self, path: &Path) -> Result<()> {
        match self {
            Self::Native(w) => w.unwatch(path),
            Self::Poll(w) => w.unwatch(path),
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;
    use std::sync::mpsc;
    use std::time::Instant;
    use std::{env, fs, process};

    use forgeconf::FileFormat;

    use super::*;
    use crate::config::Config as Settings;
    use crate::plan::Plan;

    #[test]
    fn a_linked_root_is_watched_and_links_below_it_are_not_followed() {
        let dir = env::temp_dir().join(format!("rocas-watch-{}", process::id()));
        let real = dir.join("real");
        let outside = dir.join("outside");
        let root = dir.join("root");
        fs::create_dir_all(&real).unwrap();
        fs::create_dir(&outside).unwrap();
        symlink(&real, &root).unwrap();
        symlink(&outside, real.join("inner")).unwrap();
        let mut settings: Settings =
            forgeconf::from_str("[watcher]\nrecursive = true\n", FileFormat::Toml).unwrap();
        settings.watcher.watch_paths = vec![root.clone()];
        let plan = Plan::compile(&settings).unwrap();
        let (tx, rx) = mpsc::channel::<Result<notify::Event>>();
        let mut watcher = FsWatcher::new(None, tx).unwrap();
        watcher.watch(&root, true).unwrap();

        fs::write(outside.join("outside.txt"), "x").unwrap();
        // Written second: once it is reported, the first would have been too.
        fs::write(real.join("through.txt"), "x").unwrap();

        let deadline = Instant::now() + Duration::from_secs(10);
        let mut seen: Vec<PathBuf> = Vec::new();
        let through = loop {
            if let Some(path) = seen
                .iter()
                .find(|path| path.ends_with("through.txt"))
            {
                break path.clone();
            }
            let event = rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("the file is reported")
                .expect("watching works");
            seen.extend(event.paths);
        };
        drop(watcher);
        fs::remove_dir_all(&dir).unwrap();

        assert!(plan.admits(&through), "{}", through.display());
        assert!(
            !seen
                .iter()
                .any(|path| path.ends_with("outside.txt")),
            "{seen:?}"
        );
    }
}
