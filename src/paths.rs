use anyhow::{Context, Result, ensure};
use clash_verge_service_ipc::{OwnerCredentials, OwnerIdentity};
use std::{
    env, fs,
    os::unix::fs::MetadataExt,
    path::PathBuf,
};

const APP_ID: &str = "io.github.clash-verge-rev.clash-verge-rev";
const CORE_NAME: &str = "verge-mihomo";

pub fn home_dir() -> Result<PathBuf> {
    let home = PathBuf::from(env::var_os("HOME").context("HOME is not set")?);
    ensure!(home.is_absolute(), "HOME must be an absolute path");
    Ok(home)
}

/// XDG base directory values must be absolute. Invalid values fall back to defaults.
fn xdg_base_dir(value: Option<std::ffi::OsString>, fallback: PathBuf) -> PathBuf {
    match value.map(PathBuf::from) {
        Some(path) if path.is_absolute() => path,
        _ => fallback,
    }
}

pub fn data_home() -> Result<PathBuf> {
    Ok(xdg_base_dir(
        env::var_os("XDG_DATA_HOME"),
        home_dir()?.join(".local/share"),
    ))
}

pub fn app_data_dir() -> Result<PathBuf> {
    let path = data_home()?.join(APP_ID);
    let canonical = fs::canonicalize(&path)
        .with_context(|| format!("application data directory does not exist: {}", path.display()))?;
    let meta = fs::metadata(&canonical)?;
    let uid = unsafe { libc::geteuid() };
    ensure!(meta.uid() == uid, "application data directory is not owned by the current user");
    Ok(canonical)
}

pub fn credentials() -> Result<OwnerCredentials> {
    let uid = unsafe { libc::geteuid() };
    let gid = unsafe { libc::getegid() };
    Ok(OwnerCredentials {
        identity: OwnerIdentity::Unix { uid, gid },
        app_data_dir: app_data_dir()?.to_string_lossy().into_owned(),
        token: None,
    })
}

pub fn approved_core_path() -> Result<PathBuf> {
    let paths = clash_verge_service_ipc::service_paths()
        .context("cannot resolve paths from Clash Verge service IPC")?;
    Ok(paths.core_dir().join(CORE_NAME))
}

pub fn require_unprivileged_user() -> Result<()> {
    ensure!(unsafe { libc::geteuid() } != 0, "do not run this CLI with sudo; run it as your desktop user");
    Ok(())
}

pub fn default_config_path() -> Result<PathBuf> {
    Ok(app_data_dir()?.join("clash-verge.yaml"))
}

