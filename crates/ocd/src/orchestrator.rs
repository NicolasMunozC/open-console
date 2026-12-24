//! Orchestration between the session registry, the Podman runtime and the
//! library change detector. Blocking API for now; T5e wraps it in the socket
//! daemon.

use crate::config::Config;
use crate::error::OcdError;
use crate::library::{LibrarySnapshot, LibraryWarning};
use crate::registry::{
    ImportTicket, LibraryAccess, ObservedSession, ProfileState, RebuildConflict, RegistryError,
    RegistrySnapshot, SessionRegistry, SessionState,
};
use crate::runtime::{
    ConsoleStatus, ContainerLifecycle, PodmanRuntime, RuntimeError,
    DEFAULT_PROFILE_STOP_TIMEOUT_SECS,
};
use crate::saves::{self, ImportReport, SavesError, SavesListing};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::time::Duration;

/// Launch sources are a platform type, not a Steam-only string: adding a
/// non-Steam launcher (L13) means adding a variant here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GameSource {
    Steam,
}

impl GameSource {
    pub fn container_arg(self) -> &'static str {
        match self {
            Self::Steam => "steam",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrchestratorError {
    Registry(RegistryError),
    Runtime(RuntimeError),
    UpdateNotAvailable,
    NotRebuilt,
    RebuildAlreadyDone,
    UnknownConsole { console: u32 },
    ConsoleNotRunning { console: u32 },
    ConsoleAlreadyRunning { console: u32 },
    ConsoleHasSession { console: u32 },
    ConsoleNotUnknown { console: u32 },
    ConsolePending { console: u32 },
    ContractMismatch { console: u32 },
    LaunchRequiresActive { console: u32 },
    ProfileHomeMissing { profile: String, path: PathBuf },
    ProfileNotMounted { console: u32, profile: String },
    ConfigReload(String),
    ConfigWrite(String),
}

impl fmt::Display for OrchestratorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Registry(err) => write!(f, "{err}"),
            Self::Runtime(err) => write!(f, "{err}"),
            Self::UpdateNotAvailable => write!(
                f,
                "Update is not available yet; only Play is supported in this version"
            ),
            Self::NotRebuilt => write!(
                f,
                "orchestrator has not rebuilt from running containers yet; call rebuild before serving requests"
            ),
            Self::RebuildAlreadyDone => {
                write!(f, "rebuild already succeeded; it cannot be run again")
            }
            Self::UnknownConsole { console } => write!(f, "console {console} does not exist"),
            Self::ConsoleNotRunning { console } => {
                write!(f, "console {console} is not running; start it first")
            }
            Self::ConsoleAlreadyRunning { console } => {
                write!(f, "console {console} is already running")
            }
            Self::ConsoleHasSession { console } => {
                write!(
                    f,
                    "console {console} already has a session; release it first"
                )
            }
            Self::ConsoleNotUnknown { console } => {
                write!(f, "console {console} is not in an unknown state")
            }
            Self::ConsolePending { console } => write!(
                f,
                "console {console} has a pending container start after a timeout; stop it before starting again"
            ),
            Self::ContractMismatch { console } => write!(
                f,
                "console {console} runs an incompatible container contract version; restart the console to pick profiles again"
            ),
            Self::LaunchRequiresActive { console } => {
                write!(f, "console {console} has no active profile; pick one first")
            }
            Self::ProfileHomeMissing { profile, path } => write!(
                f,
                "profile '{profile}' home does not exist or is not a directory: '{}'",
                path.display()
            ),
            Self::ProfileNotMounted { console, profile } => write!(
                f,
                "profile '{profile}' is not mounted in console {console}; restart the console and try again"
            ),
            Self::ConfigReload(message) => f.write_str(message),
            Self::ConfigWrite(message) => write!(f, "cannot write config: {message}"),
        }
    }
}

impl std::error::Error for OrchestratorError {}

impl From<RegistryError> for OrchestratorError {
    fn from(err: RegistryError) -> Self {
        Self::Registry(err)
    }
}

