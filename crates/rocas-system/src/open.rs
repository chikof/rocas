//! Opening things in the programs the user has for them.

use std::ffi::OsStr;
use std::io;
use std::path::Path;
#[cfg(not(windows))]
use std::process::{Command, Stdio};

#[cfg(unix)]
use crate::mover::WORK_PREFIX;

/// Opens a file, a folder or an address with the program the user has for it.
#[cfg(not(windows))]
pub fn open(what: &OsStr) -> io::Result<()> {
    let program = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    let mut child = Command::new(program)
        .arg(what)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    // Collects it when it ends.
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// Shows the page at `url`, which holds a secret, in a browser.
///
/// Every user of a unix system can read the arguments of a program, so the
/// address goes through a file in `folder` that only its owner can read.
#[cfg(unix)]
pub fn window(url: &str, folder: &Path) -> io::Result<()> {
    use std::fs;
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    use std::time::Duration;

    fs::create_dir_all(folder)?;
    // rocas leaves files with this prefix alone, should it watch the folder.
    let file = folder.join(format!("{WORK_PREFIX}settings.html"));
    let _ = fs::remove_file(&file);
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&file)?
        .write_all(
            format!("<!doctype html><script>location.replace(\"{url}\")</script>").as_bytes(),
        )?;
    let opened = open(file.as_os_str());
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(20));
        let _ = fs::remove_file(file);
    });
    opened
}

/// 128 bits nobody can guess, as text.
#[cfg(unix)]
pub fn secret() -> io::Result<String> {
    use std::io::Read as _;

    let mut bytes = [0; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(format!("{:032x}", u128::from_ne_bytes(bytes)))
}

#[cfg(windows)]
fn wide(text: &OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt as _;

    text.encode_wide().chain([0]).collect()
}

/// Opens a file, a folder or an address with the program the user has for it.
#[cfg(windows)]
pub fn open(what: &OsStr) -> io::Result<()> {
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let what = wide(what);
    // SAFETY: the text ends in NUL and outlives the call.
    let result =
        unsafe { ShellExecuteW(null_mut(), null(), what.as_ptr(), null(), null(), SW_SHOWNORMAL) };
    // Anything above 32 is success, says its documentation.
    if result as usize > 32 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// Shows the page at `url` in a window of its own, which Edge can do and comes
/// with Windows; else in the user's browser.
#[cfg(windows)]
pub fn window(url: &str, _folder: &Path) -> io::Result<()> {
    use std::env;
    use std::path::PathBuf;
    use std::process::Command;

    let edge = ["ProgramFiles(x86)", "ProgramFiles", "LOCALAPPDATA"]
        .into_iter()
        .filter_map(env::var_os)
        .map(|folder| PathBuf::from(folder).join(r"Microsoft\Edge\Application\msedge.exe"))
        .find(|edge| edge.is_file());
    if let Some(edge) = edge
        && Command::new(edge)
            .arg(format!("--app={url}"))
            .arg("--window-size=980,860")
            .spawn()
            .is_ok()
    {
        return Ok(());
    }
    open(OsStr::new(url))
}

/// 128 bits nobody can guess, as text.
#[cfg(windows)]
pub fn secret() -> io::Result<String> {
    use windows_sys::Win32::Security::Cryptography::{
        BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        BCryptGenRandom,
    };

    let mut bytes = [0_u8; 16];
    // SAFETY: the buffer holds the 16 bytes passed; no algorithm handle is
    // needed with this flag.
    let status = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            bytes.as_mut_ptr(),
            16,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status != 0 {
        return Err(io::Error::other(format!("no random numbers: {status:#x}")));
    }
    Ok(format!("{:032x}", u128::from_ne_bytes(bytes)))
}
