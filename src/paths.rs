//! Where Carte keeps things on disk: everything lives in one private folder.

use anyhow::{Context, Result};
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
};

/// `~/.carte`, or `$CARTE_HOME`.
pub fn home() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os("CARTE_HOME") {
        return Ok(dir.into());
    }
    let home = std::env::var_os("HOME").context("HOME is not set")?;
    Ok(Path::new(&home).join(".carte"))
}

pub fn config_file() -> Result<PathBuf> {
    Ok(home()?.join("config.toml"))
}

/// Holds one socket for each running browser. Only you can open the folder,
/// which is what keeps other users of the machine away from your browser.
pub fn run_dir() -> Result<PathBuf> {
    let dir = home()?.join("run");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .with_context(|| format!("could not create {}", dir.display()))?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))
        .with_context(|| format!("could not make {} private", dir.display()))?;
    Ok(dir)
}
