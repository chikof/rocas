//! Autostart on macOS: a launch agent.

use std::path::PathBuf;
use std::{fs, io};

use super::{NAME, holds, home, plist, plist_2x};

fn plist_path() -> io::Result<PathBuf> {
    Ok(home()?
        .join("Library")
        .join("LaunchAgents")
        .join(format!("{NAME}.plist")))
}

pub fn is_enabled(command: &[String]) -> io::Result<bool> {
    let (new, old) = (plist(command), plist_2x(&command[0]));
    holds(&plist_path()?, [&new, &old])
}

pub fn enable(command: &[String]) -> io::Result<()> {
    let path = plist_path()?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let temp = path.with_extension("tmp");
    fs::write(&temp, plist(command))
        .and_then(|()| fs::rename(&temp, &path))
        .inspect_err(|_| {
            let _ = fs::remove_file(&temp);
        })
}

pub fn disable() -> io::Result<()> {
    match fs::remove_file(plist_path()?) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}
