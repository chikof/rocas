//! Runs the real binary against temporary directories: what rules match, what
//! their actions do, and the commands that run once.

mod common;

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use common::{SETTLE_MS, Sandbox, finish, installed, names, q, wait_for_file, wait_until, write};

/// One `[[rules]]` table; `body` is its lines.
fn rule(name: &str, body: &str) -> String {
    format!("[[rules]]\nname = '{name}'\n{body}\n")
}

/// Writes a shell or batch script and returns the `command` array of a `run`
/// action that starts it with `args`.
fn script(sb: &Sandbox, name: &str, unix: &str, windows: &str, args: &[&str]) -> String {
    let (shell, file, body): (&[&str], _, _) = if cfg!(windows) {
        (&["cmd", "/C", "call"], format!("{name}.cmd"), windows)
    } else {
        (&["sh"], format!("{name}.sh"), unix)
    };
    let path = sb.root.join(file);
    write(&path, &format!("{body}\n"));
    let path = path.display().to_string();
    let parts: Vec<String> = shell
        .iter()
        .copied()
        .chain([path.as_str()])
        .chain(args.iter().copied())
        .map(|part| format!("'{part}'"))
        .collect();
    format!("[{}]", parts.join(", "))
}

fn set_modified(path: &Path, time: SystemTime) {
    File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(time)
        .unwrap();
}

