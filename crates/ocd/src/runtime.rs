//! Podman container runtime for one console slot.
//!
//! Every external command is built as an argument vector (never a shell
//! string), runs with a timeout, and its child process group is killed on
//! expiry. All host paths, the podman binary, group/subgid files and the port
//! probe are injectable so tests never touch the real host, config or Steam
//! library.

use crate::config::{
    config_dir_from_env, paths_overlap, resolved_home, validate_profile_id, Config, Console,
    LocalGame, Profile,
};
use crate::console::{
    base_port, block_for_base, ephemeral_range_note_for_block, ephemeral_range_note_for_port,
    PortProbe, MAX_CONSOLE_INDEX,
};
use crate::error::OcdError;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
#[cfg(unix)]
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

/// Version label written on every console container.
pub const CONTAINER_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEFAULT_CONTAINER_NAME_PREFIX: &str = "open-console-";
pub const DEFAULT_IMAGE: &str = "localhost/open-console:dev";
/// Client-side limit for ordinary `oc-profile stop`/release/switch (without
/// an explicit `--timeout`, which stays forced). Derived above the image's
/// outer stop bound so ocd never cuts a graceful client close.
pub const DEFAULT_PROFILE_STOP_TIMEOUT_SECS: u64 = 100;
/// Time the image gives the game process to end after a close request before
/// forcing it (passed to `oc-profile close-game --timeout`).
pub const DEFAULT_CLOSE_GAME_TIMEOUT_SECS: u64 = 10;
/// Upper bound the image puts on closing the source's client after the game
/// ends (for example while Steam saves to the cloud), before killing it.
/// Mirrors `CLIENT_CLOSE_TIMEOUT_SECS` in images/console/oc-game-watch.c.
pub const IMAGE_CLIENT_CLOSE_TIMEOUT_SECS: u64 = 60;
/// Image-side TERM grace (1 s) plus KILL confirmation wait (5 s) after the
/// graceful client-close bound. Mirrors CLIENT_TERM_GRACE_MS and the KILL
/// deadline in oc-game-watch.c.
pub const IMAGE_CLIENT_ESCALATION_SECS: u64 = 6;
/// Default outer `oc-profile stop` timeout when no `--timeout` is forced.
/// Mirrors STOP_TIMEOUT_DEFAULT in images/console/oc-profile.
pub const IMAGE_PROFILE_STOP_DEFAULT_TIMEOUT_SECS: u64 = 70;
/// Default helper lock wait in `oc-profile` and the root entrypoint stop.
/// Mirrors LOCK_WAIT / ROOT_LOCK_WAIT in images/console.
pub const IMAGE_LOCK_WAIT_SECS: u64 = 80;
/// Outer timeout the root entrypoint gives its `oc-profile stop` call.
/// Mirrors ROOT_STOP_OUTER_TIMEOUT_SECS in images/console/root-entrypoint.sh.
pub const IMAGE_ROOT_STOP_OUTER_TIMEOUT_SECS: u64 = 90;
/// Margin for helper startup, process scanning and the kill after the image's
/// client-close bound.
pub const CLOSE_GAME_TIMEOUT_MARGIN_SECS: u64 = 20;
/// Client-side limit for `oc-profile close-game`. It is deliberately above
/// the image's total bound (game close wait + client close bound = 70 s) so
/// ocd never kills the helper while a client is saving to the cloud.
pub const DEFAULT_CLOSE_GAME_COMMAND_TIMEOUT_SECS: u64 = DEFAULT_CLOSE_GAME_TIMEOUT_SECS
    + IMAGE_CLIENT_CLOSE_TIMEOUT_SECS
    + CLOSE_GAME_TIMEOUT_MARGIN_SECS;
/// Grace period given to `podman stop` so the image can finish its own
/// bounded stop (root-entrypoint outer bound 90 s) before SIGKILL.
pub const DEFAULT_CONTAINER_STOP_TIMEOUT_SECS: u64 = 105;
/// Client-side timeout for podman commands (well above the container stop
/// grace so `podman stop` is not killed midway; also the console stop command
/// limit, kept below the launcher's 130 s release budget).
pub const DEFAULT_COMMAND_TIMEOUT_SECS: u64 = 115;
/// Inspect calls used by helper exec commands get at most this long, so the
/// inspect + exec total stays inside the release budget.
const INSPECT_COMMAND_TIMEOUT_SECS: u64 = 5;
/// How long `ocd` waits for a stopped container to disappear after the
/// `podman stop`/`rm` call returns.
pub const DEFAULT_CONTAINER_GONE_TIMEOUT_SECS: u64 = 60;
/// Container label contract version. The package version label is
/// informational; this one gates new picks, never stop/release/recheck.
pub const CONTAINER_CONTRACT_VERSION: &str = "5";

/// Typed failure of the in-container `oc-profile` helper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelperError {
    /// Exit code 2: usage or state error.
    UsageOrState { message: String },
    /// Exit code 3: profile not mounted.
    ProfileNotMounted { message: String },
    /// Exit code 4: setup failed, no profile process started.
    SetupFailed { message: String },
    /// Exit code 5: stray state, fail closed.
    StrayState { message: String },
    /// Any other non-podman exit code.
    UnexpectedExit { code: i32, message: String },
}

impl HelperError {
    pub fn message(&self) -> &str {
        match self {
            Self::UsageOrState { message }
            | Self::ProfileNotMounted { message }
            | Self::SetupFailed { message }
            | Self::StrayState { message }
            | Self::UnexpectedExit { message, .. } => message,
        }
    }

    /// True for helper failures where the helper confirmed no profile process
    /// is running (exit codes 2, 3 and 4). Exit code 5 (stray state) and
    /// unknown exits are uncertain and must fail closed.
    pub fn is_confirmed_cleanup_failure(&self) -> bool {
        matches!(
            self,
            Self::UsageOrState { .. } | Self::ProfileNotMounted { .. } | Self::SetupFailed { .. }
        )
    }
}

impl fmt::Display for HelperError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UsageOrState { message } => write!(f, "oc-profile usage/state error: {message}"),
            Self::ProfileNotMounted { message } => {
                write!(f, "oc-profile profile not mounted: {message}")
            }
            Self::SetupFailed { message } => write!(f, "oc-profile setup failed: {message}"),
            Self::StrayState { message } => write!(f, "oc-profile stray state: {message}"),
            Self::UnexpectedExit { code, message } => {
                write!(f, "oc-profile exited with code {code}: {message}")
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeError {
    Timeout {
        command: String,
        after: Duration,
    },
    Spawn {
        command: String,
        message: String,
    },
    PodmanFailed {
        command: String,
        code: Option<i32>,
        stderr: String,
    },
    UnexpectedOutput {
        command: String,
        output: String,
    },
    Helper {
        console: u32,
        error: HelperError,
    },
    InvalidStatusJson {
        console: u32,
        output: String,
        detail: String,
    },
    InvalidConsoleIndex {
        console: u32,
        max: u32,
    },
    InvalidPortBlock {
        console: u32,
        port: u16,
    },
    PortBusy {
        console: u32,
        port: u16,
    },
    PortProbe {
        message: String,
    },
    InvalidMountPath {
        path: PathBuf,
    },
    MissingProfileHome {
        profile: String,
        path: PathBuf,
    },
    LibraryUnavailable {
        path: PathBuf,
        message: String,
    },
    MissingUhid {
        path: PathBuf,
    },
    MissingImage {
        image: String,
    },
    ImageContractMismatch {
        image: String,
        expected: String,
        found: String,
    },
    MissingHostGroup {
        console: u32,
        group: String,
        path: PathBuf,
    },
    InvalidSubgid {
        console: u32,
        group: String,
        gid: u32,
        user: String,
        path: PathBuf,
        detail: String,
    },
    Io {
        context: String,
        message: String,
    },
    PathOverlap {
        detail: String,
    },
    UserLookup {
        user: String,
        path: PathBuf,
        detail: String,
    },
    NotReady {
        console: u32,
        tail: String,
    },
    ContainerNotRemoved {
        console: u32,
        instance: String,
        mounted_profiles: Vec<String>,
        mounted_games: Vec<String>,
        detail: String,
    },
    RunPending {
        console: u32,
        instance: String,
        mounted_profiles: Vec<String>,
        mounted_games: Vec<String>,
        detail: String,
    },
    ContainerConflict {
        console: u32,
        name: String,
        detail: String,
    },
    StopUnconfirmed {
        console: u32,
        detail: String,
    },
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Timeout { command, after } => write!(
                f,
                "command timed out after {}ms: {command}",
                after.as_millis()
            ),
            Self::Spawn { command, message } => {
                write!(f, "cannot run '{command}': {message}")
            }
            Self::PodmanFailed {
                command,
                code,
                stderr,
            } => {
                let stderr = stderr.trim();
                match (code, stderr.is_empty()) {
                    (Some(code), false) => {
                        write!(f, "podman failed (exit {code}) for '{command}': {stderr}")
                    }
                    (Some(code), true) => write!(f, "podman failed (exit {code}) for '{command}'"),
                    (None, false) => write!(f, "podman failed for '{command}': {stderr}"),
                    (None, true) => write!(f, "podman failed for '{command}'"),
                }
            }
            Self::UnexpectedOutput { command, output } => {
                write!(f, "unexpected podman output from '{command}': {output:?}")
            }
            Self::Helper { console, error } => write!(f, "console {console}: {error}"),
            Self::InvalidStatusJson {
                console,
                output,
                detail,
            } => write!(
                f,
                "console {console}: invalid status JSON from oc-profile ({detail}): {output:?}"
            ),
            Self::InvalidConsoleIndex { console, max } => write!(
                f,
                "console {console} is outside the fixed console pool (1..={max})"
            ),
            Self::InvalidPortBlock { console, port } => write!(
                f,
                "console {console} port {port} has no valid Sunshine port block"
            ),
            Self::PortBusy { console, port } => {
                let note = base_port(*console)
                    .and_then(block_for_base)
                    .filter(|(low, high)| (*low..=*high).contains(port))
                    .and_then(|(low, high)| ephemeral_range_note_for_block(low, high))
                    .or_else(|| ephemeral_range_note_for_port(*port))
                    .unwrap_or_default();
                write!(
                    f,
                    "console {console} cannot start: port {port} is busy on the host{note}"
                )
            }
            Self::PortProbe { message } => write!(f, "cannot probe console ports: {message}"),
            Self::InvalidMountPath { path } => write!(
                f,
                "cannot mount path '{}': podman -v cannot express ':' or ',' in a path",
                path.display()
            ),
            Self::MissingProfileHome { profile, path } => write!(
                f,
                "profile '{profile}' home does not exist or is not a directory: '{}'",
                path.display()
            ),
            Self::LibraryUnavailable { path, message } => write!(
                f,
                "Steam library '{}' is not usable: {message}; set [library] steamapps in the config (see docs/CONFIG.md)",
                path.display()
            ),
            Self::MissingUhid { path } => write!(
                f,
                "uhid device missing: '{}' (expected /dev/uhid); allow the user session to access the host /dev/uhid",
                path.display()
            ),
            Self::MissingImage { image } => write!(
                f,
                "container image '{image}' not found; build it with: podman build -t {image} -f images/console/Containerfile ."
            ),
            Self::ImageContractMismatch {
                image,
                expected,
                found,
            } => write!(
                f,
                "container image '{image}' has contract '{found}' but ocd expects contract '{expected}'; rebuild the image with: podman build -t {image} -f images/console/Containerfile . (and install matching ocd if the image is already current)"
            ),
            Self::MissingHostGroup {
                group,
                path,
                console,
            } => write!(
                f,
                "host group '{group}' for console {console} not found in '{}'; run the one-time host setup in images/console/host/README.md",
                path.display()
            ),
            Self::InvalidSubgid {
                console,
                group,
                gid,
                user,
                path,
                detail,
            } => write!(
                f,
                "host group '{group}' (gid {gid}) for console {console} cannot be mapped for user '{user}' through '{}': {detail}; see images/console/host/README.md",
                path.display()
            ),
            Self::Io { context, message } => write!(f, "{context}: {message}"),
            Self::PathOverlap { detail } => write!(f, "{detail}"),
            Self::UserLookup {
                user,
                path,
                detail,
            } => write!(
                f,
                "cannot resolve user '{user}' in '{}': {detail}",
                path.display()
            ),
            Self::ContainerNotRemoved {
                console, detail, ..
            } => write!(
                f,
                "console {console} container was not removed after a failed start and remains marked as running: {detail}"
            ),
            Self::RunPending {
                console,
                instance,
                detail,
                ..
            } => write!(
                f,
                "console {console} podman run failed and a container with instance '{instance}' may still appear; recorded as pending: {detail}"
            ),
            Self::ContainerConflict {
                console,
                name,
                detail,
            } => write!(
                f,
                "container '{name}' for console {console} is not owned by this instance ({detail}); refusing to touch it"
            ),
            Self::NotReady { console, tail } => {
                if tail.is_empty() {
                    write!(
                        f,
                        "console {console} did not become ready; container removed (no log output)"
                    )
                } else {
                    write!(
                        f,
                        "console {console} did not become ready; container removed; log tail:\n{tail}"
                    )
                }
            }
            Self::StopUnconfirmed { console, detail } => write!(
                f,
                "console {console} container was not confirmed gone after stop and remains marked as running: {detail}"
            ),
        }
    }
}

