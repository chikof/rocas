//! The `[misc]` section: logging, updates, state and job settings.

use std::path::PathBuf;

use rocas_actions::settings::all_defaults;
use rocas_system::mover::OnConflict;
use rocas_system::paths;

/// Verbosity of the rocas log.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, forgeconf::Config)]
#[config(rename_all = "lowercase")]
pub enum LogLevel {
    Trace,
    Debug,
    #[default]
    Info,
    Warn,
    Error,
}

impl LogLevel {
    /// The matching [`log::LevelFilter`].
    pub const fn filter(self) -> log::LevelFilter {
        match self {
            Self::Trace => log::LevelFilter::Trace,
            Self::Debug => log::LevelFilter::Debug,
            Self::Info => log::LevelFilter::Info,
            Self::Warn => log::LevelFilter::Warn,
            Self::Error => log::LevelFilter::Error,
        }
    }
}

/// Miscellaneous runtime configuration (logging, update checks).
#[derive(Debug, Clone, PartialEq, forgeconf::Config)]
#[expect(clippy::struct_excessive_bools, reason = "each is a switch in the config file")]
pub struct MiscConfig {
    /// Should I look for updates on startup?
    ///
    /// Only available in builds with self-update (the GitHub release
    /// binaries); package-manager builds ignore it.
    #[config(default = true)]
    pub check_for_updates: bool,

    /// Should I auto update myself?
    ///
    /// Only available in builds with self-update.
    #[config(default = false)]
    pub auto_update: bool,

    /// Rocas log level; info unless set
    #[config(default)]
    pub log_level: LogLevel,

    /// Where should rocas store its log files; defaults to the OS config dir
    ///
    /// Omit to use the default path.
    /// Linux:   ~/.config/rocas/rocas.log
    /// macOS:   ~/Library/Application Support/rocas/rocas.log
    /// Windows: %APPDATA%\rocas\rocas.log
    pub log_file: Option<PathBuf>,

    /// Max limit of a log file size in megabytes
    ///
    /// Rotate the log file when it exceeds this size. 0 disables rotation.
    #[config(default = 10)]
    pub log_max_size_mb: u64,

    /// Number of log files to keep
    ///
    /// Number of rotated log files to keep alongside the active log
    /// (rocas.log.1, rocas.log.2, …).
    #[config(default = 3)]
    pub log_keep_files: u32,

    /// What to do when the destination has that name; rename unless set
    ///
    /// `rename` keeps both ("name (1).ext"), `skip` leaves the incoming file
    /// where it is, `overwrite` replaces the existing file.
    #[config(default)]
    pub on_conflict: OnConflict,

    /// Reload rocas.toml when it changes
    ///
    /// New rules and settings apply without restarting; an invalid file is
    /// reported and the previous configuration stays active.
    #[config(default = true)]
    pub reload: bool,

    /// Where rocas keeps its log, its lock and the list of handled files;
    /// defaults to the directory of the config file
    pub state_dir: Option<PathBuf>,

    /// Show an icon next to the clock; only on Windows and macOS
    #[config(default = true)]
    pub tray: bool,

    /// How many conversions, downloads and other slow jobs run at once
    ///
    /// Moves and renames never wait for them.
    #[config(default = 1)]
    pub workers: usize,
}

impl Default for MiscConfig {
    fn default() -> Self {
        all_defaults()
    }
}

impl MiscConfig {
    /// Where the log, the lock and the history live.
    pub fn state_dir(&self) -> PathBuf {
        self.state_dir
            .as_deref()
            .map_or_else(paths::config_dir, paths::expand_home)
    }

    /// The log file: the configured one, else `rocas.log` in
    /// [`state_dir`](Self::state_dir).
    pub fn log_path(&self) -> PathBuf {
        self.log_file
            .as_deref()
            .map_or_else(|| self.state_dir().join("rocas.log"), paths::expand_home)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::testing::parse;

    #[test]
    fn on_conflict_accepts_every_variant() {
        for (text, expected) in [
            ("rename", OnConflict::Rename),
            ("skip", OnConflict::Skip),
            ("overwrite", OnConflict::Overwrite),
        ] {
            let config = parse(&format!("[misc]\non_conflict = \"{text}\"\n"));
            assert_eq!(config.misc.on_conflict, expected);
        }
    }

    #[test]
    fn explicit_log_file_is_used_verbatim() {
        let config = parse("[misc]\nlog_file = \"/tmp/x.log\"\n");
        assert_eq!(config.misc.log_path(), PathBuf::from("/tmp/x.log"));
    }

    #[test]
    fn default_log_file_lives_next_to_the_config() {
        assert_eq!(parse("").misc.log_path(), paths::config_dir().join("rocas.log"));
    }

    #[test]
    fn log_levels_map_to_filters() {
        assert_eq!(LogLevel::Trace.filter(), log::LevelFilter::Trace);
        assert_eq!(LogLevel::Error.filter(), log::LevelFilter::Error);
    }
}
