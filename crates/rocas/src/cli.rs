//! Pre-parsing of the commands and the options that are not settings.
//!
//! `get`, `apply`, `--boot`, `--setup` and the like are actions, not
//! configuration: they are taken out of argv before forgeconf sees it, so a
//! file or environment value can never toggle autostart on every launch. A
//! token that is the value of a preceding value-taking flag
//! (`--watcher.watch-path -b`) is left alone.

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

use forgeconf::{FromNode, Shape};
use rocas_engine::config::Config;

/// The result of [`parse`].
#[derive(Debug, PartialEq, Eq)]
pub struct Args {
    /// `--boot` / `-b` was given.
    pub boot: bool,
    /// `--setup` was given.
    pub setup: bool,
    /// `--version` / `-V` was given.
    pub version: bool,
    /// `--config FILE` was given.
    pub config: Option<PathBuf>,
    /// What to run once instead of the daemon.
    pub command: Option<Command>,
    /// Everything else, program name first, for the config loader.
    pub rest: Vec<OsString>,
}

/// A command that runs once and exits.
#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Get {
        urls: Vec<String>,
        to: Option<PathBuf>,
        audio: bool,
    },
    Apply {
        paths: Vec<PathBuf>,
        dry_run: bool,
    },
    Check,
    /// Opens the settings window.
    Settings,
    /// Starts on login from now on, or not.
    Autostart {
        on: bool,
    },
    /// Ends the running daemon.
    Quit,
}

/// One command-line flag generated from the config shape.
struct Flag {
    long: String,
    short: Option<char>,
    is_bool: bool,
}

/// Splits the commands and actions out of `argv` (program name first, kept in
/// `rest`). The error is one line for the user.
pub fn parse(argv: Vec<OsString>) -> Result<Args, String> {
    let flags = flags();
    let mut out = Args {
        boot: false,
        setup: false,
        version: false,
        config: None,
        command: None,
        rest: Vec::with_capacity(argv.len()),
    };
    // The command and its links or paths.
    let mut words = Vec::new();
    let (mut to, mut audio, mut dry_run) = (None, false, false);
    let mut help = false;
    let mut options = true;
    let mut tokens = argv.into_iter();
    out.rest.extend(tokens.next());

    while let Some(token) = tokens.next() {
        if !options
            || token.len() < 2
            || !token
                .as_encoded_bytes()
                .starts_with(b"-")
        {
            words.push(token);
            continue;
        }
        match token.to_str() {
            Some("--") => options = false,
            Some("--boot" | "-b") => out.boot = true,
            Some("--setup") => out.setup = true,
            Some("--version" | "-V") => out.version = true,
            Some("--help" | "-h") => help = true,
            Some("--audio") => audio = true,
            Some("--dry-run") => dry_run = true,
            Some("--config") => {
                out.config = Some(separate(tokens.next(), "--config needs a file")?);
            },
            Some("--to") => to = Some(separate(tokens.next(), "--to needs a folder")?),
            text => {
                if let Some(file) = inline(&token, "--config=") {
                    out.config = Some(nonempty(file, "--config needs a file")?);
                } else if let Some(folder) = inline(&token, "--to=") {
                    to = Some(nonempty(folder, "--to needs a folder")?);
                } else {
                    // forgeconf reports a non-UTF-8 argument itself.
                    let consumes = text.is_some_and(|text| takes_value(&flags, text));
                    out.rest.push(token);
                    if consumes {
                        out.rest.extend(tokens.next());
                    }
                }
            },
        }
    }

    // forgeconf prints the help when it loads; no command is checked or run.
    if help
        || words
            .first()
            .is_some_and(|word| word == "help")
    {
        // In front, so that no flag takes it as its value.
        out.rest.insert(1, "--help".into());
        return Ok(out);
    }

    if out.boot && !words.is_empty() {
        return Err("--boot cannot go with a command; run 'rocas --boot' on its own".into());
    }
    out.command = command(words, to, audio, dry_run)?;
    Ok(out)
}