impl std::error::Error for RuntimeError {}

impl RuntimeError {
    /// Consoles whose container may still exist after a failed start/stop and
    /// therefore must stay marked as running.
    pub fn console_still_running(&self) -> Option<u32> {
        match self {
            Self::ContainerNotRemoved { console, .. } | Self::StopUnconfirmed { console, .. } => {
                Some(*console)
            }
            _ => None,
        }
    }

    /// True when the helper exited 2, 3 or 4 and confirmed no profile process
    /// was left running.
    pub fn is_confirmed_cleanup_helper(&self) -> bool {
        matches!(
            self,
            RuntimeError::Helper { error, .. } if error.is_confirmed_cleanup_failure()
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HelperGame {
    pub source: String,
    pub id: String,
    pub state: String,
    #[serde(default)]
    pub attention: bool,
    /// Additive stage from the image status (absent when unknown or old image).
    #[serde(default)]
    pub stage: Option<serde_json::Value>,
    /// Additive progress from the image status (0-100, only with a stage).
    #[serde(default)]
    pub progress: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsoleStatus {
    pub profile: Option<String>,
    pub running: bool,
    pub session_ready: bool,
    pub busy: bool,
    #[serde(default)]
    pub game: Option<HelperGame>,
    #[serde(default)]
    pub game_state_known: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListedConsoles {
    pub consoles: Vec<u32>,
    pub invalid_labels: Vec<String>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartedConsole {
    pub instance: String,
    pub mounted_profiles: Vec<String>,
    pub mounted_games: Vec<String>,
    pub warnings: Vec<String>,
}

/// Container lifecycle from Podman `State.Running` + `State.Status`.
///
/// Real Podman 6.2.1 reports `Running=false, Status=stopping` while a graceful
/// stop is in progress (also `paused` has `Running=false`). Only definitely
/// ended states (`exited`, `dead`, `created` that never ran) count as
/// `Stopped`; every other non-running state is `Unknown` and must not be
/// treated as a free stopped leftover.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ContainerLifecycle {
    Running,
    Stopped,
    #[default]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ContainerInfo {
    pub id: String,
    pub lifecycle: ContainerLifecycle,
    pub console: Option<u32>,
    pub version: Option<String>,
    pub instance: Option<String>,
    pub profiles_label: Option<String>,
    pub games_label: Option<String>,
    pub contract: Option<String>,
}

impl ContainerInfo {
    pub(crate) fn owned_by(&self, console: u32, instance: &str) -> bool {
        self.console == Some(console) && self.instance.as_deref() == Some(instance)
    }

    pub(crate) fn contract_compatible(&self) -> bool {
        self.contract.as_deref() == Some(CONTAINER_CONTRACT_VERSION)
    }

    pub(crate) fn mounted_profiles(&self) -> Option<Vec<String>> {
        let label = self.profiles_label.as_deref()?;
        if label.is_empty() {
            return Some(Vec::new());
        }
        let mut profiles = Vec::new();
        for part in label.split(',') {
            if validate_profile_id(part).is_err() {
                return None;
            }
            profiles.push(part.to_string());
        }
        Some(profiles)
    }

    pub(crate) fn mounted_games(&self) -> Option<Vec<String>> {
        let Some(label) = self.games_label.as_deref() else {
            return Some(Vec::new());
        };
        if label.is_empty() {
            return Some(Vec::new());
        }
        let mut games = Vec::new();
        for part in label.split(',') {
            if crate::local_game::validate_game_id(part).is_err() {
                return None;
            }
            games.push(part.to_string());
        }
        Some(games)
    }
}

/// Injectable runtime settings. Tests point every path at temporary files
/// and the podman binary at a fake executable.
#[derive(Debug, Clone)]
pub struct RuntimeConfig {
    pub podman: PathBuf,
    pub image: String,
    pub data_dir: PathBuf,
    pub library_steamapps: PathBuf,
    pub local_games: Vec<LocalGame>,
    pub host_dev: PathBuf,
    pub uhid: Option<PathBuf>,
    pub gpu_device: Option<String>,
    pub group_file: PathBuf,
    pub subgid_file: PathBuf,
    pub passwd_file: PathBuf,
    pub user: String,
    pub user_home: PathBuf,
    pub config_dir: PathBuf,
    pub id_command: PathBuf,
    pub instance_id: Option<String>,
    /// `None` discovers 32-bit NVIDIA libraries from the host; `Some`
    /// overrides the list (empty disables them, e.g. in integration tests).
    pub lib32_binds: Option<Vec<PathBuf>>,
    pub command_timeout: Duration,
    /// Client-side timeout for `oc-profile close-game` (see
    /// `DEFAULT_CLOSE_GAME_COMMAND_TIMEOUT_SECS`).
    pub close_game_command_timeout: Duration,
    pub start_timeout: Duration,
    pub poll_interval: Duration,
    pub container_stop_timeout_secs: u64,
    pub container_gone_timeout: Duration,
    pub logs_tail_lines: usize,
    pub container_name_prefix: String,
    /// Host runtime directory; console API directories live under
    /// `<runtime_dir>/consoles/<n>` and are mounted at `/run/oc-api`.
    pub runtime_dir: PathBuf,
    /// Host IANA timezone name passed as `TZ` (no host path is mounted).
    /// `None` resolves it from the host's `TZ`/`/etc/timezone`/`/etc/localtime`.
    pub timezone: Option<String>,
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let data_root = match std::env::var_os("XDG_DATA_HOME") {
            Some(xdg) if !xdg.is_empty() && Path::new(&xdg).is_absolute() => PathBuf::from(xdg),
            _ => home
                .clone()
                .unwrap_or_else(|| PathBuf::from("."))
                .join(".local/share"),
        };
        let library = home
            .as_ref()
            .map(|home| crate::config::default_steamapps_dir_for_home(home))
            .unwrap_or_else(|| PathBuf::from(".local/share/Steam/steamapps"));
        Self {
            podman: PathBuf::from("podman"),
            image: DEFAULT_IMAGE.to_string(),
            data_dir: data_root.join("open-console"),
            library_steamapps: library,
            local_games: Vec::new(),
            host_dev: PathBuf::from("/dev"),
            uhid: Some(PathBuf::from("/dev/uhid")),
            gpu_device: Some("nvidia.com/gpu=all".to_string()),
            group_file: PathBuf::from("/etc/group"),
            subgid_file: PathBuf::from("/etc/subgid"),
            passwd_file: PathBuf::from("/etc/passwd"),
            user: default_user_name(),
            user_home: std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/")),
            config_dir: config_dir_from_env()
                .unwrap_or_else(|_| PathBuf::from(".config/open-console")),
            id_command: PathBuf::from("id"),
            instance_id: None,
            lib32_binds: None,
            command_timeout: Duration::from_secs(DEFAULT_COMMAND_TIMEOUT_SECS),
            close_game_command_timeout: Duration::from_secs(
                DEFAULT_CLOSE_GAME_COMMAND_TIMEOUT_SECS,
            ),
            start_timeout: Duration::from_secs(30),
            poll_interval: Duration::from_millis(100),
            container_stop_timeout_secs: DEFAULT_CONTAINER_STOP_TIMEOUT_SECS,
            container_gone_timeout: Duration::from_secs(DEFAULT_CONTAINER_GONE_TIMEOUT_SECS),
            logs_tail_lines: 20,
            container_name_prefix: DEFAULT_CONTAINER_NAME_PREFIX.to_string(),
            runtime_dir: default_runtime_dir(),
            timezone: None,
        }
        .with_env_overrides()
    }
}

impl RuntimeConfig {
    fn with_env_overrides(mut self) -> Self {
        use crate::test_overrides as overrides;
        if let Some(path) = overrides::path("OCD_PODMAN") {
            self.podman = path;
        }
        if let Some(image) = overrides::nonempty("OCD_IMAGE") {
            self.image = image;
        }
        if let Some(path) = overrides::path("OCD_HOST_DEV") {
            self.host_dev = path;
        }
        if let Some(value) = overrides::var("OCD_UHID") {
            self.uhid = if value.is_empty() {
                None
            } else {
                Some(PathBuf::from(value))
            };
        }
        if let Some(value) = overrides::var("OCD_GPU_DEVICE") {
            self.gpu_device = if value.is_empty() { None } else { Some(value) };
        }
        if let Some(path) = overrides::path("OCD_GROUP_FILE") {
            self.group_file = path;
        }
        if let Some(path) = overrides::path("OCD_SUBGID_FILE") {
            self.subgid_file = path;
        }
        if let Some(path) = overrides::path("OCD_PASSWD_FILE") {
            self.passwd_file = path;
        }
        if let Some(user) = overrides::nonempty("OCD_USER") {
            self.user = user;
        }
        if let Some(path) = overrides::path("OCD_ID_COMMAND") {
            self.id_command = path;
        }
        if let Some(value) = overrides::var("OCD_LIB32_BINDS") {
            self.lib32_binds = Some(
                value
                    .split(':')
                    .filter(|part| !part.is_empty())
                    .map(PathBuf::from)
                    .collect(),
            );
        }
        if let Some(instance) = overrides::nonempty("OCD_INSTANCE_ID") {
            self.instance_id = Some(instance);
        }
        if let Some(value) = overrides::var("OCD_CLOSE_GAME_TIMEOUT_MS") {
            if let Ok(ms) = value.parse::<u64>() {
                if ms >= 20 {
                    self.close_game_command_timeout = Duration::from_millis(ms);
                }
            }
        }
        self
    }
}
/// Host runtime directory for the daemon and per-console API directories.
pub(crate) fn default_runtime_dir() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_RUNTIME_DIR") {
        let path = PathBuf::from(&xdg);
        if !xdg.is_empty() && path.is_absolute() {
            return path.join(crate::config::CONFIG_DIR_NAME);
        }
    }
    match std::env::var_os("HOME") {
        Some(home) if !home.is_empty() => PathBuf::from(home)
            .join(".local/share")
            .join(crate::config::CONFIG_DIR_NAME)
            .join("run"),
        _ => PathBuf::from("/tmp/open-console"),
    }
}

impl RuntimeConfig {
    pub fn for_host(library_steamapps: PathBuf) -> Self {
        Self {
            library_steamapps,
            ..Self::default()
        }
    }

    pub fn for_config(config: &Config) -> Result<Self, OcdError> {
        let mut runtime = Self::for_host(config.steamapps_path()?);
        runtime.local_games = config.games.clone();
        Ok(runtime)
    }
}

fn default_user_name() -> String {
    if let Ok(user) = std::env::var("USER") {
        if !user.is_empty() {
            return user;
        }
    }
    let args = vec!["-un".to_string()];
    if let Ok(result) = run_timed(Path::new("id"), &args, Duration::from_secs(5)) {
        if result.code == Some(0) {
            let name = result.stdout.trim();
            if !name.is_empty() {
                return name.to_string();
            }
        }
    }
    "root".to_string()
}

enum CleanupOutcome {
    Absent,
    Removed,
}

pub struct PodmanRuntime {
    config: RuntimeConfig,
    port_probe: Arc<dyn PortProbe + Send + Sync>,
}

const MOUNTED_PROFILES_MAGIC: &[u8] = b"oc-profile-homes-v1";

/// Read the host-only profile-home record written at console start. Missing,
/// unreadable, symlinked, malformed or other-instance records yield `None`
/// (no false positives).
pub(crate) fn read_mounted_profile_homes(
    path: &Path,
    expected_instance: &str,
) -> Option<Vec<(String, PathBuf)>> {
    const MAX_BYTES: u64 = 64 * 1024;
    if expected_instance.is_empty() {
        return None;
    }
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_BYTES {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    if bytes.len() as u64 > MAX_BYTES {
        return None;
    }
    let mut fields = bytes.split(|byte| *byte == 0);
    if fields.next()? != MOUNTED_PROFILES_MAGIC {
        return None;
    }
    if fields.next()? != expected_instance.as_bytes() {
        return None;
    }
    let mut out = Vec::new();
    while let Some(id) = fields.next() {
        if id.is_empty() {
            // `split` yields one trailing empty field after the last NUL;
            // any other empty token means a malformed file.
            return if fields.next().is_none() {
                Some(out)
            } else {
                None
            };
        }
        let home = fields.next()?;
        if home.is_empty() {
            return None;
        }
        let id = std::str::from_utf8(id).ok()?.to_string();
        if validate_profile_id(&id).is_err() {
            return None;
        }
        #[cfg(unix)]
        let home = PathBuf::from(std::ffi::OsString::from_vec(home.to_vec()));
        #[cfg(not(unix))]
        let home = PathBuf::from(String::from_utf8_lossy(home).into_owned());
        out.push((id, home));
    }
    Some(out)
}

impl PodmanRuntime {
    pub fn new(config: RuntimeConfig, port_probe: Box<dyn PortProbe + Send + Sync>) -> Self {
        Self::new_arc(config, Arc::from(port_probe))
    }

    pub fn new_arc(config: RuntimeConfig, port_probe: Arc<dyn PortProbe + Send + Sync>) -> Self {
        Self { config, port_probe }
    }

    pub(crate) fn port_probe(&self) -> Arc<dyn PortProbe + Send + Sync> {
        Arc::clone(&self.port_probe)
    }

    pub fn with_system_probe(config: RuntimeConfig) -> Self {
        Self::new(config, Box::new(crate::console::SystemPortProbe))
    }

    pub fn config(&self) -> &RuntimeConfig {
        &self.config
    }

    pub fn library_steamapps(&self) -> &Path {
        &self.config.library_steamapps
    }

    pub fn container_name(&self, console: u32) -> String {
        format!("{}{console}", self.config.container_name_prefix)
    }

    /// Verify the configured image exists and carries this binary's contract.
    /// Uses the same commands and messages as a console start.
    pub(crate) fn check_image_contract(&self) -> Result<(), RuntimeError> {
        let image = &self.config.image;
        let image_args = vec!["image".to_string(), "exists".to_string(), image.clone()];
        let image_result = self.run_podman(&image_args)?;
        if image_result.code == Some(1) {
            return Err(RuntimeError::MissingImage {
                image: image.clone(),
            });
        }
        if image_result.code != Some(0) {
            return Err(RuntimeError::PodmanFailed {
                command: display_command(&self.config.podman, &image_args),
                code: image_result.code,
                stderr: image_result.stderr,
            });
        }
        let inspect_args = vec![
            "image".to_string(),
            "inspect".to_string(),
            "--format".to_string(),
            "{{index .Config.Labels \"open-console.contract\"}}".to_string(),
            image.clone(),
        ];
        let inspect_result = self.run_podman(&inspect_args)?;
        if inspect_result.code != Some(0) {
            return Err(RuntimeError::PodmanFailed {
                command: display_command(&self.config.podman, &inspect_args),
                code: inspect_result.code,
                stderr: inspect_result.stderr,
            });
        }
        let found_contract = inspect_result.stdout.trim().to_string();
        if found_contract != CONTAINER_CONTRACT_VERSION {
            return Err(RuntimeError::ImageContractMismatch {
                image: image.clone(),
                expected: CONTAINER_CONTRACT_VERSION.to_string(),
                found: if found_contract.is_empty() {
                    "missing".to_string()
                } else {
                    found_contract
                },
            });
        }
        Ok(())
    }

    pub fn start(
        &self,
        console: &Console,
        profiles: &[Profile],
    ) -> Result<StartedConsole, RuntimeError> {
        self.start_with_local_games(console, profiles, &self.config.local_games)
    }

    /// Start using an explicit local-game snapshot from the caller's config,
    /// so a config addition seen while a start is in flight cannot split the
    /// mounted games from their labels and metadata.
    pub(crate) fn start_with_local_games(
        &self,
        console: &Console,
        profiles: &[Profile],
        local_games: &[LocalGame],
    ) -> Result<StartedConsole, RuntimeError> {
        if console.index == 0 || console.index > MAX_CONSOLE_INDEX {
            return Err(RuntimeError::InvalidConsoleIndex {
                console: console.index,
                max: MAX_CONSOLE_INDEX,
            });
        }
        if block_for_base(console.port).is_none() {
            return Err(RuntimeError::InvalidPortBlock {
                console: console.index,
                port: console.port,
            });
        }
        if let Some(port) =
            self.port_probe
                .first_busy_port(console.port)
                .map_err(|err: OcdError| RuntimeError::PortProbe {
                    message: err.to_string(),
                })?
        {
            return Err(RuntimeError::PortBusy {
                console: console.index,
                port,
            });
        }

        let console_dir = self.console_state_dir(console.index);
        let mut profiles_sorted: Vec<&Profile> = profiles.iter().collect();
        profiles_sorted.sort_by(|a, b| a.id.cmp(&b.id));

        self.validate_path_layout(&profiles_sorted)?;
        validate_mount_path(&self.config.library_steamapps)?;
        validate_mount_path(&self.config.host_dev)?;
        validate_mount_path(&console_dir)?;
        validate_mount_path(&self.console_api_dir(console.index))?;
        for profile in &profiles_sorted {
            validate_mount_path(&profile.home)?;
            validate_mount_path(&self.profile_layer_dir(&profile.id, "home"))?;
            validate_mount_path(&self.profile_layer_dir(&profile.id, "lib-upper"))?;
            validate_mount_path(&self.profile_layer_dir(&profile.id, "lib-work"))?;
        }
        let lib32_binds = match &self.config.lib32_binds {
            Some(binds) => {
                for bind in binds {
                    validate_mount_path(bind)?;
                }
                binds.clone()
            }
            None => self.discover_lib32_binds()?,
        };

        let existing_profiles: Vec<&Profile> = profiles_sorted
            .into_iter()
            .filter(|profile| {
                fs::metadata(&profile.home)
                    .map(|meta| meta.is_dir())
                    .unwrap_or(false)
            })
            .collect();
        let mounted_profiles: Vec<String> = existing_profiles
            .iter()
            .map(|profile| profile.id.clone())
            .collect();
        let mut warnings: Vec<String> = Vec::new();
        let mut existing_games: Vec<&LocalGame> = Vec::new();
        let mut game_protons: BTreeMap<String, String> = BTreeMap::new();
        for game in local_games {
            if let Some(reason) = crate::local_game::local_game_unavailable_reason_with(
                game,
                profiles,
                local_games,
                Some(&self.config.user_home),
                Some(&self.config.data_dir),
                Some(&self.config.library_steamapps),
                Some(&self.config.config_dir),
                Some(&self.config.runtime_dir),
            ) {
                warnings.push(format!(
                    "local game '{}' is unavailable and was skipped: {reason}",
                    game.id
                ));
                continue;
            }
            let Some(proton) =
                crate::local_game::effective_proton_at(&self.config.library_steamapps, game)
            else {
                warnings.push(format!(
                    "local game '{}' is unavailable and was skipped: no Proton tool found in the Steam library or compatibilitytools.d",
                    game.id
                ));
                continue;
            };
            game_protons.insert(game.id.clone(), proton);
            existing_games.push(game);
        }
        let mounted_games: Vec<String> =
            existing_games.iter().map(|game| game.id.clone()).collect();
        for game in &existing_games {
            validate_bind_source(&game.dir)?;
        }
        let compat_tools_host =
            crate::local_game::compat_tools_dir_for_steamapps(&self.config.library_steamapps);
        let compat_tools = if compat_tools_host.is_dir() {
            validate_bind_source(&compat_tools_host)?;
            compat_tools_host
        } else {
            self.console_state_dir(console.index)
                .join("compat-tools-empty")
        };
        let metadata_dir = self
            .console_state_dir(console.index)
            .join("local-games-meta");
        validate_bind_source(&compat_tools)?;
        validate_mount_path(&metadata_dir)?;
        let instance = self
            .config
            .instance_id
            .clone()
            .unwrap_or_else(random_instance_id);

        match fs::metadata(&self.config.library_steamapps) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => {
                return Err(RuntimeError::LibraryUnavailable {
                    path: self.config.library_steamapps.clone(),
                    message: "not a directory".to_string(),
                })
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(RuntimeError::LibraryUnavailable {
                    path: self.config.library_steamapps.clone(),
                    message: "directory not found".to_string(),
                })
            }
            Err(err) => {
                return Err(RuntimeError::LibraryUnavailable {
                    path: self.config.library_steamapps.clone(),
                    message: err.to_string(),
                })
            }
        }

        if let Some(uhid) = &self.config.uhid {
            if fs::metadata(uhid).is_err() {
                return Err(RuntimeError::MissingUhid { path: uhid.clone() });
            }
        }

        let container_gid = self.resolve_container_gid(console.index)?;
        self.prepare_host_layout(console.index, &existing_profiles)?;
        self.write_mounted_profiles_metadata(console.index, &instance, &existing_profiles)?;
        self.write_local_game_metadata(&metadata_dir, &existing_games, &game_protons)?;

        self.check_image_contract()?;

        let args = self.run_args(
            console,
            &existing_profiles,
            &existing_games,
            container_gid,
            &lib32_binds,
            &instance,
            &mounted_profiles,
            &mounted_games,
            &compat_tools,
            &metadata_dir,
        );
        // `podman run` is a committed start step: if ocd dies while it runs,
        // let podman finish creating/starting the labelled container so the
        // next daemon rebuild can adopt it. `-d` returns once started.
        let run_result = match self.run_podman_surviving(&args) {
            Ok(result) => result,
            Err(err) => {
                return Err(self.fail_run_after_run(
                    console.index,
                    &instance,
                    &mounted_profiles,
                    &mounted_games,
                    err,
                ))
            }
        };
        if run_result.code != Some(0) {
            let command = display_command(&self.config.podman, &args);
            let err = RuntimeError::PodmanFailed {
                command,
                code: run_result.code,
                stderr: run_result.stderr,
            };
            return Err(self.fail_run_after_run(
                console.index,
                &instance,
                &mounted_profiles,
                &mounted_games,
                err,
            ));
        }

        let deadline = Instant::now() + self.config.start_timeout;
        loop {
            if let Ok(status) = self.status(console.index, &instance) {
                if status.session_ready {
                    return Ok(StartedConsole {
                        instance,
                        mounted_profiles,
                        mounted_games,
                        warnings,
                    });
                }
            }
            if Instant::now() >= deadline {
                break;
            }
            thread::sleep(self.config.poll_interval);
        }

        let tail = self
            .logs_tail(console.index, &instance, self.config.logs_tail_lines)
            .unwrap_or_default();
        let not_ready = RuntimeError::NotReady {
            console: console.index,
            tail: tail.trim().to_string(),
        };
        match self.cleanup_after_run(console.index, &instance, &mounted_profiles, &mounted_games) {
            Ok(_) => Err(not_ready),
            Err(RuntimeError::ContainerNotRemoved { detail, .. }) => {
                Err(RuntimeError::ContainerNotRemoved {
                    console: console.index,
                    instance,
                    mounted_profiles,
                    mounted_games,
                    detail: format!("{not_ready}; cleanup failed: {detail}"),
                })
            }
            Err(err) => Err(err),
        }
    }

    fn validate_path_layout(&self, profiles: &[&Profile]) -> Result<(), RuntimeError> {
        let user_home = resolved_home(&self.config.user_home);
        let data_dir = resolved_home(&self.config.data_dir);
        let library = resolved_home(&self.config.library_steamapps);
        let config_dir = resolved_home(&self.config.config_dir);
        for profile in profiles {
            let home = resolved_home(&profile.home);
            if home == user_home || user_home.starts_with(&home) {
                return Err(RuntimeError::PathOverlap {
                    detail: format!(
                        "profile '{}' home '{}' must not be the user HOME '{}' or contain it",
                        profile.id,
                        home.display(),
                        user_home.display()
                    ),
                });
            }
            if paths_overlap(&home, &library) {
                return Err(RuntimeError::PathOverlap {
                    detail: format!(
                        "profile '{}' home '{}' overlaps the Steam library '{}'",
                        profile.id,
                        home.display(),
                        library.display()
                    ),
                });
            }
            if paths_overlap(&home, &data_dir) {
                return Err(RuntimeError::PathOverlap {
                    detail: format!(
                        "profile '{}' home '{}' overlaps the ocd data directory '{}'",
                        profile.id,
                        home.display(),
                        data_dir.display()
                    ),
                });
            }
            if paths_overlap(&home, &config_dir) {
                return Err(RuntimeError::PathOverlap {
                    detail: format!(
                        "profile '{}' home '{}' overlaps the ocd config directory '{}'",
                        profile.id,
                        home.display(),
                        config_dir.display()
                    ),
                });
            }
        }
        if paths_overlap(&library, &data_dir) {
            return Err(RuntimeError::PathOverlap {
                detail: format!(
                    "Steam library '{}' overlaps the ocd data directory '{}'",
                    library.display(),
                    data_dir.display()
                ),
            });
        }
        if paths_overlap(&library, &config_dir) {
            return Err(RuntimeError::PathOverlap {
                detail: format!(
                    "Steam library '{}' overlaps the ocd config directory '{}'",
                    library.display(),
                    config_dir.display()
                ),
            });
        }
        if paths_overlap(&data_dir, &config_dir) {
            return Err(RuntimeError::PathOverlap {
                detail: format!(
                    "ocd data directory '{}' overlaps the ocd config directory '{}'",
                    data_dir.display(),
                    config_dir.display()
                ),
            });
        }
        Ok(())
    }

    fn fail_run_after_run(
        &self,
        console: u32,
        instance: &str,
        mounted_profiles: &[String],
        mounted_games: &[String],
        cause: RuntimeError,
    ) -> RuntimeError {
        match self.cleanup_after_run(console, instance, mounted_profiles, mounted_games) {
            Ok(CleanupOutcome::Absent) if matches!(cause, RuntimeError::Timeout { .. }) => {
                RuntimeError::RunPending {
                    console,
                    instance: instance.to_string(),
                    mounted_profiles: mounted_profiles.to_vec(),
                    mounted_games: mounted_games.to_vec(),
                    detail: cause.to_string(),
                }
            }
            Ok(_) => cause,
            Err(err) => self.wrap_cleanup_error(
                console,
                instance,
                mounted_profiles,
                mounted_games,
                cause,
                err,
            ),
        }
    }

    fn wrap_cleanup_error(
        &self,
        console: u32,
        instance: &str,
        mounted_profiles: &[String],
        mounted_games: &[String],
        cause: RuntimeError,
        cleanup: RuntimeError,
    ) -> RuntimeError {
        match cleanup {
            RuntimeError::ContainerConflict {
                console,
                name,
                detail,
            } => RuntimeError::ContainerConflict {
                console,
                name,
                detail,
            },
            RuntimeError::ContainerNotRemoved { detail, .. } => RuntimeError::ContainerNotRemoved {
                console,
                instance: instance.to_string(),
                mounted_profiles: mounted_profiles.to_vec(),
                mounted_games: mounted_games.to_vec(),
                detail: format!("{cause}; cleanup failed: {detail}"),
            },
            err => RuntimeError::ContainerNotRemoved {
                console,
                instance: instance.to_string(),
                mounted_profiles: mounted_profiles.to_vec(),
                mounted_games: mounted_games.to_vec(),
                detail: format!("{cause}; cleanup failed: {err}"),
            },
        }
    }

    fn cleanup_after_run(
        &self,
        console: u32,
        instance: &str,
        mounted_profiles: &[String],
        mounted_games: &[String],
    ) -> Result<CleanupOutcome, RuntimeError> {
        let info = match self.inspect(console) {
            Ok(Some(info)) => info,
            Ok(None) => return Ok(CleanupOutcome::Absent),
            Err(err) => {
                return Err(RuntimeError::ContainerNotRemoved {
                    console,
                    instance: instance.to_string(),
                    mounted_profiles: mounted_profiles.to_vec(),
                    mounted_games: mounted_games.to_vec(),
                    detail: format!("cannot inspect container before cleanup: {err}"),
                })
            }
        };
        if !info.owned_by(console, instance) {
            return Err(RuntimeError::ContainerConflict {
                console,
                name: self.container_name(console),
                detail: "existing container labels do not match this start attempt".to_string(),
            });
        }
        if info.lifecycle == ContainerLifecycle::Unknown {
            // A stopping/removing/paused container must not be force-removed
            // mid-transition; fail closed and let a later recheck resolve it.
            return Err(RuntimeError::ContainerNotRemoved {
                console,
                instance: instance.to_string(),
                mounted_profiles: mounted_profiles.to_vec(),
                mounted_games: mounted_games.to_vec(),
                detail: "container state is unknown (stopping/removing/paused); refusing cleanup"
                    .to_string(),
            });
        }
        let rm_error = self
            .remove_container_by_id(&info.id)
            .err()
            .map(|e| e.to_string());
        match self.confirm_gone_detail(console) {
            Ok(()) => Ok(CleanupOutcome::Removed),
            Err(detail) => Err(RuntimeError::ContainerNotRemoved {
                console,
                instance: instance.to_string(),
                mounted_profiles: mounted_profiles.to_vec(),
                mounted_games: mounted_games.to_vec(),
                detail: match rm_error {
                    Some(rm) => format!("rm -f failed: {rm}; {detail}"),
                    None => detail,
                },
            }),
        }
    }

    fn confirm_gone_detail(&self, console: u32) -> Result<(), String> {
        let deadline = Instant::now() + self.config.container_gone_timeout;
        loop {
            match self.container_exists(console) {
                Ok(false) => return Ok(()),
                Ok(true) => {
                    if Instant::now() >= deadline {
                        return Err(format!(
                            "container still exists after {}ms",
                            self.config.container_gone_timeout.as_millis()
                        ));
                    }
                    thread::sleep(self.config.poll_interval);
                }
                Err(err) => return Err(format!("cannot check if container exists: {err}")),
            }
        }
    }

    pub fn stop(&self, console: u32, expected_instance: &str) -> Result<(), RuntimeError> {
        let info = match self.inspect_owned(console, expected_instance) {
            Ok(Some(info)) => info,
            Ok(None) => return Ok(()),
            Err(err @ RuntimeError::ContainerConflict { .. }) => return Err(err),
            Err(err) => {
                return Err(RuntimeError::StopUnconfirmed {
                    console,
                    detail: format!("cannot inspect container: {err}"),
                })
            }
        };
        let lifecycle = info.lifecycle;
        if lifecycle == ContainerLifecycle::Stopped {
            let rm_error = self
                .remove_container_by_id(&info.id)
                .err()
                .map(|err| err.to_string());
            return match self.confirm_gone_detail(console) {
                Ok(()) => Ok(()),
                Err(detail) => Err(RuntimeError::StopUnconfirmed {
                    console,
                    detail: match rm_error {
                        Some(rm) => format!("{detail}; rm -f failed: {rm}"),
                        None => detail,
                    },
                }),
            };
        }
        let args = vec![
            "stop".to_string(),
            "-t".to_string(),
            self.config.container_stop_timeout_secs.to_string(),
            info.id.clone(),
        ];
        let mut failures: Vec<String> = Vec::new();
        // Stop is a promised graceful step (the image stops Steam and the
        // session inside `podman stop -t 45`); if ocd dies, the client must
        // survive so the container does not stay stuck in `stopping`. It is
        // bounded by `-t` and never loops.
        let stop_ok = match self.run_podman_surviving(&args) {
            Ok(result) if result.code == Some(0) => true,
            Ok(result) => {
                let command = display_command(&self.config.podman, &args);
                failures.push(
                    RuntimeError::PodmanFailed {
                        command,
                        code: result.code,
                        stderr: result.stderr,
                    }
                    .to_string(),
                );
                false
            }
            Err(err) => {
                failures.push(err.to_string());
                false
            }
        };
        if stop_ok {
            match self.container_exists(console) {
                Ok(false) => return Ok(()),
                Ok(true) => {}
                Err(err) => failures.push(format!("cannot check absence: {err}")),
            }
        }
        if lifecycle == ContainerLifecycle::Unknown && !stop_ok {
            // Never force-remove a stopping/removing/paused container just
            // because `podman stop` failed; keep the reservation fail closed.
            failures.push("container state unknown; refusing rm -f after failed stop".to_string());
        } else if let Err(err) = self.remove_container_by_id(&info.id) {
            failures.push(format!("rm -f failed: {err}"));
        }
        match self.confirm_gone_detail(console) {
            Ok(()) => Ok(()),
            Err(mut detail) => {
                if !failures.is_empty() {
                    detail = format!("{detail}; {}", failures.join("; "));
                }
                Err(RuntimeError::StopUnconfirmed { console, detail })
            }
        }
    }

    pub fn container_exists(&self, console: u32) -> Result<bool, RuntimeError> {
        self.container_exists_with_timeout(console, self.config.command_timeout)
    }

    pub(crate) fn container_exists_with_timeout(
        &self,
        console: u32,
        timeout: Duration,
    ) -> Result<bool, RuntimeError> {
        let name = self.container_name(console);
        let args = vec!["container".to_string(), "exists".to_string(), name];
        let result = self.run_podman_with_timeout(&args, timeout)?;
        match result.code {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            code => {
                let command = display_command(&self.config.podman, &args);
                Err(RuntimeError::PodmanFailed {
                    command,
                    code,
                    stderr: result.stderr,
                })
            }
        }
    }

    pub fn list_running_consoles_report(&self) -> Result<ListedConsoles, RuntimeError> {
        let args = vec![
            "ps".to_string(),
            "-a".to_string(),
            "--filter".to_string(),
            "label=open-console.console".to_string(),
            "--format".to_string(),
            "{{.Label \"open-console.console\"}}".to_string(),
        ];
        let result = self.run_podman(&args)?;
        if result.code != Some(0) {
            let command = display_command(&self.config.podman, &args);
            return Err(RuntimeError::PodmanFailed {
                command,
                code: result.code,
                stderr: result.stderr,
            });
        }
        let mut consoles = BTreeSet::new();
        let mut invalid_labels = BTreeSet::new();
        for line in result.stdout.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            match line.parse::<u32>() {
                Ok(index) => {
                    consoles.insert(index);
                }
                Err(_) => {
                    invalid_labels.insert(line.to_string());
                }
            }
        }
        Ok(ListedConsoles {
            consoles: consoles.into_iter().collect(),
            invalid_labels: invalid_labels.into_iter().collect(),
        })
    }

    pub fn list_running_consoles(&self) -> Result<Vec<u32>, RuntimeError> {
        Ok(self.list_running_consoles_report()?.consoles)
    }

    pub(crate) fn inspect(&self, console: u32) -> Result<Option<ContainerInfo>, RuntimeError> {
        self.inspect_with_timeout(console, self.config.command_timeout)
    }

    pub(crate) fn inspect_with_timeout(
        &self,
        console: u32,
        timeout: Duration,
    ) -> Result<Option<ContainerInfo>, RuntimeError> {
        let name = self.container_name(console);
        let args = vec!["container".to_string(), "inspect".to_string(), name.clone()];
        let result = self.run_podman_with_timeout(&args, timeout)?;
        if result.code != Some(0) {
            // Absence is confirmed only when `podman container exists`
            // returns exactly 1; never infer it from inspect error text.
            if !self.container_exists_with_timeout(console, timeout)? {
                return Ok(None);
            }
            let command = display_command(&self.config.podman, &args);
            return Err(RuntimeError::PodmanFailed {
                command,
                code: result.code,
                stderr: result.stderr,
            });
        }
        let command = display_command(&self.config.podman, &args);
        let value: serde_json::Value =
            serde_json::from_str(&result.stdout).map_err(|_| RuntimeError::UnexpectedOutput {
                command: command.clone(),
                output: result.stdout.clone(),
            })?;
        let object = value
            .as_array()
            .and_then(|items| items.first())
            .and_then(|item| item.as_object())
            .ok_or_else(|| RuntimeError::UnexpectedOutput {
                command: command.clone(),
                output: result.stdout.clone(),
            })?;
        let id = object
            .get("Id")
            .and_then(|v| v.as_str())
            .filter(|id| !id.is_empty())
            .ok_or_else(|| RuntimeError::UnexpectedOutput {
                command: command.clone(),
                output: result.stdout.clone(),
            })?
            .to_string();
        let state = object.get("State").and_then(|value| value.as_object());
        let running = state
            .and_then(|value| value.get("Running"))
            .and_then(|value| value.as_bool());
        let status = state
            .and_then(|value| value.get("Status"))
            .and_then(|value| value.as_str());
        let lifecycle = match (status, running) {
            (Some("running"), Some(true)) => ContainerLifecycle::Running,
            (Some("exited" | "dead" | "created"), Some(false)) => ContainerLifecycle::Stopped,
            _ => ContainerLifecycle::Unknown,
        };
        let labels = object
            .get("Config")
            .and_then(|config| config.get("Labels"))
            .and_then(|v| v.as_object());
        let label = |key: &str| -> Option<String> {
            labels
                .and_then(|map| map.get(key))
                .and_then(|v| v.as_str())
                .map(str::to_string)
        };
        let console = label("open-console.console").and_then(|v| v.parse::<u32>().ok());
        let version = label("open-console.version");
        let instance = label("open-console.instance").filter(|v| !v.is_empty());
        let profiles_label = label("open-console.profiles");
        let games_label = label("open-console.games");
        let contract = label("open-console.contract");
        Ok(Some(ContainerInfo {
            id,
            lifecycle,
            console,
            version,
            instance,
            profiles_label,
            games_label,
            contract,
        }))
    }

    fn inspect_owned(
        &self,
        console: u32,
        expected_instance: &str,
    ) -> Result<Option<ContainerInfo>, RuntimeError> {
        self.inspect_owned_with_timeout(console, expected_instance, self.config.command_timeout)
    }

    fn inspect_owned_with_timeout(
        &self,
        console: u32,
        expected_instance: &str,
        timeout: Duration,
    ) -> Result<Option<ContainerInfo>, RuntimeError> {
        let Some(info) = self.inspect_with_timeout(console, timeout)? else {
            return Ok(None);
        };
        let name = self.container_name(console);
        if !info.owned_by(console, expected_instance) {
            return Err(RuntimeError::ContainerConflict {
                console,
                name,
                detail: "console or instance label missing or different".to_string(),
            });
        }
        Ok(Some(info))
    }

    pub fn status(
        &self,
        console: u32,
        expected_instance: &str,
    ) -> Result<ConsoleStatus, RuntimeError> {
        self.status_with_timeout(console, expected_instance, self.config.command_timeout)
    }

    pub(crate) fn status_with_timeout(
        &self,
        console: u32,
        expected_instance: &str,
        timeout: Duration,
    ) -> Result<ConsoleStatus, RuntimeError> {
        // `oc-profile status --json` is a read-only probe; kill it with the
        // daemon so background/status checks cannot linger.
        let result = self.exec_profile_with_timeout(
            console,
            expected_instance,
            &["status".to_string(), "--json".to_string()],
            timeout,
            ParentDeathPolicy::KillWithParent,
        )?;
        let output = result.stdout.trim().to_string();
        let status: ConsoleStatus =
            serde_json::from_str(&output).map_err(|err| RuntimeError::InvalidStatusJson {
                console,
                output: result.stdout.clone(),
                detail: err.to_string(),
            })?;
        Ok(status)
    }

    pub fn exec_pick(
        &self,
        console: u32,
        expected_instance: &str,
        profile: &str,
    ) -> Result<(), RuntimeError> {
        // Pick changes the mounted profile/session (a promised container
        // state). If ocd dies mid-pick, let the helper finish so the next
        // daemon rebuild observes a consistent active or idle profile.
        self.exec_profile_surviving(
            console,
            expected_instance,
            &["pick".to_string(), profile.to_string()],
        )?;
        Ok(())
    }

    pub fn exec_launch(
        &self,
        console: u32,
        expected_instance: &str,
        source: &str,
        game: &str,
    ) -> Result<(), RuntimeError> {
        // Launch is an in-flight request to the profile helper/Steam, not a
        // cleanup or durable state step: if ocd dies the caller has already
        // lost the reply, and the next rebuild observes actual status. Kill
        // it with the daemon so it cannot launch a game after ocd is gone.
        self.exec_profile(
            console,
            expected_instance,
            &["launch".to_string(), source.to_string(), game.to_string()],
        )?;
        Ok(())
    }

    pub fn exec_close_game(
        &self,
        console: u32,
        expected_instance: &str,
        timeout_secs: u64,
    ) -> Result<String, RuntimeError> {
        // The image may spend up to its own game-close wait plus the 60 s
        // client-close bound (saving to the cloud) before answering; this
        // command limit is above that total (see the constants above).
        let result = self.exec_profile_with_timeout(
            console,
            expected_instance,
            &[
                "close-game".to_string(),
                "--timeout".to_string(),
                timeout_secs.to_string(),
            ],
            self.config.close_game_command_timeout,
            ParentDeathPolicy::KillWithParent,
        )?;
        Ok(result.stdout)
    }

    pub fn exec_stop_default(
        &self,
        console: u32,
        expected_instance: &str,
    ) -> Result<(), RuntimeError> {
        // Ordinary profile stop (release/switch/pick): do not force a short
        // `--timeout`; the image joins the shared client close and waits its
        // own 60 s graceful bound. The exec limit outlasts the image's outer
        // stop bound.
        self.exec_profile_with_timeout(
            console,
            expected_instance,
            &["stop".to_string()],
            Duration::from_secs(DEFAULT_PROFILE_STOP_TIMEOUT_SECS),
            ParentDeathPolicy::SurviveParent,
        )?;
        Ok(())
    }

    pub fn exec_stop(
        &self,
        console: u32,
        expected_instance: &str,
        timeout_secs: u64,
    ) -> Result<(), RuntimeError> {
        // Explicit forced stop timeout (tests/manual): keeps its value and
        // survives daemon death like the ordinary stop.
        self.exec_profile_surviving(
            console,
            expected_instance,
            &[
                "stop".to_string(),
                "--timeout".to_string(),
                timeout_secs.to_string(),
            ],
        )?;
        Ok(())
    }

    pub fn logs_tail(
        &self,
        console: u32,
        expected_instance: &str,
        lines: usize,
    ) -> Result<String, RuntimeError> {
        let info = match self.inspect_owned(console, expected_instance)? {
            Some(info) => info,
            None => {
                let args = vec![
                    "container".to_string(),
                    "inspect".to_string(),
                    self.container_name(console),
                ];
                return Err(RuntimeError::PodmanFailed {
                    command: display_command(&self.config.podman, &args),
                    code: Some(125),
                    stderr: "no such container".to_string(),
                });
            }
        };
        let args = vec![
            "logs".to_string(),
            "--tail".to_string(),
            lines.to_string(),
            info.id,
        ];
        let result = self.run_podman(&args)?;
        if result.code != Some(0) {
            let command = display_command(&self.config.podman, &args);
            return Err(RuntimeError::PodmanFailed {
                command,
                code: result.code,
                stderr: result.stderr,
            });
        }
        let mut output = result.stdout.trim_end().to_string();
        if !result.stderr.trim().is_empty() {
            if !output.is_empty() {
                output.push('\n');
            }
            output.push_str(result.stderr.trim_end());
        }
        Ok(output)
    }

    fn remove_container_by_id(&self, id: &str) -> Result<(), RuntimeError> {
        let args = vec!["rm".to_string(), "-f".to_string(), id.to_string()];
        // `rm -f` is a promised cleanup step and finishes promptly; keep it
        // alive across daemon death so the container is actually removed.
        let result = self.run_podman_surviving(&args)?;
        if result.code != Some(0) {
            let command = display_command(&self.config.podman, &args);
            return Err(RuntimeError::PodmanFailed {
                command,
                code: result.code,
                stderr: result.stderr,
            });
        }
        Ok(())
    }

    fn exec_profile(
        &self,
        console: u32,
        expected_instance: &str,
        helper_args: &[String],
    ) -> Result<CommandResult, RuntimeError> {
        self.exec_profile_with_timeout(
            console,
            expected_instance,
            helper_args,
            self.config.command_timeout,
            ParentDeathPolicy::KillWithParent,
        )
    }

    fn exec_profile_surviving(
        &self,
        console: u32,
        expected_instance: &str,
        helper_args: &[String],
    ) -> Result<CommandResult, RuntimeError> {
        self.exec_profile_with_timeout(
            console,
            expected_instance,
            helper_args,
            self.config.command_timeout,
            ParentDeathPolicy::SurviveParent,
        )
    }

    fn exec_profile_with_timeout(
        &self,
        console: u32,
        expected_instance: &str,
        helper_args: &[String],
        timeout: Duration,
        policy: ParentDeathPolicy,
    ) -> Result<CommandResult, RuntimeError> {
        let inspect_timeout = timeout.min(Duration::from_secs(INSPECT_COMMAND_TIMEOUT_SECS));
        let info =
            match self.inspect_owned_with_timeout(console, expected_instance, inspect_timeout)? {
                Some(info) => info,
                None => {
                    let inspect_args = vec![
                        "container".to_string(),
                        "inspect".to_string(),
                        self.container_name(console),
                    ];
                    return Err(RuntimeError::PodmanFailed {
                        command: display_command(&self.config.podman, &inspect_args),
                        code: Some(125),
                        stderr: "no such container".to_string(),
                    });
                }
            };
        let mut args = vec![
            "exec".to_string(),
            "-u".to_string(),
            "0".to_string(),
            info.id,
            "oc-profile".to_string(),
        ];
        args.extend(helper_args.iter().cloned());
        let result = self.run_podman_with_policy(&args, timeout, policy)?;
        match result.code {
            Some(0) => Ok(result),
            Some(code) => {
                let command = display_command(&self.config.podman, &args);
                let message = if result.stderr.trim().is_empty() {
                    format!("oc-profile exited with code {code}")
                } else {
                    result.stderr.trim().to_string()
                };
                match code {
                    2 => Err(RuntimeError::Helper {
                        console,
                        error: HelperError::UsageOrState { message },
                    }),
                    3 => Err(RuntimeError::Helper {
                        console,
                        error: HelperError::ProfileNotMounted { message },
                    }),
                    4 => Err(RuntimeError::Helper {
                        console,
                        error: HelperError::SetupFailed { message },
                    }),
                    5 => Err(RuntimeError::Helper {
                        console,
                        error: HelperError::StrayState { message },
                    }),
                    code if code <= 0 || (125..=127).contains(&code) => {
                        Err(RuntimeError::PodmanFailed {
                            command,
                            code: Some(code),
                            stderr: result.stderr,
                        })
                    }
                    code => Err(RuntimeError::Helper {
                        console,
                        error: HelperError::UnexpectedExit { code, message },
                    }),
                }
            }
            None => {
                let command = display_command(&self.config.podman, &args);
                Err(RuntimeError::PodmanFailed {
                    command,
                    code: None,
                    stderr: result.stderr,
                })
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn run_args(
        &self,
        console: &Console,
        profiles: &[&Profile],
        games: &[&LocalGame],
        container_gid: u32,
        lib32_binds: &[PathBuf],
        instance: &str,
        mounted_profiles: &[String],
        mounted_games: &[String],
        compat_tools: &Path,
        metadata_dir: &Path,
    ) -> Vec<String> {
        let name = self.container_name(console.index);
        let state_dir = self.console_state_dir(console.index);
        let mut args: Vec<String> = vec![
            "run".into(),
            "-d".into(),
            "--rm".into(),
            "--init".into(),
            "--name".into(),
            name.clone(),
            "--hostname".into(),
            name,
            "--label".into(),
            format!("open-console.console={}", console.index),
            "--label".into(),
            format!("open-console.version={CONTAINER_VERSION}"),
            "--label".into(),
            format!("open-console.contract={CONTAINER_CONTRACT_VERSION}"),
            "--label".into(),
            format!("open-console.profiles={}", mounted_profiles.join(",")),
            "--label".into(),
            format!("open-console.games={}", mounted_games.join(",")),
            "--label".into(),
            format!("open-console.instance={instance}"),
            "--userns=keep-id".into(),
            "--user".into(),
            "0".into(),
            "--security-opt".into(),
            "no-new-privileges".into(),
            "--cap-add".into(),
            "SYS_ADMIN".into(),
        ];
        if let Some(gpu) = &self.config.gpu_device {
            args.push("--device".into());
            args.push(gpu.clone());
        }
        if let Some(uhid) = &self.config.uhid {
            args.push("--device".into());
            args.push(uhid.display().to_string());
        }
        args.push("--network=pasta".into());
        for port in publish_ports(console.port) {
            args.push("-p".into());
            args.push(port);
        }
        args.extend([
            "--shm-size=1g".into(),
            "--ulimit".into(),
            "host".into(),
            "-e".into(),
            format!("OC_CONSOLE={}", console.index),
            "-e".into(),
            format!("OC_PORT={}", console.port),
            "-e".into(),
            format!("OC_NAME={}", console.name),
            "-e".into(),
            format!("OC_SLOT_TAG=oc-console-{}", console.index),
            "-e".into(),
            format!("OC_SLOT_GID={container_gid}"),
            "-e".into(),
            format!("OC_CONTRACT={CONTAINER_CONTRACT_VERSION}"),
        ]);
        // Slot local time: pass the host's IANA zone name only (no host
        // timezone file is mounted); the image ships tzdata.
        let timezone = match self.config.timezone.as_deref() {
            Some(value) => sanitize_timezone(Some(value)),
            None => host_timezone(),
        };
        if let Some(timezone) = timezone {
            args.push("-e".into());
            args.push(format!("TZ={timezone}"));
        }
        args.extend([
            "-v".into(),
            format!("{}:/var/lib/oc-slot", state_dir.display()),
            "-v".into(),
            format!(
                "{}:/run/oc-profiles",
                self.config.data_dir.join("profiles").display()
            ),
        ]);
        for profile in profiles {
            // The parent profiles directory is mounted whole so the profile
            // library layers stay on one mount (overlayfs rejects upperdir
            // and workdir as separate bind mounts). Each registered profile
            // HOME is overlayed onto its own <id>/home mountpoint.
            args.push("-v".into());
            args.push(format!(
                "{}:/run/oc-profiles/{}/home",
                profile.home.display(),
                profile.id
            ));
        }
        args.push("-v".into());
        args.push(format!(
            "{}:/run/oc-library:ro",
            self.config.library_steamapps.display()
        ));
        args.push("-v".into());
        args.push(format!(
            "{}:/run/oc-api:ro",
            self.console_api_dir(console.index).display()
        ));
        push_bind_mount(&mut args, compat_tools, "/run/oc-compat-tools", true);
        args.push("-v".into());
        args.push(format!("{}:/run/oc-games-meta:ro", metadata_dir.display()));
        for game in games {
            push_bind_mount(
                &mut args,
                &game.dir,
                &format!("/run/oc-games/{}", game.id),
                true,
            );
        }
        args.push("-v".into());
        args.push(format!(
            "{}:/run/oc-host-dev:ro",
            self.config.host_dev.display()
        ));
        for bind in lib32_binds {
            args.push("-v".into());
            let path = bind.display();
            args.push(format!("{path}:{path}:ro"));
        }
        args.push(self.config.image.clone());
        args
    }

    fn console_state_dir(&self, console: u32) -> PathBuf {
        self.config
            .data_dir
            .join("consoles")
            .join(console.to_string())
    }

    pub(crate) fn console_api_dir(&self, console: u32) -> PathBuf {
        self.config
            .runtime_dir
            .join("consoles")
            .join(console.to_string())
    }

    fn profile_layer_dir(&self, profile: &str, layer: &str) -> PathBuf {
        self.config
            .data_dir
            .join("profiles")
            .join(profile)
            .join(layer)
    }

    fn prepare_host_layout(&self, console: u32, profiles: &[&Profile]) -> Result<(), RuntimeError> {
        ensure_private_dir(&self.config.data_dir)?;
        ensure_private_dir(&self.config.data_dir.join("consoles"))?;
        ensure_private_dir(&self.console_state_dir(console))?;
        ensure_private_dir(&self.config.runtime_dir)?;
        ensure_private_dir(&self.config.runtime_dir.join("consoles"))?;
        ensure_private_dir(&self.console_api_dir(console))?;
        ensure_private_dir(&self.config.data_dir.join("profiles"))?;
        for profile in profiles {
            ensure_private_dir(&self.profile_layer_dir(&profile.id, "home"))?;
            ensure_private_dir(&self.profile_layer_dir(&profile.id, "lib-upper"))?;
            ensure_private_dir(&self.profile_layer_dir(&profile.id, "lib-work"))?;
        }
        ensure_private_dir(&self.console_state_dir(console).join("compat-tools-empty"))?;
        Ok(())
    }

    fn mounted_profiles_metadata_path(&self, console: u32) -> PathBuf {
        self.console_state_dir(console).join("profile-homes")
    }

    /// Host-only record of the profile homes mounted when the container was
    /// created, used to tell a changed home apart from the mounted one after a
    /// daemon restart. Never mounted into the console.
    fn write_mounted_profiles_metadata(
        &self,
        console: u32,
        instance: &str,
        profiles: &[&Profile],
    ) -> Result<(), RuntimeError> {
        let path = self.mounted_profiles_metadata_path(console);
        let tmp = self.console_state_dir(console).join(".profile-homes.tmp");
        let mut bytes = Vec::new();
        bytes.extend_from_slice(MOUNTED_PROFILES_MAGIC);
        bytes.push(0);
        bytes.extend_from_slice(instance.as_bytes());
        bytes.push(0);
        for profile in profiles {
            bytes.extend_from_slice(profile.id.as_bytes());
            bytes.push(0);
            bytes.extend_from_slice(profile.home.as_os_str().as_bytes());
            bytes.push(0);
        }
        fs::write(&tmp, &bytes).map_err(|err| RuntimeError::Io {
            context: format!("cannot write '{}'", tmp.display()),
            message: err.to_string(),
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600)).map_err(|err| {
                RuntimeError::Io {
                    context: format!("cannot chmod '{}'", tmp.display()),
                    message: err.to_string(),
                }
            })?;
        }
        fs::rename(&tmp, &path).map_err(|err| RuntimeError::Io {
            context: format!("cannot install '{}'", path.display()),
            message: err.to_string(),
        })?;
        Ok(())
    }

    fn write_local_game_metadata(
        &self,
        metadata_dir: &Path,
        games: &[&LocalGame],
        game_protons: &BTreeMap<String, String>,
    ) -> Result<(), RuntimeError> {
        ensure_private_dir(metadata_dir)?;
        let entries = fs::read_dir(metadata_dir).map_err(|err| RuntimeError::Io {
            context: format!("cannot read '{}'", metadata_dir.display()),
            message: err.to_string(),
        })?;
        for entry in entries {
            let entry = entry.map_err(|err| RuntimeError::Io {
                context: "cannot read local game metadata entry".to_string(),
                message: err.to_string(),
            })?;
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).map_err(|err| RuntimeError::Io {
                context: format!("cannot inspect '{}'", path.display()),
                message: err.to_string(),
            })?;
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(RuntimeError::Io {
                    context: format!("cannot clean '{}'", path.display()),
                    message: "not a regular file".to_string(),
                });
            }
            fs::remove_file(&path).map_err(|err| RuntimeError::Io {
                context: format!("cannot clean '{}'", path.display()),
                message: err.to_string(),
            })?;
        }
        for game in games {
            let mut bytes = Vec::new();
            let mut push_pair = |key: &str, value: &str| {
                bytes.extend_from_slice(key.as_bytes());
                bytes.push(0);
                bytes.extend_from_slice(value.as_bytes());
                bytes.push(0);
            };
            let proton = game_protons
                .get(&game.id)
                .map(String::as_str)
                .unwrap_or("-");
            push_pair("runner", &game.runner);
            push_pair(
                "definition",
                &crate::local_game::local_game_definition_fingerprint_with_proton(
                    game,
                    Some(proton),
                ),
            );
            push_pair("proton", proton);
            push_pair("exe", &game.exe);
            push_pair("no_conhost", if game.no_conhost { "1" } else { "0" });
            for arg in &game.args {
                push_pair("arg", arg);
            }
            let path = metadata_dir.join(&game.id);
            let tmp = metadata_dir.join(format!(".{}.tmp", game.id));
            fs::write(&tmp, &bytes).map_err(|err| RuntimeError::Io {
                context: format!("cannot write '{}'", tmp.display()),
                message: err.to_string(),
            })?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&tmp, fs::Permissions::from_mode(0o644)).map_err(|err| {
                    RuntimeError::Io {
                        context: format!("cannot chmod '{}'", tmp.display()),
                        message: err.to_string(),
                    }
                })?;
            }
            fs::rename(&tmp, &path).map_err(|err| RuntimeError::Io {
                context: format!("cannot install '{}'", path.display()),
                message: err.to_string(),
            })?;
        }
        Ok(())
    }

    pub(crate) fn resolve_user(&self) -> Result<(String, u32, u32), RuntimeError> {
        if let Ok(text) = fs::read_to_string(&self.config.passwd_file) {
            if let Some((uid, gid)) = parse_passwd(&text, &self.config.user) {
                return Ok((self.config.user.clone(), uid, gid));
            }
            if let Ok(uid) = self.config.user.parse::<u32>() {
                if let Some((uid, gid)) = parse_passwd_by_uid(&text, uid) {
                    return Ok((self.config.user.clone(), uid, gid));
                }
            }
        }
        let username = self.run_id("-un")?;
        let uid = self
            .run_id("-u")?
            .parse::<u32>()
            .map_err(|err| RuntimeError::UserLookup {
                user: self.config.user.clone(),
                path: self.config.id_command.clone(),
                detail: format!("invalid uid from id -u: {err}"),
            })?;
        let gid = self
            .run_id("-g")?
            .parse::<u32>()
            .map_err(|err| RuntimeError::UserLookup {
                user: self.config.user.clone(),
                path: self.config.id_command.clone(),
                detail: format!("invalid gid from id -g: {err}"),
            })?;
        Ok((username, uid, gid))
    }

    fn run_id(&self, flag: &str) -> Result<String, RuntimeError> {
        let args = vec![flag.to_string()];
        let result = run_timed(&self.config.id_command, &args, self.config.command_timeout)
            .map_err(|err| RuntimeError::UserLookup {
                user: self.config.user.clone(),
                path: self.config.id_command.clone(),
                detail: err.to_string(),
            })?;
        if result.code != Some(0) {
            return Err(RuntimeError::UserLookup {
                user: self.config.user.clone(),
                path: self.config.id_command.clone(),
                detail: format!(
                    "id {flag} exited with {:?}: {}",
                    result.code,
                    result.stderr.trim()
                ),
            });
        }
        let value = result.stdout.trim();
        if value.is_empty() {
            return Err(RuntimeError::UserLookup {
                user: self.config.user.clone(),
                path: self.config.id_command.clone(),
                detail: format!("id {flag} returned an empty value"),
            });
        }
        Ok(value.to_string())
    }

    pub(crate) fn host_group_gid(&self, console: u32) -> Result<(String, u32), RuntimeError> {
        let group_name = format!("oc-console-{console}");
        let group_text = fs::read_to_string(&self.config.group_file).map_err(|_| {
            RuntimeError::MissingHostGroup {
                console,
                group: group_name.clone(),
                path: self.config.group_file.clone(),
            }
        })?;
        let Some(host_gid) = parse_group_gid(&group_text, &group_name) else {
            return Err(RuntimeError::MissingHostGroup {
                console,
                group: group_name,
                path: self.config.group_file.clone(),
            });
        };
        Ok((group_name, host_gid))
    }

    pub(crate) fn resolve_container_gid(&self, console: u32) -> Result<u32, RuntimeError> {
        let user = self.resolve_user()?;
        self.resolve_container_gid_with_user(console, &user)
    }

    pub(crate) fn resolve_container_gid_with_user(
        &self,
        console: u32,
        user: &(String, u32, u32),
    ) -> Result<u32, RuntimeError> {
        let (group_name, host_gid) = self.host_group_gid(console)?;
        let (username, uid, primary_gid) = (user.0.clone(), user.1, user.2);
        if host_gid == primary_gid {
            return Err(RuntimeError::InvalidSubgid {
                console,
                group: group_name,
                gid: host_gid,
                user: self.config.user.clone(),
                path: self.config.group_file.clone(),
                detail: format!(
                    "host group gid {host_gid} equals the user's primary gid; refusing"
                ),
            });
        }
        let subgid_text = fs::read_to_string(&self.config.subgid_file).map_err(|err| {
            RuntimeError::InvalidSubgid {
                console,
                group: group_name.clone(),
                gid: host_gid,
                user: self.config.user.clone(),
                path: self.config.subgid_file.clone(),
                detail: format!("cannot read subgid file: {err}"),
            }
        })?;
        let mut keys = vec![username.clone(), uid.to_string()];
        if !keys.contains(&self.config.user) {
            keys.push(self.config.user.clone());
        }
        let ranges = parse_subgid_ranges(&subgid_text, &keys);
        // `podman run --userns=keep-id --user 0` gid mapping, not the simpler
        // `podman unshare` map. Observed on this host:
        //   $ podman run --rm --userns=keep-id --user 0 docker.io/library/archlinux:latest cat /proc/self/gid_map
        //            0          1       1000
        //         1000          0          1
        //         1001       1001      64536
        // Seen from the host (/proc/<container-pid>/gid_map) that is:
        //   container 0..999   -> host 100000..100999 (first 1000 subgid gids)
        //   container 1000     -> host primary gid 1000
        //   container 1001..   -> host 101000.. (remaining subgid gids, shifted by 1)
        // For a host gid at offset O in the concatenated /etc/subgid ranges
        // (file order, matching username or numeric uid) the inverse is:
        //   O < primary_gid  -> container gid O
        //   O >= primary_gid -> container gid O + 1
        // and a host group equal to the primary gid is refused.
        let mut offset = 0u64;
        for (range_start, range_count) in ranges {
            let end = range_start.saturating_add(range_count);
            if u64::from(host_gid) >= range_start && u64::from(host_gid) < end {
                let host_offset = offset + (u64::from(host_gid) - range_start);
                let container_gid = if host_offset < u64::from(primary_gid) {
                    host_offset
                } else {
                    host_offset + 1
                };
                if container_gid <= u64::from(u32::MAX) {
                    return Ok(container_gid as u32);
                }
                break;
            }
            offset = offset.saturating_add(range_count);
        }
        Err(RuntimeError::InvalidSubgid {
            console,
            group: group_name,
            gid: host_gid,
            user: self.config.user.clone(),
            path: self.config.subgid_file.clone(),
            detail: format!(
                "no subgid range for user '{}' (uid {uid}) contains gid {host_gid}; add '{}:100000:65536' (see images/console/host/README.md)",
                username, self.config.user
            ),
        })
    }

    pub(crate) fn discover_lib32_binds(&self) -> Result<Vec<PathBuf>, RuntimeError> {
        let args = vec!["-Qlq".to_string(), "lib32-nvidia-utils".to_string()];
        let result = match run_timed(Path::new("pacman"), &args, self.config.command_timeout) {
            Ok(result) => result,
            Err(err @ RuntimeError::Timeout { .. }) => return Err(err),
            Err(_) => return Ok(Vec::new()),
        };
        if result.code != Some(0) {
            return Ok(Vec::new());
        }
        Ok(lib32_paths_from_pacman(&result.stdout))
    }

    /// Like [`Self::discover_lib32_binds`], but reports pacman failures so
    /// `ocd doctor` never mistakes a broken or timed-out pacman for missing
    /// 32-bit libraries.
    pub(crate) fn discover_lib32_binds_checked(&self) -> Result<Vec<PathBuf>, Lib32CheckError> {
        let args = vec!["-Qlq".to_string(), "lib32-nvidia-utils".to_string()];
        let result = run_timed_with_env(
            Path::new("pacman"),
            &args,
            self.config.command_timeout,
            &[("LC_ALL", "C")],
        )
        .map_err(|err| match err {
            RuntimeError::Timeout { after, .. } => {
                Lib32CheckError::Failed(format!("pacman timed out after {}ms", after.as_millis()))
            }
            RuntimeError::Spawn { .. } => Lib32CheckError::Failed("cannot run pacman".to_string()),
            other => Lib32CheckError::Failed(other.to_string()),
        })?;
        if result.code != Some(0) {
            let code = result
                .code
                .map(|value| value.to_string())
                .unwrap_or_else(|| "signal".to_string());
            let detail = result.stderr.trim();
            if result.code == Some(1)
                && detail.contains("error: package 'lib32-nvidia-utils' was not found")
            {
                return Err(Lib32CheckError::NotInstalled);
            }
            return Err(Lib32CheckError::Failed(if detail.is_empty() {
                format!("pacman failed (exit {code})")
            } else {
                format!("pacman failed (exit {code}): {detail}")
            }));
        }
        Ok(lib32_listed_paths_from_pacman(&result.stdout))
    }

    fn run_podman(&self, args: &[String]) -> Result<CommandResult, RuntimeError> {
        self.run_podman_with_policy(
            args,
            self.config.command_timeout,
            ParentDeathPolicy::KillWithParent,
        )
    }

    fn run_podman_surviving(&self, args: &[String]) -> Result<CommandResult, RuntimeError> {
        self.run_podman_with_policy(
            args,
            self.config.command_timeout,
            ParentDeathPolicy::SurviveParent,
        )
    }

    fn run_podman_with_timeout(
        &self,
        args: &[String],
        timeout: Duration,
    ) -> Result<CommandResult, RuntimeError> {
        self.run_podman_with_policy(args, timeout, ParentDeathPolicy::KillWithParent)
    }

    fn run_podman_with_policy(
        &self,
        args: &[String],
        timeout: Duration,
        policy: ParentDeathPolicy,
    ) -> Result<CommandResult, RuntimeError> {
        run_timed_with_policy(&self.config.podman, args, timeout, policy, &[])
    }
}

