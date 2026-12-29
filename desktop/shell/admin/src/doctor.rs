//! Read-only host diagnosis through the installed `ocd doctor` binary.
//!
//! The Tauri command takes no arguments from the page. It resolves the same
//! binary the installed systemd user unit runs (`~/.local/bin/ocd`), validates
//! that it is a regular executable file owned by the current user or root and
//! not writable by its group or others, and runs it with the fixed arguments `doctor --json`.
//! No shell is involved, stdin is closed, output is bounded, the whole run has
//! a deadline and a timed-out child is killed and reaped. Only one run is
//! allowed at a time. The command itself is read-only: it never asks for a
//! password and the app never executes any fix command printed by `ocd`.

use serde::Serialize;
use std::fmt;
use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

pub const DOCTOR_BINARY_RELATIVE: &str = ".local/bin/ocd";
pub const DOCTOR_TIMEOUT: Duration = Duration::from_secs(60);
pub const DOCTOR_MAX_OUTPUT_BYTES: usize = 128 * 1024;
pub const DOCTOR_MAX_STDERR_BYTES: usize = 16 * 1024;
const POLL_INTERVAL: Duration = Duration::from_millis(5);

#[cfg(unix)]
unsafe extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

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
            "the installed ocd is too old for `ocd doctor --json`; run `ocd doctor` in a terminal and update ocd (~/.local/bin/ocd)",
        )
    }

    fn timeout(timeout: Duration, stop: &str) -> Self {
        Self::new(
            "doctor_timeout",
            format!(
                "doctor timed out after {} ms; {stop}; outcome unknown",
                timeout.as_millis()
            ),
        )
    }

    fn timeout_reading(timeout: Duration) -> Self {
        Self::new(
            "doctor_timeout_output",
            format!(
                "the doctor process finished, but its output was not closed within {} ms; the output may be incomplete",
                timeout.as_millis()
            ),
        )
    }

    fn busy_pending(pid: u32) -> Self {
        let detail = if pid > 0 {
            format!("pid {pid}")
        } else {
            "still starting".to_string()
        };
        Self::new(
            "doctor_busy",
            format!(
                "previous doctor run ({detail}) is still alive (outcome unknown); wait for it to end before retrying"
            ),
        )
    }
}

impl fmt::Display for DoctorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for DoctorError {}

fn active_run() -> &'static Mutex<Option<u32>> {
    static ACTIVE: OnceLock<Mutex<Option<u32>>> = OnceLock::new();
    ACTIVE.get_or_init(|| Mutex::new(None))
}

fn release_run(pid: Option<u32>) {
    let mut slot = active_run()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let matches = match pid {
        Some(pid) => *slot == Some(pid),
        None => true,
    };
    if matches {
        *slot = None;
    }
}

struct ActiveRun {
    pid: u32,
    detached: bool,
}

impl ActiveRun {
    fn acquire() -> Result<Self, DoctorError> {
        let mut slot = active_run()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(pid) = *slot {
            return Err(DoctorError::busy_pending(pid));
        }
        *slot = Some(0);
        Ok(Self {
            pid: 0,
            detached: false,
        })
    }

    fn set_pid(&mut self, pid: u32) {
        self.pid = pid;
        let mut slot = active_run()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if slot.is_some() {
            *slot = Some(pid);
        }
    }

    fn stop_and_detach(
        mut self,
        child: Child,
        kill_action: &dyn Fn(u32) -> io::Result<()>,
    ) -> String {
        let pid = if self.pid == 0 { child.id() } else { self.pid };
        let stopped = match kill_action(pid) {
            Ok(()) => "stop signal sent and the child will be reaped when it exits".to_string(),
            Err(err) => {
                format!("could not stop the child ({err}) and it will be reaped when it exits")
            }
        };
        detach_reaper(pid, child);
        self.detached = true;
        stopped
    }
}

impl Drop for ActiveRun {
    fn drop(&mut self) {
        if !self.detached {
            release_run(if self.pid == 0 { None } else { Some(self.pid) });
        }
    }
}

fn detach_reaper(pid: u32, mut child: Child) {
    thread::spawn(move || {
        let _ = child.wait();
        release_run(Some(pid));
    });
}