impl From<RuntimeError> for OrchestratorError {
    fn from(err: RuntimeError) -> Self {
        Self::Runtime(err)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RebuildReport {
    pub conflicts: Vec<RebuildConflict>,
    pub vanished: Vec<u32>,
    pub unreadable: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecheckOutcome {
    Idle,
    Active { profile: String },
    StartFailed { profile: String },
    Unknown,
    Vanished,
}

#[derive(Debug, Clone)]
struct RunningConsole {
    instance: String,
    mounted_profiles: BTreeSet<String>,
    contract_compatible: bool,
    lifecycle: ContainerLifecycle,
    sunshine_ready: bool,
    pending: bool,
    conflict: Option<String>,
}

pub struct ImportReservation {
    profile: String,
    _ticket: ImportTicket,
}

impl Default for RunningConsole {
    fn default() -> Self {
        Self {
            instance: String::new(),
            mounted_profiles: BTreeSet::new(),
            contract_compatible: false,
            lifecycle: ContainerLifecycle::Unknown,
            sunshine_ready: false,
            pending: false,
            conflict: None,
        }
    }
}

#[derive(Default)]
struct State {
    running: BTreeMap<u32, RunningConsole>,
    /// Present while the console holds a profile/library mount; `None` means
    /// the library could not be read for the baseline.
    snapshots: BTreeMap<u32, Option<LibrarySnapshot>>,
    rebuilt: bool,
}

enum StatusClass {
    Idle,
    Observed(String),
    StartFailed(String),
    Unknown,
}

fn classify_status(status: &ConsoleStatus) -> StatusClass {
    if status.busy {
        return StatusClass::Unknown;
    }
    match &status.profile {
        Some(profile) if status.running => StatusClass::Observed(profile.clone()),
        Some(profile) => StatusClass::StartFailed(profile.clone()),
        None if status.running => StatusClass::Unknown,
        None => StatusClass::Idle,
    }
}

fn recheck_aborted() -> OrchestratorError {
    OrchestratorError::ConfigReload(
        "recheck aborted because a higher-priority operation is pending".to_string(),
    )
}

fn config_is_additions_only(current: &Config, candidate: &Config) -> bool {
    if current.library != candidate.library {
        return false;
    }
    for old in &current.profiles {
        match candidate.profiles.iter().find(|entry| entry.id == old.id) {
            Some(new) if new == old => {}
            _ => return false,
        }
    }
    for old in &current.consoles {
        match candidate
            .consoles
            .iter()
            .find(|entry| entry.index == old.index)
        {
            Some(new) if new == old => {}
            _ => return false,
        }
    }
    true
}

type ConfigPersist = Box<dyn FnOnce(&Config) -> Result<(), OcdError> + Send>;

pub struct Orchestrator {
    config: RwLock<Config>,
    registry: SessionRegistry,
    runtime: RwLock<Arc<PodmanRuntime>>,
    state: Mutex<State>,
    console_locks: Mutex<BTreeMap<u32, Arc<Mutex<()>>>>,
    rebuild_lock: RwLock<()>,
    state_observer: RwLock<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl Orchestrator {
    pub fn new(config: Config, runtime: PodmanRuntime) -> Self {
        let registry = SessionRegistry::new(&config);
        Self {
            config: RwLock::new(config),
            registry,
            runtime: RwLock::new(Arc::new(runtime)),
            state: Mutex::new(State::default()),
            console_locks: Mutex::new(BTreeMap::new()),
            rebuild_lock: RwLock::new(()),
            state_observer: RwLock::new(None),
        }
    }

    /// Register a callback invoked when a reservation is taken so event
    /// subscribers see the in-flight state before the operation finishes.
    pub fn set_state_observer(&self, observer: Arc<dyn Fn() + Send + Sync>) {
        *self
            .state_observer
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(observer);
    }

    fn notify_state_observer(&self) {
        let observer = self
            .state_observer
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if let Some(observer) = observer {
            observer();
        }
    }

    pub(crate) fn port_probe(&self) -> Arc<dyn crate::console::PortProbe + Send + Sync> {
        self.runtime().port_probe()
    }

    pub(crate) fn podman_program(&self) -> PathBuf {
        self.runtime().config().podman.clone()
    }

    pub(crate) fn container_name_prefix(&self) -> String {
        self.runtime().config().container_name_prefix.clone()
    }

    pub fn config_snapshot(&self) -> Config {
        self.config
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub(crate) fn data_dir(&self) -> PathBuf {
        self.runtime().config().data_dir.clone()
    }

    fn runtime(&self) -> Arc<PodmanRuntime> {
        self.runtime
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Validate and atomically apply a new configuration. Removing or
    /// changing a profile/console in use (or the library while any console
    /// uses it) is refused and leaves the current configuration untouched.
    pub fn reload_config(&self, candidate: Config) -> Result<Config, OrchestratorError> {
        self.reload_config_inner(candidate, None)
    }

    /// Like [`reload_config`](Self::reload_config), but writes the candidate
    /// through `persist` while still holding the configuration transition,
    /// so a crash after the write leaves a valid file for the next daemon and
    /// a refused change never reaches the file.
    pub fn persist_and_reload_config<F>(
        &self,
        candidate: Config,
        persist: F,
    ) -> Result<Config, OrchestratorError>
    where
        F: FnOnce(&Config) -> Result<(), OcdError> + Send + 'static,
    {
        self.reload_config_inner(candidate, Some(Box::new(persist)))
    }

    fn reload_config_inner(
        &self,
        candidate: Config,
        persist: Option<ConfigPersist>,
    ) -> Result<Config, OrchestratorError> {
        candidate
            .validate()
            .map_err(OrchestratorError::ConfigReload)?;
        let exclusive = match self.rebuild_lock.try_write() {
            Ok(guard) => Some(guard),
            Err(std::sync::TryLockError::WouldBlock) => None,
            Err(std::sync::TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
        };
        let current = self.config_snapshot();
        let Some(_exclusive) = exclusive else {
            if !config_is_additions_only(&current, &candidate) {
                return Err(OrchestratorError::ConfigReload(
                    "configuration is busy: cannot change or remove it while a console operation is in progress; retry when it finishes".to_string(),
                ));
            }
            if let Some(persist) = persist {
                persist(&candidate)
                    .map_err(|err| OrchestratorError::ConfigWrite(err.to_string()))?;
            }
            *self
                .config
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = candidate.clone();
            self.registry.sync_catalog(&candidate);
            self.notify_state_observer();
            return Ok(candidate);
        };
        let rebuilt = self.lock_state().rebuilt;
        if !rebuilt {
            if !config_is_additions_only(&current, &candidate) {
                return Err(OrchestratorError::ConfigReload(
                    "only additions are accepted before the first rebuild succeeds; removing or changing profiles, consoles or the library is refused".to_string(),
                ));
            }
            if let Some(persist) = persist {
                persist(&candidate)
                    .map_err(|err| OrchestratorError::ConfigWrite(err.to_string()))?;
            }
            *self
                .config
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = candidate.clone();
            self.registry.sync_catalog(&candidate);
            self.notify_state_observer();
            return Ok(candidate);
        }
        let registry_snapshot = self.registry.snapshot();
        let running = self.lock_state().running.clone();
        for old in &current.profiles {
            let changed = match candidate.profiles.iter().find(|p| p.id == old.id) {
                None => true,
                Some(new) => new.name != old.name || new.home != old.home,
            };
            if !changed {
                continue;
            }
            let held = registry_snapshot
                .profiles
                .iter()
                .find(|entry| entry.profile == old.id)
                .map(|entry| !matches!(entry.state, ProfileState::Free))
                .unwrap_or(false);
            let mounted = running
                .values()
                .any(|entry| entry.mounted_profiles.contains(&old.id));
            if held || mounted {
                return Err(OrchestratorError::ConfigReload(format!(
                    "profile '{}' is in use; stop the console or release the profile before removing or changing it",
                    old.id
                )));
            }
        }
        for old in &current.consoles {
            let changed = match candidate.consoles.iter().find(|c| c.index == old.index) {
                None => true,
                Some(new) => new.name != old.name || new.port != old.port,
            };
            if !changed {
                continue;
            }
            let is_running = running.contains_key(&old.index);
            let has_session = registry_snapshot
                .sessions
                .iter()
                .find(|entry| entry.console == old.index)
                .map(|entry| !matches!(entry.state, SessionState::Idle))
                .unwrap_or(false);
            if is_running || has_session {
                return Err(OrchestratorError::ConfigReload(format!(
                    "console {} is in use; stop it or release its profile before removing or changing it",
                    old.index
                )));
            }
        }
        let old_library = current.steamapps_path().ok();
        let new_library = candidate.steamapps_path().ok();
        let library_changed = old_library != new_library;
        let any_in_use = !running.is_empty()
            || registry_snapshot
                .sessions
                .iter()
                .any(|entry| !matches!(entry.state, SessionState::Idle))
            || registry_snapshot
                .profiles
                .iter()
                .any(|entry| matches!(entry.state, ProfileState::Importing));
        if library_changed && any_in_use {
            return Err(OrchestratorError::ConfigReload(
                "Steam library configuration is in use; stop all consoles and release profiles before changing it".to_string(),
            ));
        }
        if let Some(persist) = persist {
            persist(&candidate).map_err(|err| OrchestratorError::ConfigWrite(err.to_string()))?;
        }
        {
            let mut config = self
                .config
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *config = candidate.clone();
        }
        self.registry.sync_catalog(&candidate);
        if library_changed {
            let old_runtime = self.runtime();
            let mut runtime_config = old_runtime.config().clone();
            if let Ok(path) = candidate.steamapps_path() {
                runtime_config.library_steamapps = path;
            }
            let runtime = PodmanRuntime::new_arc(runtime_config, old_runtime.port_probe());
            *self
                .runtime
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Arc::new(runtime);
        }
        self.notify_state_observer();
        Ok(candidate)
    }

    pub fn snapshot(&self) -> RegistrySnapshot {
        self.registry.snapshot()
    }

    /// Reserve a profile for a saves import. Refused while any console holds
    /// or may hold the profile, while an operation is acquiring it, or while
    /// another import holds it.
    pub fn reserve_import_saves(&self, profile: &str) -> Result<ImportReservation, SavesError> {
        self.begin_operation().map_err(|_| SavesError::NotReady)?;
        let ticket = self.registry.begin_import(profile)?;
        Ok(ImportReservation {
            profile: profile.to_string(),
            _ticket: ticket,
        })
    }

    /// Copy one PC Proton prefix into a reserved profile. The reservation is
    /// held for the whole copy and released when this returns or unwinds.
    pub fn run_import_saves(
        &self,
        reservation: ImportReservation,
        source: GameSource,
        game: &str,
        replace: bool,
    ) -> Result<ImportReport, SavesError> {
        let appid = saves::parse_appid(game)?;
        match source {
            GameSource::Steam => {}
        }
        let _lock = self
            .rebuild_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let config = self.config_snapshot();
        if !config
            .profiles
            .iter()
            .any(|entry| entry.id == reservation.profile)
        {
            return Err(SavesError::Registry(RegistryError::UnknownProfile {
                profile: reservation.profile,
            }));
        }
        let runtime = self.runtime();
        let runtime_config = runtime.config();
        saves::import_saves_prefix(
            &runtime_config.data_dir,
            &runtime_config.library_steamapps,
            &reservation.profile,
            appid,
            replace,
        )
    }

    /// Convenience wrapper for direct callers/tests.
    pub fn import_saves(
        &self,
        profile: &str,
        source: GameSource,
        game: &str,
        replace: bool,
    ) -> Result<ImportReport, SavesError> {
        let _ = saves::parse_appid(game)?;
        let reservation = self.reserve_import_saves(profile)?;
        self.run_import_saves(reservation, source, game, replace)
    }

    pub fn list_profile_saves(&self, profile: &str) -> Result<SavesListing, SavesError> {
        self.begin_operation().map_err(|_| SavesError::NotReady)?;
        let _lock = self
            .rebuild_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let config = self.config_snapshot();
        if !config.profiles.iter().any(|entry| entry.id == profile) {
            return Err(SavesError::Registry(RegistryError::UnknownProfile {
                profile: profile.to_string(),
            }));
        }
        let runtime = self.runtime();
        let runtime_config = runtime.config();
        saves::list_profile_saves(
            &runtime_config.data_dir,
            &runtime_config.library_steamapps,
            profile,
        )
    }

    pub fn running_consoles(&self) -> Vec<u32> {
        self.lock_state().running.keys().copied().collect()
    }

    /// Running consoles whose Sunshine session is up, for LAN announcement.
    pub fn announceable_consoles(&self) -> Vec<(u32, String, u16)> {
        let config = self.config_snapshot();
        let state = self.lock_state();
        let mut result = Vec::new();
        for console in &config.consoles {
            if state.running.get(&console.index).is_some_and(|entry| {
                entry.lifecycle == ContainerLifecycle::Running
                    && entry.sunshine_ready
                    && !entry.pending
                    && entry.conflict.is_none()
            }) {
                result.push((console.index, console.name.clone(), console.port));
            }
        }
        result.sort_by_key(|(index, _, _)| *index);
        result
    }

    fn ensure_rebuilt(&self) -> Result<(), OrchestratorError> {
        if self.lock_state().rebuilt {
            Ok(())
        } else {
            Err(OrchestratorError::NotRebuilt)
        }
    }

    fn begin_operation(&self) -> Result<(), OrchestratorError> {
        self.ensure_rebuilt()
    }

    pub fn start_console(&self, console: u32) -> Result<(), OrchestratorError> {
        let _op = self
            .rebuild_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.begin_operation()?;
        let lock = self.console_lock(console);
        let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let config = self.config_snapshot();
        let console_config = config
            .consoles
            .iter()
            .find(|entry| entry.index == console)
            .cloned()
            .ok_or(OrchestratorError::UnknownConsole { console })?;
        let tracked_entry = self.lock_state().running.get(&console).cloned();
        let mut existing_entry = match tracked_entry {
            Some(entry) => Some(entry),
            // No tracked entry: inspect by name once so a late `podman run`
            // that finished after a daemon restart is adopted by its labels
            // instead of colliding in runtime.start as container_conflict.
            None => self.adopt_running_console(console)?,
        };
        if let Some(entry) = &existing_entry {
            if let Some(detail) = &entry.conflict {
                return Err(OrchestratorError::Runtime(
                    RuntimeError::ContainerConflict {
                        console,
                        name: self.runtime().container_name(console),
                        detail: detail.clone(),
                    },
                ));
            }
            if entry.pending {
                return Err(OrchestratorError::ConsolePending { console });
            }
        }
        if existing_entry
            .as_ref()
            .is_some_and(|entry| entry.instance.is_empty())
        {
            existing_entry = self.adopt_running_console(console)?;
        }
        if let Some(entry) = existing_entry {
            if entry.instance.is_empty() {
                self.lock_state().running.remove(&console);
            } else if entry.lifecycle == ContainerLifecycle::Stopped {
                self.runtime().stop(console, &entry.instance)?;
                self.lock_state().running.remove(&console);
                self.remove_snapshot(console);
            } else {
                // Running or unknown (stopping/removing/paused): never
                // remove it mid-transition; start refuses as already running.
                return Err(OrchestratorError::ConsoleAlreadyRunning { console });
            }
        }
        let snapshot = self.registry.snapshot();
        if let Some(session) = snapshot.sessions.iter().find(|s| s.console == console) {
            if !matches!(session.state, SessionState::Idle) {
                return Err(OrchestratorError::ConsoleHasSession { console });
            }
        }
        match self.runtime().start(&console_config, &config.profiles) {
            Ok(started) => {
                self.lock_state().running.insert(
                    console,
                    RunningConsole {
                        instance: started.instance,
                        mounted_profiles: started.mounted_profiles.into_iter().collect(),
                        contract_compatible: true,
                        lifecycle: ContainerLifecycle::Running,
                        sunshine_ready: true,
                        pending: false,
                        conflict: None,
                    },
                );
                Ok(())
            }
            Err(err) => {
                match &err {
                    RuntimeError::ContainerNotRemoved {
                        instance,
                        mounted_profiles,
                        ..
                    } => {
                        self.lock_state().running.insert(
                            console,
                            RunningConsole {
                                instance: instance.clone(),
                                mounted_profiles: mounted_profiles.iter().cloned().collect(),
                                contract_compatible: true,
                                lifecycle: ContainerLifecycle::Unknown,
                                sunshine_ready: false,
                                pending: false,
                                conflict: None,
                            },
                        );
                    }
                    RuntimeError::RunPending {
                        instance,
                        mounted_profiles,
                        ..
                    } => {
                        self.lock_state().running.insert(
                            console,
                            RunningConsole {
                                instance: instance.clone(),
                                mounted_profiles: mounted_profiles.iter().cloned().collect(),
                                contract_compatible: true,
                                lifecycle: ContainerLifecycle::Unknown,
                                sunshine_ready: false,
                                pending: true,
                                conflict: None,
                            },
                        );
                    }
                    _ => {}
                }
                Err(OrchestratorError::Runtime(err))
            }
        }
    }

    /// Alias for [`start_console`](Self::start_console).
    pub fn start(&self, console: u32) -> Result<(), OrchestratorError> {
        self.start_console(console)
    }

    pub fn stop_console(&self, console: u32) -> Result<(), OrchestratorError> {
        let _op = self
            .rebuild_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.begin_operation()?;
        let config_known = self
            .config_snapshot()
            .consoles
            .iter()
            .any(|entry| entry.index == console);
        let lock = self.console_lock(console);
        let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let snapshot = self.registry.snapshot();
        let state = snapshot
            .sessions
            .iter()
            .find(|session| session.console == console)
            .map(|session| session.state.clone())
            .unwrap_or(SessionState::Idle);
        let raw_entry = self.lock_state().running.get(&console).cloned();
        if raw_entry.is_none() && !config_known {
            return Err(OrchestratorError::UnknownConsole { console });
        }
        let entry = match raw_entry {
            Some(entry) => {
                if let Some(detail) = entry.conflict {
                    return Err(OrchestratorError::Runtime(
                        RuntimeError::ContainerConflict {
                            console,
                            name: self.runtime().container_name(console),
                            detail,
                        },
                    ));
                }
                if entry.instance.is_empty() {
                    self.adopt_running_console(console)?
                } else {
                    Some(entry)
                }
            }
            // No tracked entry: inspect by name so a late container carrying
            // our labels is adopted and stopped instead of returning 200 as
            // a no-op.
            None => self.adopt_running_console(console)?,
        };
        if matches!(state, SessionState::Idle) {
            let Some(entry) = entry else {
                return Ok(());
            };
            match self.runtime().stop(console, &entry.instance) {
                Ok(()) => {
                    self.lock_state().running.remove(&console);
                    self.remove_snapshot(console);
                    Ok(())
                }
                Err(err) => Err(OrchestratorError::Runtime(err)),
            }
        } else {
            let Some(entry) = entry else {
                return Err(OrchestratorError::Runtime(
                    RuntimeError::ContainerConflict {
                        console,
                        name: self.runtime().container_name(console),
                        detail: "no recorded container instance; refusing to stop by name"
                            .to_string(),
                    },
                ));
            };
            let ticket = self.registry.begin_release(console)?;
            self.notify_state_observer();
            match self.runtime().stop(console, &entry.instance) {
                Ok(()) => {
                    ticket.confirm_success()?;
                    self.lock_state().running.remove(&console);
                    self.remove_snapshot(console);
                    Ok(())
                }
                Err(err) => {
                    drop(ticket);
                    Err(OrchestratorError::Runtime(err))
                }
            }
        }
    }

    /// Alias for [`stop_console`](Self::stop_console).
    pub fn stop(&self, console: u32) -> Result<(), OrchestratorError> {
        self.stop_console(console)
    }

    pub fn pick(
        &self,
        console: u32,
        profile: &str,
        access: LibraryAccess,
    ) -> Result<(), OrchestratorError> {
        let _op = self
            .rebuild_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.begin_operation()?;
        if access == LibraryAccess::Update {
            return Err(OrchestratorError::UpdateNotAvailable);
        }
        let lock = self.console_lock(console);
        let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = self
            .resolve_running_entry(console)?
            .ok_or(OrchestratorError::ConsoleNotRunning { console })?;
        self.ensure_contract_compatible(console, &entry)?;
        self.check_profile_mounted_and_home(console, profile, &entry)?;
        let ticket = self.registry.begin_pick(console, profile, access)?;
        self.capture_library_snapshot(console);
        self.notify_state_observer();
        match self.runtime().exec_pick(console, &entry.instance, profile) {
            Ok(()) => {
                ticket.confirm_success()?;
                Ok(())
            }
            Err(err) => {
                let exists = self.container_exists_for_reconcile(console);
                if err.is_confirmed_cleanup_helper() {
                    ticket.confirm_failure()?;
                    self.remove_snapshot(console);
                    if exists == Some(false) {
                        self.lock_state().running.remove(&console);
                    }
                    Err(OrchestratorError::Runtime(err))
                } else if exists == Some(false) {
                    ticket.confirm_failure()?;
                    self.remove_snapshot(console);
                    self.lock_state().running.remove(&console);
                    Err(OrchestratorError::Runtime(err))
                } else {
                    drop(ticket);
                    Err(OrchestratorError::Runtime(err))
                }
            }
        }
    }

    pub fn switch(
        &self,
        console: u32,
        profile: &str,
        access: LibraryAccess,
    ) -> Result<(), OrchestratorError> {
        let _op = self
            .rebuild_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.begin_operation()?;
        if access == LibraryAccess::Update {
            return Err(OrchestratorError::UpdateNotAvailable);
        }
        let lock = self.console_lock(console);
        let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = self
            .resolve_running_entry(console)?
            .ok_or(OrchestratorError::ConsoleNotRunning { console })?;
        self.ensure_contract_compatible(console, &entry)?;
        self.check_profile_mounted_and_home(console, profile, &entry)?;
        let switch_ticket = self.registry.begin_switch(console, profile, access)?;
        self.ensure_library_baseline(console);
        self.notify_state_observer();
        match self
            .runtime()
            .exec_stop(console, &entry.instance, DEFAULT_PROFILE_STOP_TIMEOUT_SECS)
        {
            Ok(()) => {
                let start_ticket = switch_ticket.confirm_old_stopped()?;
                match self.runtime().exec_pick(console, &entry.instance, profile) {
                    Ok(()) => {
                        start_ticket.confirm_success()?;
                        Ok(())
                    }
                    Err(err) => {
                        let exists = self.container_exists_for_reconcile(console);
                        if err.is_confirmed_cleanup_helper() || exists == Some(false) {
                            start_ticket.confirm_failure()?;
                            self.remove_snapshot(console);
                            if exists == Some(false) {
                                self.lock_state().running.remove(&console);
                            }
                            Err(OrchestratorError::Runtime(err))
                        } else {
                            drop(start_ticket);
                            Err(OrchestratorError::Runtime(err))
                        }
                    }
                }
            }
            Err(err) => {
                let exists = self.container_exists_for_reconcile(console);
                if exists == Some(false) {
                    let start_ticket = switch_ticket.confirm_old_stopped()?;
                    start_ticket.confirm_failure()?;
                    self.remove_snapshot(console);
                    self.lock_state().running.remove(&console);
                } else {
                    drop(switch_ticket);
                }
                Err(OrchestratorError::Runtime(err))
            }
        }
    }

    pub fn release(&self, console: u32) -> Result<(), OrchestratorError> {
        let _op = self
            .rebuild_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.begin_operation()?;
        let lock = self.console_lock(console);
        let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let running_entry = self.resolve_running_entry_strict(console)?;
        let ticket = self.registry.begin_release(console)?;
        self.notify_state_observer();
        let Some(entry) = running_entry else {
            drop(ticket);
            return Err(OrchestratorError::ConsoleNotRunning { console });
        };
        match self
            .runtime()
            .exec_stop(console, &entry.instance, DEFAULT_PROFILE_STOP_TIMEOUT_SECS)
        {
            Ok(()) => {
                ticket.confirm_success()?;
                self.remove_snapshot(console);
                Ok(())
            }
            Err(err) => {
                let exists = self.container_exists_for_reconcile(console);
                if exists == Some(false) {
                    ticket.confirm_success()?;
                    self.remove_snapshot(console);
                    self.lock_state().running.remove(&console);
                    Ok(())
                } else {
                    drop(ticket);
                    Err(OrchestratorError::Runtime(err))
                }
            }
        }
    }

    pub fn launch(
        &self,
        console: u32,
        source: GameSource,
        id: &str,
    ) -> Result<(), OrchestratorError> {
        let _op = self
            .rebuild_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.begin_operation()?;
        if !self
            .config_snapshot()
            .consoles
            .iter()
            .any(|entry| entry.index == console)
        {
            return Err(OrchestratorError::UnknownConsole { console });
        }
        let lock = self.console_lock(console);
        let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = self
            .resolve_running_entry(console)?
            .ok_or(OrchestratorError::ConsoleNotRunning { console })?;
        let snapshot = self.registry.snapshot();
        let active = snapshot
            .sessions
            .iter()
            .find(|session| session.console == console)
            .map(|session| matches!(session.state, SessionState::Active(_)))
            .unwrap_or(false);
        if !active {
            return Err(OrchestratorError::LaunchRequiresActive { console });
        }
        match self
            .runtime()
            .exec_launch(console, &entry.instance, source.container_arg(), id)
        {
            Ok(()) => Ok(()),
            Err(err) => {
                let exists = self.container_exists_for_reconcile(console);
                if exists == Some(false) {
                    let ticket = self.registry.begin_release(console)?;
                    self.notify_state_observer();
                    ticket.confirm_success()?;
                    self.remove_snapshot(console);
                    self.lock_state().running.remove(&console);
                }
                Err(OrchestratorError::Runtime(err))
            }
        }
    }

    /// Re-examine an `Unknown`, `Active` or running idle console, resolving
    /// it once status is conclusive.
    pub fn recheck_console(&self, console: u32) -> Result<RecheckOutcome, OrchestratorError> {
        self.recheck_console_inner(console, None, &|| false)
    }

    /// Background variant: each podman inspect/status command is bounded by
    /// its own short timeout, and `abort` is checked between commands so a
    /// pending admin/slot operation can skip ahead immediately.
    pub fn recheck_console_background(
        &self,
        console: u32,
        command_timeout: Duration,
        abort: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<RecheckOutcome, OrchestratorError> {
        self.recheck_console_inner(console, Some(command_timeout), abort)
    }

    fn recheck_console_inner(
        &self,
        console: u32,
        command_timeout: Option<Duration>,
        abort: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<RecheckOutcome, OrchestratorError> {
        self.begin_operation()?;
        let lock = self.console_lock(console);
        let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if abort() {
            return Err(recheck_aborted());
        }
        let snapshot = self.registry.snapshot();
        let state = snapshot
            .sessions
            .iter()
            .find(|session| session.console == console)
            .map(|session| session.state.clone())
            .unwrap_or(SessionState::Idle);
        let was_active = matches!(state, SessionState::Active(_));
        let was_unknown = matches!(state, SessionState::Unknown);
        let was_idle_running =
            matches!(state, SessionState::Idle) && self.lock_state().running.contains_key(&console);
        if !was_unknown && !was_active && !was_idle_running {
            return Err(OrchestratorError::ConsoleNotUnknown { console });
        }
        let entry = match self.reinspect_running_console_with(console, command_timeout, abort)? {
            Some(entry) => entry,
            None => {
                if was_active {
                    let ticket = self.registry.begin_release(console)?;
                    self.notify_state_observer();
                    ticket.confirm_success()?;
                } else if was_unknown {
                    self.registry
                        .resolve_unknown(console, None, LibraryAccess::Play)?;
                }
                self.remove_snapshot(console);
                self.lock_state().running.remove(&console);
                return Ok(RecheckOutcome::Vanished);
            }
        };
        match entry.lifecycle {
            ContainerLifecycle::Unknown => {
                // Stopping/removing/paused/unknown: keep profiles held and
                // wait for events/backoff to observe the container gone.
                self.set_sunshine_ready(console, false);
                return Ok(RecheckOutcome::Unknown);
            }
            ContainerLifecycle::Stopped => {
                // Definitely ended container: no profile can be active.
                self.set_sunshine_ready(console, false);
                if was_active {
                    let ticket = self.registry.begin_release(console)?;
                    self.notify_state_observer();
                    ticket.confirm_success()?;
                } else if was_unknown {
                    self.registry
                        .resolve_unknown(console, None, LibraryAccess::Play)?;
                }
                self.remove_snapshot(console);
                return Ok(RecheckOutcome::Idle);
            }
            ContainerLifecycle::Running => {}
        }
        if was_idle_running {
            // Idle consoles only need their container inspected; the profile
            // helper is not running, so avoid the extra helpers/exec calls.
            return Ok(RecheckOutcome::Idle);
        }
        if abort() {
            return Err(recheck_aborted());
        }
        let status_result = match command_timeout {
            Some(timeout) => self
                .runtime()
                .status_with_timeout(console, &entry.instance, timeout),
            None => self.runtime().status(console, &entry.instance),
        };
        match status_result {
            Ok(status) => {
                self.set_sunshine_ready(console, status.session_ready);
                match classify_status(&status) {
                    StatusClass::Unknown => Ok(RecheckOutcome::Unknown),
                    StatusClass::Idle => {
                        if was_active {
                            // Fail closed: an Active console reporting no profile
                            // stays reserved until release.
                            Ok(RecheckOutcome::Unknown)
                        } else if was_unknown {
                            self.registry
                                .resolve_unknown(console, None, LibraryAccess::Play)?;
                            self.remove_snapshot(console);
                            Ok(RecheckOutcome::Idle)
                        } else {
                            Ok(RecheckOutcome::Idle)
                        }
                    }
                    StatusClass::Observed(profile) => {
                        if was_active {
                            let same_profile = matches!(
                                &state,
                                SessionState::Active(held) if held.profile == profile
                            );
                            if same_profile {
                                return Ok(RecheckOutcome::Active { profile });
                            }
                            return Ok(RecheckOutcome::Unknown);
                        }
                        if !was_unknown {
                            return Ok(RecheckOutcome::Unknown);
                        }
                        if !entry.mounted_profiles.contains(&profile) {
                            return Ok(RecheckOutcome::Unknown);
                        }
                        self.registry.resolve_unknown(
                            console,
                            Some(&profile),
                            LibraryAccess::Play,
                        )?;
                        self.capture_library_snapshot(console);
                        Ok(RecheckOutcome::Active { profile })
                    }
                    StatusClass::StartFailed(profile) => {
                        if was_idle_running {
                            return Ok(RecheckOutcome::Unknown);
                        }
                        self.registry.apply_interrupted_pick(
                            console,
                            &profile,
                            LibraryAccess::Play,
                        )?;
                        self.ensure_library_baseline(console);
                        Ok(RecheckOutcome::StartFailed { profile })
                    }
                }
            }
            Err(_) => {
                if abort() {
                    return Err(recheck_aborted());
                }
                let exists = match command_timeout {
                    Some(timeout) => self
                        .runtime()
                        .container_exists_with_timeout(console, timeout),
                    None => self.runtime().container_exists(console),
                };
                match exists {
                    Ok(false) => {
                        if was_active {
                            let ticket = self.registry.begin_release(console)?;
                            self.notify_state_observer();
                            ticket.confirm_success()?;
                        } else if was_unknown {
                            self.registry
                                .resolve_unknown(console, None, LibraryAccess::Play)?;
                        }
                        self.remove_snapshot(console);
                        self.lock_state().running.remove(&console);
                        Ok(RecheckOutcome::Vanished)
                    }
                    Ok(true) | Err(_) => Ok(RecheckOutcome::Unknown),
                }
            }
        }
    }

    /// Rebuild runtime state from the containers observed after a daemon
    /// restart. Call this once at startup before serving requests (L17/L25).
    pub fn rebuild(&self) -> Result<RebuildReport, OrchestratorError> {
        if self.lock_state().rebuilt {
            return Err(OrchestratorError::RebuildAlreadyDone);
        }
        let _exclusive = self
            .rebuild_lock
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if self.lock_state().rebuilt {
            return Err(OrchestratorError::RebuildAlreadyDone);
        }
        let listed = self.runtime().list_running_consoles_report()?;
        let mut conflicts: Vec<RebuildConflict> = listed
            .invalid_labels
            .into_iter()
            .map(|label| RebuildConflict::InvalidLabel { label })
            .collect();
        let mut observed = Vec::new();
        let mut start_failed = Vec::new();
        let mut unreadable = Vec::new();
        let mut vanished = Vec::new();
        let mut running: BTreeMap<u32, RunningConsole> = BTreeMap::new();

        for console in listed.consoles {
            match self.runtime().inspect(console) {
                Ok(None) => vanished.push(console),
                Err(_) => {
                    running.insert(console, RunningConsole::default());
                    unreadable.push(console);
                }
                Ok(Some(info)) => {
                    let parsed_profiles = info.mounted_profiles();
                    let labels_ok = info.console == Some(console)
                        && info.instance.is_some()
                        && parsed_profiles.is_some();
                    let instance = info.instance.clone().unwrap_or_default();
                    let mounted_profiles = parsed_profiles.clone().unwrap_or_default();
                    if !labels_ok {
                        let mut detail = String::new();
                        if info.console != Some(console) {
                            detail.push_str("console label missing or wrong; ");
                        }
                        if info.instance.is_none() {
                            detail.push_str("instance label missing; ");
                        }
                        if parsed_profiles.is_none() {
                            detail.push_str("profiles label missing or invalid; ");
                        }
                        let detail = detail.trim_end_matches("; ").to_string();
                        conflicts.push(RebuildConflict::InvalidContainerLabels {
                            console,
                            detail: detail.clone(),
                        });
                        running.insert(
                            console,
                            RunningConsole {
                                instance,
                                mounted_profiles: mounted_profiles.into_iter().collect(),
                                contract_compatible: info.contract_compatible(),
                                lifecycle: info.lifecycle,
                                sunshine_ready: false,
                                pending: false,
                                conflict: Some(detail),
                            },
                        );
                        unreadable.push(console);
                        continue;
                    }
                    let entry = RunningConsole {
                        instance: instance.clone(),
                        mounted_profiles: mounted_profiles.iter().cloned().collect(),
                        contract_compatible: info.contract_compatible(),
                        lifecycle: info.lifecycle,
                        sunshine_ready: false,
                        pending: false,
                        conflict: None,
                    };
                    running.insert(console, entry);
                    match info.lifecycle {
                        ContainerLifecycle::Stopped => {
                            // Definite leftover stopped container: listed so
                            // start/stop can remove it by id; no profile
                            // session is observed.
                            continue;
                        }
                        ContainerLifecycle::Unknown => {
                            // Stopping/removing/paused/unknown: keep the
                            // console fail-closed and profiles held until the
                            // container is gone (events/backoff recheck).
                            unreadable.push(console);
                            continue;
                        }
                        ContainerLifecycle::Running => {}
                    }
                    match self.runtime().status(console, &instance) {
                        Ok(status) => {
                            if let Some(entry) = running.get_mut(&console) {
                                entry.sunshine_ready = status.session_ready
                                    && entry.lifecycle == ContainerLifecycle::Running;
                            }
                            match classify_status(&status) {
                                StatusClass::Idle => {}
                                StatusClass::Observed(profile) => {
                                    if mounted_profiles.contains(&profile) {
                                        observed.push(ObservedSession {
                                            console,
                                            profile,
                                            access: LibraryAccess::Play,
                                        });
                                    } else {
                                        conflicts.push(RebuildConflict::InvalidContainerLabels {
                                            console,
                                            detail: format!(
                                                "active profile '{profile}' is not in the mounted profiles label"
                                            ),
                                        });
                                        unreadable.push(console);
                                    }
                                }
                                StatusClass::StartFailed(profile) => {
                                    start_failed.push(ObservedSession {
                                        console,
                                        profile,
                                        access: LibraryAccess::Play,
                                    });
                                }
                                StatusClass::Unknown => unreadable.push(console),
                            }
                        }
                        Err(_) => match self.runtime().container_exists(console) {
                            Ok(false) => {
                                vanished.push(console);
                                running.remove(&console);
                            }
                            Ok(true) | Err(_) => unreadable.push(console),
                        },
                    }
                }
            }
        }
        vanished.sort_unstable();
        vanished.dedup();
        unreadable.sort_unstable();
        unreadable.dedup();
        conflicts.extend(self.registry.rebuild_with_start_failed(
            observed.clone(),
            start_failed.clone(),
            unreadable.clone(),
        ));
        conflicts.sort();
        conflicts.dedup();
        let running_for_capture: Vec<u32> = running.keys().copied().collect();
        {
            let mut state = self.lock_state();
            state.running = running;
            state.snapshots.clear();
            state.rebuilt = true;
        }
        let registry_snapshot = self.registry.snapshot();
        for console in running_for_capture {
            let non_idle = registry_snapshot
                .sessions
                .iter()
                .find(|session| session.console == console)
                .map(|session| !matches!(session.state, SessionState::Idle))
                .unwrap_or(false);
            if non_idle {
                self.capture_library_snapshot(console);
            }
        }
        Ok(RebuildReport {
            conflicts,
            vanished,
            unreadable,
        })
    }

    /// Warn about apps whose build or state changed in the PC library while
    /// any console has the library mounted. Warnings never block.
    pub fn check_library_changes(&self) -> Vec<LibraryWarning> {
        let snapshots = {
            let state = self.lock_state();
            state.snapshots.clone()
        };
        if snapshots.is_empty() {
            return Vec::new();
        }
        let library_path = self.runtime().library_steamapps().to_path_buf();
        let mut warnings = Vec::new();
        match LibrarySnapshot::capture(&library_path) {
            Err(err) => {
                for console in snapshots.keys().copied() {
                    warnings.push(LibraryWarning::Unreadable {
                        console,
                        path: library_path.clone(),
                        message: err.to_string(),
                    });
                }
            }
            Ok(current) => {
                for (console, baseline) in snapshots {
                    match baseline {
                        Some(snapshot) => {
                            warnings.extend(
                                snapshot
                                    .compare(console, &current)
                                    .into_iter()
                                    .map(LibraryWarning::Changed),
                            );
                        }
                        None => warnings.push(LibraryWarning::Unreadable {
                            console,
                            path: library_path.clone(),
                            message:
                                "library baseline could not be read when the profile was picked"
                                    .to_string(),
                        }),
                    }
                }
            }
        }
        warnings.sort_by_key(|warning| match warning {
            LibraryWarning::Changed(change) => change.console,
            LibraryWarning::Unreadable { console, .. } => *console,
        });
        warnings
    }

    fn adopt_running_console(
        &self,
        console: u32,
    ) -> Result<Option<RunningConsole>, OrchestratorError> {
        self.adopt_running_console_with(console, None, &|| false)
    }

    fn adopt_running_console_with(
        &self,
        console: u32,
        command_timeout: Option<Duration>,
        abort: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<Option<RunningConsole>, OrchestratorError> {
        if abort() {
            return Err(recheck_aborted());
        }
        let inspect = match command_timeout {
            Some(timeout) => self.runtime().inspect_with_timeout(console, timeout),
            None => self.runtime().inspect(console),
        };
        let info = match inspect {
            Ok(Some(info)) => info,
            Ok(None) => {
                self.lock_state().running.remove(&console);
                return Ok(None);
            }
            Err(err) => return Err(OrchestratorError::Runtime(err)),
        };
        let name = self.runtime().container_name(console);
        if info.console != Some(console) {
            return Err(OrchestratorError::Runtime(
                RuntimeError::ContainerConflict {
                    console,
                    name,
                    detail: "console label missing or different".to_string(),
                },
            ));
        }
        let Some(instance) = info.instance.clone().filter(|value| !value.is_empty()) else {
            return Err(OrchestratorError::Runtime(
                RuntimeError::ContainerConflict {
                    console,
                    name,
                    detail: "instance label missing or empty".to_string(),
                },
            ));
        };
        let previous_ready = self
            .lock_state()
            .running
            .get(&console)
            .is_some_and(|entry| {
                entry.lifecycle == ContainerLifecycle::Running && entry.sunshine_ready
            });
        let entry = RunningConsole {
            instance,
            mounted_profiles: info
                .mounted_profiles()
                .unwrap_or_default()
                .into_iter()
                .collect(),
            contract_compatible: info.contract_compatible(),
            lifecycle: info.lifecycle,
            sunshine_ready: info.lifecycle == ContainerLifecycle::Running && previous_ready,
            pending: false,
            conflict: None,
        };
        self.lock_state().running.insert(console, entry.clone());
        Ok(Some(entry))
    }

    fn resolve_running_entry(
        &self,
        console: u32,
    ) -> Result<Option<RunningConsole>, OrchestratorError> {
        let raw = self.lock_state().running.get(&console).cloned();
        match raw {
            None => Ok(None),
            Some(entry) => {
                if let Some(detail) = entry.conflict {
                    return Err(OrchestratorError::Runtime(
                        RuntimeError::ContainerConflict {
                            console,
                            name: self.runtime().container_name(console),
                            detail,
                        },
                    ));
                }
                if entry.instance.is_empty() {
                    self.adopt_running_console(console)
                } else {
                    Ok(Some(entry))
                }
            }
        }
    }

    fn resolve_running_entry_strict(
        &self,
        console: u32,
    ) -> Result<Option<RunningConsole>, OrchestratorError> {
        self.resolve_running_entry(console)
    }

    fn reinspect_running_console_with(
        &self,
        console: u32,
        command_timeout: Option<Duration>,
        abort: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<Option<RunningConsole>, OrchestratorError> {
        self.adopt_running_console_with(console, command_timeout, abort)
    }

    fn ensure_contract_compatible(
        &self,
        console: u32,
        entry: &RunningConsole,
    ) -> Result<(), OrchestratorError> {
        if entry.contract_compatible {
            Ok(())
        } else {
            Err(OrchestratorError::ContractMismatch { console })
        }
    }

    fn check_profile_mounted_and_home(
        &self,
        console: u32,
        profile: &str,
        entry: &RunningConsole,
    ) -> Result<(), OrchestratorError> {
        let config = self.config_snapshot();
        let Some(profile_config) = config.profiles.iter().find(|p| p.id == profile) else {
            return Ok(());
        };
        if !entry.mounted_profiles.contains(profile) {
            return Err(OrchestratorError::ProfileNotMounted {
                console,
                profile: profile.to_string(),
            });
        }
        let exists = fs::metadata(&profile_config.home)
            .map(|meta| meta.is_dir())
            .unwrap_or(false);
        if !exists {
            return Err(OrchestratorError::ProfileHomeMissing {
                profile: profile.to_string(),
                path: profile_config.home.clone(),
            });
        }
        Ok(())
    }

    fn container_exists_for_reconcile(&self, console: u32) -> Option<bool> {
        self.runtime().container_exists(console).ok()
    }

    fn console_lock(&self, console: u32) -> Arc<Mutex<()>> {
        let mut locks = self
            .console_locks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Arc::clone(
            locks
                .entry(console)
                .or_insert_with(|| Arc::new(Mutex::new(()))),
        )
    }

    fn lock_state(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn set_sunshine_ready(&self, console: u32, ready: bool) {
        if let Some(entry) = self.lock_state().running.get_mut(&console) {
            entry.sunshine_ready = ready && entry.lifecycle == ContainerLifecycle::Running;
        }
    }

    fn capture_library_snapshot(&self, console: u32) {
        let baseline = LibrarySnapshot::capture(self.runtime().library_steamapps()).ok();
        self.lock_state().snapshots.insert(console, baseline);
    }

    fn ensure_library_baseline(&self, console: u32) {
        let present = self.lock_state().snapshots.contains_key(&console);
        if !present {
            self.capture_library_snapshot(console);
        }
    }

    fn remove_snapshot(&self, console: u32) {
        self.lock_state().snapshots.remove(&console);
    }
}
