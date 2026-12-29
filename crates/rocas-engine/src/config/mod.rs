//! The config file, the environment and the command line, as one value.

pub mod edit;
mod explain;
mod misc;
mod rules;
#[cfg(test)]
mod testing;
mod watcher;

use std::ffi::OsString;
use std::fmt;
use std::path::Path;

use forgeconf::{Config as _, ConfigError};
use rocas_actions::settings::{DownloadConfig, ToolsConfig};
use rocas_system::paths;

use self::explain::QUOTE_HINT;
pub use self::explain::{explain, unknown_keys};
pub use self::misc::{LogLevel, MiscConfig};
pub use self::rules::RuleConfig;
pub use self::watcher::WatcherConfig;

/// Builds the loader for the config file, the environment and `cli_args` (the
/// full argv, program name first).
pub fn loader(cli_args: Vec<OsString>) -> forgeconf::Loader<Config> {
    Config::loader()
        .cli_args(cli_args)
        .on_warning(|warning| log::warn!("{warning}"))
}

/// A tab or a newline in a path is a Windows path in double quotes, where
/// `\t` and `\n` are escapes.
fn no_control_characters(config: &Config) -> Result<(), ConfigError> {
    let check = |key: fmt::Arguments<'_>, path: &Path| {
        if path
            .to_string_lossy()
            .contains(char::is_control)
        {
            let message =
                format!("has a control character, such as a tab or a newline; {QUOTE_HINT}");
            return Err(ConfigError::invalid(message).at_key(&key.to_string()));
        }
        Ok(())
    };
    let Config { watcher, tools, download, rules, misc } = config;
    for (key, path) in [
        ("tools.ffmpeg", &tools.ffmpeg),
        ("tools.ffprobe", &tools.ffprobe),
        ("tools.yt_dlp", &tools.yt_dlp),
    ] {
        check(format_args!("{key}"), path)?;
    }
    for (key, path) in [
        ("tools.curl", &tools.curl),
        ("watcher.watch_path", &watcher.watch_path),
        ("download.folder", &download.folder),
        ("misc.state_dir", &misc.state_dir),
        ("misc.log_file", &misc.log_file),
    ] {
        if let Some(path) = path {
            check(format_args!("{key}"), path)?;
        }
    }
    for path in &watcher.watch_paths {
        check(format_args!("watcher.watch_paths"), path)?;
    }
    for (index, rule) in rules.iter().enumerate() {
        for folder in &rule.folders {
            check(format_args!("rules[{index}].folders"), folder)?;
        }
        if let Some(destination) = &rule.destination {
            check(format_args!("rules[{index}].destination"), Path::new(destination))?;
        }
        for (step, action) in rule.actions.iter().enumerate() {
            if let Some(to) = action.to() {
                check(format_args!("rules[{index}].actions[{step}].to"), Path::new(to))?;
            }
        }
    }
    Ok(())
}

/// Rocas watches folders and handles new files by rule: it moves, renames,
/// converts, extracts and downloads them, or runs your own programs.
///
/// Commands: "get URL... [--to FOLDER] [--audio]" downloads links, "apply
/// PATH... [--dry-run]" runs the rules once, "check" tests the configuration,
/// "settings" opens the settings window, "autostart on" (or off) starts rocas
/// on login, "quit" ends the running rocas.
/// Also: --config FILE reads another config file; -b, --boot toggles
/// starting rocas on login, then keeps running; -V, --version prints the
/// version; --setup runs the setup wizard.
#[derive(Debug, Clone, PartialEq, forgeconf::Config)]
#[config(
    file(path = paths::config_file(), optional),
    env_prefix = "ROCAS_",
    validate = no_control_characters
)]
pub struct Config {
    #[config(default)]
    pub watcher: WatcherConfig,

    #[config(default)]
    pub tools: ToolsConfig,

    #[config(default)]
    pub download: DownloadConfig,

    pub rules: Vec<RuleConfig>,

    #[config(default)]
    pub misc: MiscConfig,
}

