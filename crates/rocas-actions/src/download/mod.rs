//! `download` and `rocas get`: fetches links with curl or yt-dlp.

mod curl;
mod links;
mod name;
mod scratch;
#[cfg(test)]
mod testing;
mod url;
mod yt_dlp;

use std::path::{Path, PathBuf};
use std::{fmt, fs};

use rocas_system::{paths, process};

use self::curl::{curl, curl_program};
use self::links::read_links;
use self::scratch::keep;
use self::url::{check_url, is_direct};
use self::yt_dlp::yt_dlp;
use crate::action::{Action, Context, Done, Failure, Item};
use crate::convert::{Convert, ConvertConfig};
use crate::kind::Kind;
use crate::options::Original;
use crate::settings::ToolsConfig;
use crate::template::Template;
use crate::work::Work;

/// How a link is fetched.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, forgeconf::Config)]
#[config(rename_all = "kebab-case")]
pub enum Via {
    /// A direct link to a file with curl, anything else with yt-dlp.
    #[default]
    Auto,
    Curl,
    YtDlp,
}

/// `download`: fetches the links inside a .url, .webloc, .desktop or text
/// file.
#[derive(Debug, Clone, PartialEq, forgeconf::Config)]
#[config(deny_unknown_fields)]
pub struct FetchConfig {
    /// Folder for the downloads; `download.folder` when unset
    pub to: Option<String>,
    #[config(default)]
    pub via: Via,
    /// Only fetch the sound of a video
    #[config(default = false)]
    pub audio_only: bool,
    #[config(default)]
    pub original: Original,
}

impl From<String> for FetchConfig {
    fn from(to: String) -> Self {
        Self {
            to: Some(to),
            via: Via::default(),
            audio_only: false,
            original: Original::default(),
        }
    }
}

#[derive(Debug)]
pub struct Fetch {
    to: Option<Template>,
    via: Via,
    audio_only: bool,
    original: Original,
}

impl Fetch {
    pub fn compile(config: &FetchConfig) -> Result<Self, String> {
        let to = config
            .to
            .as_deref()
            .map(Template::parse)
            .transpose()
            .map_err(|error| format!("download `to`: {error}"))?;
        Ok(Self {
            to,
            via: config.via,
            audio_only: config.audio_only,
            original: config.original,
        })
    }
}

impl Action for Fetch {
    fn run(&self, item: &Item, work: &Work, cx: &Context<'_>) -> Result<Done, Failure> {
        let source = item
            .path
            .file_name()
            .unwrap_or(item.path.as_os_str())
            .to_string_lossy();
        let links = read_links(&item.path)?;
        let home = match &self.to {
            Some(to) => to.render_path(&item.facts()?),
            None => item.home.join(cx.download.folder()),
        };

        let mut files = Vec::new();
        let mut failures = Vec::new();
        for link in &links {
            let step = work.step()?;
            match fetch(link, self.via, self.audio_only, &step, cx) {
                Ok(paths) => files.extend(
                    paths
                        .into_iter()
                        .map(|path| Item { path, home: home.clone() }),
                ),
                Err(Failure::Cancelled) => return Err(Failure::Cancelled),
                Err(failure) => failures.push(format!("'{}': {failure}", link.escape_debug())),
            }
        }
        if files.is_empty() {
            return Err(Failure::Failed(format!(
                "cannot download from '{source}': {}",
                failures.join("; ")
            )));
        }
        for failure in &failures {
            log::warn!("{source}: {failure}");
        }
        // Trashing or deleting the link file now would lose the links that
        // failed.
        let original = if failures.is_empty() { self.original } else { Original::Keep };
        if original != self.original {
            log::warn!("Keeping '{source}', as not every link in it could be downloaded");
        }
        let note = format!("downloaded {} file(s) from {source}", files.len());
        Ok(Done {
            files,
            left: Vec::new(),
            original: Some(original),
            incomplete: false,
            note,
        })
    }

