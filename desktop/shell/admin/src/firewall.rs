//! Firewall opening through the installed helper and `pkexec`.
//!
//! The desktop app, like the `ocd` CLI, keeps the daemon unprivileged: the
//! only privileged step is running `/usr/lib/open-console/oc-firewall open <n>`
//! through `/usr/bin/pkexec` with fixed absolute program paths, fixed
//! arguments and a validated console number. No shell is involved and the page
//! supplies nothing but that number.

use crate::operations::MAX_CONSOLE_INDEX;
use serde::Serialize;
use std::collections::HashMap;
use std::fmt;
use std::io::{self, Read};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const CONSOLE_FIREWALL_PKEXEC_PATH: &str = "/usr/bin/pkexec";
pub const CONSOLE_FIREWALL_HELPER_PATH: &str = "/usr/lib/open-console/oc-firewall";
/// The system password prompt can take minutes, so the deadline is generous.
pub const CONSOLE_FIREWALL_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_READ_BYTES: usize = 64 * 1024;
const MAX_DETAIL_CHARS: usize = 4000;
const POLL_INTERVAL: Duration = Duration::from_millis(20);
const GROUP_POLL_INTERVAL: Duration = Duration::from_millis(100);
const READER_WAIT: Duration = Duration::from_secs(2);

#[cfg(unix)]
unsafe extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
    fn setsid() -> i32;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FirewallConsoleState {
    pub console: u32,
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirewallCheckOutcome {
    pub states: Vec<FirewallConsoleState>,
    pub not_checked: Vec<u32>,
    pub error: Option<FirewallError>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FirewallError {
    pub code: &'static str,
    pub message: String,
}

impl FirewallError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn cancelled() -> Self {
        Self::new(
            "firewall_cancelled",
            "authorization cancelled (pkexec exit 126)",
        )
    }

    pub fn invalid_console() -> Self {
        Self::new(
            "invalid_console",
            format!("console number must be between 1 and {MAX_CONSOLE_INDEX}"),
        )
    }

    pub fn failed(message: impl Into<String>) -> Self {
        Self::new("firewall_failed", message)
    }

    pub fn not_started(message: impl Into<String>) -> Self {
        Self::new("firewall_not_started", message)
    }

    pub fn pending(console: u32, pid: u32) -> Self {
        let detail = if pid > 0 {
            format!("pid {pid}")
        } else {
            "still starting".to_string()
        };
        Self::new(
            "firewall_pending",
            format!(
                "previous firewall attempt for console {console} is still running ({detail}); wait for it to end before retrying (outcome unknown)"
            ),
        )
    }

    fn timed_out(timeout: Duration, stop: &str) -> Self {
        Self::new(
            "firewall_timeout",
            format!(
                "pkexec/helper did not finish within {} seconds; {stop}",
                timeout.as_secs()
            ),
        )
    }
}

impl fmt::Display for FirewallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for FirewallError {}

fn helper_installed_at(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    match std::fs::metadata(path) {
        Ok(metadata) => metadata.is_file() && (metadata.permissions().mode() & 0o111 != 0),
        Err(_) => false,
    }
}

fn collapse_detail(stdout: &[u8], stderr: &[u8]) -> String {
    let mut parts = Vec::new();
    for bytes in [stderr, stdout] {
        let text = String::from_utf8_lossy(bytes);
        for line in text.lines() {
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                parts.push(trimmed.to_string());
            }
        }
    }
    let joined = parts.join("\n");
    if joined.chars().count() <= MAX_DETAIL_CHARS {
        joined
    } else {
        let mut out: String = joined.chars().take(MAX_DETAIL_CHARS).collect();
        out.push_str("...");
        out
    }
}

