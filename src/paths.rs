//! Where Pageboy keeps things on disk: everything lives in one private folder.

use anyhow::{Context, Result};
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
};

/// `~/.pageboy`, or `$PAGEBOY_HOME`. Until `~/.pageboy` is a folder, a `~/.carte`
/// (where Carte, the old name, kept things) is used instead. Nothing in it is
/// moved, copied or deleted; only its `run` folder is written to, as before.
/// Chosen once for each run of the program.
pub fn home() -> Result<PathBuf> {
    static CHOSEN: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    // An error (no `HOME`) is not kept, so that it reads the same each time.
    if let Some(dir) = CHOSEN.get_or_init(|| choose().ok()) {
        return Ok(dir.clone());
    }
    choose()
}

fn choose() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os("PAGEBOY_HOME") {
        return Ok(dir.into());
    }
    let home = PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?);
    let (dir, old) = folder(&home, |path| path.is_dir());
    if let Some(old) = old {
        eprintln!("pageboy: reading {}, the old Carte folder, as {} does not exist yet", old.display(), dir.display());
    }
    Ok(dir)
}

/// The new folder, or the old one while only that exists. The second item
/// names the old one when it was chosen.
fn folder(home: &Path, is_folder: impl Fn(&Path) -> bool) -> (PathBuf, Option<PathBuf>) {
    let new = home.join(".pageboy");
    let old = home.join(".carte");
    match (is_folder(&new), is_folder(&old)) {
        (false, true) => (old.clone(), Some(old)),
        _ => (new, None),
    }
}

pub fn config_file() -> Result<PathBuf> {
    Ok(home()?.join("config.toml"))
}

/// Holds one socket for each running browser. Only you can open the folder,
/// which is what keeps other users of the machine away from your browser.
pub fn run_dir() -> Result<PathBuf> {
    private("run")
}

/// Holds the socket where an agent on this machine finds a browser elsewhere. Not in `run`, whose sockets are all
/// taken for browsers.
pub fn remote_dir() -> Result<PathBuf> {
    private("remote")
}

fn private(name: &str) -> Result<PathBuf> {
    let dir = home()?.join(name);
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .with_context(|| format!("could not create {}", dir.display()))?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))
        .with_context(|| format!("could not make {} private", dir.display()))?;
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::folder;
    use std::{
        ffi::OsStr,
        path::{Path, PathBuf},
    };

    /// A disk that holds only the folders named, wherever they are.
    fn disk(names: &[&str]) -> impl Fn(&Path) -> bool {
        move |path| path.file_name().is_some_and(|n| names.iter().any(|name| n == OsStr::new(name)))
    }

    #[test]
    fn the_new_folder_is_used_once_it_exists() {
        assert_eq!(folder(Path::new("/h"), disk(&[".pageboy"])), (PathBuf::from("/h/.pageboy"), None));
        assert_eq!(folder(Path::new("/h"), disk(&[".pageboy", ".carte"])), (PathBuf::from("/h/.pageboy"), None));
    }

    #[test]
    fn the_old_folder_is_read_while_only_it_exists() {
        assert_eq!(
            folder(Path::new("/h"), disk(&[".carte"])),
            (PathBuf::from("/h/.carte"), Some(PathBuf::from("/h/.carte")))
        );
    }

    #[test]
    fn with_neither_folder_the_new_one_is_named() {
        assert_eq!(folder(Path::new("/h"), disk(&[])), (PathBuf::from("/h/.pageboy"), None));
    }
}
