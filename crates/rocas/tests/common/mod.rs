//! A temporary home and inbox to run the real binary in.

// Each test file uses its own part of this.
#![allow(dead_code)]

use std::fmt::Write as _;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};
use std::{env, thread};

pub const SETTLE_MS: u64 = 200;

pub struct Sandbox {
    pub root: PathBuf,
    /// The watched folder; the inbox unless a test points it elsewhere.
    pub watch: PathBuf,
}

impl Sandbox {
    pub fn new() -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let root = env::temp_dir().join(format!(
            "rocas-e2e-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join("home")).unwrap();
        fs::create_dir_all(root.join("inbox")).unwrap();
        Self { watch: root.join("inbox"), root }
    }

    pub fn home(&self) -> PathBuf {
        self.root.join("home")
    }

    pub fn inbox(&self) -> PathBuf {
        self.root.join("inbox")
    }

    pub fn docs(&self) -> PathBuf {
        self.root.join("docs")
    }

    pub fn config_file(&self) -> PathBuf {
        self.root.join("home/rocas/rocas.toml")
    }

    /// The text of rocas.toml: `watch` is watched, `watcher` is extra
    /// `[watcher]` content, `tables` is everything after it but `[misc]`.
    pub fn config_text(&self, watcher: &str, tables: &str) -> String {
        format!(
            "[watcher]\nwatch_paths = [{}]\nsettle_ms = \
             {SETTLE_MS}\n{watcher}\n{tables}\n[misc]\ncheck_for_updates = false\n",
            q(&self.watch)
        )
    }

    /// Writes rocas.toml in place, as `echo > rocas.toml` would.
    pub fn write_config(&self, watcher: &str, tables: &str) {
        write(&self.config_file(), &self.config_text(watcher, tables));
    }

    /// A config whose rules only move: `(pattern, destination)` pairs.
    pub fn configure(&self, watcher: &str, rules: &[(&str, &Path)]) {
        self.write_config(watcher, &moves(rules));
    }

    /// Replaces rocas.toml the way editors save: write a temporary file, then
    /// rename it over the config.
    pub fn replace_config(&self, watcher: &str, rules: &[(&str, &Path)]) {
        let path = self.config_file();
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, self.config_text(watcher, &moves(rules))).unwrap();
        fs::rename(tmp, path).unwrap();
    }

    /// `rocas` with a home inside the sandbox and nothing of the caller's
    /// settings, but without `--config`.
    pub fn bare(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_rocas"));
        for (key, _) in env::vars_os() {
            let name = key
                .to_string_lossy()
                .to_ascii_uppercase();
            if name.starts_with("ROCAS_") || name.ends_with("_PROXY") {
                cmd.env_remove(key);
            }
        }
        cmd.env("HOME", self.home())
            .env("USERPROFILE", self.home())
            .env("XDG_CONFIG_HOME", self.home())
            .env("XDG_DATA_HOME", self.home())
            .stdin(Stdio::null());
        cmd
    }

    /// `rocas --config <the sandbox's rocas.toml>`.
    pub fn rocas(&self) -> Command {
        let mut cmd = self.bare();
        cmd.arg("--config")
            .arg(self.config_file());
        cmd
    }

    /// A daemon that is watching its first folder.
    pub fn start(&self) -> Daemon {
        self.spawn(self.rocas())
    }

    pub fn start_with(&self, args: &[&str]) -> Daemon {
        let mut cmd = self.rocas();
        cmd.args(args);
        self.spawn(cmd)
    }

    pub fn spawn(&self, mut cmd: Command) -> Daemon {
        static N: AtomicU32 = AtomicU32::new(0);
        let output = self
            .root
            .join(format!("daemon-{}.out", N.fetch_add(1, Ordering::Relaxed)));
        let file = File::create(&output).unwrap();
        let child = cmd
            .stdout(file.try_clone().unwrap())
            .stderr(file)
            .spawn()
            .unwrap();
        let daemon = Daemon { child, output };
        daemon.wait_for_log("Watching ");
        daemon
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// A running rocas. Declare it after its [`Sandbox`], so it ends first.
pub struct Daemon {
    child: Child,
    /// Where its stdout and stderr go.
    output: PathBuf,
}

impl Daemon {
    pub fn id(&self) -> u32 {
        self.child.id()
    }

    /// Everything it printed so far, its log lines included.
    pub fn log(&self) -> String {
        String::from_utf8_lossy(&fs::read(&self.output).unwrap_or_default()).into_owned()
    }

    pub fn wait_for_log(&self, needle: &str) {
        wait_until(&format!("log line {needle:?}"), || self.log().contains(needle));
    }

    pub fn is_running(&mut self) -> bool {
        self.child.try_wait().unwrap().is_none()
    }

    /// Ends the daemon: with SIGTERM on unix, where it must then exit well;
    /// elsewhere there is no such request to send, so it is killed.
    pub fn stop(mut self) {
        #[cfg(unix)]
        {
            self.terminate();
            let status = self.wait_exit(Duration::from_secs(10));
            assert!(status.success(), "{status}: {}", self.log());
        }
        #[cfg(not(unix))]
        {
            self.child.kill().unwrap();
            self.child.wait().unwrap();
        }
    }

    #[cfg(unix)]
    pub fn terminate(&self) {
        let pid = i32::try_from(self.id()).unwrap();
        // SAFETY: takes no pointers; the child is not reaped, so the id is its
        // own.
        assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
    }

    pub fn wait_exit(&mut self, limit: Duration) -> ExitStatus {
        wait_exit(&mut self.child, limit)
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if thread::panicking() {
            eprintln!("--- daemon output ---\n{}", self.log());
        }
    }
}

fn wait_exit(child: &mut Child, limit: Duration) -> ExitStatus {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!("rocas was still running after {limit:?}");
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// Runs a command that is expected to end on its own.
pub fn finish(cmd: &mut Command) -> Output {
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wait_exit(&mut child, Duration::from_secs(20));
    child.wait_with_output().unwrap()
}

/// Whether `program` can be run; says so when it cannot, for tests that are
/// then skipped.
pub fn installed(program: &str, version_flag: &str) -> bool {
    let found = Command::new(program)
        .arg(version_flag)
        .output()
        .is_ok_and(|output| output.status.success());
    if !found {
        eprintln!("skipped: {program} is not installed");
    }
    found
}

pub fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

/// Waits for the file at `path` and returns its text. Results are renamed
/// into place, so a file that is there is complete.
pub fn wait_for_file(path: &Path) -> String {
    wait_until(&path.display().to_string(), || path.exists());
    fs::read_to_string(path).unwrap()
}

/// The names in `dir`, sorted; none when it does not exist.
pub fn names(dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    let mut names: Vec<String> = entries
        .map(|entry| {
            entry
                .unwrap()
                .file_name()
                .into_string()
                .unwrap()
        })
        .collect();
    names.sort();
    names
}

/// Writes `text` to `path`, creating its folder.
pub fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// A path as a TOML literal string, which keeps Windows backslashes intact.
pub fn q(path: &Path) -> String {
    format!("'{}'", path.display())
}

fn moves(rules: &[(&str, &Path)]) -> String {
    let mut toml = String::new();
    for (pattern, destination) in rules {
        let _ =
            write!(toml, "[[rules]]\npatterns = ['{pattern}']\ndestination = {}\n", q(destination));
    }
    toml
}
