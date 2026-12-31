//! Read-only host diagnosis for `ocd doctor`.
//!
//! Every check runs independently, external commands are bounded by a short
//! timeout, and nothing here changes the host: no password prompt, no podman
//! run, no console or Steam start, no config or file writes.

use crate::config::{
    admin_socket_path_from_env, config_path_from_env, data_dir_from_env, load_config, Config,
};
use crate::console::MAX_CONSOLE_INDEX;
use crate::discovery;
use crate::error::OcdError;
use crate::firewall;
use crate::runtime::{
    self, Lib32CheckError, PodmanRuntime, RuntimeConfig, RuntimeError, CONTAINER_CONTRACT_VERSION,
};
use crate::saves;
use crate::test_overrides;
use serde::Serialize;
use std::collections::BTreeSet;
use std::ffi::CString;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const COMMAND_TIMEOUT: Duration = Duration::from_secs(5);
const GIB: u64 = 1024 * 1024 * 1024;
const MIN_FREE: u64 = 2 * GIB;
const WARN_FREE: u64 = 10 * GIB;
const SHIPPED_UDEV_RULE: &str =
    include_str!("../../../images/console/host/72-open-console-console-input.rules");
const UDEV_INSTALL: &str = "sudo install -m 644 images/console/host/72-open-console-console-input.rules /etc/udev/rules.d/ && sudo udevadm control --reload";
const POLICY_INSTALL: &str = "sudo install -Dm644 packaging/polkit/io.github.nicolasmunozc.open-console.firewall.policy /usr/share/polkit-1/actions/io.github.nicolasmunozc.open-console.firewall.policy";
const CDI_ETC_YAML: &str = "/etc/cdi/nvidia.yaml";
const CDI_RUN_YAML: &str = "/var/run/cdi/nvidia.yaml";
const CDI_ETC_JSON: &str = "/etc/cdi/nvidia.json";
const CDI_RUN_JSON: &str = "/var/run/cdi/nvidia.json";
const CDI_GENERATE: &str = "sudo nvidia-ctk cdi generate --output=/etc/cdi/nvidia.yaml";
const UHID_RULE_INSTALL: &str = "sudo install -m 644 images/console/host/71-open-console-uhid.rules /etc/udev/rules.d/ && sudo udevadm control --reload && sudo udevadm trigger --subsystem-match=misc --sysname-match=uhid";
const UHID_ALREADY_INSTALLED_PREFIX: &str = "the uhid rule is installed; access exists only during an active local session: log in locally on the PC or reboot, then run: ";
const DOCTOR_RERUN: &str = "ocd doctor";
const CONFIG_FIX_PREFIX: &str = "fix the config first and run: ";
const SHIPPED_UHID_RULE: &str =
    include_str!("../../../images/console/host/71-open-console-uhid.rules");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    Ok,
    Warn,
    Fail,
    Skip,
}

impl Status {
    fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Warn => "warn",
            Self::Fail => "fail",
            Self::Skip => "skip",
        }
    }
}

fn doctor_timeout() -> Duration {
    test_overrides::var("OCD_TEST_DOCTOR_TIMEOUT_MS")
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|ms| *ms >= 10)
        .map(Duration::from_millis)
        .unwrap_or(COMMAND_TIMEOUT)
}

fn sanitize_field(value: &str) -> String {
    value
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

fn format_check_line(check: &Check) -> String {
    let status = check.status.as_str();
    let name = sanitize_field(check.name);
    let found = sanitize_field(&check.found);
    match (&check.fix, check.status) {
        (Some(fix), Status::Warn | Status::Fail | Status::Skip) => {
            format!("{status}\t{name}\t{found}\t{}", sanitize_field(&fix.text))
        }
        _ => format!("{status}\t{name}\t{found}"),
    }
}

fn print_checks(checks: &[Check]) {
    use std::io::Write;
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    for check in checks {
        if writeln!(out, "{}", format_check_line(check)).is_err() {
            return;
        }
    }
    let _ = out.flush();
}

#[derive(Debug, Clone)]
enum Action {
    FirewallCheck { consoles: Vec<u32> },
    FirewallOpen { consoles: Vec<u32> },
    ServiceStart,
    ServiceEnable,
    ModprobeNvidia,
    ModprobeUhid,
    AvahiStart,
    CdiGenerateEtcYaml,
    CdiGenerateRunYaml,
    CdiGenerateEtcJson,
    CdiGenerateRunJson,
}

impl Action {
    fn to_json(&self) -> JsonAction {
        let (id, consoles) = match self {
            Self::FirewallCheck { consoles } => ("firewall_check", Some(consoles.clone())),
            Self::FirewallOpen { consoles } => ("firewall_open", Some(consoles.clone())),
            Self::ServiceStart => ("service_start", None),
            Self::ServiceEnable => ("service_enable", None),
            Self::ModprobeNvidia => ("modprobe_nvidia", None),
            Self::ModprobeUhid => ("modprobe_uhid", None),
            Self::AvahiStart => ("avahi_start", None),
            Self::CdiGenerateEtcYaml => ("cdi_generate_etc_yaml", None),
            Self::CdiGenerateRunYaml => ("cdi_generate_run_yaml", None),
            Self::CdiGenerateEtcJson => ("cdi_generate_etc_json", None),
            Self::CdiGenerateRunJson => ("cdi_generate_run_json", None),
        };
        JsonAction { id, consoles }
    }
}

fn cdi_action_for_path(path: &Path) -> Option<Action> {
    match path.to_str()? {
        CDI_ETC_YAML => Some(Action::CdiGenerateEtcYaml),
        CDI_RUN_YAML => Some(Action::CdiGenerateRunYaml),
        CDI_ETC_JSON => Some(Action::CdiGenerateEtcJson),
        CDI_RUN_JSON => Some(Action::CdiGenerateRunJson),
        _ => None,
    }
}

fn cdi_generate_command(path: &Path) -> String {
    let shown = path.display().to_string();
    format!(
        "sudo nvidia-ctk cdi generate --output={}",
        crate::text::shell_quote_if_needed(&shown)
    )
}

#[derive(Debug, Serialize)]
struct JsonAction {
    id: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    consoles: Option<Vec<u32>>,
}

#[derive(Debug, Serialize)]
struct JsonCheck {
    id: &'static str,
    status: Status,
    found: String,
    fix: Option<String>,
    commands: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    action: Option<JsonAction>,
}

#[derive(Debug, Serialize)]
struct JsonDoctor {
    version: u32,
    checks: Vec<JsonCheck>,
}

fn json_document(checks: &[Check]) -> JsonDoctor {
    JsonDoctor {
        version: 1,
        checks: checks
            .iter()
            .map(|check| {
                let (fix, commands) = match (&check.fix, check.status) {
                    (Some(fix), Status::Warn | Status::Fail | Status::Skip) => {
                        (Some(sanitize_field(&fix.text)), fix.commands.clone())
                    }
                    _ => (None, Vec::new()),
                };
                JsonCheck {
                    id: check.name,
                    status: check.status,
                    found: sanitize_field(&check.found),
                    fix,
                    commands,
                    action: check.action.as_ref().map(Action::to_json),
                }
            })
            .collect(),
    }
}

fn print_json_checks(checks: &[Check]) -> Result<(), OcdError> {
    use std::io::Write;
    let text = serde_json::to_string(&json_document(checks))
        .map_err(|err| OcdError::failure(format!("cannot print doctor JSON: {err}")))?;
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let _ = writeln!(out, "{text}");
    let _ = out.flush();
    Ok(())
}

#[derive(Debug)]
struct Fix {
    text: String,
    commands: Vec<String>,
}

impl Fix {
    fn prose(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            commands: Vec::new(),
        }
    }

    fn command(command: impl Into<String>) -> Self {
        let command = command.into();
        Self {
            text: command.clone(),
            commands: vec![command],
        }
    }

    fn run(prefix: impl AsRef<str>, command: impl Into<String>) -> Self {
        let command = command.into();
        Self {
            text: format!("{}{command}", prefix.as_ref()),
            commands: vec![command],
        }
    }

    fn wrapped(
        prefix: impl AsRef<str>,
        command: impl Into<String>,
        suffix: impl AsRef<str>,
    ) -> Self {
        let command = command.into();
        Self {
            text: format!("{}{command}{}", prefix.as_ref(), suffix.as_ref()),
            commands: vec![command],
        }
    }

    fn two_commands(
        prefix: impl AsRef<str>,
        first: impl Into<String>,
        middle: impl AsRef<str>,
        second: impl Into<String>,
    ) -> Self {
        let first = first.into();
        let second = second.into();
        Self {
            text: format!("{}{first}{}{second}", prefix.as_ref(), middle.as_ref()),
            commands: vec![first, second],
        }
    }

    fn join(parts: Vec<Self>) -> Option<Self> {
        if parts.is_empty() {
            return None;
        }
        let mut text = Vec::new();
        let mut commands = Vec::new();
        for part in parts {
            text.push(part.text);
            commands.extend(part.commands);
        }
        Some(Self {
            text: text.join("; "),
            commands,
        })
    }
}

