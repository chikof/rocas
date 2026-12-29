//! What a result lacks compared with its input, camera data included.

use std::path::{self, Path};
use std::{fs, io};

use super::Convert;
use super::exif::{
    PNG,
    add_exif,
    app1,
    camera_data,
    cut_short,
    exif_segment,
    mark_upright,
    more_pages,
    motion_photo,
    png_exif,
    remove_png_exif,
};
use super::format::Format;
use super::probe::{Probe, add, count_frames, execute, probe};
use super::recipe::Attempt;
use crate::action::{Context, Failure};
use crate::work::Work;

impl Convert {
    /// Carries the EXIF data of a photo over where ffmpeg does not, or takes it
    /// out where ffmpeg leaves it against `strip_metadata`. Returns whether the
    /// result went without data that was wanted.
    pub(super) fn camera_data_lost(
        &self,
        probe: &Probe,
        target: Format,
        (input, image): (&Path, Option<&[u8]>),
        output: &Path,
        work: &Work,
        cx: &Context<'_>,
    ) -> io::Result<bool> {
        if self.strip_metadata {
            if target == Format::Png {
                remove_png_exif(output)?;
            }
            return Ok(false);
        }
        let Some(source) = image.filter(|source| camera_data(source)) else {
            return Ok(false);
        };
        if target == Format::Jpg {
            let copied = self
                .exif_for_jpeg(probe, (input, source), work, cx)
                .and_then(|exif| match exif {
                    Some(exif) => Ok(add_exif(output, &exif, self.max_size)?),
                    None => Ok(()),
                });
            if let Err(error) = copied {
                log::debug!("Cannot copy the camera data of '{}': {error}", input.display());
            }
        }
        Ok(!camera_data(&fs::read(output)?))
    }

    /// The EXIF data of a photo as a segment for the JPEG made of it, marked
    /// upright where ffmpeg turned the picture.
    fn exif_for_jpeg(
        &self,
        probe: &Probe,
        (input, source): (&Path, &[u8]),
        work: &Work,
        cx: &Context<'_>,
    ) -> Result<Option<Vec<u8>>, Failure> {
        let mut turned = probe.frame_turn.is_some();
        let mut segment = if source.starts_with(&[0xFF, 0xD8]) {
            exif_segment(source).map(<[u8]>::to_vec)
        } else if source.starts_with(PNG) {
            png_exif(source).and_then(app1)
        } else if source.get(4..8) == Some(b"ftyp") {
            // Only ffmpeg can dig it out of HEIF and AVIF, into a PNG. It
            // records the PNG's size in the data, so that is the result's.
            let png = path::absolute(work.step()?)?.join("exif.png");
            let attempt = Attempt {
                convert: self,
                probe,
                target: Format::Png,
                squeeze: None,
            };
            let mut args = Vec::new();
            add(&mut args, &["-nostdin", "-v", "error", "-protocol_whitelist", "file,pipe", "-i"]);
            args.push(input.into());
            add(&mut args, &["-frames:v", "1", "-update", "1", "-compression_level", "1"]);
            attempt.filters(&mut args, &attempt.shrink(None).unwrap_or_default());
            args.push(png.clone().into());
            execute(&cx.tools.ffmpeg, &args, &input.to_string_lossy(), cx)?;
            // The container says how these are turned, never the EXIF data.
            turned = true;
            png_exif(&fs::read(png)?).and_then(app1)
        } else {
            None
        };
        if turned && let Some(segment) = &mut segment {
            mark_upright(segment);
        }
        Ok(segment)
    }

