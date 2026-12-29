//! The settings window, asked the way its page asks.

mod common;

use std::fmt::Write as _;
use std::fs;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpStream;
use std::process::{Child, Stdio};

use common::{Sandbox, finish, wait_for_file, wait_until, write};

struct Window {
    child: Child,
    host: String,
    token: String,
}

impl Window {
    fn open(sandbox: &Sandbox) -> Self {
        let mut child = sandbox
            .rocas()
            .arg("settings")
            .env("ROCAS_NO_BROWSER", "1")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.as_mut().unwrap())
            .read_line(&mut line)
            .unwrap();
        let (host, token) = line
            .trim()
            .strip_prefix("Settings: http://")
            .and_then(|url| url.split_once("/#"))
            .unwrap_or_else(|| panic!("no address in {line:?}"));
        Self {
            host: host.into(),
            token: token.into(),
            child,
        }
    }

    /// The whole answer to `method path`, with these headers and this body.
    fn raw(&self, start: &str, headers: &[(&str, &str)], body: &str) -> String {
        let mut stream = TcpStream::connect(&self.host).unwrap();
        let mut head = format!("{start} HTTP/1.1\r\nContent-Length: {}\r\n", body.len());
        for (name, value) in headers {
            let _ = write!(head, "{name}: {value}\r\n");
        }
        // Refused ones are not read to their end.
        let _ = stream.write_all(format!("{head}\r\n{body}").as_bytes());
        let mut answer = String::new();
        // A refused body may end in a reset; what came before counts.
        let _ = stream.read_to_string(&mut answer);
        answer
    }

    fn ask(&self, start: &str, body: &str) -> String {
        self.raw(start, &[("Host", &self.host), ("X-Rocas-Token", &self.token)], body)
    }

    fn version(&self) -> String {
        let state = self.ask("GET /state", "");
        let (_, rest) = state
            .split_once("\"version\":\"")
            .unwrap_or_else(|| panic!("{state}"));
        rest[..16].to_owned()
    }

    fn save(&self, rest: &str) -> String {
        self.ask("POST /save", &format!("{{\"version\":\"{}\",{rest}}}", self.version()))
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn only_the_window_that_knows_the_secret_gets_in() {
    let sandbox = Sandbox::new();
    sandbox.configure("", &[]);
    let window = Window::open(&sandbox);
    let host = ("Host", window.host.as_str());
    let token = ("X-Rocas-Token", window.token.as_str());

    let page = window.raw("GET /", &[host], "");
    assert!(page.starts_with("HTTP/1.1 200") && page.contains("Rocas settings"));
    assert!(!page.contains(&window.token));
    for (start, headers) in [
        ("GET /state", vec![host]),
        ("POST /save", vec![host]),
        ("GET /state", vec![host, ("X-Rocas-Token", "0123456789abcdef0123456789abcdef")]),
        // A web page that has its own name point to this address.
        ("GET /state", vec![("Host", "evil.example"), token]),
        ("GET /state", vec![token]),
    ] {
        let answer = window.raw(start, &headers, "");
        assert!(answer.starts_with("HTTP/1.1 403"), "{start} {headers:?}: {answer}");
    }
    assert!(
        window
            .ask("GET /state", "")
            .starts_with("HTTP/1.1 200")
    );
}

#[test]
fn what_is_saved_works_at_once_and_keeps_comments() {
    let sandbox = Sandbox::new();
    write(&sandbox.config_file(), &format!("# mine\n{}", sandbox.config_text("", "")));
    let daemon = sandbox.start();
    let window = Window::open(&sandbox);
    assert!(
        window
            .ask("GET /state", "")
            .contains("\"running\":true")
    );

    let docs = sandbox
        .docs()
        .display()
        .to_string()
        .replace('\\', "\\\\");
    let rule = |more: &str| {
        format!("{{\"name\":\"PDFs\",\"patterns\":[\"*.pdf\"],\"destination\":\"{docs}\"{more}}}")
    };
    let answer = window.save(&format!("\"rules\":[{{\"from\":null,\"rule\":{}}}]", rule("")));
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    let text = fs::read_to_string(sandbox.config_file()).unwrap();
    assert!(text.starts_with("# mine\n") && text.contains("[[rules]]\nname = \"PDFs\""), "{text}");
    daemon.wait_for_log("Config reloaded: 1 rule(s)");
    write(&sandbox.inbox().join("a.pdf"), "a");
    assert_eq!(wait_for_file(&sandbox.docs().join("a.pdf")), "a");

    let off = rule(",\"enabled\":false");
    let answer = window.save(&format!("\"rules\":[{{\"from\":0,\"rule\":{off}}}]"));
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    daemon.wait_for_log("Config reloaded: 0 rule(s)");
    daemon.stop();
}

#[test]
fn a_save_that_would_do_harm_writes_nothing() {
    let sandbox = Sandbox::new();
    sandbox.configure("", &[]);
    let window = Window::open(&sandbox);
    let before = fs::read_to_string(sandbox.config_file()).unwrap();

    let answer = window.save("\"rules\":[{\"from\":null,\"rule\":{\"name\":\"idle\"}}]");
    assert!(answer.starts_with("HTTP/1.1 400") && answer.contains("does nothing"), "{answer}");
    let answer = window.save("\"sections\":{\"watcher\":{\"settle_ms\":\"soon\"}}");
    assert!(answer.starts_with("HTTP/1.1 400"), "{answer}");
    assert_eq!(fs::read_to_string(sandbox.config_file()).unwrap(), before);

    // Somebody edits the file while the window is open.
    let version = window.version();
    let edited = format!("{before}\n# by hand\n");
    write(&sandbox.config_file(), &edited);
    let body = format!("{{\"version\":\"{version}\",\"sections\":{{\"misc\":{{\"workers\":2}}}}}}");
    let answer = window.ask("POST /save", &body);
    assert!(answer.starts_with("HTTP/1.1 409"), "{answer}");
    assert_eq!(fs::read_to_string(sandbox.config_file()).unwrap(), edited);
}

#[test]
fn it_starts_without_a_config_file_and_ends_with_its_page() {
    let sandbox = Sandbox::new();
    let mut window = Window::open(&sandbox);
    let state = window.ask("GET /state", "");
    assert!(state.contains("\"presets\"") && state.contains("\"file\":{}"), "{state}");
    let answer = window.save("\"sections\":{\"misc\":{\"check_for_updates\":false}}");
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert_eq!(
        fs::read_to_string(sandbox.config_file()).unwrap(),
        "[misc]\ncheck_for_updates = false\n"
    );

    window.ask("POST /bye", "{}");
    wait_until("the window process to end", || {
        window
            .child
            .try_wait()
            .unwrap()
            .is_some()
    });
}

#[test]
fn quit_ends_the_running_rocas() {
    let sandbox = Sandbox::new();
    sandbox.configure("", &[]);
    let mut daemon = sandbox.start();
    let output = finish(sandbox.rocas().arg("quit"));
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "rocas stopped");
    wait_until("the daemon to end", || !daemon.is_running());
    daemon.wait_for_log("Stopping rocas");
    // Nobody left to stop is fine, and so is a config file with a mistake.
    write(&sandbox.config_file(), "nonsense");
    let output = finish(sandbox.rocas().arg("quit"));
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}
