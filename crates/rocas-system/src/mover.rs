//! Moves and copies files and folders without ever losing data.
//!
//! The destination is claimed atomically: a hard link fails with
//! `AlreadyExists` instead of replacing a file, so two movers (or the user)
//! racing for the same name cannot overwrite each other. Where hard links are
//! impossible (another filesystem, FAT, some network mounts) the file is
//! copied to a temporary file in the destination directory first and linked
//! into place from there.
//!
//! The source is only removed once the destination is complete: the copy is
//! flushed to disk and checked against the source having changed meanwhile,
//! it is linked into place, and the directory entry is flushed. A crash or an
//! error before that point leaves the source untouched and at worst a stray
//! `.rocas-*.tmp` file; after it, at worst both copies exist.

use std::ffi::{OsStr, OsString};
use std::fs::{self, Metadata, OpenOptions, Permissions};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::process;
use std::sync::atomic::{AtomicU64, Ordering};

/// Names starting with this are rocas's own work in progress and are never
/// looked at.
pub const WORK_PREFIX: &str = ".rocas-";

/// What to do when a file with the same name already exists at the
/// destination.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, forgeconf::Config)]
#[config(rename_all = "lowercase")]
pub enum OnConflict {
    /// Keep both: the incoming file becomes "name (1).ext", "name (2).ext", ...
    #[default]
    Rename,
    /// Leave the incoming file where it is.
    Skip,
    /// Replace the existing file.
    Overwrite,
}

impl OnConflict {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Rename => "rename",
            Self::Skip => "skip",
            Self::Overwrite => "overwrite",
        }
    }
}

/// Where a file ended up.
#[derive(Debug, PartialEq, Eq)]
pub enum Placed {
    /// The file now lives here.
    At(PathBuf),
    /// A file with that name existed and `on_conflict = skip`; nothing changed.
    Skipped,
}

/// Whether `path` is, or lies in, rocas's own work in progress.
pub fn is_work(path: &Path) -> bool {
    path.components().any(|part| {
        part.as_os_str()
            .as_encoded_bytes()
            .starts_with(WORK_PREFIX.as_bytes())
    })
}

/// Moves `from` to `folder/name`, creating the folder if needed. A file that
/// is already exactly there stays as it is and counts as placed.
pub fn move_to(
    from: &Path,
    folder: &Path,
    name: &OsStr,
    on_conflict: OnConflict,
) -> io::Result<Placed> {
    put(Mode::Move, from, folder, name, on_conflict)
}

/// Copies `from` to `folder/name` with the same guarantees as [`move_to`]:
/// the copy appears complete or not at all.
pub fn copy_to(
    from: &Path,
    folder: &Path,
    name: &OsStr,
    on_conflict: OnConflict,
) -> io::Result<Placed> {
    put(Mode::Copy, from, folder, name, on_conflict)
}

/// Moves the folder `from` to `folder/name`, or `name (1)` and so on when that
/// is taken: folders are never merged or replaced.
pub fn move_folder(from: &Path, folder: &Path, name: &OsStr) -> io::Result<PathBuf> {
    let meta = fs::symlink_metadata(from)?;
    if meta.is_symlink() {
        return match put(Mode::Move, from, folder, name, OnConflict::Rename)? {
            Placed::At(to) => Ok(to),
            Placed::Skipped => unreachable!("renaming never skips"),
        };
    }
    let folder = or_current(folder);
    fs::create_dir_all(folder)?;
    match spot(from, folder, name) {
        Spot::Same => return Ok(folder.join(name)),
        Spot::OtherCase => {
            let to = folder.join(name);
            fs::rename(from, &to)?;
            return Ok(to);
        },
        Spot::Elsewhere => {},
    }
    match rename_to_free(from, folder, name) {
        Err(e) if e.kind() == ErrorKind::CrossesDevices => copy_folder_across(from, folder, name),
        done => done,
    }
}

/// Whether `error` means another program has the file open. Only Windows
/// refuses to move such a file.
pub fn is_busy(error: &io::Error) -> bool {
    // ERROR_SHARING_VIOLATION and ERROR_LOCK_VIOLATION.
    cfg!(windows) && matches!(error.raw_os_error(), Some(32 | 33))
}

