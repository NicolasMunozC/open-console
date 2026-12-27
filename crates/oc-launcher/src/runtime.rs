//! Launcher runtime: wires the pure flow to the slot client, detail/image
//! loader, pad thread and window policy, and exposes the page interface for
//! T6d.

use crate::client::{ClientTimeouts, EventFeed, FeedEvent, SlotClient};
use crate::flow::{ApiRequest, Effect, Flow, FlowEvent, FOCUS_NEIGHBOURHOOD};
use crate::image::ImageLoader;
use crate::pad::{GrabError, OpenError, PadBackend, PadHub, PadHubEvent, ReadError};
use crate::state::*;
use crate::wayland::{spawn_wayland, WaylandHandle};
use crate::windows::{FrontScreen, WindowCommand, WindowEvent, WindowIntent, WindowPolicy};
use crate::wire::{clean_text, ApiFailure, ServerEvent, WireGameDetail, DEFAULT_SOCKET_PATH};
use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc, watch};
use tokio::task::{JoinHandle, JoinSet};

pub const DEFAULT_LOCALE: &str = "es";
pub const DEFAULT_INPUT_DIR: &str = "/dev/input";
pub const DEFAULT_IMAGE_MAX_ENTRIES: usize = 48;
pub const DEFAULT_IMAGE_MAX_BYTES: usize = 32 * 1024 * 1024;
/// A request that follows one of our own may briefly see ocd's `console_busy`
/// while the previous operation is finishing; retry it for this bounded time
/// with the current (closing) screen shown instead of failing at once.
const CONSOLE_BUSY_RETRY_TIMEOUT: Duration = Duration::from_secs(5);
const CONSOLE_BUSY_RETRY_STEP: Duration = Duration::from_millis(150);

#[derive(Debug, Clone)]
pub struct PadSettings {
    pub enabled: bool,
    pub input_dir: PathBuf,
}

impl Default for PadSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            input_dir: PathBuf::from(DEFAULT_INPUT_DIR),
        }
    }
}

#[derive(Debug, Clone)]
pub struct WindowSettings {
    pub enabled: bool,
    /// Connect to the real Wayland foreign-toplevel manager. Tests enable the
    /// policy with injected `WindowEvent`s and turn this off so no desktop
    /// display is ever touched.
    pub wayland: bool,
}

impl Default for WindowSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            wayland: true,
        }
    }
}

#[derive(Debug, Clone)]
pub struct LauncherConfig {
    pub socket: PathBuf,
    pub locale: String,
    pub pad: PadSettings,
    pub window: WindowSettings,
    pub timeouts: ClientTimeouts,
    pub image_max_entries: usize,
    pub image_max_bytes: usize,
}

impl Default for LauncherConfig {
    fn default() -> Self {
        Self {
            socket: PathBuf::from(DEFAULT_SOCKET_PATH),
            locale: DEFAULT_LOCALE.to_string(),
            pad: PadSettings::default(),
            window: WindowSettings::default(),
            timeouts: ClientTimeouts::default(),
            image_max_entries: DEFAULT_IMAGE_MAX_ENTRIES,
            image_max_bytes: DEFAULT_IMAGE_MAX_BYTES,
        }
    }
}

impl LauncherConfig {
    /// Configuration for tests and development: explicit socket path with no
    /// real pad, Wayland display or default timeouts touched.
    pub fn for_test(socket: PathBuf) -> Self {
        Self {
            socket,
            locale: DEFAULT_LOCALE.to_string(),
            pad: PadSettings {
                enabled: false,
                input_dir: PathBuf::from(DEFAULT_INPUT_DIR),
            },
            window: WindowSettings {
                enabled: false,
                wayland: false,
            },
            timeouts: ClientTimeouts::default(),
            image_max_entries: DEFAULT_IMAGE_MAX_ENTRIES,
            image_max_bytes: DEFAULT_IMAGE_MAX_BYTES,
        }
    }
}

