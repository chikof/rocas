//! Runs other programs: no shell, no console window, a time limit, and the
//! whole process tree is stopped when it is cancelled.

use std::collections::VecDeque;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use std::{env, fmt, fs, io, thread};

/// How much of each output stream is kept, counted from the end.
const KEEP: usize = 1 << 20;
/// How long the output streams are still read after the program ended. Only a
/// process it left behind can keep them open that long.
const DRAIN: Duration = Duration::from_secs(1);
const LONGEST_NAP: Duration = Duration::from_millis(100);

/// Tells running programs to stop. Clones share the same flag.
#[derive(Debug, Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// What a program that succeeded printed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug)]
pub enum RunError {
    /// The program does not exist.
    Missing {
        program: String,
    },
    /// It ended with an error; `stderr` is all it wrote there.
    Exit {
        program: String,
        stderr: String,
    },
    TimedOut {
        program: String,
        limit: Duration,
    },
    Cancelled,
    Io(io::Error),
}

impl fmt::Display for RunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing { program } => {
                write!(f, "{program} is not installed or not on PATH")?;
                if let Some(key) = config_key(program) {
                    write!(f, "; install it or set `tools.{key}` in the config file")?;
                }
                Ok(())
            },
            Self::Exit { program, stderr } => {
                // Progress lines end in a bare `\r`.
                let mut last: Vec<&str> = stderr
                    .rsplit(['\n', '\r'])
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .take(4)
                    .collect();
                last.reverse();
                if last.is_empty() {
                    write!(f, "{program} failed and did not say why")
                } else {
                    write!(f, "{program} failed: {}", last.join(" / "))
                }
            },
            Self::TimedOut { program, limit } => write!(
                f,
                "{program} was stopped at its time limit of {limit:?} (`tools.timeout`, or \
                 `timeout` of a `run` action)"
            ),
            Self::Cancelled => f.write_str("stopped"),
            Self::Io(error) => error.fmt(f),
        }
    }
}

/// The `[tools]` key that says where `program` is.
fn config_key(program: &str) -> Option<&'static str> {
    let stem = Path::new(program)
        .file_stem()?
        .to_str()?;
    match stem.to_ascii_lowercase().as_str() {
        "ffmpeg" => Some("ffmpeg"),
        "ffprobe" => Some("ffprobe"),
        "yt-dlp" => Some("yt_dlp"),
        "curl" => Some("curl"),
        _ => None,
    }
}

/// Runs `command` to its end with no input. Both output streams are read
/// while it runs, so a chatty program cannot block.
pub fn run(command: &mut Command, limit: Duration, cancel: &Cancel) -> Result<Output, RunError> {
    if cancel.is_cancelled() {
        return Err(RunError::Cancelled);
    }
    let program = command
        .get_program()
        .to_string_lossy()
        .into_owned();
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    tree::prepare(command);

    let started = Instant::now();
    let mut child = command.spawn().map_err(|error| {
        // A missing working directory reports "not found" as well.
        if error.kind() == io::ErrorKind::NotFound
            && command
                .get_current_dir()
                .is_none_or(Path::is_dir)
        {
            RunError::Missing { program: program.clone() }
        } else {
            RunError::Io(error)
        }
    })?;
    let tree = tree::Tree::of(&child);
    let stdout = Tail::read(
        child
            .stdout
            .take()
            .expect("stdout was set to a pipe"),
    );
    let stderr = Tail::read(
        child
            .stderr
            .take()
            .expect("stderr was set to a pipe"),
    );

    let mut nap = Duration::from_millis(1);
    let ended = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if cancel.is_cancelled() => break Err(RunError::Cancelled),
            Ok(None) if started.elapsed() >= limit => {
                break Err(RunError::TimedOut { program: program.clone(), limit });
            },
            Ok(None) => thread::sleep(nap),
            Err(error) => break Err(RunError::Io(error)),
        }
        nap = (nap * 2).min(LONGEST_NAP);
    };
    let status = match ended {
        Ok(status) => status,
        Err(error) => {
            tree.kill();
            // Both fail harmlessly when the tree is already gone.
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        },
    };
    #[cfg(windows)]
    tree.release();

    let until = Instant::now() + DRAIN;
    let stdout = stdout.finish(until);
    let stderr = stderr.finish(until);
    if status.success() {
        Ok(Output { stdout, stderr })
    } else {
        Err(RunError::Exit { program, stderr })
    }
}