/// `name` for `n == 0`, otherwise `stem (n).ext`.
pub(crate) fn numbered(name: &OsStr, n: u64) -> OsString {
    if n == 0 {
        return name.to_os_string();
    }
    let path = Path::new(name);
    let mut out = path
        .file_stem()
        .unwrap_or(name)
        .to_os_string();
    out.push(format!(" ({n})"));
    if let Some(ext) = path.extension() {
        out.push(".");
        out.push(ext);
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Move,
    Copy,
}

fn put(
    mode: Mode,
    from: &Path,
    folder: &Path,
    name: &OsStr,
    on_conflict: OnConflict,
) -> io::Result<Placed> {
    // A source that is not there must not leave a new folder behind.
    fs::symlink_metadata(from)?;
    let folder = or_current(folder);
    fs::create_dir_all(folder)?;
    let to = folder.join(name);
    match spot(from, folder, name) {
        Spot::Same => return Ok(Placed::At(to)),
        Spot::OtherCase => {
            if mode == Mode::Move {
                fs::rename(from, &to)?;
            }
            return Ok(Placed::At(to));
        },
        Spot::Elsewhere => {},
    }
    #[cfg(windows)]
    if mode == Mode::Move {
        check_free(from)?;
    }

    match on_conflict {
        OnConflict::Overwrite => {
            overwrite(mode, from, &to)?;
            Ok(Placed::At(to))
        },
        OnConflict::Skip => match place(mode, from, &to) {
            Ok(()) => Ok(Placed::At(to)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(Placed::Skipped),
            Err(e) => Err(e),
        },
        OnConflict::Rename => {
            for n in 0u64.. {
                let to = folder.join(numbered(name, n));
                match place(mode, from, &to) {
                    Ok(()) => return Ok(Placed::At(to)),
                    Err(e) if e.kind() == ErrorKind::AlreadyExists => {},
                    Err(e) => return Err(e),
                }
            }
            unreachable!("u64 candidate names are exhausted")
        },
    }
}

/// How `folder/name` relates to `from`.
enum Spot {
    /// It is `from`, however the path is spelled.
    Same,
    /// It is `from` on a filesystem that ignores case, under a new spelling.
    OtherCase,
    Elsewhere,
}

fn spot(from: &Path, folder: &Path, name: &OsStr) -> Spot {
    let Some(current) = from.file_name() else {
        return Spot::Elsewhere;
    };
    if !same_file(identity(parent(from), true), identity(folder, true)) {
        Spot::Elsewhere
    } else if current == name {
        Spot::Same
    } else if alike(current, name)
        && same_file(identity(from, false), identity(&folder.join(name), false))
    {
        Spot::OtherCase
    } else {
        Spot::Elsewhere
    }
}

/// Whether two names differ in case at most.
fn alike(a: &OsStr, b: &OsStr) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

/// What all names of one file share, and how many names it has.
#[derive(Debug)]
struct Identity {
    file: (u64, u64),
    names: u64,
}

#[cfg(unix)]
fn identity(path: &Path, follow: bool) -> io::Result<Identity> {
    use std::os::unix::fs::MetadataExt as _;

    let meta = if follow { fs::metadata(path)? } else { fs::symlink_metadata(path)? };
    Ok(Identity {
        file: (meta.dev(), meta.ino()),
        names: meta.nlink(),
    })
}

#[cfg(windows)]
fn identity(path: &Path, follow: bool) -> io::Result<Identity> {
    use std::os::windows::fs::OpenOptionsExt as _;
    use std::os::windows::io::AsRawHandle as _;

    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION,
        FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT,
        GetFileInformationByHandle,
    };

    let link = if follow { 0 } else { FILE_FLAG_OPEN_REPARSE_POINT };
    // No access is asked for, so a file another program holds can be looked at.
    let file = OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | link)
        .open(path)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the handle is open and `info` is a valid place to write to.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &raw mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let index = u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow);
    Ok(Identity {
        file: (u64::from(info.dwVolumeSerialNumber), index),
        names: u64::from(info.nNumberOfLinks),
    })
}

/// Whether both exist and are one directory entry or one file, whatever the
/// spelling or case of the two paths. A link is not the file it points to.
pub fn is_same_file(a: &Path, b: &Path) -> bool {
    same_file(identity(a, false), identity(b, false))
}

/// Whether two lookups found one file.
fn same_file(a: io::Result<Identity>, b: io::Result<Identity>) -> bool {
    matches!((a, b), (Ok(a), Ok(b)) if a.file == b.file)
}

/// Fails for a file another program keeps Windows from removing. Asked before
/// hard linking, because the new link could not be taken back either.
#[cfg(windows)]
fn check_free(path: &Path) -> io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt as _;

    use windows_sys::Win32::Storage::FileSystem::{
        DELETE,
        FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT,
    };

    match OpenOptions::new()
        .access_mode(DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
    {
        Err(e) if is_busy(&e) => Err(e),
        _ => Ok(()),
    }
}

fn or_current(folder: &Path) -> &Path {
    if folder.as_os_str().is_empty() { Path::new(".") } else { folder }
}

fn parent(path: &Path) -> &Path {
    or_current(
        path.parent()
            .unwrap_or_else(|| Path::new("")),
    )
}

fn taken() -> io::Error {
    io::Error::new(ErrorKind::AlreadyExists, "destination exists")
}

