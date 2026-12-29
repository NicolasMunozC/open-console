use crate::config::{load_config, serialize_config, Config};
use crate::error::OcdError;
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

const LOCK_FILE_NAME: &str = ".config.lock";

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

/// Hold the config lock around a config operation. The closure runs with the
/// exclusive lock held and does not read or write the lock file itself.
///
/// Lock order (outer to inner): optional daemon `reload_lock` and attempt
/// locks, then this cross-process config file lock, then the orchestrator
/// snapshot lock. This file lock is held around every config read that is
/// applied to the daemon snapshot, and around real config writes and test
/// bookkeeping writes. Never acquire `reload_lock` or the attempt lock while
/// holding this file lock, and never acquire this file lock while holding the
/// orchestrator snapshot lock.
pub(crate) fn with_config_lock<T, E, F>(path: &Path, run: F) -> Result<T, E>
where
    F: FnOnce() -> Result<T, E>,
    E: From<OcdError>,
{
    let dir = parent_dir(path).map_err(E::from)?;
    ensure_private_dir(dir).map_err(E::from)?;
    let _lock = acquire_lock(dir).map_err(E::from)?;
    run()
}

const STARTUP_LOCK_LOG_AFTER: Duration = Duration::from_secs(3);
const STARTUP_LOCK_TIMEOUT: Duration = Duration::from_secs(30);

/// Like `with_config_lock`, for daemon startup: logs after 3 s while waiting
/// and fails clearly after 30 s instead of hanging forever.
pub(crate) fn with_config_lock_startup<T, E, F>(path: &Path, run: F) -> Result<T, E>
where
    F: FnOnce() -> Result<T, E>,
    E: From<OcdError>,
{
    let dir = parent_dir(path).map_err(E::from)?;
    ensure_private_dir(dir).map_err(E::from)?;
    let _lock = acquire_lock_startup(dir).map_err(E::from)?;
    run()
}

/// Read-modify-write the config under an exclusive lock, then replace it
/// atomically. The closure runs while the lock is held; the config is
/// validated again before writing.
pub fn update_config<T, F>(path: &Path, update: F) -> Result<T, OcdError>
where
    F: FnOnce(&mut Config) -> Result<T, OcdError>,
{
    with_config_lock(path, || -> Result<T, OcdError> {
        let mut config = load_config(path)?;
        let result = update(&mut config)?;
        config.validate().map_err(|message| {
            OcdError::failure(format!("invalid config {}: {message}", path.display()))
        })?;
        write_config_atomic(path, &config)?;
        Ok(result)
    })
}

fn parent_dir(path: &Path) -> Result<&Path, OcdError> {
    path.parent().ok_or_else(|| {
        OcdError::failure(format!(
            "config path {} has no parent directory",
            path.display()
        ))
    })
}

fn ensure_private_dir(dir: &Path) -> Result<(), OcdError> {
    let not_a_directory =
        || OcdError::failure(format!("config path {} is not a directory", dir.display()));
    match fs::metadata(dir) {
        Ok(metadata) if metadata.is_dir() => return Ok(()),
        Ok(_) => return Err(not_a_directory()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(OcdError::failure(format!(
                "cannot access config path {}: {err}",
                dir.display()
            )))
        }
    }
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    if let Err(err) = builder.create(dir) {
        // Another process may have created the directory (or a file) after
        // the metadata check above; re-check instead of trusting the error.
        match fs::metadata(dir) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => return Err(not_a_directory()),
            Err(_) => {
                return Err(OcdError::failure(format!(
                    "cannot create config directory {}: {err}",
                    dir.display()
                )))
            }
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(|err| {
            OcdError::failure(format!(
                "cannot set permissions on config directory {}: {err}",
                dir.display()
            ))
        })?;
    }
    Ok(())
}

fn open_lock_file(lock_path: &Path) -> Result<fs::File, OcdError> {
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(lock_path).map_err(|err| {
        OcdError::failure(format!(
            "cannot open config lock {}: {err}",
            lock_path.display()
        ))
    })
}

fn acquire_lock(dir: &Path) -> Result<fs::File, OcdError> {
    let lock_path = dir.join(LOCK_FILE_NAME);
    let file = open_lock_file(&lock_path)?;
    file.lock().map_err(|err| {
        OcdError::failure(format!("cannot lock config {}: {err}", lock_path.display()))
    })?;
    Ok(file)
}

fn acquire_lock_startup(dir: &Path) -> Result<fs::File, OcdError> {
    let lock_path = dir.join(LOCK_FILE_NAME);
    let file = open_lock_file(&lock_path)?;
    let started = Instant::now();
    let mut logged = false;
    loop {
        match try_lock_exclusive(&file) {
            Ok(true) => return Ok(file),
            Ok(false) => {}
            Err(err) => {
                return Err(OcdError::failure(format!(
                    "cannot lock config {}: {err}",
                    lock_path.display()
                )))
            }
        }
        let waited = started.elapsed();
        if !logged && waited >= STARTUP_LOCK_LOG_AFTER {
            eprintln!(
                "ocd: waiting for config lock {} (another process is writing config.toml)",
                lock_path.display()
            );
            logged = true;
        }
        if waited >= STARTUP_LOCK_TIMEOUT {
            return Err(OcdError::failure(format!(
                "timed out after {}s waiting for config lock {}; another process is holding it",
                STARTUP_LOCK_TIMEOUT.as_secs(),
                lock_path.display()
            )));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(unix)]
fn try_lock_exclusive(file: &fs::File) -> io::Result<bool> {
    use std::os::unix::io::AsRawFd;
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc == 0 {
        return Ok(true);
    }
    let err = io::Error::last_os_error();
    if err.kind() == io::ErrorKind::WouldBlock {
        Ok(false)
    } else {
        Err(err)
    }
}

#[cfg(not(unix))]
fn try_lock_exclusive(file: &fs::File) -> io::Result<bool> {
    file.try_lock().map(|_| true).or_else(|err| {
        if err.kind() == io::ErrorKind::WouldBlock {
            Ok(false)
        } else {
            Err(err)
        }
    })
}

/// Write `config` to a temp file in the same directory, fsync it, and rename
/// it over `path` with mode 0600.
pub fn write_config_atomic(path: &Path, config: &Config) -> Result<(), OcdError> {
    let dir = parent_dir(path)?;
    ensure_private_dir(dir)?;
    let data = serialize_config(config)?;

    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("config.toml");
    let sequence = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
    let temp_path = dir.join(format!(
        ".{file_name}.tmp.{}.{sequence}",
        std::process::id()
    ));

    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temp_path).map_err(|err| {
        OcdError::failure(format!(
            "cannot create temp config {}: {err}",
            temp_path.display()
        ))
    })?;

    let write_result: io::Result<()> = (|| {
        file.write_all(data.as_bytes())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        file.sync_all()
    })();
    if let Err(err) = write_result {
        drop(file);
        let _ = fs::remove_file(&temp_path);
        return Err(OcdError::failure(format!(
            "cannot write temp config {}: {err}",
            temp_path.display()
        )));
    }
    drop(file);

    if let Err(err) = fs::rename(&temp_path, path) {
        let _ = fs::remove_file(&temp_path);
        return Err(OcdError::failure(format!(
            "cannot replace config {}: {err}",
            path.display()
        )));
    }
    if let Ok(dir_file) = fs::File::open(dir) {
        let _ = dir_file.sync_all();
    }
    Ok(())
}
