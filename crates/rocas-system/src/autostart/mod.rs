//! Starting rocas when the user logs in: a systemd user service on Linux, a
//! launch agent on macOS, a `Run` value on Windows. Same places as 2.x, so its
//! entries are found and replaced.

use std::ffi::OsString;
use std::path::{self, Path};
use std::{env, io};

use crate::paths;

#[cfg(all(unix, not(target_os = "macos")))]
#[path = "linux.rs"]
mod os;

#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod os;

#[cfg(windows)]
#[path = "windows.rs"]
mod os;

/// The name of the entry on every OS.
const NAME: &str = "Rocas";

/// Whether logging in starts this executable, by the entry of this version or
/// of 2.x. An entry pointing at another or badly quoted path counts as off, so
/// turning it on repairs it.
pub fn is_enabled() -> io::Result<bool> {
    os::is_enabled(&text_command()?)
}

/// Starts rocas on login from now on. Overwrites an older entry.
pub fn enable() -> io::Result<()> {
    os::enable(&text_command()?)
}

/// Stops starting rocas on login. Fine when it was off.
pub fn disable() -> io::Result<()> {
    os::disable()
}

/// The command that starts this rocas again: the executable, then its
/// arguments. `--config` is always there, which tells a start at login from a
/// double-click.
pub fn command_line() -> io::Result<Vec<OsString>> {
    Ok(vec![
        env::current_exe()?.into_os_string(),
        "--config".into(),
        // A login session does not start in the directory of this one.
        path::absolute(paths::config_file())?.into_os_string(),
    ])
}

/// [`command_line`] as text, which is all that the entries can hold.
fn text_command() -> io::Result<Vec<String>> {
    command_line()?
        .into_iter()
        .map(|part| {
            part.into_string().map_err(|part| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "cannot start at login: the path {} is not valid Unicode; rename it",
                        Path::new(&part).display()
                    ),
                )
            })
        })
        .collect()
}

#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn unit_file(command: &[String]) -> String {
    let exec = command
        .iter()
        .map(|part| {
            let escaped = part
                .replace('\\', "\\\\")
                .replace('"', "\\\"")
                .replace('%', "%%");
            format!("\"{escaped}\"")
        })
        .collect::<Vec<_>>()
        .join(" ");
    // The `:` keeps systemd from reading `$` in a path as a variable.
    format!(
        "[Unit]\nDescription={NAME}\nAfter=default.target\n\n[Service]\nType=simple\nExecStart=:\
         {exec}\nRestart=on-failure\nRestartSec=10\n\n[Install]\nWantedBy=default.target\n"
    )
}

#[cfg(any(target_os = "macos", test))]
fn plist(command: &[String]) -> String {
    let mut arguments = String::new();
    for part in command {
        let escaped = part
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        arguments.extend(["    <string>", &escaped, "</string>\n"]);
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n  \
         <key>Label</key>\n  \
         <string>{NAME}</string>\n  \
         <key>ProgramArguments</key>\n  \
         <array>\n\
         {arguments}  \
         </array>\n  \
         <key>RunAtLoad</key>\n  \
         <true/>\n\
         </dict>\n\
         </plist>\n"
    )
}

/// Every part in quotes, which no Windows path can contain itself.
#[cfg(any(not(target_os = "macos"), test))]
fn quoted(command: &[String]) -> String {
    format!("\"{}\"", command.join("\" \""))
}

/// The `Run` value for `command`. Windows silently skips a longer one.
#[cfg(any(windows, test))]
fn run_value(command: &[String]) -> io::Result<String> {
    const LIMIT: usize = 260;
    let value = quoted(command);
    let length = value.encode_utf16().count();
    if length > LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "cannot start at login: the command is {length} characters long and Windows runs \
                 at most {LIMIT}; move rocas or its config file to a shorter path. The command: \
                 {value}"
            ),
        ));
    }
    Ok(value)
}

/// The `Run` value 2.x wrote for `exe`: unquoted, then a space. `None` for a
/// path with a space, where that never started rocas.
#[cfg(any(windows, test))]
fn run_value_2x(exe: &str) -> Option<String> {
    (!exe.contains(' ')).then(|| format!("{exe} "))
}

/// The systemd unit 2.x wrote for `exe`.
#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn unit_file_2x(exe: &str) -> String {
    format!(
        "[Unit]\nDescription={NAME}\nAfter=default.target\n\n[Service]\nType=simple\nExecStart=\
         {exe}\nRestart=on-failure\nRestartSec=10\n\n[Install]\nWantedBy=default.target"
    )
}

/// The launch agent 2.x wrote for `exe`.
#[cfg(any(target_os = "macos", test))]
fn plist_2x(exe: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n  \
         <dict>\n  \
         <key>Label</key>\n  \
         <string>{NAME}</string>\n  \
         <key>AssociatedBundleIdentifiers</key>\n  \
         <array></array>\n  \
         <key>ProgramArguments</key>\n  \
         <array><string>{exe}</string></array>\n  \
         <key>RunAtLoad</key>\n  \
         <true/>\n  \
         </dict>\n\
         </plist>"
    )
}

