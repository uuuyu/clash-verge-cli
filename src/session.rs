use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    env,
    ffi::{CString, OsStr},
    fs::{self, File},
    io::Write,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{ffi::OsStrExt, fs::MetadataExt},
    },
    path::{Component, Path, PathBuf},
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

fn cstring(value: &OsStr) -> Result<CString> {
    CString::new(value.as_bytes()).context("path contains a NUL byte")
}

fn open_dir_at(parent: &File, name: &OsStr) -> Result<File> {
    let name = cstring(name)?;
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn check_directory(directory: &File, path: &Path, final_state_dir: bool) -> Result<()> {
    let metadata = directory.metadata()?;
    ensure!(metadata.is_dir(), "{} is not a directory", path.display());
    let uid = unsafe { libc::geteuid() };
    let root_owner = metadata.uid() == 0;
    ensure!(
        directory_owner_is_trusted(metadata.uid(), uid),
        "directory {} is not owned by the current user or root",
        path.display()
    );
    let mode = metadata.mode() & 0o7777;
    if final_state_dir {
        ensure!(
            metadata.uid() == uid,
            "CLI state directory is not owned by the current user"
        );
        if mode != 0o700 {
            let result = unsafe { libc::fchmod(directory.as_raw_fd(), 0o700) };
            if result < 0 {
                return Err(std::io::Error::last_os_error())
                    .context("cannot set CLI state directory permissions to 0700");
            }
            ensure!(
                directory.metadata()?.mode() & 0o7777 == 0o700,
                "cannot secure CLI state directory permissions"
            );
        }
    } else {
        let writable_by_others = mode & 0o022 != 0;
        let root_sticky_shared = root_owner && mode & libc::S_ISVTX as u32 != 0;
        ensure!(
            !writable_by_others || root_sticky_shared,
            "ancestor directory {} is writable by other users",
            path.display()
        );
    }
    Ok(())
}

fn directory_owner_is_trusted(owner_uid: u32, effective_uid: u32) -> bool {
    owner_uid == 0 || owner_uid == effective_uid
}

fn open_absolute_dir(path: &Path, create_missing: bool) -> Result<File> {
    ensure!(path.is_absolute(), "directory path must be absolute");
    let mut current = File::open("/")?;
    let mut current_path = PathBuf::from("/");
    check_directory(&current, &current_path, false)?;
    for component in path.components() {
        let name = match component {
            Component::RootDir => continue,
            Component::Normal(name) => name,
            Component::CurDir => continue,
            Component::ParentDir | Component::Prefix(_) => {
                anyhow::bail!("directory path is not normalized")
            }
        };
        let next_path = current_path.join(name);
        let next = match open_dir_at(&current, name) {
            Ok(directory) => directory,
            Err(error)
                if create_missing
                    && error
                        .downcast_ref::<std::io::Error>()
                        .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
            {
                let name_c = cstring(name)?;
                let result = unsafe { libc::mkdirat(current.as_raw_fd(), name_c.as_ptr(), 0o700) };
                if result < 0 {
                    let mkdir_error = std::io::Error::last_os_error();
                    if mkdir_error.kind() != std::io::ErrorKind::AlreadyExists {
                        return Err(mkdir_error).with_context(|| {
                            format!("cannot create directory {}", next_path.display())
                        });
                    }
                }
                open_dir_at(&current, name).with_context(|| {
                    format!("cannot securely open directory {}", next_path.display())
                })?
            }
            Err(error) => {
                return Err(error).with_context(|| {
                    format!("cannot securely open directory {}", next_path.display())
                });
            }
        };
        check_directory(&next, &next_path, false)?;
        current = next;
        current_path = next_path;
    }
    Ok(current)
}

fn deepest_existing_parent(path: &Path) -> Result<(PathBuf, Vec<std::ffi::OsString>)> {
    let mut candidate = path.to_path_buf();
    let mut missing = Vec::new();
    loop {
        match fs::symlink_metadata(&candidate) {
            Ok(_) => {
                // Resolve user-configured symlinks once. All subsequent operations use
                // directory descriptors opened from this fixed, validated target.
                let resolved = fs::canonicalize(&candidate).with_context(|| {
                    format!(
                        "cannot resolve state directory parent {}",
                        candidate.display()
                    )
                })?;
                return Ok((resolved, missing));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let name = candidate
                    .file_name()
                    .context("state directory path has no final component")?
                    .to_os_string();
                missing.push(name);
                candidate = candidate
                    .parent()
                    .context("state directory path has no existing ancestor")?
                    .to_path_buf();
            }
            Err(error) => return Err(error.into()),
        }
    }
}

struct StateDir {
    directory: File,
    display_path: PathBuf,
}

impl StateDir {
    fn open(path: &Path) -> Result<Self> {
        ensure!(path.is_absolute(), "state directory path must be absolute");
        let parent = path
            .parent()
            .context("state directory path has no parent")?;
        let leaf = path
            .file_name()
            .context("state directory path has no name")?;
        let (resolved_parent, missing) = deepest_existing_parent(parent)?;
        let mut directory = open_absolute_dir(&resolved_parent, false)?;
        let mut actual = resolved_parent;
        for name in missing.into_iter().rev() {
            directory = create_or_open_dir(&directory, &actual, &name)?;
            actual.push(&name);
        }
        let state = match open_dir_at(&directory, leaf) {
            Ok(state) => state,
            Err(error)
                if error
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
            {
                let leaf_c = cstring(leaf)?;
                let result =
                    unsafe { libc::mkdirat(directory.as_raw_fd(), leaf_c.as_ptr(), 0o700) };
                if result < 0 {
                    let mkdir_error = std::io::Error::last_os_error();
                    if mkdir_error.kind() != std::io::ErrorKind::AlreadyExists {
                        return Err(mkdir_error).context("cannot create CLI state directory");
                    }
                }
                open_dir_at(&directory, leaf).context("cannot securely open CLI state directory")?
            }
            Err(error) => return Err(error).context("cannot securely open CLI state directory"),
        };
        let display_path = actual.join(leaf);
        check_directory(&state, &display_path, true)?;
        Ok(Self {
            directory: state,
            display_path,
        })
    }

    fn lock(&self, exclusive: bool) -> Result<SessionLock> {
        let name = cstring(OsStr::new(".session.lock"))?;
        let fd = unsafe {
            libc::openat(
                self.directory.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDWR | libc::O_CREAT | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0o600,
            )
        };
        if fd < 0 {
            return Err(std::io::Error::last_os_error()).context("cannot open CLI session lock");
        }
        let file = unsafe { File::from_raw_fd(fd) };
        let metadata = file.metadata()?;
        ensure!(metadata.is_file(), "CLI session lock is not a regular file");
        ensure!(
            metadata.uid() == unsafe { libc::geteuid() },
            "CLI session lock is not owned by the current user"
        );
        ensure!(
            metadata.nlink() == 1,
            "CLI session lock must not have hard links"
        );
        if metadata.mode() & 0o7777 != 0o600 {
            if unsafe { libc::fchmod(file.as_raw_fd(), 0o600) } < 0 {
                return Err(std::io::Error::last_os_error())
                    .context("cannot set CLI session lock permissions to 0600");
            }
            ensure!(
                file.metadata()?.mode() & 0o7777 == 0o600,
                "CLI session lock permissions are not 0600"
            );
        }
        let operation = if exclusive {
            libc::LOCK_EX
        } else {
            libc::LOCK_SH
        };
        if unsafe { libc::flock(file.as_raw_fd(), operation) } < 0 {
            return Err(std::io::Error::last_os_error()).context("cannot lock CLI session state");
        }
        Ok(SessionLock(file))
    }
}

struct SessionLock(File);
impl Drop for SessionLock {
    fn drop(&mut self) {
        unsafe {
            libc::flock(self.0.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

fn create_or_open_dir(parent: &File, parent_path: &Path, name: &OsStr) -> Result<File> {
    match open_dir_at(parent, name) {
        Ok(directory) => {
            check_directory(&directory, &parent_path.join(name), false)?;
            Ok(directory)
        }
        Err(error)
            if error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
        {
            let name_c = cstring(name)?;
            let result = unsafe { libc::mkdirat(parent.as_raw_fd(), name_c.as_ptr(), 0o700) };
            let created = result == 0;
            if result < 0 {
                let mkdir_error = std::io::Error::last_os_error();
                if mkdir_error.kind() != std::io::ErrorKind::AlreadyExists {
                    return Err(mkdir_error).context("cannot create state directory component");
                }
            }
            let directory = open_dir_at(parent, name)
                .context("cannot securely open created state directory component")?;
            if created {
                if unsafe { libc::fchmod(directory.as_raw_fd(), 0o700) } < 0 {
                    return Err(std::io::Error::last_os_error())
                        .context("cannot set state directory component permissions to 0700");
                }
            }
            check_directory(&directory, &parent_path.join(name), false)?;
            Ok(directory)
        }
        Err(error) => Err(error).context("cannot securely open state directory component"),
    }
}

#[allow(dead_code)]
pub fn state_dir() -> Result<PathBuf> {
    let path = state_path()?;
    Ok(StateDir::open(&path)?.display_path)
}

fn validate_session(session: &SavedSession) -> Result<()> {
    ensure!(
        session.generation > 0,
        "session generation must be greater than zero"
    );
    ensure!(
        session.token.len() == 64
            && session
                .token
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "session token must be 64 hexadecimal characters"
    );
    Ok(())
}

fn session_name() -> CString {
    CString::new("session.json").unwrap()
}

fn open_session_file(state: &StateDir) -> Result<File> {
    let name = session_name();
    let fd = unsafe {
        libc::openat(
            state.directory.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error()).with_context(|| {
            format!(
                "no CLI-owned session file at {}; start with this CLI first",
                state.display_path.join("session.json").display()
            )
        });
    }
    let file = unsafe { File::from_raw_fd(fd) };
    let metadata = file.metadata()?;
    ensure!(metadata.is_file(), "CLI session must be a regular file");
    ensure!(
        metadata.uid() == unsafe { libc::geteuid() },
        "CLI session file is not owned by the current user"
    );
    ensure!(
        metadata.mode() & 0o7777 == 0o600,
        "CLI session file permissions are not 0600"
    );
    Ok(file)
}

pub fn save_session(session: &SavedSession) -> Result<()> {
    validate_session(session)?;
    let state = StateDir::open(&state_path()?)?;
    let _lock = state.lock(true)?;
    save_session_in(&state, session, SaveFault::None)
}

pub fn load_session() -> Result<SavedSession> {
    let state = StateDir::open(&state_path()?)?;
    let _lock = state.lock(false)?;
    let file = open_session_file(&state)?;
    let session: SavedSession = serde_json::from_reader(file)?;
    validate_session(&session)?;
    Ok(session)
}

pub fn remove_session() -> Result<()> {
    let state = StateDir::open(&state_path()?)?;
    let _lock = state.lock(true)?;
    remove_session_in(&state)
}

fn remove_session_in(state: &StateDir) -> Result<()> {
    let _file = match open_session_file(&state) {
        Ok(file) => file,
        Err(error)
            if error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
        {
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    let name = session_name();
    if unsafe { libc::unlinkat(state.directory.as_raw_fd(), name.as_ptr(), 0) } < 0 {
        return Err(std::io::Error::last_os_error()).context("cannot remove CLI session file");
    }
    if unsafe { libc::fsync(state.directory.as_raw_fd()) } < 0 {
        return Err(std::io::Error::last_os_error())
            .context("session was removed but state directory sync failed");
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SaveFault {
    None,
    Write,
    FileSync,
    Rename,
    DirectorySync,
}

fn random_temp_name() -> Result<CString> {
    let mut random = [0u8; 16];
    getrandom::fill(&mut random).context("cannot generate temporary session filename")?;
    let name = format!(
        ".session.json.{}.tmp",
        random
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    );
    CString::new(name).context("invalid temporary session filename")
}

struct TempFileGuard<'a> {
    directory: &'a File,
    name: CString,
    armed: bool,
}

impl TempFileGuard<'_> {
    fn cleanup(&mut self) -> Result<()> {
        if !self.armed {
            return Ok(());
        }
        if unsafe { libc::unlinkat(self.directory.as_raw_fd(), self.name.as_ptr(), 0) } < 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() != std::io::ErrorKind::NotFound {
                return Err(error).context("cannot clean up temporary session file");
            }
        }
        self.armed = false;
        Ok(())
    }
}

impl Drop for TempFileGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            unsafe {
                libc::unlinkat(self.directory.as_raw_fd(), self.name.as_ptr(), 0);
            }
        }
    }
}

fn save_session_in(state: &StateDir, session: &SavedSession, fault: SaveFault) -> Result<()> {
    validate_session(session)?;
    let bytes = serde_json::to_vec_pretty(session)?;
    let (name, file) = {
        let mut created = None;
        for _ in 0..32 {
            let name = random_temp_name()?;
            let fd = unsafe {
                libc::openat(
                    state.directory.as_raw_fd(),
                    name.as_ptr(),
                    libc::O_WRONLY
                        | libc::O_CREAT
                        | libc::O_EXCL
                        | libc::O_NOFOLLOW
                        | libc::O_CLOEXEC,
                    0o600,
                )
            };
            if fd >= 0 {
                created = Some((name, unsafe { File::from_raw_fd(fd) }));
                break;
            }
            let error = std::io::Error::last_os_error();
            if error.kind() != std::io::ErrorKind::AlreadyExists {
                return Err(error).context("cannot create temporary session file");
            }
        }
        created.context("could not allocate a unique temporary session filename")?
    };
    let mut guard = TempFileGuard {
        directory: &state.directory,
        name: name.clone(),
        armed: true,
    };
    let operation = (|| -> Result<()> {
        let result = unsafe { libc::fchmod(file.as_raw_fd(), 0o600) };
        if result < 0 {
            return Err(std::io::Error::last_os_error())
                .context("cannot set temporary session permissions");
        }
        if fault == SaveFault::Write {
            anyhow::bail!("injected session write failure");
        }
        let mut file = file;
        file.write_all(&bytes)
            .context("cannot write temporary session file")?;
        if fault == SaveFault::FileSync {
            anyhow::bail!("injected session file sync failure");
        }
        file.sync_all()
            .context("cannot sync temporary session file")?;
        if fault == SaveFault::Rename {
            anyhow::bail!("injected session rename failure");
        }
        let target = session_name();
        if unsafe {
            libc::renameat(
                state.directory.as_raw_fd(),
                name.as_ptr(),
                state.directory.as_raw_fd(),
                target.as_ptr(),
            )
        } < 0
        {
            return Err(std::io::Error::last_os_error())
                .context("cannot atomically replace CLI session file");
        }
        guard.armed = false;
        if fault == SaveFault::DirectorySync {
            anyhow::bail!("injected state directory sync failure");
        }
        if unsafe { libc::fsync(state.directory.as_raw_fd()) } < 0 {
            return Err(std::io::Error::last_os_error())
                .context("session was replaced but state directory sync failed");
        }
        Ok(())
    })();
    if let Err(error) = operation {
        if guard.armed {
            if let Err(cleanup_error) = guard.cleanup() {
                return Err(error.context(cleanup_error.to_string()));
            }
        }
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        SaveFault, SavedSession, StateDir, remove_session_in, save_session_in, validate_session,
    };
    use std::{
        fs,
        os::unix::{
            ffi::OsStrExt,
            fs::{MetadataExt, PermissionsExt},
        },
        path::PathBuf,
        sync::{Arc, Barrier, mpsc},
        thread,
        time::{Duration, SystemTime, UNIX_EPOCH},
    };

    struct TempDir(PathBuf);
    impl TempDir {
        fn new() -> Self {
            let unique = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "clash-verge-cli-session-{}-{unique}",
                std::process::id()
            ));
            fs::create_dir(&path).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
            Self(path)
        }
        fn state(&self) -> PathBuf {
            self.0.join("state")
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn sample(generation: u64) -> SavedSession {
        SavedSession {
            generation,
            token: "ab".repeat(32),
        }
    }
    fn open_state(path: &std::path::Path) -> StateDir {
        fs::create_dir_all(path).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        StateDir {
            directory: fs::File::open(path).unwrap(),
            display_path: path.to_path_buf(),
        }
    }
    fn mode(path: &std::path::Path) -> u32 {
        fs::metadata(path).unwrap().mode() & 0o7777
    }

    fn native_root_path_is_available() -> bool {
        let root_uid = fs::metadata("/").unwrap().uid();
        let effective_uid = unsafe { libc::geteuid() };
        root_uid == 0 || root_uid == effective_uid
    }

    fn report_mapped_root_skip(test_name: &str) {
        eprintln!(
            "SKIP {test_name}: sandbox reports / as UID 65534, which production code correctly rejects because it is neither UID 0 nor the current effective UID"
        );
    }

    #[test]
    fn saves_loads_and_uses_required_modes() {
        let dir = TempDir::new();
        let state = open_state(&dir.state());
        save_session_in(&state, &sample(7), SaveFault::None).unwrap();
        assert_eq!(mode(&dir.state()), 0o700);
        assert_eq!(mode(&dir.state().join("session.json")), 0o600);
        let file = super::open_session_file(&state).unwrap();
        let loaded: SavedSession = serde_json::from_reader(file).unwrap();
        assert_eq!(loaded.generation, 7);
        assert_eq!(loaded.token, "ab".repeat(32));
    }

    #[test]
    fn stale_random_temporary_file_does_not_block_later_save() {
        let dir = TempDir::new();
        let state = open_state(&dir.state());
        fs::write(dir.state().join(".session.json.old-random.tmp"), b"stale").unwrap();
        save_session_in(&state, &sample(8), SaveFault::None).unwrap();
        assert_eq!(
            super::open_session_file(&state)
                .unwrap()
                .metadata()
                .unwrap()
                .len()
                > 0,
            true
        );
    }

    #[test]
    fn injected_pre_rename_failures_clean_up_temp_and_preserve_old_session() {
        let dir = TempDir::new();
        let state = open_state(&dir.state());
        save_session_in(&state, &sample(1), SaveFault::None).unwrap();
        for fault in [SaveFault::Write, SaveFault::FileSync, SaveFault::Rename] {
            assert!(save_session_in(&state, &sample(2), fault).is_err());
            let loaded: SavedSession =
                serde_json::from_reader(super::open_session_file(&state).unwrap()).unwrap();
            assert_eq!(loaded.generation, 1);
            let leftovers = fs::read_dir(&dir.state())
                .unwrap()
                .filter_map(Result::ok)
                .filter(|entry| {
                    entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with(".session.json.")
                })
                .count();
            assert_eq!(leftovers, 0);
        }
        save_session_in(&state, &sample(3), SaveFault::None).unwrap();
    }

    #[test]
    fn directory_sync_failure_reports_error_after_atomic_replace() {
        let dir = TempDir::new();
        let state = open_state(&dir.state());
        assert!(save_session_in(&state, &sample(9), SaveFault::DirectorySync).is_err());
        let loaded: SavedSession =
            serde_json::from_reader(super::open_session_file(&state).unwrap()).unwrap();
        assert_eq!(loaded.generation, 9);
        assert_eq!(fs::read_dir(dir.state()).unwrap().count(), 1); // session only; this helper does not acquire the CLI lock
    }

    #[test]
    fn session_symlink_fifo_and_bad_permissions_are_rejected() {
        let dir = TempDir::new();
        let state = open_state(&dir.state());
        let target = dir.0.join("target");
        fs::write(&target, serde_json::to_vec(&sample(1)).unwrap()).unwrap();
        std::os::unix::fs::symlink(&target, dir.state().join("session.json")).unwrap();
        assert!(super::open_session_file(&state).is_err());
        fs::remove_file(dir.state().join("session.json")).unwrap();
        let fifo = std::ffi::CString::new(dir.state().join("session.json").as_os_str().as_bytes())
            .unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        assert!(super::open_session_file(&state).is_err());
        fs::remove_file(dir.state().join("session.json")).unwrap();
        save_session_in(&state, &sample(2), SaveFault::None).unwrap();
        fs::set_permissions(
            dir.state().join("session.json"),
            fs::Permissions::from_mode(0o640),
        )
        .unwrap();
        assert!(super::open_session_file(&state).is_err());
    }

    #[test]
    fn remove_is_idempotent_and_refuses_symlink_entries() {
        let dir = TempDir::new();
        let state = open_state(&dir.state());
        let _lock = state.lock(true).unwrap();
        save_session_in(&state, &sample(5), SaveFault::None).unwrap();
        remove_session_in(&state).unwrap();
        assert!(!dir.state().join("session.json").exists());
        remove_session_in(&state).unwrap();

        let target = dir.0.join("outside");
        fs::write(&target, b"preserve").unwrap();
        std::os::unix::fs::symlink(&target, dir.state().join("session.json")).unwrap();
        assert!(remove_session_in(&state).is_err());
        assert_eq!(fs::read(target).unwrap(), b"preserve");
    }

    #[test]
    fn symlinked_home_parent_is_resolved_once_and_used_safely() {
        let dir = TempDir::new();
        let real = dir.0.join("real");
        fs::create_dir(&real).unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o700)).unwrap();
        let alias = dir.0.join("alias");
        std::os::unix::fs::symlink(&real, &alias).unwrap();
        let (resolved, missing) = super::deepest_existing_parent(&alias.join("nested")).unwrap();
        assert_eq!(resolved, real);
        assert_eq!(missing, vec![std::ffi::OsString::from("nested")]);
        let state = open_state(&resolved.join("nested/state"));
        save_session_in(&state, &sample(10), SaveFault::None).unwrap();
        assert!(resolved.join("nested/state/session.json").is_file());
    }

    #[test]
    fn unsafe_world_writable_ancestor_is_rejected() {
        let dir = TempDir::new();
        let unsafe_parent = dir.0.join("unsafe");
        fs::create_dir(&unsafe_parent).unwrap();
        fs::set_permissions(&unsafe_parent, fs::Permissions::from_mode(0o777)).unwrap();
        let directory = fs::File::open(&unsafe_parent).unwrap();
        assert!(super::check_directory(&directory, &unsafe_parent, false).is_err());
    }

    #[test]
    fn uid_65534_is_not_trusted_as_root() {
        let effective_uid = unsafe { libc::geteuid() };
        assert!(super::directory_owner_is_trusted(0, effective_uid));
        assert!(super::directory_owner_is_trusted(
            effective_uid,
            effective_uid
        ));
        if effective_uid != 65_534 {
            assert!(!super::directory_owner_is_trusted(65_534, effective_uid));
        }
    }

    #[test]
    fn formal_state_dir_open_accepts_safe_current_user_dir_and_tightens_mode() {
        let dir = TempDir::new();
        let state_path = dir.state();
        fs::create_dir(&state_path).unwrap();
        fs::set_permissions(&state_path, fs::Permissions::from_mode(0o755)).unwrap();

        let opened = super::StateDir::open(&state_path);
        if !native_root_path_is_available() {
            report_mapped_root_skip("safe StateDir::open and 0700 tightening");
            let error = match opened {
                Ok(_) => panic!("StateDir::open unexpectedly trusted the mapped root owner"),
                Err(error) => error.to_string(),
            };
            assert!(error.contains("/"));
            return;
        }

        let opened = opened.unwrap();
        assert_eq!(fs::metadata(&state_path).unwrap().mode() & 0o7777, 0o700);
        assert!(opened.directory.metadata().unwrap().is_dir());
    }

    #[test]
    fn formal_state_dir_open_rejects_noncurrent_nonroot_owner() {
        let dir = TempDir::new();
        let state_path = dir.state();
        fs::create_dir(&state_path).unwrap();
        let effective_uid = unsafe { libc::geteuid() };
        if !native_root_path_is_available() {
            report_mapped_root_skip("noncurrent owner StateDir::open");
            assert!(super::StateDir::open(&state_path).is_err());
            assert!(!super::directory_owner_is_trusted(65_534, effective_uid));
            return;
        }

        if effective_uid == 65_534 {
            eprintln!(
                "SKIP noncurrent owner StateDir::open: UID 65534 is the current effective UID here"
            );
            return;
        }
        let path_c = std::ffi::CString::new(state_path.as_os_str().as_bytes()).unwrap();
        let changed = unsafe { libc::chown(path_c.as_ptr(), 65_534, u32::MAX) };
        if changed < 0 {
            eprintln!(
                "SKIP noncurrent owner StateDir::open: sandbox does not permit assigning UID 65534"
            );
            assert!(!super::directory_owner_is_trusted(65_534, effective_uid));
            return;
        }
        assert!(super::StateDir::open(&state_path).is_err());
    }

    #[test]
    fn formal_state_dir_open_never_trusts_uid_65534_as_root() {
        let effective_uid = unsafe { libc::geteuid() };
        if effective_uid != 65_534 {
            assert!(!super::directory_owner_is_trusted(65_534, effective_uid));
        }

        let dir = TempDir::new();
        let state_path = dir.state();
        fs::create_dir(&state_path).unwrap();
        if !native_root_path_is_available() {
            report_mapped_root_skip("UID 65534 StateDir::open owner check");
            assert!(super::StateDir::open(&state_path).is_err());
            return;
        }
        if effective_uid == 65_534 {
            eprintln!(
                "SKIP UID 65534 owner check: UID 65534 is current, so it is accepted by the current-UID rule"
            );
            return;
        }
        let path_c = std::ffi::CString::new(state_path.as_os_str().as_bytes()).unwrap();
        let changed = unsafe { libc::chown(path_c.as_ptr(), 65_534, u32::MAX) };
        if changed < 0 {
            eprintln!(
                "SKIP UID 65534 StateDir::open owner check: sandbox does not permit assigning UID 65534"
            );
            return;
        }
        assert!(super::StateDir::open(&state_path).is_err());
    }

    #[test]
    fn formal_state_dir_open_rejects_world_writable_ancestor() {
        let dir = TempDir::new();
        let unsafe_parent = dir.0.join("world-writable");
        fs::create_dir(&unsafe_parent).unwrap();
        fs::set_permissions(&unsafe_parent, fs::Permissions::from_mode(0o777)).unwrap();
        let state_path = unsafe_parent.join("state");

        if !native_root_path_is_available() {
            report_mapped_root_skip("world-writable ancestor StateDir::open");
            assert!(super::StateDir::open(&state_path).is_err());
            let parent = fs::File::open(&unsafe_parent).unwrap();
            assert!(super::check_directory(&parent, &unsafe_parent, false).is_err());
            return;
        }

        assert!(super::StateDir::open(&state_path).is_err());
    }

    #[test]
    fn lock_is_persistent_and_serializes_independent_descriptors() {
        let dir = TempDir::new();
        let state = open_state(&dir.state());
        let first = state.lock(true).unwrap();
        let second_path = dir.state();
        let (tx, rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            let second_state = open_state(&second_path);
            let _lock = second_state.lock(false).unwrap();
            tx.send(()).unwrap();
        });
        assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
        drop(first);
        rx.recv_timeout(Duration::from_secs(2)).unwrap();
        worker.join().unwrap();
        let lock_path = dir.state().join(".session.lock");
        let before = fs::metadata(&lock_path).unwrap();
        let third = open_state(&dir.state());
        let _lock = third.lock(true).unwrap();
        let after = fs::metadata(&lock_path).unwrap();
        assert_eq!((before.dev(), before.ino()), (after.dev(), after.ino()));
    }

    #[test]
    fn concurrent_saves_leave_a_complete_session() {
        let dir = TempDir::new();
        let state_path = dir.state();
        let _ = open_state(&state_path);
        let barrier = Arc::new(Barrier::new(5));
        let mut threads = Vec::new();
        for generation in 1..=4 {
            let path = state_path.clone();
            let barrier = barrier.clone();
            threads.push(thread::spawn(move || {
                barrier.wait();
                let state = open_state(&path);
                let _lock = state.lock(true).unwrap();
                save_session_in(&state, &sample(generation), SaveFault::None).unwrap();
            }));
        }
        barrier.wait();
        for thread in threads {
            thread.join().unwrap();
        }
        let state = open_state(&state_path);
        let _lock = state.lock(false).unwrap();
        let loaded: SavedSession =
            serde_json::from_reader(super::open_session_file(&state).unwrap()).unwrap();
        validate_session(&loaded).unwrap();
        assert!((1..=4).contains(&loaded.generation));
    }

    #[test]
    fn generation_and_token_validation_remains_strict() {
        assert!(
            validate_session(&SavedSession {
                generation: 0,
                token: "ab".repeat(32)
            })
            .is_err()
        );
        assert!(
            validate_session(&SavedSession {
                generation: 1,
                token: "not-a-token".into()
            })
            .is_err()
        );
    }
}
