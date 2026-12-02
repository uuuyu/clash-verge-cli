use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    env,
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::PathBuf,
};

#[derive(Debug, Serialize, Deserialize)]
pub struct SavedSession {
    pub generation: u64,
    pub token: String,
}

pub fn state_path() -> Result<PathBuf> {
    let home = PathBuf::from(env::var_os("HOME").context("HOME is not set")?);
    ensure!(home.is_absolute(), "HOME must be an absolute path");
    let fallback = home.join(".local/state");
    let base = match env::var_os("XDG_STATE_HOME").map(PathBuf::from) {
        Some(path) if path.is_absolute() => path,
        _ => fallback,
    };
    Ok(base.join("clash-verge-cli"))
}

pub fn state_dir() -> Result<PathBuf> {
    let path = state_path()?;
    fs::create_dir_all(&path)?;
    let metadata = fs::symlink_metadata(&path)
        .with_context(|| format!("cannot inspect CLI state directory: {}", path.display()))?;
    ensure!(metadata.file_type().is_dir(), "CLI state directory must be a real directory");
    ensure!(
        metadata.uid() == unsafe { libc::geteuid() },
        "CLI state directory is not owned by the current user"
    );
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
    Ok(path)
}

fn session_file() -> Result<PathBuf> {
    Ok(state_dir()?.join("session.json"))
}

pub fn save_session(session: &SavedSession) -> Result<()> {
    let path = session_file()?;
    let tmp = path.with_extension("json.tmp");
    let bytes = serde_json::to_vec_pretty(session)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    fs::rename(&tmp, &path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    Ok(())
}

pub fn load_session() -> Result<SavedSession> {
    let path = session_file()?;
    let bytes = fs::read(&path)
        .with_context(|| format!("no CLI-owned session file at {}; start with this CLI first", path.display()))?;
    Ok(serde_json::from_slice(&bytes)?)
}

pub fn remove_session() -> Result<()> {
    let path = session_file()?;
    if path.exists() {
        fs::remove_file(path)?;
    }
    Ok(())
}
