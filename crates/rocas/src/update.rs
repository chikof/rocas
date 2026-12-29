//! Update checks against GitHub releases, and updating in place. Without the
//! `self-update` feature (the nix package), updates come from the package
//! manager and this does nothing.

use std::ffi::OsString;
use std::path::Path;
use std::process::Command;
use std::{env, io};

#[cfg(feature = "self-update")]
pub use github::spawn;

use crate::cli;

/// Without self-update there is nothing to check.
#[cfg(not(feature = "self-update"))]
pub fn spawn(
    _auto_update: bool,
    _tools: &rocas_actions::settings::ToolsConfig,
    _updated: impl FnOnce(std::path::PathBuf) + Send + 'static,
) {
    log::debug!("Built without self-update; updates come from the package manager.");
}

/// Deletes the program an update replaced: on Windows it was still running
/// then and could only be renamed.
pub fn remove_old() {
    #[cfg(windows)]
    {
        let Ok(exe) = env::current_exe() else { return };
        let old = old_path(&exe);
        match std::fs::remove_file(&old) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => {
                log::debug!("Cannot delete '{}' yet: {e}", old.display());
            },
            _ => {},
        }
    }
}

#[cfg(windows)]
fn old_path(exe: &Path) -> std::path::PathBuf {
    let mut name = exe.as_os_str().to_owned();
    name.push(".old");
    name.into()
}

/// The arguments for the restarted daemon. `--boot` would toggle autostart
/// back, and `--setup` would ask everything again.
fn restart_args(argv: Vec<OsString>) -> Vec<OsString> {
    let Ok(parsed) = cli::parse(argv) else { return Vec::new() };
    let config = parsed
        .config
        .map(|path| ["--config".into(), path.into_os_string()]);
    config
        .into_iter()
        .flatten()
        .chain(parsed.rest.into_iter().skip(1))
        .collect()
}

/// Starts the program at `exe` in place of this one; only returns on failure.
/// The lock must be free by then.
pub fn restart(exe: &Path) -> io::Error {
    let mut command = Command::new(exe);
    command.args(restart_args(env::args_os().collect()));

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;

        command.exec()
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;

        use windows_sys::Win32::System::Threading::DETACHED_PROCESS;

        // The child may start before Windows has released the lock of this
        // process; the variable tells it to wait.
        command
            .env(rocas_engine::daemon::RESTARTED, "1")
            .creation_flags(DETACHED_PROCESS);
        match command.spawn() {
            Ok(_) => std::process::exit(0),
            Err(e) => e,
        }
    }
}

#[cfg(feature = "self-update")]
mod github {
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::time::Duration;
    use std::{env, fs, io, thread};

    use rocas_actions::settings::ToolsConfig;
    use rocas_system::mover::WORK_PREFIX;
    use rocas_system::process::{self, Cancel, Output, RunError};

    #[cfg(windows)]
    use super::old_path;

    const RELEASES: &str = "https://github.com/chikof/rocas/releases";
    const CURRENT: &str = env!("CARGO_PKG_VERSION");
    const TARGET: &str = env!("ROCAS_TARGET");
    const SUMS: &str = "SHA256SUMS";

    const CHECK_SECONDS: u64 = 30;
    const DOWNLOAD_SECONDS: u64 = 600;
    /// For `tar`, the checksum tool and the new rocas.
    const TOOL_SECONDS: u64 = 60;

    /// Looks for a newer release on a background thread, so a slow or absent
    /// network never delays watching. Failures are only logged. `updated` gets
    /// the path of the program once a newer one is in its place.
    pub fn spawn(
        auto_update: bool,
        tools: &ToolsConfig,
        updated: impl FnOnce(PathBuf) + Send + 'static,
    ) {
        let curl = tools
            .curl
            .clone()
            .unwrap_or_else(|| process::system_tool("curl"));
        let started = thread::Builder::new()
            .name("update-check".into())
            .spawn(move || match check(&curl, auto_update) {
                Ok(Some(exe)) => updated(exe),
                Ok(None) => {},
                Err(e) => log::warn!("Update check failed: {e}"),
            });
        if let Err(e) = started {
            log::warn!("Cannot start the update check: {e}");
        }
    }

