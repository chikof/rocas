//! `convert`: pictures, video and sound through ffmpeg.

mod exif;
mod format;
mod loss;
mod probe;
mod recipe;
#[cfg(test)]
mod testing;

use std::ffi::OsStr;
use std::fs::{self, File};
use std::path::{self, Path};
use std::{fmt, io};

use self::format::{FORMATS, Format};
use self::probe::{Probe, Stream, execute, probe, refuse_playlist};
use self::recipe::{Attempt, float};
use crate::action::{Action, Context, Done, Failure, Item, not_found};
use crate::options::Original;
use crate::settings::ToolsConfig;
use crate::size::ByteSize;
use crate::work::Work;

/// How hard `convert` tries to keep the original's quality.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, forgeconf::Config)]
#[config(rename_all = "lowercase")]
pub enum Quality {
    Low,
    #[default]
    Medium,
    High,
}

/// `convert`: pictures, video and sound, through ffmpeg.
#[derive(Debug, Clone, PartialEq, forgeconf::Config)]
#[config(deny_unknown_fields)]
pub struct ConvertConfig {
    /// Target format by extension (mp4, webm, gif, mp3, flac, jpg, webp, ...);
    /// keeps the format when unset
    pub to: Option<String>,
    #[config(default)]
    pub quality: Quality,
    /// Shrink to at most this many pixels; never enlarges
    pub max_width: Option<u32>,
    pub max_height: Option<u32>,
    /// Make the result fit this size, lowering quality as needed
    pub max_size: Option<ByteSize>,
    /// Even out the loudness of the sound
    #[config(default = false)]
    pub normalize: bool,
    /// Drop title, location, camera and other metadata
    #[config(default = false)]
    pub strip_metadata: bool,
    /// Extra ffmpeg output options, added last
    pub args: Vec<String>,
    #[config(default)]
    pub original: Original,
}

impl From<String> for ConvertConfig {
    fn from(to: String) -> Self {
        Self {
            to: Some(to),
            quality: Quality::default(),
            max_width: None,
            max_height: None,
            max_size: None,
            normalize: false,
            strip_metadata: false,
            args: Vec::new(),
            original: Original::default(),
        }
    }
}

fn size_text(bytes: u64) -> String {
    if bytes < 1_000_000 {
        format!("{:.0} KB", float(bytes) / 1e3)
    } else {
        format!("{:.1} MB", float(bytes) / 1e6)
    }
}

#[derive(Debug)]
pub struct Convert {
    /// The format asked for and the extension its files get.
    to: Option<(Format, String)>,
    quality: Quality,
    max_width: Option<u32>,
    max_height: Option<u32>,
    max_size: Option<u64>,
    normalize: bool,
    strip_metadata: bool,
    args: Vec<String>,
    original: Original,
}

impl Convert {
    pub fn compile(config: &ConvertConfig) -> Result<Self, String> {
        let to = match &config.to {
            Some(to) => {
                let format = Format::from_extension(to).ok_or_else(|| {
                    let known = FORMATS.map(|(name, _)| name).join(", ");
                    format!(
                        "`convert.to = \"{to}\"` is not a format rocas can write; use one of \
                         {known}"
                    )
                })?;
                Some((format, to.to_ascii_lowercase()))
            },
            None => None,
        };
        for (key, zero) in [
            ("max_width", config.max_width == Some(0)),
            ("max_height", config.max_height == Some(0)),
            ("max_size", config.max_size == Some(ByteSize(0))),
        ] {
            if zero {
                return Err(format!("`convert.{key}` must be more than 0"));
            }
        }
        let convert = Self {
            to,
            quality: config.quality,
            max_width: config.max_width,
            max_height: config.max_height,
            max_size: config.max_size.map(|size| size.0),
            normalize: config.normalize,
            strip_metadata: config.strip_metadata,
            args: config.args.clone(),
            original: config.original,
        };
        let sized = convert.max_width.is_some() || convert.max_height.is_some();
        match &convert.to {
            Some((format, name)) => {
                if sized && format.is_sound() {
                    return Err(format!(
                        "`convert.max_width` and `convert.max_height` do not apply to {name}, \
                         which is sound"
                    ));
                }
                if convert.normalize && (format.is_picture() || *format == Format::Gif) {
                    return Err(format!(
                        "`convert.normalize` does not apply to {name}, which has no sound"
                    ));
                }
            },
            None => {
                if !(sized
                    || convert.max_size.is_some()
                    || convert.normalize
                    || convert.strip_metadata
                    || convert.reencodes())
                {
                    return Err("`convert` has nothing to do; set `to`, `max_width`, \
                                `max_height`, `max_size`, `normalize`, `strip_metadata`, `args` \
                                or `quality = \"low\"`"
                        .to_string());
                }
            },
        }
        Ok(convert)
    }