/// Answers every request on a local port with `body`; returns the base URL.
fn serve(body: &'static str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            // Closing with the request unread would reset the connection.
            let mut request = BufReader::new(&stream);
            let mut line = String::new();
            while request
                .read_line(&mut line)
                .is_ok_and(|read| read > 2)
            {
                line.clear();
            }
            let mut response = &stream;
            let _ = write!(
                response,
                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: \
                 {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    url
}

/// Runs a command that has to succeed and returns what it printed to stdout.
fn stdout_of(cmd: &mut Command) -> String {
    let output = finish(cmd);
    assert!(
        output.status.success(),
        "{}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn a_pattern_matches_in_any_case() {
    let sb = Sandbox::new();
    let pictures = sb.root.join("pictures");
    sb.configure("", &[("*.jpg", &pictures)]);
    let _d = sb.start();

    fs::write(sb.inbox().join("IMG.JPG"), "jpeg").unwrap();

    assert_eq!(wait_for_file(&pictures.join("IMG.JPG")), "jpeg");
    wait_until("the inbox to be empty", || names(&sb.inbox()).is_empty());
}

#[test]
fn kinds_exclude_min_size_and_folders_narrow_a_rule() {
    const BODY: &str = "0123456789abcdef";
    let sb = Sandbox::new();
    let extra = sb.root.join("extra");
    let pictures = sb.root.join("pictures");
    fs::create_dir_all(&extra).unwrap();
    let body = format!(
        "folders = [{}]\nkinds = ['image']\nexclude = ['*draft*']\nmin_size = '10 B'\ndestination \
         = {}",
        q(&extra),
        q(&pictures)
    );
    sb.write_config("", &rule("big pictures", &body));
    let d = sb.start();
    // Not in watch_paths: only the rule asks for this folder.
    d.wait_for_log(&format!("Watching {}", extra.display()));

    write(&extra.join("draft.png"), BODY);
    write(&extra.join("tiny.png"), "abc");
    write(&extra.join("notes.txt"), BODY);
    write(&sb.inbox().join("outside.png"), BODY);
    write(&extra.join("photo.png"), BODY);

    assert_eq!(wait_for_file(&pictures.join("photo.png")), BODY);
    thread::sleep(Duration::from_millis(3 * SETTLE_MS));
    assert_eq!(names(&pictures), ["photo.png"]);
    assert_eq!(names(&extra), ["draft.png", "notes.txt", "tiny.png"]);
    assert_eq!(names(&sb.inbox()), ["outside.png"]);
}

#[test]
fn a_destination_template_uses_the_date_and_extension_of_the_file() {
    let sb = Sandbox::new();
    let sorted = sb.root.join("sorted");
    sb.configure("", &[("*.pdf", &sorted.join("{year}").join("{ext}"))]);
    let _d = sb.start();

    let staged = sb.root.join("report.PDF");
    write(&staged, "dated");
    // 2026-03-15 at noon UTC, which is 2026 in every time zone.
    set_modified(&staged, UNIX_EPOCH + Duration::from_hours(492_660));
    fs::rename(&staged, sb.inbox().join("report.PDF")).unwrap();

    let landed = sorted
        .join("2026")
        .join("pdf")
        .join("report.PDF");
    assert_eq!(wait_for_file(&landed), "dated");
}

#[test]
fn copy_keeps_the_original_and_copies_it_once_even_after_a_restart() {
    let sb = Sandbox::new();
    let backup = sb.root.join("backup");
    let body = format!("patterns = ['*.txt']\nactions = [{{ copy = {} }}]", q(&backup));
    sb.write_config("scan_on_start = true", &rule("back up", &body));
    let drop_and_copy = |name: &str| {
        fs::write(sb.inbox().join(name), name).unwrap();
        assert_eq!(wait_for_file(&backup.join(name)), name);
    };

    let d = sb.start();
    drop_and_copy("a.txt");
    // Once a later file is done, a.txt is on record, which matters where the
    // daemon can only be killed.
    drop_and_copy("b.txt");
    d.stop();
    let _d = sb.start();
    drop_and_copy("c.txt");
    thread::sleep(Duration::from_millis(3 * SETTLE_MS));

    assert!(!backup.join("a (1).txt").exists(), "{:?}", names(&backup));
    assert_eq!(fs::read_to_string(sb.inbox().join("a.txt")).unwrap(), "a.txt");
    #[cfg(unix)]
    assert_eq!(names(&backup), ["a.txt", "b.txt", "c.txt"]);
}

#[test]
fn two_rules_that_feed_each_other_stop_after_one_round() {
    let sb = Sandbox::new();
    let there = script(&sb, "there", "cp \"$1\" x.bbb", "@copy \"%~1\" x.bbb >nul", &["{path}"]);
    let back = script(&sb, "back", "cp \"$1\" x.aaa", "@copy \"%~1\" x.aaa >nul", &["{path}"]);
    let tables = rule(
        "there",
        &format!(
            "patterns = ['*.aaa']\nactions = [{{ run = {{ command = {there}, output = 'x.bbb' }} \
             }}]"
        ),
    ) + &rule(
        "back",
        &format!(
            "patterns = ['*.bbb']\nactions = [{{ run = {{ command = {back}, output = 'x.aaa' }} \
             }}]"
        ),
    );
    sb.write_config("", &tables);
    let _d = sb.start();

    fs::write(sb.inbox().join("x.aaa"), "seed").unwrap();

    // x.aaa is taken, so the second rule's result gets a number.
    let second = sb.inbox().join("x (1).aaa");
    assert_eq!(wait_for_file(&second), "seed");
    thread::sleep(Duration::from_millis(6 * SETTLE_MS));
    assert_eq!(names(&sb.inbox()), ["x (1).aaa", "x.aaa", "x.bbb"]);
    assert_eq!(fs::read_to_string(sb.inbox().join("x.bbb")).unwrap(), "seed");
}

#[test]
fn the_destination_takes_the_output_of_a_run_action() {
    let sb = Sandbox::new();
    let done = sb.root.join("done");
    let command =
        script(&sb, "copy", "cp \"$1\" result.out", "@copy \"%~1\" result.out >nul", &["{path}"]);
    let body = format!(
        "patterns = ['*.in']\nactions = [{{ run = {{ command = {command}, output = 'result.out' \
         }} }}]\ndestination = {}",
        q(&done)
    );
    sb.write_config("", &rule("process", &body));
    let _d = sb.start();

    fs::write(sb.inbox().join("a.in"), "input").unwrap();

    assert_eq!(wait_for_file(&done.join("result.out")), "input");
    wait_until("the work folder to be removed", || names(&sb.inbox()) == ["a.in"]);
    assert_eq!(names(&done), ["result.out"]);
}

#[test]
fn a_failing_run_leaves_the_original_and_is_not_retried() {
    let sb = Sandbox::new();
    let done = sb.root.join("done");
    let runs = sb.root.join("runs");
    let command = script(
        &sb,
        "fail",
        "echo ran >> \"$1\"\necho partial > result.out\nexit 1",
        "@echo ran>>\"%~1\"\n@echo partial>result.out\n@exit /b 1",
        &[runs.to_str().unwrap()],
    );
    let body = format!(
        "patterns = ['*.in']\nactions = [{{ run = {{ command = {command}, output = 'result.out' \
         }} }}]\ndestination = {}",
        q(&done)
    );
    sb.write_config("", &rule("broken", &body));
    let d = sb.start();

    fs::write(sb.inbox().join("a.in"), "input").unwrap();

    d.wait_for_log("' failed: ");
    thread::sleep(Duration::from_millis(5 * SETTLE_MS));
    assert_eq!(
        fs::read_to_string(&runs)
            .unwrap()
            .lines()
            .count(),
        1,
        "{}",
        d.log()
    );
    assert_eq!(names(&sb.inbox()), ["a.in"]);
    assert_eq!(fs::read_to_string(sb.inbox().join("a.in")).unwrap(), "input");
    assert_eq!(names(&done), Vec::<String>::new());
}

#[test]
fn convert_turns_a_wav_into_an_mp3_for_the_destination() {
    if !(installed("ffmpeg", "-version") && installed("ffprobe", "-version")) {
        return;
    }
    let sb = Sandbox::new();
    let music = sb.root.join("music");
    let staged = sb.root.join("tone.wav");
    let made = Command::new("ffmpeg")
        .args(["-v", "error", "-f", "lavfi", "-i", "sine=duration=1"])
        .arg(&staged)
        .status()
        .unwrap();
    assert!(made.success());
    let body = format!(
        "patterns = ['*.wav']\nactions = [{{ convert = {{ to = 'mp3', original = 'delete' }} \
         }}]\ndestination = {}",
        q(&music)
    );
    sb.write_config("", &rule("to mp3", &body));
    let _d = sb.start();

    fs::rename(&staged, sb.inbox().join("tone.wav")).unwrap();

    let mp3 = music.join("tone.mp3");
    wait_until("tone.mp3 in music", || mp3.exists());
    let codec = Command::new("ffprobe")
        .args(["-v", "error", "-show_entries", "stream=codec_name", "-of", "csv=p=0"])
        .arg(&mp3)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&codec.stdout).trim(), "mp3");
    wait_until("the wav to be removed", || names(&sb.inbox()).is_empty());
    assert_eq!(names(&music), ["tone.mp3"]);
}

#[test]
fn a_dropped_link_is_downloaded_and_a_second_rule_takes_the_download() {
    if !installed("curl", "--version") {
        return;
    }
    let server = serve("%PDF report");
    let sb = Sandbox::new();
    let downloads = sb.root.join("downloads");
    let filed = sb.root.join("filed");
    fs::create_dir_all(&downloads).unwrap();
    let fetch = format!(
        "folders = [{}]\nkinds = ['link']\nactions = [{{ download = {{ to = {} }} }}]",
        q(&sb.inbox()),
        q(&downloads)
    );
    let file_away = format!(
        "folders = [{}]\npatterns = ['*.pdf']\nactions = [{{ rename = 'got-{{name}}' \
         }}]\ndestination = {}",
        q(&downloads),
        q(&filed)
    );
    sb.write_config("", &(rule("fetch", &fetch) + &rule("file away", &file_away)));
    let d = sb.start();
    d.wait_for_log(&format!("Watching {}", downloads.display()));

    let staged = sb.root.join("report.url");
    write(&staged, &format!("[InternetShortcut]\r\nURL={server}/report.pdf\r\n"));
    fs::rename(&staged, sb.inbox().join("report.url")).unwrap();

    assert_eq!(wait_for_file(&filed.join("got-report.pdf")), "%PDF report");
    wait_until("the downloads to be empty", || names(&downloads).is_empty());
    assert_eq!(names(&filed), ["got-report.pdf"]);
    assert_eq!(names(&sb.inbox()), ["report.url"]);
}

#[test]
fn an_archive_is_unpacked_next_to_itself() {
    if !installed("tar", "--version") {
        return;
    }
    let sb = Sandbox::new();
    let staging = sb.root.join("staging");
    write(&staging.join("one.txt"), "first");
    write(&staging.join("two.txt"), "second");
    // Relative names: some tars read `C:\...` as a remote host.
    let packed = Command::new("tar")
        .args(["-czf", "bundle.tar.gz", "one.txt", "two.txt"])
        .current_dir(&staging)
        .status()
        .unwrap();
    assert!(packed.success());
    sb.write_config("", &rule("unpack", "patterns = ['*.tar.gz']\nactions = [{ extract = {} }]"));
    let _d = sb.start();

    fs::rename(staging.join("bundle.tar.gz"), sb.inbox().join("bundle.tar.gz")).unwrap();

    let bundle = sb.inbox().join("bundle");
    assert_eq!(wait_for_file(&bundle.join("one.txt")), "first");
    assert_eq!(wait_for_file(&bundle.join("two.txt")), "second");
    wait_until("the work folder to be removed", || {
        names(&sb.inbox()) == ["bundle", "bundle.tar.gz"]
    });
    assert_eq!(names(&bundle), ["one.txt", "two.txt"]);
}

#[test]
fn older_than_takes_only_old_files() {
    let sb = Sandbox::new();
    let attic = sb.root.join("attic");
    let old = sb.inbox().join("old.log");
    write(&old, "old");
    set_modified(&old, SystemTime::now() - Duration::from_hours(2));
    write(&sb.inbox().join("fresh.log"), "fresh");
    let body = format!("patterns = ['*.log']\nolder_than = '1h'\ndestination = {}", q(&attic));
    sb.write_config("scan_on_start = true", &rule("old logs", &body));
    let _d = sb.start();

    assert_eq!(wait_for_file(&attic.join("old.log")), "old");
    thread::sleep(Duration::from_millis(3 * SETTLE_MS));
    assert_eq!(names(&attic), ["old.log"]);
    assert_eq!(names(&sb.inbox()), ["fresh.log"]);
    assert_eq!(fs::read_to_string(sb.inbox().join("fresh.log")).unwrap(), "fresh");
}

#[cfg(unix)]
#[test]
fn sigterm_stops_a_running_program_and_removes_its_work_folder() {
    let sb = Sandbox::new();
    let pid_file = sb.root.join("sleeper.pid");
    // A grandchild, so that only ending the whole process tree passes.
    let command = script(
        &sb,
        "long",
        "sleep 60 &\necho $! > \"$1\"\nwait",
        "",
        &[pid_file.to_str().unwrap()],
    );
    let body = format!("patterns = ['*.job']\nactions = [{{ run = {{ command = {command} }} }}]");
    sb.write_config("", &rule("long", &body));
    let mut d = sb.start();

    fs::write(sb.inbox().join("long.job"), "job").unwrap();
    wait_until("the program to start", || {
        fs::read_to_string(&pid_file).is_ok_and(|text| text.ends_with('\n'))
    });
    let pid: i32 = fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(
        names(&sb.inbox())
            .iter()
            .any(|name| name.starts_with(".rocas-")),
        "{:?}",
        names(&sb.inbox())
    );
    d.terminate();

    let status = d.wait_exit(Duration::from_secs(5));
    assert!(status.success(), "{status}: {}", d.log());
    wait_until("the program to be gone", || !is_alive(pid));
    assert_eq!(names(&sb.inbox()), ["long.job"]);
    assert_eq!(fs::read_to_string(sb.inbox().join("long.job")).unwrap(), "job");
}

#[cfg(unix)]
fn is_alive(pid: i32) -> bool {
    // SAFETY: signal 0 only asks whether the process exists.
    let exists = unsafe { libc::kill(pid, 0) } == 0;
    // A killed process stays a zombie until someone reaps it.
    exists
        && !fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| stat.contains(") Z "))
}