impl Config {
    /// The configuration of an empty file.
    pub fn default_values() -> Self {
        rocas_actions::settings::all_defaults()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use forgeconf::FileFormat;
    use rocas_actions::ActionConfig;
    use rocas_actions::convert::ConvertConfig;
    use rocas_actions::files::PlaceConfig;
    use rocas_actions::options::{Original, Short};
    use rocas_actions::run::RunConfig;
    use rocas_actions::size::ByteSize;
    use rocas_system::mover::OnConflict;

    use super::testing::parse;
    use super::*;

    #[test]
    fn empty_file_yields_every_default() {
        let config = parse("");
        assert_eq!(
            config,
            Config {
                watcher: WatcherConfig {
                    watch_path: None,
                    watch_paths: vec![],
                    recursive: false,
                    max_depth: None,
                    poll: false,
                    interval_millis: 1000,
                    debounce_ms: 50,
                    rename_timeout_ms: 50,
                    settle_ms: 1000,
                    max_wait_secs: 300,
                    ignore: None,
                    scan_on_start: false,
                    rescan: None,
                },
                tools: ToolsConfig {
                    ffmpeg: "ffmpeg".into(),
                    ffprobe: "ffprobe".into(),
                    yt_dlp: "yt-dlp".into(),
                    curl: None,
                    timeout: None,
                },
                download: DownloadConfig {
                    folder: None,
                    max_size: ByteSize(4_000_000_000),
                    max_height: 1080,
                    args: vec![],
                },
                rules: vec![],
                misc: MiscConfig {
                    check_for_updates: true,
                    auto_update: false,
                    log_level: LogLevel::Info,
                    log_file: None,
                    log_max_size_mb: 10,
                    log_keep_files: 3,
                    on_conflict: OnConflict::Rename,
                    reload: true,
                    state_dir: None,
                    tray: true,
                    workers: 1,
                },
            }
        );
    }

    #[test]
    fn control_characters_in_paths_are_refused() {
        for (text, key) in [
            ("[watcher]\nwatch_paths = [\"D:\\temp\"]\n", "watcher.watch_paths"),
            ("[misc]\nstate_dir = \"D:\\new\"\n", "misc.state_dir"),
            (
                "[[rules]]\npatterns = [\"*\"]\ndestination = \"D:\\temp\\new\"\n",
                "rules[0].destination",
            ),
            (
                "[[rules]]\npatterns = [\"*\"]\nactions = [{ copy = \"D:\\temp\" }]\n",
                "rules[0].actions[0].to",
            ),
        ] {
            let error = forgeconf::from_str::<Config>(text, FileFormat::Toml)
                .expect_err("a tab or newline in a path")
                .to_string();
            assert!(error.starts_with(&format!("{key}: has a control character")), "{error}");
        }
    }

    #[test]
    fn present_section_keeps_defaults_for_missing_keys() {
        let config = parse(
            "[watcher]\nrecursive = true\nsettle_ms = 250\n\n[misc]\non_conflict = \"skip\"\n",
        );
        assert!(config.watcher.recursive);
        assert_eq!(config.watcher.settle_ms, 250);
        assert_eq!(config.watcher.debounce_ms, 50);
        assert_eq!(config.misc.on_conflict, OnConflict::Skip);
        assert!(config.misc.reload);
    }

    #[test]
    fn a_2x_rule_still_loads() {
        let config = parse("[[rules]]\npatterns = [\"*.pdf\"]\ndestination = \"/docs\"\n");
        assert_eq!(
            config.rules,
            [RuleConfig {
                patterns: vec!["*.pdf".into()],
                destination: Some("/docs".into()),
                ..RuleConfig::default()
            }]
        );
    }

    #[test]
    fn actions_load_in_their_short_and_long_forms() {
        let config = parse(
            r#"
            [[rules]]
            kinds = ["video"]
            min_size = "10 MB"
            older_than = "7d"
            actions = [
                { convert = { to = "mp4", max_size = "25 MB", original = "trash" } },
                { convert = "webm" },
                { run = { command = ["echo", "{path}"], timeout = "5m" } },
                { move = "~/Videos/{year}" },
                "trash",
            ]
            "#,
        );
        let rule = &config.rules[0];
        assert_eq!(rule.kinds, [rocas_actions::kind::Kind::Video]);
        assert_eq!(rule.min_size, Some(ByteSize(10_000_000)));
        assert_eq!(rule.older_than, Some(Duration::from_hours(7 * 24)));
        assert_eq!(
            rule.actions,
            [
                ActionConfig::Convert(Short(ConvertConfig {
                    max_size: Some(ByteSize(25_000_000)),
                    original: Original::Trash,
                    ..ConvertConfig::from("mp4".to_owned())
                })),
                ActionConfig::Convert(Short(ConvertConfig::from("webm".to_owned()))),
                ActionConfig::Run(RunConfig {
                    command: vec!["echo".into(), "{path}".into()],
                    output: None,
                    timeout: Some(Duration::from_secs(300)),
                    original: Original::Keep,
                }),
                ActionConfig::Move(Short(PlaceConfig::from("~/Videos/{year}".to_owned()))),
                ActionConfig::Trash,
            ]
        );
    }

    #[test]
    fn a_misspelled_option_of_an_action_is_reported() {
        let error = forgeconf::from_str::<Config>(
            "[[rules]]\npatterns = [\"*\"]\nactions = [{ convert = { to = \"mp4\", qualty = \
             \"low\" } }]\n",
            FileFormat::Toml,
        )
        .expect_err("qualty is not an option")
        .to_string();
        assert!(error.contains("did you mean \"quality\""), "{error}");
    }
}
