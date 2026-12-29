//! `extract`: unpacks archives with the tools the OS has.

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::{fmt, fs, io};

use rocas_system::mover;
use rocas_system::process::{self, RunError};

use crate::action::{Action, Context, Done, Failure, Item};
use crate::options::Original;
use crate::settings::ToolsConfig;
use crate::template::Template;
use crate::work::Work;

/// `extract`: unpacks an archive into its own folder.
#[derive(Debug, Clone, PartialEq, forgeconf::Config)]
#[config(deny_unknown_fields)]
pub struct ExtractConfig {
    /// Folder that gets the new folder; next to the archive when unset
    pub to: Option<String>,
    #[config(default)]
    pub original: Original,
}

impl From<String> for ExtractConfig {
    fn from(to: String) -> Self {
        Self {
            to: Some(to),
            original: Original::default(),
        }
    }
}

/// Given to every tool so that none asks for a password and waits.
const NO_PASSWORD: &str = "rocas-has-no-password";

/// Symlinks a path may go through, as many as Linux allows.
const MAX_HOPS: u8 = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    Zip,
    Tar,
    SevenZip,
    Rar,
    /// One compressed file, and the program that unpacks it.
    Single(&'static str),
}

/// A `.tar.*` suffix comes before the shorter one it ends with.
const SUFFIXES: [(&str, Format); 17] = [
    (".tar.gz", Format::Tar),
    (".tar.bz2", Format::Tar),
    (".tar.xz", Format::Tar),
    (".tar.zst", Format::Tar),
    (".tar", Format::Tar),
    (".tgz", Format::Tar),
    (".tbz2", Format::Tar),
    (".tbz", Format::Tar),
    (".txz", Format::Tar),
    (".tzst", Format::Tar),
    (".zip", Format::Zip),
    (".7z", Format::SevenZip),
    (".rar", Format::Rar),
    (".gz", Format::Single("gzip")),
    (".bz2", Format::Single("bzip2")),
    (".xz", Format::Single("xz")),
    (".zst", Format::Single("zstd")),
];

/// What the file `name` is, and its name without the archive extensions.
fn recognize(name: &str) -> Option<(Format, &str)> {
    let lower = name.to_ascii_lowercase();
    let &(suffix, format) = SUFFIXES
        .iter()
        .find(|(suffix, _)| lower.ends_with(suffix))?;
    let stem = name[..name.len() - suffix.len()].trim_end_matches(['.', ' ']);
    // Nothing left (also of `.` and `..`) would mean the folder itself or the
    // one above.
    Some((format, if stem.is_empty() { "extracted" } else { stem }))
}

#[derive(Debug)]
pub struct Extract {
    to: Option<Template>,
    original: Original,
}

impl Extract {
    pub fn compile(config: &ExtractConfig) -> Result<Self, String> {
        let to = config
            .to
            .as_deref()
            .map(Template::parse)
            .transpose()
            .map_err(|error| format!("extract `to`: {error}"))?;
        Ok(Self { to, original: config.original })
    }

    /// The folder the new folder is put into.
    fn folder(&self, item: &Item) -> Result<PathBuf, Failure> {
        Ok(match &self.to {
            Some(to) => to.render_path(&item.facts()?),
            None => item.home.clone(),
        })
    }
}