/// The command that `words` spell out with the options that belong to it.
fn command(
    words: Vec<OsString>,
    to: Option<PathBuf>,
    audio: bool,
    dry_run: bool,
) -> Result<Option<Command>, String> {
    let mut words = words.into_iter();
    let name = match words.next() {
        None => None,
        Some(word) => match word.to_str() {
            Some("get") => Some("get"),
            Some("apply") => Some("apply"),
            Some("check") => Some("check"),
            Some("settings") => Some("settings"),
            Some("autostart") => Some("autostart"),
            Some("quit") => Some("quit"),
            _ => {
                return Err(format!(
                    "unknown command '{}'; the commands are settings, get, apply, check, autostart \
                     and quit, and 'rocas --help' lists the options",
                    word.display()
                ));
            },
        },
    };
    if dry_run && name != Some("apply") {
        return Err("--dry-run only goes with apply".into());
    }
    if (to.is_some() || audio) && name != Some("get") {
        return Err("--to and --audio only go with get".into());
    }

    Ok(match name {
        Some("get") => {
            let urls = words
                .map(|url| {
                    url.into_string()
                        .map_err(|url| format!("the link '{}' is not valid UTF-8", url.display()))
                })
                .collect::<Result<Vec<_>, _>>()?;
            if urls.is_empty() {
                return Err("get needs a link: rocas get URL... [--to DIR] [--audio]".into());
            }
            Some(Command::Get { urls, to, audio })
        },
        Some("apply") => Some(Command::Apply {
            paths: words.map(PathBuf::from).collect(),
            dry_run,
        }),
        Some("autostart") => {
            let on = match (
                words
                    .next()
                    .as_deref()
                    .and_then(OsStr::to_str),
                words.next(),
            ) {
                (Some("on"), None) => true,
                (Some("off"), None) => false,
                _ => return Err("write 'rocas autostart on' or 'rocas autostart off'".into()),
            };
            Some(Command::Autostart { on })
        },
        Some(name) => {
            if words.next().is_some() {
                return Err(format!("{name} takes no arguments"));
            }
            Some(match name {
                "settings" => Command::Settings,
                "quit" => Command::Quit,
                _ => Command::Check,
            })
        },
        None => None,
    })
}

/// The value token after `--config` or `--to`. One that looks like an option
/// means the value was forgotten.
fn separate(token: Option<OsString>, missing: &str) -> Result<PathBuf, String> {
    match token {
        Some(token)
            if !token
                .as_encoded_bytes()
                .starts_with(b"-") =>
        {
            nonempty(&token, missing)
        },
        _ => Err(missing.to_owned()),
    }
}

fn nonempty(value: &OsStr, missing: &str) -> Result<PathBuf, String> {
    if value.is_empty() { Err(missing.to_owned()) } else { Ok(PathBuf::from(value)) }
}

/// The `VALUE` of a `--flag=VALUE` token; `prefix` is `--flag=`.
fn inline<'a>(token: &'a OsStr, prefix: &str) -> Option<&'a OsStr> {
    let value = token
        .as_encoded_bytes()
        .strip_prefix(prefix.as_bytes())?;
    // SAFETY: the bytes are split right after a non-empty UTF-8 substring,
    // which `from_encoded_bytes_unchecked` allows.
    #[expect(unsafe_code, reason = "std has no safe way to split an OsStr")]
    Some(unsafe { OsStr::from_encoded_bytes_unchecked(value) })
}

/// Whether `token` is a flag followed by a separate value token.
fn takes_value(flags: &[Flag], token: &str) -> bool {
    if let Some(long) = token.strip_prefix("--") {
        if long.contains('=') {
            return false;
        }
        if let Some(flag) = flags
            .iter()
            .find(|flag| flag.long == long)
        {
            return !flag.is_bool;
        }
        let negated_bool = long
            .strip_prefix("no-")
            .is_some_and(|name| {
                flags
                    .iter()
                    .any(|flag| flag.is_bool && flag.long == name)
            });
        return !negated_bool;
    }

    let mut chars = token
        .strip_prefix('-')
        .unwrap_or_default()
        .chars();
    match (chars.next(), chars.next()) {
        (Some(short), None) => flags
            .iter()
            .find(|flag| flag.short == Some(short))
            .is_none_or(|flag| !flag.is_bool),
        _ => false,
    }
}

/// Every flag forgeconf generates for [`Config`].
fn flags() -> Vec<Flag> {
    let mut out = Vec::new();
    collect(<Config as FromNode>::shape(), &mut Vec::new(), &mut out);
    out
}