    /// The path of the program if it was updated.
    fn check(curl: &Path, auto_update: bool) -> Result<Option<PathBuf>, String> {
        let version = latest_version(curl)?;
        if !is_update(CURRENT, &version)? {
            log::debug!("No update: this is rocas {CURRENT}, the latest release is {version}.");
            return Ok(None);
        }
        if !auto_update {
            log::warn!(
                "rocas {version} is available, this is {CURRENT}. Set misc.auto_update = true to \
                 update automatically, or download it from {RELEASES}/latest"
            );
            return Ok(None);
        }

        log::info!("rocas {version} is available, this is {CURRENT}. Updating.");
        let exe =
            env::current_exe().map_err(|e| format!("cannot find the running program: {e}"))?;
        // Replace the program itself, not a link to it.
        #[cfg(unix)]
        let exe =
            fs::canonicalize(&exe).map_err(|e| format!("cannot find '{}': {e}", exe.display()))?;
        install(curl, &version, &exe)?;
        log::info!("Updated to rocas {version}.");
        Ok(Some(exe))
    }

    /// The newest release, read from where `releases/latest` redirects to: no
    /// JSON and no API rate limit.
    fn latest_version(curl: &Path) -> Result<String, String> {
        let url = format!("{RELEASES}/latest");
        let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
        let mut command = curl_command(curl, CHECK_SECONDS);
        command
            .args(["--output", null, "--write-out", "%{redirect_url}"])
            .arg(&url);
        let output = run(&mut command, CHECK_SECONDS + 10)?;
        tag_version(&output.stdout)
            .map(str::to_owned)
            .ok_or_else(|| format!("{url} did not lead to a release"))
    }

    /// curl for one HTTPS request; the caller adds the output and the URL.
    fn curl_command(curl: &Path, max_time: u64) -> Command {
        let mut command = Command::new(curl);
        // `--disable` has to come first: it keeps the user's curlrc out.
        command
            .args(["--disable", "--silent", "--show-error", "--fail"])
            .args(["--proto", "=https", "--proto-redir", "=https", "--max-time"])
            .arg(max_time.to_string());
        command
    }

    fn download(curl: &Path, url: &str, to: &Path) -> Result<(), String> {
        let mut command = curl_command(curl, DOWNLOAD_SECONDS);
        command
            .args(["--location", "--output"])
            .arg(to)
            .arg(url);
        run(&mut command, DOWNLOAD_SECONDS + 10)
            .map(drop)
            .map_err(|e| format!("cannot download {url}: {e}"))
    }

    fn run(command: &mut Command, seconds: u64) -> Result<Output, String> {
        process::run(command, Duration::from_secs(seconds), &Cancel::default())
            .map_err(|e| e.to_string())
    }

    /// Downloads release `version`, checks it and puts it where `exe` is.
    fn install(curl: &Path, version: &str, exe: &Path) -> Result<(), String> {
        let folder = exe
            .parent()
            .expect("the path of a running program has a folder");
        // Next to the program, so that the last step is a rename.
        let work = folder.join(format!("{WORK_PREFIX}update"));
        // Left behind when rocas was stopped in the middle of an update.
        let _ = fs::remove_dir_all(&work);
        fs::create_dir(&work).map_err(|e| {
            format!(
                "cannot write to '{}', so rocas cannot update itself there: {e}",
                folder.display()
            )
        })?;
        let result = install_from(curl, version, &work, exe);
        let _ = fs::remove_dir_all(&work);
        result
    }

    fn install_from(curl: &Path, version: &str, work: &Path, exe: &Path) -> Result<(), String> {
        let archive = archive_name(version, TARGET);
        let release = format!("{RELEASES}/download/v{version}");
        download(curl, &format!("{release}/{SUMS}"), &work.join(SUMS))?;
        download(curl, &format!("{release}/{archive}"), &work.join(&archive))?;

        let sums =
            fs::read_to_string(work.join(SUMS)).map_err(|e| format!("cannot read {SUMS}: {e}"))?;
        let listed = listed_hash(&sums, &archive)
            .ok_or_else(|| format!("{SUMS} of the release does not list {archive}"))?;
        if !listed.eq_ignore_ascii_case(&sha256(work, &archive)?) {
            return Err(format!("{archive} does not match its checksum in {SUMS}"));
        }

        let program = if cfg!(windows) { "rocas.exe" } else { "rocas" };
        let mut tar = Command::new(process::system_tool("tar"));
        tar.args(["-xf", &archive, program])
            .current_dir(work);
        run(&mut tar, TOOL_SECONDS)?;

        let new = work.join(program);
        let output = run(Command::new(&new).arg("--version"), TOOL_SECONDS)?;
        let (answer, expected) = (output.stdout.trim(), format!("rocas {version}"));
        if answer != expected {
            return Err(format!("the downloaded program says it is '{answer}', not '{expected}'"));
        }

        replace(&new, exe).map_err(|e| format!("cannot replace '{}': {e}", exe.display()))
    }

