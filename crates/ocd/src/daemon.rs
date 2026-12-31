//! `ocd serve`: Unix-socket HTTP/WebSocket daemon, event hub and background
//! rebuild/recheck loops.

use crate::api::ApiError;
use crate::config::{config_path_from_env, load_config, runtime_dir_from_env, Config};
use crate::details::DetailsService;
use crate::discovery::Discovery;
use crate::error::OcdError;
use crate::games::GamesCache;
use crate::library::LibraryWarning;
use crate::orchestrator::{GameChange, GameEndReason, GameRecord, Orchestrator};
use crate::providers::{default_registry, ProviderRegistry};
use crate::registry::{ProfileState, RegistrySnapshot, SessionState};
use crate::runtime::{PodmanRuntime, RuntimeConfig};
use crate::server_handlers::{build_admin_router, build_slot_router};
use axum::Router;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fs;
use std::future::Future;
use std::io;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, BufReader, ReadBuf};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, oneshot, watch, Notify, Semaphore};
use tokio::task::{JoinHandle, JoinSet};
use tower::ServiceExt;

pub const MAX_BODY_BYTES: usize = 64 * 1024;
pub const MAX_BLOCKING_THREADS: usize = 32;
pub const MAX_CONCURRENT_SLOT_REQUESTS: usize = 2;

