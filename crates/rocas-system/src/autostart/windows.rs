//! Autostart on Windows: a `Run` value in the registry.

use std::path::Path;
use std::{io, ptr};

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, ERROR_UNSUPPORTED_TYPE};
use windows_sys::Win32::System::Registry::{
    HKEY,
    HKEY_CURRENT_USER,
    HKEY_LOCAL_MACHINE,
    REG_SZ,
    RRF_RT_REG_BINARY,
    RRF_RT_REG_SZ,
    RegDeleteKeyValueW,
    RegGetValueW,
    RegSetKeyValueW,
};

use super::{NAME, quoted, run_value, run_value_2x};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Where Task Manager notes which `Run` values the user switched off.
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn failed(status: u32, root: HKEY, key: &str) -> io::Error {
    let error = io::Error::from_raw_os_error(status.cast_signed());
    let root = if root == HKEY_LOCAL_MACHINE { "HKEY_LOCAL_MACHINE" } else { "HKEY_CURRENT_USER" };
    io::Error::new(error.kind(), format!("registry value {NAME} under {root}\\{key}: {error}"))
}

/// The bytes of our value in `key`; `None` when there is none of this type.
fn read(root: HKEY, key: &str, types: u32) -> io::Result<Option<Vec<u8>>> {
    let subkey = wide(key);
    let name = wide(NAME);
    let mut size = 0;
    // SAFETY: both names end in NUL; without a buffer only `size` is
    // written.
    let status = unsafe {
        RegGetValueW(
            root,
            subkey.as_ptr(),
            name.as_ptr(),
            types,
            ptr::null_mut(),
            ptr::null_mut(),
            &raw mut size,
        )
    };
    match status {
        ERROR_SUCCESS => {},
        ERROR_FILE_NOT_FOUND | ERROR_UNSUPPORTED_TYPE => return Ok(None),
        status => return Err(failed(status, root, key)),
    }
    let mut data = vec![0u8; size as usize];
    // SAFETY: both names end in NUL; `data` holds the `size` bytes passed.
    let status = unsafe {
        RegGetValueW(
            root,
            subkey.as_ptr(),
            name.as_ptr(),
            types,
            ptr::null_mut(),
            data.as_mut_ptr().cast(),
            &raw mut size,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(failed(status, root, key));
    }
    data.truncate(size as usize);
    Ok(Some(data))
}

/// Deletes our value in `key`, if it is there.
fn remove(root: HKEY, key: &str) -> io::Result<()> {
    let subkey = wide(key);
    let name = wide(NAME);
    // SAFETY: both names end in NUL.
    match unsafe { RegDeleteKeyValueW(root, subkey.as_ptr(), name.as_ptr()) } {
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
        status => Err(failed(status, root, key)),
    }
}

/// 2.x wrote here when it ran as administrator.
fn remove_machine_entry() -> io::Result<()> {
    // Looked up first: deleting needs rights even when there is nothing.
    let removed = read(HKEY_LOCAL_MACHINE, RUN, RRF_RT_REG_SZ).and_then(|old| match old {
        Some(_) => remove(HKEY_LOCAL_MACHINE, RUN),
        None => Ok(()),
    });
    match removed {
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            log::warn!(
                "an old autostart entry stays, delete it as administrator: value {NAME} under \
                 HKEY_LOCAL_MACHINE\\{RUN} ({error})"
            );
            Ok(())
        },
        removed => removed,
    }
}

/// The same command through `rocasw.exe`, which the installer puts beside
/// rocas: it shows no console window, as Windows before 11 24H2 does.
fn windowless(command: &[String]) -> Vec<String> {
    let mut command = command.to_vec();
    let launcher = Path::new(&command[0]).with_file_name("rocasw.exe");
    if launcher.is_file()
        && let Some(launcher) = launcher.to_str()
    {
        launcher.clone_into(&mut command[0]);
    }
    command
}

pub fn is_enabled(command: &[String]) -> io::Result<bool> {
    let bytes = |text: &str| -> Vec<u8> {
        wide(text)
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect()
    };
    let new = [bytes(&quoted(command)), bytes(&quoted(&windowless(command)))];
    let old = run_value_2x(&command[0]).map(|value| bytes(&value));
    // 2.x wrote for the whole machine when it ran as administrator.
    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        let value = read(root, RUN, RRF_RT_REG_SZ)?;
        if value.is_none_or(|value| !new.contains(&value) && Some(&value) != old.as_ref()) {
            continue;
        }
        // An odd first byte means switched off by the user.
        let mark = read(root, APPROVED, RRF_RT_REG_BINARY)?;
        if mark
            .and_then(|data| data.first().copied())
            .is_none_or(|first| first & 1 == 0)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub fn enable(command: &[String]) -> io::Result<()> {
    let subkey = wide(RUN);
    let name = wide(NAME);
    let value = wide(&run_value(&windowless(command))?);
    let size = u32::try_from(size_of_val(value.as_slice())).map_err(io::Error::other)?;
    // SAFETY: the names end in NUL and `value` is `size` bytes long.
    let status = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            name.as_ptr(),
            REG_SZ,
            value.as_ptr().cast(),
            size,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(failed(status, HKEY_CURRENT_USER, RUN));
    }
    remove(HKEY_CURRENT_USER, APPROVED)?;
    remove_machine_entry()
}

pub fn disable() -> io::Result<()> {
    remove(HKEY_CURRENT_USER, RUN)?;
    remove_machine_entry()
}
