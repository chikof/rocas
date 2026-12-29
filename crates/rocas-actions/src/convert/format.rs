//! What `convert` can write, and what each of those formats can hold.

use std::path::Path;

/// What `convert` can write, by the name used in `to`.
pub(super) const FORMATS: [(&str, Format); 19] = [
    ("mp4", Format::Mp4),
    ("mkv", Format::Mkv),
    ("mov", Format::Mov),
    ("webm", Format::Webm),
    ("avi", Format::Avi),
    ("gif", Format::Gif),
    ("mp3", Format::Mp3),
    ("m4a", Format::M4a),
    ("aac", Format::Aac),
    ("ogg", Format::Ogg),
    ("opus", Format::Opus),
    ("wav", Format::Wav),
    ("flac", Format::Flac),
    ("png", Format::Png),
    ("jpg", Format::Jpg),
    ("webp", Format::Webp),
    ("avif", Format::Avif),
    ("bmp", Format::Bmp),
    ("tiff", Format::Tiff),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Format {
    Mp4,
    Mkv,
    Mov,
    Webm,
    Avi,
    Gif,
    Mp3,
    M4a,
    Aac,
    Ogg,
    Opus,
    Wav,
    Flac,
    Png,
    Jpg,
    Webp,
    Avif,
    Bmp,
    Tiff,
}

impl Format {
    pub(super) fn from_extension(extension: &str) -> Option<Self> {
        let lower = extension.to_ascii_lowercase();
        let name = match lower.as_str() {
            "jpeg" => "jpg",
            "tif" => "tiff",
            other => other,
        };
        FORMATS
            .iter()
            .find(|(known, _)| *known == name)
            .map(|(_, format)| *format)
    }

    pub(super) fn of(path: &Path) -> Option<Self> {
        Self::from_extension(path.extension()?.to_str()?)
    }

    pub(super) const fn is_sound(self) -> bool {
        matches!(
            self,
            Self::Mp3 | Self::M4a | Self::Aac | Self::Ogg | Self::Opus | Self::Wav | Self::Flac
        )
    }

    pub(super) const fn is_picture(self) -> bool {
        matches!(self, Self::Png | Self::Jpg | Self::Webp | Self::Avif | Self::Bmp | Self::Tiff)
    }

    /// Whether `max_size` can be met by planning a bitrate from the duration.
    pub(super) const fn has_bitrate(self) -> bool {
        !self.is_picture() && !matches!(self, Self::Gif | Self::Wav | Self::Flac)
    }

    /// Video codecs that can be copied into this container.
    pub(super) const fn video_codecs(self) -> &'static [&'static str] {
        match self {
            Self::Mp4 | Self::Mov => &["h264", "hevc", "av1"],
            Self::Mkv => {
                &["h264", "hevc", "vp8", "vp9", "av1", "mpeg4", "mpeg2video", "prores", "theora"]
            },
            Self::Webm => &["vp8", "vp9", "av1"],
            Self::Avi => &["mpeg4", "mjpeg"],
            _ => &[],
        }
    }

    /// Sound codecs that can be copied into this container.
    pub(super) const fn audio_codecs(self) -> &'static [&'static str] {
        match self {
            Self::Mp4 | Self::Mov => &["aac", "mp3", "ac3"],
            Self::Mkv => &[
                "aac",
                "mp3",
                "ac3",
                "eac3",
                "dts",
                "truehd",
                "opus",
                "vorbis",
                "flac",
                "alac",
                "pcm_s16le",
                "pcm_s24le",
            ],
            Self::Webm => &["opus", "vorbis"],
            Self::Avi => &["mp3", "ac3"],
            Self::Mp3 => &["mp3"],
            Self::M4a => &["aac", "alac"],
            Self::Aac => &["aac"],
            Self::Ogg => &["vorbis", "opus"],
            Self::Opus => &["opus"],
            Self::Wav => &["pcm_u8", "pcm_s16le", "pcm_s24le", "pcm_s32le", "pcm_f32le"],
            Self::Flac => &["flac"],
            _ => &[],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jpeg_and_tif_are_the_usual_formats() {
        assert_eq!(Format::from_extension("JPEG"), Some(Format::Jpg));
        assert_eq!(Format::from_extension("tif"), Some(Format::Tiff));
        assert_eq!(Format::from_extension("heic"), None);
    }
}