/// The last `KEEP` bytes of one output stream, read on its own thread.
struct Tail {
    kept: Arc<Mutex<VecDeque<u8>>>,
    /// Disconnects when the stream ends.
    open: Receiver<()>,
}

impl Tail {
    fn read(mut pipe: impl Read + Send + 'static) -> Self {
        let kept = Arc::new(Mutex::new(VecDeque::new()));
        let into = Arc::clone(&kept);
        let (sender, open) = mpsc::channel::<()>();
        // Never joined: a process left behind may hold the pipe for good.
        thread::spawn(move || {
            let _sender = sender;
            let mut chunk = [0; 8192];
            loop {
                match pipe.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(read) => {
                        let mut kept = into
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner);
                        kept.extend(&chunk[..read]);
                        let excess = kept.len().saturating_sub(KEEP);
                        kept.drain(..excess);
                    },
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {},
                    Err(_) => break,
                }
            }
        });
        Self { kept, open }
    }

    /// Waits until `until` for the stream to end, then takes what came.
    fn finish(self, until: Instant) -> String {
        // An error is the expected way out: the sender is only ever dropped.
        let _ = self
            .open
            .recv_timeout(until.saturating_duration_since(Instant::now()));
        let mut kept = self
            .kept
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        String::from_utf8_lossy(kept.make_contiguous()).into_owned()
    }
}

/// Stops a program together with everything it started: here, its own process
/// group.
#[cfg(unix)]
mod tree {
    use std::os::unix::process::CommandExt as _;
    use std::process::{Child, Command};

    pub struct Tree(u32);

    pub fn prepare(command: &mut Command) {
        command.process_group(0);
    }

    impl Tree {
        pub fn of(child: &Child) -> Self {
            Self(child.id())
        }

        pub fn kill(&self) {
            if let Ok(group) = libc::pid_t::try_from(self.0) {
                // SAFETY: a plain system call. The child is not reaped yet, so
                // its id still names its own group.
                unsafe { libc::killpg(group, libc::SIGKILL) };
            }
        }
    }
}

/// Stops a program together with everything it started: here, a job object.
#[cfg(windows)]
mod tree {
    use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
    use std::os::windows::process::CommandExt as _;
    use std::process::{Child, Command};
    use std::ptr;

    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject,
        CreateJobObjectW,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation,
        SetInformationJobObject,
        TerminateJobObject,
    };
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    /// `None` when Windows would not give the program a job.
    pub struct Tree(Option<OwnedHandle>);

    pub fn prepare(command: &mut Command) {
        command.creation_flags(CREATE_NO_WINDOW);
    }

    impl Tree {
        // shortcut: a child started before the assignment stays outside the
        // job; spawn suspended if a program is ever that quick.
        pub fn of(child: &Child) -> Self {
            // SAFETY: no security attributes and no name are both allowed.
            let job = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
            if job.is_null() {
                return Self(None);
            }
            // SAFETY: `job` is a new handle that nothing else owns.
            let job = unsafe { OwnedHandle::from_raw_handle(job) };
            let assigned = set_limits(&job, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)
                // SAFETY: both handles are open.
                && unsafe {
                    AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle())
                } != 0;
            Self(assigned.then_some(job))
        }

        pub fn kill(&self) {
            if let Some(job) = &self.0 {
                // SAFETY: the handle is open.
                unsafe { TerminateJobObject(job.as_raw_handle(), 1) };
            }
        }

        /// Lets processes the program left behind live on, as on unix, once
        /// the job is closed.
        pub fn release(self) {
            if let Some(job) = &self.0 {
                set_limits(job, 0);
            }
        }
    }

    fn set_limits(job: &OwnedHandle, flags: u32) -> bool {
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = flags;
        let size = u32::try_from(size_of_val(&limits)).expect("the struct is a few hundred bytes");
        // SAFETY: the pointer and size describe `limits`, which is the struct
        // this information class takes.
        unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size,
            ) != 0
        }
    }
}