enum ActorMsg {
    Action(Action),
    Flow(FlowEvent),
    PadInput(InputEvent),
    PadConnected(bool),
    Window(WindowEvent),
}

enum DetailMsg {
    Job {
        token: u64,
        source: String,
        id: String,
        priority: u8,
    },
    Reset,
}

pub struct Launcher {
    state_rx: watch::Receiver<Arc<LauncherState>>,
    input_tx: broadcast::Sender<InputEvent>,
    window_tx: broadcast::Sender<WindowCommand>,
    action_tx: mpsc::Sender<ActorMsg>,
    images: ImageLoader,
    stop_tx: watch::Sender<bool>,
    pad_stop: Arc<AtomicBool>,
    window_shown: watch::Receiver<bool>,
    actor: Option<JoinHandle<()>>,
}

impl Launcher {
    /// Product constructor: real evdev pad (unless disabled in config), real
    /// Wayland foreign-toplevel client (unless disabled), default socket.
    pub fn spawn(config: LauncherConfig) -> Self {
        if config.pad.enabled {
            let hub = PadHub::real(config.pad.input_dir.clone());
            Self::spawn_with_pad(config, hub)
        } else {
            Self::spawn_with_pad(config, PadHub::new(DisabledBackend))
        }
    }

    pub fn spawn_without_pad(mut config: LauncherConfig) -> Self {
        config.pad.enabled = false;
        Self::spawn(config)
    }

    /// Test/development entry point with an injected pad backend.
    pub fn spawn_with_pad<B: PadBackend + Send + 'static>(
        config: LauncherConfig,
        hub: PadHub<B>,
    ) -> Self {
        let client = SlotClient::with_timeouts(config.socket.clone(), config.timeouts.clone());
        let images = ImageLoader::with_limits(
            client.clone(),
            config.image_max_entries,
            config.image_max_bytes,
        );
        let flow = Flow::new(config.locale.clone());
        let initial = Arc::new(flow.state());
        let (state_tx, state_rx) = watch::channel(initial.clone());
        let (input_tx, _) = broadcast::channel(64);
        let (window_tx, _) = broadcast::channel(16);
        let (internal_tx, internal_rx) = mpsc::unbounded_channel();
        let (action_tx, action_rx) = mpsc::channel(64);
        let (stop_tx, stop_rx) = watch::channel(false);
        let (show_tx, show_rx) = watch::channel(false);
        let (details_tx, details_rx) = mpsc::unbounded_channel();

        let window_enabled = config.window.enabled;
        let pad_front = Arc::new(AtomicBool::new(true));
        let pad_stop = Arc::new(AtomicBool::new(false));

        let pad_thread = spawn_pad_thread(
            hub,
            pad_front.clone(),
            pad_stop.clone(),
            internal_tx.clone(),
        );

        tokio::spawn(run_event_feed(
            client.clone(),
            internal_tx.clone(),
            stop_rx.clone(),
        ));
        tokio::spawn(run_details_scheduler(
            details_rx,
            client.clone(),
            internal_tx.clone(),
            stop_rx.clone(),
        ));

        let wayland = if window_enabled && config.window.wayland {
            let (window_tx_raw, window_rx_raw) = mpsc::unbounded_channel::<WindowEvent>();
            tokio::spawn(run_window_events(
                window_rx_raw,
                internal_tx.clone(),
                stop_rx.clone(),
            ));
            spawn_wayland(window_tx_raw)
        } else {
            None
        };

        let actor = Actor {
            flow,
            policy: WindowPolicy::new(),
            window_enabled,
            client,
            images: images.clone(),
            internal_tx: internal_tx.clone(),
            input_tx: input_tx.clone(),
            window_tx: window_tx.clone(),
            state_tx,
            state: Some(initial),
            details_tx,
            wayland,
            pad_front,
            pad_stop: pad_stop.clone(),
            show_tx,
            pad_thread: Some(pad_thread),
            prefetched: HashSet::new(),
            tasks: JoinSet::new(),
        };
        let actor_task = tokio::spawn(actor.run(action_rx, internal_rx, stop_rx));

        Self {
            state_rx,
            input_tx,
            window_tx,
            action_tx,
            images,
            stop_tx,
            pad_stop,
            window_shown: show_rx,
            actor: Some(actor_task),
        }
    }

    pub fn state(&self) -> watch::Receiver<Arc<LauncherState>> {
        self.state_rx.clone()
    }

    pub fn current_state(&self) -> Arc<LauncherState> {
        self.state_rx.borrow().clone()
    }

    pub fn inputs(&self) -> broadcast::Receiver<InputEvent> {
        self.input_tx.subscribe()
    }

    pub fn window_commands(&self) -> broadcast::Receiver<WindowCommand> {
        self.window_tx.subscribe()
    }

    /// Replay-safe target visibility of the launcher window (true shown,
    /// false hidden; set before the command is broadcast, so a subscriber that
    /// starts just after `spawn` cannot miss it).
    pub fn window_shown(&self) -> watch::Receiver<bool> {
        self.window_shown.clone()
    }

    pub fn action(&self, action: Action) -> bool {
        self.action_tx.try_send(ActorMsg::Action(action)).is_ok()
    }

    /// Feed one window-policy event (test harness / injected compositor).
    pub fn window_event(&self, event: WindowEvent) -> bool {
        self.action_tx.try_send(ActorMsg::Window(event)).is_ok()
    }

    pub fn images(&self) -> ImageLoader {
        self.images.clone()
    }

    pub async fn shutdown(mut self) {
        let _ = self.stop_tx.send(true);
        if let Some(actor) = self.actor.take() {
            let _ = actor.await;
        }
        self.pad_stop.store(true, Ordering::SeqCst);
    }
}