fn exit_error(code: Option<i32>, detail: String) -> FirewallError {
    let with_detail = |prefix: String| {
        if detail.is_empty() {
            prefix
        } else {
            format!("{prefix}: {detail}")
        }
    };
    match code {
        Some(126) => FirewallError::cancelled(),
        Some(127) => {
            if detail
                .to_ascii_lowercase()
                .contains("no authentication agent found")
            {
                FirewallError::new(
                    "firewall_no_agent",
                    "no authentication agent found (pkexec exit 127)",
                )
            } else {
                FirewallError::new(
                    "firewall_not_authorized",
                    "authorization was not granted (pkexec exit 127)",
                )
            }
        }
        Some(1) => FirewallError::new(
            "firewall_failed",
            with_detail("helper failed (helper exit 1)".to_string()),
        ),
        Some(2) => FirewallError::new(
            "firewall_failed",
            with_detail("helper rejected the request (helper exit 2)".to_string()),
        ),
        Some(3) => FirewallError::new(
            "firewall_unknown_firewall",
            with_detail("unmanaged firewall (helper exit 3)".to_string()),
        ),
        Some(4) => FirewallError::new(
            "firewall_partial",
            with_detail("partial firewall change (helper exit 4)".to_string()),
        ),
        Some(5) => FirewallError::new(
            "firewall_conflict",
            with_detail("conflict with a user firewall rule (helper exit 5)".to_string()),
        ),
        Some(6) => FirewallError::new(
            "firewall_root_required",
            "root is required for the firewall helper (helper exit 6)",
        ),
        Some(other) => FirewallError::new(
            "firewall_failed",
            with_detail(format!("helper failed (exit {other})")),
        ),
        None => FirewallError::new(
            "firewall_failed",
            "helper terminated by signal (pkexec terminated by signal)",
        ),
    }
}

/// Validates the only page-supplied value: the console number.
pub fn validate_console_number(console: u32) -> Result<(), FirewallError> {
    if console == 0 || console > MAX_CONSOLE_INDEX {
        return Err(FirewallError::invalid_console());
    }
    Ok(())
}

fn validate_console(console: u32) -> Result<(), FirewallError> {
    validate_console_number(console)
}

fn live_children() -> &'static Mutex<HashMap<u32, u32>> {
    static LIVE: OnceLock<Mutex<HashMap<u32, u32>>> = OnceLock::new();
    LIVE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn reserve_consoles(consoles: &[u32]) -> Result<(), FirewallError> {
    let mut map = live_children()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for console in consoles {
        if let Some(&pid) = map.get(console) {
            return Err(FirewallError::pending(*console, pid));
        }
    }
    for console in consoles {
        map.insert(*console, 0);
    }
    Ok(())
}

fn set_consoles_pid(consoles: &[u32], pid: u32) {
    let mut map = live_children()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for console in consoles {
        if map.contains_key(console) {
            map.insert(*console, pid);
        }
    }
}

fn release_consoles(consoles: &[u32], pid: Option<u32>) {
    let mut map = live_children()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for console in consoles {
        let matches = match pid {
            Some(pid) => map.get(console) == Some(&pid),
            None => true,
        };
        if matches {
            map.remove(console);
        }
    }
}

fn spawn_reader<R: Read + Send + 'static>(reader: Option<R>) -> Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let Some(mut reader) = reader else {
            return;
        };
        let mut sent = 0usize;
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if sent < MAX_READ_BYTES {
                        let take = n.min(MAX_READ_BYTES - sent);
                        sent += take;
                        // The receiver may already be gone after a timeout; keep
                        // draining so the child is never blocked on a full pipe.
                        let _ = tx.send(buf[..take].to_vec());
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    });
    rx
}

fn drain_receiver(rx: &Receiver<Vec<u8>>, into: &mut Vec<u8>, open: &mut bool) {
    while *open {
        match rx.try_recv() {
            Ok(chunk) => {
                if into.len() < MAX_READ_BYTES {
                    let take = chunk.len().min(MAX_READ_BYTES - into.len());
                    into.extend_from_slice(&chunk[..take]);
                }
            }
            Err(TryRecvError::Empty) => break,
            Err(TryRecvError::Disconnected) => {
                *open = false;
                break;
            }
        }
    }
}