fn remove_file_fix(prefix: &str, path: &Path) -> Fix {
    let shown = path.display().to_string();
    let command = format!("sudo rm {}", crate::text::shell_quote_if_needed(&shown));
    Fix {
        text: format!("{prefix}sudo rm {shown}"),
        commands: vec![command],
    }
}

fn config_fix() -> Fix {
    Fix::run(CONFIG_FIX_PREFIX, DOCTOR_RERUN)
}

fn nvidia_fix() -> Fix {
    Fix::wrapped(
        "install the NVIDIA driver and load it (for example: ",
        "sudo modprobe nvidia",
        ")",
    )
}

fn lib32_install_fix() -> Fix {
    Fix::run("install them with: ", "sudo pacman -S lib32-nvidia-utils")
}

struct Check {
    status: Status,
    name: &'static str,
    found: String,
    fix: Option<Fix>,
    action: Option<Action>,
}

impl Check {
    fn ok(name: &'static str, found: impl Into<String>) -> Self {
        Self {
            status: Status::Ok,
            name,
            found: found.into(),
            fix: None,
            action: None,
        }
    }

    fn warn(name: &'static str, found: impl Into<String>, fix: Fix) -> Self {
        Self {
            status: Status::Warn,
            name,
            found: found.into(),
            fix: Some(fix),
            action: None,
        }
    }

    fn fail(name: &'static str, found: impl Into<String>, fix: Fix) -> Self {
        Self {
            status: Status::Fail,
            name,
            found: found.into(),
            fix: Some(fix),
            action: None,
        }
    }

    fn skip(name: &'static str, found: impl Into<String>, fix: Fix) -> Self {
        Self {
            status: Status::Skip,
            name,
            found: found.into(),
            fix: Some(fix),
            action: None,
        }
    }

    fn action(mut self, action: Action) -> Self {
        self.action = Some(action);
        self
    }
}

/// Runs every doctor check and prints to stdout. Called by the `doctor`
/// subcommand in `crates/ocd/src/cli.rs:116-119`: `false` prints tab-separated
/// lines (`ocd doctor`), `true` prints versioned JSON (`ocd doctor --json`);
/// both are covered by `doctor_json_matches_human_lines_exit_code_and_stderr`
/// (`crates/ocd/tests/doctor.rs`). A JSON failure prints nothing and exits 1.
pub fn run_doctor(json: bool) -> Result<(), OcdError> {
    let config_path_result = config_path_from_env();
    let config_path = config_path_result.as_ref().ok().cloned();
    let config_result = match &config_path_result {
        Ok(path) => Some(load_config(path)),
        Err(_) => None,
    };
    let config = config_result
        .as_ref()
        .and_then(|result| result.as_ref().ok());

    let mut runtime_config = RuntimeConfig {
        command_timeout: doctor_timeout(),
        ..RuntimeConfig::default()
    };
    if let Some(config) = config {
        if let Ok(library) = config.steamapps_path() {
            runtime_config.library_steamapps = library;
        }
        runtime_config.local_games = config.games.clone();
    }
    let runtime = PodmanRuntime::with_system_probe(runtime_config);

    let (driver, driver_check) = check_nvidia_driver();
    let requested_cdi = requested_cdi_device(&runtime);
    let cdi_scan = scan_cdi();
    let cdi_analysis = analyze_cdi(&cdi_scan, requested_cdi.as_ref(), driver.as_deref());

    let mut checks = vec![
        check_config(&config_path_result, &config_result),
        check_profiles(config, config_path.as_deref()),
        check_library(config, config_path.as_deref()),
        check_image(&runtime),
        driver_check,
        check_cdi(driver.as_deref(), &cdi_analysis),
        check_stale_cdi(driver.as_deref(), &cdi_analysis),
        check_lib32(&runtime, driver.as_deref()),
    ];
    let groups = check_gamepad_groups(&runtime);
    let groups_ok = groups.status == Status::Ok;
    checks.push(groups);
    checks.push(check_gamepad_subgid(&runtime, groups_ok));
    checks.push(check_uhid(&runtime));
    checks.push(check_udev_rule());
    let helper_installed = firewall::helper_installed();
    checks.push(check_firewall_helper(helper_installed));
    checks.push(check_firewall_policy());
    checks.push(check_firewall_ports(config, helper_installed));
    checks.push(check_discovery(config));
    checks.push(check_nvenc(driver.as_deref(), &cdi_analysis));
    checks.push(check_disk_space(config));
    checks.push(check_service());
    checks.push(check_daemon());

    let fails = checks
        .iter()
        .filter(|check| check.status == Status::Fail)
        .count();
    if json {
        print_json_checks(&checks)?;
    } else {
        print_checks(&checks);
    }
    if fails > 0 {
        let word = if fails == 1 { "check" } else { "checks" };
        return Err(OcdError::failure(format!(
            "doctor found {fails} failing {word}"
        )));
    }
    Ok(())
}

fn check_config(
    path_result: &Result<PathBuf, OcdError>,
    load_result: &Option<Result<Config, OcdError>>,
) -> Check {
    match path_result {
        Err(err) => Check::fail(
            "config",
            err.to_string(),
            Fix::prose("set XDG_CONFIG_HOME or HOME to a valid directory"),
        ),
        Ok(path) => match load_result {
            Some(Ok(_)) => Check::ok("config", format!("valid ({})", path.display())),
            Some(Err(err)) => Check::fail(
                "config",
                err.to_string(),
                Fix::prose(format!("fix '{}' (see docs/CONFIG.md)", path.display())),
            ),
            None => Check::fail("config", "could not read the config file", config_fix()),
        },
    }
}

fn config_display(config_path: Option<&Path>) -> String {
    config_path
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| "the config file".to_string())
}

fn check_profiles(config: Option<&Config>, config_path: Option<&Path>) -> Check {
    let Some(config) = config else {
        return Check::skip("profiles", "config is not valid", config_fix());
    };
    if config.profiles.is_empty() {
        return Check::ok("profiles", "no profiles configured");
    }
    let missing: Vec<String> = config
        .profiles
        .iter()
        .filter(|profile| !profile.home.is_dir())
        .map(|profile| {
            RuntimeError::MissingProfileHome {
                profile: profile.id.clone(),
                path: profile.home.clone(),
            }
            .to_string()
        })
        .collect();
    if !missing.is_empty() {
        return Check::fail(
            "profiles",
            missing.join("; "),
            Fix::prose(format!(
                "create the missing profile home or fix it in '{}'",
                config_display(config_path)
            )),
        );
    }
    let count = config.profiles.len();
    let found = if count == 1 {
        "1 profile home exists".to_string()
    } else {
        format!("{count} profile homes exist")
    };
    Check::ok("profiles", found)
}

fn check_library(config: Option<&Config>, config_path: Option<&Path>) -> Check {
    let Some(config) = config else {
        return Check::skip("library", "config is not valid", config_fix());
    };
    let path = match config.steamapps_path() {
        Ok(path) => path,
        Err(err) => {
            return Check::fail(
                "library",
                err.to_string(),
                Fix::prose(format!(
                    "set [library] steamapps in '{}' (see docs/CONFIG.md)",
                    config_display(config_path)
                )),
            )
        }
    };
    let message = match fs::metadata(&path) {
        Ok(metadata) if metadata.is_dir() => {
            return Check::ok("library", format!("exists ({})", path.display()))
        }
        Ok(_) => "not a directory".to_string(),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => "directory not found".to_string(),
        Err(err) => err.to_string(),
    };
    let found = RuntimeError::LibraryUnavailable {
        path: path.clone(),
        message,
    }
    .to_string();
    Check::fail(
        "library",
        found,
        Fix::prose(format!(
            "create '{}' or set [library] steamapps in '{}'",
            path.display(),
            config_display(config_path)
        )),
    )
}