    fn missing_programs(&self, tools: &ToolsConfig) -> Vec<String> {
        let mut needed = Vec::new();
        if self.via != Via::YtDlp {
            needed.push(("curl", curl_program(tools), "tools.curl"));
        }
        if self.via != Via::Curl {
            needed.push(("yt-dlp", paths::expand_home(&tools.yt_dlp), "tools.yt_dlp"));
        }
        if self.audio_only {
            needed.push(("ffmpeg", tools.ffmpeg.clone(), "tools.ffmpeg"));
            needed.push(("ffprobe", tools.ffprobe.clone(), "tools.ffprobe"));
        }
        needed
            .into_iter()
            .filter(|(_, program, _)| process::find(program).is_none())
            .map(|(name, program, key)| {
                format!(
                    "download needs {name}, but '{}' was not found; install it or set {key}",
                    program.display()
                )
            })
            .collect()
    }
}

impl fmt::Display for Fetch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.audio_only { "download the sound" } else { "download" })?;
        match &self.to {
            Some(to) => write!(f, " to {}", to.as_str()),
            None => Ok(()),
        }
    }
}

/// Downloads `url` into the existing folder `into` and returns the finished
/// files (yt-dlp may produce several). Used by the action and by `rocas get`.
pub fn fetch(
    url: &str,
    via: Via,
    audio_only: bool,
    into: &std::path::Path,
    cx: &Context<'_>,
) -> Result<Vec<std::path::PathBuf>, Failure> {
    check_url(url).map_err(|why| Failure::Failed(format!("'{}' {why}", url.escape_debug())))?;
    let file = match via {
        Via::YtDlp => return yt_dlp(url, audio_only, into, cx)?.map_err(Failure::Failed),
        Via::Auto if !is_direct(url) => match yt_dlp(url, audio_only, into, cx)? {
            Ok(files) => return Ok(files),
            Err(why) => curl(url, into, cx).map_err(|failure| match failure {
                Failure::Cancelled => failure,
                other => Failure::Failed(format!("{why}; curl could not fetch it either: {other}")),
            })?,
        },
        Via::Auto | Via::Curl => curl(url, into, cx)?,
    };
    if audio_only && Kind::Video.contains(&file) {
        return sound_of(&file, into, cx).map(|sound| vec![sound]);
    }
    Ok(vec![file])
}