fn collect_streams(stdout: Receiver<Vec<u8>>, stderr: Receiver<Vec<u8>>) -> (Vec<u8>, Vec<u8>) {
    let deadline = Instant::now() + READER_WAIT;
    let mut out = Vec::new();
    let mut err = Vec::new();
    let mut out_open = true;
    let mut err_open = true;
    while (out_open || err_open) && Instant::now() < deadline {
        let before = (out.len(), err.len(), out_open, err_open);
        drain_receiver(&stdout, &mut out, &mut out_open);
        drain_receiver(&stderr, &mut err, &mut err_open);
        if !out_open && !err_open {
            break;
        }
        if before == (out.len(), err.len(), out_open, err_open) {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    (out, err)
}

fn process_group_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        if pid == 0 {
            return false;
        }
        // SAFETY: plain libc kill(2) with signal 0 only probes the group.
        let result = unsafe { kill(-(pid as i32), 0) };
        if result == 0 {
            return true;
        }
        // EPERM (1): the group exists but belongs to another user (for example
        // the root helper started by pkexec).
        io::Error::last_os_error().raw_os_error() == Some(1)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

// A descendant that leaves the group with setsid(2) cannot be observed here.
fn kill_process_group(pid: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        if pid == 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid pid"));
        }
        // SAFETY: plain libc kill(2) with a negated pid and SIGKILL (9).
        let result = unsafe { kill(-(pid as i32), 9) };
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

fn detach_reaper(consoles: Vec<u32>, mut child: Child) {
    let pid = child.id();
    std::thread::spawn(move || {
        let _ = child.wait();
        // Killing pkexec may leave the privileged helper running in the same
        // process group, so keep the consoles reserved until the group is gone.
        while process_group_alive(pid) {
            std::thread::sleep(GROUP_POLL_INTERVAL);
        }
        release_consoles(&consoles, Some(pid));
    });
}

fn stop_and_detach(
    consoles: &[u32],
    child: Child,
    kill_action: &dyn Fn(u32) -> io::Result<()>,
    on_detached: &mut dyn FnMut(u32),
) -> String {
    let pid = child.id();
    let stopped = match kill_action(pid) {
        Ok(()) => "stop signal sent to the process group; pkexec will be reaped when it exits, but the privileged helper may still be running and change the firewall; outcome unknown".to_string(),
        Err(err) => format!(
            "could not stop the process ({err}); pkexec will be reaped when it exits, but the privileged helper may still be running and change the firewall; outcome unknown"
        ),
    };
    detach_reaper(consoles.to_vec(), child);
    on_detached(pid);
    stopped
}

fn wait_for_child(child: &mut Child, timeout: Duration) -> Result<Option<ExitStatus>, io::Error> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait()? {
            Some(status) => return Ok(Some(status)),
            None => {
                let now = Instant::now();
                if now >= deadline {
                    return Ok(None);
                }
                let remaining = deadline.saturating_duration_since(now);
                std::thread::sleep(remaining.min(POLL_INTERVAL));
            }
        }
    }
}

/// Test seam: runs the same fixed invocation as [`open_console_firewall`] with
/// explicit program paths and a bounded deadline so tests can use a fake
/// helper without touching the system `pkexec` or the real `oc-firewall`.
#[doc(hidden)]
pub fn open_console_firewall_with(
    console: u32,
    pkexec: &Path,
    helper: &Path,
) -> Result<(), FirewallError> {
    open_console_firewall_with_timeout(console, pkexec, helper, CONSOLE_FIREWALL_TIMEOUT)
}

fn open_console_firewall_with_timeout(
    console: u32,
    pkexec: &Path,
    helper: &Path,
    timeout: Duration,
) -> Result<(), FirewallError> {
    open_console_firewall_with_kill(console, pkexec, helper, timeout, &kill_process_group)
}

fn run_helper_with_kill(
    consoles: &[u32],
    verb: &str,
    pkexec: &Path,
    helper: &Path,
    timeout: Duration,
    kill_action: &dyn Fn(u32) -> io::Result<()>,
    on_detached: &mut dyn FnMut(u32),
) -> Result<(Vec<u8>, Vec<u8>), FirewallError> {
    if consoles.is_empty() {
        return Err(FirewallError::invalid_console());
    }
    for console in consoles {
        validate_console(*console)?;
    }
    if !helper_installed_at(helper) {
        return Err(FirewallError::new(
            "firewall_helper_missing",
            "firewall helper is not installed (/usr/lib/open-console/oc-firewall)",
        ));
    }
    reserve_consoles(consoles)?;
    let mut command = Command::new(pkexec);
    // No terminal prompt: only the graphical polkit agent may ask for the
    // password, with stdin closed and a separate session/process group.
    command
        .env("LC_ALL", "C")
        .arg("--disable-internal-agent")
        .arg(helper)
        .arg(verb);
    for console in consoles {
        command.arg(console.to_string());
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: setsid(2) is async-signal-safe and only touches the child
        // between fork and exec.
        unsafe {
            command.pre_exec(|| {
                if setsid() == -1 {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(())
                }
            });
        }
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(err) => {
            release_consoles(consoles, None);
            return Err(FirewallError::not_started(format!(
                "cannot start pkexec: {err}"
            )));
        }
    };
    let pid = child.id();
    set_consoles_pid(consoles, pid);
    let stdout = spawn_reader(child.stdout.take());
    let stderr = spawn_reader(child.stderr.take());
    let status = match wait_for_child(&mut child, timeout) {
        Ok(Some(status)) => {
            release_consoles(consoles, Some(pid));
            status
        }
        Ok(None) => {
            drop(stdout);
            drop(stderr);
            let stop = stop_and_detach(consoles, child, kill_action, on_detached);
            return Err(FirewallError::timed_out(timeout, &stop));
        }
        Err(err) => {
            drop(stdout);
            drop(stderr);
            let stop = stop_and_detach(consoles, child, kill_action, on_detached);
            return Err(FirewallError::failed(format!(
                "cannot wait for pkexec: {err}; {stop}"
            )));
        }
    };
    let (out_bytes, err_bytes) = collect_streams(stdout, stderr);
    if status.success() {
        Ok((out_bytes, err_bytes))
    } else {
        let detail = collapse_detail(&out_bytes, &err_bytes);
        Err(exit_error(status.code(), detail))
    }
}

