//! One run of ffmpeg: the command line that makes the result from the input.

use std::ffi::OsString;
use std::path::Path;

use super::format::Format;
use super::probe::{Probe, Stream, add};
use super::{Convert, Quality};

const LOUDNESS: &str = "loudnorm=I=-16:TP=-1.5:LRA=11,aresample=48000";
/// libopus refuses layouts such as `5.1(side)`, which film sound often has.
const OPUS_LAYOUTS: &str = "aformat=channel_layouts=7.1|5.1|stereo|mono";
/// Lays the picture over white, for formats without transparency.
const ON_WHITE: &str = "format=rgba,split[fg][bg];[bg]drawbox=c=white:replace=1:t=fill[white];\
                        [white][fg]overlay=format=rgb";
const EVEN_SIZES: &str = "scale=w='max(2,trunc(iw/2)*2)':h='max(2,trunc(ih/2)*2)'";

#[allow(clippy::cast_precision_loss, reason = "file sizes are far below 2^52")]
pub(super) const fn float(bytes: u64) -> f64 {
    bytes as f64
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "`as` saturates, and these are small positive numbers"
)]
fn whole(number: f64) -> u32 {
    number.round() as u32
}

/// One run of ffmpeg.
pub(super) struct Attempt<'a> {
    pub(super) convert: &'a Convert,
    pub(super) probe: &'a Probe,
    pub(super) target: Format,
    /// `None` converts as `quality` says and copies what can be copied.
    /// Otherwise `max_size` squeezes: the share of the planned size still
    /// aimed at.
    pub(super) squeeze: Option<f64>,
}