/// An inbox with a text file a rule takes and another file none does.
fn texts_and_notes(sb: &Sandbox, folder: &Path) {
    let body = format!("patterns = ['*.txt']\ndestination = {}", q(&sb.docs()));
    sb.write_config("", &rule("texts", &body));
    write(&folder.join("a.txt"), "text");
    write(&folder.join("b.md"), "note");
}

#[test]
fn apply_dry_run_names_the_rule_and_changes_nothing() {
    let sb = Sandbox::new();
    texts_and_notes(&sb, &sb.inbox());

    let stdout = stdout_of(sb.rocas().args(["apply", "--dry-run"]));

    assert!(stdout.contains("a.txt: texts: move to "), "{stdout}");
    assert!(stdout.contains("1 of 2 file(s) match a rule; nothing was changed"), "{stdout}");
    assert_eq!(names(&sb.inbox()), ["a.txt", "b.md"]);
    assert_eq!(fs::read_to_string(sb.inbox().join("a.txt")).unwrap(), "text");
    assert_eq!(names(&sb.docs()), Vec::<String>::new());
}

#[test]
fn apply_runs_the_rules_on_a_folder_and_exits() {
    let sb = Sandbox::new();
    let folder = sb.root.join("elsewhere");
    texts_and_notes(&sb, &folder);

    let stdout = stdout_of(sb.rocas().arg("apply").arg(&folder));

    assert!(stdout.contains("1 of 2 file(s) matched a rule, 0 failed"), "{stdout}");
    assert_eq!(fs::read_to_string(sb.docs().join("a.txt")).unwrap(), "text");
    assert_eq!(names(&folder), ["b.md"]);
}

