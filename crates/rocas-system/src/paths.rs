//! Where rocas finds and keeps its files.

use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

static CONFIG_FILE: OnceLock<PathBuf> = OnceLock::new();

/// Uses `path` as the config file (`--config`). Only the first call counts;
/// it must come before anything asks for [`config_file`].
pub fn set_config_file(path: PathBuf) {
    let _ = CONFIG_FILE.set(path);
}

/// The config file: `--config`, else [`default_config_file`].
pub fn config_file() -> PathBuf {
    CONFIG_FILE
        .get_or_init(default_config_file)
        .clone()
}

/// `rocas/rocas.toml` in the OS config directory.
pub fn default_config_file() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("rocas")
        .join("rocas.toml")
}

/// The directory of [`config_file`]; the log, the history and the lock live
/// here unless `misc.state_dir` says otherwise.
pub fn config_dir() -> PathBuf {
    config_file()
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}

/// The OS Downloads directory.
pub fn downloads_dir() -> PathBuf {
    dirs::download_dir()
        .or_else(|| dirs::home_dir().map(|home| home.join("Downloads")))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// `~` and `~/x` mean the home directory, as in a shell; anything else is
/// returned as it is.
pub fn expand_home(path: &Path) -> PathBuf {
    let Some(rest) = path
        .to_str()
        .and_then(|text| text.strip_prefix('~'))
        .filter(|rest| rest.is_empty() || rest.starts_with(['/', '\\']))
    else {
        return path.to_path_buf();
    };
    dirs::home_dir()
        .map_or_else(|| path.to_path_buf(), |home| home.join(rest.trim_start_matches(['/', '\\'])))
}

/// Whether two parts of a path name the same thing; on Windows case does not
/// matter.
pub fn same_part(a: Component<'_>, b: Component<'_>) -> bool {
    if cfg!(windows) {
        let a = a.as_os_str().to_string_lossy();
        let b = b.as_os_str().to_string_lossy();
        a.chars()
            .flat_map(char::to_lowercase)
            .eq(b.chars().flat_map(char::to_lowercase))
    } else {
        a == b
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tilde_expands_to_home() {
        let home = dirs::home_dir().expect("tests run with a home directory");
        assert_eq!(expand_home(Path::new("~")), home.join(""));
        assert_eq!(expand_home(Path::new("~/Pictures")), home.join("Pictures"));
        assert_eq!(expand_home(Path::new("~other")), PathBuf::from("~other"));
        assert_eq!(expand_home(Path::new("/a/~")), PathBuf::from("/a/~"));
    }
}