fn check_image(runtime: &PodmanRuntime) -> Check {
    let image = runtime.config().image.clone();
    let build_command = format!(
        "podman build -t {} -f images/console/Containerfile .",
        crate::text::shell_quote_if_needed(&image)
    );
    let build_fix = Fix {
        text: format!("podman build -t {image} -f images/console/Containerfile ."),
        commands: vec![build_command],
    };
    match runtime.check_image_contract() {
        Ok(()) => Check::ok(
            "image",
            format!(
                "image '{}' has contract '{}'",
                runtime.config().image,
                CONTAINER_CONTRACT_VERSION
            ),
        ),
        Err(err @ RuntimeError::MissingImage { .. })
        | Err(err @ RuntimeError::ImageContractMismatch { .. }) => {
            Check::fail("image", err.to_string(), build_fix)
        }
        Err(RuntimeError::PodmanFailed { code, stderr, .. }) => {
            let exit = code
                .map(|value| value.to_string())
                .unwrap_or_else(|| "signal".to_string());
            let detail = stderr.trim();
            let found = if detail.is_empty() {
                format!("cannot use podman to check the container image (exit {exit})")
            } else {
                format!("cannot use podman to check the container image (exit {exit}): {detail}")
            };
            Check::fail(
                "image",
                found,
                Fix::two_commands(
                    "check that podman works (for example: ",
                    "podman info",
                    ") and try: ",
                    DOCTOR_RERUN,
                ),
            )
        }
        Err(RuntimeError::Spawn { .. }) => Check::fail(
            "image",
            format!("cannot run podman '{}'", runtime.config().podman.display()),
            Fix::run(
                "install podman or fix the podman binary, then try: ",
                DOCTOR_RERUN,
            ),
        ),
        Err(RuntimeError::Timeout { .. }) => Check::fail(
            "image",
            "podman timed out while checking the container image",
            Fix::two_commands(
                "check whether podman is responsive (for example: ",
                "podman info",
                ") and try: ",
                DOCTOR_RERUN,
            ),
        ),
        Err(err) => Check::fail(
            "image",
            err.to_string(),
            Fix::run("check podman and try: ", DOCTOR_RERUN),
        ),
    }
}

fn nvidia_version_path() -> PathBuf {
    test_overrides::path("OCD_TEST_NVIDIA_VERSION_FILE")
        .unwrap_or_else(|| PathBuf::from("/proc/driver/nvidia/version"))
}

fn check_nvidia_driver() -> (Option<String>, Check) {
    let path = nvidia_version_path();
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(_) => {
            return (
                None,
                Check::fail(
                    "nvidia_driver",
                    format!(
                        "NVIDIA driver is not loaded (cannot read '{}')",
                        path.display()
                    ),
                    nvidia_fix(),
                )
                .action(Action::ModprobeNvidia),
            )
        }
    };
    match parse_driver_version(&text) {
        Some(version) => (
            Some(version.clone()),
            Check::ok("nvidia_driver", format!("loaded driver {version}")),
        ),
        None => (
            None,
            Check::fail(
                "nvidia_driver",
                format!("cannot find the driver version in '{}'", path.display()),
                nvidia_fix(),
            )
            .action(Action::ModprobeNvidia),
        ),
    }
}

fn parse_driver_version(text: &str) -> Option<String> {
    let line = text.lines().find(|line| line.contains("NVRM version:"))?;
    line.split_whitespace().find_map(|token| {
        let trimmed = token.trim_matches(|c: char| !(c.is_ascii_digit() || c == '.'));
        is_driver_version(trimmed).then(|| trimmed.to_string())
    })
}

fn is_driver_version(token: &str) -> bool {
    let parts: Vec<&str> = token.split('.').collect();
    matches!(parts.len(), 2 | 3)
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()))
}

fn version_key(version: &str) -> Vec<u64> {
    version
        .split('.')
        .map(|part| part.parse::<u64>().unwrap_or(u64::MAX))
        .collect()
}

fn versions_match(a: &str, b: &str) -> bool {
    version_key(a) == version_key(b)
}

fn version_from_filename(name: &str) -> Option<String> {
    let index = name.find(".so.")?;
    let rest = &name[index + 4..];
    let version: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    is_driver_version(&version).then_some(version)
}

fn is_driver_library(base: &str) -> bool {
    matches!(
        base,
        "libcuda"
            | "libnvidia-glcore"
            | "libnvidia-encode"
            | "libnvidia-ml"
            | "libnvidia-ptxjitcompiler"
            | "libnvidia-allocator"
            | "libnvidia-cfg"
            | "libnvidia-fbc"
            | "libnvidia-nvvm"
            | "libnvidia-tls"
            | "libnvidia-eglcore"
            | "libnvidia-glvkspirv"
            | "libnvidia-rtcore"
            | "libnvidia-nvoptix"
            | "libnvidia-vulkan-producer"
            | "libnvidia-gpucomp"
            | "libnvidia-opencl"
            | "libnvidia-compiler"
            | "libnvidia-nvjpeg"
            | "libnvidia-nvjitlink"
            | "libnvidia-pkcs11"
    )
}

fn versions_from_host_paths(paths: &[PathBuf]) -> BTreeSet<String> {
    let mut cuda = BTreeSet::new();
    let mut driver = BTreeSet::new();
    for path in paths {
        let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
            continue;
        };
        let Some(index) = name.find(".so.") else {
            continue;
        };
        let rest = &name[index + 4..];
        let version: String = rest
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect();
        if !is_driver_version(&version) {
            continue;
        }
        let base = &name[..index];
        if base == "libcuda" {
            cuda.insert(version);
        } else if is_driver_library(base) {
            driver.insert(version);
        }
    }
    if cuda.is_empty() {
        driver
    } else {
        cuda
    }
}

struct CdiSpec {
    path: PathBuf,
    in_run: bool,
    kind: String,
    devices: BTreeSet<String>,
    versions: BTreeSet<String>,
    encode_paths: Vec<PathBuf>,
}

struct CdiError {
    path: PathBuf,
    message: String,
}

struct CdiScan {
    specs: Vec<CdiSpec>,
    errors: Vec<CdiError>,
}

struct CdiRequest {
    kind: String,
    device: String,
}

fn requested_cdi_device(runtime: &PodmanRuntime) -> Option<CdiRequest> {
    let raw = runtime.config().gpu_device.as_deref()?;
    let (kind, device) = raw.split_once('=')?;
    if kind.is_empty() || device.is_empty() {
        return None;
    }
    Some(CdiRequest {
        kind: kind.to_string(),
        device: device.to_string(),
    })
}

fn cdi_etc_dir() -> PathBuf {
    test_overrides::path("OCD_TEST_CDI_ETC_DIR").unwrap_or_else(|| PathBuf::from("/etc/cdi"))
}

fn cdi_run_dir() -> PathBuf {
    test_overrides::path("OCD_TEST_CDI_RUN_DIR").unwrap_or_else(|| PathBuf::from("/var/run/cdi"))
}

fn cdi_spec_from_parts(
    path: PathBuf,
    in_run: bool,
    kind: String,
    devices: BTreeSet<String>,
    host_paths: Vec<PathBuf>,
) -> CdiSpec {
    let versions = versions_from_host_paths(&host_paths);
    let encode_paths = host_paths
        .into_iter()
        .filter(|host_path| {
            host_path
                .file_name()
                .and_then(|value| value.to_str())
                .is_some_and(|name| name.contains("libnvidia-encode.so"))
        })
        .collect();
    CdiSpec {
        path,
        in_run,
        kind,
        devices,
        versions,
        encode_paths,
    }
}