#[test]
fn check_accepts_a_good_config() {
    let sb = Sandbox::new();
    texts_and_notes(&sb, &sb.inbox());

    let stdout = stdout_of(sb.rocas().arg("check"));

    assert!(stdout.contains("Nothing is missing."), "{stdout}");
    assert_eq!(names(&sb.inbox()), ["a.txt", "b.md"]);
}

#[test]
fn check_reports_a_rule_without_conditions() {
    let sb = Sandbox::new();
    let body = format!("destination = {}", q(&sb.docs()));
    sb.write_config("", &rule("everything", &body));

    let output = finish(sb.rocas().arg("check"));

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!output.status.success(), "{stdout}");
    assert!(stdout.contains("(\"everything\"): it has no condition"), "{stdout}");
}

#[test]
fn get_downloads_a_link_and_prints_the_path() {
    if !installed("curl", "--version") {
        return;
    }
    let server = serve("payload");
    let sb = Sandbox::new();
    // `.bin` is not a known file type, so yt-dlp would be asked first.
    sb.write_config("", "[tools]\nyt_dlp = 'rocas-no-yt-dlp'");
    let folder = sb.root.join("got");

    let stdout = stdout_of(
        sb.rocas()
            .arg("get")
            .arg(format!("{server}/x.bin"))
            .arg("--to")
            .arg(&folder),
    );

    let saved = folder.join("x.bin");
    assert_eq!(stdout.trim(), saved.display().to_string());
    assert_eq!(fs::read_to_string(saved).unwrap(), "payload");
    assert_eq!(names(&folder), ["x.bin"]);
}

