//! One rocas daemon per state directory.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::Path;
use std::process;

/// Held for as long as the daemon runs; the OS releases it when the process
/// ends, however it ends.
#[derive(Debug)]
pub struct Lock {
    _file: File,
}

/// Takes the lock at `path`. `Ok(None)` when another process holds it.
pub fn acquire(path: &Path) -> io::Result<Option<Lock>> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    // Not truncated on open: the holder's process id is in there.
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    match file.try_lock() {
        Ok(()) => {},
        Err(TryLockError::WouldBlock) => return Ok(None),
        Err(TryLockError::Error(error)) => return Err(error),
    }
    // Only for people who look; on Windows the lock keeps others from reading
    // it.
    file.set_len(0)?;
    writeln!(file, "{}", process::id())?;
    Ok(Some(Lock { _file: file }))
}

/// Whether another process holds the lock at `path`.
pub fn is_held(path: &Path) -> bool {
    File::open(path)
        .is_ok_and(|file| matches!(file.try_lock_shared(), Err(TryLockError::WouldBlock)))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    #[test]
    fn a_held_lock_is_refused_until_it_is_dropped() {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "rocas-lock-{}-{}",
            process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let path = dir.join("state").join("rocas.lock");

        let first = acquire(&path).expect("creates the folder and the file");
        assert!(first.is_some());
        assert!(
            acquire(&path)
                .expect("a held lock is no error")
                .is_none()
        );
        assert!(is_held(&path));
        drop(first);
        assert!(!is_held(&path));
        assert!(
            acquire(&path)
                .expect("the lock is free again")
                .is_some()
        );
        assert_eq!(
            fs::read_to_string(&path).expect("unlocked, so readable"),
            format!("{}\n", process::id())
        );

        fs::remove_dir_all(&dir).expect("cleanup");
    }
}
