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
    ConsoleStatus, ContainerLifecycle, PodmanRuntime, RuntimeError, DEFAULT_CLOSE_GAME_TIMEOUT_SECS,
};
use crate::saves::{self, ImportReport, SavesError, SavesListing};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, RwLock};
use std::time::{Duration, Instant};

/// Launch sources are a platform type, not a Steam-only string: adding a
/// non-Steam launcher (L13) means adding a variant here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GameSource {
    Steam,
    Local,
}

impl GameSource {
    pub const ALL: [GameSource; 2] = [GameSource::Steam, GameSource::Local];

    pub fn container_arg(self) -> &'static str {
        match self {
            Self::Steam => "steam",
            Self::Local => "local",
        }
    }

    pub fn name(self) -> &'static str {
        self.container_arg()
    }
}

/// Work needed before a local game inside a Steam prefix can start in a
/// profile that has no prefix of its own yet.
#[derive(Debug, Clone)]
pub struct PrefixSeedJob {
    pub console: u32,
    pub source: GameSource,
    pub id: String,
    pub profile: String,
    pub token: u64,
    pub data_dir: PathBuf,
    pub pc_prefix: PathBuf,
    pub relative_dir: PathBuf,
    pub cancel: Arc<AtomicBool>,
}

#[derive(Debug, Clone)]
pub enum LaunchOutcome {
    Launched,
    AlreadyPreparing,
    Preparing(PrefixSeedJob),
}

/// Source-neutral stage values the image may report while a game opens or
/// closes (T11). Unknown values are dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GameStage {
    StartingClient,
    UpdatingClient,
    SigningIn,
    Syncing,
    Installing,
    PreparingGraphics,
    PreparingPrefix,
    Launching,
    ClosingGame,
    ClosingClient,
}

impl GameStage {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "starting_client" => Some(Self::StartingClient),
            "updating_client" => Some(Self::UpdatingClient),
            "signing_in" => Some(Self::SigningIn),
            "syncing" => Some(Self::Syncing),
            "installing" => Some(Self::Installing),
            "preparing_graphics" => Some(Self::PreparingGraphics),
            "preparing_prefix" => Some(Self::PreparingPrefix),
            "launching" => Some(Self::Launching),
            "closing_game" => Some(Self::ClosingGame),
            "closing_client" => Some(Self::ClosingClient),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::StartingClient => "starting_client",
            Self::UpdatingClient => "updating_client",
            Self::SigningIn => "signing_in",
            Self::Syncing => "syncing",
            Self::Installing => "installing",
            Self::PreparingGraphics => "preparing_graphics",
            Self::PreparingPrefix => "preparing_prefix",
            Self::Launching => "launching",
            Self::ClosingGame => "closing_game",
            Self::ClosingClient => "closing_client",
        }
    }
}