    /// Whether the options alone rule out copying a stream. Extra ffmpeg
    /// options may be filters or encoder settings, which a copy cannot take.
    fn reencodes(&self) -> bool {
        self.quality == Quality::Low || !self.args.is_empty()
    }

    fn shrinks(&self, video: &Stream) -> bool {
        let (width, height) = video.shown_size();
        self.max_width
            .is_some_and(|max| width > max)
            || self
                .max_height
                .is_some_and(|max| height > max)
    }

    /// Whether this file can become `target` at all.
    fn check(&self, probe: &Probe, target: Format, name: &str) -> Result<(), Failure> {
        let video = probe.video().is_some();
        let audio = probe.audio().next().is_some();
        let problem = if target.is_sound() {
            if !audio {
                "has no sound"
            } else if self.max_width.is_some() || self.max_height.is_some() {
                "is a sound file, which `convert.max_width` and `convert.max_height` do not apply \
                 to"
            } else {
                return Ok(());
            }
        } else if !video {
            if audio {
                "is a sound file, which cannot become a video or a picture"
            } else {
                "has no picture, video or sound"
            }
        } else if self.normalize && (target.is_picture() || target == Format::Gif) {
            "is a picture, which `convert.normalize` does not apply to"
        } else {
            return Ok(());
        };
        Err(Failure::Failed(format!("cannot convert '{name}': it {problem}")))
    }

    /// Runs ffmpeg, again with less while the result is over `max_size`.
    /// Returns what the run that made the result wrote to stderr.
    fn encode(
        &self,
        probe: &Probe,
        target: Format,
        source_size: u64,
        (input, output): (&Path, &Path),
        name: &str,
        cx: &Context<'_>,
    ) -> Result<String, Failure> {
        let fits = self
            .max_size
            .is_none_or(|max| source_size <= max);
        let lossy_picture = matches!(target, Format::Jpg | Format::Webp | Format::Avif);
        // Sound and video that are too big start from a planned bitrate.
        let mut squeeze = (!fits && target.has_bitrate()).then_some(1.0);
        let mut previous = Vec::new();
        let mut size = 0;
        for _ in 0..4 {
            if squeeze.is_some() && target.has_bitrate() && probe.duration.is_none() {
                return Err(Failure::Failed(format!(
                    "cannot tell how long '{name}' is, so it cannot be fitted into \
                     `convert.max_size`"
                )));
            }
            let args = Attempt { convert: self, probe, target, squeeze }.arguments(input, output);
            // Already as low as it goes.
            if args == previous {
                break;
            }
            let errors = execute(&cx.tools.ffmpeg, &args, name, cx)?.stderr;
            size = fs::metadata(output).map_or(0, |metadata| metadata.len());
            if size == 0 {
                return Err(Failure::Failed(format!(
                    "cannot convert '{name}': ffmpeg wrote nothing"
                )));
            }
            let Some(max) = self.max_size.filter(|max| size > *max) else {
                return Ok(errors);
            };
            if matches!(target, Format::Wav | Format::Flac) {
                return Err(Failure::Failed(format!(
                    "cannot fit '{name}' into {} (`convert.max_size`): wav and flac keep every \
                     sample and came out at {}; convert to mp3 or opus instead",
                    ByteSize(max),
                    size_text(size)
                )));
            }
            previous = args;
            let ratio = float(max) / float(size);
            squeeze = Some(match squeeze {
                Some(squeeze) => squeeze * ratio * 0.9,
                None if target.has_bitrate() => 1.0,
                // Lower quality alone about halves a picture.
                None if lossy_picture => (ratio * 2.0).min(1.0),
                None => ratio,
            });
        }
        Err(Failure::Failed(format!(
            "cannot fit '{name}' into {} (`convert.max_size`): the smallest try was {}",
            ByteSize(self.max_size.unwrap_or_default()),
            size_text(size)
        )))
    }
}