#[test]
fn version_goes_to_a_piped_stdout() {
    let sb = Sandbox::new();

    let stdout = stdout_of(sb.bare().arg("--version"));

    assert_eq!(stdout, format!("rocas {}\n", env!("CARGO_PKG_VERSION")));
}

#[test]
fn a_file_edited_while_its_rule_runs_is_not_deleted() {
    let sb = Sandbox::new();
    let started = sb.root.join("started");
    // A second run fails, so nothing may remove the new content afterwards.
    let command = script(
        &sb,
        "slow",
        "if [ -e \"$1\" ]; then exit 1; fi\necho started > \"$1\"\nsleep 2",
        "@if exist \"%~1\" exit /b 1\n@echo started>\"%~1\"\n@ping -n 3 127.0.0.1 >nul",
        &[started.to_str().unwrap()],
    );
    let body = format!(
        "patterns = ['*.txt']\nactions = [{{ run = {{ command = {command} }} }}, 'delete']"
    );
    sb.write_config("", &rule("upload", &body));
    let d = sb.start();
    let report = sb.inbox().join("report.txt");

    fs::write(&report, "version 1").unwrap();
    wait_until("the program to start", || started.exists());
    fs::write(&report, "version 2, saved during the upload").unwrap();

    wait_until("the log to say the file changed", || {
        d.log()
            .lines()
            .any(|line| line.contains("report.txt") && line.contains("changed"))
    });
    thread::sleep(Duration::from_millis(3 * SETTLE_MS));
    wait_until("only report.txt to be left", || names(&sb.inbox()) == ["report.txt"]);
    assert_eq!(fs::read_to_string(&report).unwrap(), "version 2, saved during the upload");
}