    /// The SHA-256 of `name` in `folder`, from the tool the OS has for it.
    fn sha256(folder: &Path, name: &str) -> Result<String, String> {
        if cfg!(windows) {
            let mut certutil = Command::new(process::system_tool("certutil"));
            certutil
                .args(["-hashfile", name, "SHA256"])
                .current_dir(folder);
            let output = run(&mut certutil, TOOL_SECONDS)?;
            return certutil_hash(&output.stdout)
                .ok_or_else(|| "certutil printed no SHA-256".to_owned());
        }

        for (tool, flags) in [("sha256sum", &[][..]), ("shasum", &["-a", "256"][..])] {
            let mut command = Command::new(tool);
            command
                .args(flags)
                .arg(name)
                .current_dir(folder);
            let limit = Duration::from_secs(TOOL_SECONDS);
            match process::run(&mut command, limit, &Cancel::default()) {
                Ok(output) => {
                    return listed_hash(&output.stdout, name)
                        .map(str::to_owned)
                        .ok_or_else(|| format!("{tool} printed no SHA-256"));
                },
                Err(RunError::Missing { .. }) => {},
                Err(e) => return Err(e.to_string()),
            }
        }
        Err("cannot check the download: neither sha256sum nor shasum is installed".to_owned())
    }

    /// Moves `new` to where `exe` is. The running program keeps its old file.
    fn replace(new: &Path, exe: &Path) -> io::Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;