/// Normalize the optional `stage`/`progress` fields from a game report or
/// helper status. An unknown or wrong-typed stage drops the stage and its
/// progress; bad or out-of-range progress is dropped while a valid stage
/// stays. Never fails the surrounding report.
pub fn normalize_stage_and_progress(
    stage: Option<&serde_json::Value>,
    progress: Option<&serde_json::Value>,
) -> (Option<GameStage>, Option<u8>) {
    let Some(stage) = stage
        .and_then(serde_json::Value::as_str)
        .and_then(GameStage::parse)
    else {
        return (None, None);
    };
    let progress = progress
        .and_then(serde_json::Value::as_i64)
        .and_then(|value| u8::try_from(value).ok())
        .filter(|value| *value <= 100);
    (Some(stage), progress)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GameState {
    Opening,
    Running,
    Closing,
}

impl GameState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Opening => "opening",
            Self::Running => "running",
            Self::Closing => "closing",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "opening" => Some(Self::Opening),
            "running" => Some(Self::Running),
            "closing" => Some(Self::Closing),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameRecord {
    pub source: String,
    pub id: String,
    pub name: Option<String>,
    pub state: GameState,
    pub attention: bool,
    pub stage: Option<GameStage>,
    pub progress: Option<u8>,
    /// True once the player asked to close this game (close-game, profile
    /// release/change or console stop), so the end reason is `closed`.
    pub close_requested: bool,
    /// True only once the game was actually observed running.
    pub reached_running: bool,
}

impl GameRecord {
    pub fn label(&self) -> String {
        match &self.name {
            Some(name) if !name.is_empty() => format!("'{name}' ({}:{})", self.source, self.id),
            _ => format!("{}:{}", self.source, self.id),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GameEndReason {
    Exited,
    Closed,
    Failed,
}

impl GameEndReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Exited => "exited",
            Self::Closed => "closed",
            Self::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GameChange {
    Changed {
        console: u32,
        game: GameRecord,
    },
    Ended {
        console: u32,
        source: String,
        id: String,
        name: Option<String>,
        reason: GameEndReason,
        message: Option<String>,
        reached_running: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReportedEndReason {
    Exited,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReportedGame {
    Opening,
    Running,
    Closing,
    Ended {
        reason: ReportedEndReason,
        message: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameReport {
    pub source: String,
    pub id: String,
    pub state: ReportedGame,
    pub attention: bool,
    pub stage: Option<GameStage>,
    pub progress: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameCloseReport {
    pub source: String,
    pub id: String,
    pub outcome: String,
    pub message: String,
}

pub fn valid_game_source_token(raw: &str) -> bool {
    let mut chars = raw.chars();
    match chars.next() {
        Some(first) if first.is_ascii_lowercase() => {}
        _ => return false,
    }
    raw.len() <= 32
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

pub fn valid_game_id_token(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 64
        && raw
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-')
}

pub fn sanitize_failed_message(raw: Option<&str>) -> String {
    let mut out = String::new();
    let mut last_space = false;
    for ch in raw.unwrap_or("").chars() {
        let safe = if ch.is_control() { ' ' } else { ch };
        if safe == ' ' {
            if out.is_empty() || last_space {
                continue;
            }
            last_space = true;
        } else {
            last_space = false;
        }
        if out.chars().count() >= 120 {
            break;
        }
        out.push(safe);
    }
    let trimmed = out.trim_end();
    if trimmed.is_empty() {
        "the game source ended before the game started".to_string()
    } else {
        trimmed.to_string()
    }
}

fn parse_outcome(stdout: &str, was_opening: bool) -> (String, String) {
    let mut outcome = None;
    for line in stdout.lines().rev() {
        let line = line.trim();
        if let Some(value) = line.strip_prefix("outcome=") {
            if matches!(value, "closed" | "cancelled" | "cancel_requested") {
                outcome = Some(value.to_string());
            }
            break;
        }
    }
    let outcome = outcome.unwrap_or_else(|| {
        if was_opening {
            "cancel_requested".to_string()
        } else {
            "closed".to_string()
        }
    });
    let message = match outcome.as_str() {
        "closed" => "the game was closed".to_string(),
        "cancelled" => "the opening was cancelled before the game started".to_string(),
        _ => "the launch request was cancelled as far as the source allows; the game may still start and will be closed if it does".to_string(),
    };
    (outcome, message)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrchestratorError {
    Registry(RegistryError),
    Runtime(RuntimeError),
    UpdateNotAvailable,
    NotRebuilt,
    RebuildAlreadyDone,
    UnknownConsole {
        console: u32,
    },
    ConsoleNotRunning {
        console: u32,
    },
    ConsoleAlreadyRunning {
        console: u32,
    },
    ConsoleHasSession {
        console: u32,
    },
    ConsoleNotUnknown {
        console: u32,
    },
    ConsolePending {
        console: u32,
    },
    ContractMismatch {
        console: u32,
    },
    LaunchRequiresActive {
        console: u32,
    },
    GameRunning {
        console: u32,
        game: String,
    },
    GameNotFound {
        source: String,
        id: String,
    },
    GameNotAvailable {
        console: u32,
        game: String,
    },
    GameNotAvailableWithReason {
        console: u32,
        game: String,
        reason: String,
    },
    GameNotReady {
        console: u32,
        game: String,
        state: String,
        reason: Option<String>,
    },
    GameNotPending {
        id: String,
    },
    TestProfileInUse {
        console: u32,
        current: String,
        requested: String,
    },
    NoGame {
        console: u32,
    },
    GameMismatch {
        console: u32,
    },
    ProfileHomeMissing {
        profile: String,
        path: PathBuf,
    },
    ProfileNotMounted {
        console: u32,
        profile: String,
    },
    ConfigReload(String),
    ConfigWrite(String),
    Saves(SavesError),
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
                "console {console} runs an outdated console image contract version; update or rebuild the console image on the PC and restart the console"
            ),
            Self::LaunchRequiresActive { console } => {
                write!(f, "console {console} has no active profile; pick one first")
            }
            Self::GameRunning { game, .. } => {
                write!(f, "game {game} is already running; close it first")
            }
            Self::GameNotFound { source, id } => {
                write!(f, "game '{source}:{id}' does not exist")
            }
            Self::GameNotAvailable { console, game } => write!(
                f,
                "game '{game}' is not available in console {console}; restart the console and try again"
            ),
            Self::GameNotAvailableWithReason {
                console,
                game,
                reason,
            } => write!(
                f,
                "game '{game}' is not available in console {console}: {reason}; restart the console and try again"
            ),
            Self::GameNotReady {
                console,
                game,
                state,
                reason,
            } => {
                if state == "pending" {
                    write!(
                        f,
                        "game '{game}' is pending confirmation on the PC and cannot be launched in console {console}"
                    )
                } else {
                    match reason {
                        Some(reason) => write!(
                            f,
                            "game '{game}' is unavailable in console {console}: {reason}"
                        ),
                        None => write!(f, "game '{game}' is not ready in console {console}"),
                    }
                }
            }
            Self::GameNotPending { id } => write!(f, "game '{id}' is not pending"),
            Self::TestProfileInUse {
                console,
                current,
                requested,
            } => write!(
                f,
                "console {console} is already using profile '{current}'; release it before testing with profile '{requested}'"
            ),
            Self::NoGame { console } => write!(f, "console {console} has no game to close"),
            Self::GameMismatch { console } => {
                write!(f, "console {console} reported a game state that does not match the current game")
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
            Self::Saves(err) => write!(f, "{err}"),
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

impl From<SavesError> for OrchestratorError {
    fn from(err: SavesError) -> Self {
        Self::Saves(err)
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
    mounted_games: BTreeSet<String>,
    contract_compatible: bool,
    lifecycle: ContainerLifecycle,
    sunshine_ready: bool,
    pending: bool,
    conflict: Option<String>,
    epoch: u64,
}

/// Additive admin field on each running console: configured profiles and
/// ready local games the running container cannot use until it is restarted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RestartRequired {
    pub profiles: Vec<String>,
    pub games: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveConsole {
    pub console: u32,
    pub port: u16,
    pub instance: String,
    pub epoch: u64,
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
            mounted_games: BTreeSet::new(),
            contract_compatible: false,
            lifecycle: ContainerLifecycle::Unknown,
            sunshine_ready: false,
            pending: false,
            conflict: None,
            epoch: 0,
        }
    }
}

#[derive(Debug, Clone)]
struct PendingPrefix {
    token: u64,
    source: GameSource,
    id: String,
    profile: String,
}

#[derive(Debug)]
struct SeedEntry {
    token: u64,
    console: u32,
    cancel: Arc<AtomicBool>,
    finishing: bool,
}

type SeedKey = (String, String, String);

#[derive(Default)]
struct State {
    running: BTreeMap<u32, RunningConsole>,
    /// Present while the console holds a profile/library mount; `None` means
    /// the library could not be read for the baseline.
    snapshots: BTreeMap<u32, Option<LibrarySnapshot>>,
    games: BTreeMap<u32, GameRecord>,
    prefix_preps: BTreeMap<u32, PendingPrefix>,
    seeds: BTreeMap<SeedKey, SeedEntry>,
    next_prefix_token: u64,
    rebuilt: bool,
    shutting_down: bool,
    launches_in_flight: usize,
    next_epoch: u64,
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

fn same_game_definition(a: &crate::config::LocalGame, b: &crate::config::LocalGame) -> bool {
    a.id == b.id
        && a.name == b.name
        && a.dir == b.dir
        && a.exe == b.exe
        && a.args == b.args
        && a.proton == b.proton
        && a.runner == b.runner
        && a.no_conhost == b.no_conhost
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
    for old in &current.games {
        if !candidate.games.iter().any(|new| new == old) {
            return false;
        }
    }
    true
}

type ConfigPersist = Box<dyn FnOnce(&Config) -> Result<(), OcdError> + Send>;
type GameObserver = Arc<dyn Fn(GameChange) + Send + Sync>;

/// Keeps the in-flight launch count until the launch exec returns.
struct LaunchGuard<'a> {
    orchestrator: &'a Orchestrator,
}

impl Drop for LaunchGuard<'_> {
    fn drop(&mut self) {
        let mut state = self.orchestrator.lock_state();
        state.launches_in_flight = state.launches_in_flight.saturating_sub(1);
        let idle = state.launches_in_flight == 0;
        drop(state);
        if idle {
            self.orchestrator.launch_changed.notify_all();
        }
    }
}

pub struct Orchestrator {
    config: RwLock<Config>,
    registry: SessionRegistry,
    runtime: RwLock<Arc<PodmanRuntime>>,
    state: Mutex<State>,
    game_changed: Condvar,
    seed_changed: Condvar,
    console_locks: Mutex<BTreeMap<u32, Arc<Mutex<()>>>>,
    launch_changed: Condvar,
    rebuild_lock: RwLock<()>,
    state_observer: RwLock<Option<Arc<dyn Fn() + Send + Sync>>>,
    game_observer: RwLock<Option<GameObserver>>,
}

impl Orchestrator {
    pub fn new(config: Config, runtime: PodmanRuntime) -> Self {
        let registry = SessionRegistry::new(&config);
        Self {
            config: RwLock::new(config),
            registry,
            runtime: RwLock::new(Arc::new(runtime)),
            state: Mutex::new(State::default()),
            game_changed: Condvar::new(),
            seed_changed: Condvar::new(),
            console_locks: Mutex::new(BTreeMap::new()),
            launch_changed: Condvar::new(),
            rebuild_lock: RwLock::new(()),
            state_observer: RwLock::new(None),
            game_observer: RwLock::new(None),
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

    pub fn set_game_observer(&self, observer: GameObserver) {
        *self
            .game_observer
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(observer);
    }

    fn notify_game_observer(&self, change: GameChange) {
        let observer = self
            .game_observer
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if let Some(observer) = observer {
            observer(change);
        }
    }

    pub fn game_for(&self, console: u32) -> Option<GameRecord> {
        self.lock_state().games.get(&console).cloned()
    }

    /// True when any console currently tracks a game with this source and id.
    pub fn tracks_game(&self, source: &str, id: &str) -> bool {
        self.lock_state()
            .games
            .values()
            .any(|game| game.source == source && game.id == id)
    }

    /// A launch while a running game is closing is refused with game_running
    /// even while the close operation still holds the console gate.
    pub fn closing_game_error(&self, console: u32) -> Option<OrchestratorError> {
        let game = self.game_for(console)?;
        if game.state != GameState::Closing {
            return None;
        }
        let mut labelled = game;
        if labelled.name.is_none() {
            labelled.name = self.lookup_game_name(&labelled.source, &labelled.id);
        }
        Some(OrchestratorError::GameRunning {
            console,
            game: labelled.label(),
        })
    }

    fn game_visible_eq(a: &GameRecord, b: &GameRecord) -> bool {
        a.source == b.source
            && a.id == b.id
            && a.name == b.name
            && a.state == b.state
            && a.attention == b.attention
            && a.stage == b.stage
            && a.progress == b.progress
    }

    fn set_game(&self, console: u32, game: GameRecord) -> bool {
        let changed = {
            let mut state = self.lock_state();
            let previous = state.games.insert(console, game.clone());
            previous
                .as_ref()
                .map(|previous| !Self::game_visible_eq(previous, &game))
                .unwrap_or(true)
        };
        self.game_changed.notify_all();
        if changed {
            self.notify_game_observer(GameChange::Changed { console, game });
            self.notify_state_observer();
        }
        changed
    }

    fn clear_game(&self, console: u32, reason: GameEndReason, message: Option<String>) -> bool {
        let removed = {
            let mut state = self.lock_state();
            state.prefix_preps.remove(&console);
            state.games.remove(&console)
        };
        self.game_changed.notify_all();
        if let Some(game) = removed {
            self.notify_game_observer(GameChange::Ended {
                console,
                source: game.source,
                id: game.id,
                name: game.name,
                reason,
                message: if reason == GameEndReason::Failed {
                    message
                } else {
                    None
                },
                reached_running: game.reached_running,
            });
            self.notify_state_observer();
            true
        } else {
            false
        }
    }

    fn seed_key(source: GameSource, id: &str, profile: &str) -> SeedKey {
        (
            profile.to_string(),
            source.name().to_string(),
            id.to_string(),
        )
    }

    fn any_seed_for_profile(&self, profile: &str) -> bool {
        self.lock_state()
            .seeds
            .keys()
            .any(|(seed_profile, _, _)| seed_profile == profile)
    }

    pub(crate) fn mark_prefix_seed_finishing(&self, job: &PrefixSeedJob) {
        let key = Self::seed_key(job.source, &job.id, &job.profile);
        let changed = {
            let mut state = self.lock_state();
            match state.seeds.get_mut(&key) {
                Some(seed) if seed.token == job.token && !seed.finishing => {
                    seed.finishing = true;
                    true
                }
                _ => false,
            }
        };
        if changed {
            self.seed_changed.notify_all();
        }
    }

    pub(crate) fn finish_prefix_seed_copy(&self, job: &PrefixSeedJob) {
        let key = Self::seed_key(job.source, &job.id, &job.profile);
        {
            let mut state = self.lock_state();
            if matches!(state.seeds.get(&key), Some(seed) if seed.token == job.token) {
                state.seeds.remove(&key);
            }
        }
        // Worker exit always notifies so no waiter can sleep through a removal.
        self.seed_changed.notify_all();
    }

    fn cancel_and_wait_seed_keys(
        &self,
        targets: Vec<(SeedKey, u64, Arc<AtomicBool>)>,
        wait_finishing: bool,
    ) {
        for (_, _, cancel) in &targets {
            cancel.store(true, Ordering::SeqCst);
        }
        if targets.is_empty() {
            return;
        }
        let mut state = self.lock_state();
        for (key, token, _) in targets {
            while state
                .seeds
                .get(&key)
                .is_some_and(|seed| seed.token == token && (wait_finishing || !seed.finishing))
            {
                state = self
                    .seed_changed
                    .wait(state)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
        }
    }

    fn cancel_and_wait_seeds_for_console(&self, console: u32) {
        let targets = {
            let state = self.lock_state();
            state
                .seeds
                .iter()
                .filter(|(_, seed)| seed.console == console)
                .map(|(key, seed)| (key.clone(), seed.token, seed.cancel.clone()))
                .collect()
        };
        self.cancel_and_wait_seed_keys(targets, false);
    }

    /// Cancel the deferred launch and wait for any live prefix copy for this
    /// console to stop and clean its temporary tree before its profile can be
    /// released or reused.
    fn detach_prefix_launch_for_console(&self, console: u32) {
        self.lock_state().prefix_preps.remove(&console);
        self.cancel_and_wait_seeds_for_console(console);
    }

    /// Cancel every in-flight prefix copy and wait for it to stop, used on
    /// daemon shutdown and before dropping runtime state. No new seed or
    /// launch exec can register once shutdown begins and finishing workers
    /// stay tracked until their launch decision is made. In-flight launch
    /// execs are waited for only within the shutdown bound, never under a
    /// lock that other consoles' launches or stops would need.
    pub fn cancel_all_prefix_seeds_and_wait(&self) {
        const IN_FLIGHT_LAUNCH_WAIT: Duration = Duration::from_secs(4);
        let targets = {
            let mut state = self.lock_state();
            state.shutting_down = true;
            state.prefix_preps.clear();
            let targets: Vec<_> = state
                .seeds
                .iter()
                .map(|(key, seed)| (key.clone(), seed.token, seed.cancel.clone()))
                .collect();
            let deadline = Instant::now() + IN_FLIGHT_LAUNCH_WAIT;
            while state.launches_in_flight > 0 {
                let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                    break;
                };
                state = self
                    .launch_changed
                    .wait_timeout(state, remaining)
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .0;
            }
            targets
        };
        self.seed_changed.notify_all();
        self.cancel_and_wait_seed_keys(targets, true);
    }

    /// Register a launch exec as in flight under the state lock; `None` once
    /// shutdown has begun so no new exec starts after it.
    fn begin_launch_exec(&self) -> Option<LaunchGuard<'_>> {
        let mut state = self.lock_state();
        if state.shutting_down {
            return None;
        }
        state.launches_in_flight += 1;
        Some(LaunchGuard { orchestrator: self })
    }

    /// Mark the current game as closing because the player asked
    /// (close-game, release/pick/switch or console stop). A state change
    /// without a stage clears any previous opening stage.
    fn begin_closing_game(&self, console: u32) -> Option<GameRecord> {
        let previous = self.game_for(console)?;
        let mut next = previous.clone();
        next.close_requested = true;
        if next.state != GameState::Closing {
            next.state = GameState::Closing;
            next.stage = None;
            next.progress = None;
        }
        self.set_game(console, next);
        Some(previous)
    }

    fn restore_game_if_closing(&self, console: u32, previous: Option<GameRecord>) {
        let Some(previous) = previous else {
            return;
        };
        let need_restore = self.lock_state().games.get(&console).is_some_and(|game| {
            game.source == previous.source
                && game.id == previous.id
                && game.state == GameState::Closing
        });
        if need_restore {
            self.set_game(console, previous);
        }
    }

    fn clear_game_on_console_end(&self, console: u32) {
        let Some(game) = self.game_for(console) else {
            return;
        };
        match game.state {
            GameState::Closing => {
                let reason = if game.close_requested {
                    GameEndReason::Closed
                } else {
                    GameEndReason::Exited
                };
                self.clear_game(console, reason, None);
            }
            GameState::Opening => {
                self.clear_game(
                    console,
                    GameEndReason::Failed,
                    Some("the console ended before the game started".to_string()),
                );
            }
            GameState::Running => {
                self.clear_game(console, GameEndReason::Exited, None);
            }
        }
    }

    fn sync_game_from_helper(&self, console: u32, status: &ConsoleStatus) {
        if self.lock_state().prefix_preps.contains_key(&console) {
            return;
        }
        if !status.game_state_known {
            return;
        }
        let current = self.game_for(console);
        let Some(helper) = status.game.as_ref() else {
            if let Some(game) = current {
                let (reason, message) = match game.state {
                    GameState::Closing => (
                        if game.close_requested {
                            GameEndReason::Closed
                        } else {
                            GameEndReason::Exited
                        },
                        None,
                    ),
                    GameState::Opening => (
                        GameEndReason::Failed,
                        Some("the source ended before the game started".to_string()),
                    ),
                    GameState::Running => (GameEndReason::Exited, None),
                };
                self.clear_game(console, reason, message);
            }
            return;
        };
        if !valid_game_source_token(&helper.source) || !valid_game_id_token(&helper.id) {
            return;
        }
        let Some(state) = GameState::parse(&helper.state) else {
            return;
        };
        let (stage, progress) =
            normalize_stage_and_progress(helper.stage.as_ref(), helper.progress.as_ref());
        match current {
            None => {
                self.set_game(
                    console,
                    GameRecord {
                        source: helper.source.clone(),
                        id: helper.id.clone(),
                        name: None,
                        state,
                        attention: helper.attention,
                        stage,
                        progress,
                        close_requested: stage == Some(GameStage::ClosingGame),
                        reached_running: matches!(state, GameState::Running | GameState::Closing),
                    },
                );
            }
            Some(game) if game.source == helper.source && game.id == helper.id => {
                let next_state = match (game.state, state) {
                    (GameState::Opening, GameState::Running) => GameState::Running,
                    (GameState::Opening, GameState::Closing)
                    | (GameState::Running, GameState::Closing) => GameState::Closing,
                    (GameState::Closing, _) => GameState::Closing,
                    (GameState::Running, GameState::Opening) => GameState::Running,
                    (state, _) => state,
                };
                let state_changed = next_state != game.state;
                let (next_stage, next_progress) = if state_changed || stage.is_some() {
                    (stage, progress)
                } else {
                    (game.stage, game.progress)
                };
                let close_requested =
                    game.close_requested || next_stage == Some(GameStage::ClosingGame);
                let next = GameRecord {
                    state: next_state,
                    attention: helper.attention,
                    stage: next_stage,
                    progress: next_progress,
                    close_requested,
                    reached_running: game.reached_running || next_state == GameState::Running,
                    ..game.clone()
                };
                if !Self::game_visible_eq(&game, &next)
                    || next.close_requested != game.close_requested
                {
                    self.set_game(console, next);
                }
            }
            Some(_) => {}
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

    fn lookup_game_name(&self, source: &str, id: &str) -> Option<String> {
        if source == "local" {
            return self
                .config_snapshot()
                .games
                .into_iter()
                .find(|game| game.id == id)
                .map(|game| crate::text::plain_text(&game.name, 200))
                .filter(|name| !name.is_empty());
        }
        if source != "steam" {
            return None;
        }
        let appid: u32 = id.parse().ok()?;
        let path = self.config_snapshot().steamapps_path().ok()?;
        let listing = oc_steam::scan(&path).ok()?;
        listing
            .games
            .into_iter()
            .find(|game| game.appid == appid)
            .map(|game| crate::text::plain_text(&game.name, 200))
            .filter(|name| !name.is_empty())
    }

    /// Validate and atomically apply a new configuration. Removing or
    /// changing a profile/console in use (or the library while any console
    /// uses it) is refused and leaves the current configuration untouched.
    pub fn reload_config(&self, candidate: Config) -> Result<Config, OrchestratorError> {
        self.reload_config_inner(candidate, None, None)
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
        self.reload_config_inner(candidate, Some(Box::new(persist)), None)
    }

    /// Like [`persist_and_reload_config`](Self::persist_and_reload_config),
    /// allowing the definition of the named game to change while a running
    /// console still holds its old mount. The caller must have checked that
    /// the game is not open or being tested; launching it on that old console
    /// is refused later by the mounted-definition check until a restart.
    pub fn persist_and_reload_config_editing_game<F>(
        &self,
        candidate: Config,
        game_id: &str,
        persist: F,
    ) -> Result<Config, OrchestratorError>
    where
        F: FnOnce(&Config) -> Result<(), OcdError> + Send + 'static,
    {
        self.reload_config_inner(candidate, Some(Box::new(persist)), Some(game_id))
    }

    fn reload_config_inner(
        &self,
        candidate: Config,
        persist: Option<ConfigPersist>,
        editing_game: Option<&str>,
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
            self.sync_runtime_config(&candidate);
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
            self.sync_runtime_config(&candidate);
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
        for old in &current.games {
            let same_definition = candidate
                .games
                .iter()
                .any(|new| same_game_definition(old, new));
            if same_definition {
                continue;
            }
            if editing_game == Some(old.id.as_str())
                && candidate.games.iter().any(|new| new.id == old.id)
            {
                continue;
            }
            let mounted = running
                .values()
                .any(|entry| entry.mounted_games.contains(&old.id));
            if mounted {
                return Err(OrchestratorError::ConfigReload(format!(
                    "game '{}' is in use; stop the console before removing or changing it",
                    old.id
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
        self.sync_runtime_config(&candidate);
        self.notify_state_observer();
        Ok(candidate)
    }

    /// Keep the runtime's config-derived fields in step with the applied
    /// configuration on every reload path, including additions applied while
    /// another console operation is in flight.
    fn sync_runtime_config(&self, candidate: &Config) {
        let old_runtime = self.runtime();
        let mut runtime_config = old_runtime.config().clone();
        let mut changed = false;
        if let Ok(path) = candidate.steamapps_path() {
            if runtime_config.library_steamapps != path {
                runtime_config.library_steamapps = path;
                changed = true;
            }
        }
        if runtime_config.local_games != candidate.games {
            runtime_config.local_games = candidate.games.clone();
            changed = true;
        }
        if !changed {
            return;
        }
        let runtime = PodmanRuntime::new_arc(runtime_config, old_runtime.port_probe());
        *self
            .runtime
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Arc::new(runtime);
    }

    pub fn snapshot(&self) -> RegistrySnapshot {
        self.registry.snapshot()
    }

    /// Reserve a profile for a saves import. Refused while any console holds
    /// or may hold the profile, while an operation is acquiring it, or while
    /// another import holds it.
    pub fn reserve_import_saves(&self, profile: &str) -> Result<ImportReservation, SavesError> {
        self.begin_operation().map_err(|_| SavesError::NotReady)?;
        if self.any_seed_for_profile(profile) {
            return Err(SavesError::Registry(RegistryError::ProfileImporting {
                profile: profile.to_string(),
            }));
        }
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
        from: Option<PathBuf>,
        replace: bool,
        client_pid: Option<u32>,
    ) -> Result<ImportReport, SavesError> {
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
        match source {
            GameSource::Steam => {
                let appid = saves::parse_appid(game)?;
                saves::import_saves_prefix(
                    &runtime_config.data_dir,
                    &runtime_config.library_steamapps,
                    &reservation.profile,
                    appid,
                    replace,
                    client_pid,
                )
            }
            GameSource::Local => {
                crate::local_game::validate_game_id(game)
                    .map_err(|_| SavesError::InvalidGameId(crate::text::bounded_echo(game, 32)))?;
                let Some(configured) = config.games.iter().find(|entry| entry.id == game) else {
                    return Err(SavesError::UnknownGame {
                        source: "local".to_string(),
                        id: game.to_string(),
                    });
                };
                let from = match from {
                    Some(from) => from,
                    None => saves::resolve_local_pc_prefix(
                        &runtime_config.library_steamapps,
                        configured,
                    )?,
                };
                let prefix_game = crate::local_game::prefix_installed_game_info_for(
                    &runtime_config.library_steamapps,
                    &configured.dir,
                )
                .map_err(SavesError::InvalidPath)?;
                let options = prefix_game
                    .as_ref()
                    .map(|info| saves::PrefixCopyOptions::for_import(&info.relative_dir, game));
                match options.as_ref() {
                    Some(options) => saves::import_local_saves_prefix_with_options(
                        &runtime_config.data_dir,
                        &reservation.profile,
                        game,
                        &from,
                        replace,
                        client_pid,
                        Some(options),
                    ),
                    None => saves::import_local_saves_prefix(
                        &runtime_config.data_dir,
                        &reservation.profile,
                        game,
                        &from,
                        replace,
                        client_pid,
                    ),
                }
            }
        }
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
        self.run_import_saves(reservation, source, game, None, replace, None)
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
            &config.games,
        )
    }

    pub fn running_consoles(&self) -> Vec<u32> {
        self.lock_state().running.keys().copied().collect()
    }

    fn mounted_profiles_metadata_path(&self, console: u32) -> PathBuf {
        self.data_dir()
            .join("consoles")
            .join(console.to_string())
            .join("profile-homes")
    }

    /// Configured profiles and ready local games this running console cannot
    /// use because they were added or changed after it started. Computed from
    /// the container labels and host metadata so a re-adopted console after a
    /// daemon restart still reports it; removed, pending and unavailable
    /// entries never appear.
    pub fn restart_required(&self, console: u32) -> RestartRequired {
        let config = self.config_snapshot();
        let entry = {
            let state = self.lock_state();
            match state.running.get(&console) {
                Some(entry)
                    if entry.lifecycle == ContainerLifecycle::Running
                        && entry.conflict.is_none()
                        && !entry.pending =>
                {
                    entry.clone()
                }
                _ => return RestartRequired::default(),
            }
        };
        let recorded = crate::runtime::read_mounted_profile_homes(
            &self.mounted_profiles_metadata_path(console),
            &entry.instance,
        );
        let mut profiles = Vec::new();
        for profile in &config.profiles {
            // A missing home cannot be mounted even after a restart, so it is
            // not a restart notice; once the home returns while the console
            // runs, the unmounted profile is listed.
            if !fs::metadata(&profile.home)
                .map(|meta| meta.is_dir())
                .unwrap_or(false)
            {
                continue;
            }
            if !entry.mounted_profiles.contains(&profile.id) {
                profiles.push(profile.id.clone());
                continue;
            }
            if let Some(recorded) = &recorded {
                if let Some((_, old_home)) = recorded.iter().find(|(id, _)| id == &profile.id) {
                    if crate::config::resolved_home(old_home)
                        != crate::config::resolved_home(&profile.home)
                    {
                        profiles.push(profile.id.clone());
                    }
                }
            }
        }
        let mut games = Vec::new();
        for game in &config.games {
            let status = crate::local_game::local_game_status(&config, game);
            if status.state != "ready" {
                continue;
            }
            if !entry.mounted_games.contains(&game.id) {
                games.push(game.id.clone());
                continue;
            }
            let path = self.mounted_game_metadata_path(console, &game.id);
            if crate::local_game::local_game_ready_launch_check(&path, &config, game).is_err() {
                games.push(game.id.clone());
            }
        }
        RestartRequired { profiles, games }
    }

    /// True for a running console adopted/started with a container image whose
    /// contract does not match this daemon.
    pub fn image_outdated(&self, console: u32) -> bool {
        let state = self.lock_state();
        state.running.get(&console).is_some_and(|entry| {
            entry.lifecycle == ContainerLifecycle::Running
                && !entry.contract_compatible
                && entry.conflict.is_none()
                && !entry.pending
        })
    }

    /// A console that is truly running and ready to be driven by pairing:
    /// not pending, unknown, stopped or conflicted.
    pub fn live_console(&self, console: u32) -> Result<LiveConsole, OrchestratorError> {
        let config = self.config_snapshot();
        let Some(entry) = config.consoles.iter().find(|entry| entry.index == console) else {
            return Err(OrchestratorError::UnknownConsole { console });
        };
        let state = self.lock_state();
        let Some(running) = state.running.get(&console) else {
            return Err(OrchestratorError::ConsoleNotRunning { console });
        };
        if running.lifecycle != ContainerLifecycle::Running
            || running.pending
            || running.conflict.is_some()
            || !running.sunshine_ready
            || running.instance.is_empty()
        {
            return Err(OrchestratorError::ConsoleNotRunning { console });
        }
        Ok(LiveConsole {
            console,
            port: entry.port,
            instance: running.instance.clone(),
            epoch: running.epoch,
        })
    }

    /// True while the same console container/session is still live and is
    /// still the one recorded when pairing started.
    pub fn live_console_matches(&self, target: &LiveConsole) -> bool {
        let config = self.config_snapshot();
        let Some(entry) = config
            .consoles
            .iter()
            .find(|entry| entry.index == target.console)
        else {
            return false;
        };
        if entry.port != target.port {
            return false;
        }
        let state = self.lock_state();
        state.running.get(&target.console).is_some_and(|running| {
            running.lifecycle == ContainerLifecycle::Running
                && !running.pending
                && running.conflict.is_none()
                && running.sunshine_ready
                && running.instance == target.instance
                && running.epoch == target.epoch
        })
    }

    fn insert_running_entry(&self, console: u32, mut entry: RunningConsole) {
        let mut state = self.lock_state();
        state.next_epoch = state.next_epoch.wrapping_add(1);
        entry.epoch = state.next_epoch;
        state.running.insert(console, entry);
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
        self.start_console_with_warnings(console).map(|_| ())
    }

    pub fn start_console_with_warnings(
        &self,
        console: u32,
    ) -> Result<Vec<String>, OrchestratorError> {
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
        let runtime = self.runtime();
        match runtime.start_with_local_games(&console_config, &config.profiles, &config.games) {
            Ok(started) => {
                let warnings = started.warnings.clone();
                self.insert_running_entry(
                    console,
                    RunningConsole {
                        instance: started.instance,
                        mounted_profiles: started.mounted_profiles.into_iter().collect(),
                        mounted_games: started.mounted_games.into_iter().collect(),
                        contract_compatible: true,
                        lifecycle: ContainerLifecycle::Running,
                        sunshine_ready: true,
                        pending: false,
                        conflict: None,
                        epoch: 0,
                    },
                );
                Ok(warnings)
            }
            Err(err) => {
                match &err {
                    RuntimeError::ContainerNotRemoved {
                        instance,
                        mounted_profiles,
                        mounted_games,
                        ..
                    } => {
                        self.insert_running_entry(
                            console,
                            RunningConsole {
                                instance: instance.clone(),
                                mounted_profiles: mounted_profiles.iter().cloned().collect(),
                                mounted_games: mounted_games.iter().cloned().collect(),
                                contract_compatible: true,
                                lifecycle: ContainerLifecycle::Unknown,
                                sunshine_ready: false,
                                pending: false,
                                conflict: None,
                                epoch: 0,
                            },
                        );
                    }
                    RuntimeError::RunPending {
                        instance,
                        mounted_profiles,
                        mounted_games,
                        ..
                    } => {
                        self.insert_running_entry(
                            console,
                            RunningConsole {
                                instance: instance.clone(),
                                mounted_profiles: mounted_profiles.iter().cloned().collect(),
                                mounted_games: mounted_games.iter().cloned().collect(),
                                contract_compatible: true,
                                lifecycle: ContainerLifecycle::Unknown,
                                sunshine_ready: false,
                                pending: true,
                                conflict: None,
                                epoch: 0,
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
        let previous_game = self.begin_closing_game(console);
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
                self.clear_game(console, GameEndReason::Closed, None);
                return Ok(());
            };
            match self.runtime().stop(console, &entry.instance) {
                Ok(()) => {
                    self.detach_prefix_launch_for_console(console);
                    self.lock_state().running.remove(&console);
                    self.remove_snapshot(console);
                    self.clear_game(console, GameEndReason::Closed, None);
                    Ok(())
                }
                Err(err) => {
                    self.restore_game_if_closing(console, previous_game);
                    Err(OrchestratorError::Runtime(err))
                }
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
                    self.detach_prefix_launch_for_console(console);
                    ticket.confirm_success()?;
                    self.lock_state().running.remove(&console);
                    self.remove_snapshot(console);
                    self.clear_game(console, GameEndReason::Closed, None);
                    Ok(())
                }
                Err(err) => {
                    drop(ticket);
                    self.restore_game_if_closing(console, previous_game);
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
        let previous_game = self.begin_closing_game(console);
        self.notify_state_observer();
        match self.runtime().exec_pick(console, &entry.instance, profile) {
            Ok(()) => {
                self.detach_prefix_launch_for_console(console);
                ticket.confirm_success()?;
                self.clear_game(console, GameEndReason::Closed, None);
                Ok(())
            }
            Err(err) => {
                let exists = self.container_exists_for_reconcile(console);
                if err.is_confirmed_cleanup_helper() {
                    ticket.confirm_failure()?;
                    self.remove_snapshot(console);
                    if exists == Some(false) {
                        self.lock_state().running.remove(&console);
                        self.clear_game_on_console_end(console);
                    } else {
                        self.restore_game_if_closing(console, previous_game);
                    }
                    Err(OrchestratorError::Runtime(err))
                } else if exists == Some(false) {
                    ticket.confirm_failure()?;
                    self.remove_snapshot(console);
                    self.lock_state().running.remove(&console);
                    self.clear_game_on_console_end(console);
                    Err(OrchestratorError::Runtime(err))
                } else {
                    drop(ticket);
                    self.restore_game_if_closing(console, previous_game);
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
        let previous_game = self.begin_closing_game(console);
        self.notify_state_observer();
        let was_opening = previous_game
            .as_ref()
            .is_some_and(|game| game.state == GameState::Opening);
        match self.runtime().exec_stop_default(console, &entry.instance) {
            Ok(()) => {
                self.detach_prefix_launch_for_console(console);
                let start_ticket = switch_ticket.confirm_old_stopped()?;
                match self.runtime().exec_pick(console, &entry.instance, profile) {
                    Ok(()) => {
                        start_ticket.confirm_success()?;
                        self.clear_game(console, GameEndReason::Closed, None);
                        Ok(())
                    }
                    Err(err) => {
                        let exists = self.container_exists_for_reconcile(console);
                        if err.is_confirmed_cleanup_helper() || exists == Some(false) {
                            start_ticket.confirm_failure()?;
                            self.remove_snapshot(console);
                            if exists == Some(false) {
                                self.lock_state().running.remove(&console);
                                self.clear_game_on_console_end(console);
                            } else if was_opening {
                                self.clear_game(
                                    console,
                                    GameEndReason::Failed,
                                    Some(
                                        "could not switch profile while the game was opening"
                                            .to_string(),
                                    ),
                                );
                            } else {
                                self.restore_game_if_closing(console, previous_game);
                            }
                            Err(OrchestratorError::Runtime(err))
                        } else {
                            drop(start_ticket);
                            if was_opening {
                                self.clear_game(
                                    console,
                                    GameEndReason::Failed,
                                    Some(
                                        "could not switch profile while the game was opening"
                                            .to_string(),
                                    ),
                                );
                            } else {
                                self.restore_game_if_closing(console, previous_game);
                            }
                            Err(OrchestratorError::Runtime(err))
                        }
                    }
                }
            }
            Err(err) => {
                let exists = self.container_exists_for_reconcile(console);
                if exists == Some(false) {
                    self.detach_prefix_launch_for_console(console);
                    let start_ticket = switch_ticket.confirm_old_stopped()?;
                    start_ticket.confirm_failure()?;
                    self.remove_snapshot(console);
                    self.lock_state().running.remove(&console);
                    self.clear_game_on_console_end(console);
                } else {
                    drop(switch_ticket);
                    self.restore_game_if_closing(console, previous_game);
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
        let previous_game = self.begin_closing_game(console);
        self.notify_state_observer();
        let Some(entry) = running_entry else {
            drop(ticket);
            self.restore_game_if_closing(console, previous_game);
            return Err(OrchestratorError::ConsoleNotRunning { console });
        };
        match self.runtime().exec_stop_default(console, &entry.instance) {
            Ok(()) => {
                self.detach_prefix_launch_for_console(console);
                ticket.confirm_success()?;
                self.remove_snapshot(console);
                self.clear_game(console, GameEndReason::Closed, None);
                Ok(())
            }
            Err(err) => {
                let exists = self.container_exists_for_reconcile(console);
                if exists == Some(false) {
                    self.detach_prefix_launch_for_console(console);
                    ticket.confirm_success()?;
                    self.remove_snapshot(console);
                    self.lock_state().running.remove(&console);
                    self.clear_game(console, GameEndReason::Closed, None);
                    Ok(())
                } else {
                    drop(ticket);
                    self.restore_game_if_closing(console, previous_game);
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
    ) -> Result<LaunchOutcome, OrchestratorError> {
        self.launch_inner(console, source, id, false)
    }

    fn mounted_game_metadata_path(&self, console: u32, game_id: &str) -> PathBuf {
        self.data_dir()
            .join("consoles")
            .join(console.to_string())
            .join("local-games-meta")
            .join(game_id)
    }

    fn mounted_game_definition_matches(
        &self,
        console: u32,
        game: &crate::config::LocalGame,
    ) -> bool {
        let path = self.mounted_game_metadata_path(console, &game.id);
        let config = self.config_snapshot();
        crate::local_game::local_game_metadata_matches(&path, &config, game)
    }

    fn mounted_game_ready_launch_check(
        &self,
        console: u32,
        game: &crate::config::LocalGame,
    ) -> Result<(), String> {
        let path = self.mounted_game_metadata_path(console, &game.id);
        let config = self.config_snapshot();
        crate::local_game::local_game_ready_launch_check(&path, &config, game)
    }

    /// Mirror a test-bookkeeping update (state, reason, marker/definition) into
    /// the in-memory config snapshot without treating it as a configuration
    /// change or touching the runtime.
    pub fn apply_local_game_bookkeeping(&self, updated: &crate::config::LocalGame) -> bool {
        let mut config = self
            .config
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(game) = config.games.iter_mut().find(|game| game.id == updated.id) else {
            return false;
        };
        game.state = updated.state;
        game.reason = updated.reason.clone();
        game.test_launched = updated.test_launched;
        game.test_definition = updated.test_definition.clone();
        true
    }

    /// Precheck every condition for an admin test launch before changing the
    /// console's profile or game: the game must be pending/available/mounted
    /// with the current definition, no game may be open, and the requested
    /// profile must be free (or already active on this console). Returns true
    /// when an idle console needs a pick for `profile`.
    pub fn prepare_test_launch(
        &self,
        console: u32,
        id: &str,
        profile: &str,
    ) -> Result<bool, OrchestratorError> {
        let _op = self
            .rebuild_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.begin_operation()?;
        let config = self.config_snapshot();
        let Some(game) = config.games.iter().find(|game| game.id == id) else {
            return Err(OrchestratorError::GameNotFound {
                source: "local".to_string(),
                id: id.to_string(),
            });
        };
        if game.state != crate::config::LocalGameState::Pending {
            return Err(OrchestratorError::GameNotPending { id: id.to_string() });
        }
        let status = crate::local_game::local_game_status(&config, game);
        if status.state == "unavailable" {
            return Err(OrchestratorError::GameNotReady {
                console,
                game: id.to_string(),
                state: "unavailable".to_string(),
                reason: status.reason,
            });
        }
        let lock = self.console_lock(console);
        let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = self
            .resolve_running_entry(console)?
            .ok_or(OrchestratorError::ConsoleNotRunning { console })?;
        self.ensure_contract_compatible(console, &entry)?;
        if let Some(open) = self.game_for(console) {
            let same_test_game =
                open.source == "local" && open.id == id && open.state != GameState::Closing;
            if !same_test_game {
                let mut labelled = open;
                if labelled.name.is_none() {
                    labelled.name = self.lookup_game_name(&labelled.source, &labelled.id);
                }
                return Err(OrchestratorError::GameRunning {
                    console,
                    game: labelled.label(),
                });
            }
        }
        if !entry.mounted_games.contains(id) || !self.mounted_game_definition_matches(console, game)
        {
            return Err(OrchestratorError::GameNotAvailable {
                console,
                game: id.to_string(),
            });
        }
        self.check_profile_mounted_and_home(console, profile, &entry)?;
        let snapshot = self.registry.snapshot();
        let session = snapshot
            .sessions
            .iter()
            .find(|session| session.console == console)
            .map(|session| session.state.clone())
            .unwrap_or(crate::registry::SessionState::Idle);
        let active_same = match &session {
            crate::registry::SessionState::Active(held) => {
                if held.profile != profile {
                    return Err(OrchestratorError::TestProfileInUse {
                        console,
                        current: held.profile.clone(),
                        requested: profile.to_string(),
                    });
                }
                true
            }
            crate::registry::SessionState::Idle => false,
            _ => return Err(OrchestratorError::ConsoleHasSession { console }),
        };
        let Some(profile_snapshot) = snapshot
            .profiles
            .iter()
            .find(|entry| entry.profile == profile)
        else {
            return Err(crate::registry::RegistryError::UnknownProfile {
                profile: profile.to_string(),
            }
            .into());
        };
        match &profile_snapshot.state {
            crate::registry::ProfileState::Free => {}
            crate::registry::ProfileState::InUse { console: holder }
                if *holder == console && active_same => {}
            crate::registry::ProfileState::InUse { console: holder } => {
                return Err(crate::registry::RegistryError::ProfileInUse {
                    profile: profile.to_string(),
                    console: *holder,
                }
                .into())
            }
            crate::registry::ProfileState::Unknown { console: holder } => {
                return Err(crate::registry::RegistryError::ProfileMayBeInUse {
                    profile: profile.to_string(),
                    console: *holder,
                }
                .into())
            }
            crate::registry::ProfileState::Conflict { consoles } => {
                return Err(crate::registry::RegistryError::ProfileInUse {
                    profile: profile.to_string(),
                    console: consoles.first().copied().unwrap_or(console),
                }
                .into())
            }
            crate::registry::ProfileState::Importing => {
                return Err(crate::registry::RegistryError::ProfileImporting {
                    profile: profile.to_string(),
                }
                .into())
            }
        }
        Ok(!active_same)
    }

    /// Admin-only test launch for a pending local game. It uses the same
    /// launch path as a normal launch, allowing the pending game to open
    /// even though slots cannot list or launch it.
    pub fn launch_for_test(
        &self,
        console: u32,
        id: &str,
    ) -> Result<LaunchOutcome, OrchestratorError> {
        self.launch_inner(console, GameSource::Local, id, true)
    }

    fn launch_inner(
        &self,
        console: u32,
        source: GameSource,
        id: &str,
        test_launch: bool,
    ) -> Result<LaunchOutcome, OrchestratorError> {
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
        let source_name = source.name().to_string();
        if source == GameSource::Local && !test_launch {
            let config = self.config_snapshot();
            if let Some(configured) = config.games.iter().find(|game| game.id == id) {
                let status = crate::local_game::local_game_status(&config, configured);
                if status.state != "ready" {
                    return Err(OrchestratorError::GameNotReady {
                        console,
                        game: id.to_string(),
                        state: status.state.to_string(),
                        reason: status.reason,
                    });
                }
            }
        }
        let snapshot = self.registry.snapshot();
        let active_profile = snapshot
            .sessions
            .iter()
            .find(|session| session.console == console)
            .and_then(|session| match &session.state {
                SessionState::Active(held) => Some(held.profile.clone()),
                _ => None,
            });
        let Some(active_profile) = active_profile else {
            return Err(OrchestratorError::LaunchRequiresActive { console });
        };
        let mut prefix_candidate: Option<(PathBuf, PathBuf)> = None;
        if source == GameSource::Local {
            let config = self.config_snapshot();
            let Some(configured) = config.games.iter().find(|game| game.id == id) else {
                return Err(OrchestratorError::GameNotFound {
                    source: source_name,
                    id: id.to_string(),
                });
            };
            let status = crate::local_game::local_game_status(&config, configured);
            if test_launch {
                if configured.state != crate::config::LocalGameState::Pending {
                    return Err(OrchestratorError::GameNotPending { id: id.to_string() });
                }
                if status.state == "unavailable" {
                    return Err(OrchestratorError::GameNotReady {
                        console,
                        game: id.to_string(),
                        state: "unavailable".to_string(),
                        reason: status.reason,
                    });
                }
            } else if status.state != "ready" {
                return Err(OrchestratorError::GameNotReady {
                    console,
                    game: id.to_string(),
                    state: status.state.to_string(),
                    reason: status.reason,
                });
            }
            let mounted = {
                let state = self.lock_state();
                state
                    .running
                    .get(&console)
                    .is_some_and(|entry| entry.mounted_games.contains(id))
            };
            if !mounted {
                return Err(OrchestratorError::GameNotAvailable {
                    console,
                    game: id.to_string(),
                });
            }
            let definition_check = if test_launch {
                if self.mounted_game_definition_matches(console, configured) {
                    Ok(())
                } else {
                    Err(
                        "the mounted local game definition does not match the current definition"
                            .to_string(),
                    )
                }
            } else {
                self.mounted_game_ready_launch_check(console, configured)
            };
            if let Err(reason) = definition_check {
                return Err(OrchestratorError::GameNotAvailableWithReason {
                    console,
                    game: id.to_string(),
                    reason,
                });
            }
            if let Ok(library) = config.steamapps_path() {
                if let Some(info) =
                    crate::local_game::prefix_installed_game_info_for(&library, &configured.dir)
                        .map_err(|reason| {
                            OrchestratorError::Saves(SavesError::InvalidPath(reason))
                        })?
                {
                    prefix_candidate = Some((info.prefix_dir, info.relative_dir));
                }
            }
        }
        let existing = self.game_for(console);
        if let Some(game) = &existing {
            let same_open =
                game.state != GameState::Closing && game.source == source_name && game.id == id;
            if !same_open {
                let mut labelled = game.clone();
                if labelled.name.is_none() {
                    labelled.name = self.lookup_game_name(&game.source, &game.id);
                }
                return Err(OrchestratorError::GameRunning {
                    console,
                    game: labelled.label(),
                });
            }
        }
        let mut prefix_seed: Option<(PathBuf, PathBuf)> = None;
        if let Some((pc_prefix, relative_dir)) = prefix_candidate {
            if existing
                .as_ref()
                .is_none_or(|game| game.state == GameState::Opening)
            {
                if let Some(pending) = self.lock_state().prefix_preps.get(&console).cloned() {
                    if pending.source == source
                        && pending.id == id
                        && pending.profile == active_profile
                    {
                        return Ok(LaunchOutcome::AlreadyPreparing);
                    }
                }
                let key = Self::seed_key(source, id, &active_profile);
                {
                    let mut state = self.lock_state();
                    loop {
                        if state.shutting_down {
                            return Err(OrchestratorError::ConfigReload(
                                "the daemon is shutting down".to_string(),
                            ));
                        }
                        match state.seeds.get(&key) {
                            Some(seed) if !seed.finishing => {
                                state = self
                                    .seed_changed
                                    .wait(state)
                                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                            }
                            _ => break,
                        }
                    }
                }
                let data_dir = self.data_dir();
                let dest = saves::local_prefix_path(&data_dir, &active_profile, id);
                let has_data =
                    saves::profile_prefix_has_data(&dest).map_err(OrchestratorError::Saves)?;
                if !has_data {
                    self.ensure_contract_compatible(console, &entry)?;
                    saves::precheck_prefix_seed(
                        &data_dir,
                        &active_profile,
                        id,
                        &pc_prefix,
                        &relative_dir,
                        None,
                    )?;
                    prefix_seed = Some((pc_prefix, relative_dir));
                }
            }
        }
        if let Some((pc_prefix, relative_dir)) = prefix_seed {
            let key = Self::seed_key(source, id, &active_profile);
            let cancel = Arc::new(AtomicBool::new(false));
            let token = {
                let mut state = self.lock_state();
                if state.shutting_down {
                    return Err(OrchestratorError::ConfigReload(
                        "the daemon is shutting down".to_string(),
                    ));
                }
                state.next_prefix_token += 1;
                let token = state.next_prefix_token;
                state.prefix_preps.insert(
                    console,
                    PendingPrefix {
                        token,
                        source,
                        id: id.to_string(),
                        profile: active_profile.clone(),
                    },
                );
                state.seeds.insert(
                    key,
                    SeedEntry {
                        token,
                        console,
                        cancel: cancel.clone(),
                        finishing: false,
                    },
                );
                token
            };
            let name = existing
                .as_ref()
                .and_then(|game| game.name.clone())
                .or_else(|| self.lookup_game_name(&source_name, id));
            self.set_game(
                console,
                GameRecord {
                    source: source_name.clone(),
                    id: id.to_string(),
                    name,
                    state: GameState::Opening,
                    attention: false,
                    stage: Some(GameStage::PreparingPrefix),
                    progress: None,
                    close_requested: false,
                    reached_running: false,
                },
            );
            return Ok(LaunchOutcome::Preparing(PrefixSeedJob {
                console,
                source,
                id: id.to_string(),
                profile: active_profile,
                token,
                data_dir: self.data_dir(),
                pc_prefix,
                relative_dir,
                cancel,
            }));
        }
        let started_new = existing.is_none();
        if started_new {
            let name = self.lookup_game_name(&source_name, id);
            self.set_game(
                console,
                GameRecord {
                    source: source_name.clone(),
                    id: id.to_string(),
                    name,
                    state: GameState::Opening,
                    attention: false,
                    stage: None,
                    progress: None,
                    close_requested: false,
                    reached_running: false,
                },
            );
        }
        let runtime = self.runtime();
        let launch = self.begin_launch_exec().map(|_inflight| {
            runtime.exec_launch(console, &entry.instance, source.container_arg(), id)
        });
        let result = match launch {
            Some(result) => result,
            None => {
                if started_new {
                    self.clear_game(
                        console,
                        GameEndReason::Failed,
                        Some("the daemon is shutting down".to_string()),
                    );
                }
                return Err(OrchestratorError::ConfigReload(
                    "the daemon is shutting down".to_string(),
                ));
            }
        };
        match result {
            Ok(()) => Ok(LaunchOutcome::Launched),
            Err(err) => {
                let exists = self.container_exists_for_reconcile(console);
                if exists == Some(false) {
                    let ticket = self.registry.begin_release(console)?;
                    self.notify_state_observer();
                    ticket.confirm_success()?;
                    self.remove_snapshot(console);
                    self.lock_state().running.remove(&console);
                }
                if started_new {
                    let still_opening = self.lock_state().games.get(&console).is_some_and(|game| {
                        game.source == source_name
                            && game.id == id
                            && game.state == GameState::Opening
                    });
                    if still_opening {
                        self.clear_game(
                            console,
                            GameEndReason::Failed,
                            Some("the source did not start the game".to_string()),
                        );
                    }
                }
                Err(OrchestratorError::Runtime(err))
            }
        }
    }

    /// Complete a deferred local-game launch after its profile prefix was
    /// built. If the console stopped, the profile changed or the game was
    /// closed meanwhile, nothing is launched.
    pub fn finish_prefix_launch(&self, job: &PrefixSeedJob) -> Result<(), OrchestratorError> {
        let _op = self
            .rebuild_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.begin_operation()?;
        let lock = self.console_lock(job.console);
        let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let pending = {
            let mut state = self.lock_state();
            match state.prefix_preps.get(&job.console) {
                Some(pending) if pending.token == job.token => {
                    state.prefix_preps.remove(&job.console)
                }
                _ => None,
            }
        };
        let Some(pending) = pending else {
            return Err(OrchestratorError::NoGame {
                console: job.console,
            });
        };
        if pending.source != job.source || pending.id != job.id || pending.profile != job.profile {
            return Err(OrchestratorError::NoGame {
                console: job.console,
            });
        }
        let entry = match self.resolve_running_entry(job.console) {
            Ok(Some(entry)) => entry,
            Ok(None) => {
                self.clear_still_opening(job, "the console stopped before the game could open");
                return Err(OrchestratorError::ConsoleNotRunning {
                    console: job.console,
                });
            }
            Err(err) => {
                self.clear_still_opening(job, "the console could not open the game");
                return Err(err);
            }
        };
        if let Err(err) = self.check_profile_mounted_and_home(job.console, &job.profile, &entry) {
            self.clear_still_opening(
                job,
                "the profile is no longer available for the game; restart the console",
            );
            return Err(err);
        }
        let current = self.game_for(job.console);
        let Some(current) = current.filter(|game| {
            game.source == job.source.name()
                && game.id == job.id
                && game.state == GameState::Opening
                && !game.close_requested
        }) else {
            return Err(OrchestratorError::NoGame {
                console: job.console,
            });
        };
        let mut next = current;
        next.stage = None;
        next.progress = None;
        self.set_game(job.console, next);
        let runtime = self.runtime();
        let launch = self.begin_launch_exec().map(|_inflight| {
            runtime.exec_launch(
                job.console,
                &entry.instance,
                job.source.container_arg(),
                &job.id,
            )
        });
        let result = match launch {
            Some(result) => result,
            None => {
                self.clear_still_opening(job, "the daemon is shutting down");
                return Err(OrchestratorError::ConfigReload(
                    "the daemon is shutting down".to_string(),
                ));
            }
        };
        match result {
            Ok(()) => Ok(()),
            Err(err) => {
                let exists = self.container_exists_for_reconcile(job.console);
                if exists == Some(false) {
                    let ticket = self.registry.begin_release(job.console)?;
                    self.notify_state_observer();
                    ticket.confirm_success()?;
                    self.remove_snapshot(job.console);
                    self.lock_state().running.remove(&job.console);
                }
                let still_opening = self
                    .lock_state()
                    .games
                    .get(&job.console)
                    .is_some_and(|game| {
                        game.source == job.source.name()
                            && game.id == job.id
                            && game.state == GameState::Opening
                    });
                if still_opening {
                    self.clear_game(
                        job.console,
                        GameEndReason::Failed,
                        Some("the source did not start the game".to_string()),
                    );
                }
                Err(OrchestratorError::Runtime(err))
            }
        }
    }

    fn clear_still_opening(&self, job: &PrefixSeedJob, message: &str) {
        let still_opening = self
            .lock_state()
            .games
            .get(&job.console)
            .is_some_and(|game| {
                game.source == job.source.name()
                    && game.id == job.id
                    && game.state == GameState::Opening
            });
        if still_opening {
            self.clear_game(
                job.console,
                GameEndReason::Failed,
                Some(message.to_string()),
            );
        }
    }

    /// Clear a deferred local-game launch whose prefix preparation failed.
    pub fn fail_prefix_launch(&self, job: &PrefixSeedJob, message: &str) {
        let _op = self
            .rebuild_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if self.begin_operation().is_err() {
            return;
        }
        let lock = self.console_lock(job.console);
        let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let pending = {
            let mut state = self.lock_state();
            match state.prefix_preps.get(&job.console) {
                Some(pending) if pending.token == job.token => {
                    state.prefix_preps.remove(&job.console)
                }
                _ => None,
            }
        };
        let Some(pending) = pending else {
            return;
        };
        if pending.source != job.source || pending.id != job.id || pending.profile != job.profile {
            return;
        }
        let still_opening = self
            .lock_state()
            .games
            .get(&job.console)
            .is_some_and(|game| {
                game.source == job.source.name()
                    && game.id == job.id
                    && game.state == GameState::Opening
            });
        if still_opening {
            self.clear_game(
                job.console,
                GameEndReason::Failed,
                Some(sanitize_failed_message(Some(message))),
            );
        }
    }

    /// Clear a deferred launch whose prefix copy was cancelled (close,
    /// release, switch or stop). Never touches a newer job or game state.
    pub fn abandon_prefix_launch(&self, job: &PrefixSeedJob) {
        let _op = self
            .rebuild_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if self.begin_operation().is_err() {
            return;
        }
        let lock = self.console_lock(job.console);
        let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let pending = {
            let mut state = self.lock_state();
            match state.prefix_preps.get(&job.console) {
                Some(pending) if pending.token == job.token => {
                    state.prefix_preps.remove(&job.console)
                }
                _ => None,
            }
        };
        let Some(pending) = pending else {
            return;
        };
        if pending.source != job.source || pending.id != job.id || pending.profile != job.profile {
            return;
        }
        let still_opening = self
            .lock_state()
            .games
            .get(&job.console)
            .is_some_and(|game| {
                game.source == job.source.name()
                    && game.id == job.id
                    && game.state == GameState::Opening
            });
        if still_opening {
            self.clear_game(
                job.console,
                GameEndReason::Failed,
                Some("the game prefix preparation was cancelled".to_string()),
            );
        }
    }

    pub fn apply_game_report(
        &self,
        console: u32,
        report: GameReport,
    ) -> Result<bool, OrchestratorError> {
        if self.lock_state().prefix_preps.contains_key(&console) {
            return Ok(false);
        }
        let current = self.lock_state().games.get(&console).cloned();
        let Some(current) = current else {
            return Ok(false);
        };
        if current.source != report.source || current.id != report.id {
            return Err(OrchestratorError::GameMismatch { console });
        }
        let mut next = current.clone();
        match report.state {
            ReportedGame::Opening => {
                next.attention = report.attention;
                if current.state == GameState::Opening {
                    if let Some(stage) = report.stage {
                        next.stage = Some(stage);
                        next.progress = report.progress;
                    }
                }
            }
            ReportedGame::Running => {
                next.reached_running = true;
                if current.state == GameState::Opening {
                    next.state = GameState::Running;
                    next.attention = report.attention;
                    next.stage = report.stage;
                    next.progress = report.progress;
                } else if current.state == GameState::Running {
                    next.attention = report.attention;
                    if let Some(stage) = report.stage {
                        next.stage = Some(stage);
                        next.progress = report.progress;
                    }
                } else {
                    next.attention = report.attention;
                }
            }
            ReportedGame::Closing => {
                if current.state != GameState::Closing {
                    next.state = GameState::Closing;
                    next.attention = report.attention;
                    next.stage = report.stage;
                    next.progress = report.progress;
                } else {
                    next.attention = report.attention;
                    if let Some(stage) = report.stage {
                        next.stage = Some(stage);
                        next.progress = report.progress;
                    }
                }
                if next.stage == Some(GameStage::ClosingGame) {
                    next.close_requested = true;
                }
            }
            ReportedGame::Ended { reason, message } => {
                let (end_reason, end_message) = if current.close_requested {
                    (GameEndReason::Closed, None)
                } else if matches!(reason, ReportedEndReason::Failed) {
                    (
                        GameEndReason::Failed,
                        Some(sanitize_failed_message(message.as_deref())),
                    )
                } else {
                    (GameEndReason::Exited, None)
                };
                return Ok(self.clear_game(console, end_reason, end_message));
            }
        }
        Ok(self.set_game(console, next))
    }

    pub fn close_game(&self, console: u32) -> Result<GameCloseReport, OrchestratorError> {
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
        let current = self
            .game_for(console)
            .ok_or(OrchestratorError::NoGame { console })?;
        let entry = self
            .resolve_running_entry(console)?
            .ok_or(OrchestratorError::ConsoleNotRunning { console })?;
        let pending_prefix = self.lock_state().prefix_preps.contains_key(&console);
        if pending_prefix {
            self.detach_prefix_launch_for_console(console);
            self.clear_game(console, GameEndReason::Closed, None);
            return Ok(GameCloseReport {
                source: current.source,
                id: current.id,
                outcome: "cancel_requested".to_string(),
                message: "the launch request was cancelled before the game started".to_string(),
            });
        }
        if current.state == GameState::Closing {
            // The client is already closing (usually because the game ended
            // by itself). Asking now is a player close too, but it must not
            // signal the source or game a second time: mark the request and
            // wait for the image's ended report. Because that report can be
            // lost, also consult the helper status once per interval and end
            // within a few seconds of the truth.
            const STATUS_POLL_INTERVAL: Duration = Duration::from_secs(1);
            const STATUS_POLL_TIMEOUT: Duration = Duration::from_secs(2);
            self.begin_closing_game(console);
            let timeout = self.runtime().config().close_game_command_timeout;
            let deadline = Instant::now() + timeout;
            let mut next_poll = Instant::now() + STATUS_POLL_INTERVAL;
            let mut state = self.lock_state();
            loop {
                let still_present = state
                    .games
                    .get(&console)
                    .is_some_and(|game| game.source == current.source && game.id == current.id);
                if !still_present {
                    break;
                }
                let now = Instant::now();
                let remaining = deadline.saturating_duration_since(now);
                if remaining.is_zero() {
                    drop(state);
                    return Err(OrchestratorError::Runtime(RuntimeError::Timeout {
                        command: format!("waiting for {} to finish closing", current.label()),
                        after: timeout,
                    }));
                }
                let wait_for = if now >= next_poll {
                    Duration::ZERO
                } else {
                    (next_poll - now).min(remaining)
                };
                let (guard, _) = self
                    .game_changed
                    .wait_timeout(state, wait_for)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                state = guard;
                let still_present = state
                    .games
                    .get(&console)
                    .is_some_and(|game| game.source == current.source && game.id == current.id);
                if !still_present {
                    break;
                }
                if Instant::now() >= next_poll && Instant::now() < deadline {
                    drop(state);
                    match self.runtime().status_with_timeout(
                        console,
                        &entry.instance,
                        STATUS_POLL_TIMEOUT,
                    ) {
                        Ok(status) if status.game_state_known => {
                            self.sync_game_from_helper(console, &status);
                        }
                        Ok(_) | Err(_) => {}
                    }
                    next_poll = Instant::now() + STATUS_POLL_INTERVAL;
                    state = self.lock_state();
                }
            }
            drop(state);
            return Ok(GameCloseReport {
                source: current.source,
                id: current.id,
                outcome: "closed".to_string(),
                message: "the game was closed".to_string(),
            });
        }
        let was_opening = current.state == GameState::Opening;
        let mut next = current.clone();
        next.state = GameState::Closing;
        next.stage = None;
        next.progress = None;
        next.close_requested = true;
        self.set_game(console, next);
        match self.runtime().exec_close_game(
            console,
            &entry.instance,
            DEFAULT_CLOSE_GAME_TIMEOUT_SECS,
        ) {
            Ok(stdout) => {
                let (outcome, message) = parse_outcome(&stdout, was_opening);
                let still_present = self
                    .game_for(console)
                    .is_some_and(|game| game.source == current.source && game.id == current.id);
                if still_present {
                    self.clear_game(console, GameEndReason::Closed, None);
                }
                Ok(GameCloseReport {
                    source: current.source,
                    id: current.id,
                    outcome,
                    message,
                })
            }
            Err(err) => {
                let no_game_helper = matches!(
                    &err,
                    RuntimeError::Helper {
                        error: crate::runtime::HelperError::UsageOrState { message },
                        ..
                    } if message.to_ascii_lowercase().contains("no game")
                );
                let remaining = self.game_for(console);
                if no_game_helper || remaining.is_none() {
                    if let Some(game) = remaining {
                        let (reason, message) = match game.state {
                            GameState::Opening => (
                                GameEndReason::Failed,
                                Some("the source ended before the game started".to_string()),
                            ),
                            GameState::Closing => (GameEndReason::Closed, None),
                            GameState::Running => (GameEndReason::Exited, None),
                        };
                        self.clear_game(console, reason, message);
                    }
                    return Err(OrchestratorError::NoGame { console });
                }
                let still_closing = self.lock_state().games.get(&console).is_some_and(|game| {
                    game.source == current.source
                        && game.id == current.id
                        && game.state == GameState::Closing
                });
                if still_closing && current.state != GameState::Closing {
                    self.set_game(console, current);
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
                self.detach_prefix_launch_for_console(console);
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
                self.clear_game_on_console_end(console);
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
                self.detach_prefix_launch_for_console(console);
                if was_active {
                    let ticket = self.registry.begin_release(console)?;
                    self.notify_state_observer();
                    ticket.confirm_success()?;
                } else if was_unknown {
                    self.registry
                        .resolve_unknown(console, None, LibraryAccess::Play)?;
                }
                self.remove_snapshot(console);
                self.clear_game_on_console_end(console);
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
                            self.detach_prefix_launch_for_console(console);
                            self.registry
                                .resolve_unknown(console, None, LibraryAccess::Play)?;
                            self.remove_snapshot(console);
                            self.clear_game_on_console_end(console);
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
                                self.sync_game_from_helper(console, &status);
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
                        self.sync_game_from_helper(console, &status);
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
                        self.detach_prefix_launch_for_console(console);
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
                        self.clear_game_on_console_end(console);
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
        let mut games: BTreeMap<u32, GameRecord> = BTreeMap::new();

        for console in listed.consoles {
            match self.runtime().inspect(console) {
                Ok(None) => vanished.push(console),
                Err(_) => {
                    running.insert(console, RunningConsole::default());
                    unreadable.push(console);
                }
                Ok(Some(info)) => {
                    let parsed_profiles = info.mounted_profiles();
                    let parsed_games = info.mounted_games();
                    let labels_ok = info.console == Some(console)
                        && info.instance.is_some()
                        && parsed_profiles.is_some()
                        && parsed_games.is_some();
                    let instance = info.instance.clone().unwrap_or_default();
                    let mounted_profiles = parsed_profiles.clone().unwrap_or_default();
                    let mounted_games = parsed_games.clone().unwrap_or_default();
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
                        if parsed_games.is_none() {
                            detail.push_str("games label invalid; ");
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
                                mounted_games: mounted_games.into_iter().collect(),
                                contract_compatible: info.contract_compatible(),
                                lifecycle: info.lifecycle,
                                sunshine_ready: false,
                                pending: false,
                                conflict: Some(detail),
                                epoch: 0,
                            },
                        );
                        unreadable.push(console);
                        continue;
                    }
                    let entry = RunningConsole {
                        instance: instance.clone(),
                        mounted_profiles: mounted_profiles.iter().cloned().collect(),
                        mounted_games: mounted_games.iter().cloned().collect(),
                        contract_compatible: info.contract_compatible(),
                        lifecycle: info.lifecycle,
                        sunshine_ready: false,
                        pending: false,
                        conflict: None,
                        epoch: 0,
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
                                        if let Some(game) = &status.game {
                                            if valid_game_source_token(&game.source)
                                                && valid_game_id_token(&game.id)
                                            {
                                                if let Some(state) = GameState::parse(&game.state) {
                                                    let (stage, progress) =
                                                        normalize_stage_and_progress(
                                                            game.stage.as_ref(),
                                                            game.progress.as_ref(),
                                                        );
                                                    games.insert(
                                                        console,
                                                        GameRecord {
                                                            source: game.source.clone(),
                                                            id: game.id.clone(),
                                                            name: None,
                                                            state,
                                                            attention: game.attention,
                                                            stage,
                                                            progress,
                                                            close_requested: stage
                                                                == Some(GameStage::ClosingGame),
                                                            reached_running: matches!(
                                                                state,
                                                                GameState::Running
                                                                    | GameState::Closing
                                                            ),
                                                        },
                                                    );
                                                }
                                            }
                                        }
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
            let mut next_epoch = state.next_epoch;
            for entry in running.values_mut() {
                next_epoch = next_epoch.wrapping_add(1);
                entry.epoch = next_epoch;
            }
            state.next_epoch = next_epoch;
            state.running = running;
            state.snapshots.clear();
            state.games = games;
            state.prefix_preps.clear();
            for seed in state.seeds.values() {
                seed.cancel.store(true, Ordering::SeqCst);
            }
            state.rebuilt = true;
        }
        self.seed_changed.notify_all();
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
        let mut state = self.lock_state();
        let previous = state.running.get(&console).cloned();
        let previous_ready = previous.as_ref().is_some_and(|entry| {
            entry.lifecycle == ContainerLifecycle::Running && entry.sunshine_ready
        });
        let preserve_epoch = previous.as_ref().is_some_and(|entry| {
            entry.epoch != 0
                && entry.instance == instance
                && entry.lifecycle == ContainerLifecycle::Running
                && info.lifecycle == ContainerLifecycle::Running
                && entry.conflict.is_none()
                && !entry.pending
        });
        let epoch = if preserve_epoch {
            previous.expect("previous entry").epoch
        } else {
            state.next_epoch = state.next_epoch.wrapping_add(1);
            state.next_epoch
        };
        let entry = RunningConsole {
            instance,
            mounted_profiles: info
                .mounted_profiles()
                .unwrap_or_default()
                .into_iter()
                .collect(),
            mounted_games: info
                .mounted_games()
                .unwrap_or_default()
                .into_iter()
                .collect(),
            contract_compatible: info.contract_compatible(),
            lifecycle: info.lifecycle,
            sunshine_ready: info.lifecycle == ContainerLifecycle::Running && previous_ready,
            pending: false,
            conflict: None,
            epoch,
        };
        state.running.insert(console, entry.clone());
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
        let exists = fs::metadata(&profile_config.home)
            .map(|meta| meta.is_dir())
            .unwrap_or(false);
        if !exists {
            return Err(OrchestratorError::ProfileHomeMissing {
                profile: profile.to_string(),
                path: profile_config.home.clone(),
            });
        }
        if !entry.mounted_profiles.contains(profile) {
            return Err(OrchestratorError::ProfileNotMounted {
                console,
                profile: profile.to_string(),
            });
        }
        let recorded = crate::runtime::read_mounted_profile_homes(
            &self.mounted_profiles_metadata_path(console),
            &entry.instance,
        );
        if let Some(recorded) = recorded {
            if let Some((_, old_home)) = recorded.iter().find(|(id, _)| id == profile) {
                if crate::config::resolved_home(old_home)
                    != crate::config::resolved_home(&profile_config.home)
                {
                    return Err(OrchestratorError::ProfileNotMounted {
                        console,
                        profile: profile.to_string(),
                    });
                }
            }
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

#[cfg(test)]
mod seed_lifecycle_tests {
    use super::*;
    use crate::config::{Config, Console, LibraryConfig, LocalGame, LocalGameState, Profile};
    use crate::console::PortProbe;
    use crate::runtime::RuntimeConfig;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::mpsc;
    use std::thread;

    struct FreeProbe;
    impl PortProbe for FreeProbe {
        fn first_busy_port(&self, _base: u16) -> Result<Option<u16>, OcdError> {
            Ok(None)
        }
    }

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new() -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "ocd-seed-{}-{}-{}",
                std::process::id(),
                nanos,
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    struct FakePodman {
        control: PathBuf,
        log: PathBuf,
        script: PathBuf,
    }

    impl FakePodman {
        fn new(root: &Path) -> Self {
            let dir = root.join("fake-podman");
            let control = dir.join("control");
            fs::create_dir_all(control.join("containers")).unwrap();
            let log = dir.join("argv.log");
            let script = dir.join("podman");
            let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests")
                .join("fixtures")
                .join("fake-podman.sh");
            std::os::unix::fs::symlink(fixture, &script).unwrap();
            Self {
                control,
                log,
                script,
            }
        }

        fn create_container(&self, name: &str, id: &str, labels: &[(&str, &str)]) {
            let dir = self.control.join("containers").join(name);
            let labels_dir = dir.join("labels");
            fs::create_dir_all(&labels_dir).unwrap();
            fs::write(dir.join("running"), "1\n").unwrap();
            fs::write(dir.join("id"), id).unwrap();
            for (key, value) in labels {
                fs::write(labels_dir.join(key), value).unwrap();
            }
        }

        fn has_launch_invocation(&self, id: &str) -> bool {
            let Ok(text) = fs::read_to_string(&self.log) else {
                return false;
            };
            let lines: Vec<&str> = text.lines().collect();
            lines
                .windows(3)
                .any(|window| window == ["launch", "local", id])
        }
    }

    struct Fixture {
        _root: TempDir,
        fake: FakePodman,
        orchestrator: Arc<Orchestrator>,
    }

    fn fixture() -> Fixture {
        let root = TempDir::new();
        let fake = FakePodman::new(&root.path);
        let home_a = root.path.join("profiles/a");
        fs::create_dir_all(&home_a).unwrap();
        let library = root.path.join("steamapps");
        let game_dir = library.join("compatdata/4321/pfx/drive_c/Program Files/LEGO Party");
        fs::create_dir_all(&game_dir).unwrap();
        fs::write(game_dir.join("LEGO Party.exe"), b"exe\n").unwrap();
        fs::write(game_dir.join("data.bin"), b"data\n").unwrap();
        let pc_prefix = library.join("compatdata/4321");
        fs::write(pc_prefix.join("pfx/system.reg"), b"registry\n").unwrap();
        let proton = library.join("common/Proton - Experimental");
        fs::create_dir_all(&proton).unwrap();
        fs::write(
            proton.join("toolmanifest.vdf"),
            "\"manifest\"\n{\n  \"version\" \"2\"\n  \"commandline\" \"/proton %verb%\"\n  \"require_tool_appid\" \"4183110\"\n}\n",
        )
        .unwrap();
        fs::write(proton.join("proton"), "#!/bin/sh\nexit 0\n").unwrap();
        let data_dir = root.path.join("data/open-console");
        fs::create_dir_all(&data_dir).unwrap();
        let game = LocalGame {
            id: "lego".to_string(),
            name: "LEGO Party".to_string(),
            dir: game_dir,
            exe: "LEGO Party.exe".to_string(),
            args: Vec::new(),
            proton: Some("Proton - Experimental".to_string()),
            runner: "proton".to_string(),
            no_conhost: false,
            state: LocalGameState::Ready,
            reason: None,
            test_launched: false,
            test_definition: None,
            detected_shortcut: None,
        };
        let config = Config {
            profiles: vec![Profile {
                id: "a".to_string(),
                name: "A".to_string(),
                home: home_a,
            }],
            consoles: vec![Console {
                index: 1,
                name: "TV".to_string(),
                port: 28989,
            }],
            games: vec![game.clone()],
            invalid_games: Vec::new(),
            library: LibraryConfig {
                steamapps: Some(library.clone()),
            },
            discovery: Default::default(),
        };
        let runtime_config = RuntimeConfig {
            podman: fake.script.clone(),
            image: "localhost/open-console:dev".to_string(),
            data_dir: data_dir.clone(),
            library_steamapps: library.clone(),
            local_games: vec![game],
            host_dev: root.path.join("hostdev"),
            uhid: None,
            gpu_device: Some(String::new()),
            group_file: root.path.join("group"),
            subgid_file: root.path.join("subgid"),
            passwd_file: root.path.join("passwd"),
            user: "tester".to_string(),
            user_home: root.path.join("home"),
            config_dir: root.path.join("config"),
            id_command: PathBuf::from("id"),
            instance_id: Some("inst-1".to_string()),
            lib32_binds: Some(Vec::new()),
            command_timeout: Duration::from_secs(2),
            close_game_command_timeout: Duration::from_secs(2),
            start_timeout: Duration::from_secs(2),
            poll_interval: Duration::from_millis(10),
            container_stop_timeout_secs: 10,
            container_gone_timeout: Duration::from_millis(100),
            logs_tail_lines: 20,
            container_name_prefix: "open-console-".to_string(),
            runtime_dir: root.path.join("runtime"),
            timezone: Some("UTC".to_string()),
        };
        let orchestrator = Arc::new(Orchestrator::new(
            config.clone(),
            PodmanRuntime::new(runtime_config, Box::new(FreeProbe)),
        ));
        orchestrator.registry.rebuild(vec![ObservedSession {
            console: 1,
            profile: "a".to_string(),
            access: LibraryAccess::Play,
        }]);
        {
            let mut state = orchestrator.lock_state();
            state.rebuilt = true;
            state.running.insert(
                1,
                RunningConsole {
                    instance: "inst-1".to_string(),
                    mounted_profiles: BTreeSet::from(["a".to_string()]),
                    mounted_games: BTreeSet::from(["lego".to_string()]),
                    contract_compatible: true,
                    lifecycle: ContainerLifecycle::Running,
                    sunshine_ready: true,
                    pending: false,
                    conflict: None,
                    epoch: 1,
                },
            );
        }
        fake.create_container(
            "open-console-1",
            "id-open-console-1",
            &[
                ("open-console.console", "1"),
                ("open-console.instance", "inst-1"),
                ("open-console.profiles", "a"),
                ("open-console.games", "lego"),
                (
                    "open-console.contract",
                    crate::runtime::CONTAINER_CONTRACT_VERSION,
                ),
            ],
        );
        Fixture {
            _root: root,
            fake,
            orchestrator,
        }
    }

    fn started_seed(fixture: &Fixture) -> PrefixSeedJob {
        match fixture
            .orchestrator
            .launch(1, GameSource::Local, "lego")
            .expect("launch prepares a prefix seed")
        {
            LaunchOutcome::Preparing(job) => job,
            other => panic!("expected a deferred prefix seed, got {other:?}"),
        }
    }

    #[test]
    fn rebuild_keeps_live_seed_tracked_cancelled_and_notifies_its_exit() {
        let fixture = fixture();
        let job = started_seed(&fixture);
        let key = Orchestrator::seed_key(job.source, &job.id, &job.profile);
        let orch_waiter = fixture.orchestrator.clone();
        let key_waiter = key.clone();
        let (started_tx, started_rx) = mpsc::channel();
        let (woke_tx, woke_rx) = mpsc::channel();
        let waiter = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(2);
            let mut state = orch_waiter.lock_state();
            started_tx.send(()).unwrap();
            while state.seeds.contains_key(&key_waiter) {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    woke_tx.send(false).unwrap();
                    return;
                }
                let (guard, _) = orch_waiter
                    .seed_changed
                    .wait_timeout(state, remaining)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                state = guard;
            }
            woke_tx.send(true).unwrap();
        });
        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        thread::sleep(Duration::from_millis(50));

        fixture.orchestrator.lock_state().rebuilt = false;
        fixture.orchestrator.rebuild().expect("rebuild");
        let still_tracked = fixture.orchestrator.any_seed_for_profile("a");
        let cancelled = job.cancel.load(Ordering::SeqCst);
        let import_refused = matches!(
            fixture.orchestrator.reserve_import_saves("a"),
            Err(SavesError::Registry(RegistryError::ProfileImporting { .. }))
        );

        fixture.orchestrator.finish_prefix_seed_copy(&job);
        let woke = woke_rx
            .recv_timeout(Duration::from_secs(1))
            .unwrap_or(false);
        waiter.join().unwrap();
        assert!(still_tracked, "rebuild dropped the live seed entry");
        assert!(cancelled, "rebuild did not cancel the live seed");
        assert!(
            import_refused,
            "a new import was admitted while the seed was still tracked"
        );
        assert!(woke, "worker exit did not wake a seed waiter");
        assert!(!fixture.orchestrator.any_seed_for_profile("a"));
    }

    #[test]
    fn shutdown_after_copy_finished_never_launches_the_deferred_game() {
        let fixture = fixture();
        let job = started_seed(&fixture);
        fixture.orchestrator.finish_prefix_seed_copy(&job);
        fixture.orchestrator.cancel_all_prefix_seeds_and_wait();
        let result = fixture.orchestrator.finish_prefix_launch(&job);
        assert!(
            result.is_err(),
            "deferred launch succeeded after shutdown: {result:?}"
        );
        assert!(
            !fixture.fake.has_launch_invocation("lego"),
            "launch was invoked after shutdown"
        );
    }
}