fn collect(shape: Shape, path: &mut Vec<&'static str>, out: &mut Vec<Flag>) {
    let Shape::Struct(info) = shape else { return };
    for field in info.fields() {
        let mut shape = field.shape();
        while let Shape::Optional(inner) = shape {
            shape = inner();
        }
        if field.is_flatten() {
            collect(shape, path, out);
        } else if matches!(shape, Shape::Struct(_)) {
            path.push(field.key());
            collect(shape, path, out);
            path.pop();
        } else if !field.is_skip_cli() {
            let long = field.flag_name().map_or_else(
                || {
                    let mut name = path
                        .iter()
                        .map(|segment| segment.replace('_', "-"))
                        .collect::<Vec<_>>();
                    name.push(field.key().replace('_', "-"));
                    name.join(".")
                },
                str::to_owned,
            );
            out.push(Flag {
                long,
                short: field.short_flag(),
                is_bool: matches!(shape, Shape::Bool),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_str(tokens: &[&str]) -> Result<Args, String> {
        parse(
            tokens
                .iter()
                .map(OsString::from)
                .collect(),
        )
    }

    fn lossy(rest: &[OsString]) -> Vec<String> {
        rest.iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    fn parsed(tokens: &[&str]) -> (bool, bool, Vec<String>) {
        let args = parse_str(tokens).expect("valid command line");
        (args.boot, args.version, lossy(&args.rest))
    }

    fn setup_flag(tokens: &[&str]) -> (bool, Vec<String>) {
        let args = parse_str(tokens).expect("valid command line");
        (args.setup, lossy(&args.rest))
    }

    fn command(tokens: &[&str]) -> Command {
        parse_str(tokens)
            .expect("valid command line")
            .command
            .expect("a command")
    }

    fn error(tokens: &[&str]) -> String {
        parse_str(tokens).expect_err("invalid command line")
    }

    fn get(urls: &[&str], to: Option<&str>, audio: bool) -> Command {
        Command::Get {
            urls: urls
                .iter()
                .map(|url| (*url).to_owned())
                .collect(),
            to: to.map(PathBuf::from),
            audio,
        }
    }

    fn apply(paths: &[&str], dry_run: bool) -> Command {
        Command::Apply {
            paths: paths
                .iter()
                .map(PathBuf::from)
                .collect(),
            dry_run,
        }
    }

    #[test]
    fn setup_is_taken_out_of_argv() {
        assert_eq!(setup_flag(&["rocas", "--setup"]), (true, vec!["rocas".into()]));
        assert_eq!(
            setup_flag(&["rocas", "--misc.log-level", "debug", "--setup"]),
            (true, vec!["rocas".into(), "--misc.log-level".into(), "debug".into()])
        );
    }

    #[test]
    fn setup_is_off_by_default() {
        assert!(!setup_flag(&["rocas"]).0);
    }

    #[test]
    fn setup_as_a_value_is_kept() {
        let (setup, rest) = setup_flag(&["rocas", "--misc.log-file", "--setup"]);
        assert!(!setup);
        assert_eq!(rest, ["rocas", "--misc.log-file", "--setup"]);
    }

    #[test]
    fn bool_flag_does_not_consume_setup() {
        let (setup, rest) = setup_flag(&["rocas", "--watcher.recursive", "--setup"]);
        assert!(setup);
        assert_eq!(rest, ["rocas", "--watcher.recursive"]);
    }

    #[test]
    fn inline_value_does_not_consume_setup() {
        let (setup, rest) = setup_flag(&["rocas", "--watcher.watch-path=x", "--setup"]);
        assert!(setup);
        assert_eq!(rest, ["rocas", "--watcher.watch-path=x"]);
    }
    #[test]
    fn long_boot() {
        assert_eq!(parsed(&["rocas", "--boot"]), (true, false, vec!["rocas".into()]));
    }

    #[test]
    fn short_boot() {
        assert_eq!(parsed(&["rocas", "-b"]), (true, false, vec!["rocas".into()]));
    }

    #[test]
    fn long_version() {
        assert_eq!(parsed(&["rocas", "--version"]), (false, true, vec!["rocas".into()]));
    }

    #[test]
    fn short_version() {
        assert_eq!(parsed(&["rocas", "-V"]), (false, true, vec!["rocas".into()]));
    }

    #[test]
    fn no_actions_leaves_argv_untouched() {
        let (boot, version, rest) = parsed(&["rocas", "--misc.log-level", "debug"]);
        assert_eq!((boot, version), (false, false));
        assert_eq!(rest, ["rocas", "--misc.log-level", "debug"]);
    }

    #[test]
    fn value_of_a_value_flag_is_kept() {
        let (boot, _, rest) = parsed(&["rocas", "--watcher.watch-path", "-b"]);
        assert!(!boot);
        assert_eq!(rest, ["rocas", "--watcher.watch-path", "-b"]);
    }

    #[test]
    fn version_as_a_value_is_kept() {
        let (_, version, rest) = parsed(&["rocas", "--misc.log-file", "--version"]);
        assert!(!version);
        assert_eq!(rest, ["rocas", "--misc.log-file", "--version"]);
    }

    #[test]
    fn bool_flag_does_not_consume_boot() {
        let (boot, _, rest) = parsed(&["rocas", "--watcher.recursive", "-b"]);
        assert!(boot);
        assert_eq!(rest, ["rocas", "--watcher.recursive"]);
    }

    #[test]
    fn negated_bool_flag_does_not_consume_boot() {
        let (boot, _, rest) = parsed(&["rocas", "--no-watcher.recursive", "-b"]);
        assert!(boot);
        assert_eq!(rest, ["rocas", "--no-watcher.recursive"]);
    }

    #[test]
    fn inline_value_does_not_consume_boot() {
        let (boot, _, rest) = parsed(&["rocas", "--watcher.watch-path=x", "-b"]);
        assert!(boot);
        assert_eq!(rest, ["rocas", "--watcher.watch-path=x"]);
    }

    #[test]
    fn list_flag_consumes_one_value() {
        let (boot, _, rest) = parsed(&["rocas", "--watcher.watch-paths", "a", "-b"]);
        assert!(boot);
        assert_eq!(rest, ["rocas", "--watcher.watch-paths", "a"]);
    }

    #[test]
    fn order_is_preserved_around_actions() {
        let (boot, version, rest) = parsed(&[
            "/usr/bin/rocas",
            "--misc.log-level",
            "debug",
            "-b",
            "--watcher.recursive",
            "-V",
            "--watcher.max-depth",
            "2",
        ]);
        assert!(boot && version);
        assert_eq!(
            rest,
            [
                "/usr/bin/rocas",
                "--misc.log-level",
                "debug",
                "--watcher.recursive",
                "--watcher.max-depth",
                "2"
            ]
        );
    }

    #[test]
    fn empty_argv_stays_empty() {
        assert_eq!(parsed(&[]), (false, false, vec![]));
    }

    #[test]
    fn help_does_not_consume() {
        let (boot, _, rest) = parsed(&["rocas", "--help", "-b"]);
        assert!(boot);
        assert_eq!(rest, ["rocas", "--help"]);
    }

    #[test]
    fn every_way_of_asking_for_help_runs_no_command() {
        for tokens in [
            &["rocas", "help"][..],
            &["rocas", "help", "get"],
            &["rocas", "get", "--help"],
            &["rocas", "apply", "x", "--help"],
            &["rocas", "check", "-h"],
        ] {
            let args = parse_str(tokens).expect("valid command line");
            assert_eq!(args.command, None, "{tokens:?}");
            assert_eq!(lossy(&args.rest), ["rocas", "--help"], "{tokens:?}");
        }
    }

    #[test]
    fn no_command_by_default() {
        let args = parse_str(&["rocas"]).expect("valid command line");
        assert_eq!((args.command, args.config), (None, None));
    }

    #[test]
    fn get_takes_links_a_folder_and_audio() {
        assert_eq!(
            command(&["rocas", "get", "https://a", "https://b"]),
            get(&["https://a", "https://b"], None, false)
        );
        assert_eq!(
            command(&["rocas", "--audio", "get", "https://a", "--to", "music"]),
            get(&["https://a"], Some("music"), true)
        );
        assert_eq!(
            command(&["rocas", "get", "--to=music", "https://a"]),
            get(&["https://a"], Some("music"), false)
        );
    }

    #[test]
    fn double_dash_ends_the_options() {
        assert_eq!(command(&["rocas", "get", "--", "-weird"]), get(&["-weird"], None, false));
        assert_eq!(
            command(&["rocas", "apply", "--", "--dry-run", "-b"]),
            apply(&["--dry-run", "-b"], false)
        );
    }

    #[test]
    fn apply_takes_any_number_of_paths() {
        assert_eq!(command(&["rocas", "apply"]), apply(&[], false));
        assert_eq!(command(&["rocas", "apply", "a", "b", "--dry-run"]), apply(&["a", "b"], true));
    }

    #[test]
    fn check_stands_alone() {
        assert_eq!(command(&["rocas", "check"]), Command::Check);
        assert_eq!(error(&["rocas", "check", "x"]), "check takes no arguments");
    }

    #[test]
    fn config_options_go_to_rest_in_every_position() {
        for tokens in [
            ["rocas", "--misc.log-level", "debug", "apply", "x"],
            ["rocas", "apply", "--misc.log-level", "debug", "x"],
            ["rocas", "apply", "x", "--misc.log-level", "debug"],
        ] {
            let args = parse_str(&tokens).expect("valid command line");
            assert_eq!(args.command, Some(apply(&["x"], false)), "{tokens:?}");
            assert_eq!(lossy(&args.rest), ["rocas", "--misc.log-level", "debug"], "{tokens:?}");
        }
    }

    #[test]
    fn a_command_name_as_a_value_is_not_a_command() {
        let args = parse_str(&["rocas", "--misc.log-file", "check"]).expect("valid command line");
        assert_eq!(args.command, None);
        assert_eq!(lossy(&args.rest), ["rocas", "--misc.log-file", "check"]);
    }

    #[test]
    fn config_file_in_both_forms() {
        for tokens in
            [&["rocas", "apply", "--config", "f.toml"][..], &["rocas", "--config=f.toml", "apply"]]
        {
            let args = parse_str(tokens).expect("valid command line");
            assert_eq!(args.config, Some(PathBuf::from("f.toml")), "{tokens:?}");
            assert_eq!(args.command, Some(apply(&[], false)), "{tokens:?}");
            assert_eq!(lossy(&args.rest), ["rocas"], "{tokens:?}");
        }
    }

    #[test]
    fn a_missing_value_is_an_error() {
        assert_eq!(error(&["rocas", "--config"]), "--config needs a file");
        assert_eq!(error(&["rocas", "--config="]), "--config needs a file");
        assert_eq!(error(&["rocas", "get", "u", "--to"]), "--to needs a folder");
        assert_eq!(error(&["rocas", "get", "u", "--to", "--audio"]), "--to needs a folder");
    }

    #[test]
    fn unknown_command_lists_the_commands() {
        assert_eq!(
            error(&["rocas", "gett", "u"]),
            "unknown command 'gett'; the commands are settings, get, apply, check, autostart \
             and quit, and 'rocas --help' \
             lists the options"
        );
    }

    #[test]
    fn get_needs_a_link() {
        assert!(error(&["rocas", "get", "--audio"]).starts_with("get needs a link"));
    }

    #[test]
    fn options_of_one_command_are_rejected_elsewhere() {
        assert_eq!(error(&["rocas", "--dry-run"]), "--dry-run only goes with apply");
        assert_eq!(error(&["rocas", "check", "--dry-run"]), "--dry-run only goes with apply");
        assert_eq!(error(&["rocas", "apply", "--audio"]), "--to and --audio only go with get");
    }

    #[test]
    fn boot_does_not_go_with_a_command() {
        assert!(error(&["rocas", "-b", "check"]).starts_with("--boot cannot go with a command"));
    }

    #[cfg(unix)]
    #[test]
    fn a_path_that_is_not_utf8_is_kept() {
        use std::os::unix::ffi::OsStringExt as _;

        let odd = OsString::from_vec(vec![b'a', 0xff]);
        let mut config = OsString::from("--config=");
        config.push(&odd);
        let args = parse(vec!["rocas".into(), "apply".into(), odd.clone(), config])
            .expect("valid command line");
        assert_eq!(args.config, Some(PathBuf::from(&odd)));
        assert_eq!(
            args.command,
            Some(Command::Apply {
                paths: vec![PathBuf::from(odd)],
                dry_run: false
            })
        );
    }
}