impl Action for Extract {
    fn run(&self, item: &Item, work: &Work, cx: &Context<'_>) -> Result<Done, Failure> {
        let name = item
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        let Some((format, stem)) = recognize(&name) else {
            let known: Vec<&str> = SUFFIXES
                .iter()
                .map(|(suffix, _)| *suffix)
                .collect();
            return Err(Failure::Failed(format!(
                "cannot extract '{name}': extract handles {}",
                known.join(" ")
            )));
        };
        if !item.path.try_exists()? {
            return Err(Failure::Gone);
        }
        let to = self.folder(item)?;
        // The tools run inside the step folder.
        let archive = std::path::absolute(&item.path)?;
        let into = work.step()?;
        if let Format::Single(program) = format {
            decompress(program, &archive, stem, &into, cx)?;
        } else {
            unpack(format, &archive, &into, cx)?;
        }

        // An archive can carry the permissions of the folder it is unpacked
        // into.
        #[cfg(unix)]
        restrict(&into)?;
        let (tree, folder_name) = top_folder(&into, stem)?;
        let inside = check(&tree)?;
        let folder = mover::move_folder(&tree, &to, &folder_name)?;
        let left = inside
            .iter()
            .map(|file| folder.join(file))
            .collect();

        let note = format!("extracted {name} to {}", folder.display());
        let files = if self.original == Original::Keep { vec![item.clone()] } else { Vec::new() };
        Ok(Done {
            incomplete: false,
            files,
            left,
            original: Some(self.original),
            note,
        })
    }

    /// A single compressed file is rare, and Windows and macOS ship nothing for
    /// some of them, so those are only reported when one turns up.
    fn missing_programs(&self, _tools: &ToolsConfig) -> Vec<String> {
        unreadable(|format| {
            let program = match format {
                Format::Single(_) => return true,
                _ => match unpacker(format, Path::new("")) {
                    Some(command) => PathBuf::from(command.get_program()),
                    None => return false,
                },
            };
            process::find(&program).is_some()
        })
    }

    fn ends_rule(&self) -> Option<&'static str> {
        (self.original != Original::Keep).then_some(
            "`extract` removes the archive, so nothing is left for what comes after it; put the \
             folder into `extract = { to = ... }`",
        )
    }

    fn leaves_traces(&self) -> bool {
        true
    }

    fn places_into(&self, item: &Item) -> Result<Option<PathBuf>, Failure> {
        self.folder(item).map(Some)
    }

    fn places_folders(&self) -> bool {
        true
    }
}

impl fmt::Display for Extract {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.to {
            Some(to) => write!(f, "extract to {}", to.as_str()),
            None => f.write_str("extract"),
        }
    }
}

/// bsdtar reads every format here. It strips setuid bits and refuses paths
/// that leave the folder as long as it is not given `-P`.
fn bsdtar(program: PathBuf, archive: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .args(["-x", "--no-same-owner", "--no-same-permissions"])
        // Without one it asks the terminal for a password and waits.
        .args(["--passphrase", NO_PASSWORD, "-f"])
        .arg(archive);
    command
}

#[cfg(any(windows, target_os = "macos"))]
#[expect(clippy::unnecessary_wraps, reason = "other systems may have no tool")]
fn unpacker(_format: Format, archive: &Path) -> Option<Command> {
    Some(bsdtar(process::system_tool("tar"), archive))
}

#[cfg(not(any(windows, target_os = "macos")))]
fn unpacker(format: Format, archive: &Path) -> Option<Command> {
    let find = |name: &str| process::find(Path::new(name));
    if let Some(program) = find("bsdtar") {
        return Some(bsdtar(program, archive));
    }
    let seven_zip = || -> Option<Command> {
        let mut command = Command::new(
            ["7zz", "7z", "7za"]
                .into_iter()
                .find_map(find)?,
        );
        command
            .args(["x", "-y", "-spd"])
            .arg(format!("-p{NO_PASSWORD}"))
            .arg("--")
            .arg(archive);
        Some(command)
    };
    match format {
        Format::Tar => {
            let mut command = Command::new(find("tar")?);
            command
                .args(["-x", "--no-same-owner", "--no-same-permissions", "-f"])
                .arg(archive);
            Some(command)
        },
        Format::Zip => find("unzip")
            .map(|program| {
                let mut command = Command::new(program);
                command
                    .args(["-q", "-o", "-P", NO_PASSWORD])
                    .arg(literal(archive));
                command
            })
            .or_else(seven_zip),
        _ => seven_zip(),
    }
}

