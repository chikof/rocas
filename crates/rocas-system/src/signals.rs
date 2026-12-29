//! Being asked to stop: Ctrl+C, a service manager, a closing session.

use std::io;

/// Exit code when asked a second time, the shell's code for Ctrl+C.
const FORCED_EXIT: i32 = 130;

/// Calls `handler` once, on another thread, when the user or the OS asks rocas
/// to stop. A second request ends the process at once with code 130. Call it
/// once per process; `handler` should only pass the request on and return.
#[cfg(unix)]
pub fn on_quit(handler: impl Fn() + Send + 'static) -> io::Result<()> {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    use signal_hook::iterator::Signals;

    // `nohup` starts a program with SIGHUP ignored, and that must stay so.
    let mut signals = Signals::new(
        [SIGINT, SIGTERM, SIGHUP]
            .into_iter()
            .filter(|&signal| !is_ignored(signal)),
    )?;
    std::thread::Builder::new()
        .name("signals".into())
        .spawn(move || {
            let mut requests = signals.forever();
            if requests.next().is_some() {
                handler();
            }
            if requests.next().is_some() {
                std::process::exit(FORCED_EXIT);
            }
        })?;
    Ok(())
}

#[cfg(unix)]
fn is_ignored(signal: libc::c_int) -> bool {
    let mut current = std::mem::MaybeUninit::<libc::sigaction>::zeroed();
    // SAFETY: only reads the current action, into a buffer of its type; all
    // zeroes is a valid value of it should the call fail.
    unsafe {
        libc::sigaction(signal, std::ptr::null(), current.as_mut_ptr());
        current.assume_init().sa_sigaction == libc::SIG_IGN
    }
}

/// Calls `handler` once, on another thread, when the user or the OS asks rocas
/// to stop. A second request ends the process at once with code 130. Call it
/// once per process; `handler` should only pass the request on and return.
#[cfg(windows)]
pub fn on_quit(handler: impl Fn() + Send + 'static) -> io::Result<()> {
    use windows_sys::Win32::Foundation::TRUE;
    use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;

    *control::HANDLER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Box::new(handler));
    // SAFETY: the callback is a function, so it lives as long as the process.
    if unsafe { SetConsoleCtrlHandler(Some(control::on_control), TRUE) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Asks the daemon whose lock is at `lock` to stop.
#[cfg(unix)]
pub fn ask_to_quit(_state_dir: &std::path::Path, lock: &std::path::Path) -> io::Result<()> {
    let pid = std::fs::read_to_string(lock)?
        .trim()
        .parse::<libc::pid_t>()
        .ok()
        .filter(|pid| *pid > 1)
        .ok_or_else(|| io::Error::other("the lock file does not name a process"))?;
    // SAFETY: takes no pointers.
    if unsafe { libc::kill(pid, libc::SIGTERM) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Asks the daemon that keeps its files in `state_dir` to stop.
#[cfg(windows)]
pub fn ask_to_quit(state_dir: &std::path::Path, _lock: &std::path::Path) -> io::Result<()> {
    crate::tray::ask_to_quit(state_dir)
}

#[cfg(windows)]
mod control {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Mutex, PoisonError};
    use std::thread;
    use std::time::Duration;

    use windows_sys::Win32::Foundation::TRUE;
    use windows_sys::Win32::System::Console::{
        CTRL_CLOSE_EVENT,
        CTRL_LOGOFF_EVENT,
        CTRL_SHUTDOWN_EVENT,
    };
    use windows_sys::core::BOOL;

    pub static HANDLER: Mutex<Option<Box<dyn Fn() + Send>>> = Mutex::new(None);
    static ASKED: AtomicBool = AtomicBool::new(false);

    /// Windows runs this on a thread of its own for every event.
    pub extern "system" fn on_control(event: u32) -> BOOL {
        if ASKED.swap(true, Ordering::SeqCst) {
            std::process::exit(super::FORCED_EXIT);
        }
        if let Some(handler) = HANDLER
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            handler();
        }
        // For these, returning kills the process: give the main thread time
        // to finish and exit first.
        if matches!(event, CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT | CTRL_SHUTDOWN_EVENT) {
            thread::sleep(Duration::from_secs(4));
        }
        TRUE
    }
}
