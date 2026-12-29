//! The OS trash or recycle bin.

use std::io;
use std::path::Path;

/// Moves `path` to the trash. On error the file is still where it was; it is
/// never deleted instead.
pub fn trash(path: &Path) -> io::Result<()> {
    os::trash(path)
}

/// The freedesktop.org trash specification.
#[cfg(not(any(windows, target_os = "macos")))]
mod os {
    use std::ffi::{OsStr, OsString};
    use std::fmt::Write as _;
    use std::fs::{self, DirBuilder, OpenOptions};
    use std::io::{self, ErrorKind, Write as _};
    use std::os::unix::ffi::OsStrExt as _;
    use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _};
    use std::path::{Path, PathBuf};
    use std::time::SystemTime;

    use crate::clock;
    use crate::mover::{self, OnConflict, Placed};

    pub fn trash(path: &Path) -> io::Result<()> {
        // `$XDG_DATA_HOME`, else `~/.local/share`.
        let data_home = dirs::data_dir().ok_or_else(|| {
            io::Error::new(ErrorKind::NotFound, "there is no home folder to hold the trash")
        })?;
        trash_with(path, &data_home)
    }

    /// [`trash`] with the home trash in `data_home/Trash`.
    fn trash_with(path: &Path, data_home: &Path) -> io::Result<()> {
        let name = path
            .file_name()
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "path has no file name"))?;
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let file = fs::canonicalize(parent)?.join(name);
        let meta = fs::symlink_metadata(&file)?;
        let home = data_home.join("Trash");
        let home_device = home
            .ancestors()
            .find_map(|dir| Some(fs::metadata(dir).ok()?.dev()));

        if home_device == Some(meta.dev()) {
            match rename_into(&home, &file, name, &file) {
                // One device mounted twice.
                Err(e) if e.kind() == ErrorKind::CrossesDevices => {},
                done => return done,
            }
        } else if let Some(top) = mount_top(&file, meta.dev())
            && let Some(dir) = top_trash(&top)
            && let Ok(relative) = file.strip_prefix(&top)
            && rename_into(&dir, &file, name, relative).is_ok()
        {
            return Ok(());
        }
        copy_into(&home, &file, name, meta.is_dir())
    }

    /// The highest folder above `file` that is still on its device.
    fn mount_top(file: &Path, device: u64) -> Option<PathBuf> {
        file.ancestors()
            .skip(1)
            .take_while(|dir| fs::metadata(dir).is_ok_and(|meta| meta.dev() == device))
            .last()
            .map(Path::to_path_buf)
    }

    /// The trash of this user on the device mounted at `top`, if there can be
    /// one: `.Trash/<uid>` in a shared sticky folder, else `.Trash-<uid>`.
    fn top_trash(top: &Path) -> Option<PathBuf> {
        // SAFETY: `getuid` takes nothing and cannot fail.
        let uid = unsafe { libc::getuid() };
        let shared = top.join(".Trash");
        // `symlink_metadata`, so that a link does not count as a folder.
        if fs::symlink_metadata(&shared)
            .is_ok_and(|meta| meta.is_dir() && meta.mode() & 0o1000 != 0)
        {
            let own = shared.join(uid.to_string());
            if own_folder(&own, uid) {
                return Some(own);
            }
        }
        let own = top.join(format!(".Trash-{uid}"));
        own_folder(&own, uid).then_some(own)
    }

    /// Creates `dir` if needed. True when it is a real folder of this user:
    /// anything else may have been planted by someone.
    fn own_folder(dir: &Path, uid: u32) -> bool {
        // Whether it worked is what the check below finds out.
        let _ = DirBuilder::new()
            .mode(0o700)
            .create(dir);
        fs::symlink_metadata(dir).is_ok_and(|meta| meta.is_dir() && meta.uid() == uid)
    }

    /// `name`, shortened if ` (1)` and `.trashinfo` would make it longer than
    /// file systems allow. The info file keeps the real one.
    fn fitting(name: &OsStr) -> OsString {
        const LIMIT: usize = 230;

        let bytes = name.as_bytes();
        if bytes.len() <= LIMIT {
            return name.to_os_string();
        }
        let extension = Path::new(name)
            .extension()
            .filter(|extension| extension.len() <= 20);
        let mut end = LIMIT - extension.map_or(0, |extension| extension.len() + 1);
        // Not in the middle of a UTF-8 character.
        while bytes[end] & 0xC0 == 0x80 {
            end -= 1;
        }
        let mut short = OsStr::from_bytes(&bytes[..end]).to_os_string();
        if let Some(extension) = extension {
            short.push(".");
            short.push(extension);
        }
        short
    }

    /// Writes the `.trashinfo` that reserves a name in `trash`, and returns
    /// its path and that name.
    fn claim(trash: &Path, name: &OsStr, origin: &Path) -> io::Result<(PathBuf, OsString)> {
        let name = &fitting(name);
        let files = trash.join("files");
        let infos = trash.join("info");
        for dir in [&files, &infos] {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)?;
        }
        let now = clock::local(SystemTime::now());
        let text = format!(
            "[Trash Info]\nPath={}\nDeletionDate={:04}-{:02}-{:02}T{:02}:{:02}:{:02}\n",
            encode(origin),
            now.year,
            now.month,
            now.day,
            now.hour,
            now.minute,
            now.second
        );

        for n in 0u64.. {
            let candidate = mover::numbered(name, n);
            if fs::symlink_metadata(files.join(&candidate)).is_ok() {
                continue;
            }
            let mut info = candidate.clone();
            info.push(".trashinfo");
            let info = infos.join(info);
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&info)
            {
                Ok(mut file) => {
                    file.write_all(text.as_bytes())
                        .inspect_err(|_| {
                            let _ = fs::remove_file(&info);
                        })?;
                    return Ok((info, candidate));
                },
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {},
                Err(e) => return Err(e),
            }
        }
        unreachable!("u64 candidate names are exhausted")
    }

    /// `path` as the `Path` key wants it: bytes outside the URI set as `%XX`.
    fn encode(path: &Path) -> String {
        let mut out = String::new();
        for &byte in path.as_os_str().as_bytes() {
            if byte.is_ascii_alphanumeric() || b"-_.!~*'()/".contains(&byte) {
                out.push(char::from(byte));
            } else {
                let _ = write!(out, "%{byte:02X}");
            }
        }
        out
    }

    fn rename_into(trash: &Path, file: &Path, name: &OsStr, origin: &Path) -> io::Result<()> {
        let (info, name) = claim(trash, name, origin)?;
        fs::rename(file, trash.join("files").join(name)).inspect_err(|_| {
            let _ = fs::remove_file(&info);
        })
    }

    /// Into the home trash from another device.
    fn copy_into(trash: &Path, file: &Path, name: &OsStr, is_dir: bool) -> io::Result<()> {
        let (info, name) = claim(trash, name, file)?;
        let files = trash.join("files");
        let moved = if is_dir {
            mover::move_folder(file, &files, &name).map(drop)
        } else {
            match mover::move_to(file, &files, &name, OnConflict::Skip) {
                Ok(Placed::At(_)) => Ok(()),
                Ok(Placed::Skipped) => Err(io::Error::new(
                    ErrorKind::AlreadyExists,
                    "the name in the trash was just taken",
                )),
                Err(e) => Err(e),
            }
        };
        moved.inspect_err(|_| {
            let _ = fs::remove_file(&info);
        })
    }

    #[cfg(test)]
    mod tests {
        use std::sync::atomic::{AtomicU32, Ordering};

        use super::*;

        struct Dir(PathBuf);

        impl Dir {
            fn new() -> Self {
                static N: AtomicU32 = AtomicU32::new(0);
                let path = std::env::temp_dir().join(format!(
                    "rocas-trash-{}-{}",
                    std::process::id(),
                    N.fetch_add(1, Ordering::Relaxed)
                ));
                fs::create_dir_all(&path).unwrap();
                Self(fs::canonicalize(path).unwrap())
            }
        }

        impl Drop for Dir {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }

        #[test]
        fn a_trashed_file_gets_an_info_file_and_a_free_name() {
            let dir = Dir::new();
            let data = dir.0.join("data");
            let file = dir.0.join("a b.txt");

            for body in ["one", "two"] {
                fs::write(&file, body).unwrap();
                trash_with(&file, &data).unwrap();
            }

            let trash = data.join("Trash");
            assert!(!file.exists());
            for (name, text) in [("a b.txt", "one"), ("a b (1).txt", "two")] {
                assert_eq!(fs::read_to_string(trash.join("files").join(name)).unwrap(), text);
                let info = trash
                    .join("info")
                    .join(format!("{name}.trashinfo"));
                let info = fs::read_to_string(info).unwrap();
                let lines: Vec<&str> = info.lines().collect();
                assert_eq!(lines.len(), 3, "{info}");
                assert_eq!(lines[0], "[Trash Info]");
                assert_eq!(lines[1], format!("Path={}/a%20b.txt", encode(&dir.0)));
                let deleted = lines[2]
                    .strip_prefix("DeletionDate=")
                    .unwrap();
                // 2026-12-29T14:05:09
                assert_eq!(deleted.len(), 19, "{deleted}");
                assert_eq!(&deleted[10..11], "T", "{deleted}");
            }
        }

        #[test]
        fn a_name_as_long_as_allowed_can_be_trashed() {
            let dir = Dir::new();
            let file = dir
                .0
                .join(format!("{}.jpg", "ü".repeat(125)));
            fs::write(&file, "long").unwrap();

            trash_with(&file, &dir.0.join("data")).unwrap();

            assert!(!file.exists());
            let short = format!("{}.jpg", "ü".repeat(113));
            let trashed = dir
                .0
                .join("data/Trash/files")
                .join(short);
            assert_eq!(fs::read_to_string(trashed).unwrap(), "long");
        }

        #[test]
        fn the_path_is_percent_encoded() {
            assert_eq!(
                encode(Path::new("/home/a b/100%#?/ü\n.txt")),
                "/home/a%20b/100%25%23%3F/%C3%BC%0A.txt"
            );
        }

        #[test]
        fn a_file_that_cannot_be_moved_stays_and_leaves_no_info_file() {
            use std::os::unix::fs::PermissionsExt as _;

            let dir = Dir::new();
            let data = dir.0.join("data");
            let locked = dir.0.join("locked");
            fs::create_dir(&locked).unwrap();
            let file = locked.join("a.txt");
            fs::write(&file, "one").unwrap();
            fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
            // Root moves it anyway, and then there is nothing to show.
            let enforced = fs::write(locked.join("probe"), "").is_err();

            let result = trash_with(&file, &data);
            fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();

            if enforced {
                assert_eq!(result.unwrap_err().kind(), ErrorKind::PermissionDenied);
                assert_eq!(fs::read_to_string(&file).unwrap(), "one");
                assert_eq!(
                    fs::read_dir(data.join("Trash/info"))
                        .unwrap()
                        .count(),
                    0
                );
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod os {
    use std::fs;
    use std::io::{self, ErrorKind};
    use std::path::Path;

    use crate::mover::{self, OnConflict};

    pub fn trash(path: &Path) -> io::Result<()> {
        let dir = dirs::home_dir()
            .ok_or_else(|| {
                io::Error::new(ErrorKind::NotFound, "there is no home folder to hold the trash")
            })?
            .join(".Trash");
        let name = path
            .file_name()
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "path has no file name"))?;
        if fs::symlink_metadata(path)?.is_dir() {
            mover::move_folder(path, &dir, name).map(drop)
        } else {
            mover::move_to(path, &dir, name, OnConflict::Rename).map(drop)
        }
    }
}

#[cfg(windows)]
mod os {
    use std::os::windows::ffi::OsStrExt as _;
    use std::path::Path;
    use std::{fs, io, ptr};

    use windows_sys::Win32::UI::Shell::{
        FO_DELETE,
        FOF_ALLOWUNDO,
        FOF_NOCONFIRMATION,
        FOF_NOERRORUI,
        FOF_SILENT,
        FOF_WANTNUKEWARNING,
        SHFILEOPSTRUCTW,
        SHFileOperationW,
    };

    use crate::mover;

    pub fn trash(path: &Path) -> io::Result<()> {
        // The shell reports a missing file with codes of its own.
        fs::symlink_metadata(path)?;
        let from = shell_path(&std::path::absolute(path)?);
        // Without the nuke warning, a file too big for the bin, or on a drive
        // without one, would be deleted for good without a word.
        let flags =
            FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI | FOF_WANTNUKEWARNING;
        let mut operation = SHFILEOPSTRUCTW {
            hwnd: ptr::null_mut(),
            wFunc: FO_DELETE,
            pFrom: from.as_ptr(),
            pTo: ptr::null(),
            fFlags: u16::try_from(flags).expect("these shell flags fit in 16 bits"),
            fAnyOperationsAborted: 0,
            hNameMappings: ptr::null_mut(),
            lpszProgressTitle: ptr::null(),
        };
        // SAFETY: `pFrom` is a list of paths ending in two nulls that outlives
        // the call, and the other pointers may be null for a delete.
        let code = unsafe { SHFileOperationW(&raw mut operation) };
        if code != 0 {
            let error = io::Error::from_raw_os_error(code);
            return Err(if mover::is_busy(&error) {
                error
            } else {
                io::Error::other(format!(
                    "Windows could not move it to the recycle bin (shell error {code:#x})"
                ))
            });
        }
        if operation.fAnyOperationsAborted != 0 {
            return Err(io::Error::other("moving it to the recycle bin was cancelled"));
        }
        Ok(())
    }

    /// The list the shell takes: one path without the `\\?\` prefix, which it
    /// does not understand, ended by two nulls.
    fn shell_path(full: &Path) -> Vec<u16> {
        let wide: Vec<u16> = full.as_os_str().encode_wide().collect();
        let unc: Vec<u16> = r"\\?\UNC\".encode_utf16().collect();
        let verbatim: Vec<u16> = r"\\?\".encode_utf16().collect();
        let mut list: Vec<u16> = match wide.strip_prefix(unc.as_slice()) {
            Some(share) => r"\\"
                .encode_utf16()
                .chain(share.iter().copied())
                .collect(),
            None => wide
                .strip_prefix(verbatim.as_slice())
                .unwrap_or(&wide)
                .to_vec(),
        };
        list.extend([0, 0]);
        list
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_shell_gets_plain_paths_ending_in_two_nulls() {
            for (full, plain) in [
                (r"C:\a b.txt", r"C:\a b.txt"),
                (r"\\?\C:\a.txt", r"C:\a.txt"),
                (r"\\?\UNC\host\share\a.txt", r"\\host\share\a.txt"),
            ] {
                let expected: Vec<u16> = plain
                    .encode_utf16()
                    .chain([0, 0])
                    .collect();
                assert_eq!(shell_path(Path::new(full)), expected);
            }
        }
    }
}
