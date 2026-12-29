//! Reading and changing the config file for the settings window and the tray.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::{fs, io};

use forgeconf::{ConfigNode, FileFormat};
#[cfg(any(windows, target_os = "macos", test))]
use rocas_engine::config::edit::RuleEdit;
use rocas_engine::config::edit::{self, Changes};
use rocas_engine::config::{self, Config};
use rocas_engine::plan::Plan;
#[cfg(any(windows, target_os = "macos", test))]
use rocas_engine::rule;
use rocas_system::files::write_atomically;

/// The config file as it was read.
pub struct Stored {
    /// Where it really is: a link stays a link when the file is replaced.
    path: PathBuf,
    pub text: String,
}

impl Stored {
    /// A file that does not exist counts as empty.
    pub fn read(path: &Path) -> io::Result<Self> {
        let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
            Err(error) => return Err(error),
        };
        Ok(Self { path, text })
    }

    /// Tells whether the file is still what the settings window was shown.
    pub fn version(&self) -> String {
        let mut hasher = DefaultHasher::new();
        self.text.hash(&mut hasher);
        format!("{:016x}", hasher.finish())
    }

    pub fn tree(&self) -> Result<ConfigNode, String> {
        edit::parse(&self.text)
    }

    /// Writes the file with `changes`, unless rocas could not run with it.
    /// The error is for the user.
    pub fn save(&self, changes: &Changes) -> Result<Self, String> {
        let text = edit::apply(&self.text, changes)?;
        compile(&text)?;
        write_atomically(&self.path, &text).map_err(|error| {
            format!(
                "Cannot write '{}': {error}. If Nix manages this file, change your Nix \
                 configuration instead.",
                self.path.display()
            )
        })?;
        Ok(Self { path: self.path.clone(), text })
    }

    /// The name of every rule, and whether it is on.
    #[cfg(any(windows, target_os = "macos", test))]
    pub fn rules(&self) -> Result<Vec<(String, bool)>, String> {
        let config = load(&self.text)?;
        Ok(config
            .rules
            .iter()
            .map(|rule| {
                (
                    rule.name
                        .clone()
                        .unwrap_or_else(|| rule::describe(rule)),
                    rule.is_on(),
                )
            })
            .collect())
    }

    /// Switches the rule at `index` on or off.
    #[cfg(any(windows, target_os = "macos", test))]
    pub fn switch_rule(&self, index: usize, on: bool) -> Result<Self, String> {
        let tree = self.tree()?;
        let mut rules: Vec<RuleEdit> = tree
            .get("rules")
            .and_then(ConfigNode::as_array)
            .unwrap_or_default()
            .iter()
            .enumerate()
            .filter_map(|(index, rule)| {
                Some(RuleEdit {
                    from: Some(index),
                    table: rule.as_table()?.clone(),
                })
            })
            .collect();
        let rule = rules
            .get_mut(index)
            .ok_or("the rule is gone")?;
        if on {
            rule.table.remove("enabled");
        } else {
            rule.table
                .insert("enabled".into(), ConfigNode::bare("false"));
        }
        self.save(&Changes { sections: Vec::new(), rules: Some(rules) })
    }
}

fn load(text: &str) -> Result<Config, String> {
    forgeconf::from_str::<Config>(text, FileFormat::Toml).map_err(|error| config::explain(&error))
}

/// What rocas would run with `text` as its config file.
pub fn compile(text: &str) -> Result<(Config, Plan), String> {
    let config = load(text)?;
    let plan = Plan::compile(&config)?;
    Ok((config, plan))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rule_switches_off_and_on_again_without_a_trace() {
        let dir = std::env::temp_dir().join(format!("rocas-store-{}", std::process::id()));
        let path = dir.join("rocas.toml");
        let text = "# mine\n[[rules]]\npatterns = [\"*.pdf\"] # bills\ndestination = \"/x\"\n";
        write_atomically(&path, text).unwrap();

        let stored = Stored::read(&path).unwrap();
        assert_eq!(stored.rules().unwrap(), [("*.pdf".to_owned(), true)]);
        let off = stored.switch_rule(0, false).unwrap();
        assert_eq!(off.rules().unwrap(), [("*.pdf".to_owned(), false)]);
        assert_ne!(off.version(), stored.version());
        off.switch_rule(0, true).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        assert!(stored.switch_rule(3, false).is_err());

        fs::remove_dir_all(&dir).unwrap();
    }
}