impl Attempt<'_> {
    /// The whole ffmpeg command line after the program name.
    pub(super) fn arguments(&self, input: &Path, output: &Path) -> Vec<OsString> {
        let mut args = Vec::new();
        // No network, so that a crafted input cannot reach it.
        add(&mut args, &["-nostdin", "-v", "error", "-y", "-protocol_whitelist", "file,pipe"]);
        // A `%` in the path makes ffmpeg read numbered pictures instead.
        if self.probe.format == "image2"
            && input
                .as_os_str()
                .as_encoded_bytes()
                .contains(&b'%')
        {
            add(&mut args, &["-pattern_type", "none"]);
        }
        // AVI lacks timestamps that other containers need to copy streams.
        if self.probe.format == "avi" {
            add(&mut args, &["-fflags", "+genpts"]);
        }
        if self.target.is_picture()
            && !self.probe.still
            && !self.probe.animated_image()
            && let Some(seconds) = self.probe.duration
            && seconds >= 1.0
        {
            add(&mut args, &["-ss", &format!("{:.3}", seconds / 10.0)]);
        }
        args.push("-i".into());
        args.push(input.into());

        if self.target.is_sound() {
            self.sound(&mut args);
        } else if self.target.is_picture() {
            self.picture(&mut args);
        } else if self.target == Format::Gif {
            self.gif(&mut args);
        } else {
            self.video(&mut args);
        }

        if self.convert.strip_metadata {
            add(
                &mut args,
                &["-map_metadata", "-1", "-map_metadata:s", "-1", "-map_chapters", "-1"],
            );
        } else if self.probe.format == "ogg"
            && !matches!(self.target, Format::Ogg | Format::Opus)
            && self.probe.audio().next().is_some()
        {
            // Ogg keeps its tags on the stream, other containers on the file.
            add(&mut args, &["-map_metadata", "0:s:a:0"]);
        }
        if matches!(self.target, Format::Mp4 | Format::Mov | Format::M4a) {
            add(&mut args, &["-movflags", "+faststart"]);
        }
        args.extend(
            self.convert
                .args
                .iter()
                .map(OsString::from),
        );
        args.push(output.into());
        args
    }

    /// The bitrate in kbit/s that makes the file come out at `max_size`.
    fn budget(&self) -> Option<f64> {
        let max = self.convert.max_size?;
        let seconds = self.probe.duration?;
        // The rest is for the container.
        Some(float(max) * 8.0 * 0.92 / 1000.0 / seconds * self.squeeze?)
    }

    /// The filter that shrinks to `max_width`, `max_height` and `side` (both
    /// ways), never enlarging.
    pub(super) fn shrink(&self, side: Option<u32>) -> Option<String> {
        // Both bounds apply to the picture as shown: ffmpeg turns it first.
        let width = [self.convert.max_width, side]
            .into_iter()
            .flatten()
            .min();
        let height = [self.convert.max_height, side]
            .into_iter()
            .flatten()
            .min();
        if width.is_none() && height.is_none() {
            return None;
        }
        let bound = |limit: Option<u32>, own: &str| {
            limit.map_or_else(|| own.to_string(), |limit| format!("min({limit},{own})"))
        };
        Some(format!(
            "scale=w='{}':h='{}':force_original_aspect_ratio=decrease",
            bound(width, "iw"),
            bound(height, "ih")
        ))
    }

    /// Shrinks by area to the share of the size still aimed at, for targets
    /// whose size has no bitrate to plan.
    fn squeezed_scale(&self) -> Option<String> {
        let side = self.squeeze?.sqrt();
        (side < 1.0).then(|| format!("scale=w='max(1,trunc(iw*{side:.4}))':h=-1"))
    }

    /// Adds the picture filters. Tiles are only joined by naming their group,
    /// which takes a complex graph.
    pub(super) fn filters(&self, args: &mut Vec<OsString>, chain: &str) {
        if self.probe.tiled {
            let chain = if chain.is_empty() { "null" } else { chain };
            add(args, &["-filter_complex", &format!("[0:g:0]{chain}[out]"), "-map", "[out]"]);
        } else if !chain.is_empty() {
            add(args, &["-vf", chain]);
        }
    }

    fn video(&self, args: &mut Vec<OsString>) {
        // A lone picture is not mapped, so that ffmpeg joins the tiles of
        // phone formats by itself.
        if !self.probe.still {
            add(args, &["-map", "0:V:0"]);
        }
        let tracks = self.probe.audio().count();
        let (video_kbps, audio_kbps) = match self.budget() {
            None => (None, None),
            Some(total) if tracks == 0 => (Some(whole(total.max(40.0))), None),
            Some(total) => {
                #[allow(clippy::cast_precision_loss, reason = "a handful of tracks")]
                let tracks = tracks as f64;
                let audio = (total / 5.0 / tracks).clamp(32.0, 128.0);
                let video = (total - audio * tracks).max(40.0);
                (Some(whole(video)), Some(whole(audio)))
            },
        };

        if let Some(video) = self.probe.video() {
            let copy = self.squeeze.is_none()
                && !self.probe.still
                && !self.convert.reencodes()
                && !self.convert.shrinks(video)
                && self
                    .target
                    .video_codecs()
                    .contains(&video.codec.as_str())
                && (self.target != Format::Mp4
                    || video.codec != "h264"
                    || video.pix_fmt == "yuv420p");
            if copy {
                add(args, &["-c:v", "copy"]);
                // Apple players only take HEVC under this tag.
                if video.codec == "hevc" && matches!(self.target, Format::Mp4 | Format::Mov) {
                    add(args, &["-tag:v", "hvc1"]);
                }
            } else {
                self.encode_video(args, video_kbps);
            }
        }

        for (n, stream) in self.probe.audio().enumerate() {
            self.audio_track(args, n, stream, audio_kbps);
        }

        let subtitles = self
            .probe
            .streams
            .iter()
            .filter(|stream| stream.kind == "subtitle")
            .filter_map(|stream| {
                // Picture subtitles only fit mkv: they cannot be turned into
                // text.
                let codec = match (self.target, stream.codec.as_str()) {
                    (
                        Format::Mkv,
                        "subrip" | "ass" | "ssa" | "webvtt" | "hdmv_pgs_subtitle" | "dvd_subtitle"
                        | "dvb_subtitle",
                    )
                    | (Format::Mp4 | Format::Mov, "mov_text")
                    | (Format::Webm, "webvtt") => "copy",
                    (Format::Mkv, "mov_text" | "text") => "srt",
                    (Format::Mp4 | Format::Mov, "subrip" | "ass" | "ssa" | "webvtt" | "text") => {
                        "mov_text"
                    },
                    (Format::Webm, "subrip" | "ass" | "ssa" | "mov_text" | "text") => "webvtt",
                    _ => return None,
                };
                Some((stream.index, codec))
            });
        for (n, (index, codec)) in subtitles.enumerate() {
            add(args, &["-map", &format!("0:{index}"), &format!("-c:s:{n}"), codec]);
        }
        // Attached fonts lose the tags mkv requires when metadata goes.
        if self.target == Format::Mkv && !self.convert.strip_metadata {
            add(args, &["-map", "0:t?"]);
        }
    }

    fn encode_video(&self, args: &mut Vec<OsString>, kbps: Option<u32>) {
        let quality = self.convert.quality;
        let rate = kbps.map(|k| format!("{k}k"));
        match self.target {
            Format::Webm => {
                let crf = match quality {
                    Quality::Low => "38",
                    Quality::Medium => "32",
                    Quality::High => "24",
                };
                add(args, &["-c:v", "libvpx-vp9", "-deadline", "good", "-cpu-used", "2"]);
                add(args, &["-row-mt", "1", "-crf", crf, "-b:v", rate.as_deref().unwrap_or("0")]);
            },
            Format::Avi => {
                add(args, &["-c:v", "mpeg4"]);
                if let Some(rate) = &rate {
                    add(args, &["-b:v", rate]);
                } else {
                    let q = match quality {
                        Quality::Low => "8",
                        Quality::Medium => "5",
                        Quality::High => "3",
                    };
                    add(args, &["-q:v", q]);
                }
            },
            _ => {
                let crf = match quality {
                    Quality::Low => "28",
                    Quality::Medium => "23",
                    Quality::High => "18",
                };
                add(args, &["-c:v", "libx264", "-preset", "medium", "-crf", crf]);
                if let (Some(rate), Some(kbps)) = (&rate, kbps) {
                    add(
                        args,
                        &["-maxrate", rate, "-bufsize", &format!("{}k", kbps.saturating_mul(2))],
                    );
                }
            },
        }
        // Few bits go further on fewer pixels.
        let side = kbps.and_then(|kbps| match kbps {
            0..300 => Some(360),
            300..800 => Some(640),
            800..2000 => Some(1280),
            2000..5000 => Some(1920),
            _ => None,
        });
        let filters = match self.shrink(side) {
            Some(shrink) => format!("{shrink},{EVEN_SIZES}"),
            None => EVEN_SIZES.to_string(),
        };
        add(args, &["-pix_fmt", "yuv420p"]);
        self.filters(args, &filters);
    }

    /// Maps the `n`th sound track of the output, copying it when nothing asks
    /// for an encode.
    fn audio_track(&self, args: &mut Vec<OsString>, n: usize, stream: &Stream, kbps: Option<u32>) {
        add(args, &["-map", &format!("0:{}", stream.index)]);
        let codec = format!("-c:a:{n}");
        if self.squeeze.is_none()
            && !self.convert.reencodes()
            && !self.convert.normalize
            && self
                .target
                .audio_codecs()
                .contains(&stream.codec.as_str())
        {
            add(args, &[&codec, "copy"]);
            return;
        }

        let quality = self.convert.quality;
        let by_quality = |low, medium, high| match quality {
            Quality::Low => low,
            Quality::Medium => medium,
            Quality::High => high,
        };
        let bit_rate = format!("-b:a:{n}");
        let planned = kbps.map(|k| format!("{k}k"));
        let scale = format!("-q:a:{n}");
        match self.target {
            Format::Mp3 | Format::Avi => {
                add(args, &[&codec, "libmp3lame"]);
                match &planned {
                    Some(rate) => add(args, &[&bit_rate, rate]),
                    None => add(args, &[&scale, by_quality("5", "2", "0")]),
                }
            },
            Format::Ogg => {
                add(args, &[&codec, "libvorbis"]);
                match &planned {
                    Some(rate) => add(args, &[&bit_rate, rate]),
                    None => add(args, &[&scale, by_quality("3", "5", "7")]),
                }
            },
            Format::Opus | Format::Webm => {
                let rate = planned
                    .as_deref()
                    .unwrap_or(by_quality("96k", "128k", "192k"));
                add(args, &[&codec, "libopus", &bit_rate, rate]);
            },
            Format::Wav => add(args, &[&codec, "pcm_s16le"]),
            Format::Flac => add(args, &[&codec, "flac"]),
            _ => {
                let rate = planned
                    .as_deref()
                    .unwrap_or(by_quality("128k", "192k", "256k"));
                add(args, &[&codec, "aac", &bit_rate, rate]);
            },
        }

        let opus = matches!(self.target, Format::Opus | Format::Webm);
        let filters: Vec<&str> = [
            self.convert
                .normalize
                .then_some(LOUDNESS),
            opus.then_some(OPUS_LAYOUTS),
        ]
        .into_iter()
        .flatten()
        .collect();
        if !filters.is_empty() {
            add(args, &[&format!("-filter:a:{n}"), &filters.join(",")]);
        }
    }

    fn sound(&self, args: &mut Vec<OsString>) {
        // Never more than the quality would use anyway.
        let (floor, cap) = match (self.target, self.convert.quality) {
            (Format::Opus, Quality::Low) => (6.0, 96.0),
            (Format::Opus, Quality::Medium) => (6.0, 128.0),
            (Format::Opus, Quality::High) => (6.0, 192.0),
            (Format::Ogg, Quality::Low) => (24.0, 112.0),
            (Format::Ogg, Quality::Medium) => (24.0, 160.0),
            (Format::Ogg, Quality::High) => (24.0, 224.0),
            (_, Quality::Low) => (8.0, 128.0),
            (_, Quality::Medium) => (8.0, 192.0),
            (_, Quality::High) => (8.0, 256.0),
        };
        let kbps = self
            .budget()
            .map(|total| whole(total.clamp(floor, cap)));
        if let Some(stream) = self.probe.audio().next() {
            self.audio_track(args, 0, stream, kbps);
        }
        // Low bitrates only sound right, or work at all, with less to encode.
        if let Some(kbps) = kbps {
            match self.target {
                Format::Mp3 if kbps < 32 => add(args, &["-ac", "1", "-ar", "22050"]),
                Format::M4a | Format::Aac if kbps < 48 => add(args, &["-ac", "1"]),
                Format::Ogg => {
                    add(args, &["-ar", if kbps < 32 { "22050" } else { "44100" }]);
                    if kbps < 64 {
                        add(args, &["-ac", "1"]);
                    }
                },
                Format::Opus if kbps < 32 => add(args, &["-ac", "1"]),
                _ => {},
            }
        }
        if matches!(self.target, Format::Mp3 | Format::M4a | Format::Flac)
            && !self.convert.strip_metadata
            && self.squeeze.is_none()
            && let Some(cover) = self
                .probe
                .streams
                .iter()
                .find(|s| s.cover && matches!(s.codec.as_str(), "mjpeg" | "png"))
        {
            add(args, &["-map", &format!("0:{}", cover.index)]);
            add(args, &["-c:v", "copy", "-disposition:v", "attached_pic"]);
        }
    }

    fn gif(&self, args: &mut Vec<OsString>) {
        if !self.probe.still {
            add(args, &["-map", "0:V:0"]);
        }
        // An animation keeps its size and frames; a video is made small.
        let animated = self.probe.animated_image();
        let size = self.shrink(None).unwrap_or_else(|| {
            if animated {
                "scale=w=iw:h=ih".to_string()
            } else {
                "scale=w='min(640,iw)':h='ih':force_original_aspect_ratio=decrease".to_string()
            }
        });
        let mut filters = format!("{size}:flags=lanczos");
        if !self.probe.still && !animated {
            let fps = if self.squeeze.is_some() { 10 } else { 15 };
            filters = format!("fps=fps='min({fps},source_fps)',{filters}");
        }
        if let Some(scale) = self.squeezed_scale() {
            filters = format!("{filters},{scale}:flags=lanczos");
        }
        // ffmpeg 9.1 cannot write a gif when a palette is built from tiles.
        if !self.probe.tiled {
            filters.push_str(",split[a][b];[a]palettegen[p];[b][p]paletteuse");
        }
        self.filters(args, &filters);
    }

    fn picture(&self, args: &mut Vec<OsString>) {
        if !self.probe.still {
            add(args, &["-map", "0:V:0"]);
        }
        let animate = self.probe.keeps_animation(self.target);
        if !animate {
            // `-update` keeps a `%` in the name from being read as a numbering.
            add(args, &["-frames:v", "1", "-update", "1"]);
        }
        let flatten = matches!(self.target, Format::Jpg | Format::Bmp | Format::Avif)
            && self
                .probe
                .video()
                .is_some_and(Stream::has_alpha);
        let filters: Vec<String> =
            [self.shrink(None), self.squeezed_scale(), flatten.then(|| ON_WHITE.to_string())]
                .into_iter()
                .flatten()
                .collect();
        self.filters(args, &filters.join(","));

        // A squeezed lossy picture goes below the lowest `quality`.
        let pick = |squeezed, low, medium, high| match (self.squeeze, self.convert.quality) {
            (Some(_), _) => squeezed,
            (None, Quality::Low) => low,
            (None, Quality::Medium) => medium,
            (None, Quality::High) => high,
        };
        match self.target {
            Format::Jpg => {
                add(args, &["-q:v", pick("12", "8", "4", "2"), "-pix_fmt", "yuvj420p"]);
            },
            Format::Webp => {
                let codec = if animate { "libwebp_anim" } else { "libwebp" };
                add(args, &["-c:v", codec, "-quality", pick("55", "70", "82", "92")]);
                if animate {
                    add(args, &["-loop", "0"]);
                }
            },
            Format::Avif => {
                add(args, &["-c:v", "libaom-av1", "-cpu-used", "6"]);
                if !animate {
                    add(args, &["-still-picture", "1"]);
                }
                add(args, &["-crf", pick("45", "36", "28", "20"), "-b:v", "0"]);
                add(args, &["-pix_fmt", "yuv420p"]);
            },
            Format::Png if animate => add(args, &["-c:v", "apng", "-plays", "0", "-f", "apng"]),
            Format::Bmp => add(args, &["-pix_fmt", "bgr24"]),
            Format::Tiff => add(args, &["-compression_algo", "deflate"]),
            _ => {},
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert::ConvertConfig;
    use crate::convert::testing::{config, convert};
    use crate::size::ByteSize;

    /// A 100 second, 1920x1080 film with one sound track.
    fn film(video: &str, pix_fmt: &str, audio: &str) -> Probe {
        let flat = format!(
            r#"streams.stream.0.index=0
streams.stream.0.codec_name="{video}"
streams.stream.0.codec_type="video"
streams.stream.0.width=1920
streams.stream.0.height=1080
streams.stream.0.pix_fmt="{pix_fmt}"
streams.stream.1.index=1
streams.stream.1.codec_name="{audio}"
streams.stream.1.codec_type="audio"
format.format_name="matroska,webm"
format.duration="100.000000""#
        );
        Probe::parse(&flat, Path::new("film.mkv"))
    }

    fn picture(pix_fmt: &str) -> Probe {
        let flat = format!(
            r#"streams.stream.0.index=0
streams.stream.0.codec_name="png"
streams.stream.0.codec_type="video"
streams.stream.0.width=800
streams.stream.0.height=600
streams.stream.0.pix_fmt="{pix_fmt}"
format.format_name="png_pipe"
format.duration="N/A""#
        );
        Probe::parse(&flat, Path::new("a.png"))
    }

    fn line(config: &ConvertConfig, probe: &Probe, squeeze: Option<f64>) -> String {
        let convert = convert(config);
        let target = convert.to.as_ref().unwrap().0;
        Attempt {
            convert: &convert,
            probe,
            target,
            squeeze,
        }
        .arguments(Path::new("in"), Path::new("out"))
        .iter()
        .map(|arg| arg.display().to_string())
        .collect::<Vec<_>>()
        .join(" ")
    }

    #[test]
    fn streams_the_container_takes_are_copied() {
        let film = film("h264", "yuv420p", "aac");
        let mp4 = line(&config("mp4"), &film, None);
        assert!(mp4.contains("-map 0:V:0 -c:v copy -map 0:1 -c:a:0 copy"), "{mp4}");
        assert!(mp4.contains("-movflags +faststart"), "{mp4}");

        let webm = line(&config("webm"), &film, None);
        assert!(webm.contains("-c:v libvpx-vp9"), "{webm}");
        assert!(webm.contains("-crf 32 -b:v 0"), "{webm}");
        assert!(webm.contains("-c:a:0 libopus -b:a:0 128k"), "{webm}");
        assert!(!webm.contains("copy"), "{webm}");
    }

    #[test]
    fn mp4_wants_eight_bit_h264_and_tags_hevc() {
        let ten_bit = line(&config("mp4"), &film("h264", "yuv420p10le", "aac"), None);
        assert!(ten_bit.contains("-c:v libx264 -preset medium -crf 23"), "{ten_bit}");
        assert!(ten_bit.contains("-pix_fmt yuv420p"), "{ten_bit}");
        assert!(ten_bit.contains("-c:a:0 copy"), "{ten_bit}");

        let hevc = line(&config("mp4"), &film("hevc", "yuv420p10le", "ac3"), None);
        assert!(hevc.contains("-c:v copy -tag:v hvc1"), "{hevc}");
    }

    #[test]
    fn sound_is_copied_only_in_its_own_codec() {
        let mp3 = line(&config("mp3"), &film("h264", "yuv420p", "mp3"), None);
        assert!(mp3.contains("-map 0:1 -c:a:0 copy"), "{mp3}");
        assert!(!mp3.contains("0:V"), "{mp3}");

        let encoded = line(&config("mp3"), &film("h264", "yuv420p", "flac"), None);
        assert!(encoded.contains("-c:a:0 libmp3lame -q:a:0 2"), "{encoded}");
    }

    #[test]
    fn normalizing_encodes_the_sound_and_copies_the_video() {
        let mut options = config("mp4");
        options.normalize = true;
        let line = line(&options, &film("h264", "yuv420p", "aac"), None);
        assert!(line.contains("-c:v copy"), "{line}");
        assert!(line.contains("-c:a:0 aac -b:a:0 192k"), "{line}");
        assert!(
            line.contains("-filter:a:0 loudnorm=I=-16:TP=-1.5:LRA=11,aresample=48000"),
            "{line}"
        );
    }

    #[test]
    fn low_quality_and_extra_options_rule_out_copying() {
        let film = film("h264", "yuv420p", "aac");
        let mut options = config("mp4");
        options.quality = Quality::Low;
        let low = line(&options, &film, None);
        assert!(low.contains("-crf 28"), "{low}");
        assert!(low.contains("-c:a:0 aac -b:a:0 128k"), "{low}");

        let mut options = config("mp4");
        options.args = vec!["-tune".into(), "film".into()];
        let extra = line(&options, &film, None);
        assert!(extra.contains("-c:v libx264"), "{extra}");
        assert!(extra.ends_with("-tune film out"), "{extra}");
    }

    #[test]
    fn a_picture_is_only_ever_made_smaller() {
        let film = film("h264", "yuv420p", "aac");
        let mut options = config("mp4");
        options.max_width = Some(1280);
        let smaller = line(&options, &film, None);
        assert!(
            smaller.contains(
                "scale=w='min(1280,iw)':h='ih':force_original_aspect_ratio=decrease,scale=w='\
                 max(2,trunc(iw/2)*2)'"
            ),
            "{smaller}"
        );

        options.max_width = Some(4000);
        let same = line(&options, &film, None);
        assert!(same.contains("-c:v copy"), "{same}");
    }

    #[test]
    fn a_turned_video_is_measured_as_shown() {
        let mut film = film("h264", "yuv420p", "aac");
        film.streams[0].rotation = -90;
        let mut options = config("mp4");
        options.max_width = Some(1080);
        assert!(line(&options, &film, None).contains("-c:v copy"));
        options.max_width = None;
        options.max_height = Some(1080);
        assert!(line(&options, &film, None).contains("-c:v libx264"));
    }

    #[test]
    fn max_size_becomes_a_bitrate_budget() {
        let film = film("h264", "yuv420p", "aac");
        let mut options = config("mp4");
        options.max_size = Some(ByteSize(10_000_000));

        // 10 MB over 100 s is 736 kbit/s with room for the container.
        let first = line(&options, &film, Some(1.0));
        assert!(first.contains("-crf 23 -maxrate 608k -bufsize 1216k"), "{first}");
        assert!(first.contains("-c:a:0 aac -b:a:0 128k"), "{first}");
        assert!(first.contains("min(640,iw)"), "{first}");

        let half = line(&options, &film, Some(0.5));
        assert!(half.contains("-maxrate 294k"), "{half}");
        assert!(half.contains("-b:a:0 74k"), "{half}");
        assert!(half.contains("min(360,iw)"), "{half}");

        let mut options = config("mp3");
        options.max_size = Some(ByteSize(1_000_000));
        let sound = line(&options, &film, Some(1.0));
        assert!(sound.contains("-c:a:0 libmp3lame -b:a:0 74k"), "{sound}");
    }

    #[test]
    fn transparency_turns_white_only_where_it_must() {
        let jpg = line(&config("jpg"), &picture("rgba"), None);
        assert!(jpg.contains("drawbox=c=white"), "{jpg}");
        assert!(jpg.contains("-q:v 4"), "{jpg}");
        assert!(!jpg.contains("-map "), "{jpg}");
        assert!(!line(&config("jpg"), &picture("rgb24"), None).contains("drawbox"));
        assert!(!line(&config("webp"), &picture("rgba"), None).contains("drawbox"));
    }

    #[test]
    fn a_tiled_photo_is_joined_before_anything_else() {
        let photo = Probe::parse(
            "streams.stream.0.codec_type=\"video\"\nstreams.stream.0.width=512\nstreams.stream.0.\
             height=512\nstreams.stream.0.disposition.dependent=1\nformat.format_name=\"mov,mp4,\
             m4a,3gp,3g2,mj2\"\n",
            Path::new("IMG_1.HEIC"),
        );
        let jpg = line(&config("jpg"), &photo, None);
        assert!(jpg.contains("-filter_complex [0:g:0]null[out] -map [out]"), "{jpg}");
        let mut options = config("jpg");
        options.max_width = Some(1000);
        let small = line(&options, &photo, None);
        assert!(small.contains("-filter_complex [0:g:0]scale=w='min(1000,iw)'"), "{small}");
        assert!(!small.contains("-vf"), "{small}");
    }

    #[test]
    fn a_frame_is_taken_from_a_tenth_into_a_video() {
        let line = line(&config("png"), &film("h264", "yuv420p", "aac"), None);
        assert!(line.contains("-ss 10.000 -i in -map 0:V:0 -frames:v 1"), "{line}");
    }
}