impl Drop for Launcher {
    fn drop(&mut self) {
        let _ = self.stop_tx.send(true);
        self.pad_stop.store(true, Ordering::SeqCst);
        if let Some(actor) = self.actor.take() {
            actor.abort();
        }
    }
}

// ---------------------------------------------------------------------------
// Actor
// ---------------------------------------------------------------------------

fn log_window(message: &str) {
    eprintln!("[launcher] window: {message}");
}

struct Actor {
    flow: Flow,
    policy: WindowPolicy,
    window_enabled: bool,
    client: SlotClient,
    images: ImageLoader,
    internal_tx: mpsc::UnboundedSender<ActorMsg>,
    input_tx: broadcast::Sender<InputEvent>,
    window_tx: broadcast::Sender<WindowCommand>,
    state_tx: watch::Sender<Arc<LauncherState>>,
    state: Option<Arc<LauncherState>>,
    details_tx: mpsc::UnboundedSender<DetailMsg>,
    wayland: Option<WaylandHandle>,
    pad_front: Arc<AtomicBool>,
    pad_stop: Arc<AtomicBool>,
    show_tx: watch::Sender<bool>,
    pad_thread: Option<std::thread::JoinHandle<()>>,
    prefetched: HashSet<String>,
    tasks: JoinSet<()>,
}

impl Actor {
    async fn run(
        mut self,
        mut action_rx: mpsc::Receiver<ActorMsg>,
        mut internal_rx: mpsc::UnboundedReceiver<ActorMsg>,
        mut stop_rx: watch::Receiver<bool>,
    ) {
        loop {
            tokio::select! {
                _ = cancelled(&mut stop_rx) => break,
                Some(msg) = action_rx.recv() => self.on_msg(msg),
                Some(msg) = internal_rx.recv() => self.on_msg(msg),
                Some(_) = self.tasks.join_next(), if !self.tasks.is_empty() => {}
            }
        }
        self.cleanup().await;
    }

    async fn cleanup(&mut self) {
        self.pad_stop.store(true, Ordering::SeqCst);
        self.pad_front.store(false, Ordering::SeqCst);
        self.tasks.abort_all();
        if let Some(join) = self.pad_thread.take() {
            let _ = tokio::task::spawn_blocking(move || {
                let _ = join.join();
            })
            .await;
        }
        if let Some(wayland) = self.wayland.take() {
            let _ = tokio::task::spawn_blocking(move || wayland.shutdown()).await;
        }
    }

