//! What both downloaders share: temporary files and folders, and keeping a
//! finished download.

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rocas_system::mover::{self, OnConflict, Placed, WORK_PREFIX};

use crate::action::Failure;

/// A temporary name of rocas's own, removed with whatever is there.
pub(super) struct Scratch(pub(super) PathBuf);

impl Scratch {
    pub(super) fn new(folder: &Path, what: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        Self(folder.join(format!("{WORK_PREFIX}get-{}-{n}.{what}", std::process::id())))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // A file, a folder, or already moved away.
        if fs::remove_file(&self.0).is_err() {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

/// Puts a finished download into `folder` without replacing anything.
pub(super) fn keep(file: &Path, folder: &Path, name: &OsStr) -> Result<PathBuf, Failure> {
    match mover::move_to(file, folder, name, OnConflict::Rename)? {
        Placed::At(path) => Ok(path),
        Placed::Skipped => Err(Failure::Failed(format!("'{}' is taken", name.display()))),
    }
}
