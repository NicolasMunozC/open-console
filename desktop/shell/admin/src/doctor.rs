//! Read-only host diagnosis through the installed `ocd doctor` binary.
//!
//! The Tauri command takes no arguments from the page. It resolves the same
//! binary the installed systemd user unit runs (`~/.local/bin/ocd`), validates
//! that it is a regular executable file owned by the current user or root and
//! not writable by others, and runs it with the single fixed argument `doctor`.
//! No shell is involved, stdin is closed, output is bounded, the whole run has
//! a deadline and a timed-out child is killed and reaped. Only one run is
//! allowed at a time. The command itself is read-only: it never asks for a
//! password and the app never executes any fix command printed by `ocd`.

use serde::Serialize;
use std::fmt;
use std::fs;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

pub const DOCTOR_BINARY_RELATIVE: &str = ".local/bin/ocd";
pub const DOCTOR_TIMEOUT: Duration = Duration::from_secs(60);
pub const DOCTOR_MAX_OUTPUT_BYTES: usize = 128 * 1024;
pub const DOCTOR_MAX_STDERR_BYTES: usize = 16 * 1024;

static RUNNING: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DoctorRun {
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DoctorError {
    pub code: &'static str,
    pub message: String,
}

impl DoctorError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn failed(message: impl Into<String>) -> Self {
        Self::new("doctor_failed", message)
    }

    fn missing(message: impl Into<String>) -> Self {
        Self::new("doctor_binary_missing", message)
    }

    fn untrusted(message: impl Into<String>) -> Self {
        Self::new("doctor_binary_untrusted", message)
    }

    fn unsupported() -> Self {
        Self::new(
            "doctor_unsupported",
            "the installed ocd is an older version without the doctor command; update ocd (~/.local/bin/ocd)",
        )
    }

    fn timeout(timeout: Duration) -> Self {
        Self::new(
            "doctor_timeout",
            format!(
                "doctor timed out after {} ms and was stopped",
                timeout.as_millis()
            ),
        )
    }

    fn busy() -> Self {
        Self::new("doctor_busy", "another doctor run is already in progress")
    }
}

impl fmt::Display for DoctorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for DoctorError {}

struct RunGuard;

impl RunGuard {
    fn acquire() -> Result<Self, DoctorError> {
        if RUNNING
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(DoctorError::busy());
        }
        Ok(Self)
    }
}

impl Drop for RunGuard {
    fn drop(&mut self) {
        RUNNING.store(false, Ordering::SeqCst);
    }
}

/// Resolves the installed binary from a home directory using the same rule as
/// the shipped systemd user unit (`ExecStart=%h/.local/bin/ocd serve`).
pub fn doctor_binary_path_for_home(home: &Path) -> PathBuf {
    home.join(DOCTOR_BINARY_RELATIVE)
}

/// Resolves `$HOME/.local/bin/ocd`.
pub fn doctor_binary_path() -> Result<PathBuf, DoctorError> {
    let home = std::env::var_os("HOME").filter(|value| !value.is_empty());
    let Some(home) = home else {
        return Err(DoctorError::missing(
            "cannot locate the installed ocd: HOME is not set",
        ));
    };
    Ok(doctor_binary_path_for_home(Path::new(&home)))
}

fn current_uid() -> Option<u32> {
    if let Ok(status) = fs::read_to_string("/proc/self/status") {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("Uid:") {
                if let Some(effective) = rest.split_whitespace().nth(1) {
                    if let Ok(uid) = effective.parse::<u32>() {
                        return Some(uid);
                    }
                }
            }
        }
    }
    fs::metadata("/proc/self").ok().map(|meta| meta.uid())
}

/// Validates the installed binary before running it: a regular executable file
/// owned by the current user or root and not writable by other users.
pub fn validate_doctor_binary(path: &Path) -> Result<(), DoctorError> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(DoctorError::missing(format!(
                "installed ocd not found at {}",
                path.display()
            )))
        }
        Err(err) => {
            return Err(DoctorError::missing(format!(
                "cannot inspect installed ocd at {}: {err}",
                path.display()
            )))
        }
    };
    if !metadata.is_file() {
        return Err(DoctorError::untrusted(format!(
            "installed ocd at {} is not a regular file",
            path.display()
        )));
    }
    let mode = metadata.mode();
    if mode & 0o111 == 0 {
        return Err(DoctorError::untrusted(format!(
            "installed ocd at {} is not executable",
            path.display()
        )));
    }
    let uid = metadata.uid();
    if uid != 0 && Some(uid) != current_uid() {
        return Err(DoctorError::untrusted(format!(
            "installed ocd at {} is not owned by the user or root",
            path.display()
        )));
    }
    if mode & 0o002 != 0 {
        return Err(DoctorError::untrusted(format!(
            "installed ocd at {} is writable by others",
            path.display()
        )));
    }
    Ok(())
}

