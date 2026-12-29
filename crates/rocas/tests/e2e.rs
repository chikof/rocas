//! Runs the real daemon against temporary directories: watching, moving,
//! reloading and stopping.

mod common;

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use common::{SETTLE_MS, Sandbox, finish, names, q, wait_for_file, wait_until, write};

#[test]
fn a_dropped_file_is_moved() {
    let sb = Sandbox::new();
    sb.configure("", &[("*.pdf", &sb.docs())]);
    let d = sb.start();

    fs::write(sb.inbox().join("a.pdf"), "hello").unwrap();

    assert_eq!(wait_for_file(&sb.docs().join("a.pdf")), "hello");
    wait_until("the inbox to be empty", || names(&sb.inbox()).is_empty());
    d.stop();
}

/// The config of the 2.0 README as it was, but for the paths and the line
/// about `rename_timeout_ms`, which is switched on.
#[test]
fn a_2x_config_still_works() {
    let sb = Sandbox::new();
    let docs = sb.docs();
    let pictures = sb.root.join("pictures");
    let other = sb.root.join("other");
    // In a basic TOML string a backslash starts an escape.
    let text = |path: &Path| {
        path.display()
            .to_string()
            .replace('\\', "/")
    };
    let config = r#"[watcher]
watch_path = "/home/chiko/Downloads"  # directory to watch (single); omit for your Downloads directory
# watch_paths = ["/home/chiko/Downloads", "/home/chiko/Desktop"]  # watch multiple dirs simultaneously
recursive = true                      # watch subdirectories
max_depth = 1                         # max recursion depth: 0 = root only, 1 = root + one level, omit for unlimited
# poll = false                        # poll instead of using OS notifications (network drives)
# interval_millis = 1000              # polling interval (ms); only used when poll = true
# debounce_ms = 50                    # collapse events within this window (ms); increase for slow/network drives
rename_timeout_ms = 50              # wait this long for a rename pair before treating From as a delete (ms)
# settle_ms = 1000                    # move a file once its size and mtime are unchanged this long (ms)
# max_wait_secs = 300                 # move a file anyway after this long (s), with a warning
# ignore = ["*.part", "*.crdownload"] # filename globs never moved; replaces the built-in list
# scan_on_start = false               # organize files already present at startup

[misc]
log_level = "info"                    # trace | debug | info | warn | error
on_conflict = "rename"                # rename | skip | overwrite: when the destination already has that name
# reload = true                       # reload this file when it changes
# log_file = "/var/log/rocas/rocas.log"  # omit for the default path (next to this file)
# log_max_size_mb = 10               # rotate when file exceeds this size (MB); 0 = no rotation
# log_keep_files = 3                 # number of rotated files to keep
check_for_updates = true              # check for updates on startup (builds with self-update only)
auto_update = false                   # install updates automatically (builds with self-update only)

[[rules]]
patterns = ["*.pdf", "*.docx"]
destination = "/home/chiko/Documents"

[[rules]]
patterns = ["*.jpg", "*.png", "*.gif"]
destination = "/home/chiko/Pictures"

[[rules]]
patterns = ["*"]                      # catch-all, matches anything not covered above
destination = "/home/chiko/Other"
"#
    .replace("/home/chiko/Downloads", &text(&sb.inbox()))
    .replace("/home/chiko/Documents", &text(&docs))
    .replace("/home/chiko/Pictures", &text(&pictures))
    .replace("/home/chiko/Other", &text(&other));
    write(&sb.config_file(), &config);
    let d = sb.start_with(&["--no-misc.check-for-updates"]);
    assert!(d.log().contains("rename_timeout_ms"), "{}", d.log());

    for (name, body) in [("a.pdf", "pdf"), ("b.jpg", "jpg"), ("c.xyz", "xyz")] {
        fs::write(sb.inbox().join(name), body).unwrap();
    }

    assert_eq!(wait_for_file(&docs.join("a.pdf")), "pdf");
    assert_eq!(wait_for_file(&pictures.join("b.jpg")), "jpg");
    assert_eq!(wait_for_file(&other.join("c.xyz")), "xyz");
    wait_until("the inbox to be empty", || names(&sb.inbox()).is_empty());
    d.stop();
}

