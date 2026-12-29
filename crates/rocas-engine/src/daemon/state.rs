//! What rocas keeps on disk as it starts: the lock, the history and the work
//! folders a killed run left behind.

use std::path::Path;
use std::time::{Duration, Instant, SystemTime};
use std::{fs, thread};

use rocas_system::lock::{self, Lock};
use rocas_system::mover::WORK_PREFIX;

use crate::error::AppError;
use crate::history::History;
use crate::plan::Root;

pub const LOCK_FILE: &str = "rocas.lock";
pub const HISTORY_FILE: &str = "history";

/// A work folder untouched this long was left by a rocas that was killed.
const LEFTOVER_AGE: Duration = Duration::from_hours(24);

/// Takes the daemon lock and opens the history, both in `dir`, waiting up to
/// `wait` for the lock. Without a writable `dir` rocas still runs, with no lock
/// and the history in memory.
pub(super) fn open_state(dir: &Path, wait: Duration) -> Result<(Option<Lock>, History), AppError> {
    let path = dir.join(LOCK_FILE);
    let deadline = Instant::now() + wait;
    let lock = loop {
        match lock::acquire(&path) {
            Ok(Some(lock)) => break lock,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(100)),
            Ok(None) => {
                return Err(AppError::AlreadyRunning(format!(
                    "rocas is already running (it holds '{}'). Stop it first, or start this one \
                     with --config <FILE> naming a config file in another folder.",
                    path.display()
                )));
            },
            Err(e) => {
                log::warn!(
                    "Cannot write to '{}': {e}. Handled files are forgotten when rocas stops; set \
                     misc.state_dir to a folder rocas can write to.",
                    dir.display()
                );
                return Ok((None, History::in_memory()));
            },
        }
    };
    let history = History::open(&dir.join(HISTORY_FILE)).unwrap_or_else(|e| {
        log::warn!(
            "Cannot write the history in '{}': {e}. Handled files are forgotten when rocas stops; \
             set misc.state_dir to a folder rocas can write to.",
            dir.display()
        );
        History::in_memory()
    });
    Ok((Some(lock), history))
}

/// Removes the work folders a rocas that was killed left in the roots.
pub(super) fn remove_leftovers(roots: &[Root], now: SystemTime) {
    for root in roots {
        // A root that cannot be read is reported when it is watched.
        let Ok(entries) = fs::read_dir(&root.path) else { continue };
        for entry in entries.flatten() {
            if !entry
                .file_name()
                .as_encoded_bytes()
                .starts_with(WORK_PREFIX.as_bytes())
            {
                continue;
            }
            // Does not follow links, so a link is never taken for a folder.
            let Ok(meta) = entry.metadata() else { continue };
            let old = meta
                .modified()
                .ok()
                .and_then(|changed| now.duration_since(changed).ok())
                .is_some_and(|age| age > LEFTOVER_AGE);
            if !meta.is_dir() || !old {
                continue;
            }
            let path = entry.path();
            match fs::remove_dir_all(&path) {
                Ok(()) => log::info!("Removed the leftover work folder '{}'", path.display()),
                Err(e) => {
                    log::warn!("Cannot remove the leftover work folder '{}': {e}", path.display());
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::Temp;
    use super::*;

    #[test]
    fn a_second_rocas_is_told_that_one_is_running() {
        let temp = Temp::new();
        let _first = open_state(&temp.0, Duration::ZERO).unwrap();

        let second = open_state(&temp.0, Duration::ZERO);

        assert!(matches!(second, Err(AppError::AlreadyRunning(_))));
    }

    #[test]
    fn only_old_work_folders_are_removed_from_the_roots() {
        let temp = Temp::new();
        let work = temp.0.join(format!("{WORK_PREFIX}1-0"));
        fs::create_dir_all(work.join("1")).unwrap();
        fs::create_dir(temp.0.join("keep")).unwrap();
        let file = temp.file(&format!("{WORK_PREFIX}file"));
        let roots = [Root { path: temp.0.clone(), recursive: false }];

        remove_leftovers(&roots, SystemTime::now());
        assert!(work.exists());

        remove_leftovers(&roots, SystemTime::now() + 2 * LEFTOVER_AGE);
        assert!(!work.exists());
        assert!(temp.0.join("keep").exists());
        assert!(file.exists());
    }
}
