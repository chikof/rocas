//! `rocasw.exe`: starts the `rocas.exe` beside it without a console window.
//! rocas itself is a console program, so that it works in a terminal, and
//! Windows before 11 24H2 opens a window for those.
//!
//! Updates replace only `rocas.exe`, so this stays as small as it is.
#![cfg_attr(windows, windows_subsystem = "windows")]
#![deny(unsafe_code)]

#[cfg(windows)]
fn main() {
    use std::os::windows::process::CommandExt as _;
    use std::process::Command;
    use std::{env, io};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let start = || -> io::Result<()> {
        let mut command = Command::new(env::current_exe()?.with_file_name("rocas.exe"));
        command
            .args(env::args_os().skip(1))
            .creation_flags(CREATE_NO_WINDOW);
        // What a click on the icon of the program is for.
        if env::args_os().len() < 2 {
            command.arg("settings");
        }
        command.spawn().map(drop)
    };
    if let Err(error) = start() {
        rocas_system::tray::warn(&format!("Cannot start rocas.exe: {error}"));
    }
}

/// Only Windows needs it.
#[cfg(not(windows))]
fn main() {}