fn display_command(program: &Path, args: &[String]) -> String {
    let mut parts = vec![program.display().to_string()];
    parts.extend(args.iter().cloned());
    parts.join(" ")
}

fn validate_mount_path(path: &Path) -> Result<(), RuntimeError> {
    let text = path.to_string_lossy();
    if text.contains(':') || text.contains(',') {
        return Err(RuntimeError::InvalidMountPath {
            path: path.to_path_buf(),
        });
    }
    Ok(())
}

fn validate_bind_source(path: &Path) -> Result<(), RuntimeError> {
    let text = path.to_string_lossy();
    if text.contains('\0') {
        return Err(RuntimeError::InvalidMountPath {
            path: path.to_path_buf(),
        });
    }
    if text.chars().any(|c| c == '\n' || c == '\r') {
        return Err(RuntimeError::InvalidMountPath {
            path: path.to_path_buf(),
        });
    }
    Ok(())
}

fn csv_mount_field(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}

fn push_bind_mount(args: &mut Vec<String>, source: &Path, destination: &str, read_only: bool) {
    let mut spec = String::from("type=bind,");
    spec.push_str(&csv_mount_field(&format!("source={}", source.display())));
    spec.push_str(&format!(",destination={destination}"));
    if read_only {
        spec.push_str(",ro");
    }
    args.push("--mount".into());
    args.push(spec);
}

