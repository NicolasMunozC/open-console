use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::firewalld::FirewalldBackend;
use crate::net::LanSubnet;
use crate::ports::{published_ports, Proto};
use crate::raw::{iptables_has_filtering_input, nft_has_filtering_input, RawKind};
use crate::runner::{command_timeout, run_tool, RunError};
use crate::test_overrides;
use crate::ufw::UfwBackend;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RuleKey {
    pub subnet: String,
    pub port: u16,
    pub proto: Proto,
}

pub struct OpOutcome {
    pub added: usize,
    pub removed: usize,
    pub satisfied: usize,
}

pub struct OpFailure {
    pub code: i32,
    pub message: String,
}

pub enum Backend {
    Ufw(UfwBackend),
    UfwInactive(UfwBackend),
    Firewalld(FirewalldBackend),
    FirewalldAndUfw {
        ufw: UfwBackend,
        firewalld: FirewalldBackend,
    },
    FirewalldStopped,
    Unmanaged(RawKind),
    None,
}

pub fn expected_keys(console: u32, subnets: &[LanSubnet]) -> BTreeSet<RuleKey> {
    let mut out = BTreeSet::new();
    let Some(ports) = published_ports(console) else {
        return out;
    };
    for lan in subnets {
        for port in ports {
            out.insert(RuleKey {
                subnet: lan.subnet.to_string(),
                port: port.port,
                proto: port.proto,
            });
        }
    }
    out
}

