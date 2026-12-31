//! Fixed allow-listed actions requested by the doctor view.
//!
//! The page only sends the structured `action` object printed by `ocd doctor
//! --json`. The action id is a key into the fixed operations below; the only
//! page-supplied parameter is a validated console list (numbers 1..8). CDI
//! action ids select one of a closed set of fixed literal output paths here in
//! Rust. Every program path is fixed here, no shell is used, and no
//! environment or path comes from the page or from the doctor's prose.

use crate::firewall::{self, FirewallConsoleState, FirewallError};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeSet;
use std::fmt;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const SYSTEMCTL_PATH: &str = "/usr/bin/systemctl";
pub const MODPROBE_PATH: &str = "/usr/bin/modprobe";
pub const NVIDIA_CTK_PATH: &str = "/usr/bin/nvidia-ctk";
pub const CDI_ETC_YAML_PATH: &str = "/etc/cdi/nvidia.yaml";
pub const CDI_RUN_YAML_PATH: &str = "/var/run/cdi/nvidia.yaml";
pub const CDI_ETC_JSON_PATH: &str = "/etc/cdi/nvidia.json";
pub const CDI_RUN_JSON_PATH: &str = "/var/run/cdi/nvidia.json";
/// A graphical polkit prompt can wait for minutes, like the firewall helper.
pub const ACTION_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_READ_BYTES: usize = 64 * 1024;
const MAX_DETAIL_CHARS: usize = 4000;
const POLL_INTERVAL: Duration = Duration::from_millis(5);
const GROUP_POLL_INTERVAL: Duration = Duration::from_millis(100);
const READER_WAIT: Duration = Duration::from_secs(2);

#[cfg(unix)]
unsafe extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
    fn setsid() -> i32;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ActionPartial {
    FirewallStatus {
        consoles: Vec<FirewallConsoleState>,
        not_checked: Vec<u32>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ActionError {
    pub code: &'static str,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub partial: Option<Box<ActionPartial>>,
}

impl ActionError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            partial: None,
        }
    }

    fn with_partial(mut self, partial: ActionPartial) -> Self {
        self.partial = Some(Box::new(partial));
        self
    }

    fn invalid(message: impl Into<String>) -> Self {
        Self::new("invalid_action", message)
    }

    fn busy(pid: u32) -> Self {
        let detail = if pid > 0 {
            format!("pid {pid}")
        } else {
            "still starting".to_string()
        };
        Self::new(
            "action_busy",
            format!(
                "another doctor action is still running ({detail}); wait for it to end before retrying"
            ),
        )
    }
}

impl fmt::Display for ActionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for ActionError {}

#[derive(Debug, Clone)]
pub struct ActionPrograms {
    pub pkexec: PathBuf,
    pub firewall_helper: PathBuf,
    pub systemctl: PathBuf,
    pub modprobe: PathBuf,
    pub nvidia_ctk: PathBuf,
    pub timeout: Duration,
}