    /// What the result lacks of the source, in words; empty when it has it all.
    #[allow(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        reason = "a flat list of checks over everything known about one conversion"
    )]
    pub(super) fn losses(
        &self,
        source: &Probe,
        target: Format,
        (input, image): (&Path, Option<&[u8]>),
        output: &Path,
        errors: &str,
        name: &str,
        cx: &Context<'_>,
    ) -> Result<Vec<String>, Failure> {
        let mut lost = Vec::new();
        // ffmpeg runs at `-v error`, but SVT-AV1, which `args` may pick, chats
        // regardless.
        if let Some(line) = errors
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty() && !line.starts_with("Svt["))
        {
            lost.push(format!("whatever ffmpeg could not read (it reported: {line})"));
        }
        if image.is_some_and(cut_short) {
            lost.push("whatever was cut off its end".to_string());
        }
        if image.is_some_and(motion_photo) {
            lost.push("the video in the photo".to_string());
        }
        if image.is_some_and(more_pages) {
            lost.push("all pages after the first".to_string());
        }
        if source.hidden_animation() {
            lost.push("its animation".to_string());
        } else if target.is_picture()
            && !source.still
            && !source.keeps_animation(target)
            && count_frames(input, Some(2), name, cx)? > 1
        {
            lost.push("all frames but one".to_string());
        }

        // A picture result holds one video stream and nothing else.
        let result = if target.is_picture() { None } else { Some(probe(output, name, cx)?) };
        let videos = source.count("video");
        if !source.still && videos > 0 {
            let kept = result
                .as_ref()
                .map_or(1, |result| result.count("video"));
            // Leaving out the picture is the point of a sound target.
            if !target.is_sound() && videos > kept {
                lost.push(format!("{} of its {videos} video tracks", videos - kept));
            }
        }
        for (kind, the_one, some) in [
            ("audio", "its sound", "sound tracks"),
            ("subtitle", "its subtitles", "subtitle tracks"),
        ] {
            if target.is_sound() && kind == "subtitle" {
                continue;
            }
            let had = source.count(kind);
            let kept = result
                .as_ref()
                .map_or(0, |result| result.count(kind));
            if had > kept {
                lost.push(if had == 1 {
                    the_one.to_string()
                } else {
                    format!("{} of its {had} {some}", had - kept)
                });
            }
        }

        let Some(result) = result else {
            return Ok(lost);
        };
        if !source.still
            && !source.estimated
            && !result.estimated
            && let (Some(had), Some(kept)) = (source.duration, result.duration)
            && had - kept > f64::max(1.0, had * 0.02)
        {
            lost.push(format!("{:.0} s of its {had:.0} s", had - kept));
        }
        // gif and `args` may well ask for fewer frames.
        if self.args.is_empty()
            && !source.still
            && !target.is_sound()
            && target != Format::Gif
            && let Some(had) = source
                .video()
                .map(|video| video.frames)
                .filter(|frames| *frames > 0)
        {
            let kept = count_frames(output, None, name, cx)?;
            if had > kept + 2 && kept * 10 < had * 9 {
                lost.push(format!("{} of its {had} frames", had - kept));
            }
        }
        Ok(lost)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::action::Done;
    use crate::convert::ConvertConfig;
    use crate::convert::testing::{
        Folder,
        apply,
        config,
        generate,
        has_ffmpeg,
        try_convert,
        with_context,
    };
    use crate::options::Original;

    /// Converts with `original = "trash"`, which only a complete result keeps.
    fn trashing(mut options: ConvertConfig, source: &Path, work: &Work) -> Done {
        options.original = Original::Trash;
        try_convert(&options, source, work).unwrap()
    }

    fn frames(file: &Path) -> u64 {
        with_context(|cx| count_frames(file, None, "result", cx)).unwrap()
    }

    /// Counted in the file itself: older versions of ffmpeg write animated WebP
    /// files, but cannot read them.
    fn webp_frames(file: &Path) -> usize {
        fs::read(file)
            .unwrap()
            .windows(4)
            .filter(|bytes| bytes == b"ANMF")
            .count()
    }

    fn look(file: &Path) -> Probe {
        with_context(|cx| probe(file, "result", cx)).unwrap()
    }

    /// Writes the first third of `source` as `name` beside it.
    fn cut(source: &Path, name: &str) -> PathBuf {
        let bytes = fs::read(source).unwrap();
        let path = source.with_file_name(name);
        fs::write(&path, &bytes[..bytes.len() / 3]).unwrap();
        path
    }

    #[test]
    fn an_animation_stays_one_or_its_original_is_kept() {
        if !has_ffmpeg() {
            return;
        }
        let folder = Folder::new();
        let gif = folder.0.join("a.gif");
        generate(&["-f", "lavfi", "-i", "testsrc2=size=64x48:rate=10:duration=1.5"], &gif);
        let apng = folder.0.join("b.png");
        generate(
            &["-f", "lavfi", "-i", "testsrc2=size=64x48:rate=10:duration=1.5", "-f", "apng"],
            &apng,
        );
        let work = Work::new(&folder.0);

        let webp = trashing(config("webp"), &gif, &work);
        assert_eq!(webp_frames(&webp.files[0].path), 15);
        assert_eq!(webp.original, Some(Original::Trash));

        let mut smaller = config("png");
        smaller.to = None;
        smaller.max_width = Some(32);
        let resized = trashing(smaller, &apng, &work);
        assert_eq!(frames(&resized.files[0].path), 15);
        assert_eq!(resized.original, Some(Original::Trash));

        let jpg = trashing(config("jpg"), &gif, &work);
        assert_eq!(jpg.original, Some(Original::Keep));

        // Made by an earlier step, it says so, for the rule to keep the file
        // it started with.
        let made = work.step().unwrap().join("made.gif");
        fs::copy(&gif, &made).unwrap();
        assert!(
            try_convert(&config("jpg"), &made, &work)
                .unwrap()
                .incomplete
        );
    }

    #[test]
    fn a_cut_file_keeps_its_original_and_a_whole_one_does_not() {
        if !has_ffmpeg() {
            return;
        }
        let folder = Folder::new();
        let film = folder.0.join("film.mkv");
        generate(
            &["-f", "lavfi", "-i", "testsrc2=size=160x120:rate=25:duration=10", "-c:v", "mpeg4"],
            &film,
        );
        let photo = folder.0.join("photo.jpg");
        generate(&["-f", "lavfi", "-i", "testsrc2=size=640x480", "-frames:v", "1"], &photo);
        let work = Work::new(&folder.0);

        assert_eq!(trashing(config("mp4"), &film, &work).original, Some(Original::Trash));
        assert_eq!(trashing(config("webp"), &photo, &work).original, Some(Original::Trash));
        let film = cut(&film, "cut.mkv");
        assert_eq!(trashing(config("mp4"), &film, &work).original, Some(Original::Keep));
        let photo = cut(&photo, "cut.jpg");
        assert_eq!(trashing(config("webp"), &photo, &work).original, Some(Original::Keep));
    }

    #[test]
    fn subtitles_go_along_and_a_dropped_track_keeps_the_original() {
        if !has_ffmpeg() {
            return;
        }
        let folder = Folder::new();
        let lines = folder.write("lines.srt", "1\n00:00:00,500 --> 00:00:01,500\nhello\n");
        let film = folder.0.join("film.mkv");
        generate(
            &[
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=160x120:duration=2",
                "-f",
                "lavfi",
                "-i",
                "sine=duration=2",
                "-i",
                lines.to_str().unwrap(),
                "-c:v",
                "mpeg4",
                "-c:a",
                "aac",
            ],
            &film,
        );
        let two = folder.0.join("two.mkv");
        generate(
            &[
                "-f",
                "lavfi",
                "-i",
                "sine=duration=2",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=880:duration=2",
                "-map",
                "0",
                "-map",
                "1",
                "-c:a",
                "aac",
            ],
            &two,
        );
        let work = Work::new(&folder.0);

        let mp4 = trashing(config("mp4"), &film, &work);
        let streams = look(&mp4.files[0].path).streams;
        assert!(
            streams
                .iter()
                .any(|s| s.codec == "mov_text"),
            "{streams:?}"
        );
        assert_eq!(mp4.original, Some(Original::Trash));

        // Sound taken from a video is complete without picture and subtitles.
        let mp3 = trashing(config("mp3"), &film, &work);
        assert!(!mp3.incomplete);
        assert_eq!(mp3.original, Some(Original::Trash));

        assert_eq!(trashing(config("mp3"), &two, &work).original, Some(Original::Keep));
    }

    #[test]
    fn camera_data_survives_a_resize_unless_it_is_to_be_stripped() {
        if !has_ffmpeg() {
            return;
        }
        let folder = Folder::new();
        let photo = folder.0.join("photo.jpg");
        generate(&["-f", "lavfi", "-i", "testsrc2=size=400x300", "-frames:v", "1"], &photo);
        // Taken by a `TestCam` held sideways (orientation 6).
        let tiff = [
            b"II*\0\x08\0\0\0\x02\0".as_slice(),
            b"\x0f\x01\x02\0\x08\0\0\0\x26\0\0\0",
            b"\x12\x01\x03\0\x01\0\0\0\x06\0\0\0",
            b"\0\0\0\0TestCam\0",
        ]
        .concat();
        let mut jpeg = fs::read(&photo).unwrap();
        let length = u8::try_from(tiff.len() + 8).unwrap();
        let segment = [&[0xFF, 0xE1, 0, length], b"Exif\0\0".as_slice(), &tiff].concat();
        jpeg.splice(2..2, segment);
        fs::write(&photo, jpeg).unwrap();
        let work = Work::new(&folder.0);

        let mut smaller = config("jpg");
        smaller.max_width = Some(100);
        let small = trashing(smaller, &photo, &work);
        let result = fs::read(&small.files[0].path).unwrap();
        let exif = exif_segment(&result).unwrap();
        assert!(
            exif.windows(7)
                .any(|bytes| bytes == b"TestCam")
        );
        // Turned once: by ffmpeg, and not again by what the EXIF data says.
        assert_eq!(
            look(&small.files[0].path)
                .video()
                .unwrap()
                .shown_size(),
            (100, 133)
        );
        assert_eq!(small.note, "converted 'photo.jpg' to photo.jpg");

        let webp = trashing(config("webp"), &photo, &work);
        assert_eq!(webp.note, "converted 'photo.jpg' to photo.webp (without camera data)");

        // A PNG keeps it in a chunk, from where it goes back into a JPEG. Older
        // versions of ffmpeg do not write that chunk, and then the log says so.
        let png = trashing(config("png"), &photo, &work);
        let path = &png.files[0].path;
        let kept = camera_data(&fs::read(path).unwrap());
        assert_eq!(
            png.note
                .ends_with("(without camera data)"),
            !kept
        );
        if kept {
            let back = apply(&config("jpg"), path, &work);
            let result = fs::read(back.path).unwrap();
            let exif = exif_segment(&result).unwrap();
            assert!(
                exif.windows(7)
                    .any(|bytes| bytes == b"TestCam")
            );
        }
        assert!(app1(&vec![0; 1 << 16]).is_none());

        let mut bare = config("png");
        bare.strip_metadata = true;
        let png = apply(&bare, &photo, &work);
        assert!(!camera_data(&fs::read(png.path).unwrap()));
    }
}
