//! The `[[rules]]` part of the config file, as written by the user.
//! [`Rule`](crate::rule::Rule) is the checked form the program runs.

use std::path::PathBuf;
use std::time::Duration;

use rocas_actions::ActionConfig;
use rocas_actions::kind::Kind;
use rocas_actions::size::ByteSize;
use rocas_system::mover::OnConflict;

/// Which files a rule takes and what happens to them. Every condition that
/// is set must hold; the first matching rule wins.
#[derive(Debug, Clone, Default, PartialEq, forgeconf::Config)]
pub struct RuleConfig {
    /// Shown in the log
    pub name: Option<String>,
    /// `false` switches the rule off; it is on unless set
    pub enabled: Option<bool>,
    /// Only files in these folders; they are watched as well
    pub folders: Vec<PathBuf>,
    /// Globs, any of which must match; case does not matter
    pub patterns: Vec<String>,
    /// Globs that must not match
    pub exclude: Vec<String>,
    /// Kinds of file: image, video, audio, document, archive, installer, link
    pub kinds: Vec<Kind>,
    /// Only files of at least this size
    pub min_size: Option<ByteSize>,
    /// Only files of at most this size
    pub max_size: Option<ByteSize>,
    /// Only files last changed longer ago than this
    pub older_than: Option<Duration>,
    /// Only files last changed more recently than this
    pub newer_than: Option<Duration>,
    /// What to do, in order
    pub actions: Vec<ActionConfig>,
    /// Folder the file ends up in, after `actions`
    pub destination: Option<String>,
    /// Overrides `misc.on_conflict` for this rule
    pub on_conflict: Option<OnConflict>,
}

impl RuleConfig {
    /// Whether the rule takes part at all.
    pub fn is_on(&self) -> bool {
        self.enabled != Some(false)
    }
}