fn ensure_private_dir(path: &Path) -> Result<(), RuntimeError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(RuntimeError::Io {
                context: format!("cannot create private directory '{}'", path.display()),
                message: "path exists and is a symlink".to_string(),
            })
        }
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => {
            return Err(RuntimeError::Io {
                context: format!("cannot create private directory '{}'", path.display()),
                message: "path exists and is not a directory".to_string(),
            })
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(path).map_err(|err| RuntimeError::Io {
                context: format!("cannot create private directory '{}'", path.display()),
                message: err.to_string(),
            })?;
        }
        Err(err) => {
            return Err(RuntimeError::Io {
                context: format!("cannot access private directory '{}'", path.display()),
                message: err.to_string(),
            })
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(|err| {
            RuntimeError::Io {
                context: format!("cannot set mode 0700 on '{}'", path.display()),
                message: err.to_string(),
            }
        })?;
    }
    Ok(())
}

fn lib32_listed_paths_from_pacman(stdout: &str) -> Vec<PathBuf> {
    let mut binds = Vec::new();
    for line in stdout.lines() {
        let line = line.trim();
        if !line.starts_with("/usr/lib32/") || line.ends_with('/') {
            continue;
        }
        binds.push(PathBuf::from(line));
    }
    binds
}

fn lib32_paths_from_pacman(stdout: &str) -> Vec<PathBuf> {
    lib32_listed_paths_from_pacman(stdout)
        .into_iter()
        .filter(|path| path.exists())
        .collect()
}