/// The program that a bare name or path stands for, as found on PATH (with
/// PATHEXT on Windows); `None` when there is none.
pub fn find(program: &Path) -> Option<PathBuf> {
    let bare = program
        .parent()
        .is_some_and(|parent| parent.as_os_str().is_empty());
    if !bare {
        return runnable(program);
    }
    env::split_paths(&env::var_os("PATH")?)
        // An empty entry means the current folder, which is not to be trusted.
        .filter(|folder| !folder.as_os_str().is_empty())
        .find_map(|folder| runnable(&folder.join(program)))
}

#[cfg(unix)]
fn runnable(path: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt as _;

    let metadata = fs::metadata(path).ok()?;
    (metadata.is_file() && metadata.permissions().mode() & 0o111 != 0).then(|| path.to_path_buf())
}

#[cfg(windows)]
fn runnable(path: &Path) -> Option<PathBuf> {
    let is_file = |path: &Path| fs::metadata(path).is_ok_and(|metadata| metadata.is_file());
    if path.extension().is_some() && is_file(path) {
        return Some(path.to_path_buf());
    }
    let extensions = env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
    extensions
        .split(';')
        .filter(|extension| !extension.is_empty())
        .map(|extension| {
            let mut name = path.as_os_str().to_owned();
            name.push(extension);
            PathBuf::from(name)
        })
        .find(|candidate| is_file(candidate))
}

/// Adds the folders to PATH that the user's settings name and that were not
/// there yet when this process, or the one that started it, began.
#[cfg(windows)]
pub fn refresh_path() {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};

    let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain([0]).collect() };
    let (key, name) = (wide("Environment"), wide("Path"));
    // The longest a variable can be.
    let mut text = vec![0_u16; 32_767];
    let mut size = u32::try_from(size_of_val(text.as_slice())).expect("it is 64 KiB");
    // SAFETY: the names end in NUL and `size` is that of the buffer. Variables
    // such as %USERPROFILE% in the value are filled in.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            text.as_mut_ptr().cast(),
            &raw mut size,
        )
    };
    if status != 0 {
        return;
    }
    let text = String::from_utf16_lossy(
        text.split(|&unit| unit == 0)
            .next()
            .unwrap_or_default(),
    );
    let mut folders: Vec<PathBuf> =
        env::split_paths(&env::var_os("PATH").unwrap_or_default()).collect();
    for folder in env::split_paths(&text) {
        if !folders.contains(&folder) {
            folders.push(folder);
        }
    }
    if let Ok(path) = env::join_paths(folders) {
        // SAFETY: on Windows this is safe at any time.
        unsafe { env::set_var("PATH", path) };
    }
}

#[cfg(not(windows))]
pub const fn refresh_path() {}