impl Action for Convert {
    #[allow(clippy::too_many_lines, reason = "the steps of one conversion, in order")]
    fn run(&self, item: &Item, work: &Work, cx: &Context<'_>) -> Result<Done, Failure> {
        let input = path::absolute(&item.path)?;
        let metadata = match fs::metadata(&input) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(Failure::Gone),
            Err(error) => return Err(error.into()),
        };
        let name = input
            .file_name()
            .unwrap_or(input.as_os_str())
            .display()
            .to_string();
        let source = Format::of(&input);
        let Some(target) = self
            .to
            .as_ref()
            .map(|(format, _)| *format)
            .or(source)
        else {
            return Err(Failure::Failed(format!(
                "rocas cannot write the format of '{name}'; set `convert.to`"
            )));
        };

        let unchanged = source == Some(target)
            && !self.normalize
            && !self.strip_metadata
            && !self.reencodes()
            && self
                .max_size
                .is_none_or(|max| metadata.len() <= max);
        let keep = || {
            let extension = input
                .extension()
                .unwrap_or_default()
                .display();
            Done {
                incomplete: false,
                files: vec![item.clone()],
                left: Vec::new(),
                original: Some(Original::Keep),
                note: format!("'{name}' is already {extension} and needs no change"),
            }
        };
        if unchanged && self.max_width.is_none() && self.max_height.is_none() {
            return Ok(keep());
        }

        refuse_playlist(&input, &name)?;
        let probe = probe(&input, &name, cx)?;
        self.check(&probe, target, &name)?;
        // A tiled picture's size is not that of its streams, so it is encoded.
        if unchanged
            && !probe.tiled
            && probe
                .video()
                .is_none_or(|video| !self.shrinks(video))
        {
            return Ok(keep());
        }

        let extension = match &self.to {
            Some((_, extension)) => OsStr::new(extension),
            None => input.extension().unwrap_or_default(),
        };
        let mut file = input
            .file_stem()
            .unwrap_or_default()
            .to_os_string();
        file.push(".");
        file.push(extension);
        let output = path::absolute(work.step()?)?.join(&file);

        let errors = self.encode(&probe, target, metadata.len(), (&input, &output), &name, cx)?;
        // Only pictures are read whole, to look at what ffmpeg does not report.
        let image = (probe.still || probe.animated_image())
            .then(|| fs::read(&input))
            .transpose()?;
        let image = image.as_deref();
        let without_camera_data =
            self.camera_data_lost(&probe, target, (&input, image), &output, work, cx)?;

        let lost = self.losses(&probe, target, (&input, image), &output, &errors, &name, cx)?;
        let mut original = self.original;
        if !lost.is_empty() {
            log::warn!(
                "Keeping the original of '{}', since it lacks {}",
                file.display(),
                lost.join(", ")
            );
            original = Original::Keep;
        }
        if probe.count("data") > 0 {
            log::debug!("The data tracks of '{name}', such as timecode, are not converted");
        }