    fn on_msg(&mut self, msg: ActorMsg) {
        match msg {
            ActorMsg::Action(action) => self.on_flow_event(FlowEvent::Action(action)),
            ActorMsg::Flow(event) => self.on_flow_event(event),
            ActorMsg::PadInput(event) => self.on_pad_input(event),
            ActorMsg::PadConnected(connected) => {
                self.on_flow_event(FlowEvent::PadConnected(connected));
            }
            ActorMsg::Window(event) => self.on_window_event(event),
        }
    }

    fn effective_front(&self) -> bool {
        if self.window_enabled {
            self.policy.launcher_should_be_front()
        } else {
            true
        }
    }

    fn on_flow_event(&mut self, event: FlowEvent) {
        if let FlowEvent::Snapshot { fresh: true, .. } = &event {
            let _ = self.details_tx.send(DetailMsg::Reset);
            self.images.clear_cache();
            self.prefetched.clear();
        }
        let effects = self.flow.handle(event);
        let mut intents = Vec::new();
        self.process_effects(effects, &mut intents);
        self.sync_window_session(&intents);
        self.publish();
    }

    fn process_effects(&mut self, effects: Vec<Effect>, intents: &mut Vec<WindowIntent>) {
        for effect in effects {
            match effect {
                Effect::Api { token, request } => {
                    let client = self.client.clone();
                    let tx = self.internal_tx.clone();
                    self.tasks.spawn(async move {
                        let deadline = Instant::now() + CONSOLE_BUSY_RETRY_TIMEOUT;
                        let result = loop {
                            let outcome = match &request {
                                ApiRequest::PickProfile { profile } => {
                                    client.pick_profile(profile).await
                                }
                                ApiRequest::LeaveProfile => client.leave_profile().await,
                                ApiRequest::LaunchGame { source, id } => {
                                    client.launch(source, id).await
                                }
                                ApiRequest::CloseGame => client.close_game().await,
                            };
                            if let Err(failure) = &outcome {
                                if failure.code.as_deref() == Some("console_busy")
                                    && Instant::now() < deadline
                                {
                                    tokio::time::sleep(CONSOLE_BUSY_RETRY_STEP).await;
                                    continue;
                                }
                            }
                            break outcome;
                        };
                        let _ = tx.send(ActorMsg::Flow(FlowEvent::ApiResult { token, result }));
                    });
                }
                Effect::FetchGames { token } => {
                    let client = self.client.clone();
                    let tx = self.internal_tx.clone();
                    self.tasks.spawn(async move {
                        let result = client.fetch_games().await;
                        let _ = tx.send(ActorMsg::Flow(FlowEvent::GamesLoaded { token, result }));
                    });
                }
                Effect::FetchDetails {
                    token,
                    source,
                    id,
                    priority,
                } => {
                    let _ = self.details_tx.send(DetailMsg::Job {
                        token,
                        source,
                        id,
                        priority,
                    });
                }
                Effect::Window(intent) => {
                    if self.window_enabled {
                        intents.push(intent);
                    }
                }
            }
        }
    }