/// Debug-only pause used by tests to kill a daemon between the atomic config
/// write and the in-memory apply. Compiled out of release builds.
pub(crate) fn maybe_pause_after_config_write() {
    #[cfg(debug_assertions)]
    {
        if let Some(marker) = crate::test_overrides::path("OCD_TEST_PAUSE_AFTER_CONFIG_WRITE") {
            let _ = fs::write(
                &marker, "written
",
            );
            let release = marker.with_extension("release");
            while !release.exists() {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

fn env_positive(name: &str, default: usize, minimum: usize) -> usize {
    crate::test_overrides::var(name)
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| *value >= minimum)
        .unwrap_or(default)
}

pub fn read_timeout() -> Duration {
    Duration::from_millis(env_positive("OCD_READ_TIMEOUT_MS", 5000, 20) as u64)
}

pub fn write_timeout() -> Duration {
    Duration::from_millis(env_positive("OCD_WRITE_TIMEOUT_MS", 5000, 20) as u64)
}

pub fn response_deadline() -> Duration {
    Duration::from_millis(env_positive("OCD_RESPONSE_DEADLINE_MS", 30_000, 20) as u64)
}

pub fn max_connections_per_socket() -> usize {
    env_positive("OCD_MAX_CONNECTIONS", 64, 1)
}

pub fn event_queue_capacity() -> usize {
    env_positive("OCD_EVENT_QUEUE_CAPACITY", 16, 1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpKind {
    AdminLifecycle,
    User,
    Background,
}

/// Request priority for an operation on one console.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestPriority {
    AdminLifecycle,
    User,
}

struct GateEntry {
    id: u64,
    kind: OpKind,
    tx: oneshot::Sender<()>,
}

#[derive(Default)]
struct ConsoleGate {
    active: Option<(OpKind, u64)>,
    pending_high: VecDeque<GateEntry>,
    pending_user: Option<GateEntry>,
    next_id: u64,
}

impl ConsoleGate {
    fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn is_empty(&self) -> bool {
        self.active.is_none() && self.pending_high.is_empty() && self.pending_user.is_none()
    }

    fn advance(&mut self) {
        if self.active.is_some() {
            return;
        }
        if let Some(entry) = self.pending_high.pop_front() {
            self.active = Some((entry.kind, entry.id));
            let _ = entry.tx.send(());
        } else if let Some(entry) = self.pending_user.take() {
            self.active = Some((entry.kind, entry.id));
            let _ = entry.tx.send(());
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventScope {
    Admin,
    Slot(u32),
}

struct Subscriber {
    scope: EventScope,
    tx: mpsc::Sender<String>,
    cancel: watch::Sender<bool>,
}

struct EventInner {
    next_seq: u64,
    subscribers: BTreeMap<u64, Subscriber>,
    next_id: u64,
    last_state: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TestAttemptPhase {
    Starting,
    Launched,
}

#[derive(Debug, Clone)]
pub(crate) struct TestAttempt {
    pub id: u64,
    pub definition: String,
    pub phase: TestAttemptPhase,
    pub console: Option<u32>,
}

#[derive(Debug, Clone)]
struct TestCancellation {
    message: String,
    finalized: bool,
}

#[derive(Default)]
pub(crate) struct TestAttemptRegistry {
    next_id: u64,
    attempts: HashMap<String, TestAttempt>,
    cancellations: HashMap<u64, TestCancellation>,
}

impl TestAttemptRegistry {
    pub(crate) fn get(&self, id: &str) -> Option<&TestAttempt> {
        self.attempts.get(id)
    }

    pub(crate) fn begin(&mut self, id: &str, definition: String, console: u32) -> Result<u64, ()> {
        if self.attempts.contains_key(id) {
            return Err(());
        }
        self.next_id += 1;
        let attempt_id = self.next_id;
        self.attempts.insert(
            id.to_string(),
            TestAttempt {
                id: attempt_id,
                definition,
                phase: TestAttemptPhase::Starting,
                console: Some(console),
            },
        );
        Ok(attempt_id)
    }

    pub(crate) fn insert_launched(&mut self, id: &str, definition: String) -> u64 {
        self.next_id += 1;
        let attempt_id = self.next_id;
        self.attempts.insert(
            id.to_string(),
            TestAttempt {
                id: attempt_id,
                definition,
                phase: TestAttemptPhase::Launched,
                console: None,
            },
        );
        attempt_id
    }

    pub(crate) fn cancel_starting_for_console(&mut self, console: u32, reason: &str) -> Vec<u64> {
        let doomed: Vec<(String, u64)> = self
            .attempts
            .iter()
            .filter(|(_, attempt)| {
                attempt.phase == TestAttemptPhase::Starting && attempt.console == Some(console)
            })
            .map(|(id, attempt)| (id.clone(), attempt.id))
            .collect();
        for (id, attempt_id) in &doomed {
            self.attempts.remove(id);
            self.cancellations.insert(
                *attempt_id,
                TestCancellation {
                    message: reason.to_string(),
                    finalized: false,
                },
            );
        }
        doomed
            .into_iter()
            .map(|(_, attempt_id)| attempt_id)
            .collect()
    }

    fn finalize_cancellations(&mut self, attempt_ids: &[u64], message: &str) {
        for attempt_id in attempt_ids {
            if let Some(cancellation) = self.cancellations.get_mut(attempt_id) {
                cancellation.message = message.to_string();
                cancellation.finalized = true;
            }
        }
    }

    pub(crate) fn discard_cancellation(&mut self, attempt_id: u64) {
        self.cancellations.remove(&attempt_id);
    }

    pub(crate) fn promote(&mut self, id: &str, attempt_id: u64, definition: &str) -> bool {
        let Some(attempt) = self.attempts.get_mut(id) else {
            return false;
        };
        if attempt.id != attempt_id
            || attempt.phase != TestAttemptPhase::Starting
            || attempt.definition != definition
        {
            return false;
        }
        attempt.phase = TestAttemptPhase::Launched;
        true
    }

    pub(crate) fn remove(&mut self, id: &str, attempt_id: Option<u64>) -> Option<TestAttempt> {
        match self.attempts.get(id) {
            Some(attempt) if attempt_id.is_none() || attempt_id == Some(attempt.id) => {
                self.attempts.remove(id)
            }
            _ => None,
        }
    }

    pub(crate) fn clear(&mut self) {
        self.attempts.clear();
        self.cancellations.clear();
    }

    fn keep_matching_config(&mut self, config: &crate::config::Config) {
        let ids: Vec<String> = self.attempts.keys().cloned().collect();
        for id in ids {
            let keep = match self.attempts.get(&id) {
                Some(attempt) => config
                    .games
                    .iter()
                    .find(|game| {
                        game.id == id && game.state == crate::config::LocalGameState::Pending
                    })
                    .is_some_and(|game| {
                        let current =
                            crate::local_game::local_game_definition_fingerprint(config, game);
                        match attempt.phase {
                            TestAttemptPhase::Starting => attempt.definition == current,
                            TestAttemptPhase::Launched => {
                                game.test_launched
                                    && game.test_definition.as_deref() == Some(current.as_str())
                                    && attempt.definition == current
                            }
                        }
                    }),
                None => false,
            };
            if !keep {
                self.attempts.remove(&id);
            }
        }
    }
}

pub struct DaemonState {
    pub orchestrator: Arc<Orchestrator>,
    pub runtime_dir: PathBuf,
    pub config_path: PathBuf,
    pub recheck_interval: Duration,
    ready: AtomicBool,
    rebuild_error: Mutex<Option<String>>,
    events: Mutex<EventInner>,
    listeners: tokio::sync::Mutex<HashMap<u32, JoinHandle<()>>>,
    pub reload_lock: tokio::sync::Mutex<()>,
    last_warnings: Mutex<Option<String>>,
    console_ops: Mutex<HashMap<u32, ConsoleGate>>,
    pub games_cache: Arc<GamesCache>,
    pub registry: Arc<ProviderRegistry>,
    pub details: Arc<DetailsService>,
    pub discovery: Arc<Discovery>,
    slot_request_limits: Vec<Arc<Semaphore>>,
    library_check_inflight: AtomicBool,
    recheck_wake: Notify,
    pub shutdown: watch::Receiver<bool>,
    pub test_launch_lock: Arc<tokio::sync::Mutex<()>>,
    pub(crate) test_attempts: Mutex<TestAttemptRegistry>,
    test_attempt_changed: Condvar,
}

pub struct ConsoleOpGuard {
    daemon: Arc<DaemonState>,
    console: u32,
    kind: OpKind,
    id: u64,
}

impl Drop for ConsoleOpGuard {
    fn drop(&mut self) {
        self.daemon
            .finish_console_op(self.console, self.kind, self.id);
    }
}

struct PendingWaiter {
    daemon: Arc<DaemonState>,
    console: u32,
    kind: OpKind,
    id: u64,
    armed: bool,
}

impl Drop for PendingWaiter {
    fn drop(&mut self) {
        if self.armed {
            self.daemon
                .cancel_console_waiter(self.console, self.kind, self.id);
        }
    }
}

impl DaemonState {
    pub fn new(
        orchestrator: Arc<Orchestrator>,
        runtime_dir: PathBuf,
        config_path: PathBuf,
        recheck_interval: Duration,
        shutdown: watch::Receiver<bool>,
    ) -> Arc<Self> {
        let registry = default_registry();
        let details = DetailsService::new(registry.clone(), orchestrator.data_dir());
        Arc::new(Self {
            orchestrator,
            runtime_dir,
            config_path,
            recheck_interval,
            ready: AtomicBool::new(false),
            rebuild_error: Mutex::new(None),
            events: Mutex::new(EventInner {
                next_seq: 0,
                subscribers: BTreeMap::new(),
                next_id: 1,
                last_state: None,
            }),
            listeners: tokio::sync::Mutex::new(HashMap::new()),
            reload_lock: tokio::sync::Mutex::new(()),
            last_warnings: Mutex::new(None),
            console_ops: Mutex::new(HashMap::new()),
            games_cache: GamesCache::new(registry.clone()),
            registry,
            details,
            discovery: Arc::new(Discovery::new()),
            slot_request_limits: (0..=crate::console::MAX_CONSOLE_INDEX)
                .map(|_| Arc::new(Semaphore::new(MAX_CONCURRENT_SLOT_REQUESTS)))
                .collect(),
            library_check_inflight: AtomicBool::new(false),
            recheck_wake: Notify::new(),
            shutdown,
            test_launch_lock: Arc::new(tokio::sync::Mutex::new(())),
            test_attempts: Mutex::new(TestAttemptRegistry::default()),
            test_attempt_changed: Condvar::new(),
        })
    }

    pub fn ready(&self) -> bool {
        self.ready.load(Ordering::Acquire)
    }

    /// Drop attempts whose pending game was removed, replaced or whose
    /// definition no longer matches the persisted config. Takes the attempt
    /// lock first, then reads the config snapshot, matching the order used by
    /// bookkeeping writes.
    pub(crate) fn sync_test_attempts_with_config(&self) {
        let mut attempts = self
            .test_attempts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let config = self.orchestrator.config_snapshot();
        attempts.keep_matching_config(&config);
    }

    pub(crate) fn cancel_starting_test_attempts_for_console(
        &self,
        console: u32,
        reason: &str,
    ) -> Vec<u64> {
        let mut attempts = self
            .test_attempts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        attempts.cancel_starting_for_console(console, reason)
    }

    pub(crate) fn finalize_test_attempt_cancellations(&self, attempt_ids: &[u64], message: &str) {
        if attempt_ids.is_empty() {
            return;
        }
        let mut attempts = self
            .test_attempts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        attempts.finalize_cancellations(attempt_ids, message);
        self.test_attempt_changed.notify_all();
    }

    pub(crate) fn discard_test_attempt_cancellation(&self, attempt_id: u64) {
        self.test_attempts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .discard_cancellation(attempt_id);
    }

    pub(crate) fn wait_test_attempt_cancellation(&self, attempt_id: u64) -> String {
        let mut attempts = self
            .test_attempts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        loop {
            let Some(cancellation) = attempts.cancellations.get(&attempt_id) else {
                return "the test launch ended before it could be recorded".to_string();
            };
            if cancellation.finalized {
                let message = cancellation.message.clone();
                attempts.cancellations.remove(&attempt_id);
                return message;
            }
            let (guard, wait) = self
                .test_attempt_changed
                .wait_timeout(attempts, Duration::from_secs(125))
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            attempts = guard;
            if wait.timed_out() {
                return attempts
                    .cancellations
                    .remove(&attempt_id)
                    .map(|cancellation| cancellation.message)
                    .unwrap_or_else(|| {
                        "the test launch ended before it could be recorded".to_string()
                    });
            }
        }
    }

    pub fn rebuild_error(&self) -> Option<String> {
        self.rebuild_error
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn mark_ready(&self, result: Result<(), String>) {
        match result {
            Ok(()) => {
                self.rebuild_error
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .take();
                self.ready.store(true, Ordering::Release);
            }
            Err(err) => {
                *self
                    .rebuild_error
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(err);
                self.ready.store(false, Ordering::Release);
            }
        }
        self.publish_state();
    }

    pub fn status_json(&self) -> Value {
        let error = self.rebuild_error();
        json!({
            "ready": self.ready(),
            "rebuild_error": error,
            "version": env!("CARGO_PKG_VERSION"),
            "recheck_interval_ms": self.recheck_interval.as_millis() as u64,
            "discovery": self.discovery.status_json(),
        })
    }

    fn profiles_values(
        &self,
        config: &Config,
        snapshot: &RegistrySnapshot,
        slot: bool,
    ) -> Vec<Value> {
        config
            .profiles
            .iter()
            .map(|profile| {
                let state = snapshot
                    .profiles
                    .iter()
                    .find(|entry| entry.profile == profile.id)
                    .map(|entry| entry.state.clone())
                    .unwrap_or(ProfileState::Free);
                profile_json(config, profile, state, slot)
            })
            .collect()
    }

    fn consoles_values(
        &self,
        config: &Config,
        snapshot: &RegistrySnapshot,
        running: &[u32],
    ) -> Vec<Value> {
        let mut consoles: Vec<_> = config.consoles.clone();
        consoles.sort_by_key(|console| console.index);
        consoles
            .iter()
            .map(|console| {
                let state = session_state(snapshot, console.index);
                let game = self.orchestrator.game_for(console.index);
                let restart = self.orchestrator.restart_required(console.index);
                json!({
                    "index": console.index,
                    "name": console.name,
                    "port": console.port,
                    "running": running.contains(&console.index),
                    "session": session_json(&state, game.as_ref()),
                    "restart_required": {
                        "profiles": restart.profiles,
                        "games": restart.games,
                    },
                    "image_outdated": self.orchestrator.image_outdated(console.index),
                })
            })
            .collect()
    }

    pub fn profiles_json(&self, slot: bool) -> Value {
        let config = self.orchestrator.config_snapshot();
        let snapshot = self.orchestrator.snapshot();
        json!({ "profiles": self.profiles_values(&config, &snapshot, slot) })
    }

    pub fn consoles_json(&self) -> Value {
        let config = self.orchestrator.config_snapshot();
        let snapshot = self.orchestrator.snapshot();
        let running = self.orchestrator.running_consoles();
        json!({ "consoles": self.consoles_values(&config, &snapshot, &running) })
    }

    pub fn session_json_for(&self, console: u32) -> Value {
        let snapshot = self.orchestrator.snapshot();
        let game = self.orchestrator.game_for(console);
        json!({ "session": session_json(&session_state(&snapshot, console), game.as_ref()) })
    }

    pub fn snapshot_value(&self, scope: EventScope) -> Value {
        match scope {
            EventScope::Admin => {
                let config = self.orchestrator.config_snapshot();
                let snapshot = self.orchestrator.snapshot();
                let running = self.orchestrator.running_consoles();
                json!({
                    "ready": self.ready(),
                    "rebuild_error": self.rebuild_error(),
                    "profiles": self.profiles_values(&config, &snapshot, false),
                    "consoles": self.consoles_values(&config, &snapshot, &running),
                })
            }
            EventScope::Slot(console) => {
                let config = self.orchestrator.config_snapshot();
                let snapshot = self.orchestrator.snapshot();
                let console_name = console_name(&config, console);
                let game = self.orchestrator.game_for(console);
                json!({
                    "ready": self.ready(),
                    "console_name": console_name,
                    "profiles": self.profiles_values(&config, &snapshot, true),
                    "session": session_json(&session_state(&snapshot, console), game.as_ref()),
                })
            }
        }
    }

    pub fn publish_state(&self) {
        self.discovery.notify();
        let mut inner = self.event_lock();
        let admin_snapshot = self.snapshot_value(EventScope::Admin);
        let key = admin_snapshot.to_string();
        if inner.last_state.as_deref() == Some(key.as_str()) {
            return;
        }
        inner.last_state = Some(key);
        self.recheck_wake.notify_one();
        inner.next_seq += 1;
        let seq = inner.next_seq;
        let admin_payload =
            json!({"type": "state", "seq": seq, "snapshot": admin_snapshot}).to_string();
        let scopes: BTreeSet<u32> = inner
            .subscribers
            .values()
            .filter_map(|sub| match sub.scope {
                EventScope::Slot(console) => Some(console),
                EventScope::Admin => None,
            })
            .collect();
        let mut slot_payloads: HashMap<u32, String> = HashMap::new();
        for console in scopes {
            let snapshot = self.snapshot_value(EventScope::Slot(console));
            slot_payloads.insert(
                console,
                json!({"type": "state", "seq": seq, "snapshot": snapshot}).to_string(),
            );
        }
        let mut failed = Vec::new();
        for (&id, sub) in &inner.subscribers {
            let payload = match sub.scope {
                EventScope::Admin => &admin_payload,
                EventScope::Slot(console) => match slot_payloads.get(&console) {
                    Some(payload) => payload,
                    None => continue,
                },
            };
            if sub.tx.try_send(payload.clone()).is_err() {
                let _ = sub.cancel.send(true);
                failed.push(id);
            }
        }
        for id in failed {
            inner.subscribers.remove(&id);
        }
    }

    pub fn publish_library_warnings(&self, warnings: &[LibraryWarning]) {
        if warnings.is_empty() {
            return;
        }
        let key = warnings
            .iter()
            .map(|warning| format!("{warning:?}"))
            .collect::<Vec<_>>()
            .join("\n");
        {
            let mut last = self
                .last_warnings
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if last.as_deref() == Some(key.as_str()) {
                return;
            }
            *last = Some(key);
        }
        let mut inner = self.event_lock();
        let mut failed = Vec::new();
        for warning in warnings {
            let console = match warning {
                LibraryWarning::Changed(change) => change.console,
                LibraryWarning::Unreadable { console, .. } => *console,
            };
            inner.next_seq += 1;
            let seq = inner.next_seq;
            let admin_warning = warning_json(warning, false);
            let admin_payload = json!({
                "type": "library_warning",
                "seq": seq,
                "warning": admin_warning,
            })
            .to_string();
            let slot_payload = json!({
                "type": "library_warning",
                "seq": seq,
                "warning": warning_json(warning, true),
            })
            .to_string();
            for (&id, sub) in &inner.subscribers {
                let payload = match sub.scope {
                    EventScope::Admin => &admin_payload,
                    EventScope::Slot(own) if own == console => &slot_payload,
                    EventScope::Slot(_) => continue,
                };
                if sub.tx.try_send(payload.clone()).is_err() {
                    let _ = sub.cancel.send(true);
                    failed.push(id);
                }
            }
            for id in &failed {
                inner.subscribers.remove(id);
            }
            failed.clear();
        }
    }

    pub fn publish_game_event(&self, change: GameChange) {
        let mut inner = self.event_lock();
        inner.next_seq += 1;
        let seq = inner.next_seq;
        let (console, payload) = match change {
            GameChange::Changed { console, game } => {
                let mut object = json!({
                    "type": "game",
                    "seq": seq,
                    "console": console,
                    "source": game.source,
                    "id": game.id,
                    "state": game.state.as_str(),
                });
                if let Some(name) = game.name {
                    object["name"] = json!(name);
                }
                if game.attention {
                    object["attention"] = json!(true);
                }
                if let Some(stage) = game.stage {
                    object["stage"] = json!(stage.as_str());
                    if let Some(progress) = game.progress {
                        object["progress"] = json!(progress);
                    }
                }
                (console, object.to_string())
            }
            GameChange::Ended {
                console,
                source,
                id,
                name,
                reason,
                message,
                ..
            } => {
                let mut object = json!({
                    "type": "game_ended",
                    "seq": seq,
                    "console": console,
                    "source": source,
                    "id": id,
                    "reason": reason.as_str(),
                });
                if let Some(name) = name {
                    object["name"] = json!(name);
                }
                if let Some(message) = message {
                    object["message"] = json!(message);
                }
                (console, object.to_string())
            }
        };
        let mut failed = Vec::new();
        for (&id, sub) in &inner.subscribers {
            let deliver = match sub.scope {
                EventScope::Admin => true,
                EventScope::Slot(own) => own == console,
            };
            if !deliver {
                continue;
            }
            if sub.tx.try_send(payload.clone()).is_err() {
                let _ = sub.cancel.send(true);
                failed.push(id);
            }
        }
        for id in failed {
            inner.subscribers.remove(&id);
        }
    }

    pub fn publish_game_details(&self, source: &str, id: &str) {
        let mut inner = self.event_lock();
        inner.next_seq += 1;
        let seq = inner.next_seq;
        let payload = json!({
            "type": "game_details",
            "seq": seq,
            "source": source,
            "id": id,
        })
        .to_string();
        let mut failed = Vec::new();
        for (&id, sub) in &inner.subscribers {
            if sub.tx.try_send(payload.clone()).is_err() {
                let _ = sub.cancel.send(true);
                failed.push(id);
            }
        }
        for id in failed {
            inner.subscribers.remove(&id);
        }
    }

    pub fn publish_games_changed(&self, source: &str, id: &str) {
        let mut inner = self.event_lock();
        inner.next_seq += 1;
        let seq = inner.next_seq;
        let payload = json!({
            "type": "games_changed",
            "seq": seq,
            "source": source,
            "id": id,
        })
        .to_string();
        let mut failed = Vec::new();
        for (&sub_id, sub) in &inner.subscribers {
            if sub.tx.try_send(payload.clone()).is_err() {
                let _ = sub.cancel.send(true);
                failed.push(sub_id);
            }
        }
        for id in failed {
            inner.subscribers.remove(&id);
        }
    }

    pub fn subscribe_events(self: &Arc<Self>, scope: EventScope) -> EventSubscription {
        let mut inner = self.event_lock();
        let seq = inner.next_seq;
        let snapshot = self.snapshot_value(scope);
        let snapshot_text =
            json!({"type": "snapshot", "seq": seq, "snapshot": snapshot}).to_string();
        let (tx, rx) = mpsc::channel(event_queue_capacity());
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let id = inner.next_id;
        inner.next_id += 1;
        inner.subscribers.insert(
            id,
            Subscriber {
                scope,
                tx,
                cancel: cancel_tx,
            },
        );
        EventSubscription {
            id,
            snapshot: snapshot_text,
            rx,
            cancel: cancel_rx,
        }
    }

    pub fn remove_subscriber(&self, id: u64) {
        self.event_lock().subscribers.remove(&id);
    }

    fn event_lock(&self) -> MutexGuard<'_, EventInner> {
        self.events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn spawn_library_check(self: &Arc<Self>) {
        if self.library_check_inflight.swap(true, Ordering::AcqRel) {
            return;
        }
        let daemon = self.clone();
        let orchestrator = self.orchestrator.clone();
        tokio::spawn(async move {
            let warnings =
                tokio::task::spawn_blocking(move || orchestrator.check_library_changes())
                    .await
                    .unwrap_or_default();
            daemon.publish_library_warnings(&warnings);
            daemon
                .library_check_inflight
                .store(false, Ordering::Release);
        });
    }

    pub async fn sync_listeners(self: &Arc<Self>, config: &Config) -> Result<(), ApiError> {
        let wanted: BTreeSet<u32> = config.consoles.iter().map(|c| c.index).collect();
        let mut listeners = self.listeners.lock().await;
        let removed: Vec<u32> = listeners
            .keys()
            .copied()
            .filter(|index| !wanted.contains(index))
            .collect();
        for index in removed {
            if let Some(handle) = listeners.remove(&index) {
                handle.abort();
            }
            let path = slot_socket_path(&self.runtime_dir, index);
            let _ = fs::remove_file(path);
        }
        for index in wanted {
            if listeners.contains_key(&index) || *self.shutdown.borrow() {
                continue;
            }
            let handle =
                spawn_slot_listener(self.clone(), index, self.shutdown.clone()).map_err(|err| {
                    ApiError::new(
                        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                        "socket_error",
                        format!("cannot listen on slot socket for console {index}: {err}"),
                    )
                })?;
            listeners.insert(index, handle);
        }
        Ok(())
    }

    pub async fn abort_listeners(&self) {
        let mut listeners = self.listeners.lock().await;
        for (index, handle) in listeners.drain() {
            handle.abort();
            let _ = fs::remove_file(slot_socket_path(&self.runtime_dir, index));
        }
    }

    fn finish_console_op(&self, console: u32, kind: OpKind, id: u64) {
        let mut ops = self
            .console_ops
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut remove = false;
        if let Some(gate) = ops.get_mut(&console) {
            if gate.active == Some((kind, id)) {
                gate.active = None;
                gate.advance();
                remove = gate.is_empty();
            }
        }
        if remove {
            ops.remove(&console);
        }
    }

    fn cancel_console_waiter(&self, console: u32, kind: OpKind, id: u64) {
        let mut ops = self
            .console_ops
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut remove = false;
        if let Some(gate) = ops.get_mut(&console) {
            if gate.active == Some((kind, id)) {
                gate.active = None;
                gate.advance();
            } else if kind == OpKind::AdminLifecycle {
                gate.pending_high.retain(|entry| entry.id != id);
            } else if gate
                .pending_user
                .as_ref()
                .is_some_and(|entry| entry.id == id)
            {
                gate.pending_user = None;
            }
            remove = gate.is_empty();
        }
        if remove {
            ops.remove(&console);
        }
    }

    /// True while an admin-lifecycle or user operation is queued for this
    /// console; background rechecks abort before their next step.
    pub fn has_pending_priority_op(&self, console: u32) -> bool {
        let ops = self
            .console_ops
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        ops.get(&console)
            .is_some_and(|gate| !gate.pending_high.is_empty() || gate.pending_user.is_some())
    }

    async fn wait_for_grant(
        self: &Arc<Self>,
        console: u32,
        kind: OpKind,
        id: u64,
        rx: oneshot::Receiver<()>,
    ) -> Option<ConsoleOpGuard> {
        let mut waiter = PendingWaiter {
            daemon: Arc::clone(self),
            console,
            kind,
            id,
            armed: true,
        };
        if rx.await.is_err() {
            return None;
        }
        waiter.armed = false;
        Some(ConsoleOpGuard {
            daemon: Arc::clone(self),
            console,
            kind,
            id,
        })
    }

    /// Acquire the single operation slot for `console`.
    ///
    /// `AdminLifecycle` requests (admin start/stop/release) wait behind the
    /// one running operation, ahead of any pending slot request; while one is
    /// pending, new slot requests and rechecks see the console busy.
    /// `User` requests (slot operations, admin pick/launch) take an idle slot,
    /// wait only for an in-flight background recheck, and otherwise return
    /// `None` (409 console_busy). `Recheck` never waits.
    pub async fn acquire_console_op(
        self: &Arc<Self>,
        console: u32,
        priority: RequestPriority,
    ) -> Option<ConsoleOpGuard> {
        match priority {
            RequestPriority::AdminLifecycle => self.acquire_admin_lifecycle(console).await,
            RequestPriority::User => self.acquire_user(console).await,
        }
    }

    async fn acquire_admin_lifecycle(self: &Arc<Self>, console: u32) -> Option<ConsoleOpGuard> {
        let (id, rx) = {
            let mut ops = self
                .console_ops
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let gate = ops.entry(console).or_default();
            if gate.is_empty() {
                let id = gate.next_id();
                gate.active = Some((OpKind::AdminLifecycle, id));
                return Some(ConsoleOpGuard {
                    daemon: Arc::clone(self),
                    console,
                    kind: OpKind::AdminLifecycle,
                    id,
                });
            }
            // An admin lifecycle request skips ahead of a pending slot
            // request; the slot waiter gets console_busy.
            gate.pending_user = None;
            let id = gate.next_id();
            let (tx, rx) = oneshot::channel();
            gate.pending_high.push_back(GateEntry {
                id,
                kind: OpKind::AdminLifecycle,
                tx,
            });
            if gate.active.is_none() {
                gate.advance();
            }
            (id, rx)
        };
        self.wait_for_grant(console, OpKind::AdminLifecycle, id, rx)
            .await
    }

    async fn acquire_user(self: &Arc<Self>, console: u32) -> Option<ConsoleOpGuard> {
        let (id, rx) = {
            let mut ops = self
                .console_ops
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let gate = ops.entry(console).or_default();
            if gate.is_empty() {
                let id = gate.next_id();
                gate.active = Some((OpKind::User, id));
                return Some(ConsoleOpGuard {
                    daemon: Arc::clone(self),
                    console,
                    kind: OpKind::User,
                    id,
                });
            }
            let active_background = matches!(gate.active, Some((OpKind::Background, _)));
            if active_background && gate.pending_high.is_empty() && gate.pending_user.is_none() {
                let id = gate.next_id();
                let (tx, rx) = oneshot::channel();
                gate.pending_user = Some(GateEntry {
                    id,
                    kind: OpKind::User,
                    tx,
                });
                (id, rx)
            } else {
                return None;
            }
        };
        self.wait_for_grant(console, OpKind::User, id, rx).await
    }

    /// Take the operation slot for a background/recheck operation. Any
    /// active or pending operation makes it return `None`.
    pub fn slot_request_semaphore(&self, console: u32) -> Arc<Semaphore> {
        Arc::clone(&self.slot_request_limits[console as usize])
    }

    pub fn try_begin_background_op(self: &Arc<Self>, console: u32) -> Option<ConsoleOpGuard> {
        let mut ops = self
            .console_ops
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let gate = ops.entry(console).or_default();
        if !gate.is_empty() {
            return None;
        }
        let id = gate.next_id();
        gate.active = Some((OpKind::Background, id));
        Some(ConsoleOpGuard {
            daemon: Arc::clone(self),
            console,
            kind: OpKind::Background,
            id,
        })
    }
}

pub struct EventSubscription {
    pub id: u64,
    pub snapshot: String,
    pub rx: mpsc::Receiver<String>,
    pub cancel: watch::Receiver<bool>,
}

fn session_state(snapshot: &RegistrySnapshot, console: u32) -> SessionState {
    snapshot
        .sessions
        .iter()
        .find(|entry| entry.console == console)
        .map(|entry| entry.state.clone())
        .unwrap_or(SessionState::Idle)
}

pub fn session_state_name(state: &SessionState) -> &'static str {
    match state {
        SessionState::Idle => "idle",
        SessionState::Starting(_) => "starting",
        SessionState::Active(_) => "active",
        SessionState::Switching { .. } => "switching",
        SessionState::Stopping { .. } => "stopping",
        SessionState::StopFailed { .. } => "stop_failed",
        SessionState::StartFailed(_) => "start_failed",
        SessionState::Blocked { .. } => "blocked",
        SessionState::Unknown => "unknown",
    }
}

fn access_name(access: crate::registry::LibraryAccess) -> &'static str {
    match access {
        crate::registry::LibraryAccess::Play => "play",
        crate::registry::LibraryAccess::Update => "update",
    }
}

fn game_json(game: &GameRecord) -> Value {
    let mut object = json!({
        "source": game.source,
        "id": game.id,
        "state": game.state.as_str(),
    });
    if let Some(name) = &game.name {
        object["name"] = json!(name);
    }
    if game.attention {
        object["attention"] = json!(true);
    }
    if let Some(stage) = game.stage {
        object["stage"] = json!(stage.as_str());
        if let Some(progress) = game.progress {
            object["progress"] = json!(progress);
        }
    }
    object
}

pub fn session_json(state: &SessionState, game: Option<&GameRecord>) -> Value {
    let mut object = match state {
        SessionState::Idle => json!({"state": "idle"}),
        SessionState::Starting(held) => json!({
            "state": "starting", "profile": held.profile, "access": access_name(held.access)
        }),
        SessionState::Active(held) => json!({
            "state": "active", "profile": held.profile, "access": access_name(held.access)
        }),
        SessionState::StartFailed(held) => json!({
            "state": "start_failed", "profile": held.profile, "access": access_name(held.access)
        }),
        SessionState::Switching { old, new } => json!({
            "state": "switching", "profile": new.profile, "old_profile": old.profile,
            "access": access_name(new.access)
        }),
        SessionState::Stopping { held }
        | SessionState::StopFailed { held }
        | SessionState::Blocked { held } => json!({
            "state": session_state_name(state),
            "profiles": held.iter().map(|h| h.profile.clone()).collect::<Vec<_>>(),
        }),
        SessionState::Unknown => json!({"state": "unknown"}),
    };
    if let Some(game) = game {
        object["game"] = game_json(game);
    }
    object
}

pub fn console_name(config: &Config, console: u32) -> Option<String> {
    config
        .consoles
        .iter()
        .find(|entry| entry.index == console)
        .map(|entry| entry.name.clone())
}

fn profile_json(
    config: &Config,
    profile: &crate::config::Profile,
    state: ProfileState,
    slot: bool,
) -> Value {
    let mut obj = json!({"id": profile.id, "name": profile.name});
    match state {
        ProfileState::Free => {
            obj["state"] = json!("free");
        }
        ProfileState::InUse { console } => {
            let name =
                console_name(config, console).unwrap_or_else(|| format!("console {console}"));
            let message = format!("en uso en {name}");
            if slot {
                obj["state"] = json!("in_use");
                obj["console_name"] = json!(name);
                obj["message"] = json!(message);
            } else {
                obj["state"] = json!("in_use");
                obj["console"] = json!(console);
                obj["console_name"] = json!(name);
                obj["message"] = json!(message);
            }
        }
        ProfileState::Conflict { consoles } => {
            let names: Vec<String> = consoles
                .iter()
                .map(|console| {
                    console_name(config, *console).unwrap_or_else(|| format!("console {console}"))
                })
                .collect();
            obj["state"] = json!("conflict");
            obj["message"] = json!(format!("en uso en {}", names.join(", ")));
            if !slot {
                obj["consoles"] = json!(consoles);
                obj["console_names"] = json!(names);
            }
        }
        ProfileState::Unknown { console } => {
            obj["state"] = json!("unknown");
            obj["message"] = json!("estado desconocido");
            if !slot {
                obj["console"] = json!(console);
                obj["console_name"] =
                    json!(console_name(config, console)
                        .unwrap_or_else(|| format!("console {console}")));
            }
        }
        ProfileState::Importing => {
            obj["state"] = json!("in_use");
            obj["message"] = json!("importing saves");
        }
    }
    obj
}

fn warning_json(warning: &LibraryWarning, slot: bool) -> Value {
    match warning {
        LibraryWarning::Changed(change) => json!({
            "kind": "changed",
            "console": change.console,
            "appid": change.appid,
            "name": change.name,
            "old_build_id": change.old_build_id,
            "new_build_id": change.new_build_id,
            "old_state_flags": change.old_state_flags,
            "new_state_flags": change.new_state_flags,
            "message": change.to_string(),
        }),
        LibraryWarning::Unreadable {
            console,
            path,
            message,
        } => {
            if slot {
                json!({
                    "kind": "unreadable",
                    "console": console,
                    "message": "la biblioteca de Steam no está disponible",
                })
            } else {
                json!({
                    "kind": "unreadable",
                    "console": console,
                    "path": path.display().to_string(),
                    "message": message,
                })
            }
        }
    }
}

fn recheck_override() -> Option<Duration> {
    crate::test_overrides::var("OCD_RECHECK_INTERVAL_MS")
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|ms| *ms >= 10)
        .map(Duration::from_millis)
}

pub fn recheck_interval() -> Duration {
    recheck_override().unwrap_or(Duration::from_secs(30))
}

/// Background/automatic recheck inspect and status commands use their own
/// short timeout so they cannot hold a console for the normal command budget.
pub fn background_command_timeout() -> Duration {
    crate::test_overrides::var("OCD_BACKGROUND_TIMEOUT_MS")
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|ms| *ms >= 20)
        .map(Duration::from_millis)
        .unwrap_or(Duration::from_secs(5))
}

fn unknown_recheck_initial() -> Duration {
    recheck_override()
        .map(|override_interval| override_interval.min(Duration::from_secs(2)))
        .unwrap_or_else(|| Duration::from_secs(2))
}

fn events_backoff_initial() -> Duration {
    crate::test_overrides::var("OCD_EVENTS_BACKOFF_MS")
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|ms| *ms >= 10)
        .map(Duration::from_millis)
        .unwrap_or(Duration::from_millis(250))
}

fn rebuild_backoff() -> Duration {
    crate::test_overrides::var("OCD_REBUILD_BACKOFF_MS")
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|ms| *ms >= 10)
        .map(Duration::from_millis)
        .unwrap_or(Duration::from_millis(100))
}

pub fn slot_socket_path(runtime_dir: &Path, console: u32) -> PathBuf {
    runtime_dir
        .join("consoles")
        .join(console.to_string())
        .join("ocd.sock")
}

pub fn admin_socket_path(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join("ocd.sock")
}

fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    if !dir.exists() {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        builder.mode(0o700);
        builder.create(dir)?;
    }
    let metadata = fs::metadata(dir)?;
    if !metadata.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} is not a directory", dir.display()),
        ));
    }
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
}

