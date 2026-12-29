//! Starting and ending the daemon from another rocas.

use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use std::{env, io, thread};

use rocas_engine::daemon::LOCK_FILE;
use rocas_engine::error::AppError;
use rocas_system::{lock, paths, signals};

/// Starts the daemon in the background, with the config file of this one.
pub fn start() -> io::Result<()> {
    let mut command = Command::new(env::current_exe()?);
    command
        .arg("--config")
        .arg(paths::config_file())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::DETACHED_PROCESS;

        std::os::windows::process::CommandExt::creation_flags(&mut command, DETACHED_PROCESS);
    }
    let mut child = command.spawn()?;
    // Collects it when it ends.
    thread::spawn(move || child.wait());
    Ok(())
}

/// Ends the daemon that keeps its files in `state_dir` and waits for that.
/// Fine when there is none.
pub fn quit(state_dir: &Path) -> Result<(), AppError> {
    let path = state_dir.join(LOCK_FILE);
    if !lock::is_held(&path) {
        return Ok(());
    }
    signals::ask_to_quit(state_dir, &path)?;
    let deadline = Instant::now() + Duration::from_secs(15);
    while lock::is_held(&path) {
        if Instant::now() > deadline {
            return Err(AppError::Message("rocas is still busy; try again later".into()));
        }
        thread::sleep(Duration::from_millis(50));
    }
    // The install script looks for this.
    let _ = writeln!(io::stdout(), "rocas stopped");
    Ok(())
}