fn collect_json_host_paths(value: &serde_json::Value, paths: &mut Vec<PathBuf>) {
    match value {
        serde_json::Value::Object(object) => {
            if let Some(host_path) = object.get("hostPath").and_then(|item| item.as_str()) {
                let path = PathBuf::from(host_path);
                if !paths.contains(&path) {
                    paths.push(path);
                }
            }
            for item in object.values() {
                collect_json_host_paths(item, paths);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                collect_json_host_paths(item, paths);
            }
        }
        _ => {}
    }
}

fn parse_cdi_value(
    value: &serde_json::Value,
) -> Result<(String, BTreeSet<String>, Vec<PathBuf>), String> {
    let kind = value
        .get("kind")
        .and_then(|item| item.as_str())
        .map(str::trim)
        .filter(|kind| !kind.is_empty())
        .ok_or_else(|| "expected an object with a non-empty string kind".to_string())?
        .to_string();
    let mut devices = BTreeSet::new();
    if let Some(entries) = value.get("devices").and_then(|item| item.as_array()) {
        for entry in entries {
            if let Some(name) = entry.get("name").and_then(|item| item.as_str()) {
                devices.insert(name.to_string());
            }
        }
    }
    let mut host_paths = Vec::new();
    collect_json_host_paths(value, &mut host_paths);
    Ok((kind, devices, host_paths))
}

fn collect_cdi_dir(dir: &Path, in_run: bool, specs: &mut Vec<CdiSpec>, errors: &mut Vec<CdiError>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        if !path.is_file() {
            continue;
        }
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or("");
        if !matches!(extension, "yaml" | "json") {
            continue;
        }
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) => {
                errors.push(CdiError {
                    path: path.clone(),
                    message: format!("cannot read CDI spec '{}': {err}", path.display()),
                });
                continue;
            }
        };
        let parsed: Result<serde_json::Value, String> = if extension == "json" {
            serde_json::from_str(&text).map_err(|err| err.to_string())
        } else {
            serde_saphyr::from_str(&text).map_err(|err| err.to_string())
        };
        match parsed {
            Ok(value) => match parse_cdi_value(&value) {
                Ok((kind, devices, host_paths)) => {
                    if kind == "nvidia.com/gpu" {
                        specs.push(cdi_spec_from_parts(path, in_run, kind, devices, host_paths));
                    }
                }
                Err(err) => errors.push(CdiError {
                    path: path.clone(),
                    message: format!("invalid CDI spec '{}': {err}", path.display()),
                }),
            },
            Err(err) => {
                let format = extension.to_ascii_uppercase();
                errors.push(CdiError {
                    path: path.clone(),
                    message: format!("invalid CDI {format} in '{}': {err}", path.display()),
                });
            }
        }
    }
}

fn scan_cdi() -> CdiScan {
    let mut specs = Vec::new();
    let mut errors = Vec::new();
    collect_cdi_dir(&cdi_etc_dir(), false, &mut specs, &mut errors);
    collect_cdi_dir(&cdi_run_dir(), true, &mut specs, &mut errors);
    specs.sort_by(|a, b| (a.in_run, &a.path).cmp(&(b.in_run, &b.path)));
    CdiScan { specs, errors }
}

fn spec_matches(spec: &CdiSpec, driver: &str) -> bool {
    !spec.versions.is_empty()
        && spec
            .versions
            .iter()
            .all(|version| versions_match(version, driver))
}

struct CdiAnalysis<'a> {
    specs: &'a [CdiSpec],
    errors: &'a [CdiError],
    request: Option<&'a CdiRequest>,
    selected: Option<&'a CdiSpec>,
    conflicts: Vec<Vec<&'a CdiSpec>>,
    superseded: Vec<(&'a CdiSpec, &'a CdiSpec)>,
    other_stale: Vec<&'a CdiSpec>,
}

fn analyze_cdi<'a>(
    scan: &'a CdiScan,
    request: Option<&'a CdiRequest>,
    driver: Option<&str>,
) -> CdiAnalysis<'a> {
    let mut analysis = CdiAnalysis {
        specs: &scan.specs,
        errors: &scan.errors,
        request,
        selected: None,
        conflicts: Vec::new(),
        superseded: Vec::new(),
        other_stale: Vec::new(),
    };
    let Some(request) = request else {
        return analysis;
    };
    let mut by_dir: [Vec<&CdiSpec>; 2] = [Vec::new(), Vec::new()];
    for spec in &scan.specs {
        if spec.kind != request.kind {
            continue;
        }
        if spec.devices.contains(&request.device) {
            by_dir[usize::from(spec.in_run)].push(spec);
        } else if let Some(driver) = driver {
            if !spec_matches(spec, driver) {
                analysis.other_stale.push(spec);
            }
        }
    }
    for candidates in &by_dir {
        if candidates.len() > 1 {
            analysis.conflicts.push(candidates.clone());
        }
    }
    if analysis.conflicts.is_empty() {
        let mut previous: Option<&CdiSpec> = None;
        for candidates in &by_dir {
            if let Some(spec) = candidates.first().copied() {
                if let Some(previous) = previous {
                    analysis.superseded.push((previous, spec));
                }
                previous = Some(spec);
                analysis.selected = Some(spec);
            }
        }
    }
    analysis
}

fn version_list(versions: &BTreeSet<String>) -> String {
    versions.iter().cloned().collect::<Vec<_>>().join(", ")
}

fn quoted_path_list<'a>(specs: impl Iterator<Item = &'a CdiSpec>) -> Vec<String> {
    specs
        .map(|spec| format!("'{}'", spec.path.display()))
        .collect()
}

fn check_cdi(driver: Option<&str>, analysis: &CdiAnalysis<'_>) -> Check {
    let Some(driver) = driver else {
        return Check::skip(
            "cdi",
            "NVIDIA driver version is unknown",
            Fix::prose("fix the nvidia_driver check first"),
        );
    };
    let Some(request) = analysis.request else {
        return Check::skip(
            "cdi",
            "no GPU CDI device configured",
            Fix::prose("configure the GPU device or run on the PC with the NVIDIA GPU"),
        );
    };
    if !analysis.conflicts.is_empty() {
        let mut found = Vec::new();
        let mut fixes = Vec::new();
        for group in &analysis.conflicts {
            let quoted = quoted_path_list(group.iter().copied());
            let named = if quoted.len() == 2 {
                format!("{} and {}", quoted[0], quoted[1])
            } else {
                quoted.join(", ")
            };
            let directory = group[0]
                .path
                .parent()
                .map(|path| path.display().to_string())
                .unwrap_or_default();
            let verb = if quoted.len() == 2 {
                "both define"
            } else {
                "all define"
            };
            found.push(format!(
                "CDI specs {named} {verb} {}={} in '{directory}'; Podman cannot resolve it",
                request.kind, request.device
            ));
            let fix = if quoted.len() == 2 {
                format!(
                    "remove one of them ({} or {}) with: sudo rm {}",
                    quoted[0], quoted[1], quoted[1]
                )
            } else {
                format!(
                    "remove all but one of them ({}) (for example: sudo rm {})",
                    quoted.join(", "),
                    quoted[1]
                )
            };
            fixes.push(Fix::prose(fix));
        }
        return Check::fail("cdi", found.join("; "), Fix::join(fixes).unwrap());
    }
    let Some(selected) = analysis.selected else {
        if !analysis.errors.is_empty() {
            let found = analysis
                .errors
                .iter()
                .map(|error| error.message.clone())
                .collect::<Vec<_>>()
                .join("; ");
            let fix = analysis
                .errors
                .iter()
                .map(|error| Fix::prose(format!("fix or remove '{}'", error.path.display())))
                .collect::<Vec<_>>();
            return Check::fail("cdi", found, Fix::join(fix).unwrap());
        }
        return Check::fail(
            "cdi",
            format!(
                "no NVIDIA CDI spec defines {}={} in '{}' or '{}'",
                request.kind,
                request.device,
                cdi_etc_dir().display(),
                cdi_run_dir().display()
            ),
            Fix::run("generate one with: ", CDI_GENERATE),
        )
        .action(Action::CdiGenerateEtcYaml);
    };
    if !spec_matches(selected, driver) {
        let found = if selected.versions.is_empty() {
            format!(
                "effective NVIDIA CDI spec '{}' does not name a driver version",
                selected.path.display()
            )
        } else {
            format!(
                "effective NVIDIA CDI spec '{}' names {} but loaded driver is {driver}",
                selected.path.display(),
                version_list(&selected.versions)
            )
        };
        let shown = selected.path.display().to_string();
        let command = cdi_generate_command(&selected.path);
        let fix = Fix {
            text: format!("regenerate it with: sudo nvidia-ctk cdi generate --output={shown}"),
            commands: vec![command],
        };
        let check = Check::fail("cdi", found, fix);
        return match cdi_action_for_path(&selected.path) {
            Some(action) => check.action(action),
            None => check,
        };
    }
    Check::ok(
        "cdi",
        format!(
            "NVIDIA CDI spec matches driver {driver} ({})",
            selected.path.display()
        ),
    )
}