#[cfg(target_os = "linux")]
#[test]
fn the_config_is_found_through_xdg_config_home() {
    let sb = Sandbox::new();
    sb.configure("", &[("*.pdf", &sb.docs())]);
    // No `--config`: `bare` points XDG_CONFIG_HOME at the sandbox's home.
    let _d = sb.spawn(sb.bare());

    fs::write(sb.inbox().join("a.pdf"), "xdg").unwrap();

    assert_eq!(wait_for_file(&sb.docs().join("a.pdf")), "xdg");
    let log = sb
        .config_file()
        .with_file_name("rocas.log");
    wait_until("the move in the log next to the config", || {
        fs::read_to_string(&log).is_ok_and(|text| text.contains("a.pdf"))
    });
}

#[test]
fn a_second_daemon_with_the_same_config_is_refused() {
    let sb = Sandbox::new();
    sb.configure("", &[("*.pdf", &sb.docs())]);
    let _d = sb.start();

    let second = finish(&mut sb.rocas());

    let stderr = String::from_utf8_lossy(&second.stderr);
    assert!(!second.status.success(), "{stderr}");
    assert!(stderr.contains("rocas is already running"), "{stderr}");
    fs::write(sb.inbox().join("a.pdf"), "first").unwrap();
    assert_eq!(wait_for_file(&sb.docs().join("a.pdf")), "first");
}

#[test]
fn files_nothing_matches_stay_put() {
    let sb = Sandbox::new();
    sb.configure("", &[("*.pdf", &sb.docs())]);
    let _d = sb.start();

    fs::write(sb.inbox().join("a.txt"), "x").unwrap();
    fs::write(sb.inbox().join("b.pdf"), "y").unwrap();

    assert_eq!(wait_for_file(&sb.docs().join("b.pdf")), "y");
    thread::sleep(Duration::from_millis(3 * SETTLE_MS));
    assert_eq!(names(&sb.inbox()), ["a.txt"]);
}

#[test]
fn a_growing_file_is_moved_only_after_it_stops_growing() {
    const CHUNKS: usize = 10;
    const CHUNK: usize = 1000;
    let sb = Sandbox::new();
    sb.configure("", &[("*.pdf", &sb.docs())]);
    let _d = sb.start();

    let path = sb.inbox().join("big.pdf");
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .unwrap();
    for _ in 0..CHUNKS {
        file.write_all(&[b'x'; CHUNK]).unwrap();
        file.flush().unwrap();
        thread::sleep(Duration::from_millis(100));
        assert!(!sb.docs().join("big.pdf").exists(), "moved while still growing");
    }
    let finished = Instant::now();
    drop(file);

    wait_until("big.pdf in docs", || sb.docs().join("big.pdf").exists());
    assert!(finished.elapsed() >= Duration::from_millis(SETTLE_MS / 2));
    assert_eq!(fs::read(sb.docs().join("big.pdf")).unwrap(), [b'x'; CHUNKS * CHUNK]);
}

#[test]
fn a_partial_download_is_ignored_until_renamed() {
    let sb = Sandbox::new();
    sb.configure("", &[("*", &sb.docs())]);
    let _d = sb.start();

    let part = sb.inbox().join("x.pdf.part");
    fs::write(&part, "data").unwrap();
    thread::sleep(Duration::from_millis(4 * SETTLE_MS));
    assert!(part.exists());
    assert_eq!(names(&sb.docs()), Vec::<String>::new());

    fs::rename(&part, sb.inbox().join("x.pdf")).unwrap();

    assert_eq!(wait_for_file(&sb.docs().join("x.pdf")), "data");
    assert_eq!(names(&sb.docs()), ["x.pdf"]);
    assert_eq!(names(&sb.inbox()), Vec::<String>::new());
}

#[test]
fn a_name_conflict_keeps_both_files() {
    let sb = Sandbox::new();
    sb.configure("", &[("*.pdf", &sb.docs())]);
    write(&sb.docs().join("x.pdf"), "old");
    let _d = sb.start();

    fs::write(sb.inbox().join("x.pdf"), "new").unwrap();

    assert_eq!(wait_for_file(&sb.docs().join("x (1).pdf")), "new");
    assert_eq!(fs::read_to_string(sb.docs().join("x.pdf")).unwrap(), "old");
    assert_eq!(names(&sb.docs()), ["x (1).pdf", "x.pdf"]);
}

#[test]
fn five_hundred_files_dropped_at_once_all_arrive() {
    const N: usize = 500;
    let sb = Sandbox::new();
    sb.configure("", &[("*.pdf", &sb.docs())]);
    let _d = sb.start();

    for i in 0..N {
        fs::write(sb.inbox().join(format!("f{i}.pdf")), format!("body {i}")).unwrap();
    }

    wait_until("every file in docs", || {
        names(&sb.docs()).len() == N && names(&sb.inbox()).is_empty()
    });
    for i in 0..N {
        let body = fs::read_to_string(sb.docs().join(format!("f{i}.pdf"))).unwrap();
        assert_eq!(body, format!("body {i}"));
    }
}

