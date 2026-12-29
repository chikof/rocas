//! What is in the input, as ffprobe tells it, and running the ffmpeg programs.

use std::ffi::OsString;
use std::fs::File;
use std::io::Read as _;
use std::path::Path;
use std::process::Command;

use rocas_system::process::{self, Output, RunError};

use super::format::Format;
use crate::action::{Context, Failure};

/// Photo formats that may store one picture as a grid of tiles.
const HEIF: [&str; 2] = ["heic", "heif"];

/// One stream of a file, as ffprobe describes it.
#[derive(Debug, Default)]
pub(super) struct Stream {
    pub(super) index: u32,
    pub(super) kind: String,
    pub(super) codec: String,
    pub(super) pix_fmt: String,
    width: u32,
    height: u32,
    pub(super) rotation: i32,
    /// Cover art, not a video.
    pub(super) cover: bool,
    /// Frames the header declares; 0 when it does not say.
    pub(super) frames: u64,
}

impl Stream {
    /// Width and height as the picture is shown.
    pub(super) const fn shown_size(&self) -> (u32, u32) {
        if self.rotation.unsigned_abs() % 180 == 90 {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        }
    }

    pub(super) fn has_alpha(&self) -> bool {
        ["rgba", "bgra", "argb", "abgr", "ya", "yuva", "gbrap", "pal8"]
            .iter()
            .any(|prefix| self.pix_fmt.starts_with(prefix))
    }
}

#[derive(Debug, Default)]
pub(super) struct Probe {
    /// The container, as ffprobe names it.
    pub(super) format: String,
    /// A single picture, not something that plays.
    pub(super) still: bool,
    /// The picture is cut into tiles, as phone photos are.
    pub(super) tiled: bool,
    pub(super) duration: Option<f64>,
    /// The duration is only guessed from the bitrate.
    pub(super) estimated: bool,
    /// The turn the first frame carries, as a photo's EXIF orientation does;
    /// ffmpeg applies it.
    pub(super) frame_turn: Option<i32>,
    pub(super) streams: Vec<Stream>,
}

impl Probe {
    /// Reads the output of `ffprobe -of flat` about the file at `input`.
    pub(super) fn parse(flat: &str, input: &Path) -> Self {
        let mut probe = Self::default();
        let mut dependent = false;
        for line in flat.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim_matches('"');
            if key == "format.format_name" {
                probe.format = value.to_string();
            } else if key == "format.duration" {
                probe.duration = value
                    .parse()
                    .ok()
                    .filter(|seconds| *seconds > 0.0);
            } else if key.starts_with("frames.") && key.ends_with(".rotation") {
                probe.frame_turn = value.parse().ok();
            } else if let Some((number, field)) = key
                .strip_prefix("streams.stream.")
                .and_then(|rest| rest.split_once('.'))
                && let Ok(number) = number.parse::<usize>()
            {
                if probe.streams.len() <= number {
                    probe
                        .streams
                        .resize_with(number + 1, Stream::default);
                }
                let stream = &mut probe.streams[number];
                match field {
                    "index" => stream.index = value.parse().unwrap_or(0),
                    "codec_type" => stream.kind = value.to_string(),
                    "codec_name" => stream.codec = value.to_string(),
                    "pix_fmt" => stream.pix_fmt = value.to_string(),
                    "width" => stream.width = value.parse().unwrap_or(0),
                    "height" => stream.height = value.parse().unwrap_or(0),
                    "nb_frames" => stream.frames = value.parse().unwrap_or(0),
                    "disposition.attached_pic" => stream.cover = value == "1",
                    "disposition.dependent" => dependent |= value == "1",
                    _ if field.ends_with(".rotation") => {
                        stream.rotation = value.parse().unwrap_or(0);
                    },
                    _ => {},
                }
            }
        }
        probe.still = probe.format == "image2"
            || probe.format.ends_with("_pipe")
            || has_extension(input, &["avif"])
            || has_extension(input, &HEIF);
        probe.tiled = probe.still && dependent;
        // A photo's orientation is only reported with its frame.
        if probe.still
            && let Some(picture) = probe
                .streams
                .iter_mut()
                .find(|s| s.kind == "video")
            && picture.rotation == 0
        {
            picture.rotation = probe.frame_turn.unwrap_or(0);
        }
        probe
    }

    /// A GIF, APNG or animated WebP: pictures that play.
    pub(super) fn animated_image(&self) -> bool {
        matches!(self.format.as_str(), "gif" | "apng" | "webp_anim")
    }

    /// Whether a picture written as `target` plays like this one.
    pub(super) fn keeps_animation(&self, target: Format) -> bool {
        self.animated_image()
            && match target {
                Format::Webp | Format::Avif => true,
                Format::Png => self.format == "apng",
                _ => false,
            }
    }

    /// An AVIF or HEIF sequence, of which ffmpeg converts only the still.
    pub(super) fn hidden_animation(&self) -> bool {
        self.still
            && self
                .streams
                .iter()
                .any(|s| s.kind == "video" && !s.cover && s.frames > 1)
    }

    /// The streams of one kind, cover art aside.
    pub(super) fn count(&self, kind: &str) -> usize {
        self.streams
            .iter()
            .filter(|s| s.kind == kind && !s.cover)
            .count()
    }

    pub(super) fn video(&self) -> Option<&Stream> {
        self.streams
            .iter()
            .find(|s| s.kind == "video" && !s.cover)
    }

    pub(super) fn audio(&self) -> impl Iterator<Item = &Stream> {
        self.streams
            .iter()
            .filter(|s| s.kind == "audio")
    }
}

