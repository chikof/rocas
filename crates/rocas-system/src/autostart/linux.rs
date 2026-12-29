//! Autostart on Linux and other non-macOS Unix: a systemd user service.

use std::path::PathBuf;
use std::process::{Command, Output};
use std::{fs, io};

use super::{holds, home, quoted, unit_file, unit_file_2x};

const UNIT: &str = "Rocas.service";

fn unit_path() -> io::Result<PathBuf> {
    Ok(home()?
        .join(".config")
        .join("systemd")
        .join("user")
        .join(UNIT))
}

fn run(args: &[&str]) -> io::Result<Output> {
    Command::new("systemctl")
        .arg("--user")
        .args(args)
        .output()
}

fn systemctl(args: &[&str]) -> io::Result<()> {
    let command = args.join(" ");
    let output = run(args).map_err(|error| {
        io::Error::new(error.kind(), format!("cannot run `systemctl --user {command}`: {error}"))
    })?;
    if output.status.success() {
        return Ok(());
    }
    Err(io::Error::other(format!(
        "`systemctl --user {command}` failed: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    )))
}

pub fn is_enabled(command: &[String]) -> io::Result<bool> {
    // Without systemd nothing starts it: that is off, and `enable` says
    // why.
    let (new, old) = (unit_file(command), unit_file_2x(&command[0]));
    Ok(holds(&unit_path()?, [&new, &old])?
        && run(&["is-enabled", UNIT]).is_ok_and(|output| output.status.success()))
}

pub fn enable(command: &[String]) -> io::Result<()> {
    // systemd refuses such a program path, however it is escaped.
    if let Some(exe) = command
        .first()
        .filter(|exe| exe.contains(['"', '\'', '\\']))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "systemd cannot start {exe}: its path has a quote or backslash; move rocas to \
                 another folder"
            ),
        ));
    }
    let path = unit_path()?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(&path, unit_file(command))?;
    systemctl(&["daemon-reload"])
        .and_then(|()| systemctl(&["enable", UNIT]))
        .map_err(|error| {
            io::Error::new(
                error.kind(),
                format!(
                    "autostart needs systemd: {error}. Without systemd, add the command {} in \
                     your desktop's own autostart (startup applications) settings",
                    quoted(command)
                ),
            )
        })
}

pub fn disable() -> io::Result<()> {
    let path = unit_path()?;
    if !path.try_exists()? {
        return Ok(());
    }
    systemctl(&["disable", UNIT])?;
    fs::remove_file(&path)?;
    systemctl(&["daemon-reload"])
}
