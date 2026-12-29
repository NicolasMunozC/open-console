//! Firewall opening through the installed helper and `pkexec`.
//!
//! The desktop app, like the `ocd` CLI, keeps the daemon unprivileged: the
//! only privileged step is running `/usr/lib/open-console/oc-firewall open <n>`
//! through `/usr/bin/pkexec` with fixed absolute program paths, fixed
//! arguments and a validated console number. No shell is involved and the page
//! supplies nothing but that number.

use crate::operations::MAX_CONSOLE_INDEX;
use serde::Serialize;
use std::fmt;
use std::path::Path;
use std::process::{Command, Stdio};

pub const CONSOLE_FIREWALL_PKEXEC_PATH: &str = "/usr/bin/pkexec";
pub const CONSOLE_FIREWALL_HELPER_PATH: &str = "/usr/lib/open-console/oc-firewall";
const MAX_DETAIL_CHARS: usize = 400;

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
    let joined = parts.join("; ");
    if joined.chars().count() <= MAX_DETAIL_CHARS {
        joined
    } else {
        let mut out: String = joined.chars().take(MAX_DETAIL_CHARS).collect();
        out.push_str("...");
        out
    }
}

fn exit_error(code: Option<i32>, detail: String) -> FirewallError {
    match code {
        Some(126) => FirewallError::cancelled(),
        Some(127) => FirewallError::new(
            "firewall_not_authorized",
            "not authorized or no authentication agent (pkexec exit 127)",
        ),
        Some(1) => {
            let detail = if detail.is_empty() {
                detail
            } else {
                format!(": {detail}")
            };
            FirewallError::new(
                "firewall_failed",
                format!("helper failed (helper exit 1){detail}"),
            )
        }
        Some(2) => {
            let detail = if detail.is_empty() {
                detail
            } else {
                format!(": {detail}")
            };
            FirewallError::new(
                "firewall_failed",
                format!("helper rejected the request (helper exit 2){detail}"),
            )
        }
        Some(3) => {
            let detail = if detail.is_empty() {
                detail
            } else {
                format!(": {detail}")
            };
            FirewallError::new(
                "firewall_unknown_firewall",
                format!("unmanaged firewall (helper exit 3){detail}"),
            )
        }
        Some(4) => {
            let detail = if detail.is_empty() {
                detail
            } else {
                format!(": {detail}")
            };
            FirewallError::new(
                "firewall_partial",
                format!("partial firewall change (helper exit 4){detail}"),
            )
        }
        Some(5) => {
            let detail = if detail.is_empty() {
                detail
            } else {
                format!(": {detail}")
            };
            FirewallError::new(
                "firewall_conflict",
                format!("conflict with a user firewall rule (helper exit 5){detail}"),
            )
        }
        Some(6) => FirewallError::new(
            "firewall_root_required",
            "root is required for the firewall helper (helper exit 6)",
        ),
        Some(other) => {
            let detail = if detail.is_empty() {
                detail
            } else {
                format!(": {detail}")
            };
            FirewallError::new(
                "firewall_failed",
                format!("helper failed (exit {other}){detail}"),
            )
        }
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

/// Test seam: runs the same fixed invocation as [`open_console_firewall`] with
/// explicit program paths so tests can use a fake helper without touching the
/// system `pkexec` or the real `oc-firewall`.
#[doc(hidden)]
pub fn open_console_firewall_with(
    console: u32,
    pkexec: &Path,
    helper: &Path,
) -> Result<(), FirewallError> {
    validate_console(console)?;
    if !helper_installed_at(helper) {
        return Err(FirewallError::new(
            "firewall_helper_missing",
            "firewall helper is not installed (/usr/lib/open-console/oc-firewall)",
        ));
    }
    let mut command = Command::new(pkexec);
    command.arg(helper).arg("open").arg(console.to_string());
    // Same as the CLI's automatic call: keep stdin for pkexec's authentication
    // agent, capture the helper's output to report a bounded reason.
    command
        .stdin(Stdio::inherit())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    match command.output() {
        Ok(output) if output.status.success() => Ok(()),
        Ok(output) => {
            let detail = collapse_detail(&output.stdout, &output.stderr);
            Err(exit_error(output.status.code(), detail))
        }
        Err(err) => Err(FirewallError::new(
            "firewall_failed",
            format!("cannot run pkexec: {err}"),
        )),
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
