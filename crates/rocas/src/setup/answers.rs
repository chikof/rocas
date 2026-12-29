//! What the wizard collects, and the defaults it starts from.

use std::path::{Path, PathBuf};

use rocas_actions::kind::Kind;
use rocas_system::mover::OnConflict;

/// The folders the presets point at.
#[derive(Debug, Clone)]
pub struct Dirs {
    pub downloads: PathBuf,
    pub documents: PathBuf,
    pub pictures: PathBuf,
    pub videos: PathBuf,
    pub audio: PathBuf,
}

impl Dirs {
    /// The OS folders; one the OS does not define becomes a name under the
    /// home directory (or relative, without one).
    pub fn detect() -> Self {
        let home = dirs::home_dir();
        let under_home = |name: &str| {
            home.as_ref()
                .map_or_else(|| PathBuf::from(name), |h| h.join(name))
        };
        Self {
            downloads: dirs::download_dir().unwrap_or_else(|| under_home("Downloads")),
            documents: dirs::document_dir().unwrap_or_else(|| under_home("Documents")),
            pictures: dirs::picture_dir().unwrap_or_else(|| under_home("Pictures")),
            videos: dirs::video_dir().unwrap_or_else(|| under_home("Videos")),
            audio: dirs::audio_dir().unwrap_or_else(|| under_home("Music")),
        }
    }
}

/// One preset rule; only `enabled` ones reach the config file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleChoice {
    pub name: &'static str,
    pub kind: Kind,
    /// A template, as the config file holds it.
    pub destination: String,
    pub enabled: bool,
    /// Unpack into the destination and trash the archive; only offered for
    /// [`Kind::Archive`].
    pub extract: bool,
}

/// Everything the wizard asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answers {
    pub watch_paths: Vec<PathBuf>,
    pub recursive: bool,
    pub rules: Vec<RuleChoice>,
    pub on_conflict: OnConflict,
    pub start_on_boot: bool,
    /// Only asked in builds with the `self-update` feature.
    pub check_for_updates: bool,
}

impl Answers {
    pub fn defaults(dirs: &Dirs) -> Self {
        Self {
            watch_paths: vec![dirs.downloads.clone()],
            recursive: false,
            rules: vec![
                preset("Documents", Kind::Document, &dirs.documents),
                preset("Images", Kind::Image, &dirs.pictures),
                preset("Videos", Kind::Video, &dirs.videos),
                preset("Audio", Kind::Audio, &dirs.audio),
                preset("Archives", Kind::Archive, &dirs.downloads.join("Archives")),
                preset("Installers", Kind::Installer, &dirs.downloads.join("Installers")),
            ],
            on_conflict: OnConflict::Rename,
            start_on_boot: false,
            check_for_updates: true,
        }
    }
}

fn preset(name: &'static str, kind: Kind, folder: &Path) -> RuleChoice {
    RuleChoice {
        name,
        kind,
        destination: literal(folder),
        enabled: true,
        extract: false,
    }
}

/// The destination template that means exactly `folder`.
pub fn literal(folder: &Path) -> String {
    folder
        .to_string_lossy()
        .replace('{', "{{")
        .replace('}', "}}")
}

#[cfg(test)]
pub fn test_dirs() -> Dirs {
    let root = PathBuf::from("/home/u");
    Dirs {
        downloads: root.join("Downloads"),
        documents: root.join("Documents"),
        pictures: root.join("Pictures"),
        videos: root.join("Videos"),
        audio: root.join("Music"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn braces_in_a_folder_name_are_not_placeholders() {
        let mut dirs = test_dirs();
        dirs.documents = PathBuf::from("/data/{year}");
        assert_eq!(Answers::defaults(&dirs).rules[0].destination, "/data/{{year}}");
    }

    #[test]
    fn defaults_watch_downloads_and_enable_every_preset() {
        let answers = Answers::defaults(&test_dirs());
        assert_eq!(answers.watch_paths, [PathBuf::from("/home/u/Downloads")]);
        assert_eq!(
            answers
                .rules
                .iter()
                .map(|r| r.name)
                .collect::<Vec<_>>(),
            ["Documents", "Images", "Videos", "Audio", "Archives", "Installers"]
        );
        assert!(answers.rules.iter().all(|r| r.enabled));
        assert!(answers.rules.iter().all(|r| !r.extract));
        assert_eq!(
            PathBuf::from(&answers.rules[4].destination),
            PathBuf::from("/home/u/Downloads/Archives")
        );
    }
}