fn reader_thread<R: Read + Send + 'static>(
    mut reader: R,
    limit: usize,
) -> Receiver<(Vec<u8>, bool)> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let mut buffer = [0u8; 8192];
        let mut truncated = false;
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => {
                    if bytes.len() >= limit {
                        truncated = true;
                        continue;
                    }
                    let room = limit - bytes.len();
                    if read > room {
                        bytes.extend_from_slice(&buffer[..room]);
                        truncated = true;
                    } else {
                        bytes.extend_from_slice(&buffer[..read]);
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        let _ = tx.send((bytes, truncated));
    });
    rx
}

fn is_unsupported_ocd(exit_code: Option<i32>, stderr: &str) -> bool {
    if exit_code != Some(2) {
        return false;
    }
    let text = stderr.to_ascii_lowercase();
    (text.contains("unknown command") && text.contains("doctor"))
        || (text.contains("usage: ocd") && !text.contains("doctor"))
}

fn run_checked(path: &Path, timeout: Duration) -> Result<DoctorRun, DoctorError> {
    let _guard = RunGuard::acquire()?;
    let started = Instant::now();
    let deadline = started + timeout;
    let mut command = Command::new(path);
    command
        .arg("doctor")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let home = std::env::var_os("HOME").filter(|value| !value.is_empty());
    let path_value = match &home {
        Some(home) => format!(
            "{}/.local/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
            home.to_string_lossy()
        ),
        None => "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".to_string(),
    };
    command.env("PATH", path_value);
    let mut child: Child = command.spawn().map_err(|err| {
        DoctorError::failed(format!(
            "cannot run installed ocd at {}: {err}",
            path.display()
        ))
    })?;
    let stdout = match child.stdout.take() {
        Some(stdout) => stdout,
        None => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(DoctorError::failed("doctor stdout pipe was not captured"));
        }
    };
    let stderr = match child.stderr.take() {
        Some(stderr) => stderr,
        None => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(DoctorError::failed("doctor stderr pipe was not captured"));
        }
    };
    let stdout_rx = reader_thread(stdout, DOCTOR_MAX_OUTPUT_BYTES);
    let stderr_rx = reader_thread(stderr, DOCTOR_MAX_STDERR_BYTES);

    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(DoctorError::timeout(timeout));
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                thread::sleep(remaining.min(Duration::from_millis(5)));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(DoctorError::failed(format!(
                    "cannot wait for installed ocd: {err}"
                )));
            }
        }
    };

    let mut stdout_bytes: Option<(Vec<u8>, bool)> = None;
    let mut stderr_bytes: Option<(Vec<u8>, bool)> = None;
    loop {
        if stdout_bytes.is_none() {
            match stdout_rx.try_recv() {
                Ok(value) => stdout_bytes = Some(value),
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => stdout_bytes = Some((Vec::new(), false)),
            }
        }
        if stderr_bytes.is_none() {
            match stderr_rx.try_recv() {
                Ok(value) => stderr_bytes = Some(value),
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => stderr_bytes = Some((Vec::new(), false)),
            }
        }
        if stdout_bytes.is_some() && stderr_bytes.is_some() {
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(DoctorError::timeout(timeout));
        }
        thread::sleep(Duration::from_millis(2));
    }

    let (stdout, stdout_truncated) = stdout_bytes.unwrap_or_default();
    let (stderr, stderr_truncated) = stderr_bytes.unwrap_or_default();
    let stdout = String::from_utf8_lossy(&stdout).into_owned();
    let stderr = String::from_utf8_lossy(&stderr).into_owned();
    let exit_code = status.code();
    if is_unsupported_ocd(exit_code, &stderr) {
        return Err(DoctorError::unsupported());
    }
    Ok(DoctorRun {
        exit_code,
        signal: status.signal(),
        stdout,
        stderr,
        stdout_truncated,
        stderr_truncated,
    })
}

/// Test seam: runs an explicit binary with an explicit timeout so tests can
/// use a fake doctor without touching the installed `ocd` or waiting 60 s.
#[doc(hidden)]
pub fn run_doctor_with(path: &Path, timeout: Duration) -> Result<DoctorRun, DoctorError> {
    validate_doctor_binary(path)?;
    run_checked(path, timeout)
}

/// Runs the installed `~/.local/bin/ocd doctor` command with fixed arguments,
/// bounded output and time, and at most one run at a time.
pub fn run_doctor() -> Result<DoctorRun, DoctorError> {
    let path = doctor_binary_path()?;
    run_doctor_with(&path, DOCTOR_TIMEOUT)
}