/// unzip reads the archive's name as a pattern, in which `[[]` stands for `[`.
#[cfg(not(any(windows, target_os = "macos")))]
fn literal(archive: &Path) -> PathBuf {
    match archive
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
    {
        Some(name) => archive.with_file_name(
            name.replace('[', "[[]")
                .replace('*', "[*]")
                .replace('?', "[?]"),
        ),
        None => archive.to_path_buf(),
    }
}

/// What to install to unpack `format`.
const fn tools_for(format: Format) -> &'static str {
    match format {
        Format::Tar => "bsdtar (libarchive) or tar",
        Format::Zip => "bsdtar (libarchive), unzip or 7-Zip",
        Format::SevenZip | Format::Rar => "bsdtar (libarchive) or 7-Zip",
        Format::Single(program) => program,
    }
}

/// One problem for every format that `reads` says no installed tool can read.
fn unreadable(reads: impl Fn(Format) -> bool) -> Vec<String> {
    [
        (Format::Tar, ".tar"),
        (Format::Zip, ".zip"),
        (Format::SevenZip, ".7z"),
        (Format::Rar, ".rar"),
        (Format::Single("gzip"), ".gz"),
        (Format::Single("bzip2"), ".bz2"),
        (Format::Single("xz"), ".xz"),
        (Format::Single("zstd"), ".zst"),
    ]
    .into_iter()
    .filter(|&(format, _)| !reads(format))
    .map(|(format, suffix)| {
        format!("extract cannot unpack {suffix} files; install {}", tools_for(format))
    })
    .collect()
}

fn unpack(format: Format, archive: &Path, into: &Path, cx: &Context<'_>) -> Result<(), Failure> {
    let Some(mut command) = unpacker(format, archive) else {
        return Err(Failure::Failed(format!(
            "no program to extract '{}': install {}",
            archive.display(),
            tools_for(format)
        )));
    };
    command.current_dir(into);
    process::run(&mut command, cx.tools.timeout(), cx.cancel)
        .map_err(|error| explain(error, archive))?;
    Ok(())
}

/// Copies the compressed file into `into` and lets `program` replace the copy
/// with what it holds; through stdout `process::run` would cut it off.
fn decompress(
    program: &str,
    archive: &Path,
    stem: &str,
    into: &Path,
    cx: &Context<'_>,
) -> Result<(), Failure> {
    let Some(found) = process::find(Path::new(program)) else {
        return Err(Failure::Failed(format!(
            "no program to extract '{}': install {program}",
            archive.display()
        )));
    };
    // The tools go by the suffix.
    let extension = archive
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    let copy = format!("{stem}.{extension}");
    fs::copy(archive, into.join(&copy))?;
    let mut command = Command::new(found);
    command.arg("-d");
    // The others remove their input by themselves.
    if program == "zstd" {
        command.arg("--rm");
    }
    command
        .arg("--")
        .arg(copy)
        .current_dir(into);
    process::run(&mut command, cx.tools.timeout(), cx.cancel)
        .map_err(|error| explain(error, archive))?;
    Ok(())
}

fn explain(error: RunError, archive: &Path) -> Failure {
    let RunError::Exit { stderr, .. } = error else {
        return error.into();
    };
    let lower = stderr.to_ascii_lowercase();
    let why = if ["password", "passphrase", "encrypted"]
        .iter()
        .any(|word| lower.contains(word))
    {
        "it is password-protected, which rocas cannot unpack".to_owned()
    } else {
        // tar names the problem first and ends with a summary.
        let lines: Vec<&str> = stderr
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .take(3)
            .collect();
        lines.join(" ")
    };
    Failure::Failed(format!("cannot extract '{}': {why}", archive.display()))
}

/// The folder to keep and its name: the only folder in `into` when there is
/// nothing else and it is not hidden, else `into`, named after the archive.
fn top_folder(into: &Path, stem: &str) -> Result<(PathBuf, OsString), Failure> {
    let mut entries = fs::read_dir(into)?;
    let Some(first) = entries.next().transpose()? else {
        return Err(Failure::Failed("the archive holds no files".into()));
    };
    let name = first.file_name();
    if entries.next().is_none()
        && first.file_type()?.is_dir()
        && !name
            .as_encoded_bytes()
            .starts_with(b".")
    {
        return Ok((first.path(), name));
    }
    Ok((into.to_path_buf(), stem.into()))
}

