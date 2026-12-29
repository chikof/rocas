//! The sections of the config file that actions read.

use std::path::PathBuf;
use std::time::Duration;

use rocas_system::paths;

use crate::size::ByteSize;

/// Builds a section whose fields all have defaults, for when its table is
/// absent from every source. The field attributes stay the only place a
/// default is written down.
pub fn all_defaults<T: forgeconf::FromNode>() -> T {
    forgeconf::from_str("", forgeconf::FileFormat::Toml)
        .expect("every field of the section has a default")
}

/// The programs rocas calls. A bare name is looked up on PATH.
#[derive(Debug, Clone, PartialEq, forgeconf::Config)]
pub struct ToolsConfig {
    /// ffmpeg, for `convert`
    #[config(default = "ffmpeg")]
    pub ffmpeg: PathBuf,

    /// ffprobe, which comes with ffmpeg
    #[config(default = "ffprobe")]
    pub ffprobe: PathBuf,

    /// yt-dlp, for downloads from video and music sites
    #[config(default = "yt-dlp")]
    pub yt_dlp: PathBuf,

    /// curl, for direct downloads and updates; the one the OS ships by default
    pub curl: Option<PathBuf>,

    /// Stop a program that runs longer than this; one hour unless set
    pub timeout: Option<Duration>,
}

impl ToolsConfig {
    /// How long a program may run.
    pub fn timeout(&self) -> Duration {
        self.timeout
            .unwrap_or(Duration::from_hours(1))
    }
}

impl Default for ToolsConfig {
    fn default() -> Self {
        all_defaults()
    }
}

/// `rocas get` and the `download` action.
#[derive(Debug, Clone, PartialEq, forgeconf::Config)]
pub struct DownloadConfig {
    /// Where downloads go; defaults to your Downloads directory
    pub folder: Option<PathBuf>,

    /// Refuse files larger than this
    #[config(default = "4 GB")]
    pub max_size: ByteSize,

    /// Highest video resolution to pick, in lines
    #[config(default = 1080)]
    pub max_height: u32,

    /// Extra yt-dlp options, such as --cookies-from-browser=firefox
    pub args: Vec<String>,
}

impl Default for DownloadConfig {
    fn default() -> Self {
        all_defaults()
    }
}

impl DownloadConfig {
    /// The configured folder, else the OS Downloads directory.
    pub fn folder(&self) -> PathBuf {
        self.folder
            .as_deref()
            .map_or_else(paths::downloads_dir, paths::expand_home)
    }
}