/// Puts `from` at `to`, failing with `AlreadyExists` if `to` exists.
fn place(mode: Mode, from: &Path, to: &Path) -> io::Result<()> {
    if mode == Mode::Move {
        if fs::symlink_metadata(from)?.is_symlink() {
            return move_link(from, to);
        }
        match fs::hard_link(from, to) {
            Ok(()) => return remove_source(from, to),
            Err(e)
                if matches!(e.kind(), ErrorKind::AlreadyExists | ErrorKind::NotFound)
                    || is_busy(&e) =>
            {
                return Err(e);
            },
            Err(_) => {},
        }
    }
    copy_into_place(mode, from, to)
}

/// Removes a file or a link; Windows removes a link to a folder as a folder.
fn remove(path: &Path) -> io::Result<()> {
    fs::remove_file(path).or_else(|e| fs::remove_dir(path).map_err(|_| e))
}

/// Removes the source once the destination holds the file; if that fails the
/// destination is withdrawn so a failed move changes nothing.
fn remove_source(from: &Path, to: &Path) -> io::Result<()> {
    remove(from).inspect_err(|_| {
        let _ = remove(to);
    })
}

/// Makes `to` a link with the target of the link `from`, replacing nothing.
fn copy_link(from: &Path, to: &Path) -> io::Result<()> {
    let target = fs::read_link(from)?;
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, to)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::{FileTypeExt as _, symlink_dir, symlink_file};

        if fs::symlink_metadata(from)?
            .file_type()
            .is_symlink_dir()
        {
            symlink_dir(target, to)
        } else {
            symlink_file(target, to)
        }
    }
}

/// Moves the link itself; its target is neither read nor removed.
fn move_link(from: &Path, to: &Path) -> io::Result<()> {
    match copy_link(from, to) {
        Ok(()) => remove_source(from, to),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => Err(e),
        // Windows wants a privilege to create a link, and none to rename one.
        Err(_) if fs::symlink_metadata(to).is_ok() => Err(taken()),
        Err(_) => fs::rename(from, to),
    }
}

/// Copy fallback of [`place`]: temp file, fsync, no-clobber link, fsync of the
/// directory entry, and only then, for a move, the source is dropped.
fn copy_into_place(mode: Mode, from: &Path, to: &Path) -> io::Result<()> {
    // Without this, every taken name would cost a whole copy.
    if fs::symlink_metadata(to).is_ok() {
        return Err(taken());
    }
    let (tmp, permissions) = copy_to_temp(from, to)?;
    let linked = match fs::hard_link(&tmp, to) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => Err(e),
        // No hard links here either. `rename` would replace silently, so
        // check first; this narrow window is the best a link-less filesystem
        // allows.
        Err(_) if fs::symlink_metadata(to).is_ok() => Err(taken()),
        Err(_) => fs::rename(&tmp, to),
    };
    let _ = fs::remove_file(&tmp);
    linked?;
    sync_dir(parent(to)).inspect_err(|_| {
        let _ = fs::remove_file(to);
    })?;
    if mode == Mode::Move {
        remove_source(from, to)?;
    }
    restore(to, permissions);
    Ok(())
}

/// Flushes a directory, so that once the source is gone a crash cannot take
/// the destination's name with it.
#[cfg_attr(
    not(unix),
    expect(clippy::unnecessary_wraps, reason = "fallible on Unix, where the directory is fsynced")
)]
fn sync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        fs::File::open(dir)?.sync_all()
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Ok(())
    }
}

/// Overwrite policy: replaces `to`, atomically where possible.
fn overwrite(mode: Mode, from: &Path, to: &Path) -> io::Result<()> {
    let mut link = false;
    if mode == Mode::Move {
        if let (Ok(source), Ok(target)) = (identity(from, false), identity(to, false))
            && source.file == target.file
            && source.names > 1
        {
            // Two names of one file, which `rename` would both leave in place.
            return fs::remove_file(from);
        }
        link = fs::symlink_metadata(from)?.is_symlink();
        if link && same_file(identity(from, true), identity(to, false)) {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "the destination is the file this link points to",
            ));
        }
        match fs::rename(from, to) {
            Err(e) if e.kind() == ErrorKind::CrossesDevices => {},
            done => return done,
        }
    }

    let dir = parent(to);
    let (tmp, permissions) = if link {
        (new_temp(dir, |tmp| copy_link(from, tmp))?, None)
    } else {
        copy_to_temp(from, to)?
    };
    // The temporary file showing up beside the source means both paths lead to
    // one folder (a share mounted twice), so `to` is the source itself.
    if mode == Mode::Move
        && from
            .file_name()
            .zip(to.file_name())
            .is_some_and(|(a, b)| alike(a, b))
        && tmp
            .file_name()
            .is_some_and(|name| fs::symlink_metadata(parent(from).join(name)).is_ok())
    {
        return remove(&tmp);
    }
    fs::rename(&tmp, to).inspect_err(|_| {
        let _ = remove(&tmp);
    })?;
    sync_dir(dir)?;
    if mode == Mode::Move {
        remove(from)?;
    }
    restore(to, permissions);
    Ok(())
}