/// Refuses links that lead out of `tree`, drops setuid bits and removes what is
/// neither file, folder nor link. Returns the files, relative to `tree`.
/// Nothing in the tree is followed.
fn check(tree: &Path) -> Result<Vec<PathBuf>, Failure> {
    let mut files = Vec::new();
    let (mut links, mut removed) = (false, false);
    let mut folders = vec![tree.to_path_buf()];
    #[cfg(unix)]
    restrict(tree)?;
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let path = entry.path();
            if kind.is_symlink() {
                links = true;
                let parent = folder
                    .strip_prefix(tree)
                    .unwrap_or(Path::new(""));
                let target = fs::read_link(&path)?;
                let mut hops = MAX_HOPS;
                if !stays_inside(tree, &mut parent.to_path_buf(), &target, &mut hops)? {
                    return Err(Failure::Failed(format!(
                        "the archive holds a link that points outside it: '{}' to '{}'",
                        path.strip_prefix(tree)
                            .unwrap_or(&path)
                            .display(),
                        target.display()
                    )));
                }
            } else if kind.is_file() || kind.is_dir() {
                #[cfg(unix)]
                restrict(&path)?;
                if kind.is_dir() {
                    folders.push(path);
                } else if let Ok(file) = path.strip_prefix(tree) {
                    files.push(file.to_path_buf());
                }
            } else {
                // Opening a FIFO would wait for ever, and none can be moved to
                // another drive.
                fs::remove_file(&path)?;
                removed = true;
                log::warn!(
                    "Left out '{}' of the archive: it is a FIFO, socket or device",
                    path.strip_prefix(tree)
                        .unwrap_or(&path)
                        .display()
                );
            }
        }
    }
    if removed && files.is_empty() && !links {
        return Err(Failure::Failed("the archive holds no files".into()));
    }
    Ok(files)
}

/// Walks `target` from `at`, a folder relative to `tree`, resolving the links
/// on the way as the OS would; false once the walk leaves `tree`.
fn stays_inside(tree: &Path, at: &mut PathBuf, target: &Path, hops: &mut u8) -> io::Result<bool> {
    for part in target.components() {
        match part {
            Component::CurDir => {},
            Component::ParentDir => {
                if !at.pop() {
                    return Ok(false);
                }
            },
            Component::Normal(name) => {
                at.push(name);
                let path = tree.join(&*at);
                if fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_symlink()) {
                    let Some(left) = hops.checked_sub(1) else {
                        return Ok(false);
                    };
                    *hops = left;
                    at.pop();
                    if !stays_inside(tree, at, &fs::read_link(&path)?, hops)? {
                        return Ok(false);
                    }
                }
            },
            Component::RootDir | Component::Prefix(_) => return Ok(false),
        }
    }
    Ok(true)
}