fn check_stale_cdi(driver: Option<&str>, analysis: &CdiAnalysis<'_>) -> Check {
    let Some(driver) = driver else {
        return Check::skip(
            "stale_cdi",
            "NVIDIA driver version is unknown",
            Fix::prose("fix the nvidia_driver check first"),
        );
    };
    let Some(request) = analysis.request else {
        return Check::skip(
            "stale_cdi",
            "no GPU CDI device configured",
            Fix::prose("configure the GPU device or run on the PC with the NVIDIA GPU"),
        );
    };
    if !analysis.conflicts.is_empty() {
        return Check::skip(
            "stale_cdi",
            "the effective CDI spec has a problem; see the cdi check",
            Fix::prose("fix the cdi check first"),
        );
    }
    if analysis.specs.is_empty() && analysis.errors.is_empty() {
        return Check::skip(
            "stale_cdi",
            "no CDI specs found",
            Fix::prose("generate an NVIDIA CDI spec first (see the cdi check)"),
        );
    }
    let Some(selected) = analysis.selected else {
        return Check::skip(
            "stale_cdi",
            "the effective CDI spec has a problem; see the cdi check",
            Fix::prose("fix the cdi check first"),
        );
    };
    if !spec_matches(selected, driver) {
        return Check::skip(
            "stale_cdi",
            "the effective CDI spec is stale; see the cdi check",
            Fix::prose("fix the cdi check first"),
        );
    }
    let mut warnings = Vec::new();
    let mut fixes = Vec::new();
    for error in analysis.errors {
        warnings.push(error.message.clone());
        fixes.push(Fix::prose(format!(
            "fix or remove '{}'",
            error.path.display()
        )));
    }
    for (old, new) in &analysis.superseded {
        if !spec_matches(old, driver) {
            let versions = if old.versions.is_empty() {
                "an unknown driver version".to_string()
            } else {
                version_list(&old.versions)
            };
            warnings.push(format!(
                "CDI spec '{}' names {versions} but loaded driver is {driver}; it is overridden by the valid spec '{}' so Podman uses that one for now",
                old.path.display(),
                new.path.display()
            ));
            fixes.push(remove_file_fix("remove the stale file with: ", &old.path));
        } else {
            warnings.push(format!(
                "CDI spec '{}' duplicates the valid spec '{}' and is overridden so Podman uses that one for now",
                old.path.display(),
                new.path.display()
            ));
            fixes.push(remove_file_fix(
                "remove the duplicate file with: ",
                &old.path,
            ));
        }
    }
    for spec in &analysis.other_stale {
        let detail = if spec.versions.is_empty() {
            "does not name a driver version".to_string()
        } else {
            format!(
                "names {} but loaded driver is {driver}",
                version_list(&spec.versions)
            )
        };
        warnings.push(format!(
            "CDI spec '{}' {detail}; it does not define {}={}, so it does not affect the console",
            spec.path.display(),
            request.kind,
            request.device
        ));
        fixes.push(remove_file_fix("remove the stale file with: ", &spec.path));
    }
    if !warnings.is_empty() {
        return Check::warn("stale_cdi", warnings.join("; "), Fix::join(fixes).unwrap());
    }
    Check::ok("stale_cdi", "no stale or conflicting CDI specs")
}

fn lib32_binds(runtime: &PodmanRuntime) -> Result<Vec<PathBuf>, Lib32CheckError> {
    match &runtime.config().lib32_binds {
        Some(binds) => Ok(binds.clone()),
        None => runtime.discover_lib32_binds_checked(),
    }
}

fn check_lib32(runtime: &PodmanRuntime, driver: Option<&str>) -> Check {
    let binds = match lib32_binds(runtime) {
        Ok(binds) => binds,
        Err(Lib32CheckError::NotInstalled) => {
            return Check::fail(
                "lib32",
                "32-bit NVIDIA libraries are not installed",
                lib32_install_fix(),
            )
        }
        Err(Lib32CheckError::Failed(err)) => {
            return Check::fail(
                "lib32",
                format!("cannot check 32-bit NVIDIA libraries: {err}"),
                Fix::two_commands(
                    "check that pacman works (for example: ",
                    "pacman -Q lib32-nvidia-utils",
                    ") and try: ",
                    DOCTOR_RERUN,
                ),
            )
        }
    };
    if binds.is_empty() {
        return Check::fail(
            "lib32",
            "32-bit NVIDIA libraries are not installed",
            lib32_install_fix(),
        );
    }
    for path in &binds {
        if !path.exists() {
            return Check::fail(
                "lib32",
                format!(
                    "32-bit NVIDIA library file is missing: '{}'",
                    path.display()
                ),
                lib32_install_fix(),
            );
        }
    }
    let mut versions = BTreeSet::new();
    for path in &binds {
        if let Some(name) = path.file_name().and_then(|value| value.to_str()) {
            if let Some(version) = version_from_filename(name) {
                versions.insert(version);
            }
        }
    }
    if versions.is_empty() {
        let Some(driver) = driver else {
            return Check::skip(
                "lib32",
                "32-bit NVIDIA libraries are present but the loaded driver version is unknown",
                Fix::prose("fix the nvidia_driver check first"),
            );
        };
        return Check::warn(
            "lib32",
            "32-bit NVIDIA libraries are present but their driver version could not be determined",
            Fix::wrapped(
                format!("make sure the 32-bit libraries match driver {driver} (on Arch: "),
                "sudo pacman -Syu lib32-nvidia-utils",
                ")",
            ),
        );
    }
    let Some(driver) = driver else {
        return Check::skip(
            "lib32",
            format!(
                "32-bit NVIDIA libraries are {} but the loaded driver version is unknown",
                version_list(&versions)
            ),
            Fix::prose("fix the nvidia_driver check first"),
        );
    };
    if versions
        .iter()
        .all(|version| versions_match(version, driver))
    {
        Check::ok(
            "lib32",
            format!("32-bit NVIDIA libraries match driver {driver}"),
        )
    } else {
        Check::fail(
            "lib32",
            format!(
                "32-bit NVIDIA libraries are {} but loaded driver is {driver}",
                version_list(&versions)
            ),
            Fix::run(
                "update them to match the driver with: ",
                "sudo pacman -Syu lib32-nvidia-utils",
            ),
        )
    }
}

fn check_gamepad_groups(runtime: &PodmanRuntime) -> Check {
    for console in 1..=MAX_CONSOLE_INDEX {
        if let Err(err) = runtime.host_group_gid(console) {
            return Check::fail(
                "gamepad_groups",
                err.to_string(),
                Fix::prose("run the one-time host setup commands in images/console/host/README.md"),
            );
        }
    }
    Check::ok(
        "gamepad_groups",
        format!("host groups oc-console-1..{MAX_CONSOLE_INDEX} exist"),
    )
}

fn check_gamepad_subgid(runtime: &PodmanRuntime, groups_ok: bool) -> Check {
    if !groups_ok {
        return Check::skip(
            "gamepad_subgid",
            "host groups are missing",
            Fix::prose("fix the gamepad_groups check first"),
        );
    }
    let user = match runtime.resolve_user() {
        Ok(user) => user,
        Err(err) => {
            let user = runtime.config().user.clone();
            let subgid = runtime.config().subgid_file.display();
            return Check::fail(
                "gamepad_subgid",
                err.to_string(),
                Fix::prose(format!(
                    "add the subgid range for user '{user}' to '{subgid}' (see images/console/host/README.md)"
                )),
            );
        }
    };
    for console in 1..=MAX_CONSOLE_INDEX {
        if let Err(err) = runtime.resolve_container_gid_with_user(console, &user) {
            let user = runtime.config().user.clone();
            let subgid = runtime.config().subgid_file.display();
            return Check::fail(
                "gamepad_subgid",
                err.to_string(),
                Fix::prose(format!(
                    "add the subgid range for user '{user}' to '{subgid}' (see images/console/host/README.md)"
                )),
            );
        }
    }
    Check::ok(
        "gamepad_subgid",
        format!(
            "subgid maps oc-console-1..{MAX_CONSOLE_INDEX} for user '{}'",
            runtime.config().user
        ),
    )
}