            fs::set_permissions(new, fs::Permissions::from_mode(0o755))?;
            fs::rename(new, exe)
        }
        // Windows will not overwrite a running program, but lets it be renamed.
        #[cfg(windows)]
        {
            let old = old_path(exe);
            fs::rename(exe, &old)?;
            fs::rename(new, exe).inspect_err(|_| {
                if let Err(e) = fs::rename(&old, exe) {
                    log::error!(
                        "Cannot put '{}' back, rename '{}' to it yourself: {e}",
                        exe.display(),
                        old.display()
                    );
                }
            })
        }
    }

    /// `3.0.0` out of `…/releases/tag/v3.0.0`.
    fn tag_version(url: &str) -> Option<&str> {
        url.trim()
            .rsplit_once("/releases/tag/v")
            .map(|(_, version)| version)
    }

    /// Major, minor and patch, and whether a pre-release suffix follows.
    fn parse_version(version: &str) -> Option<([u64; 3], bool)> {
        let (numbers, pre_release) = match version.split_once('-') {
            Some((numbers, _)) => (numbers, true),
            None => (version, false),
        };
        let mut parts = numbers
            .split('.')
            .map(|part| part.parse().ok());
        let parsed = [parts.next()??, parts.next()??, parts.next()??];
        parts
            .next()
            .is_none()
            .then_some((parsed, pre_release))
    }

    /// Whether `latest` is a release to update to from `current`.
    fn is_update(current: &str, latest: &str) -> Result<bool, String> {
        let parse = |version: &str| {
            parse_version(version).ok_or_else(|| format!("'{version}' is not a version number"))
        };
        let (current, _) = parse(current)?;
        let (latest, pre_release) = parse(latest)?;
        Ok(!pre_release && latest > current)
    }

    /// The name release.yml gives the archive for `target`.
    fn archive_name(version: &str, target: &str) -> String {
        let extension = if target.contains("windows") { "zip" } else { "tar.gz" };
        format!("rocas-v{version}-{target}.{extension}")
    }

    fn is_sha256(text: &str) -> bool {
        text.len() == 64
            && text
                .bytes()
                .all(|b| b.is_ascii_hexdigit())
    }

    /// The hash of `name` in a `sha256sum` listing.
    fn listed_hash<'a>(listing: &'a str, name: &str) -> Option<&'a str> {
        listing.lines().find_map(|line| {
            let (hash, file) = line.split_once(' ')?;
            // A second space, or `*` for a file read as binary.
            let file = file.trim_start();
            let file = file.strip_prefix('*').unwrap_or(file);
            (file == name && is_sha256(hash)).then_some(hash)
        })
    }

    /// The hash in what `certutil -hashfile` prints. The other lines are
    /// translated, and older Windows puts spaces between the bytes.
    fn certutil_hash(output: &str) -> Option<String> {
        output
            .lines()
            .map(|line| {
                line.split_whitespace()
                    .collect::<String>()
            })
            .find(|hex| is_sha256(hex))
    }

    #[cfg(test)]
    mod tests {
        use std::ffi::OsString;
        use std::sync::atomic::{AtomicU32, Ordering};

        use super::super::restart_args;
        use super::*;

        const HASH: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

        fn temp_dir() -> PathBuf {
            static COUNTER: AtomicU32 = AtomicU32::new(0);
            let n = COUNTER.fetch_add(1, Ordering::SeqCst);
            let dir = env::temp_dir().join(format!("rocas-update-{}-{n}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("temp dir is creatable");
            dir
        }

        #[test]
        fn the_version_comes_from_the_tag_url() {
            let url = "https://github.com/chikof/rocas/releases/tag/v3.0.0\n";
            assert_eq!(tag_version(url), Some("3.0.0"));
            assert_eq!(tag_version("https://github.com/chikof/rocas/releases"), None);
            assert_eq!(tag_version(""), None);
        }

        #[test]
        fn only_a_higher_release_is_an_update() {
            assert_eq!(is_update("3.0.0", "3.0.1"), Ok(true));
            assert_eq!(is_update("3.0.9", "3.0.10"), Ok(true));
            assert_eq!(is_update("3.9.9", "4.0.0"), Ok(true));
            assert_eq!(is_update("3.0.0", "3.0.0"), Ok(false));
            assert_eq!(is_update("3.1.0", "3.0.9"), Ok(false));
            assert_eq!(is_update("3.0.0", "3.1.0-rc.1"), Ok(false));
        }

        #[test]
        fn a_version_that_is_not_three_numbers_is_an_error() {
            for bad in ["", "3", "3.1", "3.1.x", "3.1.0.1", "v3.1.0"] {
                assert!(is_update("3.0.0", bad).is_err(), "{bad:?}");
            }
        }

        #[test]
        fn windows_archives_are_zips() {
            assert_eq!(
                archive_name("3.0.0", "aarch64-pc-windows-msvc"),
                "rocas-v3.0.0-aarch64-pc-windows-msvc.zip"
            );
            assert_eq!(
                archive_name("3.0.0", "x86_64-unknown-linux-gnu"),
                "rocas-v3.0.0-x86_64-unknown-linux-gnu.tar.gz"
            );
        }

        #[test]
        fn a_listing_gives_the_hash_of_the_exact_name() {
            let other = "0".repeat(64);
            let listing = format!("{other}  old-a.zip\r\n{HASH}  a.zip\r\n{other} *b.zip\n");
            assert_eq!(listed_hash(&listing, "a.zip"), Some(HASH));
            assert_eq!(listed_hash(&listing, "b.zip"), Some(other.as_str()));
            assert_eq!(listed_hash(&listing, "c.zip"), None);
            assert_eq!(listed_hash("abc123  a.zip\n", "a.zip"), None);
        }

        #[test]
        fn certutil_output_is_read_with_and_without_spaces() {
            let plain = format!(
                "SHA256 hash of a.zip:\r\n{HASH}\r\nCertUtil: -hashfile command completed \
                 successfully.\r\n"
            );
            assert_eq!(certutil_hash(&plain).as_deref(), Some(HASH));

            let pairs: Vec<&str> = (0..HASH.len())
                .step_by(2)
                .map(|i| &HASH[i..i + 2])
                .collect();
            let spaced = format!("SHA256 hash of file a.zip:\r\n{}\r\n", pairs.join(" "));
            assert_eq!(certutil_hash(&spaced).as_deref(), Some(HASH));

            assert_eq!(certutil_hash("CertUtil: -hashfile command FAILED\r\n"), None);
        }

        #[test]
        fn a_restart_drops_the_one_time_actions() {
            let argv = ["rocas", "--boot", "--config", "my.toml", "--setup", "-b"];
            let kept = restart_args(
                argv.iter()
                    .map(OsString::from)
                    .collect(),
            );
            assert_eq!(kept, ["--config", "my.toml"].map(OsString::from));
        }

        #[test]
        fn replacing_puts_the_new_program_in_place() {
            let dir = temp_dir();
            let (new, exe) = (dir.join("new"), dir.join("rocas"));
            fs::write(&new, "new").expect("temp file is writable");
            fs::write(&exe, "old").expect("temp file is writable");

            replace(&new, &exe).expect("replaces");

            assert_eq!(fs::read_to_string(&exe).expect("exe is there"), "new");
            assert!(!new.exists());
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let mode = fs::metadata(&exe)
                    .expect("exe is there")
                    .permissions()
                    .mode();
                assert_eq!(mode & 0o777, 0o755);
            }
            #[cfg(windows)]
            assert_eq!(fs::read_to_string(old_path(&exe)).expect("old is kept"), "old");
            let _ = fs::remove_dir_all(&dir);
        }

        #[test]
        fn a_failed_replace_keeps_the_old_program() {
            let dir = temp_dir();
            let exe = dir.join("rocas");
            fs::write(&exe, "old").expect("temp file is writable");

            assert!(replace(&dir.join("missing"), &exe).is_err());

            assert_eq!(fs::read_to_string(&exe).expect("exe is there"), "old");
            let _ = fs::remove_dir_all(&dir);
        }
    }
}
