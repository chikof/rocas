//! Direct downloads with curl.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{fs, io};

use rocas_system::paths;
use rocas_system::process::{self, RunError};

use super::name::response_name;
use super::scratch::{Scratch, keep};
use crate::action::{Context, Failure};
use crate::settings::ToolsConfig;

pub(super) fn curl(url: &str, into: &Path, cx: &Context<'_>) -> Result<PathBuf, Failure> {
    let body = Scratch::new(into, "part");
    let headers = Scratch::new(into, "headers");
    let max = cx.download.max_size.0;
    let mut command = Command::new(curl_program(cx.tools));
    command
        // `--disable` only works as the first argument.
        .args(["--disable", "--fail", "--location", "--globoff"])
        .args(["--proto", "=http,https", "--proto-redir", "=http,https"])
        .args(["--max-redirs", "10", "--connect-timeout", "20"])
        .args(["--speed-limit", "1", "--speed-time", "60", "--silent", "--show-error"])
        .args(["--write-out", "%{url_effective}", "--max-filesize"])
        .arg(max.to_string())
        .arg("--dump-header")
        .arg(&headers.0)
        .arg("--output")
        .arg(&body.0)
        .arg("--")
        .arg(url);
    let output = process::run(&mut command, cx.tools.timeout(), cx.cancel).map_err(curl_failure)?;
    // Old curl writes no file at all for an empty body.
    let size = match fs::metadata(&body.0) {
        Ok(metadata) => metadata.len(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
        Err(error) => return Err(error.into()),
    };
    if size == 0 {
        return Err(Failure::Failed("the server sent an empty file".into()));
    }
    // Old curl lets a response without a length grow past `--max-filesize`.
    if size > max {
        return Err(Failure::Failed("the file is larger than download.max_size".into()));
    }
    let dump = fs::read(&headers.0)?;
    let name = response_name(&String::from_utf8_lossy(&dump), output.stdout.trim())
        .map_err(|why| Failure::Failed(why.into()))?;
    keep(&body.0, into, OsStr::new(&name))
}

pub(super) fn curl_program(tools: &ToolsConfig) -> PathBuf {
    tools
        .curl
        .as_deref()
        .map_or_else(|| process::system_tool("curl"), paths::expand_home)
}

fn curl_failure(error: RunError) -> Failure {
    match error {
        RunError::Exit { stderr, .. } => {
            let line = stderr
                .lines()
                .map(str::trim)
                .rfind(|line| !line.is_empty())
                .unwrap_or("curl failed without a message");
            let hint = if line.starts_with("curl: (63)") { " (download.max_size)" } else { "" };
            Failure::Failed(format!("{line}{hint}"))
        },
        RunError::Missing { program } => {
            Failure::Failed(format!("'{program}' is not installed; install curl or set tools.curl"))
        },
        other => other.into(),
    }
}
