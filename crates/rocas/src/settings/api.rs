//! What the page asks for. Every answer is for a request that carried the
//! secret.

use std::fs;
use std::path::{Path, PathBuf};

use forgeconf::{ConfigNode, FileFormat, Table, Writer};
use rocas_actions::kind::Kind;
use rocas_engine::config::MiscConfig;
use rocas_engine::config::edit::{Changes, RuleEdit};
use rocas_engine::daemon::LOCK_FILE;
use rocas_system::{autostart, lock, open, paths};

use super::http::{Request, Response};
use super::store::{Stored, compile};
use crate::commands::{self, missing_programs};
use crate::setup::answers::{Answers, Dirs};

/// The sections whose keys the page may change.
const SECTIONS: [&str; 2] = ["watcher", "misc"];

pub fn handle(request: &Request) -> Response {
    let answer = match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/state") => state(),
        ("POST", "/save") => match save(&request.body) {
            Err(Refused::Changed) => {
                return Response::error(
                    409,
                    "The config file was changed by something else meanwhile. Reload to see it; \
                     your changes here are lost then.",
                );
            },
            Err(Refused::Invalid(error)) => Err(error),
            Ok(()) => state(),
        },
        ("POST", "/folders") => folders(&request.body),
        ("POST", "/autostart") => switch_autostart(&request.body),
        ("POST", "/start") => commands::start()
            .map(|()| ConfigNode::table(Table::new()))
            .map_err(|error| format!("Cannot start rocas: {error}")),
        ("POST", "/open-file") => open::open(paths::config_file().as_os_str())
            .map(|()| ConfigNode::table(Table::new()))
            .map_err(|error| error.to_string()),
        ("POST", "/ping" | "/bye") => Ok(ConfigNode::table(Table::new())),
        _ => return Response::error(404, "no such page"),
    };
    match answer.and_then(|node| json(&node)) {
        Ok(text) => Response::json(200, text),
        Err(error) => Response::error(400, error),
    }
}

fn json(node: &ConfigNode) -> Result<String, String> {
    Writer::new()
        .compact()
        .to_string(node, FileFormat::Json)
        .map_err(|error| error.to_string())
}

fn object(text: &str) -> Result<ConfigNode, String> {
    forgeconf::parse_str(text, FileFormat::Json).map_err(|error| error.to_string())
}

fn string(text: impl AsRef<str>) -> ConfigNode {
    ConfigNode::string(text.as_ref())
}

fn boolean(value: bool) -> ConfigNode {
    ConfigNode::bare(if value { "true" } else { "false" })
}

fn strings<S: AsRef<str>>(items: impl IntoIterator<Item = S>) -> ConfigNode {
    ConfigNode::array(items.into_iter().map(string).collect())
}

fn table<const N: usize>(entries: [(&str, ConfigNode); N]) -> ConfigNode {
    ConfigNode::table(
        entries
            .into_iter()
            .map(|(key, value)| (key.into(), value))
            .collect(),
    )
}

fn read() -> Result<Stored, String> {
    let file = paths::config_file();
    Stored::read(&file).map_err(|error| format!("Cannot read '{}': {error}", file.display()))
}

/// Everything the page shows.
fn state() -> Result<ConfigNode, String> {
    let stored = read()?;
    let dirs = Dirs::detect();
    let (file, broken) = match stored.tree() {
        Ok(tree) => (tree, None),
        Err(error) => (ConfigNode::table(Table::new()), Some(error)),
    };
    let compiled = compile(&stored.text);
    let mut problems = Vec::new();
    let state_dir = match &compiled {
        Ok((config, plan)) => {
            problems.extend(missing_programs(config, plan));
            problems.extend(plan.warnings.iter().cloned());
            problems.extend(
                plan.roots
                    .iter()
                    .filter(|root| !root.path.is_dir())
                    .map(|root| format!("The folder '{}' does not exist.", root.path.display())),
            );
            config.misc.state_dir()
        },
        Err(_) => MiscConfig::default().state_dir(),
    };
    let presets = Answers::defaults(&dirs)
        .rules
        .iter()
        .map(|rule| {
            table([
                ("name", string(rule.name)),
                ("kinds", strings([rule.kind.as_str()])),
                ("destination", string(&rule.destination)),
            ])
        })
        .collect();
    let kinds = Kind::ALL
        .iter()
        .map(|kind| {
            table([("name", string(kind.as_str())), ("extensions", strings(kind.extensions()))])
        })
        .collect();
    Ok(table([
        ("path", string(paths::config_file().to_string_lossy())),
        ("version", string(stored.version())),
        ("app", string(env!("CARGO_PKG_VERSION"))),
        ("windows", boolean(cfg!(windows))),
        ("icon", boolean(cfg!(any(windows, target_os = "macos")))),
        ("updates", boolean(cfg!(feature = "self-update"))),
        ("file", file),
        // The page can still mend rules that do not compile, not broken TOML.
        ("broken", broken.map_or_else(ConfigNode::null, string)),
        (
            "error",
            compiled
                .err()
                .map_or_else(ConfigNode::null, string),
        ),
        ("problems", strings(problems)),
        ("downloads", string(paths::downloads_dir().to_string_lossy())),
        ("presets", ConfigNode::array(presets)),
        ("kinds", ConfigNode::array(kinds)),
        ("running", boolean(lock::is_held(&state_dir.join(LOCK_FILE)))),
        ("autostart", boolean(autostart::is_enabled().unwrap_or(false))),
    ]))
}