fn parse_group_gid(text: &str, group: &str) -> Option<u32> {
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split(':');
        let name = fields.next()?;
        if name != group {
            continue;
        }
        let _password = fields.next();
        let gid = fields.next()?;
        return gid.parse().ok();
    }
    None
}

/// Keep only a plain IANA timezone name: letters, digits, `_`, `+`, `-` and
/// `/` separators, bounded length, never absolute or containing `..`.
fn sanitize_timezone(value: Option<&str>) -> Option<String> {
    let value = value?.trim();
    if value.is_empty() || value.len() > 64 || value.starts_with('/') || value.contains("..") {
        return None;
    }
    if value
        .chars()
        .any(|c| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '+' | '-' | '/')))
    {
        return None;
    }
    Some(value.to_string())
}

fn timezone_from_sources(
    env_tz: Option<&str>,
    etc_timezone: Option<&str>,
    localtime_target: Option<&str>,
) -> Option<String> {
    if let Some(value) = sanitize_timezone(env_tz) {
        return Some(value);
    }
    if let Some(value) = sanitize_timezone(etc_timezone) {
        return Some(value);
    }
    let target = localtime_target?;
    let name = target.strip_prefix("/usr/share/zoneinfo/")?;
    sanitize_timezone(Some(name))
}

/// Resolve the host timezone name without mounting any host file into slots.
fn host_timezone() -> Option<String> {
    let env_tz = std::env::var("TZ").ok();
    let etc_timezone = std::fs::read_to_string("/etc/timezone").ok();
    let localtime = std::fs::read_link("/etc/localtime")
        .ok()
        .map(|p| p.to_string_lossy().into_owned());
    timezone_from_sources(
        env_tz.as_deref(),
        etc_timezone.as_deref(),
        localtime.as_deref(),
    )
}