    fn on_window_event(&mut self, event: WindowEvent) {
        if !self.window_enabled {
            return;
        }
        let ready = matches!(event, WindowEvent::Ready);
        let (kind, id, before_app, activated, minimized) = match &event {
            WindowEvent::Toplevel {
                id,
                app_id,
                activated,
                minimized,
            } => (
                "toplevel",
                Some(*id),
                Some(clean_text(app_id, 256)),
                Some(*activated),
                Some(*minimized),
            ),
            WindowEvent::Closed { id } => (
                "closed",
                Some(*id),
                self.policy.app_id_of(*id).map(str::to_string),
                None,
                None,
            ),
            WindowEvent::Ready => ("ready", None, None, None, None),
            WindowEvent::Disconnected => ("disconnected", None, None, None, None),
        };
        let mut commands = self.policy.handle(event);
        if ready {
            commands.extend(self.policy.intent(WindowIntent::Start));
        }
        match kind {
            "toplevel" => {
                let id = id.unwrap_or(0);
                let app = self
                    .policy
                    .app_id_of(id)
                    .map(str::to_string)
                    .or(before_app)
                    .unwrap_or_default();
                log_window(&format!(
                    "event toplevel id={id} app_id=\"{}\" mapped=true activated={} minimized={} eligible={} reason={}",
                    clean_text(&app, 256),
                    activated.unwrap_or(false),
                    minimized.unwrap_or(false),
                    self.policy.is_eligible(id),
                    self.policy.window_reason(id)
                ));
            }
            "closed" => {
                log_window(&format!(
                    "event closed id={} app_id=\"{}\" mapped=false",
                    id.unwrap_or(0),
                    clean_text(&before_app.unwrap_or_default(), 256)
                ));
            }
            other => log_window(&format!("event {other}")),
        }
        self.apply_window_commands(commands);
        self.publish();
    }

    fn sync_window_session(&mut self, intents: &[WindowIntent]) {
        if !self.window_enabled {
            return;
        }
        let state = self.flow.state();
        if state.screen == Screen::Loading {
            return;
        }
        let screen = match state.screen {
            Screen::Loading
            | Screen::Profiles
            | Screen::OpeningProfile
            | Screen::Games
            | Screen::ClosingProfile => FrontScreen::Launcher,
            Screen::OpeningGame => FrontScreen::Opening,
            Screen::Playing => FrontScreen::Playing,
            Screen::Menu => FrontScreen::Menu,
            Screen::ClosingGame => FrontScreen::Closing,
            Screen::Error => FrontScreen::Error,
        };
        let attention = state
            .game
            .as_ref()
            .map(|game| game.attention)
            .unwrap_or(false);
        let source = state
            .game
            .as_ref()
            .and_then(|game| crate::wire::split_game_key(&game.key))
            .map(|(source, _)| source);
        let commands =
            self.policy
                .update_with_source(screen, attention, source.as_deref(), intents);
        self.apply_window_commands(commands);
    }

    fn apply_window_commands(&mut self, commands: Vec<WindowCommand>) {
        for command in commands {
            match &command {
                WindowCommand::Activate(id) => {
                    let app = self.policy.app_id_of(*id).unwrap_or("");
                    log_window(&format!(
                        "front focus id={} app_id=\"{}\" seen={} reason={}",
                        id,
                        clean_text(app, 256),
                        self.policy.launcher_should_be_front(),
                        self.policy.front_reason()
                    ));
                    if let Some(wayland) = &mut self.wayland {
                        wayland.activate(*id);
                    }
                }
                WindowCommand::ShowLauncher => {
                    log_window(&format!(
                        "front see=true target=launcher focus_id={:?} reason={}",
                        self.policy.front_window_id(),
                        self.policy.front_reason()
                    ));
                    let _ = self.show_tx.send(true);
                }
                WindowCommand::HideLauncher => {
                    let target = self.policy.front_window_id();
                    let app = target
                        .and_then(|id| self.policy.app_id_of(id))
                        .unwrap_or("");
                    log_window(&format!(
                        "front see=false target_id={:?} app_id=\"{}\" reason={}",
                        target,
                        clean_text(app, 256),
                        self.policy.front_reason()
                    ));
                    let _ = self.show_tx.send(false);
                }
            }
            let _ = self.window_tx.send(command);
        }
    }

    fn on_pad_input(&mut self, event: InputEvent) {
        let front = self.effective_front();
        let (to_page, to_flow) = pad_delivery(event, front);
        if to_page {
            let _ = self.input_tx.send(event);
        }
        if to_flow {
            self.on_flow_event(FlowEvent::Input(event));
        }
    }

    fn update_pad_flags(&self) {
        self.pad_front
            .store(self.effective_front(), Ordering::SeqCst);
    }

