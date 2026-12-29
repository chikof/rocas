//! The state of a file, to tell later whether it changed.

use std::path::Path;
use std::time::SystemTime;
use std::{fs, io};

/// What rocas remembers of a path to recognise a change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stat {
    pub is_file: bool,
    pub len: u64,
    pub modified: Option<SystemTime>,
}

impl Stat {
    /// The state of `path` right now; follows symlinks.
    pub fn of(path: &Path) -> io::Result<Self> {
        let meta = fs::metadata(path)?;
        Ok(Self {
            is_file: meta.is_file(),
            len: meta.len(),
            modified: meta.modified().ok(),
        })
    }
}