fn prepare_socket_path(path: &Path) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        ensure_private_dir(parent)?;
    }
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    if !metadata.file_type().is_socket() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!(
                "socket path {} exists and is not a socket; refusing to replace it",
                path.display()
            ),
        ));
    }
    if metadata.uid() != crate::config::current_euid() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "socket path {} is not owned by the current user; refusing to replace it",
                path.display()
            ),
        ));
    }
    match std::os::unix::net::UnixStream::connect(path) {
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!(
                "socket path {} is in use by a live process; refusing to replace it",
                path.display()
            ),
        )),
        Err(err) if err.kind() == io::ErrorKind::ConnectionRefused => {
            fs::remove_file(path)?;
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(io::Error::new(
            err.kind(),
            format!("cannot check existing socket {}: {err}", path.display()),
        )),
    }
}

fn bind_socket(path: &Path) -> io::Result<UnixListener> {
    prepare_socket_path(path)?;
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

fn spawn_slot_listener(
    daemon: Arc<DaemonState>,
    console: u32,
    shutdown: watch::Receiver<bool>,
) -> io::Result<JoinHandle<()>> {
    let consoles_dir = daemon.runtime_dir.join("consoles");
    let console_dir = consoles_dir.join(console.to_string());
    ensure_private_dir(&daemon.runtime_dir)?;
    ensure_private_dir(&consoles_dir)?;
    ensure_private_dir(&console_dir)?;
    let path = console_dir.join("ocd.sock");
    let listener = bind_socket(&path)?;
    let router = build_slot_router(daemon, console);
    Ok(spawn_listener(listener, router, shutdown))
}

fn spawn_listener(
    listener: UnixListener,
    router: Router,
    shutdown: watch::Receiver<bool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut shutdown = shutdown;
        let semaphore = Arc::new(tokio::sync::Semaphore::new(max_connections_per_socket()));
        let mut tasks: JoinSet<()> = JoinSet::new();
        loop {
            tokio::select! {
                _ = shutdown.changed() => {
                    if *shutdown.borrow() {
                        break;
                    }
                }
                accepted = listener.accept() => {
                    match accepted {
                        Ok((stream, _)) => {
                            if let Ok(permit) = semaphore.clone().try_acquire_owned() {
                                let permit = Arc::new(permit);
                                let router = router
                                    .clone()
                                    .layer(axum::Extension(permit.clone()));
                                let conn_shutdown = shutdown.clone();
                                tasks.spawn(async move {
                                    serve_connection(stream, router, conn_shutdown, permit).await;
                                });
                            }
                        }
                        Err(_) => {
                            tokio::task::yield_now().await;
                        }
                    }
                    while tasks.try_join_next().is_some() {}
                }
                Some(_) = tasks.join_next(), if !tasks.is_empty() => {}
            }
        }
        tasks.abort_all();
    })
}

