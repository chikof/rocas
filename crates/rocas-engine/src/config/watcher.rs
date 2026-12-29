//! The `[watcher]` section: which folders are watched and how.

use std::path::PathBuf;
use std::time::Duration;

use rocas_actions::settings::all_defaults;
use rocas_system::paths;

/// Configuration for the filesystem watcher.
#[derive(Debug, Clone, PartialEq, forgeconf::Config)]
pub struct WatcherConfig {
    /// Directory to watch; defaults to your Downloads directory
    ///
    /// Used when `watch_paths` is empty.
    pub watch_path: Option<PathBuf>,

    /// Multiple directories to watch simultaneously
    ///
    /// When non-empty this takes precedence over `watch_path`. All
    /// directories share the same `recursive`, `max_depth`, and timing
    /// settings.
    pub watch_paths: Vec<PathBuf>,

    /// Should rocas look into directories?
    #[config(default = false)]
    pub recursive: bool,

    /// How deep should rocas look into directories?
    ///
    /// Only available if recursive is enabled.
    pub max_depth: Option<usize>,

    /// Poll for changes instead of using OS notifications
    ///
    /// Turn this on for network drives, where the OS does not report
    /// changes. It costs a wake-up every `interval_millis`.
    #[config(default = false)]
    pub poll: bool,

    /// How often to poll for changes when `poll` is on (ms)
    ///
    /// Ignored unless `poll` is true.
    #[config(default = 1000)]
    pub interval_millis: u64,

    /// Collapse events within this window (ms)
    ///
    /// Events within this window for the same path are collapsed into one.
    /// Increase on slow network drives or when batch copy tools fire many
    /// rapid events.
    #[config(default = 50)]
    pub debounce_ms: u64,

    /// No longer used; 2.x configs may still set it
    #[config(default = 50, deprecated = "rocas no longer needs it; remove it")]
    pub rename_timeout_ms: u64,

    /// Move a file once its size and mtime stay unchanged this long (ms)
    ///
    /// Keeps rocas from moving a download that is still being written.
    #[config(default = 1000)]
    pub settle_ms: u64,

    /// Move a file anyway after waiting this long for it to settle (s)
    ///
    /// A warning is logged when this limit is hit.
    #[config(default = 300)]
    pub max_wait_secs: u64,

    /// Filename globs never moved; partial downloads and lock files unless set
    ///
    /// Defaults to *.part, *.crdownload, *.download, *.partial, *.tmp,
    /// *.opdownload and .~lock.*. Setting this replaces the whole list.
    pub ignore: Option<Vec<String>>,

    /// Organize files already present in the watched directories at startup
    #[config(default = false)]
    pub scan_on_start: bool,

    /// Look through the watched folders again this often
    ///
    /// Off by default, so an idle rocas never wakes up. A rule with
    /// `older_than` turns it on (every hour), as no event tells when a file
    /// gets old.
    pub rescan: Option<Duration>,
}

impl Default for WatcherConfig {
    fn default() -> Self {
        all_defaults()
    }
}

impl WatcherConfig {
    /// The configured ignore list, else partial downloads and lock files.
    pub fn ignore(&self) -> Vec<String> {
        self.ignore.clone().unwrap_or_else(|| {
            [
                "*.part",
                "*.crdownload",
                "*.download",
                "*.partial",
                "*.tmp",
                "*.opdownload",
                ".~lock.*",
            ]
            .map(String::from)
            .to_vec()
        })
    }

    /// Returns the effective list of directories to watch: `watch_paths` if
    /// it is non-empty, else `watch_path`, else the OS downloads directory.
    pub fn effective_paths(&self) -> Vec<PathBuf> {
        if !self.watch_paths.is_empty() {
            return self
                .watch_paths
                .iter()
                .map(|path| paths::expand_home(path))
                .collect();
        }
        vec![
            self.watch_path
                .as_deref()
                .map_or_else(paths::downloads_dir, paths::expand_home),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::testing::parse;

    #[test]
    fn ignore_replaces_the_default_list() {
        let config = parse("[watcher]\nignore = [\"*.bak\"]\n");
        assert_eq!(config.watcher.ignore(), ["*.bak"]);
        assert!(
            parse("")
                .watcher
                .ignore()
                .contains(&"*.part".to_owned())
        );
    }

    #[test]
    fn watch_paths_win_over_watch_path() {
        let config = parse("[watcher]\nwatch_path = \"/a\"\nwatch_paths = [\"/b\", \"/c\"]\n");
        assert_eq!(config.watcher.effective_paths(), [PathBuf::from("/b"), PathBuf::from("/c")]);
    }

    #[test]
    fn watch_path_is_used_alone() {
        let config = parse("[watcher]\nwatch_path = \"/a\"\n");
        assert_eq!(config.watcher.effective_paths(), [PathBuf::from("/a")]);
    }

    #[test]
    fn nothing_set_watches_one_directory() {
        assert_eq!(
            parse("")
                .watcher
                .effective_paths()
                .len(),
            1
        );
    }
}