#[cfg(unix)]
fn home() -> io::Result<std::path::PathBuf> {
    dirs::home_dir().ok_or_else(|| {
        io::Error::new(io::ErrorKind::NotFound, "cannot find the home directory; set HOME")
    })
}

/// Whether the file at `path` holds exactly one of `texts`.
#[cfg(unix)]
fn holds(path: &Path, texts: [&str; 2]) -> io::Result<bool> {
    match std::fs::read(path) {
        Ok(content) => Ok(texts
            .iter()
            .any(|text| content == text.as_bytes())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(parts: &[&str]) -> Vec<String> {
        parts
            .iter()
            .map(|&part| part.to_owned())
            .collect()
    }

    #[test]
    fn unit_file_quotes_and_escapes_the_command() {
        let unit = unit_file(&command(&[
            r#"/opt/my apps/100% "real"/rocas"#,
            "--config",
            r"/home/a/$x\y.toml",
        ]));
        assert_eq!(
            unit,
            r#"[Unit]
Description=Rocas
After=default.target

[Service]
Type=simple
ExecStart=:"/opt/my apps/100%% \"real\"/rocas" "--config" "/home/a/$x\\y.toml"
Restart=on-failure
RestartSec=10

[Install]
WantedBy=default.target
"#
        );
    }

    #[test]
    fn plist_escapes_xml_in_the_path() {
        let plist = plist(&command(&["/Users/a/R&D <new>/rocas"]));
        assert!(plist.contains(
            "  <array>\n    <string>/Users/a/R&amp;D &lt;new&gt;/rocas</string>\n  </array>\n"
        ));
        assert!(plist.contains("  <string>Rocas</string>\n"));
        assert!(plist.contains("  <key>RunAtLoad</key>\n  <true/>\n"));
    }

    #[test]
    fn registry_value_quotes_every_part() {
        assert_eq!(
            quoted(&command(&[r"C:\Program Files\rocas\rocas.exe"])),
            r#""C:\Program Files\rocas\rocas.exe""#
        );
        assert_eq!(
            quoted(&command(&[r"C:\rocas.exe", "--config", r"D:\my files\rocas.toml"])),
            r#""C:\rocas.exe" "--config" "D:\my files\rocas.toml""#
        );
    }

    #[test]
    fn the_command_names_the_config_file() {
        let command = command_line().expect("the test knows its own path");
        assert_eq!(command.len(), 3);
        assert_eq!(command[1], "--config");
        assert!(Path::new(&command[2]).is_absolute(), "{command:?}");
        assert!(Path::new(&command[2]).ends_with("rocas.toml"), "{command:?}");
    }

    #[test]
    fn a_run_value_over_260_characters_is_refused() {
        // The two quotes count.
        let fits = "a".repeat(258);
        assert_eq!(
            run_value(&command(&[&fits]))
                .expect("260 characters")
                .len(),
            260
        );
        let error = run_value(&command(&[&"a".repeat(259)])).expect_err("261 characters");
        let text = error.to_string();
        assert!(text.contains("261 characters") && text.contains("at most 260"), "{text}");
    }

    #[test]
    fn the_2x_run_value_counts_unless_its_path_has_a_space() {
        assert_eq!(run_value_2x(r"C:\tools\rocas.exe").as_deref(), Some("C:\\tools\\rocas.exe "));
        assert_eq!(run_value_2x(r"C:\Program Files\rocas\rocas.exe"), None);
    }

    #[test]
    fn the_2x_unit_is_recognised() {
        for exe in ["/usr/bin/rocas", "/home/a/my apps/rocas"] {
            let written = format!(
                "[Unit]\nDescription=Rocas\nAfter=default.target\n\n[Service]\nType=simple\n\
                 ExecStart={exe}\nRestart=on-failure\nRestartSec=10\n\n[Install]\n\
                 WantedBy=default.target"
            );
            assert_eq!(unit_file_2x(exe), written);
        }
    }

    #[test]
    fn the_2x_launch_agent_is_recognised() {
        for exe in ["/usr/local/bin/rocas", "/Users/a/my apps/rocas"] {
            let written = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
                 <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
                 \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
                 <plist version=\"1.0\">\n  <dict>\n  <key>Label</key>\n  \
                 <string>Rocas</string>\n  \
                 <key>AssociatedBundleIdentifiers</key>\n  <array></array>\n  \
                 <key>ProgramArguments</key>\n  <array><string>{exe}</string></array>\n  \
                 <key>RunAtLoad</key>\n  <true/>\n  </dict>\n</plist>"
            );
            assert_eq!(plist_2x(exe), written);
        }
    }
}