fn parse_passwd(text: &str, user: &str) -> Option<(u32, u32)> {
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split(':').collect();
        if fields.len() < 4 {
            continue;
        }
        if fields[0] == user {
            let uid = fields[2].parse::<u32>().ok()?;
            let gid = fields[3].parse::<u32>().ok()?;
            return Some((uid, gid));
        }
    }
    None
}

fn parse_passwd_by_uid(text: &str, uid: u32) -> Option<(u32, u32)> {
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split(':').collect();
        if fields.len() < 4 {
            continue;
        }
        if fields[2].parse::<u32>().ok() == Some(uid) {
            let gid = fields[3].parse::<u32>().ok()?;
            return Some((uid, gid));
        }
    }
    None
}

fn parse_subgid_ranges(text: &str, keys: &[String]) -> Vec<(u64, u64)> {
    let mut ranges = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split(':');
        let name = fields.next().unwrap_or("");
        if !keys.iter().any(|key| key == name) {
            continue;
        }
        let start = fields.next().and_then(|v| v.parse::<u64>().ok());
        let count = fields.next().and_then(|v| v.parse::<u64>().ok());
        if let (Some(start), Some(count)) = (start, count) {
            ranges.push((start, count));
        }
    }
    ranges
}

static INSTANCE_COUNTER: AtomicU64 = AtomicU64::new(0);