/// `name` (`curl`, `tar`) as shipped with the OS: on Windows the one in
/// System32, because Git and MSYS put incompatible ones first on PATH.
pub fn system_tool(name: &str) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(root) = env::var_os("SystemRoot") {
            let shipped = Path::new(&root)
                .join("System32")
                .join(format!("{name}.exe"));
            if shipped.is_file() {
                return shipped;
            }
        }
    }
    PathBuf::from(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONG: Duration = Duration::from_secs(60);

    fn shell(unix: &str, windows: &str) -> Command {
        #[cfg(unix)]
        {
            let _ = windows;
            let mut command = Command::new("sh");
            command.args(["-c", unix]);
            command
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;

            let _ = unix;
            let mut command = Command::new("cmd");
            command.arg("/C").raw_arg(windows);
            command
        }
    }

    #[test]
    fn both_streams_of_a_program_are_returned() {
        let mut command = shell("echo out; echo err >&2", "echo out& echo err>&2");
        let output = run(&mut command, LONG, &Cancel::default()).unwrap();
        assert_eq!(output.stdout.trim(), "out");
        assert_eq!(output.stderr.trim(), "err");
    }

    #[test]
    fn a_failing_program_reports_what_it_wrote() {
        let mut command = shell("echo bad >&2; exit 3", "echo bad>&2& exit 3");
        match run(&mut command, LONG, &Cancel::default()) {
            Err(RunError::Exit { stderr, .. }) => assert_eq!(stderr.trim(), "bad"),
            other => panic!("expected an exit error, got {other:?}"),
        }
    }

    #[test]
    fn a_timeout_stops_the_whole_tree() {
        let dir = env::temp_dir().join(format!("rocas-process-tree-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let mut command = shell(
            "(sleep 1; echo x > marker) & sleep 30",
            "start /b cmd /c \"ping -n 3 127.0.0.1 >nul & echo x>marker\" & ping -n 30 127.0.0.1 \
             >nul",
        );
        command.current_dir(&dir);
        let started = Instant::now();
        let result = run(&mut command, Duration::from_millis(500), &Cancel::default());
        assert!(matches!(result, Err(RunError::TimedOut { .. })), "{result:?}");
        assert!(started.elapsed() < Duration::from_secs(10));
        thread::sleep(Duration::from_secs(3));
        let survived = dir.join("marker").exists();
        fs::remove_dir_all(&dir).unwrap();
        assert!(!survived, "the grandchild was not stopped");
    }

    #[test]
    fn a_left_behind_process_does_not_hold_up_the_result() {
        let mut command =
            shell("sleep 5 & echo done", "start /b ping -n 6 127.0.0.1 >nul & echo done");
        let started = Instant::now();
        let output = run(&mut command, LONG, &Cancel::default()).unwrap();
        assert!(started.elapsed() < Duration::from_secs(4));
        assert_eq!(output.stdout.trim(), "done");
    }

    #[test]
    fn another_thread_can_cancel_a_run() {
        let cancel = Cancel::default();
        let other = cancel.clone();
        let canceller = thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            other.cancel();
        });
        let started = Instant::now();
        let result = run(&mut shell("sleep 30", "ping -n 30 127.0.0.1 >nul"), LONG, &cancel);
        canceller.join().unwrap();
        assert!(matches!(result, Err(RunError::Cancelled)), "{result:?}");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_program_that_is_not_there_is_missing() {
        let mut command = Command::new("rocas-no-such-program");
        match run(&mut command, LONG, &Cancel::default()) {
            Err(RunError::Missing { program }) => assert_eq!(program, "rocas-no-such-program"),
            other => panic!("expected a missing program, got {other:?}"),
        }
        assert_eq!(find(Path::new("rocas-no-such-program")), None);
    }

    #[test]
    fn a_program_on_path_is_found() {
        let shell = if cfg!(windows) { "cmd" } else { "sh" };
        assert!(find(Path::new(shell)).is_some_and(|path| path.is_file()));
    }

    #[test]
    fn only_the_end_of_a_long_stream_is_kept() {
        let mut data = vec![b'a'; KEEP];
        data.extend_from_slice(b"end");
        let text = Tail::read(io::Cursor::new(data)).finish(Instant::now() + LONG);
        assert_eq!(text.len(), KEEP);
        assert!(text.ends_with("aaend"));
    }

    #[test]
    fn an_error_shows_the_last_four_lines() {
        let error = RunError::Exit {
            program: "tool".into(),
            stderr: "one\ntwo\r\n\nthree\rfour\nfive\n\n".into(),
        };
        assert_eq!(error.to_string(), "tool failed: two / three / four / five");
    }

    #[test]
    fn a_missing_tool_names_its_config_key() {
        let missing = |program: &str| RunError::Missing { program: program.into() }.to_string();
        assert!(missing("ffmpeg").contains("`tools.ffmpeg`"));
        assert!(missing("/opt/bin/yt-dlp").contains("`tools.yt_dlp`"));
        assert_eq!(missing("magick"), "magick is not installed or not on PATH");
    }
}