/// Replaces a downloaded video with its sound, which is all that was asked for;
/// yt-dlp does that by itself.
fn sound_of(video: &Path, into: &Path, cx: &Context<'_>) -> Result<PathBuf, Failure> {
    let convert =
        Convert::compile(&ConvertConfig::from("m4a".to_owned())).map_err(Failure::Failed)?;
    let work = Work::new(into);
    let item = Item {
        path: video.to_path_buf(),
        home: into.to_path_buf(),
    };
    let done = convert
        .run(&item, &work, cx)
        .map_err(|failure| match failure {
            Failure::Cancelled => failure,
            other => Failure::Failed(format!(
                "only the sound was asked for, but it cannot be taken out of the video: {other}"
            )),
        })?;
    let sound = &done
        .files
        .first()
        .expect("a video made into m4a is a new file")
        .path;
    let name = sound
        .file_name()
        .expect("convert names its result");
    let kept = keep(sound, into, name)?;
    fs::remove_file(video)?;
    Ok(kept)
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::net::TcpListener;
    use std::process::Command;
    use std::thread;

    use rocas_system::process::Cancel;

    use super::testing::Dir;
    use super::*;
    use crate::settings::DownloadConfig;
    use crate::size::ByteSize;

    #[test]
    fn a_refused_link_runs_no_program() {
        let dir = Dir::new();
        let tools = ToolsConfig::default();
        let download = DownloadConfig::default();
        let cancel = Cancel::default();
        let cx = Context {
            tools: &tools,
            download: &download,
            cancel: &cancel,
            placing: &|_| {},
        };

        let error = fetch("-o", Via::Curl, false, &dir.0, &cx).unwrap_err();

        assert_eq!(error.to_string(), "'-o' is not an http or https link");
        assert_eq!(dir.names(), Vec::<String>::new());
    }

    /// Answers every request by its path, on a thread that ends with the test
    /// run. `clip` is what `/clip.mp4` holds.
    fn serve(clip: Vec<u8>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut reader = BufReader::new(&stream);
                let mut request = String::new();
                if reader.read_line(&mut request).is_err() {
                    continue;
                }
                let mut line = String::new();
                while reader
                    .read_line(&mut line)
                    .is_ok_and(|n| n > 2)
                {
                    line.clear();
                }
                let response: &[u8] = match request.split(' ').nth(1) {
                    Some("/clip.mp4") => {
                        let head = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            clip.len()
                        );
                        let _ = stream.write_all(head.as_bytes());
                        &clip
                    },
                    Some("/empty") => {
                        b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    },
                    Some("/nothing") => b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n",
                    Some("/named") => {
                        b"HTTP/1.1 200 OK\r\nContent-Disposition: attachment; \
                          filename=\"from header.txt\"\r\nContent-Length: 3\r\n\
                          Connection: close\r\n\r\nabc"
                    },
                    Some("/escape") => {
                        b"HTTP/1.1 302 Found\r\nLocation: file:///etc/hosts\r\n\
                          Content-Length: 0\r\nConnection: close\r\n\r\n"
                    },
                    // No length, so only the size of the body gives it away.
                    _ => b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n0123456789",
                };
                let _ = stream.write_all(response);
            }
        });
        base
    }

    #[test]
    fn curl_downloads() {
        if process::find(&process::system_tool("curl")).is_none() {
            return;
        }
        let base = serve(Vec::new());
        let tools = ToolsConfig::default();
        let download = DownloadConfig {
            max_size: ByteSize(5),
            ..DownloadConfig::default()
        };
        let cancel = Cancel::default();
        let cx = Context {
            tools: &tools,
            download: &download,
            cancel: &cancel,
            placing: &|_| {},
        };
        let dir = Dir::new();
        fs::write(dir.0.join("from header.txt"), "old").unwrap();
        let get = |path: &str| fetch(&format!("{base}{path}"), Via::Curl, false, &dir.0, &cx);

        let named = get("/named").unwrap();
        let escaped = get("/escape").unwrap_err();
        let large = get("/large.bin").unwrap_err();

        assert_eq!(named, [dir.0.join("from header (1).txt")]);
        assert_eq!(fs::read_to_string(&named[0]).unwrap(), "abc");
        assert!(escaped.to_string().contains("file"), "{escaped}");
        assert!(
            large
                .to_string()
                .contains("download.max_size"),
            "{large}"
        );
        assert_eq!(dir.names(), ["from header (1).txt", "from header.txt"]);
    }

    #[test]
    fn an_empty_reply_is_no_download() {
        if process::find(&process::system_tool("curl")).is_none() {
            return;
        }
        let base = serve(Vec::new());
        let tools = ToolsConfig::default();
        let download = DownloadConfig::default();
        let cancel = Cancel::default();
        let cx = Context {
            tools: &tools,
            download: &download,
            cancel: &cancel,
            placing: &|_| {},
        };
        let dir = Dir::new();

        for path in ["/empty", "/nothing"] {
            let error = fetch(&format!("{base}{path}"), Via::Curl, false, &dir.0, &cx).unwrap_err();

            assert_eq!(error.to_string(), "the server sent an empty file", "{path}");
        }
        assert_eq!(dir.names(), Vec::<String>::new());
    }

    #[test]
    fn audio_only_gives_the_sound_of_a_linked_video() {
        let tools = ToolsConfig::default();
        if [&process::system_tool("curl"), &tools.ffmpeg, &tools.ffprobe]
            .iter()
            .any(|program| process::find(program).is_none())
        {
            return;
        }
        let source = Dir::new();
        let video = source.0.join("source.mp4");
        let made = Command::new(&tools.ffmpeg)
            .args(["-v", "error", "-f", "lavfi", "-i", "color=size=64x64:duration=1"])
            .args(["-f", "lavfi", "-i", "sine=duration=1", "-c:v", "mpeg4", "-c:a", "aac"])
            .arg(&video)
            .status()
            .unwrap();
        assert!(made.success());
        let base = serve(fs::read(&video).unwrap());
        let download = DownloadConfig::default();
        let cancel = Cancel::default();
        let cx = Context {
            tools: &tools,
            download: &download,
            cancel: &cancel,
            placing: &|_| {},
        };
        let dir = Dir::new();

        let files = fetch(&format!("{base}/clip.mp4"), Via::Auto, true, &dir.0, &cx).unwrap();

        assert_eq!(files, [dir.0.join("clip.m4a")]);
        assert_eq!(dir.names(), ["clip.m4a"]);
    }

    #[test]
    fn audio_only_without_ffmpeg_says_what_is_missing() {
        if process::find(&process::system_tool("curl")).is_none() {
            return;
        }
        let base = serve(b"a video".to_vec());
        let dir = Dir::new();
        let tools = ToolsConfig {
            ffprobe: dir.0.join("no-such-ffprobe"),
            ..ToolsConfig::default()
        };
        let download = DownloadConfig::default();
        let cancel = Cancel::default();
        let cx = Context {
            tools: &tools,
            download: &download,
            cancel: &cancel,
            placing: &|_| {},
        };

        let error = fetch(&format!("{base}/clip.mp4"), Via::Auto, true, &dir.0, &cx).unwrap_err();

        assert!(
            error
                .to_string()
                .contains("no-such-ffprobe"),
            "{error}"
        );
    }

    #[test]
    fn every_program_a_download_needs_is_checked() {
        let dir = Dir::new();
        let gone = dir.0.join("gone");
        let tools = ToolsConfig {
            curl: Some(gone.clone()),
            yt_dlp: gone.clone(),
            ffmpeg: gone.clone(),
            ffprobe: gone,
            ..ToolsConfig::default()
        };
        let keys = |via, audio_only| -> Vec<String> {
            let fetch = Fetch {
                to: None,
                via,
                audio_only,
                original: Original::Keep,
            };
            fetch
                .missing_programs(&tools)
                .iter()
                .map(|problem| {
                    problem
                        .rsplit(' ')
                        .next()
                        .unwrap()
                        .to_owned()
                })
                .collect()
        };

        assert_eq!(keys(Via::Curl, false), ["tools.curl"]);
        assert_eq!(keys(Via::YtDlp, false), ["tools.yt_dlp"]);
        assert_eq!(
            keys(Via::Auto, true),
            ["tools.curl", "tools.yt_dlp", "tools.ffmpeg", "tools.ffprobe"]
        );
    }

    #[test]
    fn auto_falls_back_to_curl_without_yt_dlp() {
        if process::find(&process::system_tool("curl")).is_none() {
            return;
        }
        let base = serve(Vec::new());
        let dir = Dir::new();
        let tools = ToolsConfig {
            yt_dlp: dir.0.join("no-such-yt-dlp"),
            ..ToolsConfig::default()
        };
        let download = DownloadConfig::default();
        let cancel = Cancel::default();
        let cx = Context {
            tools: &tools,
            download: &download,
            cancel: &cancel,
            placing: &|_| {},
        };

        let files = fetch(&format!("{base}/named"), Via::Auto, false, &dir.0, &cx).unwrap();

        assert_eq!(files, [dir.0.join("from header.txt")]);
        assert_eq!(dir.names(), ["from header.txt"]);
    }
}