struct WriteTimeoutStream {
    inner: UnixStream,
    timeout: Duration,
    stall: Option<Pin<Box<tokio::time::Sleep>>>,
}

impl WriteTimeoutStream {
    fn new(inner: UnixStream, timeout: Duration) -> Self {
        Self {
            inner,
            timeout,
            stall: None,
        }
    }

    fn clear_stall(&mut self) {
        self.stall = None;
    }

    fn poll_stall(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        if self.stall.is_none() {
            self.stall = Some(Box::pin(tokio::time::sleep(self.timeout)));
        }
        if let Some(sleep) = self.stall.as_mut() {
            if sleep.as_mut().poll(cx).is_ready() {
                return Poll::Ready(());
            }
        }
        Poll::Pending
    }

    fn timed_out<T>(&mut self, message: &'static str) -> io::Result<T> {
        self.clear_stall();
        Err(io::Error::new(io::ErrorKind::TimedOut, message))
    }
}

impl AsyncRead for WriteTimeoutStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for WriteTimeoutStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match Pin::new(&mut self.inner).poll_write(cx, buf) {
            Poll::Ready(Ok(written)) => {
                self.clear_stall();
                Poll::Ready(Ok(written))
            }
            Poll::Ready(Err(err)) => {
                self.clear_stall();
                Poll::Ready(Err(err))
            }
            Poll::Pending => {
                if self.poll_stall(cx).is_ready() {
                    Poll::Ready(self.timed_out("response write timed out"))
                } else {
                    Poll::Pending
                }
            }
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match Pin::new(&mut self.inner).poll_flush(cx) {
            Poll::Ready(Ok(())) => {
                self.clear_stall();
                Poll::Ready(Ok(()))
            }
            Poll::Ready(Err(err)) => {
                self.clear_stall();
                Poll::Ready(Err(err))
            }
            Poll::Pending => {
                if self.poll_stall(cx).is_ready() {
                    Poll::Ready(self.timed_out("response flush timed out"))
                } else {
                    Poll::Pending
                }
            }
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match Pin::new(&mut self.inner).poll_shutdown(cx) {
            Poll::Ready(result) => {
                self.clear_stall();
                Poll::Ready(result)
            }
            Poll::Pending => {
                if self.poll_stall(cx).is_ready() {
                    Poll::Ready(self.timed_out("connection shutdown timed out"))
                } else {
                    Poll::Pending
                }
            }
        }
    }
}

