//! User-side firewall helper invocation through pkexec.
//!
//! `ocd` and the daemon stay unprivileged: only the user's CLI runs the
//! installed helper, and only through `pkexec` with fixed absolute paths and
//! exact arguments. The automatic calls from `console add`/`remove` never
//! change their exit code or stdout when the helper fails.

use crate::config::{config_path_from_env, load_config};
use crate::console::MAX_CONSOLE_INDEX;
use crate::error::OcdError;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const PKEXEC_PATH: &str = "/usr/bin/pkexec";
pub const HELPER_PATH: &str = "/usr/lib/open-console/oc-firewall";
pub const POLKIT_POLICY_PATH: &str =
    "/usr/share/polkit-1/actions/io.github.nicolasmunozc.open-console.firewall.policy";
pub const INSTALL_INSTRUCTIONS: &str = "cargo build --release -p oc-firewall && sudo install -Dm755 target/release/oc-firewall /usr/lib/open-console/oc-firewall && sudo install -Dm644 packaging/polkit/io.github.nicolasmunozc.open-console.firewall.policy /usr/share/polkit-1/actions/io.github.nicolasmunozc.open-console.firewall.policy";

const MAX_DETAIL_CHARS: usize = 400;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirewallVerb {
    Open,
    Close,
    Status,
}

impl FirewallVerb {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Close => "close",
            Self::Status => "status",
        }
    }

    fn retry_command(self, index: u32) -> String {
        format!("ocd console firewall {index} {}", self.as_str())
    }
}

fn pkexec_path() -> PathBuf {
    crate::test_overrides::path("OCD_PKEXEC").unwrap_or_else(|| PathBuf::from(PKEXEC_PATH))
}

pub(crate) fn helper_path() -> PathBuf {
    crate::test_overrides::path("OCD_FIREWALL_HELPER").unwrap_or_else(|| PathBuf::from(HELPER_PATH))
}

fn helper_installed_at(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    match std::fs::metadata(path) {
        Ok(metadata) => metadata.is_file() && (metadata.permissions().mode() & 0o111 != 0),
        Err(_) => false,
    }
}

pub fn helper_installed() -> bool {
    helper_installed_at(&helper_path())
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

fn exit_reason(code: Option<i32>, detail: String) -> String {
    let (base, include_detail) = match code {
        Some(126) => (
            "authorization cancelled (pkexec exit 126)".to_string(),
            false,
        ),
        Some(127) => (
            "not authorized or no authentication agent (pkexec exit 127)".to_string(),
            false,
        ),
        Some(1) => ("helper failed (helper exit 1)".to_string(), true),
        Some(2) => (
            "helper rejected the request (helper exit 2)".to_string(),
            true,
        ),
        Some(3) => ("unmanaged firewall (helper exit 3)".to_string(), true),
        Some(4) => ("partial firewall change (helper exit 4)".to_string(), true),
        Some(5) => (
            "conflict with a user firewall rule (helper exit 5)".to_string(),
            true,
        ),
        Some(6) => (
            "root is required for the firewall helper (helper exit 6)".to_string(),
            true,
        ),
        Some(other) => (format!("helper failed (exit {other})"), true),
        None => ("helper terminated by signal".to_string(), true),
    };
    if include_detail && !detail.is_empty() {
        format!("{base}: {detail}")
    } else {
        base
    }
}

fn helper_missing_reason() -> String {
    format!("firewall helper is not installed (install with: {INSTALL_INSTRUCTIONS})")
}

fn automatic_failure_message(verb: FirewallVerb, index: u32, reason: &str) -> String {
    let (happened, action) = match verb {
        FirewallVerb::Open => (
            format!("console {index} was created, but its firewall ports could not be opened"),
            "open",
        ),
        FirewallVerb::Close => (
            format!("console {index} was removed, but its firewall rules could not be closed"),
            "close",
        ),
        FirewallVerb::Status => (format!("console {index} firewall status failed"), "status"),
    };
    format!("{happened}: {reason}; retry: ocd console firewall {index} {action}")
}

fn run_pkexec_captured(verb: FirewallVerb, index: u32) -> Result<(), String> {
    let mut command = Command::new(pkexec_path());
    command
        .arg(helper_path())
        .arg(verb.as_str())
        .arg(index.to_string());
    // Keep the controlling terminal (stdin) so pkexec's internal textual
    // authentication agent can prompt, while capturing the helper's output.
    command
        .stdin(Stdio::inherit())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    match command.output() {
        Ok(output) if output.status.success() => Ok(()),
        Ok(output) => {
            let detail = collapse_detail(&output.stdout, &output.stderr);
            Err(exit_reason(output.status.code(), detail))
        }
        Err(err) => Err(format!("cannot run pkexec: {err}")),
    }
}

/// Runs the automatic firewall step for `console add` (open) or `console
/// remove` (close). Returns the single stderr message to print on failure; the
/// console operation itself has already succeeded and must not change.
pub fn automatic_failure(verb: FirewallVerb, index: u32) -> Option<String> {
    if !helper_installed() {
        return Some(automatic_failure_message(
            verb,
            index,
            &helper_missing_reason(),
        ));
    }
    match run_pkexec_captured(verb, index) {
        Ok(()) => None,
        Err(reason) => Some(automatic_failure_message(verb, index, &reason)),
    }
}

fn explicit_failure(verb: FirewallVerb, index: u32, reason: String) -> OcdError {
    OcdError::failure(format!(
        "console {index} firewall {} failed: {reason}; retry: {}",
        verb.as_str(),
        verb.retry_command(index)
    ))
}

fn run_pkexec_inherited(verb: FirewallVerb, index: u32) -> Result<(), OcdError> {
    let mut command = Command::new(pkexec_path());
    command
        .arg(helper_path())
        .arg(verb.as_str())
        .arg(index.to_string());
    command
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    match command.status() {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(explicit_failure(
            verb,
            index,
            exit_reason(status.code(), String::new()),
        )),
        Err(err) => Err(explicit_failure(
            verb,
            index,
            format!("cannot run pkexec: {err}"),
        )),
    }
}

fn write_captured_output(stdout: &[u8], stderr: &[u8], extra_stderr: Option<&str>) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(stdout);
    let _ = out.flush();
    let mut err = std::io::stderr().lock();
    let _ = err.write_all(stderr);
    if let Some(extra) = extra_stderr {
        let _ = err.write_all(extra.as_bytes());
    }
    let _ = err.flush();
}