#[test]
fn a_destination_inside_a_recursive_root_does_not_loop() {
    let sb = Sandbox::new();
    let dest = sb.inbox().join("docs");
    sb.configure("recursive = true", &[("*.pdf", &dest)]);
    let _d = sb.start();

    fs::write(sb.inbox().join("a.pdf"), "a").unwrap();
    fs::create_dir_all(sb.inbox().join("sub")).unwrap();
    wait_until("a.pdf in docs", || dest.join("a.pdf").exists());
    fs::write(sb.inbox().join("sub/b.pdf"), "b").unwrap();
    wait_until("b.pdf in docs", || dest.join("b.pdf").exists());
    thread::sleep(Duration::from_millis(5 * SETTLE_MS));

    assert_eq!(names(&dest), ["a.pdf", "b.pdf"]);
    assert_eq!(names(&sb.inbox()), ["docs", "sub"]);
    assert_eq!(fs::read_to_string(dest.join("a.pdf")).unwrap(), "a");
}

#[test]
fn files_already_present_are_organised_when_scan_on_start_is_set() {
    let sb = Sandbox::new();
    sb.configure("scan_on_start = true", &[("*.pdf", &sb.docs())]);
    fs::write(sb.inbox().join("old.pdf"), "old").unwrap();
    fs::write(sb.inbox().join("keep.txt"), "keep").unwrap();
    let _d = sb.start();

    assert_eq!(wait_for_file(&sb.docs().join("old.pdf")), "old");
    wait_until("only keep.txt to be left", || names(&sb.inbox()) == ["keep.txt"]);
}

#[test]
fn editing_the_config_takes_effect_without_a_restart() {
    let sb = Sandbox::new();
    let texts = sb.root.join("texts");
    sb.configure("", &[("*.pdf", &sb.docs())]);
    let d = sb.start();

    sb.configure("", &[("*.pdf", &sb.docs()), ("*.txt", &texts)]);
    d.wait_for_log("Config reloaded");
    fs::write(sb.inbox().join("n.txt"), "note").unwrap();

    assert_eq!(wait_for_file(&texts.join("n.txt")), "note");
}

#[test]
fn a_broken_config_edit_keeps_the_previous_rules() {
    let sb = Sandbox::new();
    sb.configure("", &[("*.pdf", &sb.docs())]);
    let d = sb.start();

    fs::write(sb.config_file(), "[[rules]\nnot toml at all").unwrap();
    d.wait_for_log("Config reload failed");
    fs::write(sb.inbox().join("a.pdf"), "a").unwrap();

    assert_eq!(wait_for_file(&sb.docs().join("a.pdf")), "a");
}

#[test]
fn deleting_and_recreating_the_config_reloads_it() {
    let sb = Sandbox::new();
    let texts = sb.root.join("texts");
    sb.configure("", &[("*.pdf", &sb.docs())]);
    let d = sb.start();

    fs::remove_file(sb.config_file()).unwrap();
    d.wait_for_log("Config reload");
    sb.replace_config("", &[("*.pdf", &sb.docs()), ("*.txt", &texts)]);
    d.wait_for_log("Config reloaded: 2 rule(s)");
    fs::write(sb.inbox().join("n.txt"), "note").unwrap();

    assert_eq!(wait_for_file(&texts.join("n.txt")), "note");
}

#[test]
fn the_config_file_is_never_organised_but_its_neighbours_are() {
    let mut sb = Sandbox::new();
    sb.watch = sb.home();
    let texts = sb.root.join("texts");
    sb.configure("recursive = true", &[("*.toml", &sb.docs())]);
    let d = sb.start();

    sb.configure("recursive = true", &[("*.toml", &sb.docs()), ("*.txt", &texts)]);
    d.wait_for_log("Config reloaded");
    fs::write(sb.home().join("other.toml"), "other").unwrap();

    assert_eq!(wait_for_file(&sb.docs().join("other.toml")), "other");
    thread::sleep(Duration::from_millis(3 * SETTLE_MS));
    assert_eq!(names(&sb.docs()), ["other.toml"]);
    let config = fs::read_to_string(sb.config_file()).unwrap();
    assert!(config.contains(&q(&texts)), "{config}");
    assert_eq!(
        d.log()
            .matches("Config reloaded")
            .count(),
        1,
        "{}",
        d.log()
    );
}