async fn serve_connection(
    stream: UnixStream,
    router: Router,
    mut shutdown: watch::Receiver<bool>,
    _permit: Arc<tokio::sync::OwnedSemaphorePermit>,
) {
    let io = TokioIo::new(WriteTimeoutStream::new(stream, write_timeout()));
    let service = router
        .map_request(|req: hyper::Request<hyper::body::Incoming>| req.map(axum::body::Body::new));
    let hyper_service = TowerToHyperService::new(service);
    let mut builder = hyper::server::conn::http1::Builder::new();
    builder
        .timer(TokioTimer::new())
        .header_read_timeout(Some(read_timeout()));
    let conn = builder.serve_connection(io, hyper_service).with_upgrades();
    futures_util::pin_mut!(conn);
    loop {
        tokio::select! {
            result = conn.as_mut() => {
                let _ = result;
                break;
            }
            _ = shutdown.changed() => {
                if *shutdown.borrow() {
                    conn.as_mut().graceful_shutdown();
                    let _ = tokio::time::timeout(
                        Duration::from_millis(300),
                        conn.as_mut(),
                    ).await;
                    break;
                }
            }
        }
    }
}

fn spawn_signal_handler(tx: watch::Sender<bool>) {
    tokio::spawn(async move {
        let mut term =
            match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                Ok(signal) => signal,
                Err(_) => return,
            };
        let mut int = match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())
        {
            Ok(signal) => signal,
            Err(_) => return,
        };
        tokio::select! {
            _ = term.recv() => {}
            _ = int.recv() => {}
        }
        let _ = tx.send(true);
    });
}

