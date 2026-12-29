//! `rocas get`: downloads links into a folder.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::{fs, path};

use rocas_actions::download::{self, Via};
use rocas_actions::{Context, Failure, Work};
use rocas_engine::config::Config;
use rocas_engine::error::AppError;
use rocas_system::mover::{self, Placed};
use rocas_system::paths;

use super::cancel_on_quit;

/// `rocas get <URL>... [--to <FOLDER>] [--audio]`: downloads links into the
/// folder, or `download.folder`.
pub fn get(
    config: &Config,
    urls: &[String],
    to: Option<PathBuf>,
    audio: bool,
) -> Result<(), AppError> {
    let folder = to.map_or_else(|| config.download.folder(), |to| paths::expand_home(&to));
    let folder = path::absolute(folder)?;
    fs::create_dir_all(&folder)
        .map_err(|error| format!("cannot create the folder '{}': {error}", folder.display()))?;
    let cancel = cancel_on_quit()?;
    let cx = Context {
        tools: &config.tools,
        download: &config.download,
        cancel: &cancel,
        placing: &|_| {},
    };
    let work = Work::new(&folder);
    let mut failed = 0;

    for url in urls {
        if cancel.is_cancelled() {
            break;
        }
        match get_one(url, audio, &folder, config, &work, &cx) {
            Ok(()) => {},
            Err(Failure::Cancelled) => break,
            Err(failure) => {
                log::error!("{url}: {failure}");
                failed += 1;
            },
        }
    }

    if cancel.is_cancelled() {
        return Err(AppError::Message("stopped".into()));
    }
    if failed > 0 {
        return Err(AppError::Message(format!("{failed} of {} link(s) failed", urls.len())));
    }
    Ok(())
}

fn get_one(
    url: &str,
    audio: bool,
    folder: &Path,
    config: &Config,
    work: &Work,
    cx: &Context<'_>,
) -> Result<(), Failure> {
    let step = work.step()?;
    for file in download::fetch(url, Via::Auto, audio, &step, cx)? {
        let name = file
            .file_name()
            .ok_or_else(|| Failure::Failed("the download has no name".into()))?;
        match mover::move_to(&file, folder, name, config.misc.on_conflict)? {
            // A closed pipe must not stop the remaining downloads.
            Placed::At(to) => {
                let _ = writeln!(io::stdout(), "{}", to.display());
            },
            Placed::Skipped => log::warn!(
                "Not saved: '{}' already has a file named '{}' (misc.on_conflict = \"skip\")",
                folder.display(),
                name.display()
            ),
        }
    }
    Ok(())
}
