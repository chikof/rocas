//! Windows builds are console-subsystem programs, so a shell waits for them
//! and `--version`, `--setup` and error output reach it. When nothing but
//! rocas is attached to the console (autostart, a double-click), that window
//! is only a nuisance for the daemon and a convenience for the wizard.

/// True when this process is the only one attached to its console: the
/// console was created for it and closes with it.
#[cfg(windows)]
pub fn owns_console() -> bool {
    use windows_sys::Win32::System::Console::GetConsoleProcessList;

    let mut pids = [0u32; 2];
    // SAFETY: the buffer is valid for the 2 entries passed with it.
    unsafe { GetConsoleProcessList(pids.as_mut_ptr(), 2) == 1 }
}

/// Closes the console window the daemon was started with, unless a shell
/// shares it: there the log output and Ctrl+C still belong to the user.
#[cfg(windows)]
pub fn detach_if_owned() {
    use windows_sys::Win32::System::Console::{
        FreeConsole,
        GetConsoleMode,
        GetStdHandle,
        STD_ERROR_HANDLE,
        STD_INPUT_HANDLE,
        STD_OUTPUT_HANDLE,
        SetStdHandle,
    };

    if !owns_console() {
        return;
    }
    let ids = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE];
    // Redirected handles are not console handles and stay.
    let consoles = ids.map(|which| {
        let mut mode = 0;
        // SAFETY: `mode` outlives the call; anything but a console fails it.
        unsafe { GetConsoleMode(GetStdHandle(which), &raw mut mode) != 0 }
    });
    // SAFETY: takes no pointers; only changes this process's attachment.
    unsafe { FreeConsole() };
    for (which, console) in ids.into_iter().zip(consoles) {
        if console {
            // A later file would reuse a freed handle's value; std drops writes
            // to a null one. SAFETY: null is how a process without this handle
            // is described.
            unsafe { SetStdHandle(which, std::ptr::null_mut()) };
        }
    }
}

/// Opens a console window when the process has none, as after a double-click
/// with the `detached` manifest policy. Returns whether it did.
#[cfg(windows)]
pub fn ensure() -> bool {
    use std::fs::OpenOptions;
    use std::os::windows::io::IntoRawHandle;

    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Console::{
        AllocConsole,
        GetConsoleProcessList,
        GetConsoleWindow,
        GetStdHandle,
        STD_ERROR_HANDLE,
        STD_INPUT_HANDLE,
        STD_OUTPUT_HANDLE,
        SetStdHandle,
    };

    let mut pid = 0u32;
    // A pseudo console has no window, so the process list is asked too.
    // SAFETY: takes no pointers.
    let has_window = unsafe { !GetConsoleWindow().is_null() };
    // SAFETY: the buffer is valid for the 1 entry passed with it.
    if has_window || unsafe { GetConsoleProcessList(&raw mut pid, 1) } != 0 {
        return false;
    }
    // SAFETY: takes no pointers.
    if unsafe { AllocConsole() } == 0 {
        return false;
    }
    for (which, device) in [
        (STD_INPUT_HANDLE, "CONIN$"),
        (STD_OUTPUT_HANDLE, "CONOUT$"),
        (STD_ERROR_HANDLE, "CONOUT$"),
    ] {
        // SAFETY: takes no pointers.
        let current = unsafe { GetStdHandle(which) };
        // A handle that is already set is a redirection: leave it.
        if !current.is_null() && current != INVALID_HANDLE_VALUE {
            continue;
        }
        if let Ok(file) = OpenOptions::new()
            .read(true)
            .write(true)
            .open(device)
        {
            // SAFETY: the handle is open and, given up by `file`, stays so.
            unsafe { SetStdHandle(which, file.into_raw_handle()) };
        }
    }
    true
}

/// Makes a console show the ANSI colours of the log; Windows 10 does not do
/// that unless asked. Redirected output is not touched.
#[cfg(windows)]
pub fn enable_colors() {
    use windows_sys::Win32::System::Console::{
        ENABLE_VIRTUAL_TERMINAL_PROCESSING,
        GetConsoleMode,
        GetStdHandle,
        STD_ERROR_HANDLE,
        STD_OUTPUT_HANDLE,
        SetConsoleMode,
    };

    for which in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: takes no pointers.
        let handle = unsafe { GetStdHandle(which) };
        let mut mode = 0;
        // SAFETY: `mode` outlives the call; anything but a console fails it.
        if unsafe { GetConsoleMode(handle, &raw mut mode) } != 0 {
            // SAFETY: takes no pointers.
            unsafe { SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) };
        }
    }
}

#[cfg(not(windows))]
pub const fn owns_console() -> bool {
    false
}

#[cfg(not(windows))]
pub const fn detach_if_owned() {}

#[cfg(not(windows))]
pub const fn ensure() -> bool {
    false
}

#[cfg(not(windows))]
pub const fn enable_colors() {}