fn path_accessible_rw(path: &Path) -> bool {
    let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    unsafe { libc::access(c_path.as_ptr(), libc::R_OK | libc::W_OK) == 0 }
}

fn uhid_rule_path() -> PathBuf {
    test_overrides::path("OCD_TEST_UHID_RULE_PATH")
        .unwrap_or_else(|| PathBuf::from("/etc/udev/rules.d/71-open-console-uhid.rules"))
}

fn check_uhid(runtime: &PodmanRuntime) -> Check {
    let Some(path) = &runtime.config().uhid else {
        return Check::ok("uhid", "not required (disabled)");
    };
    if fs::metadata(path).is_err() {
        let found = RuntimeError::MissingUhid { path: path.clone() }.to_string();
        return Check::fail(
            "uhid",
            found,
            Fix::wrapped(
                format!(
                    "load the uhid module and allow access to '{}' (for example: ",
                    path.display()
                ),
                "sudo modprobe uhid",
                ")",
            ),
        )
        .action(Action::ModprobeUhid);
    }
    if path_accessible_rw(path) {
        Check::ok(
            "uhid",
            format!("'{}' is readable and writable", path.display()),
        )
    } else {
        let rule_installed =
            fs::read_to_string(uhid_rule_path()).is_ok_and(|text| text == SHIPPED_UHID_RULE);
        let fix = if rule_installed {
            Fix::run(UHID_ALREADY_INSTALLED_PREFIX, DOCTOR_RERUN)
        } else {
            Fix::command(UHID_RULE_INSTALL)
        };
        Check::fail(
            "uhid",
            format!(
                "uhid device '{}' is not readable and writable by the current user",
                path.display()
            ),
            fix,
        )
    }
}

fn udev_rule_path() -> PathBuf {
    test_overrides::path("OCD_TEST_UDEV_RULE_PATH")
        .unwrap_or_else(|| PathBuf::from("/etc/udev/rules.d/72-open-console-console-input.rules"))
}

fn check_udev_rule() -> Check {
    let path = udev_rule_path();
    match fs::read_to_string(&path) {
        Err(_) => Check::fail(
            "udev_rule",
            format!("udev rule is not installed at '{}'", path.display()),
            Fix::command(UDEV_INSTALL),
        ),
        Ok(text) if text != SHIPPED_UDEV_RULE => Check::fail(
            "udev_rule",
            format!(
                "udev rule '{}' differs from the shipped rule",
                path.display()
            ),
            Fix::command(UDEV_INSTALL),
        ),
        Ok(_) => Check::ok(
            "udev_rule",
            format!(
                "installed and matches the shipped rule ({})",
                path.display()
            ),
        ),
    }
}

fn check_firewall_helper(installed: bool) -> Check {
    let path = firewall::helper_path();
    if installed {
        Check::ok("firewall_helper", format!("installed ({})", path.display()))
    } else {
        Check::fail(
            "firewall_helper",
            format!("firewall helper is not installed ({})", path.display()),
            Fix::run("install it with: ", firewall::INSTALL_INSTRUCTIONS),
        )
    }
}

fn polkit_policy_path() -> PathBuf {
    test_overrides::path("OCD_TEST_POLKIT_POLICY_PATH")
        .unwrap_or_else(|| PathBuf::from(firewall::POLKIT_POLICY_PATH))
}

fn check_firewall_policy() -> Check {
    let path = polkit_policy_path();
    if path.is_file() {
        Check::ok("firewall_policy", format!("installed ({})", path.display()))
    } else {
        Check::fail(
            "firewall_policy",
            format!("polkit policy is not installed ({})", path.display()),
            Fix::command(POLICY_INSTALL),
        )
    }
}

fn parse_firewall_state(stdout: &str) -> Option<String> {
    stdout.lines().find_map(|line| {
        line.strip_prefix("state\t")
            .map(|state| state.trim().to_string())
            .filter(|state| !state.is_empty())
    })
}

fn check_firewall_ports(config: Option<&Config>, helper_installed: bool) -> Check {
    let Some(config) = config else {
        return Check::skip("firewall_ports", "config is not valid", config_fix());
    };
    if config.consoles.is_empty() {
        return Check::ok("firewall_ports", "no consoles configured");
    }
    if !helper_installed {
        return Check::skip(
            "firewall_ports",
            "firewall helper is not installed",
            Fix::prose("install the firewall helper first (see the firewall_helper check)"),
        );
    }
    let timeout = doctor_timeout();
    let started = Instant::now();
    let mut consoles = config.consoles.clone();
    consoles.sort_by_key(|console| console.index);
    let mut lines = Vec::new();
    let mut fail_fixes = Vec::new();
    let mut skip_fixes = Vec::new();
    let mut any_fail = false;
    let mut any_skip = false;
    let mut timed_out = false;
    let mut openable_consoles = Vec::new();
    let mut skipped_consoles = Vec::new();
    for console in consoles {
        let index = console.index;
        let status_fix = format!("ocd console firewall {index} status");
        if timed_out || started.elapsed() >= timeout {
            if !any_fail && !any_skip {
                any_fail = true;
                lines.push(format!(
                    "console {index} firewall status timed out after {}ms",
                    timeout.as_millis()
                ));
                fail_fixes.push(Fix::command(status_fix));
            } else {
                lines.push(format!(
                    "console {index} firewall status not checked after timeout"
                ));
            }
            continue;
        }
        let remaining = timeout.saturating_sub(started.elapsed());
        let args = vec!["status".to_string(), index.to_string()];
        match runtime::run_timed(&firewall::helper_path(), &args, remaining) {
            Err(RuntimeError::Timeout { .. }) => {
                timed_out = true;
                any_fail = true;
                lines.push(format!(
                    "console {index} firewall status timed out after {}ms",
                    timeout.as_millis()
                ));
                fail_fixes.push(Fix::command(status_fix));
            }
            Err(err) => {
                any_fail = true;
                lines.push(format!("console {index} firewall status failed: {err}"));
                fail_fixes.push(Fix::command(status_fix));
            }
            Ok(result) => match result.code {
                Some(0) => match parse_firewall_state(&result.stdout).as_deref() {
                    Some("open") => lines.push(format!("console {index} firewall is open")),
                    Some("closed") => {
                        any_fail = true;
                        openable_consoles.push(index);
                        lines.push(format!("console {index} firewall is closed"));
                        fail_fixes.push(Fix::command(format!("ocd console firewall {index} open")));
                    }
                    Some("partial") => {
                        any_fail = true;
                        openable_consoles.push(index);
                        lines.push(format!("console {index} firewall is partial"));
                        fail_fixes.push(Fix::command(format!("ocd console firewall {index} open")));
                    }
                    Some(other) => {
                        any_fail = true;
                        lines.push(format!("console {index} firewall is {other}"));
                        fail_fixes.push(Fix::command(status_fix));
                    }
                    None => {
                        any_fail = true;
                        lines.push(format!(
                            "console {index} firewall status did not report a state"
                        ));
                        fail_fixes.push(Fix::command(status_fix));
                    }
                },
                Some(6) => {
                    any_skip = true;
                    skipped_consoles.push(index);
                    lines.push(format!("console {index} firewall status needs root"));
                    skip_fixes.push(Fix::command(status_fix));
                }
                code => {
                    any_fail = true;
                    let detail = if !result.stderr.trim().is_empty() {
                        result.stderr.trim().to_string()
                    } else {
                        result.stdout.trim().to_string()
                    };
                    let code_text = code
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "signal".to_string());
                    let line = if detail.is_empty() {
                        format!("console {index} firewall status failed (exit {code_text})")
                    } else {
                        format!(
                            "console {index} firewall status failed (exit {code_text}): {detail}"
                        )
                    };
                    lines.push(line);
                    fail_fixes.push(Fix::command(status_fix));
                }
            },
        }
    }
    let check = if any_fail {
        Check::fail(
            "firewall_ports",
            lines.join("; "),
            Fix::join(fail_fixes).unwrap(),
        )
    } else if any_skip {
        Check::skip(
            "firewall_ports",
            lines.join("; "),
            Fix::join(skip_fixes).unwrap(),
        )
    } else {
        Check::ok("firewall_ports", lines.join("; "))
    };
    if !openable_consoles.is_empty() {
        check.action(Action::FirewallOpen {
            consoles: openable_consoles,
        })
    } else if !skipped_consoles.is_empty() {
        check.action(Action::FirewallCheck {
            consoles: skipped_consoles,
        })
    } else {
        check
    }
}

