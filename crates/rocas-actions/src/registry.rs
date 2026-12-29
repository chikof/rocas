//! Every action there is. A new one gets a module with its options and its
//! [`Action`], and an entry in each of the three places below.

use rocas_system::mover::OnConflict;

use crate::action::Action;
use crate::convert::{Convert, ConvertConfig};
use crate::download::{Fetch, FetchConfig};
use crate::extract::{Extract, ExtractConfig};
use crate::files::{Copy, Delete, Move, Place, PlaceConfig, Rename, RenameConfig, Trash};
use crate::options::Short;
use crate::run::{Run, RunConfig};

/// One step of a rule: `{ convert = "mp4" }`, `{ move = { to = "..." } }`,
/// `"trash"`.
#[derive(Debug, Clone, PartialEq, forgeconf::Config)]
#[config(rename_all = "snake_case")]
pub enum ActionConfig {
    Move(Short<PlaceConfig>),
    Copy(Short<PlaceConfig>),
    Rename(Short<RenameConfig>),
    Convert(Short<ConvertConfig>),
    Extract(Short<ExtractConfig>),
    Download(Short<FetchConfig>),
    Run(RunConfig),
    Trash,
    Delete,
}

impl ActionConfig {
    /// Checks the options and makes the action. `on_conflict` is the rule's
    /// default. The error is one sentence for the user.
    pub fn compile(&self, on_conflict: OnConflict) -> Result<Box<dyn Action>, String> {
        Ok(match self {
            Self::Move(place) => Box::new(Move(Place::compile(&place.0, on_conflict)?)),
            Self::Copy(place) => Box::new(Copy(Place::compile(&place.0, on_conflict)?)),
            Self::Rename(rename) => Box::new(Rename::compile(&rename.0, on_conflict)?),
            Self::Convert(convert) => Box::new(Convert::compile(&convert.0)?),
            Self::Extract(extract) => Box::new(Extract::compile(&extract.0)?),
            Self::Download(fetch) => Box::new(Fetch::compile(&fetch.0)?),
            Self::Run(run) => Box::new(Run::compile(run)?),
            Self::Trash => Box::new(Trash),
            Self::Delete => Box::new(Delete),
        })
    }

    /// The `to` of this step, if it has one.
    pub fn to(&self) -> Option<&str> {
        match self {
            Self::Move(place) | Self::Copy(place) => Some(&place.0.to),
            Self::Rename(rename) => Some(&rename.0.to),
            Self::Convert(convert) => convert.0.to.as_deref(),
            Self::Extract(extract) => extract.0.to.as_deref(),
            Self::Download(fetch) => fetch.0.to.as_deref(),
            Self::Run(_) | Self::Trash | Self::Delete => None,
        }
    }
}

/// How to write the action called `word`, for someone who wrote only the word.
/// `None` when there is no such action, or the word is enough.
pub fn example(word: &str) -> Option<&'static str> {
    Some(match word {
        "move" => r#"{ move = "~/Videos" }"#,
        "copy" => r#"{ copy = "~/Backup" }"#,
        "rename" => r#"{ rename = "{date} {name}" }"#,
        "convert" => r#"{ convert = "mp4" }"#,
        "extract" => "{ extract = {} }",
        "download" => "{ download = {} }",
        "run" => r#"{ run = { command = ["notify-send", "{name}"] } }"#,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use forgeconf::{FromNode as _, Shape};

    use super::*;

    #[derive(forgeconf::Config)]
    struct Rule {
        actions: Vec<ActionConfig>,
    }

    /// Walks the variants themselves, so a new action cannot be left out.
    #[test]
    fn every_action_can_be_written_as_its_example_says() {
        let Shape::Enum(actions) = ActionConfig::shape() else {
            panic!("actions are an enum");
        };
        for action in actions.variants() {
            let word = action.key();
            let written = example(word).map_or_else(|| format!("'{word}'"), str::to_owned);
            let rule: Rule =
                forgeconf::from_str(&format!("actions = [{written}]"), forgeconf::FileFormat::Toml)
                    .unwrap_or_else(|error| panic!("{word}: give it an `example`: {error}"));
            let compiled = rule.actions[0].compile(OnConflict::Rename);
            assert!(compiled.is_ok(), "{word}: {compiled:?}");
        }
    }
}