#[test]
fn a_file_replaced_while_its_rule_runs_keeps_the_new_content() {
    let sb = Sandbox::new();
    let backup = sb.root.join("backup");
    let started = sb.root.join("started");
    let command = script(
        &sb,
        "slow",
        "echo started > \"$1\"\nsleep 1",
        "@echo started>\"%~1\"\n@ping -n 2 127.0.0.1 >nul",
        &[started.to_str().unwrap()],
    );
    let body = format!(
        "patterns = ['*.txt']\nactions = [{{ copy = {} }}, {{ run = {{ command = {command} }} }}]",
        q(&backup)
    );
    sb.write_config("", &rule("back up", &body));
    let d = sb.start();
    let report = sb.inbox().join("report.txt");

    fs::write(&report, "version 1").unwrap();
    wait_until("the program to start", || started.exists());
    let staged = sb.root.join("staged.txt");
    write(&staged, "version 2, replaced during the run");
    fs::rename(&staged, &report).unwrap();

    d.wait_for_log(" on report.txt");
    thread::sleep(Duration::from_millis(3 * SETTLE_MS));
    wait_until("only report.txt to be left", || names(&sb.inbox()) == ["report.txt"]);
    assert_eq!(fs::read_to_string(&report).unwrap(), "version 2, replaced during the run");
    assert_eq!(fs::read_to_string(backup.join("report.txt")).unwrap(), "version 1");
}

#[test]
fn a_rename_followed_by_a_slow_action_happens_once() {
    let sb = Sandbox::new();
    let command = script(&sb, "slow", "sleep 1", "@ping -n 2 127.0.0.1 >nul", &[]);
    let body = format!(
        "patterns = ['*.txt']\nactions = [{{ rename = 'x-{{name}}' }}, {{ run = {{ command = \
         {command} }} }}]"
    );
    sb.write_config("", &rule("prefix", &body));
    let d = sb.start();

    fs::write(sb.inbox().join("a.txt"), "text").unwrap();
    thread::sleep(Duration::from_secs(4));

    assert_eq!(names(&sb.inbox()), ["x-a.txt"], "{}", d.log());
    assert_eq!(fs::read_to_string(sb.inbox().join("x-a.txt")).unwrap(), "text");
    assert_eq!(d.log().matches("renamed ").count(), 1, "{}", d.log());
}

#[test]
fn a_slow_program_holds_up_only_the_file_it_works_on() {
    let sb = Sandbox::new();
    let release = sb.root.join("release");
    // Edits the renamed file in place, then waits for the test.
    let command = script(
        &sb,
        "slow",
        "echo more >> \"$1\"\nwhile [ ! -e \"$2\" ]; do sleep 0.1; done",
        "@echo more>>\"%~1\"\n:wait\n@if not exist \"%~2\" (ping -n 2 127.0.0.1 >nul & goto wait)",
        &["{path}", release.to_str().unwrap()],
    );
    let body = format!(
        "patterns = ['*.iso']\nactions = [{{ rename = 'big-{{name}}' }}, {{ run = {{ command = \
         {command} }} }}]"
    );
    let tables = rule("images", &body)
        + &rule("texts", &format!("patterns = ['*.txt']\ndestination = {}", q(&sb.docs())));
    sb.write_config("", &tables);
    let d = sb.start();

    fs::write(sb.inbox().join("a.iso"), "disc").unwrap();
    d.wait_for_log("renamed a.iso");
    fs::write(sb.inbox().join("note.txt"), "note").unwrap();

    assert_eq!(wait_for_file(&sb.docs().join("note.txt")), "note");
    assert!(!d.log().contains(" on big-a.iso"), "{}", d.log());
    write(&release, "");
    d.wait_for_log(" on big-a.iso");
    thread::sleep(Duration::from_millis(3 * SETTLE_MS));
    assert_eq!(names(&sb.inbox()), ["big-a.iso"], "{}", d.log());
    assert_eq!(d.log().matches("renamed ").count(), 1, "{}", d.log());
}

#[test]
fn a_new_file_with_the_name_of_a_moved_one_is_handled_too() {
    let sb = Sandbox::new();
    let archive = sb.root.join("archive");
    let started = sb.root.join("started");
    let command = script(
        &sb,
        "slow",
        "echo started > \"$1\"\nsleep 2",
        "@echo started>\"%~1\"\n@ping -n 3 127.0.0.1 >nul",
        &[started.to_str().unwrap()],
    );
    let body = format!(
        "patterns = ['*.txt']\nactions = [{{ move = {} }}, {{ run = {{ command = {command} }} }}]",
        q(&archive)
    );
    sb.write_config("", &rule("filed", &body));
    let _d = sb.start();

    fs::write(sb.inbox().join("doc.txt"), "first").unwrap();
    wait_until("the program to start", || started.exists());
    fs::write(sb.inbox().join("doc.txt"), "second").unwrap();

    let second = archive.join("doc (1).txt");
    assert_eq!(wait_for_file(&second), "second");
    assert_eq!(fs::read_to_string(archive.join("doc.txt")).unwrap(), "first");
    // The second run still has its work folder there.
    wait_until("the inbox to be empty", || names(&sb.inbox()).is_empty());
}