    fn publish(&mut self) {
        let mut flow_state = self.flow.state();
        let screen = flow_state.screen;
        if let Some(game) = &mut flow_state.game {
            let waiting = screen == Screen::Playing
                && game.state == GamePhase::Running
                && self.effective_front();
            game.waiting = waiting;
            game.source_window =
                waiting && self.window_enabled && self.policy.view().any_game_window;
        }
        let new_state = Arc::new(flow_state);
        let changed = self
            .state
            .as_ref()
            .map(|old| old.as_ref() != new_state.as_ref())
            .unwrap_or(true);
        if changed {
            let _ = self.state_tx.send(new_state.clone());
            self.state = Some(new_state.clone());
        }
        self.update_pad_flags();
        self.prefetch_images(&new_state);
    }

    fn prefetch_images(&mut self, state: &LauncherState) {
        let mut urls = Vec::new();
        for game in state.games.iter().take(FOCUS_NEIGHBOURHOOD) {
            if let Some(url) = &game.images.cover {
                if !self.prefetched.contains(url) {
                    self.prefetched.insert(url.clone());
                    urls.push(url.clone());
                }
            }
            if let Some(url) = &game.images.wide {
                if !self.prefetched.contains(url) {
                    self.prefetched.insert(url.clone());
                    urls.push(url.clone());
                }
            }
        }
        if self.prefetched.len() > 4096 {
            self.prefetched.clear();
        }
        for url in urls {
            let loader = self.images.clone();
            self.tasks.spawn(async move {
                loader.prefetch(&url).await;
            });
        }
    }
}

/// Input reaches the page only while the launcher is in front; the menu chord
/// reaches the flow even over a running game.
fn pad_delivery(event: InputEvent, launcher_front: bool) -> (bool, bool) {
    if event == InputEvent::Menu {
        (launcher_front, true)
    } else {
        (launcher_front, false)
    }
}

async fn cancelled(stop: &mut watch::Receiver<bool>) {
    if *stop.borrow() {
        return;
    }
    loop {
        if stop.changed().await.is_err() {
            return;
        }
        if *stop.borrow() {
            return;
        }
    }
}

// ---------------------------------------------------------------------------
// Background tasks
// ---------------------------------------------------------------------------

async fn run_event_feed(
    client: SlotClient,
    tx: mpsc::UnboundedSender<ActorMsg>,
    mut stop: watch::Receiver<bool>,
) {
    let mut feed = EventFeed::new(client);
    let mut expect_fresh = true;
    loop {
        let event = tokio::select! {
            _ = cancelled(&mut stop) => break,
            event = feed.next() => event,
        };
        match event {
            FeedEvent::Connection(state) => {
                if state == ConnectionState::Ok {
                    expect_fresh = true;
                }
                let _ = tx.send(ActorMsg::Flow(FlowEvent::Connection(state)));
            }
            FeedEvent::Event(event) => match event {
                ServerEvent::Snapshot(snapshot) => {
                    let fresh = expect_fresh;
                    expect_fresh = false;
                    let _ = tx.send(ActorMsg::Flow(FlowEvent::Snapshot { snapshot, fresh }));
                }
                ServerEvent::GameEnded { source, id, reason } => {
                    let _ = tx.send(ActorMsg::Flow(FlowEvent::GameEnded { source, id, reason }));
                }
                ServerEvent::GameDetails { source, id } => {
                    let _ = tx.send(ActorMsg::Flow(FlowEvent::GameDetailsChanged { source, id }));
                }
                ServerEvent::Ignored => {}
            },
        }
    }
}

async fn run_window_events(
    mut rx: mpsc::UnboundedReceiver<WindowEvent>,
    tx: mpsc::UnboundedSender<ActorMsg>,
    mut stop: watch::Receiver<bool>,
) {
    loop {
        let event = tokio::select! {
            _ = cancelled(&mut stop) => break,
            event = rx.recv() => match event {
                Some(event) => event,
                None => break,
            },
        };
        let _ = tx.send(ActorMsg::Window(event));
    }
}

const DETAIL_CONCURRENCY: usize = 4;