/// No setuid, setgid or sticky bit from an archive, and nothing its owner
/// cannot read or remove again.
#[cfg(unix)]
fn restrict(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;

    let meta = fs::symlink_metadata(path)?;
    let mode = meta.permissions().mode() & 0o7777;
    let wanted = (mode & 0o777) | if meta.is_dir() { 0o700 } else { 0o600 };
    if mode != wanted {
        fs::set_permissions(path, fs::Permissions::from_mode(wanted))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use rocas_system::process::Cancel;

    use super::*;
    use crate::settings::DownloadConfig;

    struct Dir(PathBuf);

    impl Dir {
        fn new() -> Self {
            static N: AtomicU32 = AtomicU32::new(0);
            let path = std::env::temp_dir().join(format!(
                "rocas-archive-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn file(&self, name: &str) -> PathBuf {
            let path = self.0.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, name).unwrap();
            path
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Packs `entry` of `dir` into the tar.gz `dir/name`; `None` without tar.
    fn pack(dir: &Dir, name: &str, entry: &str) -> Option<PathBuf> {
        let tar = process::find(&process::system_tool("tar"))?;
        let status = Command::new(tar)
            .args(["-czf", name, entry])
            .current_dir(&dir.0)
            .status()
            .unwrap();
        assert!(status.success());
        Some(dir.0.join(name))
    }

    fn extract(archive: PathBuf, original: Original) -> Result<Done, Failure> {
        let tools = ToolsConfig::default();
        let download = DownloadConfig::default();
        let cancel = Cancel::default();
        let cx = Context {
            tools: &tools,
            download: &download,
            cancel: &cancel,
            placing: &|_| {},
        };
        let home = archive.parent().unwrap().to_path_buf();
        let work = Work::new(&home);
        let item = Item { path: archive, home };
        Extract {
            to: Some(Template::parse("out").unwrap()),
            original,
        }
        .run(&item, &work, &cx)
    }

    #[test]
    fn archive_names() {
        for (name, expected) in [
            ("a.zip", Some((Format::Zip, "a"))),
            ("Photos.TAR.GZ", Some((Format::Tar, "Photos"))),
            ("v1.2.tgz", Some((Format::Tar, "v1.2"))),
            ("a.tar.zst", Some((Format::Tar, "a"))),
            ("a.tbz2", Some((Format::Tar, "a"))),
            ("a.7z", Some((Format::SevenZip, "a"))),
            ("a.rar", Some((Format::Rar, "a"))),
            ("notes.txt.gz", Some((Format::Single("gzip"), "notes.txt"))),
            ("a.xz", Some((Format::Single("xz"), "a"))),
            (".zip", Some((Format::Zip, "extracted"))),
            ("...zip", Some((Format::Zip, "extracted"))),
            ("a.pdf", None),
            ("zip", None),
        ] {
            assert_eq!(recognize(name), expected, "{name}");
        }
    }

    #[test]
    fn a_single_top_level_folder_is_used_instead_of_nesting_it() {
        let dir = Dir::new();
        dir.file("one/project/a.txt");
        dir.file("two/project/a.txt");
        dir.file("two/readme");
        dir.file("three/.config/a.txt");
        let top = |step: &str| top_folder(&dir.0.join(step), "name").unwrap();

        assert_eq!(top("one"), (dir.0.join("one/project"), "project".into()));
        assert_eq!(top("two"), (dir.0.join("two"), "name".into()));
        assert_eq!(top("three"), (dir.0.join("three"), "name".into()));
    }

    #[test]
    fn extracts_into_a_folder_and_keeps_or_drops_the_archive() {
        let dir = Dir::new();
        dir.file("project/a.txt");
        let Some(archive) = pack(&dir, "v1.tar.gz", "project") else { return };

        let kept = extract(archive.clone(), Original::Keep).unwrap();
        let dropped = extract(archive.clone(), Original::Trash).unwrap();

        assert_eq!(kept.files, [Item { path: archive, home: dir.0.clone() }]);
        assert_eq!(dropped.files, []);
        assert_eq!(kept.left, [dir.0.join("out/project/a.txt")]);
        assert_eq!(dropped.left, [dir.0.join("out/project (1)/a.txt")]);
        for folder in ["out/project", "out/project (1)"] {
            let text = fs::read_to_string(dir.0.join(folder).join("a.txt")).unwrap();
            assert_eq!(text, "project/a.txt", "{folder}");
        }
    }

    #[test]
    fn an_archive_inside_an_archive_of_the_same_name_is_reported() {
        let dir = Dir::new();
        dir.file("a.tar");
        let Some(packed) = pack(&dir, "packed.tar.gz", "a.tar") else { return };
        let archive = dir.0.join("a.tar");
        fs::rename(packed, &archive).unwrap();

        let done = extract(archive, Original::Delete).unwrap();

        assert_eq!(done.left, [dir.0.join("out/a/a.tar")]);
        assert_eq!(fs::read_to_string(&done.left[0]).unwrap(), "a.tar");
    }

    #[test]
    fn a_tilde_from_the_archive_name_stays_in_its_folder() {
        let dir = Dir::new();
        let item = Item {
            path: dir.file("~.tar"),
            home: dir.0.clone(),
        };
        let extract = Extract {
            to: Some(Template::parse("{stem}").unwrap()),
            original: Original::Keep,
        };

        assert_eq!(extract.folder(&item).unwrap(), dir.0.join("~"));
    }

    #[cfg(unix)]
    #[test]
    fn fifos_are_left_out_and_alone_are_no_content() {
        let dir = Dir::new();
        dir.file("some/a.txt");
        fs::create_dir(dir.0.join("none")).unwrap();
        for fifo in ["some/pipe", "none/pipe"] {
            let made = Command::new("mkfifo")
                .arg(dir.0.join(fifo))
                .status()
                .unwrap();
            assert!(made.success());
        }
        let Some(some) = pack(&dir, "some.tar.gz", "some") else { return };
        let none = pack(&dir, "none.tar.gz", "none").unwrap();

        let done = extract(some, Original::Keep).unwrap();
        let error = extract(none, Original::Delete).unwrap_err();

        assert_eq!(done.left, [dir.0.join("out/some/a.txt")]);
        assert!(fs::symlink_metadata(dir.0.join("out/some/pipe")).is_err());
        assert!(error.to_string().contains("no files"), "{error}");
        assert!(!dir.0.join("out/none").exists());
    }

    #[test]
    fn every_format_no_tool_reads_names_what_to_install() {
        let missing = unreadable(|format| !matches!(format, Format::Rar | Format::Single("zstd")));

        assert_eq!(
            missing,
            [
                "extract cannot unpack .rar files; install bsdtar (libarchive) or 7-Zip",
                "extract cannot unpack .zst files; install zstd",
            ]
        );
        assert_eq!(unreadable(|_| true), [] as [&str; 0]);
    }

    #[cfg(unix)]
    #[test]
    fn links_that_leave_the_tree_are_refused() {
        use std::os::unix::fs::symlink;

        let dir = Dir::new();
        let tree = dir.0.join("tree");
        dir.file("tree/inner/file");
        symlink("inner/file", tree.join("fine")).unwrap();
        symlink("..", tree.join("inner/up")).unwrap();
        symlink("fine", tree.join("chain")).unwrap();
        check(&tree).unwrap();

        // Reads as `inner`, but `inner/up` is the tree itself.
        for target in ["inner/up/..", "../x", "/etc", "loop"] {
            symlink(target, tree.join("loop")).unwrap();
            assert!(check(&tree).is_err(), "{target}");
            fs::remove_file(tree.join("loop")).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_archive_with_a_link_to_outside_is_not_put_in_place() {
        let dir = Dir::new();
        fs::create_dir(dir.0.join("evil")).unwrap();
        std::os::unix::fs::symlink("../../secret", dir.0.join("evil/link")).unwrap();
        let Some(archive) = pack(&dir, "evil.tar.gz", "evil") else { return };

        let error = extract(archive, Original::Delete).unwrap_err();

        assert!(error.to_string().contains("outside"), "{error}");
        assert!(!dir.0.join("out").exists());
    }

    #[cfg(unix)]
    #[test]
    fn setuid_bits_are_dropped() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = Dir::new();
        let file = dir.file("tree/tool");
        if let Err(e) = fs::set_permissions(&file, fs::Permissions::from_mode(0o4755)) {
            eprintln!("skipped: setuid is not allowed here (the Nix sandbox): {e}");
            return;
        }

        check(&dir.0.join("tree")).unwrap();

        assert_eq!(
            fs::metadata(&file)
                .unwrap()
                .permissions()
                .mode()
                & 0o7777,
            0o755
        );
    }
}