fn check_discovery(config: Option<&Config>) -> Check {
    let Some(config) = config else {
        return Check::skip("discovery", "config is not valid", config_fix());
    };
    if !config.discovery.enabled {
        return Check::ok("discovery", "disabled in config");
    }
    let lan_count = discovery::lan_interface_count();
    let avahi = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| format!("cannot start async runtime: {err}"))
        .and_then(|rt| rt.block_on(discovery::check_avahi_on_system_bus()));
    match (lan_count > 0, avahi) {
        (true, Ok(())) => Check::ok(
            "discovery",
            format!(
                "Avahi is running on the system bus; {lan_count} LAN interface{} found",
                if lan_count == 1 { "" } else { "s" }
            ),
        ),
        (false, Ok(())) => Check::fail(
            "discovery",
            "no LAN network interface found",
            Fix::prose("connect the PC to the LAN (an up physical Ethernet or Wi-Fi interface with an IPv4 address)"),
        ),
        (true, Err(err)) => Check::fail(
            "discovery",
            err,
            Fix::run(
                "install and start Avahi with: ",
                "sudo systemctl enable --now avahi-daemon",
            ),
        )
        .action(Action::AvahiStart),
        (false, Err(err)) => Check::fail(
            "discovery",
            format!("no LAN network interface found; {err}"),
            Fix::run(
                "connect the PC to the LAN and start Avahi with: ",
                "sudo systemctl enable --now avahi-daemon",
            ),
        )
        .action(Action::AvahiStart),
    }
}

fn check_nvenc(driver: Option<&str>, analysis: &CdiAnalysis<'_>) -> Check {
    let Some(driver) = driver else {
        return Check::skip(
            "nvenc",
            "NVIDIA driver version is unknown",
            Fix::prose("fix the nvidia_driver check first"),
        );
    };
    let Some(spec) = analysis.selected.filter(|spec| spec_matches(spec, driver)) else {
        return Check::skip(
            "nvenc",
            "no valid NVIDIA CDI spec is available",
            Fix::prose("fix the cdi check first"),
        );
    };
    if spec.encode_paths.is_empty() {
        let command = cdi_generate_command(&spec.path);
        let check = Check::fail(
            "nvenc",
            "NVENC library libnvidia-encode.so is not listed in the NVIDIA CDI spec",
            Fix::wrapped(
                "make sure the NVIDIA CDI spec includes libnvidia-encode.so (regenerate it with: ",
                command,
                ")",
            ),
        );
        return match cdi_action_for_path(&spec.path) {
            Some(action) => check.action(action),
            None => check,
        };
    }
    for path in &spec.encode_paths {
        if !path.is_file() {
            let command = cdi_generate_command(&spec.path);
            // Regenerating the spec cannot install a missing library file, so
            // this fix keeps its command without an action button.
            return Check::fail(
                "nvenc",
                format!("NVENC library '{}' is missing", path.display()),
                Fix::run(
                    "install the NVIDIA driver libraries and regenerate the CDI spec with: ",
                    command,
                ),
            );
        }
    }
    Check::ok(
        "nvenc",
        format!(
            "NVENC library is present for driver {driver} ({}); real encoding is not tested by doctor",
            spec.encode_paths
                .iter()
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    )
}

fn existing_ancestor(path: &Path) -> PathBuf {
    let mut current = path.to_path_buf();
    while !current.exists() {
        match current.parent() {
            Some(parent) if parent != current && !parent.as_os_str().is_empty() => {
                current = parent.to_path_buf();
            }
            _ => return PathBuf::from("/"),
        }
    }
    current
}

fn format_gib(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / GIB as f64)
}

fn disk_fix() -> Fix {
    Fix::prose("free up disk space on the data/library filesystem (at least 10 GiB recommended, 2 GiB required)")
}

fn check_disk_space(config: Option<&Config>) -> Check {
    let Some(config) = config else {
        return Check::skip("disk_space", "config is not valid", config_fix());
    };
    let data_path = match data_dir_from_env() {
        Ok(path) => path,
        Err(err) => {
            return Check::fail(
                "disk_space",
                err.to_string(),
                Fix::prose("set XDG_DATA_HOME or HOME to a valid directory"),
            )
        }
    };
    let library_path = match config.steamapps_path() {
        Ok(path) => path,
        Err(err) => {
            return Check::fail(
                "disk_space",
                err.to_string(),
                Fix::prose("set [library] steamapps in the config (see docs/CONFIG.md)"),
            )
        }
    };
    let data_existing = existing_ancestor(&data_path);
    let library_existing = existing_ancestor(&library_path);
    let data_dev = match fs::metadata(&data_existing) {
        Ok(metadata) => metadata.dev(),
        Err(err) => {
            return Check::fail(
                "disk_space",
                format!("cannot inspect '{}': {err}", data_path.display()),
                Fix::prose("check the data directory path (see docs/CONFIG.md)"),
            )
        }
    };
    let library_dev = match fs::metadata(&library_existing) {
        Ok(metadata) => metadata.dev(),
        Err(err) => {
            return Check::fail(
                "disk_space",
                format!("cannot inspect '{}': {err}", library_path.display()),
                Fix::prose("check the library path in the config (see docs/CONFIG.md)"),
            )
        }
    };
    let (found, lowest) = if data_dev == library_dev {
        let free = match saves::available_space(&data_existing) {
            Ok(free) => free,
            Err(err) => return Check::fail("disk_space", err.to_string(), disk_fix()),
        };
        (
            format!(
                "data and library share one filesystem with {} free",
                format_gib(free)
            ),
            free,
        )
    } else {
        let data_free = match saves::available_space(&data_existing) {
            Ok(free) => free,
            Err(err) => return Check::fail("disk_space", err.to_string(), disk_fix()),
        };
        let library_free = match saves::available_space(&library_existing) {
            Ok(free) => free,
            Err(err) => return Check::fail("disk_space", err.to_string(), disk_fix()),
        };
        (
            format!(
                "data filesystem has {} free; library filesystem has {} free",
                format_gib(data_free),
                format_gib(library_free)
            ),
            data_free.min(library_free),
        )
    };
    if lowest < MIN_FREE {
        Check::fail("disk_space", found, disk_fix())
    } else if lowest < WARN_FREE {
        Check::warn("disk_space", found, disk_fix())
    } else {
        Check::ok("disk_space", found)
    }
}

fn user_unit_installed() -> bool {
    systemd_unit_candidates().iter().any(|path| path.is_file())
}

fn systemd_unit_candidates() -> Vec<PathBuf> {
    if let Some(spec) = test_overrides::nonempty("OCD_TEST_SYSTEMD_UNIT_PATH") {
        return spec
            .split(':')
            .filter(|part| !part.is_empty())
            .map(PathBuf::from)
            .collect();
    }
    let mut candidates = Vec::new();
    let xdg = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty() && path.is_absolute());
    let base = xdg.or_else(|| {
        std::env::var_os("HOME")
            .filter(|home| !home.is_empty())
            .map(|home| PathBuf::from(home).join(".config"))
    });
    if let Some(base) = base {
        candidates.push(base.join("systemd").join("user").join("ocd.service"));
    }
    candidates.push(PathBuf::from("/usr/lib/systemd/user/ocd.service"));
    candidates.push(PathBuf::from("/etc/systemd/user/ocd.service"));
    candidates
}