async fn run_details_scheduler(
    mut rx: mpsc::UnboundedReceiver<DetailMsg>,
    client: SlotClient,
    tx: mpsc::UnboundedSender<ActorMsg>,
    mut stop: watch::Receiver<bool>,
) {
    let mut high: VecDeque<DetailMsg> = VecDeque::new();
    let mut low: VecDeque<DetailMsg> = VecDeque::new();
    let mut inflight: JoinSet<(u64, String, String, Result<WireGameDetail, ApiFailure>)> =
        JoinSet::new();
    loop {
        while inflight.len() < DETAIL_CONCURRENCY {
            let Some(job) = high.pop_front().or_else(|| low.pop_front()) else {
                break;
            };
            let DetailMsg::Job {
                token, source, id, ..
            } = job
            else {
                continue;
            };
            let client = client.clone();
            inflight.spawn(async move {
                let result = client.fetch_detail(&source, &id).await;
                (token, source, id, result)
            });
        }
        tokio::select! {
            _ = cancelled(&mut stop) => break,
            msg = rx.recv() => match msg {
                Some(DetailMsg::Job { token, source, id, priority }) => {
                    let job = DetailMsg::Job { token, source, id, priority };
                    if priority == 0 {
                        high.push_back(job);
                    } else {
                        low.push_back(job);
                    }
                }
                Some(DetailMsg::Reset) => {
                    high.clear();
                    low.clear();
                }
                None => break,
            },
            Some(res) = inflight.join_next(), if !inflight.is_empty() => {
                if let Ok((token, source, id, result)) = res {
                    let _ = tx.send(ActorMsg::Flow(FlowEvent::DetailsLoaded {
                        token,
                        source,
                        id,
                        result,
                    }));
                }
            }
        }
    }
    inflight.abort_all();
}

fn spawn_pad_thread<B: PadBackend + Send + 'static>(
    mut hub: PadHub<B>,
    front: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    tx: mpsc::UnboundedSender<ActorMsg>,
) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("oc-launcher-pad".into())
        .spawn(move || {
            let start = Instant::now();
            while !stop.load(Ordering::SeqCst) {
                hub.set_front(front.load(Ordering::SeqCst));
                let now_ms = start.elapsed().as_millis() as u64;
                for event in hub.poll(now_ms) {
                    let msg = match event {
                        PadHubEvent::Input(input) => ActorMsg::PadInput(input),
                        PadHubEvent::Connected(connected) => ActorMsg::PadConnected(connected),
                    };
                    let _ = tx.send(msg);
                }
                std::thread::sleep(Duration::from_millis(30));
            }
        })
        .expect("spawn pad thread")
}

struct DisabledBackend;

impl PadBackend for DisabledBackend {
    fn scan(&mut self) -> Vec<PathBuf> {
        Vec::new()
    }
    fn open(&mut self, _path: &Path) -> Result<(), OpenError> {
        Err(OpenError::NotAPad)
    }
    fn read(&mut self, _path: &Path) -> Result<Vec<u8>, ReadError> {
        Err(ReadError::WouldBlock)
    }
    fn set_grab(&mut self, _path: &Path, _grab: bool) -> Result<(), GrabError> {
        Ok(())
    }
    fn close(&mut self, _path: &Path) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pad_delivery_gates_page_input_and_always_forwards_menu() {
        assert_eq!(pad_delivery(InputEvent::Accept, true), (true, false));
        assert_eq!(pad_delivery(InputEvent::Accept, false), (false, false));
        assert_eq!(pad_delivery(InputEvent::Menu, true), (true, true));
        assert_eq!(pad_delivery(InputEvent::Menu, false), (false, true));
    }

    #[test]
    fn config_for_test_disables_real_devices_and_display() {
        let config = LauncherConfig::for_test(PathBuf::from("/tmp/x.sock"));
        assert!(!config.pad.enabled);
        assert!(!config.window.enabled);
        assert_eq!(config.socket, PathBuf::from("/tmp/x.sock"));
    }
}