fn random_instance_id() -> String {
    let mut bytes = [0u8; 16];
    if let Ok(mut file) = fs::File::open("/dev/urandom") {
        if file.read_exact(&mut bytes).is_ok() {
            let mut text = String::with_capacity(32);
            for byte in bytes {
                text.push_str(&format!("{byte:02x}"));
            }
            return text;
        }
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let count = INSTANCE_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{nanos:x}-{}-{count}", std::process::id())
}

fn publish_ports(base: u16) -> Vec<String> {
    let mut ports = Vec::new();
    for offset in [-5i32, 0] {
        let port = (i32::from(base) + offset) as u16;
        ports.push(format!("{port}:{port}/tcp"));
    }
    // The Sunshine web UI (base+1) is reachable only from the host loopback
    // (L20): never publish it on the LAN.
    let web_ui = (i32::from(base) + 1) as u16;
    ports.push(format!("127.0.0.1:{web_ui}:{web_ui}"));
    let last_tcp = (i32::from(base) + 21) as u16;
    ports.push(format!("{last_tcp}:{last_tcp}/tcp"));
    for offset in [9i32, 10, 11, 13] {
        let port = (i32::from(base) + offset) as u16;
        ports.push(format!("{port}:{port}/udp"));
    }
    ports
}

pub(crate) struct CommandResult {
    pub(crate) code: Option<i32>,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Lib32CheckError {
    NotInstalled,
    Failed(String),
}

/// Whether this child should be killed when the daemon dies.
///
/// Decisions by command category:
/// - SurviveParent (no `PR_SET_PDEATHSIG`): `podman stop` (graceful container
///   stop `-t 45`; killing it would leave the container stuck in `stopping`),
///   `podman rm -f` (promised cleanup), `podman run` (committed start step;
///   next daemon rebuild adopts the labelled container), and `exec
///   pick/stop` (committed mounted-profile / graceful Steam-stop steps,
///   bounded by helper timeouts or `--timeout` and never looping). These get
///   unlinked-file stdio so daemon death cannot cause SIGPIPE.
/// - KillWithParent (`PR_SET_PDEATHSIG(SIGKILL)`): short-lived reads
///   (`image exists`, `inspect`, `exists`, `ps`, `logs`, `id`, `pacman`),
///   `exec status`, `exec launch` (in-flight request, kill so it cannot start
///   a game after daemon death), and the long-lived `podman events` stream
///   (which has the same signal set in `daemon.rs`). If ocd dies these must
///   not linger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParentDeathPolicy {
    KillWithParent,
    SurviveParent,
}

fn capture_file() -> Result<fs::File, RuntimeError> {
    use std::os::unix::fs::OpenOptionsExt;
    static CAPTURE_COUNTER: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir();
    for _ in 0..100 {
        let sequence = CAPTURE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!(".ocd-capture-{}-{}", std::process::id(), sequence));
        match fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(file) => {
                // Unlink immediately: the child keeps the fd across daemon
                // death and the file disappears when both sides close it.
                let _ = fs::remove_file(&path);
                return Ok(file);
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(RuntimeError::Io {
                    context: "cannot create command output capture".to_string(),
                    message: err.to_string(),
                })
            }
        }
    }
    Err(RuntimeError::Io {
        context: "cannot create command output capture".to_string(),
        message: "no unique temporary file name".to_string(),
    })
}

