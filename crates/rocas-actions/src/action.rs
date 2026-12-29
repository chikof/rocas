//! What an action is, and what it gets and gives back.

use std::path::{Path, PathBuf};
use std::time::SystemTime;
use std::{fmt, fs, io};

use rocas_system::mover;
use rocas_system::process::{self, Cancel, RunError};

use crate::options::Original;
use crate::settings::{DownloadConfig, ToolsConfig};
use crate::template::Facts;
use crate::work::Work;

/// One compiled step of a rule.
///
/// `Display` says what it does in plain words, "convert to mp4" or "move to
/// ~/Videos", for `check`, `--dry-run` and the startup banner.
///
/// The provided methods answer for an action that reads the file and writes its
/// results into the work folder. One that does anything else overrides the
/// methods that ask about it.
pub trait Action: fmt::Debug + fmt::Display + Send + Sync {
    /// Does its work on one file. Results go into a [`Work::step`] folder,
    /// so that a failure leaves nothing behind.
    fn run(&self, item: &Item, work: &Work, cx: &Context<'_>) -> Result<Done, Failure>;

    /// Whether it can take longer than a move does, so that it must not hold
    /// up quick rules.
    fn is_slow(&self) -> bool {
        true
    }

    /// The programs it needs and cannot find, one sentence each.
    fn missing_programs(&self, _tools: &ToolsConfig) -> Vec<String> {
        Vec::new()
    }

    /// Why no step can come after it, as a sentence for the user.
    fn ends_rule(&self) -> Option<&'static str> {
        None
    }

    /// Whether running it removes the file itself. It then only runs while the
    /// file is in the state the rule saw.
    fn removes_input(&self) -> bool {
        false
    }

    /// Whether it can write to the file itself or leave something else at its
    /// path.
    fn may_change_input(&self) -> bool {
        false
    }

    /// Whether it can change something that its [`Done`] does not list, so
    /// that the rule must not simply run again from the start.
    fn leaves_traces(&self) -> bool {
        self.removes_input() || self.may_change_input()
    }

    /// Whether `file` is where the action would put it, so that a rule with
    /// no other step has nothing to do.
    fn is_home(&self, _file: &Path) -> bool {
        false
    }

    /// The folder outside the work folder that running it on `item` puts
    /// something into.
    fn places_into(&self, _item: &Item) -> Result<Option<PathBuf>, Failure> {
        Ok(None)
    }

    /// Whether it puts folders into [`places_into`](Self::places_into), not
    /// only files.
    fn places_folders(&self) -> bool {
        false
    }

    /// The file outside the work folder that running it on `item` would
    /// overwrite.
    fn replaces(&self, _item: &Item) -> Result<Option<PathBuf>, Failure> {
        Ok(None)
    }

    /// [`run`](Self::run), but the file [`replaces`](Self::replaces) names has
    /// to stay: the result gets another name.
    fn run_sparing(&self, item: &Item, work: &Work, cx: &Context<'_>) -> Result<Done, Failure> {
        self.run(item, work, cx)
    }
}

/// What every action can use.
#[derive(Clone, Copy)]
pub struct Context<'a> {
    pub tools: &'a ToolsConfig,
    pub download: &'a DownloadConfig,
    pub cancel: &'a Cancel,
    /// Told where a rule puts files, right before and right after.
    pub placing: &'a (dyn Fn(Placing<'_>) + Sync),
}

/// What a rule reports about the files it puts somewhere.
#[derive(Debug, Clone, Copy)]
pub enum Placing<'a> {
    /// Something is about to be put into this folder.
    Into(&'a Path),
    /// That step is done: `left` are in their final place, `current` are what
    /// the rule goes on working with.
    Done {
        left: &'a [PathBuf],
        current: &'a [PathBuf],
    },
}

/// A file on its way through a rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// Where it is now, possibly in the work folder.
    pub path: PathBuf,
    /// The folder it belongs to: it is put there if it is still in the work
    /// folder after the last action.
    pub home: PathBuf,
}

impl Item {
    /// What templates see of this file.
    pub fn facts(&self) -> io::Result<Facts<'_>> {
        Ok(Facts {
            path: &self.path,
            home: &self.home,
            modified: fs::metadata(&self.path)?
                .modified()
                .unwrap_or_else(|_| SystemTime::now()),
        })
    }
}

/// What an action did with one file.
#[derive(Debug)]
pub struct Done {
    /// The files the next action works on. The input itself when the action
    /// left it as the current file, empty when nothing is left to work on.
    pub files: Vec<Item>,
    /// Files it put in their final place that no later action touches.
    pub left: Vec<PathBuf>,
    /// What becomes of the input if it is not in `files`. `None` when the
    /// action took it away itself, by moving or removing it.
    pub original: Option<Original>,
    /// The result holds less than the input did, so the file the rule started
    /// with has to stay.
    pub incomplete: bool,
    /// One line for the log, such as "converted a.mov to a.mp4".
    pub note: String,
}

/// Why a rule stopped.
#[derive(Debug)]
pub enum Failure {
    /// The file disappeared before the rule got to it.
    Gone,
    /// Another program has the file open (Windows); worth trying again.
    Busy(io::Error),
    /// `on_conflict = "skip"` and the name is taken; the text says where.
    Skipped(String),
    /// rocas is shutting down.
    Cancelled,
    /// Everything else, worded for the user.
    Failed(String),
    /// The file changed while its rule worked on it, so nothing of it was
    /// removed.
    Changed,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Gone => f.write_str("the file is gone"),
            Self::Busy(error) => write!(f, "another program is using the file: {error}"),
            Self::Skipped(text) | Self::Failed(text) => f.write_str(text),
            Self::Cancelled => f.write_str("stopped"),
            Self::Changed => f.write_str("the file changed while its rule worked on it"),
        }
    }
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        if mover::is_busy(&error) { Self::Busy(error) } else { Self::Failed(error.to_string()) }
    }
}

impl From<RunError> for Failure {
    fn from(error: RunError) -> Self {
        match error {
            RunError::Cancelled => Self::Cancelled,
            RunError::Io(error) => error.into(),
            other => Self::Failed(other.to_string()),
        }
    }
}

/// What to tell the user when `program` is not installed. `setting` is where
/// they can name another one.
pub fn not_found(setting: &str, program: &Path) -> Option<String> {
    process::find(program)
        .is_none()
        .then(|| {
            format!(
                "the program '{}' was not found; install it or set {setting}",
                program.display()
            )
        })
}