fn has_extension(path: &Path, extensions: &[&str]) -> bool {
    path.extension().is_some_and(|own| {
        extensions
            .iter()
            .any(|e| own.eq_ignore_ascii_case(e))
    })
}

pub(super) fn add(args: &mut Vec<OsString>, items: &[&str]) {
    args.extend(items.iter().map(OsString::from));
}

/// Playlists make ffmpeg read other files of the author's choosing.
pub(super) fn refuse_playlist(input: &Path, name: &str) -> Result<(), Failure> {
    let mut head = Vec::new();
    File::open(input)?
        .take(64)
        .read_to_end(&mut head)?;
    let head = head
        .strip_prefix(b"\xEF\xBB\xBF".as_slice())
        .unwrap_or(&head)
        .trim_ascii_start();
    if has_extension(input, &["m3u", "m3u8", "ffconcat"])
        || head.starts_with(b"#EXTM3U")
        || head.starts_with(b"ffconcat")
    {
        return Err(Failure::Failed(format!(
            "'{name}' is a playlist, which rocas does not convert"
        )));
    }
    Ok(())
}

pub(super) fn probe(input: &Path, name: &str, cx: &Context<'_>) -> Result<Probe, Failure> {
    let mut args = Vec::new();
    // At `warning` it says when a duration is only a guess.
    add(&mut args, &["-v", "warning", "-show_entries"]);
    let mut entries = "stream=index,codec_type,codec_name,pix_fmt,width,height,nb_frames:\
                       stream_disposition=attached_pic,dependent:stream_side_data=rotation:\
                       frame_side_data=rotation:format=format_name,duration"
        .to_string();
    // An ffprobe too old to know tile grids fails here, where ffmpeg would
    // otherwise write a single tile of the photo.
    if has_extension(input, &HEIF) {
        entries.push_str(":stream_group=index");
    }
    add(&mut args, &[&entries]);
    add(&mut args, &["-read_intervals", "%+#1"]);
    let output = ffprobe(args, input, name, cx)?;
    let mut probe = Probe::parse(&output.stdout, input);
    probe.estimated = output
        .stderr
        .contains("Estimating duration from bitrate");
    if matches!(probe.format.as_str(), "hls" | "concat" | "dash") {
        return Err(Failure::Failed(format!(
            "'{name}' is a playlist, which rocas does not convert"
        )));
    }
    Ok(probe)
}

