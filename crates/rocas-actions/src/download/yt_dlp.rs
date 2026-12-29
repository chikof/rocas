//! Downloads with yt-dlp: its arguments, its errors and the files it leaves.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{fs, io};

use rocas_system::paths;
use rocas_system::process::{self, RunError};

use super::scratch::{Scratch, keep};
use crate::action::{Context, Failure};
use crate::settings::DownloadConfig;

fn yt_dlp_args(
    url: &str,
    audio_only: bool,
    into: &Path,
    ffmpeg: &Path,
    download: &DownloadConfig,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = Vec::new();
    let mut add = |more: &[&str]| args.extend(more.iter().map(OsString::from));
    add(&["--ignore-config", "--no-playlist", "--no-progress", "--no-warnings", "--no-mtime"]);
    add(&["--windows-filenames", "--use-extractors", "default,-generic"]);
    add(&["--socket-timeout", "20", "--max-filesize", &download.max_size.0.to_string()]);
    add(&["-P", "temp:.rocas-tmp", "-o", "%(title).120B [%(id)s].%(ext)s"]);
    if audio_only {
        add(&["-f", "ba/b", "-x"]);
    } else {
        let sort = format!("res:{},vcodec:h264,acodec:aac", download.max_height);
        add(&["-S", &sort, "--merge-output-format", "mp4"]);
    }
    args.extend(["-P".into(), into.into()]);
    // A bare name is on PATH, where yt-dlp finds it by itself.
    if ffmpeg.components().count() > 1 {
        args.extend(["--ffmpeg-location".into(), paths::expand_home(ffmpeg).into()]);
    }
    args.extend(download.args.iter().map(OsString::from));
    args.extend(["--".into(), url.into()]);
    args
}

/// The line of yt-dlp's output that says what went wrong.
fn reason<'a>(stderr: &'a str, stdout: &'a str) -> &'a str {
    let lines = || {
        stderr
            .lines()
            .rev()
            .chain(stdout.lines().rev())
            .map(str::trim)
    };
    lines()
        .find_map(|line| line.strip_prefix("ERROR: "))
        .or_else(|| lines().find(|line| line.contains("max-filesize")))
        .or_else(|| lines().find(|line| !line.is_empty()))
        .unwrap_or("it gave no reason")
}

/// The files yt-dlp completed in `folder`, without hidden and partial ones.
fn finished(folder: &Path) -> io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let partial = [".part", ".ytdl", ".temp"]
            .iter()
            .any(|end| name.ends_with(end));
        if entry.file_type()?.is_file() && !name.starts_with('.') && !partial {
            files.push(entry.path());
        }
    }
    files.sort();
    Ok(files)
}

/// `Ok(Err(why))` means yt-dlp is not the tool for this link, so curl may
/// still get it.
pub(super) fn yt_dlp(
    url: &str,
    audio_only: bool,
    into: &Path,
    cx: &Context<'_>,
) -> Result<Result<Vec<PathBuf>, String>, Failure> {
    // Its own folder: `into` may hold the user's files.
    let folder = Scratch::new(into, "yt-dlp");
    fs::create_dir(&folder.0)?;
    let mut command = Command::new(paths::expand_home(&cx.tools.yt_dlp));
    command.args(yt_dlp_args(url, audio_only, &folder.0, &cx.tools.ffmpeg, cx.download));
    let output = match process::run(&mut command, cx.tools.timeout(), cx.cancel) {
        Ok(output) => output,
        Err(RunError::Missing { program }) => {
            return Ok(Err(format!(
                "yt-dlp: '{program}' is not installed; install it or set tools.yt_dlp"
            )));
        },
        Err(RunError::Exit { stderr, .. }) => {
            let why = format!("yt-dlp: {}", reason(&stderr, ""));
            return if stderr.contains("Unsupported URL") || stderr.contains("No suitable extractor")
            {
                Ok(Err(why))
            } else {
                Err(Failure::Failed(why))
            };
        },
        Err(other) => return Err(other.into()),
    };
    let mut files = Vec::new();
    for file in finished(&folder.0)? {
        if let Some(name) = file.file_name() {
            files.push(keep(&file, into, name)?);
        }
    }
    if files.is_empty() {
        // A file over the limit is skipped with exit code 0.
        let why = reason(&output.stderr, &output.stdout);
        let hint = if why.contains("max-filesize") { " (download.max_size)" } else { "" };
        return Err(Failure::Failed(format!("yt-dlp saved no file: {why}{hint}")));
    }
    Ok(Ok(files))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::size::ByteSize;

    #[test]
    fn yt_dlp_arguments() {
        let download = DownloadConfig {
            max_size: ByteSize(5000),
            max_height: 720,
            args: vec!["--cookies-from-browser=firefox".into()],
            ..DownloadConfig::default()
        };
        let common = [
            "--ignore-config",
            "--no-playlist",
            "--no-progress",
            "--no-warnings",
            "--no-mtime",
            "--windows-filenames",
            "--use-extractors",
            "default,-generic",
            "--socket-timeout",
            "20",
            "--max-filesize",
            "5000",
            "-P",
            "temp:.rocas-tmp",
            "-o",
            "%(title).120B [%(id)s].%(ext)s",
        ];
        let args = |audio, ffmpeg: &str| {
            yt_dlp_args("https://a.example", audio, Path::new("out"), Path::new(ffmpeg), &download)
        };

        let video = [
            "-S",
            "res:720,vcodec:h264,acodec:aac",
            "--merge-output-format",
            "mp4",
            "-P",
            "out",
            "--cookies-from-browser=firefox",
            "--",
            "https://a.example",
        ];
        let expected = |tail: &[&str]| -> Vec<OsString> {
            common
                .iter()
                .chain(tail)
                .map(OsString::from)
                .collect()
        };
        assert_eq!(args(false, "ffmpeg"), expected(&video));
        let sound = [
            "-f",
            "ba/b",
            "-x",
            "-P",
            "out",
            "--ffmpeg-location",
            "tools/ffmpeg",
            "--cookies-from-browser=firefox",
            "--",
            "https://a.example",
        ];
        assert_eq!(args(true, "tools/ffmpeg"), expected(&sound));
    }
}