enum Refused {
    Changed,
    Invalid(String),
}

impl From<String> for Refused {
    fn from(error: String) -> Self {
        Self::Invalid(error)
    }
}

/// `{version, sections: {watcher: {...}}, rules: [{from, rule}]}`.
fn save(body: &str) -> Result<(), Refused> {
    let request = object(body)?;
    let stored = read()?;
    if request
        .get("version")
        .and_then(ConfigNode::as_str)
        != Some(&stored.version())
    {
        return Err(Refused::Changed);
    }
    let sections = SECTIONS
        .into_iter()
        .filter_map(|name| {
            let keys = request
                .get("sections")?
                .get(name)?
                .as_table()?;
            Some((name, keys.clone()))
        })
        .collect();
    let rules = request
        .get("rules")
        .and_then(ConfigNode::as_array)
        .map(|rules| {
            rules
                .iter()
                .map(|entry| {
                    let table = entry
                        .get("rule")
                        .and_then(ConfigNode::as_table)
                        .ok_or("a rule is not a table")?;
                    let from = entry
                        .get("from")
                        .and_then(ConfigNode::as_str)
                        .and_then(|from| from.parse().ok());
                    Ok(RuleEdit { from, table: table.clone() })
                })
                .collect::<Result<Vec<_>, &str>>()
        })
        .transpose()
        .map_err(str::to_owned)?;
    stored.save(&Changes { sections, rules })?;
    Ok(())
}

/// The folders in the one asked for, for choosing one.
fn folders(body: &str) -> Result<ConfigNode, String> {
    let request = object(body)?;
    let asked = request
        .get("path")
        .and_then(ConfigNode::as_str)
        .filter(|path| !path.is_empty())
        .map_or_else(paths::downloads_dir, |path| paths::expand_home(Path::new(path)));
    // The nearest one there is, as a rule may name one it is yet to create.
    let folder = asked
        .ancestors()
        .find(|folder| folder.is_dir())
        .map_or_else(paths::downloads_dir, Path::to_path_buf);
    let entries =
        fs::read_dir(&folder).map_err(|error| format!("Cannot open this folder: {error}"))?;
    let mut names: Vec<String> = entries
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| !name.starts_with(['.', '$']))
        .collect();
    names.sort_by_key(|name| name.to_lowercase());
    let dirs = Dirs::detect();
    let mut places = vec![dirs.downloads, dirs.documents, dirs.pictures, dirs.videos, dirs.audio];
    places.extend(drives());
    places.retain(|place| place.is_dir());
    let path = |path: &Path| string(path.to_string_lossy());
    Ok(table([
        ("path", path(&folder)),
        (
            "parent",
            folder
                .parent()
                .map_or_else(ConfigNode::null, path),
        ),
        (
            "folders",
            ConfigNode::array(
                names
                    .iter()
                    .map(|name| table([("name", string(name)), ("path", path(&folder.join(name)))]))
                    .collect(),
            ),
        ),
        (
            "places",
            ConfigNode::array(
                places
                    .iter()
                    .map(|place| path(place))
                    .collect(),
            ),
        ),
    ]))
}

fn drives() -> Vec<PathBuf> {
    if !cfg!(windows) {
        return Vec::new();
    }
    ('A'..='Z')
        .map(|letter| PathBuf::from(format!("{letter}:\\")))
        .collect()
}

fn switch_autostart(body: &str) -> Result<ConfigNode, String> {
    let on = object(body)?
        .get("on")
        .and_then(ConfigNode::as_str)
        == Some("true");
    if on { autostart::enable() } else { autostart::disable() }
        .map_err(|error| format!("Cannot change starting on login: {error}"))?;
    Ok(table([("autostart", boolean(on))]))
}