fn kill_process(pid: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        if pid == 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid pid"));
        }
        // SAFETY: plain libc kill(2) with the child pid and SIGKILL (9).
        let result = unsafe { kill(pid as i32, 9) };
        if result == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "process kill unavailable",
        ))
    }
}

fn wait_for_child(child: &mut Child, deadline: Instant) -> io::Result<Option<ExitStatus>> {
    loop {
        match child.try_wait()? {
            Some(status) => return Ok(Some(status)),
            None => {
                let now = Instant::now();
                if now >= deadline {
                    return Ok(None);
                }
                let remaining = deadline.saturating_duration_since(now);
                thread::sleep(remaining.min(POLL_INTERVAL));
            }
        }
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
    // Refuse group-writable files: a private group is hard to prove; install -m755 yields 0755.
    if mode & 0o020 != 0 {
        return Err(DoctorError::untrusted(format!(
            "installed ocd at {} is writable by its group; install it with mode 755",
            path.display()
        )));
    }
    Ok(())
}

struct Capture {
    bytes: Vec<u8>,
    truncated: bool,
}

fn reader_thread<R: Read + Send + 'static>(
    mut reader: R,
    limit: usize,
) -> (thread::JoinHandle<()>, Arc<Mutex<Capture>>) {
    let capture = Arc::new(Mutex::new(Capture {
        bytes: Vec::new(),
        truncated: false,
    }));
    let shared = Arc::clone(&capture);
    let handle = thread::spawn(move || {
        let mut buffer = [0u8; 8192];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => {
                    let mut state = shared.lock().unwrap_or_else(|err| err.into_inner());
                    let room = limit.saturating_sub(state.bytes.len());
                    if read > room {
                        state.bytes.extend_from_slice(&buffer[..room]);
                        state.truncated = true;
                    } else {
                        state.bytes.extend_from_slice(&buffer[..read]);
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    });
    (handle, capture)
}

fn snapshot(capture: &Arc<Mutex<Capture>>) -> (Vec<u8>, bool) {
    let state = capture.lock().unwrap_or_else(|err| err.into_inner());
    (state.bytes.clone(), state.truncated)
}

fn is_unsupported_ocd(exit_code: Option<i32>, stderr: &str) -> bool {
    if exit_code != Some(2) {
        return false;
    }
    let text = stderr.to_ascii_lowercase();
    (text.contains("unknown command") && text.contains("doctor"))
        || (text.contains("usage: ocd") && !text.contains("doctor"))
        || text.contains("doctor takes no arguments")
        || text.contains("unknown option '--json'")
}

fn run_checked(path: &Path, timeout: Duration) -> Result<DoctorRun, DoctorError> {
    run_checked_with(path, timeout, &kill_process)
}

fn run_checked_with(
    path: &Path,
    timeout: Duration,
    kill_action: &dyn Fn(u32) -> io::Result<()>,
) -> Result<DoctorRun, DoctorError> {
    let mut guard = ActiveRun::acquire()?;
    let deadline = Instant::now() + timeout;
    let mut command = Command::new(path);
    command
        .arg("doctor")
        .arg("--json")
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
    let pid = child.id();
    guard.set_pid(pid);
    let stdout = match child.stdout.take() {
        Some(stdout) => stdout,
        None => {
            let stop = guard.stop_and_detach(child, kill_action);
            return Err(DoctorError::failed(format!(
                "doctor stdout pipe was not captured; {stop}"
            )));
        }
    };
    let stderr = match child.stderr.take() {
        Some(stderr) => stderr,
        None => {
            let stop = guard.stop_and_detach(child, kill_action);
            return Err(DoctorError::failed(format!(
                "doctor stderr pipe was not captured; {stop}"
            )));
        }
    };
    let (stdout_handle, stdout_capture) = reader_thread(stdout, DOCTOR_MAX_OUTPUT_BYTES);
    let (stderr_handle, stderr_capture) = reader_thread(stderr, DOCTOR_MAX_STDERR_BYTES);

    let status = match wait_for_child(&mut child, deadline) {
        Ok(Some(status)) => status,
        Ok(None) => {
            let stop = guard.stop_and_detach(child, kill_action);
            return Err(DoctorError::timeout(timeout, &stop));
        }
        Err(err) => {
            let stop = guard.stop_and_detach(child, kill_action);
            return Err(DoctorError::failed(format!(
                "cannot wait for installed ocd: {err}; {stop}"
            )));
        }
    };

    let mut read_timed_out = false;
    loop {
        if stdout_handle.is_finished() && stderr_handle.is_finished() {
            break;
        }
        if Instant::now() >= deadline {
            read_timed_out = true;
            break;
        }
        thread::sleep(Duration::from_millis(2));
    }

    let (stdout, stdout_truncated) = snapshot(&stdout_capture);
    let (stderr, stderr_truncated) = snapshot(&stderr_capture);
    let stdout = String::from_utf8_lossy(&stdout).into_owned();
    let stderr = String::from_utf8_lossy(&stderr).into_owned();
    let exit_code = status.code();
    if is_unsupported_ocd(exit_code, &stderr) {
        return Err(DoctorError::unsupported());
    }
    let complete = !stdout_truncated
        && serde_json::from_str::<serde_json::Value>(&stdout)
            .is_ok_and(|value| value["version"] == 1 && value["checks"].is_array());
    if read_timed_out && !complete {
        return Err(DoctorError::timeout_reading(timeout));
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::{Mutex, MutexGuard, OnceLock};

    fn serial() -> MutexGuard<'static, ()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|err| err.into_inner())
    }

    struct Scratch {
        dir: PathBuf,
    }

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "oc-admin-doctor-unit-{}-{name}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("create scratch dir");
            Self { dir }
        }

        fn path(&self) -> &Path {
            &self.dir
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write script");
        let mut perms = fs::metadata(&path).expect("metadata").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&path, perms).expect("chmod script");
        path
    }

    fn wait_until_a_run_succeeds(path: &Path) {
        let allow = |_pid: u32| Ok(());
        for _ in 0..60 {
            match run_checked_with(path, Duration::from_millis(500), &allow) {
                Ok(_) => return,
                Err(err) if err.code == "doctor_busy" => {
                    thread::sleep(Duration::from_millis(25));
                }
                Err(err) => panic!("unexpected retry error: {err:?}"),
            }
        }
        panic!("previous lingering child was never reaped");
    }

    #[test]
    fn refused_kill_returns_at_once_reaps_in_background_and_blocks_piling_up() {
        let _guard = serial();
        let scratch = Scratch::new("refused-kill");
        let slow = script(scratch.path(), "ocd-slow", "sleep 0.8");
        let refuse = |_pid: u32| Err(io::Error::from_raw_os_error(1));
        let started = Instant::now();
        let err = run_checked_with(&slow, Duration::from_millis(100), &refuse)
            .expect_err("must time out");
        assert_eq!(err.code, "doctor_timeout");
        assert!(err.message.contains("unknown"), "{}", err.message);
        assert!(!err.message.contains("killed"), "{}", err.message);
        assert!(err.message.contains("could not stop"), "{}", err.message);
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "timeout blocked for {:?}",
            started.elapsed()
        );

        let pending = run_checked_with(&slow, Duration::from_millis(100), &refuse)
            .expect_err("same binary must not start another while one is alive");
        assert_eq!(pending.code, "doctor_busy");
        assert!(
            pending.message.contains("still alive"),
            "{}",
            pending.message
        );
        assert!(pending.message.contains("pid "), "{}", pending.message);

        let quick = script(scratch.path(), "ocd-quick", "exit 0");
        wait_until_a_run_succeeds(&quick);
    }

    #[test]
    fn successful_kill_is_not_claimed_as_killed_before_reaping() {
        let _guard = serial();
        let scratch = Scratch::new("kill-requested");
        let slow = script(scratch.path(), "ocd-slow", "sleep 0.8");
        let allow = |_pid: u32| Ok(());
        let err =
            run_checked_with(&slow, Duration::from_millis(100), &allow).expect_err("must time out");
        assert_eq!(err.code, "doctor_timeout");
        assert!(err.message.contains("unknown"), "{}", err.message);
        assert!(!err.message.contains("killed"), "{}", err.message);
        assert!(err.message.contains("reaped"), "{}", err.message);

        let quick = script(scratch.path(), "ocd-quick", "exit 0");
        wait_until_a_run_succeeds(&quick);
    }
}