fn open_console_firewall_with_kill(
    console: u32,
    pkexec: &Path,
    helper: &Path,
    timeout: Duration,
    kill_action: &dyn Fn(u32) -> io::Result<()>,
) -> Result<(), FirewallError> {
    let mut ignore = |_: u32| {};
    run_helper_with_kill(
        &[console],
        "open",
        pkexec,
        helper,
        timeout,
        kill_action,
        &mut ignore,
    )
    .map(|_| ())
}

/// Opens the firewall ports of several validated consoles in one helper call
/// (one password prompt).
#[doc(hidden)]
pub fn open_console_firewalls_with(
    consoles: &[u32],
    pkexec: &Path,
    helper: &Path,
    timeout: Duration,
    kill_action: &dyn Fn(u32) -> io::Result<()>,
    on_detached: &mut dyn FnMut(u32),
) -> Result<(), FirewallError> {
    run_helper_with_kill(
        consoles,
        "open",
        pkexec,
        helper,
        timeout,
        kill_action,
        on_detached,
    )
    .map(|_| ())
}

/// Reads the real firewall state of each console through `pkexec`. The helper
/// only checks one console per call, so each console needs its own invocation.
/// When a check fails or is cancelled midway, the states already obtained are
/// kept and the remaining consoles are listed in `not_checked`.
#[doc(hidden)]
pub fn check_console_firewalls_partial_with(
    consoles: &[u32],
    pkexec: &Path,
    helper: &Path,
    timeout: Duration,
    kill_action: &dyn Fn(u32) -> io::Result<()>,
    on_detached: &mut dyn FnMut(u32),
) -> FirewallCheckOutcome {
    let fail_all = |err: FirewallError| FirewallCheckOutcome {
        states: Vec::new(),
        not_checked: consoles.to_vec(),
        error: Some(err),
    };
    if consoles.is_empty() {
        return fail_all(FirewallError::invalid_console());
    }
    for console in consoles {
        if let Err(err) = validate_console(*console) {
            return fail_all(err);
        }
    }
    if !helper_installed_at(helper) {
        return fail_all(FirewallError::new(
            "firewall_helper_missing",
            "firewall helper is not installed (/usr/lib/open-console/oc-firewall)",
        ));
    }
    let mut states = Vec::with_capacity(consoles.len());
    for (index, console) in consoles.iter().enumerate() {
        let outcome = run_helper_with_kill(
            &[*console],
            "status",
            pkexec,
            helper,
            timeout,
            kill_action,
            on_detached,
        );
        let (stdout, _stderr) = match outcome {
            Ok(output) => output,
            Err(err) => {
                return FirewallCheckOutcome {
                    states,
                    not_checked: consoles[index..].to_vec(),
                    error: Some(err),
                }
            }
        };
        let text = String::from_utf8_lossy(&stdout);
        let state = text.lines().find_map(|line| {
            line.strip_prefix("state\t")
                .map(|state| state.trim().to_string())
                .filter(|state| !state.is_empty())
        });
        let Some(state) = state else {
            return FirewallCheckOutcome {
                states,
                not_checked: consoles[index..].to_vec(),
                error: Some(FirewallError::failed(format!(
                    "firewall helper did not report a state for console {console}"
                ))),
            };
        };
        states.push(FirewallConsoleState {
            console: *console,
            state,
        });
    }
    FirewallCheckOutcome {
        states,
        not_checked: Vec::new(),
        error: None,
    }
}