#[test]
fn a_config_directory_created_after_startup_is_picked_up() {
    let sb = Sandbox::new();
    let inbox = sb.inbox();
    // The log, the lock and the history would otherwise create the directory.
    let mut d = sb.start_with(&[
        "--watcher.watch-path",
        inbox.to_str().unwrap(),
        "--misc.state-dir",
        sb.root.to_str().unwrap(),
        "--no-misc.check-for-updates",
    ]);
    let config_dir = sb
        .config_file()
        .parent()
        .unwrap()
        .to_path_buf();
    assert!(!config_dir.exists(), "the daemon must not create the config directory");
    thread::sleep(Duration::from_millis(3 * SETTLE_MS));
    assert!(d.is_running(), "the daemon exited: {}", d.log());

    sb.configure("", &[("*.pdf", &sb.docs())]);
    d.wait_for_log("Config reloaded: 1 rule(s)");

    fs::write(inbox.join("late.pdf"), "l").unwrap();
    assert_eq!(wait_for_file(&sb.docs().join("late.pdf")), "l");
}

#[test]
fn the_poll_backend_moves_a_dropped_file() {
    let sb = Sandbox::new();
    sb.configure("", &[("*.pdf", &sb.docs())]);
    let daemon = sb.start_with(&["--watcher.poll", "--watcher.interval-millis", "100"]);
    #[cfg(target_os = "linux")]
    assert!(!has_inotify(&daemon), "the poll backend must not use inotify");

    fs::write(sb.inbox().join("a.pdf"), "polled").unwrap();

    assert_eq!(wait_for_file(&sb.docs().join("a.pdf")), "polled");
    wait_until("the inbox to be empty", || names(&sb.inbox()).is_empty());
    daemon.stop();
}

#[cfg(unix)] // needs a symlink
#[test]
fn a_copy_into_the_watched_folder_through_a_link_happens_once() {
    let sb = Sandbox::new();
    let link = sb.root.join("link");
    std::os::unix::fs::symlink(sb.inbox(), &link).unwrap();
    let tables = format!(
        "[[rules]]\npatterns = ['*.txt']\nactions = [{{ copy = {{ to = {}, name = 'copy-{{name}}' \
         }} }}]\n",
        q(&link)
    );
    sb.write_config("", &tables);
    let _d = sb.start();

    fs::write(sb.inbox().join("a.txt"), "text").unwrap();

    assert_eq!(wait_for_file(&sb.inbox().join("copy-a.txt")), "text");
    thread::sleep(Duration::from_millis(10 * SETTLE_MS));
    assert_eq!(names(&sb.inbox()), ["a.txt", "copy-a.txt"]);
    assert_eq!(fs::read_to_string(sb.inbox().join("a.txt")).unwrap(), "text");
}

#[test]
fn a_trash_folder_inside_a_recursive_root_is_left_alone() {
    let sb = Sandbox::new();
    let trash = sb
        .inbox()
        .join(".Trash-1000")
        .join("files");
    write(&trash.join("before.txt"), "before");
    sb.configure("recursive = true\nscan_on_start = true", &[("*", &sb.docs())]);
    let _d = sb.start();

    write(&trash.join("after.txt"), "after");
    write(&sb.inbox().join("marker.txt"), "marker");

    assert_eq!(wait_for_file(&sb.docs().join("marker.txt")), "marker");
    thread::sleep(Duration::from_millis(5 * SETTLE_MS));
    assert_eq!(names(&sb.docs()), ["marker.txt"]);
    assert_eq!(names(&trash), ["after.txt", "before.txt"]);
    assert_eq!(fs::read_to_string(trash.join("before.txt")).unwrap(), "before");
    assert_eq!(fs::read_to_string(trash.join("after.txt")).unwrap(), "after");
}

#[cfg(unix)] // needs symlinks
#[test]
fn a_watch_path_may_be_a_link_but_links_below_it_are_not_followed() {
    use std::os::unix::fs::symlink;

    let mut sb = Sandbox::new();
    let outside = sb.root.join("outside");
    write(&outside.join("old.log"), "old");
    symlink(&outside, sb.inbox().join("linked")).unwrap();
    sb.watch = sb.root.join("link");
    symlink(sb.inbox(), &sb.watch).unwrap();
    sb.configure("recursive = true\nscan_on_start = true", &[("*.log", &sb.docs())]);
    let _d = sb.start();

    write(&outside.join("new.log"), "new");
    write(&sb.inbox().join("marker.log"), "marker");

    assert_eq!(wait_for_file(&sb.docs().join("marker.log")), "marker");
    thread::sleep(Duration::from_millis(5 * SETTLE_MS));
    assert_eq!(names(&sb.docs()), ["marker.log"]);
    assert_eq!(names(&sb.inbox()), ["linked"]);
    assert_eq!(names(&outside), ["new.log", "old.log"]);
    assert_eq!(fs::read_to_string(outside.join("old.log")).unwrap(), "old");
    assert_eq!(fs::read_to_string(outside.join("new.log")).unwrap(), "new");
}

