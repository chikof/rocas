//! What the tests of several modules of `convert` share.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use rocas_system::process::{self, Cancel};

use super::{Convert, ConvertConfig};
use crate::action::{Action, Context, Done, Failure, Item};
use crate::settings::{DownloadConfig, ToolsConfig};
use crate::work::Work;

pub(super) fn config(to: &str) -> ConvertConfig {
    ConvertConfig::from(to.to_string())
}

pub(super) fn convert(config: &ConvertConfig) -> Convert {
    Convert::compile(config).unwrap()
}

/// A folder for one test, removed when dropped.
pub(super) struct Folder(pub(super) PathBuf);

impl Folder {
    pub(super) fn new() -> Self {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("rocas-media-{}-{n}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub(super) fn write(&self, name: &str, content: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, content).unwrap();
        path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Whether ffmpeg is there for the tests that run it.
pub(super) fn has_ffmpeg() -> bool {
    let found = ["ffmpeg", "ffprobe"]
        .iter()
        .all(|tool| process::find(Path::new(tool)).is_some());
    if !found {
        eprintln!("skipped: ffmpeg and ffprobe are not on PATH");
    }
    found
}

pub(super) fn generate(args: &[&str], output: &Path) {
    let mut command = Command::new("ffmpeg");
    command
        .args(["-nostdin", "-v", "error", "-y"])
        .args(args)
        .arg(output);
    process::run(&mut command, std::time::Duration::from_secs(60), &Cancel::default()).unwrap();
}

pub(super) fn with_context<T>(f: impl FnOnce(&Context<'_>) -> T) -> T {
    let tools = ToolsConfig::default();
    let download = DownloadConfig::default();
    let cancel = Cancel::default();
    f(&Context {
        tools: &tools,
        download: &download,
        cancel: &cancel,
        placing: &|_| {},
    })
}

pub(super) fn try_convert(
    options: &ConvertConfig,
    source: &Path,
    work: &Work,
) -> Result<Done, Failure> {
    let item = Item {
        path: source.to_path_buf(),
        home: source.parent().unwrap().to_path_buf(),
    };
    with_context(|cx| convert(options).run(&item, work, cx))
}

pub(super) fn apply(options: &ConvertConfig, source: &Path, work: &Work) -> Item {
    let mut done = try_convert(options, source, work).unwrap();
    assert_eq!(done.files.len(), 1);
    done.files.remove(0)
}