fn state_note(index: u32, stdout: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(stdout);
    if text.lines().any(|line| line.trim_end() == "state\tblocked") {
        return Some(format!(
            "ocd: console {index} firewall is blocked by a conflicting firewall rule\n"
        ));
    }
    None
}

fn run_pkexec_status(index: u32) -> Result<(), OcdError> {
    let mut command = Command::new(pkexec_path());
    command
        .arg(helper_path())
        .arg(FirewallVerb::Status.as_str())
        .arg(index.to_string());
    command
        .stdin(Stdio::inherit())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    match command.output() {
        Ok(output) if output.status.success() => {
            let note = state_note(index, &output.stdout);
            write_captured_output(&output.stdout, &output.stderr, note.as_deref());
            Ok(())
        }
        Ok(output) => {
            let detail = collapse_detail(&output.stdout, &output.stderr);
            Err(explicit_failure(
                FirewallVerb::Status,
                index,
                exit_reason(output.status.code(), detail),
            ))
        }
        Err(err) => Err(explicit_failure(
            FirewallVerb::Status,
            index,
            format!("cannot run pkexec: {err}"),
        )),
    }
}

fn run_status(index: u32) -> Result<(), OcdError> {
    let mut direct = Command::new(helper_path());
    direct.arg("status").arg(index.to_string());
    direct
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    match direct.output() {
        Ok(output) if output.status.success() => {
            let note = state_note(index, &output.stdout);
            write_captured_output(&output.stdout, &output.stderr, note.as_deref());
            Ok(())
        }
        // Exit 6 means only root is missing; ask pkexec for the authoritative
        // answer. Any other non-zero exit is reported without prompting.
        Ok(output) if output.status.code() == Some(6) => run_pkexec_status(index),
        Ok(output) => {
            let detail = collapse_detail(&output.stdout, &output.stderr);
            Err(explicit_failure(
                FirewallVerb::Status,
                index,
                exit_reason(output.status.code(), detail),
            ))
        }
        Err(err) => Err(explicit_failure(
            FirewallVerb::Status,
            index,
            format!("cannot run firewall helper: {err}"),
        )),
    }
}

pub fn run_firewall_command(index: u32, verb: FirewallVerb) -> Result<(), OcdError> {
    if index == 0 || index > MAX_CONSOLE_INDEX {
        return Err(OcdError::usage(format!(
            "console number must be between 1 and {MAX_CONSOLE_INDEX}"
        )));
    }
    if verb == FirewallVerb::Open {
        let path = config_path_from_env()?;
        let config = load_config(&path)?;
        if !config.consoles.iter().any(|console| console.index == index) {
            return Err(OcdError::failure(format!("console {index} does not exist")));
        }
    }
    if !helper_installed() {
        return Err(explicit_failure(verb, index, helper_missing_reason()));
    }
    match verb {
        FirewallVerb::Status => run_status(index),
        FirewallVerb::Open | FirewallVerb::Close => run_pkexec_inherited(verb, index),
    }
}