impl ActionPrograms {
    pub fn production() -> Self {
        Self {
            pkexec: PathBuf::from(firewall::CONSOLE_FIREWALL_PKEXEC_PATH),
            firewall_helper: PathBuf::from(firewall::CONSOLE_FIREWALL_HELPER_PATH),
            systemctl: PathBuf::from(SYSTEMCTL_PATH),
            modprobe: PathBuf::from(MODPROBE_PATH),
            nvidia_ctk: PathBuf::from(NVIDIA_CTK_PATH),
            timeout: ACTION_TIMEOUT,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DoctorAction {
    FirewallCheck { consoles: Vec<u32> },
    FirewallOpen { consoles: Vec<u32> },
    ServiceStart,
    ServiceEnable,
    ModprobeNvidia,
    ModprobeUhid,
    AvahiStart,
    CdiGenerate { output: PathBuf },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ActionResult {
    FirewallStatus { consoles: Vec<FirewallConsoleState> },
    FirewallOpened { consoles: Vec<u32> },
    Done,
}

fn parse_consoles(object: &serde_json::Map<String, Value>) -> Result<Vec<u32>, ActionError> {
    let array = object
        .get("consoles")
        .and_then(Value::as_array)
        .ok_or_else(|| ActionError::invalid("doctor action needs a 'consoles' array"))?;
    if array.is_empty() || array.len() > 8 {
        return Err(ActionError::invalid(
            "'consoles' must list between 1 and 8 consoles",
        ));
    }
    let mut seen = BTreeSet::new();
    let mut consoles = Vec::with_capacity(array.len());
    for item in array {
        let Some(number) = item.as_u64() else {
            return Err(ActionError::invalid(
                "console numbers must be whole numbers",
            ));
        };
        if !(1..=8).contains(&number) {
            return Err(ActionError::invalid(
                "console number must be between 1 and 8",
            ));
        }
        let number = number as u32;
        if !seen.insert(number) {
            return Err(ActionError::invalid("console numbers must be unique"));
        }
        consoles.push(number);
    }
    consoles.sort_unstable();
    Ok(consoles)
}

fn ensure_fields(
    object: &serde_json::Map<String, Value>,
    allowed: &[&str],
) -> Result<(), ActionError> {
    for key in object.keys() {
        if !allowed.iter().any(|name| name == key) {
            return Err(ActionError::invalid(
                "doctor action contains an unexpected field",
            ));
        }
    }
    Ok(())
}

fn parse_doctor_action_with(value: &Value) -> Result<DoctorAction, ActionError> {
    let Some(object) = value.as_object() else {
        return Err(ActionError::invalid("doctor action must be an object"));
    };
    let Some(id) = object.get("id").and_then(Value::as_str) else {
        return Err(ActionError::invalid("doctor action needs a string 'id'"));
    };
    match id {
        "firewall_check" | "firewall_open" => {
            ensure_fields(object, &["id", "consoles"])?;
            let consoles = parse_consoles(object)?;
            if id == "firewall_check" {
                Ok(DoctorAction::FirewallCheck { consoles })
            } else {
                Ok(DoctorAction::FirewallOpen { consoles })
            }
        }
        "service_start" => {
            ensure_fields(object, &["id"])?;
            Ok(DoctorAction::ServiceStart)
        }
        "service_enable" => {
            ensure_fields(object, &["id"])?;
            Ok(DoctorAction::ServiceEnable)
        }
        "modprobe_nvidia" => {
            ensure_fields(object, &["id"])?;
            Ok(DoctorAction::ModprobeNvidia)
        }
        "modprobe_uhid" => {
            ensure_fields(object, &["id"])?;
            Ok(DoctorAction::ModprobeUhid)
        }
        "avahi_start" => {
            ensure_fields(object, &["id"])?;
            Ok(DoctorAction::AvahiStart)
        }
        "cdi_generate_etc_yaml" => {
            ensure_fields(object, &["id"])?;
            Ok(DoctorAction::CdiGenerate {
                output: PathBuf::from(CDI_ETC_YAML_PATH),
            })
        }
        "cdi_generate_run_yaml" => {
            ensure_fields(object, &["id"])?;
            Ok(DoctorAction::CdiGenerate {
                output: PathBuf::from(CDI_RUN_YAML_PATH),
            })
        }
        "cdi_generate_etc_json" => {
            ensure_fields(object, &["id"])?;
            Ok(DoctorAction::CdiGenerate {
                output: PathBuf::from(CDI_ETC_JSON_PATH),
            })
        }
        "cdi_generate_run_json" => {
            ensure_fields(object, &["id"])?;
            Ok(DoctorAction::CdiGenerate {
                output: PathBuf::from(CDI_RUN_JSON_PATH),
            })
        }
        _ => Err(ActionError::invalid("unknown doctor action id")),
    }
}

/// Parses and validates an action using the fixed production allowlist.
pub fn parse_doctor_action(value: &Value) -> Result<DoctorAction, ActionError> {
    parse_doctor_action_with(value)
}

fn active_slot() -> &'static Mutex<Option<u32>> {
    static ACTIVE: OnceLock<Mutex<Option<u32>>> = OnceLock::new();
    ACTIVE.get_or_init(|| Mutex::new(None))
}

fn release_slot(pid: Option<u32>) {
    let mut slot = active_slot()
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

struct ActiveAction {
    pid: u32,
    detached: bool,
}

impl ActiveAction {
    fn acquire() -> Result<Self, ActionError> {
        let mut slot = active_slot()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(pid) = *slot {
            return Err(ActionError::busy(pid));
        }
        *slot = Some(0);
        Ok(Self {
            pid: 0,
            detached: false,
        })
    }

    fn set_pid(&mut self, pid: u32) {
        self.pid = pid;
        let mut slot = active_slot()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if slot.is_some() {
            *slot = Some(pid);
        }
    }

    fn detach(&mut self, mut child: Child) {
        let pid = if self.pid == 0 { child.id() } else { self.pid };
        self.detached = true;
        std::thread::spawn(move || {
            let _ = child.wait();
            wait_for_group_gone(pid);
        });
    }

    fn retain_until_group_gone(&mut self, pid: u32) {
        self.set_pid(pid);
        self.detached = true;
        std::thread::spawn(move || wait_for_group_gone(pid));
    }
}

fn wait_for_group_gone(pid: u32) {
    while process_group_alive(pid) {
        std::thread::sleep(GROUP_POLL_INTERVAL);
    }
    release_slot(Some(pid));
}

impl Drop for ActiveAction {
    fn drop(&mut self) {
        if !self.detached {
            release_slot(if self.pid == 0 { None } else { Some(self.pid) });
        }
    }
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
                Ok(read) => {
                    if sent < MAX_READ_BYTES {
                        let take = read.min(MAX_READ_BYTES - sent);
                        sent += take;
                        let _ = tx.send(buf[..take].to_vec());
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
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

fn wait_for_child(child: &mut Child, timeout: Duration) -> io::Result<Option<ExitStatus>> {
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
    let joined = parts.join("; ");
    if joined.chars().count() <= MAX_DETAIL_CHARS {
        joined
    } else {
        let mut out: String = joined.chars().take(MAX_DETAIL_CHARS).collect();
        out.push_str("...");
        out
    }
}

struct ProcessOutput {
    code: Option<i32>,
    success: bool,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

fn stop_timed_out(
    active: &mut ActiveAction,
    child: Child,
    pid: u32,
    kill_action: &dyn Fn(u32) -> io::Result<()>,
) -> String {
    let stopped = match kill_action(pid) {
        Ok(()) => "stop signal sent to the process group".to_string(),
        Err(err) => format!("could not stop the process ({err})"),
    };
    let mut child = child;
    match wait_for_child(&mut child, Duration::from_millis(500)) {
        Ok(Some(_)) if !process_group_alive(pid) => stopped,
        _ => {
            active.detach(child);
            format!("{stopped}; it will be reaped when it exits")
        }
    }
}

fn timeout_error(label: &str, timeout: Duration, stop: &str) -> ActionError {
    ActionError::new(
        "action_timeout",
        format!(
            "{label} did not finish within {} seconds; {stop}; the process may still be running; outcome unknown",
            timeout.as_secs()
        ),
    )
}

fn run_process(
    active: &mut ActiveAction,
    program: &Path,
    args: &[String],
    timeout: Duration,
    label: &str,
    kill_action: &dyn Fn(u32) -> io::Result<()>,
) -> Result<ProcessOutput, ActionError> {
    let mut command = Command::new(program);
    command
        .env("LC_ALL", "C")
        .args(args)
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
    let mut child = command.spawn().map_err(|err| {
        ActionError::new("action_not_started", format!("cannot start {label}: {err}"))
    })?;
    let pid = child.id();
    active.set_pid(pid);
    let stdout = spawn_reader(child.stdout.take());
    let stderr = spawn_reader(child.stderr.take());
    let status = match wait_for_child(&mut child, timeout) {
        Ok(Some(status)) => status,
        Ok(None) => {
            drop(stdout);
            drop(stderr);
            let stop = stop_timed_out(active, child, pid, kill_action);
            return Err(timeout_error(label, timeout, &stop));
        }
        Err(err) => {
            drop(stdout);
            drop(stderr);
            let stop = stop_timed_out(active, child, pid, kill_action);
            return Err(ActionError::new(
                "action_failed",
                format!("cannot wait for {label}: {err}; {stop}"),
            ));
        }
    };
    let (out_bytes, err_bytes) = collect_streams(stdout, stderr);
    Ok(ProcessOutput {
        code: status.code(),
        success: status.success(),
        stdout: out_bytes,
        stderr: err_bytes,
    })
}

fn map_pkexec_failure(code: Option<i32>, detail: String) -> ActionError {
    match code {
        Some(126) => ActionError::new(
            "action_cancelled",
            "authorization cancelled (pkexec exit 126)",
        ),
        Some(127) => {
            let lower = detail.to_ascii_lowercase();
            if lower.contains("no authentication agent found") {
                ActionError::new(
                    "action_no_agent",
                    "no authentication agent found (pkexec exit 127)",
                )
            } else if lower.contains("no such file or directory") {
                ActionError::new(
                    "action_not_started",
                    "the requested program is not installed (pkexec exit 127)",
                )
            } else {
                ActionError::new(
                    "action_not_authorized",
                    "authorization was not granted or the password was not accepted (pkexec exit 127)",
                )
            }
        }
        Some(other) => {
            let base = format!("the privileged action failed (exit {other})");
            let message = if detail.is_empty() {
                base
            } else {
                format!("{base}: {detail}")
            };
            ActionError::new("action_failed", message)
        }
        None => ActionError::new(
            "action_failed",
            "the privileged action was terminated by a signal",
        ),
    }
}

fn run_pkexec(
    active: &mut ActiveAction,
    programs: &ActionPrograms,
    target: &Path,
    args: &[String],
    kill_action: &dyn Fn(u32) -> io::Result<()>,
) -> Result<(), ActionError> {
    let mut full = vec![
        "--disable-internal-agent".to_string(),
        target.display().to_string(),
    ];
    full.extend(args.iter().cloned());
    let output = run_process(
        active,
        &programs.pkexec,
        &full,
        programs.timeout,
        "pkexec",
        kill_action,
    )?;
    if output.success {
        return Ok(());
    }
    let detail = collapse_detail(&output.stdout, &output.stderr);
    Err(map_pkexec_failure(output.code, detail))
}

fn run_service(
    active: &mut ActiveAction,
    programs: &ActionPrograms,
    enable: bool,
    kill_action: &dyn Fn(u32) -> io::Result<()>,
) -> Result<(), ActionError> {
    let args = if enable {
        vec![
            "--user".to_string(),
            "enable".to_string(),
            "--now".to_string(),
            "ocd.service".to_string(),
        ]
    } else {
        vec![
            "--user".to_string(),
            "start".to_string(),
            "ocd.service".to_string(),
        ]
    };
    let output = run_process(
        active,
        &programs.systemctl,
        &args,
        programs.timeout,
        "systemctl",
        kill_action,
    )?;
    if output.success {
        return Ok(());
    }
    let detail = collapse_detail(&output.stdout, &output.stderr);
    let base = match output.code {
        Some(code) => format!("systemctl failed (exit {code})"),
        None => "systemctl was terminated by a signal".to_string(),
    };
    let message = if detail.is_empty() {
        base
    } else {
        format!("{base}: {detail}")
    };
    Err(ActionError::new("action_failed", message))
}

fn map_firewall_error(err: FirewallError) -> ActionError {
    let code = match err.code {
        "firewall_cancelled" => "action_cancelled",
        "firewall_not_authorized" => "action_not_authorized",
        "firewall_no_agent" => "action_no_agent",
        "firewall_not_started" => "action_not_started",
        "firewall_timeout" => "action_timeout",
        "firewall_pending" => "action_busy",
        "firewall_helper_missing" => "action_helper_missing",
        "invalid_console" => "invalid_action",
        _ => "action_failed",
    };
    ActionError::new(code, err.message)
}

/// Test seam: executes the same allow-listed action with explicit program
/// paths, CDI roots and deadline so tests never run real `pkexec` or
/// `systemctl`.
#[doc(hidden)]
pub fn execute_doctor_action_with(
    value: &Value,
    programs: &ActionPrograms,
) -> Result<ActionResult, ActionError> {
    execute_doctor_action_with_kill(value, programs, &kill_process_group)
}

/// Test seam: like [`execute_doctor_action_with`] with an explicit process-group
/// signalling function so tests can model a root child that refuses signals.
#[doc(hidden)]
pub fn execute_doctor_action_with_kill(
    value: &Value,
    programs: &ActionPrograms,
    kill_action: &dyn Fn(u32) -> io::Result<()>,
) -> Result<ActionResult, ActionError> {
    let action = parse_doctor_action_with(value)?;
    let mut active = ActiveAction::acquire()?;
    match action {
        DoctorAction::FirewallCheck { consoles } => {
            let outcome = firewall::check_console_firewalls_partial_with(
                &consoles,
                &programs.pkexec,
                &programs.firewall_helper,
                programs.timeout,
                kill_action,
                &mut |pid| active.retain_until_group_gone(pid),
            );
            if let Some(err) = outcome.error {
                return Err(
                    map_firewall_error(err).with_partial(ActionPartial::FirewallStatus {
                        consoles: outcome.states,
                        not_checked: outcome.not_checked,
                    }),
                );
            }
            Ok(ActionResult::FirewallStatus {
                consoles: outcome.states,
            })
        }
        DoctorAction::FirewallOpen { consoles } => {
            firewall::open_console_firewalls_with(
                &consoles,
                &programs.pkexec,
                &programs.firewall_helper,
                programs.timeout,
                kill_action,
                &mut |pid| active.retain_until_group_gone(pid),
            )
            .map_err(map_firewall_error)?;
            Ok(ActionResult::FirewallOpened { consoles })
        }
        DoctorAction::ServiceStart => {
            run_service(&mut active, programs, false, kill_action)?;
            Ok(ActionResult::Done)
        }
        DoctorAction::ServiceEnable => {
            run_service(&mut active, programs, true, kill_action)?;
            Ok(ActionResult::Done)
        }
        DoctorAction::ModprobeNvidia => {
            run_pkexec(
                &mut active,
                programs,
                &programs.modprobe,
                &["nvidia".to_string()],
                kill_action,
            )?;
            Ok(ActionResult::Done)
        }
        DoctorAction::ModprobeUhid => {
            run_pkexec(
                &mut active,
                programs,
                &programs.modprobe,
                &["uhid".to_string()],
                kill_action,
            )?;
            Ok(ActionResult::Done)
        }
        DoctorAction::AvahiStart => {
            run_pkexec(
                &mut active,
                programs,
                &programs.systemctl,
                &[
                    "enable".to_string(),
                    "--now".to_string(),
                    "avahi-daemon".to_string(),
                ],
                kill_action,
            )?;
            Ok(ActionResult::Done)
        }
        DoctorAction::CdiGenerate { output } => {
            let output_arg = format!("--output={}", output.display());
            run_pkexec(
                &mut active,
                programs,
                &programs.nvidia_ctk,
                &["cdi".to_string(), "generate".to_string(), output_arg],
                kill_action,
            )?;
            Ok(ActionResult::Done)
        }
    }
}

/// Runs one allow-listed doctor action with the fixed production programs.
pub fn execute_doctor_action(value: &Value) -> Result<ActionResult, ActionError> {
    execute_doctor_action_with(value, &ActionPrograms::production())
}
