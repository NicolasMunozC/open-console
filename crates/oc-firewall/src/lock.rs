use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::test_overrides;

const DEFAULT_DIR: &str = "/run/open-console";
const DEFAULT_FILE: &str = "/run/open-console/oc-firewall.lock";
const DEFAULT_LOCK_TIMEOUT_MS: u64 = 15_000;

pub struct LockGuard {
    _file: File,
}

fn lock_timeout() -> Duration {
    if let Some(ms) = test_overrides::var("OCF_TEST_LOCK_TIMEOUT_MS") {
        if let Ok(ms) = ms.parse::<u64>() {
            return Duration::from_millis(ms);
        }
    }
    Duration::from_millis(DEFAULT_LOCK_TIMEOUT_MS)
}

fn ensure_root_owned_dir(path: &Path) -> Result<(), String> {
    let c_path = std::ffi::CString::new(path.as_os_str().as_encoded_bytes())
        .map_err(|_| format!("invalid lock directory path '{}'", path.display()))?;
    let rc = unsafe { libc::mkdir(c_path.as_ptr(), 0o700) };
    if rc != 0 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() != Some(libc::EEXIST) {
            return Err(format!(
                "cannot create lock directory '{}': {err}",
                path.display()
            ));
        }
    }
    let meta = std::fs::symlink_metadata(path)
        .map_err(|err| format!("cannot inspect lock directory '{}': {err}", path.display()))?;
    if !meta.file_type().is_dir() {
        return Err(format!("lock path '{}' is not a directory", path.display()));
    }
    if meta.uid() != 0 {
        return Err(format!(
            "lock directory '{}' is not owned by root",
            path.display()
        ));
    }
    if meta.mode() & 0o022 != 0 {
        return Err(format!(
            "lock directory '{}' is writable by group or others",
            path.display()
        ));
    }
    Ok(())
}

pub fn acquire() -> Result<LockGuard, String> {
    let (path, enforce_root) = match test_overrides::path("OCF_TEST_LOCK_FILE") {
        Some(path) => (path, false),
        None => (PathBuf::from(DEFAULT_FILE), true),
    };
    if enforce_root {
        ensure_root_owned_dir(Path::new(DEFAULT_DIR))?;
    } else if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("cannot create lock directory: {err}"))?;
        }
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&path)
        .map_err(|err| format!("cannot open firewall lock '{}': {err}", path.display()))?;
    let meta = file
        .metadata()
        .map_err(|err| format!("cannot inspect firewall lock '{}': {err}", path.display()))?;
    if !meta.file_type().is_file() {
        return Err(format!(
            "firewall lock '{}' is not a regular file",
            path.display()
        ));
    }
    if enforce_root {
        if meta.uid() != 0 {
            return Err(format!(
                "firewall lock '{}' is not owned by root",
                path.display()
            ));
        }
        if meta.mode() & 0o077 != 0 {
            return Err(format!(
                "firewall lock '{}' has unsafe permissions",
                path.display()
            ));
        }
    }
    let timeout = lock_timeout();
    let deadline = Instant::now() + timeout;
    loop {
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            return Ok(LockGuard { _file: file });
        }
        let err = io::Error::last_os_error();
        let would_block = matches!(err.raw_os_error(), Some(code) if code == libc::EWOULDBLOCK || code == libc::EAGAIN);
        if !would_block {
            return Err(format!(
                "cannot lock firewall lock '{}': {err}",
                path.display()
            ));
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "could not acquire firewall lock '{}' within {} ms: another oc-firewall run is in progress",
                path.display(),
                timeout.as_millis()
            ));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}
