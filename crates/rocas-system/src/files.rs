//! Writing a file so that nobody ever sees half of it.

use std::fs;
use std::io::{self, Write as _};
use std::path::Path;

/// Writes next to `path` and renames over it, so a reader (or a running rocas
/// reloading its config) never sees half a file. Keeps its permissions.
pub fn write_atomically(path: &Path, text: &str) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let temp = path.with_extension("toml.tmp");
    let write = || -> io::Result<()> {
        let mut file = fs::File::create(&temp)?;
        if let Ok(old) = fs::metadata(path) {
            file.set_permissions(old.permissions())?;
        }
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        fs::rename(&temp, path)
    };
    write().inspect_err(|_| {
        let _ = fs::remove_file(&temp);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_a_new_file_and_replaces_an_old_one() {
        let dir = std::env::temp_dir().join(format!("rocas-setup-{}", std::process::id()));
        let path = dir.join("nested").join("rocas.toml");

        write_atomically(&path, "first\n").expect("creates the parent directories");
        assert_eq!(fs::read_to_string(&path).expect("file exists"), "first\n");
        write_atomically(&path, "second\n").expect("replaces the file");
        assert_eq!(fs::read_to_string(&path).expect("file exists"), "second\n");
        assert!(!path.with_extension("toml.tmp").exists());

        fs::remove_dir_all(&dir).expect("cleanup");
    }
}