/// Entry point for `ocd serve`. Binds the admin and slot sockets, starts the
/// background loops, and serves until SIGTERM/SIGINT.
pub fn run_serve() -> Result<(), OcdError> {
    let runtime_dir = runtime_dir_from_env()?;
    let config_path = config_path_from_env()?;
    ensure_private_dir(&runtime_dir).map_err(|err| {
        OcdError::failure(format!(
            "cannot prepare runtime directory {}: {err}",
            runtime_dir.display()
        ))
    })?;

    let lock_path = runtime_dir.join("ocd.lock");
    let mut lock_options = fs::OpenOptions::new();
    lock_options.read(true).write(true).create(true);
    lock_options.mode(0o600);
    let lock_file = lock_options.open(&lock_path).map_err(|err| {
        OcdError::failure(format!(
            "cannot open daemon lock {}: {err}",
            lock_path.display()
        ))
    })?;
    match lock_file.try_lock() {
        Ok(()) => {}
        Err(_) => {
            return Err(OcdError::failure(
                "another ocd daemon is already running for this user",
            ))
        }
    }
    let _daemon_lock = lock_file;
    let _ = fs::set_permissions(&lock_path, fs::Permissions::from_mode(0o600));

    let use_free_probe = crate::test_overrides::var("OCD_PORT_PROBE").as_deref() == Some("free");
    let (config, orchestrator) = crate::store::with_config_lock_startup(
        &config_path,
        || -> Result<(Config, Arc<Orchestrator>), OcdError> {
            let config = load_config(&config_path)?;
            let mut runtime_config = RuntimeConfig::for_config(&config)?;
            runtime_config.runtime_dir = runtime_dir.clone();
            let runtime = if use_free_probe {
                struct FreeProbe;
                impl crate::console::PortProbe for FreeProbe {
                    fn first_busy_port(&self, _base: u16) -> Result<Option<u16>, OcdError> {
                        Ok(None)
                    }
                }
                PodmanRuntime::new(runtime_config, Box::new(FreeProbe))
            } else {
                PodmanRuntime::with_system_probe(runtime_config)
            };
            let orchestrator = Arc::new(Orchestrator::new(config.clone(), runtime));
            Ok((config, orchestrator))
        },
    )?;
    let recheck = recheck_interval();
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let state = DaemonState::new(
        orchestrator.clone(),
        runtime_dir.clone(),
        config_path,
        recheck,
        shutdown_rx.clone(),
    );
    let weak_state = Arc::downgrade(&state);
    orchestrator.set_state_observer(Arc::new(move || {
        if let Some(state) = weak_state.upgrade() {
            state.publish_state();
        }
    }));
    let weak_game_state = Arc::downgrade(&state);
    orchestrator.set_game_observer(Arc::new(move |change| {
        if let Some(state) = weak_game_state.upgrade() {
            if let GameChange::Ended {
                source,
                id,
                reason,
                reached_running,
                ..
            } = &change
            {
                if source == "local" {
                    let remove_attempt = {
                        let attempts = state
                            .test_attempts
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        let current = attempts.get(id).map(|attempt| (attempt.phase, attempt.id));
                        let remove = match current {
                            Some((TestAttemptPhase::Starting, _)) => true,
                            Some((TestAttemptPhase::Launched, _)) | None => {
                                *reason == GameEndReason::Failed || !*reached_running
                            }
                        };
                        remove.then(|| current.map(|(_, attempt_id)| attempt_id))
                    };
                    if let Some(expected) = remove_attempt {
                        if let Some((removed, had_marker)) =
                            remove_test_attempt_entry(&state, id, expected)
                        {
                            if had_marker {
                                let attempt_id = removed.map(|attempt| attempt.id).or(expected);
                                let state_for_clear = state.clone();
                                let id_for_clear = id.clone();
                                let clear = move || {
                                    if clear_test_marker_for_attempt(
                                        &state_for_clear,
                                        &id_for_clear,
                                        attempt_id,
                                    ) {
                                        state_for_clear
                                            .publish_games_changed("local", &id_for_clear);
                                    }
                                };
                                if config_lock_is_free(&state.config_path) {
                                    clear();
                                } else {
                                    match tokio::runtime::Handle::try_current() {
                                        Ok(handle) => {
                                            handle.spawn_blocking(clear);
                                        }
                                        Err(_) => clear(),
                                    }
                                }
                            }
                        }
                    }
                }
            }
            state.publish_game_event(change);
        }
    }));

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .max_blocking_threads(MAX_BLOCKING_THREADS)
        .build()
        .map_err(|err| OcdError::failure(format!("cannot start tokio runtime: {err}")))?;
    let result = runtime.block_on(serve_async(state, config, runtime_dir, shutdown_tx));
    runtime.shutdown_timeout(Duration::from_millis(500));
    result
}

async fn serve_async(
    state: Arc<DaemonState>,
    config: Config,
    runtime_dir: PathBuf,
    shutdown_tx: watch::Sender<bool>,
) -> Result<(), OcdError> {
    spawn_signal_handler(shutdown_tx);
    let shutdown = state.shutdown.clone();
    let admin_path = admin_socket_path(&runtime_dir);
    let admin_listener = bind_socket(&admin_path).map_err(|err| {
        OcdError::failure(format!(
            "cannot listen on admin socket {}: {err}",
            admin_path.display()
        ))
    })?;
    state
        .sync_listeners(&config)
        .await
        .map_err(|err| OcdError::failure(err.message))?;
    let admin_router = build_admin_router(state.clone());
    let admin_handle = spawn_listener(admin_listener, admin_router, shutdown.clone());

    let rebuild_state = state.clone();
    let rebuild_shutdown = shutdown.clone();
    tokio::spawn(async move {
        rebuild_loop(rebuild_state, rebuild_shutdown).await;
    });
    let recheck_state = state.clone();
    let recheck_shutdown = shutdown.clone();
    let recheck_handle = tokio::spawn(async move {
        recheck_loop(recheck_state, recheck_shutdown).await;
    });
    let events_state = state.clone();
    let events_shutdown = shutdown.clone();
    let events_handle = tokio::spawn(async move {
        events_loop(events_state, events_shutdown).await;
    });
    let discovery_state = state.discovery.clone();
    let discovery_orchestrator = state.orchestrator.clone();
    let discovery_shutdown = shutdown.clone();
    let discovery_handle = tokio::spawn(async move {
        crate::discovery::run(discovery_state, discovery_orchestrator, discovery_shutdown).await;
    });

    let mut wait_shutdown = shutdown.clone();
    let _ = wait_shutdown.changed().await;
    admin_handle.abort();
    recheck_handle.abort();
    let _ = tokio::time::timeout(Duration::from_millis(400), events_handle).await;
    let _ = tokio::time::timeout(Duration::from_millis(800), discovery_handle).await;
    let seed_orchestrator = state.orchestrator.clone();
    let _ = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::task::spawn_blocking(move || seed_orchestrator.cancel_all_prefix_seeds_and_wait()),
    )
    .await;
    state.abort_listeners().await;
    let _ = fs::remove_file(&admin_path);
    for console in config.consoles {
        let _ = fs::remove_file(slot_socket_path(&runtime_dir, console.index));
    }
    drop(state);
    Ok(())
}