pub(crate) fn run_timed(
    program: &Path,
    args: &[String],
    timeout: Duration,
) -> Result<CommandResult, RuntimeError> {
    run_timed_with_policy(
        program,
        args,
        timeout,
        ParentDeathPolicy::KillWithParent,
        &[],
    )
}

pub(crate) fn run_timed_with_env(
    program: &Path,
    args: &[String],
    timeout: Duration,
    env: &[(&str, &str)],
) -> Result<CommandResult, RuntimeError> {
    run_timed_with_policy(
        program,
        args,
        timeout,
        ParentDeathPolicy::KillWithParent,
        env,
    )
}

fn run_timed_with_policy(
    program: &Path,
    args: &[String],
    timeout: Duration,
    policy: ParentDeathPolicy,
    env: &[(&str, &str)],
) -> Result<CommandResult, RuntimeError> {
    let display = display_command(program, args);
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null());
    for (key, value) in env {
        command.env(key, value);
    }
    let (mut stdout_file, mut stderr_file) = match policy {
        ParentDeathPolicy::KillWithParent => {
            command.stdout(Stdio::piped()).stderr(Stdio::piped());
            (None, None)
        }
        ParentDeathPolicy::SurviveParent => {
            let stdout = capture_file()?;
            let stderr = capture_file()?;
            command
                .stdout(Stdio::from(stdout.try_clone().map_err(|err| {
                    RuntimeError::Io {
                        context: "cannot capture command stdout".to_string(),
                        message: err.to_string(),
                    }
                })?))
                .stderr(Stdio::from(stderr.try_clone().map_err(|err| {
                    RuntimeError::Io {
                        context: "cannot capture command stderr".to_string(),
                        message: err.to_string(),
                    }
                })?));
            (Some(stdout), Some(stderr))
        }
    };
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    if policy == ParentDeathPolicy::KillWithParent {
        #[cfg(target_os = "linux")]
        unsafe {
            use std::os::unix::process::CommandExt;
            command.pre_exec(|| {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    let mut child = command.spawn().map_err(|err| RuntimeError::Spawn {
        command: display.clone(),
        message: err.to_string(),
    })?;
    let child_pid = child.id();
    let mut readers = None;
    if stdout_file.is_none() {
        let mut stdout_pipe = child.stdout.take().expect("stdout pipe");
        let mut stderr_pipe = child.stderr.take().expect("stderr pipe");
        let (stdout_tx, stdout_rx) = mpsc::channel();
        let (stderr_tx, stderr_rx) = mpsc::channel();
        let stdout_reader = thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stdout_pipe.read_to_end(&mut buf);
            let _ = stdout_tx.send(buf);
        });
        let stderr_reader = thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stderr_pipe.read_to_end(&mut buf);
            let _ = stderr_tx.send(buf);
        });
        readers = Some((stdout_rx, stderr_rx, stdout_reader, stderr_reader));
    }

    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    timed_out = true;
                    kill_process_group(child_pid);
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                thread::sleep(Duration::from_millis(5));
            }
            Err(err) => {
                kill_process_group(child_pid);
                let _ = child.kill();
                let _ = child.wait();
                return Err(RuntimeError::Spawn {
                    command: display,
                    message: err.to_string(),
                });
            }
        }
    };

    let (stdout, stderr) =
        if let Some((stdout_rx, stderr_rx, stdout_reader, stderr_reader)) = readers {
            let stdout = if timed_out {
                Vec::new()
            } else {
                let remaining = deadline.saturating_duration_since(Instant::now());
                match stdout_rx.recv_timeout(remaining) {
                    Ok(buf) => buf,
                    Err(_) => {
                        timed_out = true;
                        Vec::new()
                    }
                }
            };
            let stderr = if timed_out {
                Vec::new()
            } else {
                let remaining = deadline.saturating_duration_since(Instant::now());
                match stderr_rx.recv_timeout(remaining) {
                    Ok(buf) => buf,
                    Err(_) => {
                        timed_out = true;
                        Vec::new()
                    }
                }
            };
            // Do not join: a command may leak an orphan holding the pipe
            // open in another session; timeout must return at the deadline.
            drop(stdout_reader);
            drop(stderr_reader);
            (stdout, stderr)
        } else if timed_out {
            (Vec::new(), Vec::new())
        } else {
            let read_capture = |file: &mut Option<fs::File>| -> Vec<u8> {
                let Some(file) = file.as_mut() else {
                    return Vec::new();
                };
                let _ = file.seek(SeekFrom::Start(0));
                let mut buf = Vec::new();
                let _ = file.read_to_end(&mut buf);
                buf
            };
            (
                read_capture(&mut stdout_file),
                read_capture(&mut stderr_file),
            )
        };
    if timed_out {
        kill_process_group(child_pid);
        return Err(RuntimeError::Timeout {
            command: display,
            after: timeout,
        });
    }
    Ok(CommandResult {
        code: status.and_then(|status| status.code()),
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    })
}

#[cfg(unix)]
fn kill_process_group(pid: u32) {
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    unsafe {
        kill(-(pid as i32), 9);
    }
}

#[cfg(not(unix))]
fn kill_process_group(_pid: u32) {}

#[cfg(test)]
mod timezone_tests {
    use super::*;

    #[test]
    fn host_timezone_prefers_env_then_etc_timezone_then_localtime_link() {
        assert_eq!(
            sanitize_timezone(Some(" Europe/Madrid\n")).as_deref(),
            Some("Europe/Madrid")
        );
        assert_eq!(
            sanitize_timezone(Some("America/Santiago")).as_deref(),
            Some("America/Santiago")
        );
        assert_eq!(sanitize_timezone(Some("")).as_deref(), None);
        assert_eq!(sanitize_timezone(Some("../etc/passwd")).as_deref(), None);
        assert_eq!(sanitize_timezone(Some("/etc/passwd")).as_deref(), None);
        assert_eq!(
            timezone_from_sources(
                Some("America/Santiago"),
                Some("UTC\n"),
                Some("/usr/share/zoneinfo/Europe/Madrid")
            )
            .as_deref(),
            Some("America/Santiago")
        );
        assert_eq!(
            timezone_from_sources(
                None,
                Some("UTC\n"),
                Some("/usr/share/zoneinfo/Europe/Madrid")
            )
            .as_deref(),
            Some("UTC")
        );
        assert_eq!(
            timezone_from_sources(None, None, Some("/usr/share/zoneinfo/Europe/Madrid")).as_deref(),
            Some("Europe/Madrid")
        );
        assert_eq!(
            timezone_from_sources(None, None, Some("/etc/localtime")).as_deref(),
            None
        );
    }
}
