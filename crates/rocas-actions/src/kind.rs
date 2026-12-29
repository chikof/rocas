//! Kinds of file, told apart by extension.

use std::path::Path;

/// What a file is, going by its extension. Used by the `kinds` condition of a
/// rule and by the presets of the setup wizard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, forgeconf::Config)]
#[config(rename_all = "lowercase")]
pub enum Kind {
    Image,
    Video,
    Audio,
    Document,
    Archive,
    Installer,
    /// Files that hold web links: .url, .webloc, .desktop.
    Link,
}

impl Kind {
    pub const ALL: [Self; 7] = [
        Self::Image,
        Self::Video,
        Self::Audio,
        Self::Document,
        Self::Archive,
        Self::Installer,
        Self::Link,
    ];

    /// The name used in the config file.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Video => "video",
            Self::Audio => "audio",
            Self::Document => "document",
            Self::Archive => "archive",
            Self::Installer => "installer",
            Self::Link => "link",
        }
    }

    /// Lower-case extensions without the dot.
    pub const fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::Image => &[
                "jpg", "jpeg", "png", "gif", "webp", "svg", "heic", "heif", "avif", "bmp", "tif",
                "tiff", "jxl", "ico", "raw", "cr2", "nef", "arw", "dng",
            ],
            // No "ts": such a file is far more often TypeScript than video.
            Self::Video => &[
                "mp4", "mkv", "mov", "avi", "webm", "m4v", "wmv", "flv", "mpg", "mpeg", "3gp",
                "ogv",
            ],
            Self::Audio => &[
                "mp3", "flac", "wav", "ogg", "oga", "m4a", "opus", "aac", "wma", "aiff", "aif",
                "mid", "midi",
            ],
            Self::Document => &[
                "pdf", "doc", "docx", "odt", "txt", "md", "rtf", "xls", "xlsx", "ods", "ppt",
                "pptx", "odp", "csv", "epub", "mobi",
            ],
            Self::Archive => &[
                "zip", "tar", "gz", "tgz", "xz", "txz", "bz2", "tbz2", "tbz", "zst", "tzst", "7z",
                "rar",
            ],
            Self::Installer => {
                &["deb", "rpm", "appimage", "dmg", "pkg", "exe", "msi", "msix", "flatpakref", "apk"]
            },
            Self::Link => &["url", "webloc", "desktop"],
        }
    }

    /// Whether `path` has one of this kind's extensions, in any case.
    pub fn contains(self, path: &Path) -> bool {
        path.extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| {
                self.extensions()
                    .iter()
                    .any(|known| known.eq_ignore_ascii_case(ext))
            })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn the_last_extension_decides_in_any_case() {
        assert!(Kind::Image.contains(Path::new("/in/IMG_1.JPG")));
        assert!(Kind::Installer.contains(Path::new("tool.AppImage")));
        assert!(Kind::Archive.contains(Path::new("site.tar.gz")));
        assert!(!Kind::Image.contains(Path::new("photo.jpg.zip")));
        assert!(!Kind::Image.contains(Path::new("jpg")));
        assert!(!Kind::Link.contains(Path::new(".url")));
    }

    #[test]
    fn typescript_is_not_a_video() {
        assert!(!Kind::Video.contains(Path::new("main.ts")));
    }

    #[test]
    fn no_extension_belongs_to_two_kinds() {
        let mut seen = HashSet::new();
        for kind in Kind::ALL {
            for ext in kind.extensions() {
                assert!(seen.insert(ext), "{ext} is listed twice");
            }
        }
    }
}