/// Mutate one local game's test bookkeeping (marker, definition fingerprint
/// or reason) under the cross-process config lock, write the file atomically
/// and mirror the updated fields into the daemon config snapshot. This is
/// bookkeeping, not a configuration change: it never takes the console
/// operation gate and is serialized with real config writes by the same file
/// lock. The caller must hold the attempt lock when the change depends on the
/// current attempt.
pub(crate) fn mutate_test_bookkeeping<F, E>(
    daemon: &DaemonState,
    id: &str,
    mutate: F,
) -> Result<(bool, Option<crate::config::LocalGame>), E>
where
    F: FnOnce(&mut crate::config::Config) -> Result<bool, E>,
    E: From<OcdError>,
{
    crate::store::with_config_lock(
        &daemon.config_path,
        || -> Result<(bool, Option<crate::config::LocalGame>), E> {
            let mut config = crate::config::load_config(&daemon.config_path)?;
            let changed = mutate(&mut config)?;
            let updated = config.games.iter().find(|game| game.id == id).cloned();
            if !changed {
                return Ok((false, updated));
            }
            config
                .validate()
                .map_err(|message| {
                    OcdError::failure(format!(
                        "invalid config {}: {message}",
                        daemon.config_path.display()
                    ))
                })
                .map_err(E::from)?;
            crate::store::write_config_atomic(&daemon.config_path, &config)?;
            if let Some(game) = &updated {
                daemon.orchestrator.apply_local_game_bookkeeping(game);
            }
            Ok((true, updated))
        },
    )
}

/// Remove the in-memory attempt matching `attempt_id` exactly.
fn remove_test_attempt_entry(
    daemon: &DaemonState,
    id: &str,
    attempt_id: Option<u64>,
) -> Option<(Option<TestAttempt>, bool)> {
    let mut attempts = daemon
        .test_attempts
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let removed = if attempts.get(id).map(|attempt| attempt.id) == attempt_id {
        attempts.remove(id, attempt_id)
    } else {
        None
    };
    let had_marker = daemon
        .orchestrator
        .config_snapshot()
        .games
        .iter()
        .any(|game| {
            game.id == id
                && game.state == crate::config::LocalGameState::Pending
                && (game.test_launched || game.test_definition.is_some())
        });
    Some((removed, had_marker))
}

/// Non-blocking probe used only to decide whether test-marker bookkeeping can
/// run now or must be offloaded to the blocking pool. The real work still
/// happens under the cross-process config lock in `with_config_lock`.
fn config_lock_is_free(config_path: &Path) -> bool {
    let Some(dir) = config_path.parent() else {
        return false;
    };
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true);
    let file = match options.open(dir.join(".config.lock")) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return true,
        Err(_) => return false,
    };
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            let _ = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) };
            true
        } else {
            false
        }
    }
    #[cfg(not(unix))]
    {
        let _ = file;
        true
    }
}

/// Clear `id`'s marker only when no newer `Launched` attempt owns it. The
/// attempts lock is held across the check and config write (allowed order), so
/// a newer attempt cannot start or promote in between; `Starting` has no marker.
fn clear_test_marker_if_bound(
    daemon: &DaemonState,
    attempts: &TestAttemptRegistry,
    id: &str,
    attempt_id: Option<u64>,
) -> bool {
    if let Some(current) = attempts.get(id) {
        if attempt_id != Some(current.id) && current.phase == TestAttemptPhase::Launched {
            return false;
        }
    }
    matches!(
        mutate_test_bookkeeping::<_, OcdError>(daemon, id, |config| {
            Ok(crate::local_game::clear_local_game_test_launch_in_config(
                config, id,
            ))
        }),
        Ok((true, _))
    )
}

fn clear_test_marker_for_attempt(daemon: &DaemonState, id: &str, attempt_id: Option<u64>) -> bool {
    let attempts = daemon
        .test_attempts
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    clear_test_marker_if_bound(daemon, &attempts, id, attempt_id)
}

/// Remove an in-memory test attempt (matching `attempt_id` when given) and
/// any persisted launched marker for the same game. Returns whether an
/// attempt was removed and whether the config marker was cleared.
pub(crate) fn drop_test_attempt(
    daemon: &DaemonState,
    id: &str,
    attempt_id: Option<u64>,
) -> (bool, bool) {
    let Some((removed, had_marker)) = remove_test_attempt_entry(daemon, id, attempt_id) else {
        return (false, false);
    };
    let removed_present = removed.is_some();
    let removed_id = removed.map(|attempt| attempt.id);
    let marker_cleared =
        had_marker && clear_test_marker_for_attempt(daemon, id, removed_id.or(attempt_id));
    (removed_present, marker_cleared)
}

/// After a restart, persisted test markers are treated as `launched` (the
/// `starting` phase is in memory only and never survives a restart). A
/// launched attempt is kept only when its definition matches and the game is
/// still observed on a console; a game gone (session idle) has an unknown
/// outcome, so the marker is cleared and approval requires a new test.
fn reconcile_test_attempts_on_start(state: &Arc<DaemonState>) {
    let config = state.orchestrator.config_snapshot();
    let mut kept = Vec::new();
    let mut cleared = Vec::new();
    for game in &config.games {
        if game.state != crate::config::LocalGameState::Pending
            || (!game.test_launched && game.test_definition.is_none())
        {
            continue;
        }
        let definition = crate::local_game::local_game_definition_fingerprint(&config, game);
        let valid_launched =
            game.test_launched && game.test_definition.as_deref() == Some(definition.as_str());
        if valid_launched && state.orchestrator.tracks_game("local", &game.id) {
            kept.push((game.id.clone(), definition));
        } else {
            cleared.push(game.id.clone());
        }
    }
    {
        let mut attempts = state
            .test_attempts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        attempts.clear();
        for (id, definition) in kept {
            attempts.insert_launched(&id, definition);
        }
        for id in &cleared {
            if clear_test_marker_if_bound(state, &attempts, id, None) {
                state.publish_games_changed("local", id);
            }
        }
    }
}