        // Later steps file by date, which must stay that of the source.
        if let Err(error) = metadata
            .modified()
            .and_then(|modified| {
                File::options()
                    .write(true)
                    .open(&output)?
                    .set_modified(modified)
            })
        {
            log::warn!("Cannot give '{}' the date of '{name}': {error}", output.display());
        }
        let mut note = format!("converted '{name}' to {}", file.display());
        if without_camera_data {
            note.push_str(" (without camera data)");
        }
        Ok(Done {
            incomplete: !lost.is_empty(),
            note,
            files: vec![Item { path: output, home: item.home.clone() }],
            left: Vec::new(),
            original: Some(original),
        })
    }

    fn missing_programs(&self, tools: &ToolsConfig) -> Vec<String> {
        [("tools.ffmpeg", &tools.ffmpeg), ("tools.ffprobe", &tools.ffprobe)]
            .into_iter()
            .filter_map(|(setting, program)| not_found(setting, program))
            .collect()
    }
}

impl fmt::Display for Convert {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("convert")?;
        if let Some((_, name)) = &self.to {
            write!(f, " to {name}")?;
        }
        if let Some(width) = self.max_width {
            write!(f, ", at most {width} wide")?;
        }
        if let Some(height) = self.max_height {
            write!(f, ", at most {height} high")?;
        }
        if let Some(size) = self.max_size {
            write!(f, ", at most {}", ByteSize(size))?;
        }
        if self.quality == Quality::Low {
            f.write_str(", low quality")?;
        }
        if self.normalize {
            f.write_str(", even loudness")?;
        }
        if self.strip_metadata {
            f.write_str(", without metadata")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert::testing::{Folder, apply, config, generate, has_ffmpeg};

    #[test]
    fn options_that_cannot_work_are_refused() {
        let error = |config: &ConvertConfig| Convert::compile(config).unwrap_err();
        let unknown = error(&config("docx"));
        assert!(unknown.contains("docx") && unknown.contains("mp4, mkv"), "{unknown}");

        let mut zero = config("mp4");
        zero.max_width = Some(0);
        assert!(error(&zero).contains("max_width"));
        let mut zero = config("mp4");
        zero.max_size = Some(ByteSize(0));
        assert!(error(&zero).contains("max_size"));

        let mut sound = config("mp3");
        sound.max_height = Some(100);
        assert!(error(&sound).contains("max_height"));

        let mut silent = config("png");
        silent.normalize = true;
        assert!(error(&silent).contains("normalize"));

        let mut nothing = config("mp4");
        nothing.to = None;
        assert!(error(&nothing).contains("nothing to do"));
        nothing.strip_metadata = true;
        assert!(Convert::compile(&nothing).is_ok());
    }

    #[test]
    fn a_video_is_fitted_into_max_size_and_keeps_its_date() {
        if !has_ffmpeg() {
            return;
        }
        let folder = Folder::new();
        // An odd size and a `%` in the name, both of which ffmpeg trips over.
        let source = folder.0.join("50%d off.mkv");
        generate(
            &["-f", "lavfi", "-i", "testsrc2=size=641x361:rate=30:duration=4", "-c:v", "ffv1"],
            &source,
        );
        let mut options = config("mp4");
        options.max_size = Some(ByteSize(200_000));
        let work = Work::new(&folder.0);
        let result = apply(&options, &source, &work);
        assert_eq!(result.path.file_name(), Some(OsStr::new("50%d off.mp4")));
        assert!(
            fs::metadata(&result.path)
                .unwrap()
                .len()
                <= 200_000
        );
        assert_eq!(
            fs::metadata(&result.path)
                .unwrap()
                .modified()
                .unwrap(),
            fs::metadata(&source)
                .unwrap()
                .modified()
                .unwrap()
        );
    }

    #[test]
    fn a_transparent_picture_becomes_a_jpg_and_stays_one() {
        if !has_ffmpeg() {
            return;
        }
        let folder = Folder::new();
        let source = folder.0.join("dot.png");
        generate(
            &["-f", "lavfi", "-i", "color=c=red@0.0:size=33x17,format=rgba", "-frames:v", "1"],
            &source,
        );
        let work = Work::new(&folder.0);
        let jpg = apply(&config("jpg"), &source, &work);
        assert_eq!(jpg.path.extension(), Some(OsStr::new("jpg")));
        assert!(fs::metadata(&jpg.path).unwrap().len() > 0);
        assert_eq!(apply(&config("jpeg"), &jpg.path, &work).path, jpg.path);
    }
}