#[test]
fn delete_after_a_copy_onto_itself_keeps_the_file() {
    let sb = Sandbox::new();
    let keep = sb.inbox().join("keep");
    fs::create_dir_all(&keep).unwrap();
    let body = format!("patterns = ['*.txt']\nactions = [{{ copy = {} }}, 'delete']", q(&keep));
    sb.write_config("recursive = true", &rule("keep", &body));
    let _d = sb.start();

    fs::write(keep.join("a.txt"), "already there").unwrap();
    fs::write(sb.inbox().join("b.txt"), "dropped").unwrap();

    wait_until("b.txt to be moved into keep", || {
        !sb.inbox().join("b.txt").exists() && keep.join("b.txt").exists()
    });
    thread::sleep(Duration::from_millis(5 * SETTLE_MS));
    assert_eq!(names(&keep), ["a.txt", "b.txt"]);
    assert_eq!(names(&sb.inbox()), ["keep"]);
    assert_eq!(fs::read_to_string(keep.join("a.txt")).unwrap(), "already there");
    assert_eq!(fs::read_to_string(keep.join("b.txt")).unwrap(), "dropped");
}

#[test]
fn doubtful_rules_are_reported_but_do_not_stop_rocas() {
    // A warning is a sentence, unlike the rule's own line in the list.
    fn names_it(line: &str, what: &str) -> bool {
        line.contains(what) && line.split_whitespace().count() > 3
    }
    let sb = Sandbox::new();
    let other = sb.root.join("other");
    let to = |name: &str| format!("destination = {}", q(&other.join(name)));
    let tables = rule("inert", &format!("patterns = []\n{}", to("inert")))
        + &rule("texts", &format!("patterns = ['*.txt']\ndestination = {}", q(&sb.docs())))
        + &rule("twice", &format!("patterns = ['*.a']\n{}", to("a")))
        + &rule("twice", &format!("patterns = ['*.b']\n{}", to("b")))
        + &rule("noted", &format!("patterns = ['*.c']\ndescription = 'about it'\n{}", to("c")));
    sb.write_config("", &tables);
    let d = sb.start();

    fs::write(sb.inbox().join("n.txt"), "note").unwrap();

    assert_eq!(wait_for_file(&sb.docs().join("n.txt")), "note");
    assert_eq!(names(&sb.inbox()), Vec::<String>::new());
    assert_eq!(names(&other), Vec::<String>::new());
    let log = d.log();
    for what in ["inert", "twice", "description"] {
        assert!(
            log.lines()
                .any(|line| line.contains(" WARN ") && names_it(line, what)),
            "no warning about {what}: {log}"
        );
    }

    let output = finish(sb.rocas().arg("check"));

    let printed = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!output.status.success(), "{printed}");
    for what in ["inert", "twice", "description"] {
        assert!(
            printed
                .lines()
                .any(|line| names_it(line, what)),
            "nothing about {what}: {printed}"
        );
    }
}

#[test]
fn apply_leaves_subfolders_and_rocas_own_files_alone() {
    let sb = Sandbox::new();
    let folder = sb.root.join("folder");
    let sorted = sb.root.join("sorted");
    let config_file = folder.join("rocas.toml");
    let body = format!("patterns = ['*']\ndestination = {}", q(&sorted));
    let config = sb.config_text("", &rule("everything", &body));
    write(&config_file, &config);
    write(&folder.join("rocas.log"), "log\n");
    write(&folder.join("history"), "");
    write(&folder.join("a.txt"), "top");
    write(&folder.join("sub/b.txt"), "below");

    let stdout = stdout_of(
        sb.bare()
            .arg("--config")
            .arg(&config_file)
            .arg("apply")
            .arg(&folder),
    );

    assert_eq!(names(&sorted), ["a.txt"], "{stdout}");
    assert_eq!(fs::read_to_string(sorted.join("a.txt")).unwrap(), "top");
    assert_eq!(names(&folder), ["history", "rocas.log", "rocas.toml", "sub"]);
    assert_eq!(fs::read_to_string(&config_file).unwrap(), config);
    assert_eq!(fs::read_to_string(folder.join("rocas.log")).unwrap(), "log\n");
    assert_eq!(names(&folder.join("sub")), ["b.txt"]);
    assert_eq!(fs::read_to_string(folder.join("sub/b.txt")).unwrap(), "below");
}