fn find_tool(override_name: &str, candidates: &[&str]) -> Option<PathBuf> {
    if let Some(path) = test_overrides::path(override_name) {
        return path.is_file().then_some(path);
    }
    for candidate in candidates {
        let path = PathBuf::from(candidate);
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

fn find_ufw() -> Option<PathBuf> {
    find_tool(
        "OCF_TEST_UFW",
        &["/usr/sbin/ufw", "/usr/bin/ufw", "/sbin/ufw", "/bin/ufw"],
    )
}

fn find_firewalld() -> Option<PathBuf> {
    find_tool(
        "OCF_TEST_FIREWALLD",
        &[
            "/usr/bin/firewall-cmd",
            "/usr/sbin/firewall-cmd",
            "/bin/firewall-cmd",
            "/sbin/firewall-cmd",
        ],
    )
}

fn find_nft() -> Option<PathBuf> {
    find_tool(
        "OCF_TEST_NFT",
        &["/usr/sbin/nft", "/usr/bin/nft", "/sbin/nft", "/bin/nft"],
    )
}

fn find_iptables() -> Option<PathBuf> {
    find_tool(
        "OCF_TEST_IPTABLES",
        &[
            "/usr/sbin/iptables",
            "/usr/bin/iptables",
            "/sbin/iptables",
            "/bin/iptables",
        ],
    )
}

fn excerpt(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_string()
    } else {
        let mut out: String = trimmed.chars().take(max_chars).collect();
        out.push_str("...");
        out
    }
}

pub fn run_checked(program: &Path, args: &[&str], what: &str) -> Result<String, String> {
    match run_tool(program, args, command_timeout()) {
        Ok(out) if out.code == Some(0) => Ok(out.stdout),
        Ok(out) => {
            let combined = [out.stderr.trim(), out.stdout.trim()]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("; ");
            let detail = if combined.is_empty() {
                "no output".to_string()
            } else {
                excerpt(&combined, 1000)
            };
            Err(format!(
                "{what} failed (exit {}): {detail}",
                out.code
                    .map(|code| code.to_string())
                    .unwrap_or_else(|| "signal".to_string())
            ))
        }
        Err(RunError::NotFound) => Err(format!("{what} failed: tool not found")),
        Err(err) => Err(format!("{what} failed: {err}")),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ServiceState {
    Active,
    Inactive,
}

fn ufw_state(path: &Path) -> Result<ServiceState, String> {
    match run_tool(path, &["status"], command_timeout()) {
        Ok(out) if out.code == Some(0) => {
            let mut state = None;
            for line in out.stdout.lines() {
                let line = line.trim();
                if let Some(value) = line.strip_prefix("Status:") {
                    state = match value.trim() {
                        "active" => Some(ServiceState::Active),
                        "inactive" => Some(ServiceState::Inactive),
                        other => {
                            return Err(format!("ufw status returned unknown state '{other}'"))
                        }
                    };
                    break;
                }
            }
            state.ok_or_else(|| "ufw status output has no 'Status:' line".to_string())
        }
        Ok(out) => {
            let combined = format!("{} {}", out.stderr, out.stdout);
            Err(format!(
                "ufw status failed (exit {}): {}",
                out.code
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "signal".to_string()),
                excerpt(&combined, 500)
            ))
        }
        Err(RunError::NotFound) => Ok(ServiceState::Inactive),
        Err(err) => Err(format!("ufw status failed: {err}")),
    }
}

fn firewalld_state(path: &Path) -> Result<ServiceState, String> {
    match run_tool(path, &["--state"], command_timeout()) {
        Ok(out) => {
            let stdout = out.stdout.trim();
            if out.code == Some(0) {
                if stdout == "running" {
                    return Ok(ServiceState::Active);
                }
                if stdout.contains("not running") {
                    return Ok(ServiceState::Inactive);
                }
                return Err(format!(
                    "firewall-cmd --state returned unexpected output '{}'",
                    excerpt(stdout, 200)
                ));
            }
            // `firewall-cmd --state` exits nonzero when the daemon is not
            // running, including DBus connection failures when only the
            // package is installed (for example exit 252 or 36).
            Ok(ServiceState::Inactive)
        }
        Err(RunError::NotFound) => Ok(ServiceState::Inactive),
        Err(err) => Err(format!("firewall-cmd --state failed: {err}")),
    }
}

fn firewalld_offline_has_our_rules(path: &Path) -> bool {
    let offline = path.with_file_name("firewall-offline-cmd");
    match run_tool(
        &offline,
        &["--direct", "--get-all-rules"],
        command_timeout(),
    ) {
        Ok(out) if out.code == Some(0) => out.stdout.contains("open-console console "),
        _ => false,
    }
}

fn detect_raw() -> Result<Backend, String> {
    if let Some(nft) = find_nft() {
        match run_tool(&nft, &["list", "ruleset"], command_timeout()) {
            Err(RunError::NotFound) => {}
            Err(err) => return Err(format!("nftables query failed: {err}")),
            Ok(out) if out.code == Some(0) => {
                if nft_has_filtering_input(&out.stdout) {
                    return Ok(Backend::Unmanaged(RawKind::Nftables));
                }
            }
            Ok(out) => {
                return Err(format!(
                    "nft list ruleset failed (exit {}): {}",
                    out.code
                        .map(|c| c.to_string())
                        .unwrap_or_else(|| "signal".to_string()),
                    excerpt(&format!("{} {}", out.stderr, out.stdout), 500)
                ));
            }
        }
    }
    if let Some(iptables) = find_iptables() {
        match run_tool(&iptables, &["-S", "INPUT"], command_timeout()) {
            Err(RunError::NotFound) => {}
            Err(err) => return Err(format!("iptables query failed: {err}")),
            Ok(out) if out.code == Some(0) => {
                if iptables_has_filtering_input(&out.stdout) {
                    return Ok(Backend::Unmanaged(RawKind::Iptables));
                }
            }
            Ok(out) => {
                return Err(format!(
                    "iptables -S INPUT failed (exit {}): {}",
                    out.code
                        .map(|c| c.to_string())
                        .unwrap_or_else(|| "signal".to_string()),
                    excerpt(&format!("{} {}", out.stderr, out.stdout), 500)
                ));
            }
        }
    }
    Ok(Backend::None)
}

pub fn detect_backend() -> Result<Backend, String> {
    detect_backend_for(false)
}

pub fn detect_close_backend() -> Result<Backend, String> {
    detect_backend_for(true)
}

fn detect_backend_for(close: bool) -> Result<Backend, String> {
    let ufw_path = find_ufw();
    let firewalld_path = find_firewalld();
    let ufw = match &ufw_path {
        Some(path) => ufw_state(path)?,
        None => ServiceState::Inactive,
    };
    let firewalld = match &firewalld_path {
        Some(path) => firewalld_state(path)?,
        None => ServiceState::Inactive,
    };
    match (ufw, firewalld) {
        (ServiceState::Active, ServiceState::Active) => Err(
            "both ufw and firewalld are active; refusing to change an ambiguous firewall configuration"
                .into(),
        ),
        (ServiceState::Active, ServiceState::Inactive) => Ok(Backend::Ufw(UfwBackend {
            tool: ufw_path.expect("ufw active implies path"),
        })),
        (ServiceState::Inactive, ServiceState::Active) => {
            let firewalld = FirewalldBackend {
                tool: firewalld_path.expect("firewalld active implies path"),
            };
            if close {
                if let Some(ufw) = ufw_path {
                    return Ok(Backend::FirewalldAndUfw {
                        ufw: UfwBackend { tool: ufw },
                        firewalld,
                    });
                }
            }
            Ok(Backend::Firewalld(firewalld))
        }
        (ServiceState::Inactive, ServiceState::Inactive) => {
            if close {
                if let Some(path) = ufw_path {
                    if let Some(firewalld) = &firewalld_path {
                        if firewalld_offline_has_our_rules(firewalld) {
                            return Ok(Backend::FirewalldStopped);
                        }
                    }
                    return Ok(Backend::UfwInactive(UfwBackend { tool: path }));
                }
                if firewalld_path.is_some() {
                    return Ok(Backend::FirewalldStopped);
                }
                return detect_raw();
            }
            detect_raw()
        }
    }
}