fn systemctl_path() -> PathBuf {
    test_overrides::path("OCD_TEST_SYSTEMCTL").unwrap_or_else(|| PathBuf::from("systemctl"))
}

fn check_service() -> Check {
    let candidates = systemd_unit_candidates();
    let Some(unit) = candidates.iter().find(|path| path.is_file()) else {
        let shown = candidates
            .first()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "the user unit path".to_string());
        return Check::fail(
            "service",
            format!("user service is not installed ({shown})"),
            Fix::command("install -Dm644 packaging/systemd/ocd.service ~/.config/systemd/user/ocd.service && systemctl --user daemon-reload && systemctl --user enable --now ocd.service"),
        );
    };
    let args = vec![
        "--user".to_string(),
        "is-active".to_string(),
        "ocd.service".to_string(),
    ];
    match runtime::run_timed(&systemctl_path(), &args, doctor_timeout()) {
        Err(err) => Check::warn(
            "service",
            format!("cannot check the user service: {err}"),
            Fix::run("check it with: ", "systemctl --user is-active ocd.service"),
        ),
        Ok(result) => {
            let state = result.stdout.trim().to_string();
            if result.code == Some(0) && state == "active" {
                return Check::ok(
                    "service",
                    format!("installed and active ({})", unit.display()),
                );
            }
            let known_state = matches!(
                state.as_str(),
                "inactive" | "failed" | "activating" | "deactivating" | "reloading" | "maintenance"
            );
            if known_state {
                Check::fail(
                    "service",
                    format!("user service is installed but not running ({state})"),
                    Fix::command("systemctl --user enable --now ocd.service"),
                )
                .action(Action::ServiceEnable)
            } else {
                let detail = if !result.stderr.trim().is_empty() {
                    result.stderr.trim().to_string()
                } else if !result.stdout.trim().is_empty() {
                    result.stdout.trim().to_string()
                } else {
                    let code = result
                        .code
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "signal".to_string());
                    format!("systemctl exited with code {code}")
                };
                Check::warn(
                    "service",
                    format!("cannot check the user service: {detail}"),
                    Fix::run("check it with: ", "systemctl --user is-active ocd.service"),
                )
            }
        }
    }
}

enum DaemonProbe {
    Running,
    NotRunning,
    Failed(String),
}

fn probe_daemon_blocking(socket: &Path, timeout: Duration) -> DaemonProbe {
    let mut stream = match UnixStream::connect(socket) {
        Ok(stream) => stream,
        Err(err)
            if matches!(
                err.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
            ) =>
        {
            return DaemonProbe::NotRunning
        }
        Err(err) => return DaemonProbe::Failed(format!("cannot connect: {err}")),
    };
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    if let Err(err) =
        stream.write_all(b"GET /status HTTP/1.1\r\nHost: ocd\r\nConnection: close\r\n\r\n")
    {
        return match err.kind() {
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => {
                DaemonProbe::Failed(format!("timed out after {}ms", timeout.as_millis()))
            }
            _ => DaemonProbe::Failed(format!("cannot send the status request: {err}")),
        };
    }
    let mut buf = [0u8; 1024];
    let mut filled = 0;
    loop {
        match stream.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(read) => {
                filled += read;
                if buf[..filled].windows(4).any(|window| window == b"\r\n\r\n")
                    || filled == buf.len()
                {
                    break;
                }
            }
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                return DaemonProbe::Failed(format!("timed out after {}ms", timeout.as_millis()))
            }
            Err(err) => {
                return DaemonProbe::Failed(format!("cannot read the status response: {err}"))
            }
        }
    }
    let response = String::from_utf8_lossy(&buf[..filled]);
    let line = response.lines().next().unwrap_or("");
    let code = line
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse::<u16>().ok());
    if line.starts_with("HTTP/1.") && code.is_some_and(|code| (200..300).contains(&code)) {
        DaemonProbe::Running
    } else {
        DaemonProbe::Failed("invalid status response from daemon".to_string())
    }
}

fn probe_daemon(socket: &Path, timeout: Duration) -> DaemonProbe {
    let socket = socket.to_path_buf();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(probe_daemon_blocking(&socket, timeout));
    });
    match rx.recv_timeout(timeout) {
        Ok(result) => result,
        Err(_) => DaemonProbe::Failed(format!("timed out after {}ms", timeout.as_millis())),
    }
}

fn check_daemon() -> Check {
    let socket = match admin_socket_path_from_env() {
        Ok(socket) => socket,
        Err(err) => {
            return Check::warn(
                "daemon",
                format!("cannot check daemon: {err}"),
                Fix::prose("set XDG_RUNTIME_DIR to a directory owned by you with mode 0700"),
            )
        }
    };
    match probe_daemon(&socket, doctor_timeout()) {
        DaemonProbe::Running => Check::ok("daemon", "running"),
        DaemonProbe::NotRunning => {
            let check = Check::warn(
                "daemon",
                "daemon is not running",
                Fix::run("start it with: ", "systemctl --user start ocd.service"),
            );
            if user_unit_installed() {
                check.action(Action::ServiceStart)
            } else {
                check
            }
        }
        DaemonProbe::Failed(reason) => Check::warn(
            "daemon",
            format!("cannot check daemon: {reason}"),
            Fix::run("check the daemon with: ", "ocd status"),
        ),
    }
}

#[cfg(test)]
mod action_tests {
    use super::*;

    fn nvenc_spec(path: &str, encode_paths: Vec<PathBuf>) -> CdiSpec {
        CdiSpec {
            path: PathBuf::from(path),
            in_run: path.starts_with("/var/run/cdi"),
            kind: "nvidia.com/gpu".to_string(),
            devices: ["all".to_string()].into_iter().collect(),
            versions: ["620.85.02".to_string()].into_iter().collect(),
            encode_paths,
        }
    }

    #[test]
    fn cdi_actions_only_target_the_fixed_literal_paths() {
        let cases = [
            ("/etc/cdi/nvidia.yaml", "cdi_generate_etc_yaml"),
            ("/var/run/cdi/nvidia.yaml", "cdi_generate_run_yaml"),
            ("/etc/cdi/nvidia.json", "cdi_generate_etc_json"),
            ("/var/run/cdi/nvidia.json", "cdi_generate_run_json"),
        ];
        for (path, id) in cases {
            let action = cdi_action_for_path(Path::new(path)).expect("fixed literal path");
            assert_eq!(action.to_json().id, id, "{path}");
        }
        for path in [
            "/etc/cdi/nvidia-old.yaml",
            "/etc/cdi/nvidia.yaml.bak",
            "/tmp/nvidia.yaml",
            "/var/run/cdi/other.json",
        ] {
            assert!(
                cdi_action_for_path(Path::new(path)).is_none(),
                "{path} must not have an action"
            );
        }
    }

    #[test]
    fn nvenc_action_targets_the_effective_spec_and_skips_fixes_without_effect() {
        let spec = nvenc_spec("/etc/cdi/nvidia.yaml", Vec::new());
        let analysis = CdiAnalysis {
            specs: std::slice::from_ref(&spec),
            errors: &[],
            request: None,
            selected: Some(&spec),
            conflicts: Vec::new(),
            superseded: Vec::new(),
            other_stale: Vec::new(),
        };
        let check = check_nvenc(Some("620.85.02"), &analysis);
        assert_eq!(
            check.action.as_ref().map(|a| a.to_json().id),
            Some("cdi_generate_etc_yaml")
        );
        let commands = &check.fix.as_ref().expect("fix").commands;
        assert_eq!(
            commands,
            &vec!["sudo nvidia-ctk cdi generate --output=/etc/cdi/nvidia.yaml".to_string()]
        );

        let missing = std::env::temp_dir().join("oc-doctor-nvenc-missing-file");
        let _ = fs::remove_file(&missing);
        let spec = nvenc_spec("/var/run/cdi/nvidia.yaml", vec![missing.clone()]);
        let analysis = CdiAnalysis {
            specs: std::slice::from_ref(&spec),
            errors: &[],
            request: None,
            selected: Some(&spec),
            conflicts: Vec::new(),
            superseded: Vec::new(),
            other_stale: Vec::new(),
        };
        let check = check_nvenc(Some("620.85.02"), &analysis);
        assert!(
            check.action.is_none(),
            "regenerating cannot create a missing library file"
        );
    }
}
