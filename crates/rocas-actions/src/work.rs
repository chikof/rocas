//! The hidden folder for unfinished files.

use std::cell::{Cell, OnceCell};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use std::{env, fs, io, process, thread};

use rocas_system::mover::WORK_PREFIX;

/// The hidden folder a rule keeps unfinished files in, created next to the
/// source file on first use and removed when the rule ends.
#[derive(Debug)]
pub struct Work {
    beside: PathBuf,
    dir: OnceCell<PathBuf>,
    steps: Cell<u32>,
}

impl Work {
    pub fn new(beside: &Path) -> Self {
        Self {
            beside: beside.to_path_buf(),
            dir: OnceCell::new(),
            steps: Cell::new(0),
        }
    }

    /// A new empty folder for one action's output.
    pub fn step(&self) -> io::Result<PathBuf> {
        let dir = if let Some(dir) = self.dir.get() {
            dir
        } else {
            // A read-only source folder is no reason to fail: the result may
            // go somewhere else.
            let dir = Self::create(&self.beside).or_else(|_| Self::create(&env::temp_dir()))?;
            self.dir.get_or_init(|| dir)
        };
        let step = self.steps.get() + 1;
        self.steps.set(step);
        let path = dir.join(step.to_string());
        fs::create_dir(&path)?;
        Ok(path)
    }

    /// Whether `path` is an unfinished file of this rule.
    pub fn contains(&self, path: &Path) -> bool {
        self.dir
            .get()
            .is_some_and(|dir| path.starts_with(dir))
    }

    fn create(beside: &Path) -> io::Result<PathBuf> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        loop {
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = beside.join(format!("{WORK_PREFIX}{}-{n}", process::id()));
            match fs::create_dir(&dir) {
                Ok(()) => return Ok(dir),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {},
                Err(e) => return Err(e),
            }
        }
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let Some(dir) = self.dir.get() else { return };
        // On Windows a virus scanner may still be looking at a new file.
        let mut tries = if cfg!(windows) { 10 } else { 1 };
        let removed = loop {
            let removed = fs::remove_dir_all(dir);
            tries -= 1;
            if removed.is_ok() || tries == 0 {
                break removed;
            }
            thread::sleep(Duration::from_millis(100));
        };
        if let Err(e) = removed {
            log::warn!("Cannot remove the work folder '{}': {e}", dir.display());
        }
    }
}