/// Takes a new name of rocas's own in `dir` by running `create` on it.
fn new_temp(dir: &Path, create: impl Fn(&Path) -> io::Result<()>) -> io::Result<PathBuf> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);

    loop {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!("{WORK_PREFIX}{}-{n}.tmp", process::id()));
        match create(&tmp) {
            Ok(()) => return Ok(tmp),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {},
            Err(e) => return Err(e),
        }
    }
}

/// Copies `from` into a fresh temporary file next to `to`. See [`copy_synced`]
/// for the second value.
fn copy_to_temp(from: &Path, to: &Path) -> io::Result<(PathBuf, Option<Permissions>)> {
    let tmp = new_temp(parent(to), |tmp| {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(tmp)
            .map(drop)
    })?;
    match copy_synced(from, &tmp) {
        Ok(permissions) => Ok((tmp, permissions)),
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            Err(e)
        },
    }
}

/// Copies `from` over `to`, keeps the modification time and flushes to disk.
/// Returns the permissions `to` still has to be given when they would have
/// kept it from being written or removed (read-only).
fn copy_synced(from: &Path, to: &Path) -> io::Result<Option<Permissions>> {
    let before = fs::metadata(from)?;
    // Keeps alternate data streams, extended metadata and permissions.
    fs::copy(from, to)?;
    let permissions = fs::metadata(to)?.permissions();
    let open = unlocked(&permissions);
    if let Some(open) = &open {
        fs::set_permissions(to, open.clone())?;
    }
    let file = OpenOptions::new()
        .write(true)
        .open(to)?;
    if let Ok(time) = before.modified() {
        file.set_modified(time)?;
    }
    file.sync_all()?;
    ensure_unchanged(from, &before)?;
    Ok(open.map(|_| permissions))
}

/// `permissions` with writing allowed to the owner; `None` if it already is.
fn unlocked(permissions: &Permissions) -> Option<Permissions> {
    let mut open = permissions.clone();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        open.set_mode(open.mode() | 0o200);
    }
    #[cfg(windows)]
    #[expect(
        clippy::permissions_set_readonly_false,
        reason = "on Windows this only clears the read-only attribute"
    )]
    open.set_readonly(false);
    (open != *permissions).then_some(open)
}

/// Gives a placed file the permissions that had to wait until it was there.
fn restore(to: &Path, permissions: Option<Permissions>) {
    if let Some(permissions) = permissions
        && let Err(e) = fs::set_permissions(to, permissions)
    {
        log::warn!("Cannot make '{}' read-only again: {e}", to.display());
    }
}

/// Fails if `from` was written to or replaced since `before` was read: what
/// was copied may then be older than what is about to be deleted.
fn ensure_unchanged(from: &Path, before: &Metadata) -> io::Result<()> {
    let now = fs::metadata(from)?;
    if now.len() == before.len() && now.modified().ok() == before.modified().ok() {
        Ok(())
    } else {
        Err(io::Error::other("the file changed while it was being copied"))
    }
}

/// Renames `from` to the first of `name`, `name (1)`, ... that is free.
fn rename_to_free(from: &Path, folder: &Path, name: &OsStr) -> io::Result<PathBuf> {
    for n in 0u64.. {
        let mut candidate = name.to_os_string();
        if n > 0 {
            candidate.push(format!(" ({n})"));
        }
        let to = folder.join(candidate);
        if fs::symlink_metadata(&to).is_ok() {
            continue;
        }
        // shortcut: Unix `rename` replaces an empty folder that appears right
        // here; claim the name first if folders are ever moved concurrently.
        match fs::rename(from, &to) {
            Ok(()) => return Ok(to),
            Err(_) if fs::symlink_metadata(&to).is_ok() => {},
            Err(e) => return Err(e),
        }
    }
    unreachable!("u64 candidate names are exhausted")
}

/// [`move_folder`] to another filesystem.
fn copy_folder_across(from: &Path, folder: &Path, name: &OsStr) -> io::Result<PathBuf> {
    if fs::canonicalize(folder)?.starts_with(fs::canonicalize(from)?) {
        return Err(io::Error::new(ErrorKind::InvalidInput, "a folder cannot move into itself"));
    }
    let tmp = new_temp(folder, |tmp| fs::DirBuilder::new().create(tmp))?;
    let to = copy_tree(from, &tmp)
        .and_then(|()| rename_to_free(&tmp, folder, name))
        .inspect_err(|_| {
            let _ = fs::remove_dir_all(&tmp);
        })?;
    sync_dir(folder).inspect_err(|_| {
        let _ = fs::remove_dir_all(&to);
    })?;
    // The copy is complete, and part of the source may be gone by the time
    // removing it fails, so the copy stays.
    if let Err(e) = fs::remove_dir_all(from) {
        log::warn!(
            "Copied '{}' to '{}', but could not remove all of the original: {e}",
            from.display(),
            to.display()
        );
    }
    Ok(to)
}