async fn rebuild_loop(state: Arc<DaemonState>, mut shutdown: watch::Receiver<bool>) {
    let mut backoff = rebuild_backoff();
    loop {
        if *shutdown.borrow() {
            return;
        }
        let orchestrator = state.orchestrator.clone();
        let result = tokio::task::spawn_blocking(move || orchestrator.rebuild())
            .await
            .unwrap_or(Err(
                crate::orchestrator::OrchestratorError::RebuildAlreadyDone,
            ));
        match result {
            Ok(_) => {
                reconcile_test_attempts_on_start(&state);
                state.mark_ready(Ok(()));
                return;
            }
            Err(crate::orchestrator::OrchestratorError::RebuildAlreadyDone) => {
                state.mark_ready(Ok(()));
                return;
            }
            Err(err) => {
                state.mark_ready(Err(err.to_string()));
            }
        }
        let wait = backoff;
        backoff = (backoff * 2).min(Duration::from_secs(2));
        tokio::select! {
            _ = tokio::time::sleep(wait) => {}
            _ = shutdown.changed() => {
                if *shutdown.borrow() { return; }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecheckClass {
    Normal,
    Unknown,
}

struct RecheckSchedule {
    class: RecheckClass,
    next_due: tokio::time::Instant,
    backoff: Duration,
}

fn recheck_candidates(state: &DaemonState) -> BTreeMap<u32, RecheckClass> {
    if !state.ready() {
        return BTreeMap::new();
    }
    let snapshot = state.orchestrator.snapshot();
    let mut candidates = BTreeMap::new();
    for session in snapshot.sessions {
        match session.state {
            SessionState::Unknown => {
                candidates.insert(session.console, RecheckClass::Unknown);
            }
            SessionState::Active(_) => {
                candidates.insert(session.console, RecheckClass::Normal);
            }
            _ => {}
        }
    }
    for console in state.orchestrator.running_consoles() {
        candidates.entry(console).or_insert(RecheckClass::Normal);
    }
    candidates
}

pub(crate) fn spawn_console_recheck(state: &Arc<DaemonState>, console: u32) {
    if !state.ready() {
        return;
    }
    let Some(guard) = state.try_begin_background_op(console) else {
        return;
    };
    let daemon = state.clone();
    let orchestrator = state.orchestrator.clone();
    let timeout = background_command_timeout();
    let abort_state = state.clone();
    tokio::spawn(async move {
        let _ = tokio::task::spawn_blocking(move || {
            let _guard = guard;
            let abort = || abort_state.has_pending_priority_op(console);
            orchestrator.recheck_console_background(console, timeout, &abort)
        })
        .await;
        daemon.publish_state();
    });
}

/// Parse one `podman events --format json` line. Foreign containers,
/// malformed JSON and unrelated statuses are ignored.
pub(crate) fn parse_event_console(line: &str, container_name_prefix: &str) -> Option<u32> {
    let value: Value = serde_json::from_str(line).ok()?;
    if let Some(kind) = value.get("Type").and_then(Value::as_str) {
        if kind != "container" {
            return None;
        }
    }
    let status = value.get("Status").and_then(Value::as_str)?;
    // Exact Podman container statuses observed with a harmless container:
    // create, init, start, attach, exec, exec_died, died, remove, cleanup.
    // Only container-down transitions wake a recheck; in particular
    // `exec_died` must not match `died`.
    if !matches!(status, "died" | "stop" | "stopped" | "remove" | "cleanup") {
        return None;
    }
    let attributes = value
        .get("Attributes")
        .or_else(|| value.pointer("/Actor/Attributes"))?;
    let console: u32 = match attributes.get("open-console.console")? {
        Value::String(text) => text.parse().ok()?,
        Value::Number(number) => u32::try_from(number.as_u64()?).ok()?,
        _ => return None,
    };
    if console == 0 || console > crate::console::MAX_CONSOLE_INDEX {
        return None;
    }
    if let Some(name) = value.get("Name").and_then(Value::as_str) {
        if !name.is_empty() && name != format!("{container_name_prefix}{console}") {
            return None;
        }
    }
    Some(console)
}

async fn events_loop(state: Arc<DaemonState>, mut shutdown: watch::Receiver<bool>) {
    let mut backoff = events_backoff_initial();
    loop {
        if *shutdown.borrow() {
            return;
        }
        let podman = state.orchestrator.podman_program();
        let name_prefix = state.orchestrator.container_name_prefix();
        let mut cmd = tokio::process::Command::new(podman);
        cmd.args([
            "events",
            "--format",
            "json",
            "--filter",
            "label=open-console.console",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
        // The events consumer is long-lived; parent-death SIGKILL ensures a
        // killed ocd never leaves an orphaned `podman events` streaming.
        #[cfg(target_os = "linux")]
        unsafe {
            cmd.pre_exec(|| {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(_) => {
                let wait = backoff;
                backoff = (backoff * 2).min(Duration::from_secs(30));
                tokio::select! {
                    _ = tokio::time::sleep(wait) => {}
                    _ = shutdown.changed() => {
                        if *shutdown.borrow() { return; }
                    }
                }
                continue;
            }
        };
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill().await;
            let _ = child.wait().await;
            let wait = backoff;
            backoff = (backoff * 2).min(Duration::from_secs(30));
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = shutdown.changed() => {
                    if *shutdown.borrow() { return; }
                }
            }
            continue;
        };
        let started = tokio::time::Instant::now();
        let mut reader = BufReader::new(stdout);
        let mut buffer = Vec::new();
        loop {
            tokio::select! {
                _ = shutdown.changed() => {
                    if *shutdown.borrow() {
                        let _ = child.kill().await;
                        let _ = child.wait().await;
                        return;
                    }
                }
                line = reader.read_until(b'\n', &mut buffer) => {
                    match line {
                        Ok(0) | Err(_) => {
                            let _ = child.wait().await;
                            break;
                        }
                        Ok(_) => {
                            let text = String::from_utf8_lossy(&buffer);
                            if let Some(console) =
                                parse_event_console(&text, &name_prefix)
                            {
                                spawn_console_recheck(&state, console);
                            }
                            buffer.clear();
                        }
                    }
                }
            }
        }
        if started.elapsed() >= Duration::from_secs(30) {
            backoff = events_backoff_initial();
        }
        let wait = backoff;
        backoff = (backoff * 2).min(Duration::from_secs(30));
        tokio::select! {
            _ = tokio::time::sleep(wait) => {}
            _ = shutdown.changed() => {
                if *shutdown.borrow() { return; }
            }
        }
    }
}

async fn recheck_loop(state: Arc<DaemonState>, mut shutdown: watch::Receiver<bool>) {
    let mut schedule: BTreeMap<u32, RecheckSchedule> = BTreeMap::new();
    loop {
        let now = tokio::time::Instant::now();
        let candidates = recheck_candidates(&state);
        schedule.retain(|console, _| candidates.contains_key(console));
        for (&console, &class) in &candidates {
            let existing_matches = schedule
                .get(&console)
                .map(|entry| entry.class == class)
                .unwrap_or(false);
            if existing_matches {
                continue;
            }
            let (backoff, class) = match class {
                RecheckClass::Normal => (state.recheck_interval, RecheckClass::Normal),
                RecheckClass::Unknown => (unknown_recheck_initial(), RecheckClass::Unknown),
            };
            schedule.insert(
                console,
                RecheckSchedule {
                    class,
                    next_due: now + backoff,
                    backoff,
                },
            );
        }
        let next_due = schedule.values().map(|entry| entry.next_due).min();
        tokio::select! {
            _ = shutdown.changed() => {
                if *shutdown.borrow() { return; }
            }
            _ = state.recheck_wake.notified() => {}
            _ = async {
                match next_due {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending::<()>().await,
                }
            } => {}
        }
        if *shutdown.borrow() {
            return;
        }
        let now = tokio::time::Instant::now();
        let mut due = Vec::new();
        let mut normal_due = false;
        let consoles: Vec<u32> = schedule.keys().copied().collect();
        for console in consoles {
            let Some(entry) = schedule.get_mut(&console) else {
                continue;
            };
            if entry.next_due <= now {
                due.push(console);
                match entry.class {
                    RecheckClass::Normal => {
                        normal_due = true;
                        entry.next_due = now + state.recheck_interval;
                    }
                    RecheckClass::Unknown => {
                        entry.backoff = (entry.backoff * 2).min(Duration::from_secs(30));
                        entry.next_due = now + entry.backoff;
                    }
                }
            }
        }
        for console in due {
            spawn_console_recheck(&state, console);
        }
        if normal_due {
            state.spawn_library_check();
        }
    }
}

#[cfg(test)]
mod event_parser_tests {
    use super::parse_event_console;

    fn event(name: &str, status: &str) -> String {
        serde_json::json!({
            "Name": name,
            "Status": status,
            "Type": "container",
            "Attributes": {"open-console.console": "1"}
        })
        .to_string()
    }

    #[test]
    fn parser_matches_only_real_container_down_statuses() {
        for status in [
            "create",
            "init",
            "start",
            "attach",
            "exec",
            "exec_died",
            "kill",
            "mounted",
        ] {
            assert_eq!(
                parse_event_console(&event("open-console-1", status), "open-console-"),
                None,
                "status {status} must not wake a recheck"
            );
        }
        for status in ["died", "stop", "stopped", "remove", "cleanup"] {
            assert_eq!(
                parse_event_console(&event("open-console-1", status), "open-console-"),
                Some(1),
                "status {status} should wake console 1"
            );
        }
        assert_eq!(
            parse_event_console(&event("foreign", "died"), "open-console-"),
            None
        );
        assert_eq!(parse_event_console("not json", "open-console-"), None);
    }
}

#[cfg(test)]
mod attempt_cleanup_tests {
    use super::*;

    #[test]
    fn cleanup_without_the_attempt_id_does_not_remove_a_newer_attempt() {
        let config = crate::config::Config {
            profiles: Vec::new(),
            consoles: Vec::new(),
            games: Vec::new(),
            invalid_games: Vec::new(),
            library: Default::default(),
            discovery: Default::default(),
        };
        let runtime = PodmanRuntime::with_system_probe(RuntimeConfig::default());
        let orchestrator = Arc::new(Orchestrator::new(config, runtime));
        let (_tx, rx) = tokio::sync::watch::channel(false);
        let state = DaemonState::new(
            orchestrator,
            PathBuf::new(),
            PathBuf::new(),
            Duration::from_secs(1),
            rx,
        );
        state
            .test_attempts
            .lock()
            .unwrap()
            .insert_launched("g", "def".to_string());
        assert_eq!(drop_test_attempt(&state, "g", None), (false, false));
        assert!(state.test_attempts.lock().unwrap().get("g").is_some());
    }
}