/// The frames of the first video in `input`, counted from its packets; reading
/// stops after `at_most` of them.
pub(super) fn count_frames(
    input: &Path,
    at_most: Option<u32>,
    name: &str,
    cx: &Context<'_>,
) -> Result<u64, Failure> {
    let mut args = Vec::new();
    add(&mut args, &["-v", "error", "-select_streams", "V:0", "-count_packets"]);
    add(&mut args, &["-show_entries", "stream=nb_read_packets"]);
    if let Some(at_most) = at_most {
        add(&mut args, &["-read_intervals", &format!("%+#{at_most}")]);
    }
    let output = ffprobe(args, input, name, cx)?;
    Ok(output
        .stdout
        .lines()
        .find_map(|line| line.split_once("nb_read_packets="))
        .and_then(|(_, value)| value.trim_matches('"').parse().ok())
        .unwrap_or(0))
}

/// Runs ffprobe on the file at `input`, with `args` saying what to show.
fn ffprobe(
    mut args: Vec<OsString>,
    input: &Path,
    name: &str,
    cx: &Context<'_>,
) -> Result<Output, Failure> {
    add(&mut args, &["-protocol_whitelist", "file,pipe", "-of", "flat"]);
    // ffprobe ignores this for files that are not numbered pictures.
    if input
        .as_os_str()
        .as_encoded_bytes()
        .contains(&b'%')
    {
        add(&mut args, &["-pattern_type", "none"]);
    }
    args.push("-i".into());
    args.push(input.into());
    execute(&cx.tools.ffprobe, &args, name, cx)
}

pub(super) fn execute(
    program: &Path,
    args: &[OsString],
    name: &str,
    cx: &Context<'_>,
) -> Result<Output, Failure> {
    process::run(Command::new(program).args(args), cx.tools.timeout(), cx.cancel).map_err(|error| {
        match error {
            RunError::Exit { .. } => {
                let hint = if has_extension(Path::new(name), &HEIF) {
                    " (HEIC needs ffmpeg 8.1 or newer)"
                } else {
                    ""
                };
                Failure::Failed(format!("cannot convert '{name}': {error}{hint}"))
            },
            other => other.into(),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert::testing::Folder;

    #[test]
    fn a_probe_tells_cover_art_and_photo_orientation_apart() {
        let song = Probe::parse(
            r#"streams.stream.0.codec_type="audio"
streams.stream.1.codec_type="video"
streams.stream.1.disposition.attached_pic=1
format.format_name="mp3""#,
            Path::new("a.mp3"),
        );
        assert!(song.video().is_none());
        assert_eq!(song.audio().count(), 1);

        let photo = Probe::parse(
            r#"frames.frame.0.side_data_list.side_data.0.rotation=-90
streams.stream.0.codec_type="video"
streams.stream.0.width=400
streams.stream.0.height=300
format.format_name="image2"
format.duration="0.040000""#,
            Path::new("a.jpg"),
        );
        assert!(photo.still);
        assert_eq!(photo.video().unwrap().shown_size(), (300, 400));
    }

    #[test]
    fn playlists_are_refused_by_name_and_content() {
        let folder = Folder::new();
        let disguised = folder.write("song.mp3", "\u{feff}#EXTM3U\nhttp://example.com/a.ts\n");
        assert!(refuse_playlist(&disguised, "song.mp3").is_err());
        let listed = folder.write("list.m3u8", "a.ts\n");
        assert!(refuse_playlist(&listed, "list.m3u8").is_err());
        let plain = folder.write("a.txt", "hello");
        assert!(refuse_playlist(&plain, "a.txt").is_ok());
    }
}