/// Copies the content of the folder `from` into the empty folder `to`.
fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let (source, copy) = (entry.path(), to.join(entry.file_name()));
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            copy_link(&source, &copy)?;
        } else if kind.is_dir() {
            fs::create_dir(&copy)?;
            copy_tree(&source, &copy)?;
        } else if kind.is_file() {
            if let Some(permissions) = copy_synced(&source, &copy)? {
                fs::set_permissions(&copy, permissions)?;
            }
        } else {
            return Err(io::Error::other(format!(
                "'{}' is neither a file nor a folder",
                source.display()
            )));
        }
    }
    // Last, because a read-only folder could not have been filled.
    fs::set_permissions(to, fs::metadata(from)?.permissions())?;
    sync_dir(to)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::thread;
    use std::time::{Duration, SystemTime};

    use super::*;

    const POLICIES: [OnConflict; 3] = [OnConflict::Rename, OnConflict::Skip, OnConflict::Overwrite];

    struct Dir(PathBuf);

    impl Dir {
        fn new() -> Self {
            static N: AtomicU32 = AtomicU32::new(0);
            let path = std::env::temp_dir().join(format!(
                "rocas-mover-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn file(&self, name: &str, body: &str) -> PathBuf {
            let path = self.0.join(name);
            fs::write(&path, body).unwrap();
            path
        }

        fn read(&self, name: &str) -> String {
            fs::read_to_string(self.0.join(name)).unwrap()
        }

        fn names(&self) -> Vec<String> {
            let mut v: Vec<String> = fs::read_dir(&self.0)
                .unwrap()
                .map(|e| {
                    e.unwrap()
                        .file_name()
                        .into_string()
                        .unwrap()
                })
                .collect();
            v.sort();
            v
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Moves `from` into `dir` under its own name.
    fn into(from: &Path, dir: &Path, on_conflict: OnConflict) -> io::Result<Placed> {
        move_to(from, dir, from.file_name().unwrap(), on_conflict)
    }

    #[test]
    fn plain_move_creates_the_destination() {
        let src = Dir::new();
        let dest = Dir::new();
        let from = src.file("a.txt", "one");
        let sub = dest.0.join("deep/er");

        let out = into(&from, &sub, OnConflict::Rename).unwrap();

        assert_eq!(out, Placed::At(sub.join("a.txt")));
        assert_eq!(fs::read_to_string(sub.join("a.txt")).unwrap(), "one");
        assert_eq!(src.names(), Vec::<String>::new());
    }

    #[test]
    fn rename_numbers_conflicts() {
        let src = Dir::new();
        let dest = Dir::new();
        dest.file("a.txt", "old");

        let first = into(&src.file("a.txt", "new1"), &dest.0, OnConflict::Rename).unwrap();
        let second = into(&src.file("a.txt", "new2"), &dest.0, OnConflict::Rename).unwrap();

        assert_eq!(first, Placed::At(dest.0.join("a (1).txt")));
        assert_eq!(second, Placed::At(dest.0.join("a (2).txt")));
        assert_eq!(dest.read("a.txt"), "old");
        assert_eq!(dest.read("a (1).txt"), "new1");
        assert_eq!(dest.read("a (2).txt"), "new2");
    }

    #[test]
    fn rename_handles_extensionless_dotfile_and_multi_dot_names() {
        let src = Dir::new();
        let dest = Dir::new();
        for name in ["README", ".bashrc", "a.tar.gz"] {
            dest.file(name, "old");
            into(&src.file(name, "new"), &dest.0, OnConflict::Rename).unwrap();
        }

        assert_eq!(
            dest.names(),
            [".bashrc", ".bashrc (1)", "README", "README (1)", "a.tar (1).gz", "a.tar.gz"]
        );
    }

    #[test]
    fn skip_leaves_both_files() {
        let src = Dir::new();
        let dest = Dir::new();
        dest.file("a.txt", "old");
        let from = src.file("a.txt", "new");

        let out = into(&from, &dest.0, OnConflict::Skip).unwrap();

        assert_eq!(out, Placed::Skipped);
        assert_eq!(dest.read("a.txt"), "old");
        assert_eq!(src.read("a.txt"), "new");
        assert_eq!(dest.names(), ["a.txt"]);
    }

    #[test]
    fn skip_moves_when_there_is_no_conflict() {
        let src = Dir::new();
        let dest = Dir::new();

        let out = into(&src.file("a.txt", "new"), &dest.0, OnConflict::Skip).unwrap();

        assert_eq!(out, Placed::At(dest.0.join("a.txt")));
        assert_eq!(src.names(), Vec::<String>::new());
    }

    #[test]
    fn overwrite_replaces_the_destination() {
        let src = Dir::new();
        let dest = Dir::new();
        dest.file("a.txt", "old");

        let out = into(&src.file("a.txt", "new"), &dest.0, OnConflict::Overwrite).unwrap();

        assert_eq!(out, Placed::At(dest.0.join("a.txt")));
        assert_eq!(dest.read("a.txt"), "new");
        assert_eq!(src.names(), Vec::<String>::new());
        assert_eq!(dest.names(), ["a.txt"]);
    }

    #[test]
    fn missing_source_is_an_error_and_creates_nothing() {
        let src = Dir::new();
        let dest = Dir::new();

        let err =
            into(&src.0.join("gone.txt"), &dest.0.join("new"), OnConflict::Rename).unwrap_err();

        assert_eq!(err.kind(), ErrorKind::NotFound);
        assert_eq!(dest.names(), Vec::<String>::new());
    }

    #[test]
    fn copy_fallback_never_clobbers_and_leaves_no_temp_files() {
        let src = Dir::new();
        let dest = Dir::new();
        let from = src.file("a.txt", "new");
        dest.file("a.txt", "old");

        let err = copy_into_place(Mode::Move, &from, &dest.0.join("a.txt")).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::AlreadyExists);
        assert_eq!(dest.read("a.txt"), "old");
        assert_eq!(src.read("a.txt"), "new");
        assert_eq!(dest.names(), ["a.txt"]);

        copy_into_place(Mode::Move, &from, &dest.0.join("b.txt")).unwrap();
        assert_eq!(dest.read("b.txt"), "new");
        assert_eq!(src.names(), Vec::<String>::new());
        assert_eq!(dest.names(), ["a.txt", "b.txt"]);
    }

    #[test]
    fn the_temporary_file_has_rocas_prefix_and_replaces_the_destination() {
        let src = Dir::new();
        let dest = Dir::new();
        let from = src.file("a.txt", "new");
        let to = dest.file("a.txt", "old");

        let (tmp, _) = copy_to_temp(&from, &to).unwrap();
        assert!(
            tmp.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with(".rocas-")
        );
        fs::rename(&tmp, &to).unwrap();

        assert_eq!(dest.read("a.txt"), "new");
        assert_eq!(dest.names(), ["a.txt"]);
    }

    #[test]
    fn a_read_only_file_is_copied_with_its_time_and_stays_read_only() {
        let src = Dir::new();
        let dest = Dir::new();
        let from = src.file("a.txt", "new");
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        let file = OpenOptions::new()
            .write(true)
            .open(&from)
            .unwrap();
        file.set_modified(time).unwrap();
        drop(file);
        let mut permissions = fs::metadata(&from)
            .unwrap()
            .permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&from, permissions).unwrap();

        copy_to(&from, &dest.0, OsStr::new("copy.txt"), OnConflict::Rename).unwrap();
        copy_into_place(Mode::Move, &from, &dest.0.join("moved.txt")).unwrap();

        for name in ["copy.txt", "moved.txt"] {
            let meta = fs::metadata(dest.0.join(name)).unwrap();
            assert!(meta.permissions().readonly(), "{name}");
            assert_eq!(meta.modified().unwrap(), time, "{name}");
            assert_eq!(dest.read(name), "new");
        }
        assert_eq!(dest.names(), ["copy.txt", "moved.txt"]);
        assert_eq!(src.names(), Vec::<String>::new());
    }

    #[test]
    fn only_windows_knows_busy_files() {
        for code in [32, 33] {
            assert_eq!(is_busy(&io::Error::from_raw_os_error(code)), cfg!(windows));
        }
        assert!(!is_busy(&io::Error::from_raw_os_error(2)));
    }

    #[cfg(windows)]
    #[test]
    fn a_file_held_open_elsewhere_stays_and_is_reported_busy() {
        use std::os::windows::fs::OpenOptionsExt as _;

        let src = Dir::new();
        let dest = Dir::new();
        let from = src.file("a.txt", "new");
        // Shares reading and writing but not deleting.
        let _held = OpenOptions::new()
            .read(true)
            .share_mode(1 | 2)
            .open(&from)
            .unwrap();

        for policy in POLICIES {
            let err = into(&from, &dest.0, policy).unwrap_err();
            assert!(is_busy(&err), "{err}");
        }
        assert_eq!(src.read("a.txt"), "new");
        assert_eq!(dest.names(), Vec::<String>::new());
    }

    #[test]
    fn moving_a_file_onto_itself_does_nothing() {
        let dir = Dir::new();
        let from = dir.file("a.txt", "only");
        fs::create_dir(dir.0.join("sub")).unwrap();

        for folder in [dir.0.clone(), dir.0.join("."), dir.0.join("sub/..")] {
            for policy in POLICIES {
                let name = OsStr::new("a.txt");
                let moved = move_to(&from, &folder, name, policy).unwrap();
                let copied = copy_to(&from, &folder, name, policy).unwrap();

                assert_eq!(moved, Placed::At(folder.join(name)));
                assert_eq!(copied, Placed::At(folder.join(name)));
                assert_eq!(dir.read("a.txt"), "only");
                assert_eq!(dir.names(), ["a.txt", "sub"]);
            }
        }
    }

    #[test]
    fn a_change_of_case_renames_the_file() {
        for policy in POLICIES {
            let dir = Dir::new();
            let from = dir.file("a.TXT", "only");

            move_to(&from, &dir.0, OsStr::new("a.txt"), policy).unwrap();

            assert_eq!(dir.names(), ["a.txt"]);
            assert_eq!(dir.read("a.txt"), "only");
        }
    }

    #[test]
    fn overwriting_a_hard_link_of_the_source_keeps_the_file() {
        let src = Dir::new();
        let dest = Dir::new();
        let from = src.file("a.txt", "only");
        fs::hard_link(&from, dest.0.join("a.txt")).unwrap();

        let out = into(&from, &dest.0, OnConflict::Overwrite).unwrap();

        assert_eq!(out, Placed::At(dest.0.join("a.txt")));
        assert_eq!(dest.read("a.txt"), "only");
        assert_eq!(src.names(), Vec::<String>::new());

        let other = dest.0.join("b.txt");
        fs::hard_link(dest.0.join("a.txt"), &other).unwrap();
        move_to(&other, &dest.0, OsStr::new("a.txt"), OnConflict::Overwrite).unwrap();
        assert_eq!(dest.names(), ["a.txt"]);
        assert_eq!(dest.read("a.txt"), "only");
    }

    #[test]
    fn a_copy_is_numbered_and_independent_of_the_original() {
        let src = Dir::new();
        let dest = Dir::new();
        dest.file("a.txt", "old");
        let from = src.file("a.txt", "new");
        let name = OsStr::new("a.txt");

        let skipped = copy_to(&from, &dest.0, name, OnConflict::Skip).unwrap();
        let copied = copy_to(&from, &dest.0, name, OnConflict::Rename).unwrap();
        fs::write(&from, "changed").unwrap();

        assert_eq!(skipped, Placed::Skipped);
        assert_eq!(copied, Placed::At(dest.0.join("a (1).txt")));
        assert_eq!(dest.read("a (1).txt"), "new");
        assert_eq!(dest.names(), ["a (1).txt", "a.txt"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_moves_as_a_link_and_is_copied_as_its_content() {
        use std::os::unix::fs::symlink;

        for policy in POLICIES {
            let src = Dir::new();
            let dest = Dir::new();
            let elsewhere = Dir::new();
            let target = elsewhere.file("t.txt", "content");
            let link = src.0.join("l.txt");
            symlink(&target, &link).unwrap();

            copy_to(&link, &dest.0, OsStr::new("copy.txt"), policy).unwrap();
            into(&link, &dest.0, policy).unwrap();

            let meta = |name| fs::symlink_metadata(dest.0.join(name)).unwrap();
            assert!(meta("copy.txt").is_file());
            assert_eq!(fs::read_link(dest.0.join("l.txt")).unwrap(), target);
            assert_eq!(elsewhere.read("t.txt"), "content");
            assert_eq!(src.names(), Vec::<String>::new());
        }
    }

    #[cfg(unix)]
    #[test]
    fn overwriting_the_target_of_the_moved_link_is_refused() {
        let src = Dir::new();
        let dest = Dir::new();
        let target = dest.file("a.txt", "only");
        let link = src.0.join("a.txt");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        into(&link, &dest.0, OnConflict::Overwrite).unwrap_err();

        assert!(
            fs::symlink_metadata(&target)
                .unwrap()
                .is_file()
        );
        assert_eq!(dest.read("a.txt"), "only");
    }

    #[test]
    fn concurrent_moves_of_same_named_files_lose_nothing() {
        const THREADS: usize = 8;
        const ROUNDS: usize = 40;
        let dest = Dir::new();
        let src = Dir::new();

        thread::scope(|scope| {
            for t in 0..THREADS {
                let (src, dest) = (&src.0, &dest.0);
                scope.spawn(move || {
                    for i in 0..ROUNDS {
                        let dir = src.join(format!("{t}-{i}"));
                        fs::create_dir(&dir).unwrap();
                        let from = dir.join("x.txt");
                        fs::write(&from, format!("{t}-{i}")).unwrap();
                        into(&from, dest, OnConflict::Rename).unwrap();
                    }
                });
            }
        });

        let mut bodies: Vec<String> = dest
            .names()
            .iter()
            .map(|n| dest.read(n))
            .collect();
        bodies.sort();
        let mut expected: Vec<String> = (0..THREADS)
            .flat_map(|t| (0..ROUNDS).map(move |i| format!("{t}-{i}")))
            .collect();
        expected.sort();
        assert_eq!(bodies, expected);
    }

    /// `pkg` with a file, a subfolder and, on Unix, a link to the file.
    fn package(dir: &Dir) -> PathBuf {
        let pkg = dir.0.join("pkg");
        fs::create_dir_all(pkg.join("sub")).unwrap();
        fs::write(pkg.join("a.txt"), "a").unwrap();
        fs::write(pkg.join("sub/b.txt"), "b").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("a.txt", pkg.join("link")).unwrap();
        pkg
    }

    fn assert_package(at: &Path) {
        assert_eq!(fs::read_to_string(at.join("a.txt")).unwrap(), "a");
        assert_eq!(fs::read_to_string(at.join("sub/b.txt")).unwrap(), "b");
        #[cfg(unix)]
        assert_eq!(fs::read_link(at.join("link")).unwrap(), Path::new("a.txt"));
    }

    #[test]
    fn a_folder_takes_a_free_numbered_name() {
        let src = Dir::new();
        let dest = Dir::new();
        dest.file("my.pkg", "in the way");
        let pkg = package(&src);

        let to = move_folder(&pkg, &dest.0, OsStr::new("my.pkg")).unwrap();

        assert_eq!(to, dest.0.join("my.pkg (1)"));
        assert_package(&to);
        assert_eq!(dest.read("my.pkg"), "in the way");
        assert_eq!(src.names(), Vec::<String>::new());
    }

    #[test]
    fn a_folder_copied_across_filesystems_arrives_whole() {
        let src = Dir::new();
        let dest = Dir::new();
        let pkg = package(&src);

        let to = copy_folder_across(&pkg, &dest.0, OsStr::new("pkg")).unwrap();

        assert_eq!(to, dest.0.join("pkg"));
        assert_package(&to);
        assert_eq!(dest.names(), ["pkg"]);
        assert_eq!(src.names(), Vec::<String>::new());
    }

    #[test]
    fn a_folder_cannot_move_into_itself() {
        let src = Dir::new();
        let pkg = package(&src);

        move_folder(&pkg, &pkg.join("sub"), OsStr::new("pkg")).unwrap_err();
        copy_folder_across(&pkg, &pkg.join("sub"), OsStr::new("pkg")).unwrap_err();

        assert_package(&pkg);
    }

    #[test]
    fn a_copy_into_a_missing_directory_keeps_the_source() {
        let src = Dir::new();
        let dest = Dir::new();
        let from = src.file("a.txt", "new");

        let err = copy_into_place(Mode::Move, &from, &dest.0.join("gone/a.txt")).unwrap_err();

        assert_eq!(err.kind(), ErrorKind::NotFound);
        assert_eq!(src.read("a.txt"), "new");
        assert_eq!(dest.names(), Vec::<String>::new());
    }

    /// Makes `dir` read-only; `false` when that has no effect (running as
    /// root), in which case the test has nothing to show.
    #[cfg(unix)]
    fn lock(dir: &Dir) -> bool {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&dir.0, fs::Permissions::from_mode(0o555)).unwrap();
        let enforced = fs::write(dir.0.join(".probe"), "").is_err();
        if !enforced {
            unlock(dir);
            let _ = fs::remove_file(dir.0.join(".probe"));
        }
        enforced
    }

    #[cfg(unix)]
    fn unlock(dir: &Dir) {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&dir.0, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_copy_into_a_read_only_directory_keeps_the_source() {
        let src = Dir::new();
        let dest = Dir::new();
        let from = src.file("a.txt", "new");
        if !lock(&dest) {
            return;
        }

        let err = copy_into_place(Mode::Move, &from, &dest.0.join("a.txt")).unwrap_err();
        unlock(&dest);

        assert_eq!(err.kind(), ErrorKind::PermissionDenied);
        assert_eq!(src.read("a.txt"), "new");
        assert_eq!(dest.names(), Vec::<String>::new());
    }

    #[cfg(unix)]
    #[test]
    fn a_source_that_cannot_be_removed_stays_and_the_destination_is_withdrawn() {
        let src = Dir::new();
        let dest = Dir::new();
        let from = src.file("a.txt", "new");
        if !lock(&src) {
            return;
        }

        let err = into(&from, &dest.0, OnConflict::Rename).unwrap_err();
        unlock(&src);

        assert_eq!(err.kind(), ErrorKind::PermissionDenied);
        assert_eq!(src.read("a.txt"), "new");
        assert_eq!(dest.names(), Vec::<String>::new());
    }

    #[test]
    fn a_file_written_to_during_the_copy_is_detected() {
        let src = Dir::new();
        let from = src.file("a.txt", "new");
        let before = fs::metadata(&from).unwrap();
        ensure_unchanged(&from, &before).unwrap();

        let mut writer = OpenOptions::new()
            .append(true)
            .open(&from)
            .unwrap();
        io::Write::write_all(&mut writer, b" more").unwrap();

        assert!(ensure_unchanged(&from, &before).is_err());
    }
}