#[test]
fn an_archive_inside_an_extracted_archive_is_not_extracted() {
    if !installed("tar", "--version") {
        return;
    }
    let sb = Sandbox::new();
    let staging = sb.root.join("staging");
    write(&staging.join("one.txt"), "first");
    for (archive, content) in [("inner.tar.gz", "one.txt"), ("outer.tar.gz", "inner.tar.gz")] {
        // Relative names: some tars read `C:\...` as a remote host.
        let packed = Command::new("tar")
            .args(["-czf", archive, content])
            .current_dir(&staging)
            .status()
            .unwrap();
        assert!(packed.success());
    }
    let inner = fs::read(staging.join("inner.tar.gz")).unwrap();
    let tables = rule("unpack", "patterns = ['*.tar.gz']\nactions = [{ extract = {} }]");
    sb.write_config("recursive = true", &tables);
    let d = sb.start();

    fs::rename(staging.join("outer.tar.gz"), sb.inbox().join("outer.tar.gz")).unwrap();

    let outer = sb.inbox().join("outer");
    wait_until("the outer archive to be unpacked", || outer.join("inner.tar.gz").exists());
    thread::sleep(Duration::from_millis(8 * SETTLE_MS));
    assert_eq!(names(&outer), ["inner.tar.gz"], "{}", d.log());
    assert_eq!(fs::read(outer.join("inner.tar.gz")).unwrap(), inner);
    assert_eq!(names(&sb.inbox()), ["outer", "outer.tar.gz"]);
}

#[test]
fn a_missing_config_help_and_unknown_commands_are_answered() {
    let sb = Sandbox::new();

    let check = finish(
        sb.bare()
            .args(["check", "--config"])
            .arg(sb.root.join("missing.toml")),
    );
    let printed = format!(
        "{}{}",
        String::from_utf8_lossy(&check.stdout),
        String::from_utf8_lossy(&check.stderr)
    );
    assert!(!check.status.success(), "{printed}");
    assert!(printed.contains("missing.toml"), "{printed}");

    let help = stdout_of(sb.bare().arg("help"));
    assert!(help.contains("--config"), "{help}");

    let unknown = finish(sb.bare().arg("frobnicate"));
    let stderr = String::from_utf8_lossy(&unknown.stderr);
    assert!(!unknown.status.success(), "{stderr}");
    assert!(stderr.contains("frobnicate"), "{stderr}");
    assert!(stderr.contains("--help"), "{stderr}");
}

#[test]
fn a_backslash_path_in_double_quotes_points_to_single_quotes() {
    let sb = Sandbox::new();
    let body = "patterns = ['*.mp4']\ndestination = \"C:\\Users\\me\\Videos\"";
    sb.write_config("", &rule("videos", body));

    let output = finish(sb.rocas().arg("check"));

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains("single quote"), "{stderr}");
}

#[test]
fn a_file_taken_while_still_growing_is_not_deleted() {
    const CHUNKS: usize = 30;
    const CHUNK: &[u8] = b"one more line of the recording\n";
    let sb = Sandbox::new();
    let out = sb.root.join("out.log");
    let command = script(
        &sb,
        "upload",
        "cp \"$1\" \"$2\"",
        "@copy /y \"%~1\" \"%~2\" >nul",
        &["{path}", out.to_str().unwrap()],
    );
    let body = format!(
        "patterns = ['*.log']\nactions = [{{ run = {{ command = {command} }} }}, 'delete']"
    );
    sb.write_config("max_wait_secs = 1", &rule("upload", &body));
    let d = sb.start();
    let path = sb.inbox().join("live.log");

    let mut file = File::create(&path).unwrap();
    let mut uploaded_while_growing = false;
    for _ in 0..CHUNKS {
        file.write_all(CHUNK).unwrap();
        thread::sleep(Duration::from_millis(100));
        assert!(path.exists(), "removed while still growing: {}", d.log());
        uploaded_while_growing |= out.exists();
    }

    assert!(uploaded_while_growing, "the rule did not run: {}", d.log());
    assert_eq!(
        names(&sb.inbox())
            .last()
            .map(String::as_str),
        Some("live.log")
    );
    assert_eq!(fs::read(&path).unwrap(), CHUNK.repeat(CHUNKS));
}