/// Opens the firewall ports of a validated console through the installed
/// `oc-firewall` helper and `pkexec`.
pub fn open_console_firewall(console: u32) -> Result<(), FirewallError> {
    open_console_firewall_with(
        console,
        Path::new(CONSOLE_FIREWALL_PKEXEC_PATH),
        Path::new(CONSOLE_FIREWALL_HELPER_PATH),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir()
                .join(format!("oc-firewall-unit-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create scratch");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write script");
        let mut perms = fs::metadata(&path).expect("metadata").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&path, perms).expect("chmod");
        path
    }

    fn script_busy(err: &FirewallError) -> bool {
        err.code == "firewall_not_started"
            && (err.message.contains("Text file busy") || err.message.contains("os error 26"))
    }

    fn open_with_retry(
        console: u32,
        pkexec: &Path,
        helper: &Path,
        timeout: Duration,
        kill_action: &dyn Fn(u32) -> io::Result<()>,
        retry_pending: bool,
    ) -> Result<(), FirewallError> {
        for attempt in 0..40 {
            match open_console_firewall_with_kill(console, pkexec, helper, timeout, kill_action) {
                Err(err) if script_busy(&err) && attempt < 39 => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(err) if retry_pending && err.code == "firewall_pending" && attempt < 39 => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                other => return other,
            }
        }
        unreachable!("retry loop returns on last attempt")
    }

    fn open_timeout_for_test(
        console: u32,
        pkexec: &Path,
        helper: &Path,
        timeout: Duration,
    ) -> Result<(), FirewallError> {
        for attempt in 0..40 {
            match open_console_firewall_with_timeout(console, pkexec, helper, timeout) {
                Err(err) if script_busy(&err) && attempt < 39 => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(err) if err.code == "firewall_pending" && attempt < 39 => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                other => return other,
            }
        }
        unreachable!("retry loop returns on last attempt")
    }

    #[test]
    fn timeout_kills_and_reaps_and_reports_an_unknown_outcome() {
        let scratch = Scratch::new("timeout");
        let helper = script(scratch.path(), "helper", "exit 0");
        let pkexec = script(scratch.path(), "pkexec", "sleep 30 & wait");
        let started = Instant::now();
        let err = open_timeout_for_test(7, &pkexec, &helper, Duration::from_millis(150))
            .expect_err("must time out");
        assert_eq!(err.code, "firewall_timeout");
        assert!(err.message.contains("unknown"));
        assert!(err
            .message
            .contains("privileged helper may still be running"));
        assert!(!err.message.contains("killed"));
        assert!(started.elapsed() < Duration::from_secs(5));

        let quick = script(scratch.path(), "pkexec-quick", "exit 0");
        let retried = open_timeout_for_test(7, &quick, &helper, Duration::from_millis(500));
        assert!(
            retried.is_ok(),
            "retry right after a successful stop must work: {retried:?}"
        );
    }

    #[test]
    fn reservation_stays_until_the_whole_process_group_is_gone() {
        let scratch = Scratch::new("group-lingers");
        let helper = script(scratch.path(), "helper", "exit 0");
        let slow = script(scratch.path(), "pkexec-slow", "sleep 0.8 &\nsleep 0.2");
        let refuse = |_pid: u32| Err(io::Error::from_raw_os_error(1));
        let err =
            open_console_firewall_with_kill(6, &slow, &helper, Duration::from_millis(100), &refuse)
                .expect_err("must time out");
        assert_eq!(err.code, "firewall_timeout");
        std::thread::sleep(Duration::from_millis(250));
        let quick = script(scratch.path(), "pkexec-quick", "exit 0");
        let allow = |_pid: u32| Ok(());
        let while_group_alive =
            open_console_firewall_with_kill(6, &quick, &helper, Duration::from_millis(500), &allow)
                .expect_err("reservation must wait for the background member");
        assert_eq!(while_group_alive.code, "firewall_pending");
        let mut retried = false;
        for _ in 0..100 {
            match open_console_firewall_with_kill(
                6,
                &quick,
                &helper,
                Duration::from_millis(500),
                &allow,
            ) {
                Ok(()) => {
                    retried = true;
                    break;
                }
                Err(err) if err.code == "firewall_pending" => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(err) if script_busy(&err) => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(err) => panic!("unexpected retry error: {err:?}"),
            }
        }
        assert!(retried, "reservation must be released after the group ends");
    }

    #[test]
    fn waits_after_child_exit_for_the_no_agent_marker() {
        let scratch = Scratch::new("late-marker");
        let helper = script(scratch.path(), "helper", "exit 0");
        let pkexec = script(
            scratch.path(),
            "pkexec",
            "( sleep 0.8; printf 'Error executing command as another user: No authentication agent found.\\n' >&2 ) &\nexit 127",
        );
        let started = Instant::now();
        let err = open_with_retry(
            8,
            &pkexec,
            &helper,
            Duration::from_secs(5),
            &|_| Ok(()),
            false,
        )
        .expect_err("exit 127 must fail");
        assert_eq!(err.code, "firewall_no_agent", "{err:?}");
        assert!(started.elapsed() < Duration::from_secs(4));
    }

    #[test]
    fn refused_kill_returns_at_once_reaps_in_background_and_blocks_piling_up() {
        let scratch = Scratch::new("refused-kill");
        let helper = script(scratch.path(), "helper", "exit 0");
        let log = scratch.path().join("args.log");
        let log_display = log.display();
        let slow = script(
            scratch.path(),
            "pkexec-slow",
            &format!("printf '%s\\n' \"$@\" >> \"{log_display}\"\nsleep 0.8"),
        );
        let refuse = |_pid: u32| Err(io::Error::from_raw_os_error(1));
        let started = Instant::now();
        let err = open_with_retry(
            4,
            &slow,
            &helper,
            Duration::from_millis(100),
            &refuse,
            false,
        )
        .expect_err("must time out");
        assert_eq!(err.code, "firewall_timeout");
        assert!(err.message.contains("unknown"));
        assert!(!err.message.contains("killed"));
        assert!(err.message.contains("could not stop"));
        assert!(started.elapsed() < Duration::from_millis(500));

        let before = fs::read_to_string(&log).unwrap_or_default();
        let pending = open_with_retry(
            4,
            &slow,
            &helper,
            Duration::from_millis(100),
            &refuse,
            false,
        )
        .expect_err("same console must not start another while one is alive");
        assert_eq!(pending.code, "firewall_pending");
        assert!(pending.message.contains("still running"));
        assert_eq!(fs::read_to_string(&log).unwrap_or_default(), before);

        let quick = script(scratch.path(), "pkexec-quick", "exit 0");
        let allow = |_pid: u32| Ok(());
        let mut retried = false;
        for _ in 0..40 {
            match open_console_firewall_with_kill(
                4,
                &quick,
                &helper,
                Duration::from_millis(500),
                &allow,
            ) {
                Ok(()) => {
                    retried = true;
                    break;
                }
                Err(err) if err.code == "firewall_pending" => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(err) if script_busy(&err) => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(err) => panic!("unexpected retry error: {err:?}"),
            }
        }
        assert!(
            retried,
            "retry must be possible once the previous child ends"
        );
    }

    #[test]
    fn successful_kill_is_not_claimed_as_killed_before_reaping() {
        let scratch = Scratch::new("kill-requested");
        let helper = script(scratch.path(), "helper", "exit 0");
        let slow = script(scratch.path(), "pkexec-slow", "sleep 0.8");
        let allow = |_pid: u32| Ok(());
        let err = open_with_retry(5, &slow, &helper, Duration::from_millis(100), &allow, false)
            .expect_err("must time out");
        assert_eq!(err.code, "firewall_timeout");
        assert!(err.message.contains("unknown"));
        assert!(!err.message.contains("killed"));
        assert!(err.message.contains("reaped"));
    }

    #[test]
    fn huge_output_is_read_only_up_to_the_capture_bound() {
        let scratch = Scratch::new("huge");
        let helper = script(scratch.path(), "helper", "exit 0");
        let pkexec = script(
            scratch.path(),
            "pkexec",
            "i=0; while [ $i -lt 2000 ]; do printf 'output-line-%04d-xxxxxxxxxxxxxxxxxxxxxxxx\\n' $i >&2; i=$((i+1)); done; exit 1",
        );
        let err = open_timeout_for_test(1, &pkexec, &helper, Duration::from_secs(10))
            .expect_err("must fail");
        assert_eq!(err.code, "firewall_failed");
        assert!(err.message.chars().count() <= MAX_DETAIL_CHARS + 64);
    }
}