/// Whether the daemon holds an inotify instance, which only the native backend
/// creates.
#[cfg(target_os = "linux")]
fn has_inotify(daemon: &common::Daemon) -> bool {
    fs::read_dir(format!("/proc/{}/fd", daemon.id()))
        .unwrap()
        .filter_map(|fd| fs::read_link(fd.unwrap().path()).ok())
        .any(|target| {
            target
                .to_string_lossy()
                .contains("inotify")
        })
}

/// Removes a directory tree on drop, for fixtures outside the sandbox.
#[cfg(unix)]
struct RemoveOnDrop(std::path::PathBuf);

#[cfg(unix)]
impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(unix)]
#[test]
fn a_move_across_filesystems_keeps_both_files_and_leaves_no_temp() {
    use std::os::unix::fs::MetadataExt as _;

    const SIZE: usize = 16 << 20;
    let shm = Path::new("/dev/shm");
    let mut sb = Sandbox::new();
    let name = sb
        .root
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let dest = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-xdev"));
    fs::create_dir_all(&dest).unwrap();
    let _dest_cleanup = RemoveOnDrop(dest.clone());
    let same_device = fs::metadata(shm).map(|shm| shm.dev() == fs::metadata(&dest).unwrap().dev());
    if same_device.unwrap_or(true) {
        eprintln!("skipped: /dev/shm is missing or on the same device as {}", dest.display());
        return;
    }

    let inbox = shm.join(format!("{name}-xdev"));
    fs::create_dir_all(&inbox).unwrap();
    let _inbox_cleanup = RemoveOnDrop(inbox.clone());
    sb.watch.clone_from(&inbox);
    sb.configure("", &[("*.txt", &dest)]);
    fs::write(dest.join("x.txt"), "old").unwrap();
    let _d = sb.start();

    let body: Vec<u8> = (0..SIZE)
        .map(|i| u8::try_from(i % 251).unwrap())
        .collect();
    let source = inbox.join("x.txt");
    fs::write(&source, &body).unwrap();

    let landed = dest.join("x (1).txt");
    wait_until("the source to be removed", || {
        if source.exists() {
            if let Ok(meta) = fs::metadata(&landed) {
                assert_eq!(meta.len(), SIZE as u64, "the destination appeared incomplete");
            }
            false
        } else {
            true
        }
    });

    assert_eq!(fs::read(&landed).unwrap(), body);
    assert_eq!(fs::read_to_string(dest.join("x.txt")).unwrap(), "old");
    assert_eq!(names(&dest), ["x (1).txt", "x.txt"]);
    assert_eq!(names(&inbox), Vec::<String>::new());
}

/// With update checks on, a network that never answers must not delay
/// watching: the check runs after the watcher is up, on its own thread.
#[cfg(feature = "self-update")]
#[test]
fn a_hanging_update_check_does_not_delay_watching() {
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    if !common::installed("curl", "--version") {
        return;
    }
    let sb = Sandbox::new();
    sb.configure("", &[("*.pdf", &sb.docs())]);
    let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy_url = format!("http://{}", proxy.local_addr().unwrap());
    let accepted = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&accepted);
    thread::spawn(move || {
        let mut held = Vec::new();
        for stream in proxy.incoming().flatten() {
            held.push(stream);
            counter.fetch_add(1, Ordering::SeqCst);
        }
    });

    let mut cmd = sb.rocas();
    cmd.arg("--misc.check-for-updates")
        .env("HTTPS_PROXY", &proxy_url)
        .env("https_proxy", &proxy_url);
    let started = Instant::now();
    let _d = sb.spawn(cmd);
    assert!(started.elapsed() < Duration::from_secs(5), "startup took {:?}", started.elapsed());

    fs::write(sb.inbox().join("a.pdf"), "a").unwrap();
    assert_eq!(wait_for_file(&sb.docs().join("a.pdf")), "a");
    wait_until("the update check to reach the network", || accepted.load(Ordering::SeqCst) > 0);
}
