//! Pure launcher flow state machine: events in, state and effects out.
//!
//! No I/O, no clock and no threads live here, so every screen transition can
//! be tested exhaustively and with randomized event sequences.

use crate::state::*;
use crate::windows::WindowIntent;
use crate::wire::*;

/// Games in the focus neighbourhood get their details requested first.
pub const FOCUS_NEIGHBOURHOOD: usize = 5;

/// Source display labels for the client a source may run; only this table
/// names a client (T11). A source without a row uses neutral stage text.
const SOURCE_CLIENT_LABELS: &[(&str, &str)] = &[("steam", "Steam")];

fn client_label(source: &str) -> Option<&'static str> {
    SOURCE_CLIENT_LABELS
        .iter()
        .find(|(id, _)| *id == source)
        .map(|(_, label)| *label)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiRequest {
    PickProfile { profile: String },
    LeaveProfile,
    LaunchGame { source: String, id: String },
    CloseGame,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    Api {
        token: u64,
        request: ApiRequest,
    },
    FetchGames {
        token: u64,
    },
    FetchDetails {
        token: u64,
        source: String,
        id: String,
        priority: u8,
    },
    Window(WindowIntent),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlowEvent {
    Snapshot {
        snapshot: SlotSnapshot,
        fresh: bool,
    },
    Connection(ConnectionState),
    GamesLoaded {
        token: u64,
        result: Result<Vec<WireGame>, ApiFailure>,
    },
    DetailsLoaded {
        token: u64,
        source: String,
        id: String,
        result: Result<WireGameDetail, ApiFailure>,
    },
    ApiResult {
        token: u64,
        result: Result<(), ApiFailure>,
    },
    GameEnded {
        source: String,
        id: String,
        reason: GameEndReason,
    },
    GameDetailsChanged {
        source: String,
        id: String,
    },
    Action(Action),
    Input(InputEvent),
    PadConnected(bool),
}

fn operation_failure_code(failure: &ApiFailure, fallback: ErrorCode) -> ErrorCode {
    if failure.is_connection() {
        return ErrorCode::ConnectionLost;
    }
    if failure.code.as_deref() == Some("daemon_not_ready") {
        return ErrorCode::NotReady;
    }
    fallback
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ActiveGame {
    key: String,
    source: String,
    id: String,
    name: String,
}

#[derive(Debug, Clone)]
struct GameEntry {
    source: String,
    id: String,
    key: String,
    name: String,
    installed: bool,
    detail: Option<WireGameDetail>,
    detail_token: Option<u64>,
}

#[derive(Debug, Clone)]
enum PendingKind {
    Pick {
        profile: String,
        accepted: bool,
    },
    LeaveProfile {
        accepted: bool,
    },
    Launch {
        key: String,
        source: String,
        id: String,
        accepted: bool,
    },
    CloseGame {
        accepted: bool,
    },
}

#[derive(Debug, Clone)]
struct PendingOp {
    token: u64,
    kind: PendingKind,
}

#[derive(Debug, Clone)]
enum RetryTarget {
    Pick(String),
    Leave,
    Launch { key: String },
    Close,
    FetchGames,
}

#[derive(Debug, Clone)]
struct FlowErrorState {
    code: ErrorCode,
    retry: bool,
    target: Option<RetryTarget>,
}

pub struct Flow {
    locale: String,
    connection: ConnectionState,
    ready: bool,
    console_name: String,
    profiles: Vec<WireProfile>,
    session_profile: Option<String>,
    session_game: Option<WireGameState>,
    session_state: String,
    games: Vec<GameEntry>,
    games_profile: Option<String>,
    games_loading_token: Option<u64>,
    detail_tokens: Vec<((String, String), u64)>,
    pending_op: Option<PendingOp>,
    screen: Screen,
    error: Option<FlowErrorState>,
    pad_connected: bool,
    leave_after_game: bool,
    cancel_requested: bool,
    player_close_requested: bool,
    game_ref: Option<ActiveGame>,
    failed_candidate: Option<ActiveGame>,
    next_token: u64,
}

impl Flow {
    pub fn new(locale: impl Into<String>) -> Self {
        Self {
            locale: locale.into(),
            connection: ConnectionState::Reconnecting,
            ready: false,
            console_name: String::new(),
            profiles: Vec::new(),
            session_profile: None,
            session_game: None,
            session_state: "idle".into(),
            games: Vec::new(),
            games_profile: None,
            games_loading_token: None,
            detail_tokens: Vec::new(),
            pending_op: None,
            screen: Screen::Loading,
            error: None,
            pad_connected: false,
            leave_after_game: false,
            cancel_requested: false,
            player_close_requested: false,
            game_ref: None,
            failed_candidate: None,
            next_token: 1,
        }
    }

    fn token(&mut self) -> u64 {
        let token = self.next_token;
        self.next_token += 1;
        token
    }

    pub fn handle(&mut self, event: FlowEvent) -> Vec<Effect> {
        let mut emit = Vec::new();
        match event {
            FlowEvent::Snapshot { snapshot, fresh } => {
                self.on_snapshot(snapshot, fresh, &mut emit);
            }
            FlowEvent::Connection(state) => self.on_connection(state, &mut emit),
            FlowEvent::GamesLoaded { token, result } => {
                self.on_games_loaded(token, result, &mut emit);
            }
            FlowEvent::DetailsLoaded {
                token,
                source,
                id,
                result,
            } => self.on_details_loaded(token, &source, &id, result, &mut emit),
            FlowEvent::ApiResult { token, result } => self.on_api_result(token, result, &mut emit),
            FlowEvent::GameEnded { source, id, reason } => {
                self.on_game_ended(&source, &id, reason, &mut emit);
            }
            FlowEvent::GameDetailsChanged { source, id } => {
                self.on_game_details_changed(&source, &id, &mut emit);
            }
            FlowEvent::Action(action) => self.on_action(action, &mut emit),
            FlowEvent::Input(input) => self.on_input(input, &mut emit),
            FlowEvent::PadConnected(connected) => {
                self.pad_connected = connected;
            }
        }
        emit
    }

    pub fn has_open_game(&self) -> bool {
        self.session_game.is_some() || self.game_ref.is_some()
    }

    fn requested_close(&self) -> bool {
        self.player_close_requested
            || self.leave_after_game
            || self.cancel_requested
            || matches!(
                &self.pending_op,
                Some(PendingOp {
                    kind: PendingKind::CloseGame { .. },
                    ..
                })
            )
    }

    fn clean_profiles(profiles: Vec<WireProfile>) -> Vec<WireProfile> {
        profiles
            .into_iter()
            .take(MAX_PROFILES)
            .map(|mut p| {
                p.id = clean_text(&p.id, MAX_ID_BYTES + 32);
                p.name = clean_text(&p.name, MAX_NAME_BYTES);
                p.console_name = p.console_name.map(|s| clean_text(&s, MAX_WHERE_BYTES));
                p.message = p.message.map(|s| clean_text(&s, MAX_MESSAGE_BYTES));
                p
            })
            .collect()
    }

    fn active_profile(&self) -> Option<String> {
        if self.session_state == "idle" {
            None
        } else {
            self.session_profile.clone()
        }
    }

    fn on_snapshot(&mut self, snapshot: SlotSnapshot, fresh: bool, emit: &mut Vec<Effect>) {
        let prev_profile = self.active_profile();
        let prev_game = self.session_game.clone();

        self.ready = snapshot.ready;
        self.console_name = clean_text(&snapshot.console_name, MAX_CONSOLE_BYTES);
        self.profiles = Self::clean_profiles(snapshot.profiles);
        self.session_state = clean_text(&snapshot.session.state, 32);
        self.session_profile = snapshot
            .session
            .profile
            .map(|s| clean_text(&s, MAX_ID_BYTES + 32));
        self.session_game = snapshot.session.game.map(|mut g| {
            g.source = clean_text(&g.source, MAX_SOURCE_BYTES);
            g.id = clean_text(&g.id, MAX_ID_BYTES);
            g.name = g.name.map(|n| clean_text(&n, MAX_NAME_BYTES));
            g
        });

        if fresh {
            // Fresh snapshot after start/reconnect: rebuild everything except
            // a failure candidate remembered across the reconnect (it only
            // becomes an error if the matching failed ended event arrives).
            self.pending_op = None;
            self.cancel_requested = false;
            self.leave_after_game = false;
            self.error = None;
            if self.session_game.is_none() {
                self.player_close_requested = false;
            }
            self.clear_games();
            self.game_ref = None;
            self.screen = Screen::Loading;
        }

        if !self.ready {
            if fresh || self.screen == Screen::Loading {
                self.screen = Screen::Loading;
            }
            return;
        }

        let new_profile = self.active_profile();
        let profile_changed = new_profile != prev_profile;

        // Keep the active game reference in sync with the snapshot.
        if let Some(g) = self.session_game.clone() {
            let name = self
                .game_name_for(&g.source, &g.id)
                .or(g.name.clone())
                .unwrap_or_else(|| g.id.clone());
            self.game_ref = Some(ActiveGame {
                key: make_game_key(&g.source, &g.id),
                source: g.source,
                id: g.id,
                name: clean_text(&name, MAX_NAME_BYTES),
            });
            self.failed_candidate = None;
        }

        if fresh {
            self.derive_from_snapshot(emit);
            return;
        }

        let _ = prev_game;

        if profile_changed {
            let release_in_flight = matches!(
                &self.pending_op,
                Some(PendingOp {
                    kind: PendingKind::LeaveProfile { accepted: false },
                    ..
                })
            );
            if !release_in_flight {
                self.pending_op = None;
                self.leave_after_game = false;
            }
            self.cancel_requested = false;
            self.clear_games();
            if new_profile.is_none() {
                self.game_ref = None;
            }
        }

        match self.screen {
            Screen::Loading => {
                if self.connection == ConnectionState::Ok {
                    self.derive_from_snapshot(emit);
                }
            }
            Screen::Profiles => {
                if self.session_game.is_some() {
                    self.enter_game_screen_from_snapshot(emit);
                } else if self.active_profile().is_some() {
                    self.enter_games(emit);
                }
            }
            Screen::OpeningProfile => {
                if self.session_game.is_some() {
                    self.pending_op = None;
                    self.enter_game_screen_from_snapshot(emit);
                } else if self.active_profile().is_some() {
                    self.pending_op = None;
                    self.enter_games(emit);
                } else {
                    let pick_in_flight = matches!(
                        &self.pending_op,
                        Some(PendingOp {
                            kind: PendingKind::Pick {
                                accepted: false,
                                ..
                            },
                            ..
                        })
                    );
                    if !pick_in_flight {
                        self.pending_op = None;
                        self.screen = Screen::Profiles;
                    }
                }
            }
            Screen::Games => {
                if self.session_game.is_some() {
                    self.enter_game_screen_from_snapshot(emit);
                } else if self.active_profile().is_none() {
                    self.screen = Screen::Profiles;
                    self.game_ref = None;
                    self.clear_games();
                } else {
                    self.ensure_games_fetch(emit);
                }
            }
            Screen::OpeningGame => match self.session_game.clone() {
                Some(g) => {
                    self.set_game_screen_from_phase(g.state, emit);
                }
                None => {
                    let launch_in_flight = matches!(
                        &self.pending_op,
                        Some(PendingOp {
                            kind: PendingKind::Launch {
                                accepted: false,
                                ..
                            },
                            ..
                        })
                    );
                    if !launch_in_flight {
                        if let Some(r) = self.game_ref.take() {
                            if !self.requested_close() {
                                self.failed_candidate = Some(r);
                            }
                        }
                        self.pending_op = None;
                        self.cancel_requested = false;
                        emit.push(Effect::Window(WindowIntent::GameEnded));
                        self.go_games_or_profiles(emit);
                    }
                }
            },
            Screen::Playing | Screen::Menu => match self.session_game.clone() {
                Some(g) => match g.state {
                    WireGamePhase::Opening => self.screen = Screen::OpeningGame,
                    WireGamePhase::Running => {}
                    WireGamePhase::Closing => self.screen = Screen::ClosingGame,
                },
                None => {
                    if let Some(r) = self.game_ref.take() {
                        if !self.requested_close() {
                            self.failed_candidate = Some(r);
                        }
                    }
                    self.pending_op = None;
                    self.cancel_requested = false;
                    emit.push(Effect::Window(WindowIntent::GameEnded));
                    self.go_games_or_profiles(emit);
                }
            },
            Screen::ClosingGame => match self.session_game.clone() {
                Some(_) => {}
                None => {
                    let launch_in_flight = matches!(
                        &self.pending_op,
                        Some(PendingOp {
                            kind: PendingKind::Launch {
                                accepted: false,
                                ..
                            },
                            ..
                        })
                    );
                    let close_in_flight = matches!(
                        &self.pending_op,
                        Some(PendingOp {
                            kind: PendingKind::CloseGame { accepted: false },
                            ..
                        })
                    );
                    if !launch_in_flight && !close_in_flight {
                        if let Some(r) = self.game_ref.take() {
                            if !self.requested_close() {
                                self.failed_candidate = Some(r);
                            }
                        }
                        self.pending_op = None;
                        self.cancel_requested = false;
                        emit.push(Effect::Window(WindowIntent::GameEnded));
                        self.after_game_gone(emit);
                    }
                }
            },
            Screen::ClosingProfile => {
                if self.active_profile().is_none() {
                    let release_in_flight = matches!(
                        &self.pending_op,
                        Some(PendingOp {
                            kind: PendingKind::LeaveProfile { accepted: false },
                            ..
                        })
                    );
                    if !release_in_flight {
                        self.pending_op = None;
                        self.leave_after_game = false;
                        self.cancel_requested = false;
                        self.game_ref = None;
                        self.screen = Screen::Profiles;
                    }
                } else if self.pending_op.is_none() {
                    self.start_release_profile(emit);
                }
            }
            Screen::Error => {
                if self.session_game.is_none() {
                    self.game_ref = None;
                }
            }
        }
    }

    fn derive_from_snapshot(&mut self, emit: &mut Vec<Effect>) {
        self.error = None;
        if self.session_game.is_some() {
            self.enter_game_screen_from_snapshot(emit);
        } else if self.session_profile.is_some() {
            self.game_ref = None;
            self.enter_games(emit);
        } else {
            self.game_ref = None;
            self.clear_games();
            self.screen = Screen::Profiles;
        }
    }

    fn enter_game_screen_from_snapshot(&mut self, emit: &mut Vec<Effect>) {
        if let Some(g) = self.session_game.clone() {
            let phase = g.state;
            self.set_game_screen_from_phase(phase, emit);
        }
    }

    fn set_game_screen_from_phase(&mut self, phase: WireGamePhase, emit: &mut Vec<Effect>) {
        self.screen = match phase {
            WireGamePhase::Opening => Screen::OpeningGame,
            WireGamePhase::Running => Screen::Playing,
            WireGamePhase::Closing => Screen::ClosingGame,
        };
        if self.active_profile().is_some() {
            self.ensure_games_fetch(emit);
        }
    }

    pub fn session_phase(&self) -> Option<WireGamePhase> {
        self.session_game.as_ref().map(|g| g.state)
    }

    fn enter_games(&mut self, emit: &mut Vec<Effect>) {
        self.game_ref = None;
        self.screen = Screen::Games;
        self.ensure_games_fetch(emit);
    }

    fn go_games_or_profiles(&mut self, emit: &mut Vec<Effect>) {
        if self.session_game.is_some() {
            self.enter_game_screen_from_snapshot(emit);
        } else if self.active_profile().is_some() {
            self.enter_games(emit);
        } else {
            self.game_ref = None;
            self.clear_games();
            self.screen = Screen::Profiles;
        }
    }

    fn after_game_gone(&mut self, emit: &mut Vec<Effect>) {
        self.player_close_requested = false;
        if self.leave_after_game {
            self.leave_after_game = false;
            if self.active_profile().is_some() {
                self.start_release_profile(emit);
            } else {
                self.screen = Screen::Profiles;
            }
        } else {
            self.go_games_or_profiles(emit);
        }
    }

    fn clear_games(&mut self) {
        self.games.clear();
        self.games_profile = None;
        self.games_loading_token = None;
        self.detail_tokens.clear();
    }

    fn ensure_games_fetch(&mut self, emit: &mut Vec<Effect>) {
        let Some(profile) = self.active_profile() else {
            return;
        };
        if self.games_profile.as_deref() == Some(profile.as_str()) {
            return;
        }
        self.games.clear();
        self.detail_tokens.clear();
        self.games_profile = Some(profile);
        self.start_games_fetch(emit);
    }

    fn start_games_fetch(&mut self, emit: &mut Vec<Effect>) {
        if self.active_profile().is_none() {
            return;
        }
        let token = self.token();
        self.games_loading_token = Some(token);
        emit.push(Effect::FetchGames { token });
    }

    fn game_name_for(&self, source: &str, id: &str) -> Option<String> {
        self.games
            .iter()
            .find(|g| g.source == source && g.id == id)
            .map(|g| g.name.clone())
    }

    fn on_connection(&mut self, state: ConnectionState, emit: &mut Vec<Effect>) {
        self.connection = state;
        if state == ConnectionState::Reconnecting {
            let was_waiting = matches!(
                self.screen,
                Screen::OpeningProfile
                    | Screen::OpeningGame
                    | Screen::ClosingGame
                    | Screen::ClosingProfile
            );
            let close_requested = self.requested_close();
            self.pending_op = None;
            self.cancel_requested = false;
            self.leave_after_game = false;
            self.games_loading_token = None;
            self.detail_tokens.clear();
            if close_requested {
                self.failed_candidate = None;
            } else if let Some(r) = self.game_ref.clone() {
                // Keep the candidate across a reconnect so a late failed end
                // still becomes GameFailed even if the fresh snapshot already
                // dropped the game.
                self.failed_candidate = Some(r);
            }
            if was_waiting {
                self.screen = Screen::Loading;
                self.game_ref = None;
            }
            let _ = emit;
        }
    }

    fn on_games_loaded(
        &mut self,
        token: u64,
        result: Result<Vec<WireGame>, ApiFailure>,
        emit: &mut Vec<Effect>,
    ) {
        if self.games_loading_token != Some(token) {
            return;
        }
        self.games_loading_token = None;
        match result {
            Ok(list) => {
                self.games = list
                    .into_iter()
                    .map(|g| {
                        let key = make_game_key(&g.source, &g.id);
                        GameEntry {
                            source: g.source,
                            id: g.id,
                            key,
                            name: clean_text(&g.name, MAX_NAME_BYTES),
                            installed: g.fully_installed,
                            detail: None,
                            detail_token: None,
                        }
                    })
                    .collect();
                if let Some(r) = &mut self.game_ref {
                    if let Some(found) = self
                        .games
                        .iter()
                        .find(|g| g.source == r.source && g.id == r.id)
                    {
                        r.name = found.name.clone();
                    }
                }
                let total = self.games.len();
                let mut details = Vec::new();
                for idx in 0..total {
                    let (source, id) = (self.games[idx].source.clone(), self.games[idx].id.clone());
                    let token = self.token();
                    self.games[idx].detail_token = Some(token);
                    self.detail_tokens
                        .push(((source.clone(), id.clone()), token));
                    details.push((
                        token,
                        source,
                        id,
                        if idx < FOCUS_NEIGHBOURHOOD { 0 } else { 1 },
                    ));
                }
                for (token, source, id, priority) in details {
                    emit.push(Effect::FetchDetails {
                        token,
                        source,
                        id,
                        priority,
                    });
                }
            }
            Err(_) => {
                self.games.clear();
                self.games_profile = None;
                self.detail_tokens.clear();
                if self.screen == Screen::Games || self.screen == Screen::Loading {
                    self.set_error(
                        ErrorCode::GamesUnavailable,
                        true,
                        Some(RetryTarget::FetchGames),
                    );
                }
            }
        }
    }

    fn on_details_loaded(
        &mut self,
        token: u64,
        source: &str,
        id: &str,
        result: Result<WireGameDetail, ApiFailure>,
        emit: &mut Vec<Effect>,
    ) {
        let _ = emit;
        let Some(entry) = self
            .games
            .iter_mut()
            .find(|g| g.source == source && g.id == id)
        else {
            return;
        };
        if entry.detail_token != Some(token) {
            return;
        }
        entry.detail_token = None;
        match result {
            Ok(detail) => {
                entry.detail = Some(detail);
            }
            Err(_) => {
                // Details are optional: a failure leaves the game name-only
                // and never changes the screen.
            }
        }
    }

    fn on_game_details_changed(&mut self, source: &str, id: &str, emit: &mut Vec<Effect>) {
        let Some(idx) = self
            .games
            .iter()
            .position(|g| g.source == source && g.id == id)
        else {
            return;
        };
        let token = self.token();
        self.games[idx].detail_token = Some(token);
        self.detail_tokens
            .push(((source.to_string(), id.to_string()), token));
        emit.push(Effect::FetchDetails {
            token,
            source: source.to_string(),
            id: id.to_string(),
            priority: 0,
        });
    }

    fn on_api_result(
        &mut self,
        token: u64,
        result: Result<(), ApiFailure>,
        emit: &mut Vec<Effect>,
    ) {
        let Some(pending) = self.pending_op.clone() else {
            return;
        };
        if pending.token != token {
            return;
        }
        match pending.kind {
            PendingKind::Pick { profile, .. } => match result {
                Ok(()) => {
                    if self.active_profile().is_some() {
                        self.pending_op = None;
                        self.enter_games(emit);
                    } else if let Some(PendingOp {
                        kind: PendingKind::Pick { accepted, .. },
                        ..
                    }) = &mut self.pending_op
                    {
                        *accepted = true;
                    }
                }
                Err(failure) => {
                    self.pending_op = None;
                    self.game_ref = None;
                    let code = match failure.code.as_deref() {
                        Some("profile_in_use") => ErrorCode::ProfileInUse,
                        Some("profile_may_be_in_use")
                        | Some("profile_not_found")
                        | Some("legacy_profile_layer") => ErrorCode::ProfileUnavailable,
                        Some("profile_home_missing") => ErrorCode::ProfileMissing,
                        Some("profile_not_mounted") | Some("helper_profile_not_mounted") => {
                            ErrorCode::RestartRequired
                        }
                        Some("contract_mismatch") => ErrorCode::ImageUpdateRequired,
                        _ => operation_failure_code(&failure, ErrorCode::PickFailed),
                    };
                    let retry = !matches!(
                        code,
                        ErrorCode::ProfileUnavailable
                            | ErrorCode::ProfileMissing
                            | ErrorCode::RestartRequired
                            | ErrorCode::ImageUpdateRequired
                    );
                    self.set_error(code, retry, Some(RetryTarget::Pick(profile)));
                }
            },
            PendingKind::LeaveProfile { .. } => match result {
                Ok(()) => {
                    if self.active_profile().is_none() {
                        self.pending_op = None;
                        self.leave_after_game = false;
                        self.game_ref = None;
                        self.screen = Screen::Profiles;
                    } else if let Some(PendingOp {
                        kind: PendingKind::LeaveProfile { accepted },
                        ..
                    }) = &mut self.pending_op
                    {
                        *accepted = true;
                    }
                }
                Err(failure) => {
                    self.pending_op = None;
                    let _ = emit;
                    let code = operation_failure_code(&failure, ErrorCode::ReleaseFailed);
                    self.set_error(code, true, Some(RetryTarget::Leave));
                }
            },
            PendingKind::Launch {
                key, source, id, ..
            } => match result {
                Ok(()) => {
                    if self.cancel_requested {
                        self.cancel_requested = false;
                        self.send_close_op(emit);
                    } else if self.session_game.is_some() {
                        self.pending_op = None;
                        let phase = self.session_game.as_ref().unwrap().state;
                        self.set_game_screen_from_phase(phase, emit);
                    } else if let Some(PendingOp {
                        kind: PendingKind::Launch { accepted, .. },
                        ..
                    }) = &mut self.pending_op
                    {
                        *accepted = true;
                    }
                }
                Err(failure) => {
                    self.pending_op = None;
                    if self.cancel_requested {
                        self.cancel_requested = false;
                        if self.session_game.is_none() {
                            self.game_ref = None;
                            self.go_games_or_profiles(emit);
                        } else {
                            self.send_close_op(emit);
                        }
                    } else if self.session_game.is_some() {
                        // The snapshot is authoritative: a game exists.
                    } else {
                        self.game_ref = None;
                        let code = match failure.code.as_deref() {
                            Some("game_running") => ErrorCode::GameRunning,
                            Some("launch_requires_active")
                            | Some("console_not_active")
                            | Some("profile_not_found")
                            | Some("profile_may_be_in_use")
                            | Some("legacy_profile_layer") => ErrorCode::ProfileUnavailable,
                            Some("profile_home_missing") => ErrorCode::ProfileMissing,
                            Some("profile_not_mounted")
                            | Some("helper_profile_not_mounted")
                            | Some("game_not_available") => ErrorCode::RestartRequired,
                            Some("contract_mismatch") => ErrorCode::ImageUpdateRequired,
                            Some("game_not_ready") | Some("game_not_pending") => {
                                ErrorCode::GameNotReady
                            }
                            Some("game_not_found")
                            | Some("invalid_game_source")
                            | Some("invalid_game_id") => ErrorCode::GameMissing,
                            _ => operation_failure_code(&failure, ErrorCode::LaunchFailed),
                        };
                        let retry = !matches!(
                            code,
                            ErrorCode::GameRunning
                                | ErrorCode::ProfileUnavailable
                                | ErrorCode::ProfileMissing
                                | ErrorCode::RestartRequired
                                | ErrorCode::ImageUpdateRequired
                                | ErrorCode::GameNotReady
                                | ErrorCode::GameMissing
                        );
                        let target = if retry {
                            Some(RetryTarget::Launch { key: key.clone() })
                        } else {
                            None
                        };
                        let _ = (&source, &id);
                        self.set_error(code, retry, target);
                    }
                }
            },
            PendingKind::CloseGame { .. } => match result {
                Ok(()) => {
                    if self.session_game.is_none() {
                        self.pending_op = None;
                        self.cancel_requested = false;
                        self.game_ref = None;
                        emit.push(Effect::Window(WindowIntent::GameEnded));
                        self.after_game_gone(emit);
                    } else if let Some(PendingOp {
                        kind: PendingKind::CloseGame { accepted },
                        ..
                    }) = &mut self.pending_op
                    {
                        *accepted = true;
                    }
                }
                Err(failure) => {
                    self.pending_op = None;
                    if self.leave_after_game {
                        let code = operation_failure_code(&failure, ErrorCode::ReleaseFailed);
                        self.set_error(code, true, Some(RetryTarget::Leave));
                    } else {
                        let code = operation_failure_code(&failure, ErrorCode::CloseFailed);
                        self.set_error(code, true, Some(RetryTarget::Close));
                    }
                }
            },
        }
    }

    fn on_game_ended(
        &mut self,
        source: &str,
        id: &str,
        reason: GameEndReason,
        emit: &mut Vec<Effect>,
    ) {
        let current = self
            .session_game
            .as_ref()
            .map(|g| (g.source.clone(), g.id.clone()))
            .or_else(|| {
                self.game_ref
                    .as_ref()
                    .map(|g| (g.source.clone(), g.id.clone()))
            });
        let matches_current = matches!(&current, Some((s, i)) if s == source && i == id);
        let close_requested = self.requested_close();

        if !matches_current {
            if let Some(candidate) = self.failed_candidate.clone() {
                if candidate.source == source && candidate.id == id {
                    self.failed_candidate = None;
                    if reason == GameEndReason::Failed
                        && !close_requested
                        && self.screen == Screen::Games
                        && self.error.is_none()
                    {
                        self.game_ref = None;
                        emit.push(Effect::Window(WindowIntent::GameEnded));
                        self.set_error(
                            ErrorCode::GameFailed,
                            true,
                            Some(RetryTarget::Launch { key: candidate.key }),
                        );
                    }
                }
            }
            return;
        }

        let key = self
            .game_ref
            .as_ref()
            .map(|r| r.key.clone())
            .or_else(|| Some(make_game_key(source, id)));
        let close_in_flight = matches!(
            &self.pending_op,
            Some(PendingOp {
                kind: PendingKind::CloseGame { accepted: false },
                ..
            })
        );
        self.session_game = None;
        if close_in_flight {
            // Our close request is still unanswered; keep waiting for its
            // result before leaving games/profiles or sending the next
            // console operation (ocd still holds the console until then).
            self.cancel_requested = false;
            self.failed_candidate = None;
            if !matches!(
                self.screen,
                Screen::ClosingGame | Screen::ClosingProfile | Screen::Error
            ) {
                self.screen = Screen::ClosingGame;
            }
            return;
        }
        if !matches!(
            &self.pending_op,
            Some(PendingOp {
                kind: PendingKind::LeaveProfile { .. } | PendingKind::Pick { .. },
                ..
            })
        ) {
            self.pending_op = None;
        }
        self.cancel_requested = false;
        self.failed_candidate = None;

        if reason == GameEndReason::Failed && !close_requested {
            self.game_ref = None;
            emit.push(Effect::Window(WindowIntent::GameEnded));
            if self.screen == Screen::Error {
                return;
            }
            let target = key.map(|key| RetryTarget::Launch { key });
            self.set_error(ErrorCode::GameFailed, true, target);
            return;
        }

        self.game_ref = None;
        emit.push(Effect::Window(WindowIntent::GameEnded));
        if self.screen == Screen::Error {
            return;
        }
        if self.screen == Screen::ClosingProfile {
            return;
        }
        self.after_game_gone(emit);
    }

    fn on_input(&mut self, input: InputEvent, emit: &mut Vec<Effect>) {
        if input != InputEvent::Menu {
            return;
        }
        match self.screen {
            Screen::Playing => self.open_menu(emit),
            Screen::Menu => {
                self.screen = Screen::Playing;
                emit.push(Effect::Window(WindowIntent::ResumeGame));
            }
            _ => {
                emit.push(Effect::Window(WindowIntent::LauncherFront));
            }
        }
    }

    fn open_menu(&mut self, emit: &mut Vec<Effect>) {
        if self
            .session_game
            .as_ref()
            .map(|g| g.state == WireGamePhase::Running)
            .unwrap_or(false)
        {
            self.screen = Screen::Menu;
            emit.push(Effect::Window(WindowIntent::MenuOpened));
        }
    }

    fn on_action(&mut self, action: Action, emit: &mut Vec<Effect>) {
        // Actions that do not fit the current screen (or are not enabled) are
        // ignored without changing anything.
        let fits = match &action {
            Action::PickProfile { .. } => self.screen == Screen::Profiles,
            Action::LeaveProfile => {
                matches!(self.screen, Screen::Games | Screen::Playing | Screen::Menu)
            }
            Action::Launch { .. } => self.screen == Screen::Games,
            Action::CancelOpening => {
                self.screen == Screen::OpeningGame
                    && self
                        .session_game
                        .as_ref()
                        .map(|g| g.state == WireGamePhase::Opening)
                        .unwrap_or(true)
            }
            Action::ShowSource => {
                self.screen == Screen::OpeningGame
                    || (self.screen == Screen::Playing
                        && self
                            .session_game
                            .as_ref()
                            .map(|g| g.state == WireGamePhase::Running)
                            .unwrap_or(false))
            }
            Action::OpenMenu => {
                self.screen == Screen::Playing
                    && self
                        .session_game
                        .as_ref()
                        .map(|g| g.state == WireGamePhase::Running)
                        .unwrap_or(false)
            }
            Action::ResumeGame => self.screen == Screen::Menu,
            Action::CloseGame => self.screen == Screen::Menu,
            Action::Retry => {
                self.screen == Screen::Error
                    && self.error.as_ref().map(|e| e.retry).unwrap_or(false)
            }
            Action::DismissError => self.screen == Screen::Error,
        };
        if !fits {
            return;
        }

        match &action {
            Action::ShowSource => {
                emit.push(Effect::Window(WindowIntent::ShowSource));
            }
            Action::OpenMenu => self.open_menu(emit),
            Action::ResumeGame => {
                self.screen = Screen::Playing;
                emit.push(Effect::Window(WindowIntent::ResumeGame));
            }
            Action::DismissError => {
                self.error = None;
                let was = self.screen;
                self.derive_from_snapshot(emit);
                if was == Screen::Error && self.screen == Screen::Playing {
                    emit.push(Effect::Window(WindowIntent::ResumeGame));
                }
            }
            Action::Retry => {
                let target = self.error.as_ref().and_then(|e| e.target.clone());
                self.error = None;
                match target {
                    Some(RetryTarget::Pick(profile)) => {
                        if self.connection != ConnectionState::Ok {
                            self.set_error(
                                ErrorCode::ConnectionLost,
                                true,
                                Some(RetryTarget::Pick(profile)),
                            );
                        } else if self.profiles.iter().any(|p| p.id == profile) {
                            self.start_pick(profile, emit);
                        } else {
                            self.screen = Screen::Profiles;
                        }
                    }
                    Some(RetryTarget::Leave) => {
                        if self.connection != ConnectionState::Ok {
                            self.set_error(
                                ErrorCode::ConnectionLost,
                                true,
                                Some(RetryTarget::Leave),
                            );
                        } else {
                            self.start_leave(emit);
                        }
                    }
                    Some(RetryTarget::Launch { key }) => {
                        if self.connection != ConnectionState::Ok {
                            self.set_error(
                                ErrorCode::ConnectionLost,
                                true,
                                Some(RetryTarget::Launch { key }),
                            );
                        } else if self.games.iter().any(|g| g.key == key) {
                            self.start_launch(&key, emit);
                        } else {
                            self.go_games_or_profiles(emit);
                        }
                    }
                    Some(RetryTarget::Close) => {
                        if self.connection != ConnectionState::Ok {
                            self.set_error(
                                ErrorCode::ConnectionLost,
                                true,
                                Some(RetryTarget::Close),
                            );
                        } else if self.session_game.is_some() || self.game_ref.is_some() {
                            self.send_close_op(emit);
                        } else {
                            self.go_games_or_profiles(emit);
                        }
                    }
                    Some(RetryTarget::FetchGames) => {
                        if self.connection != ConnectionState::Ok {
                            self.set_error(
                                ErrorCode::ConnectionLost,
                                true,
                                Some(RetryTarget::FetchGames),
                            );
                        } else if self.active_profile().is_some() {
                            self.games.clear();
                            self.games_profile = self.active_profile();
                            self.start_games_fetch(emit);
                            if self.session_game.is_some() {
                                self.enter_game_screen_from_snapshot(emit);
                            } else {
                                self.screen = Screen::Games;
                            }
                        } else {
                            self.screen = Screen::Profiles;
                        }
                    }
                    None => {
                        self.derive_from_snapshot(emit);
                    }
                }
            }
            Action::PickProfile { id } => {
                if !self.profiles.iter().any(|p| &p.id == id) {
                    return;
                }
                if self.connection != ConnectionState::Ok {
                    self.set_error(
                        ErrorCode::ConnectionLost,
                        true,
                        Some(RetryTarget::Pick(id.clone())),
                    );
                    return;
                }
                self.start_pick(id.clone(), emit);
            }
            Action::LeaveProfile => {
                if self.connection != ConnectionState::Ok {
                    self.set_error(ErrorCode::ConnectionLost, true, Some(RetryTarget::Leave));
                    return;
                }
                self.start_leave(emit);
            }
            Action::Launch { key } => {
                if !self.games.iter().any(|g| &g.key == key) {
                    return;
                }
                if self.connection != ConnectionState::Ok {
                    self.set_error(
                        ErrorCode::ConnectionLost,
                        true,
                        Some(RetryTarget::Launch { key: key.clone() }),
                    );
                    return;
                }
                self.start_launch(key, emit);
            }
            Action::CancelOpening => {
                if self.connection != ConnectionState::Ok {
                    self.set_error(ErrorCode::ConnectionLost, true, Some(RetryTarget::Close));
                    return;
                }
                self.cancel_opening(emit);
            }
            Action::CloseGame => {
                if self.connection != ConnectionState::Ok {
                    self.set_error(ErrorCode::ConnectionLost, true, Some(RetryTarget::Close));
                    return;
                }
                self.leave_after_game = false;
                self.cancel_requested = false;
                self.send_close_op(emit);
            }
        }
    }

    fn start_pick(&mut self, profile: String, emit: &mut Vec<Effect>) {
        self.error = None;
        self.failed_candidate = None;
        self.player_close_requested = false;
        self.screen = Screen::OpeningProfile;
        let token = self.token();
        self.pending_op = Some(PendingOp {
            token,
            kind: PendingKind::Pick {
                profile: profile.clone(),
                accepted: false,
            },
        });
        emit.push(Effect::Api {
            token,
            request: ApiRequest::PickProfile { profile },
        });
    }

    fn start_leave(&mut self, emit: &mut Vec<Effect>) {
        self.error = None;
        self.leave_after_game = true;
        if self.session_game.is_some() || self.game_ref.is_some() {
            self.cancel_requested = false;
            self.send_close_op(emit);
        } else {
            self.start_release_profile(emit);
        }
    }

    fn start_release_profile(&mut self, emit: &mut Vec<Effect>) {
        self.screen = Screen::ClosingProfile;
        let token = self.token();
        self.pending_op = Some(PendingOp {
            token,
            kind: PendingKind::LeaveProfile { accepted: false },
        });
        emit.push(Effect::Api {
            token,
            request: ApiRequest::LeaveProfile,
        });
    }

    fn send_close_op(&mut self, emit: &mut Vec<Effect>) {
        self.player_close_requested = true;
        self.screen = Screen::ClosingGame;
        let token = self.token();
        self.pending_op = Some(PendingOp {
            token,
            kind: PendingKind::CloseGame { accepted: false },
        });
        emit.push(Effect::Api {
            token,
            request: ApiRequest::CloseGame,
        });
    }

    fn start_launch(&mut self, key: &str, emit: &mut Vec<Effect>) {
        let Some(entry) = self.games.iter().find(|g| g.key == key).cloned() else {
            return;
        };
        self.error = None;
        self.failed_candidate = None;
        self.player_close_requested = false;
        self.cancel_requested = false;
        self.leave_after_game = false;
        self.game_ref = Some(ActiveGame {
            key: entry.key.clone(),
            source: entry.source.clone(),
            id: entry.id.clone(),
            name: entry.name.clone(),
        });
        self.screen = Screen::OpeningGame;
        let token = self.token();
        self.pending_op = Some(PendingOp {
            token,
            kind: PendingKind::Launch {
                key: entry.key,
                source: entry.source.clone(),
                id: entry.id.clone(),
                accepted: false,
            },
        });
        emit.push(Effect::Api {
            token,
            request: ApiRequest::LaunchGame {
                source: entry.source,
                id: entry.id,
            },
        });
    }

    fn cancel_opening(&mut self, emit: &mut Vec<Effect>) {
        match &mut self.pending_op {
            Some(PendingOp {
                kind:
                    PendingKind::Launch {
                        accepted: false, ..
                    },
                ..
            }) => {
                // The launch request is still in flight; close only after its
                // result (ocd allows one operation at a time per console).
                self.cancel_requested = true;
                self.player_close_requested = true;
                self.screen = Screen::ClosingGame;
            }
            Some(PendingOp {
                kind: PendingKind::Launch { accepted: true, .. },
                ..
            }) => {
                self.pending_op = None;
                self.cancel_requested = false;
                self.send_close_op(emit);
            }
            _ => {
                self.cancel_requested = false;
                self.send_close_op(emit);
            }
        }
        self.leave_after_game = false;
    }

    fn set_error(&mut self, code: ErrorCode, retry: bool, target: Option<RetryTarget>) {
        self.pending_op = None;
        self.error = Some(FlowErrorState {
            code,
            retry,
            target,
        });
        self.screen = Screen::Error;
    }

    pub fn state(&self) -> LauncherState {
        let profiles = self
            .profiles
            .iter()
            .map(|p| {
                let (status, where_) = match p.state {
                    WireProfileState::Free => (ProfileStatus::Free, None),
                    WireProfileState::InUse => {
                        let where_ = p.console_name.clone().or_else(|| {
                            p.message.as_deref().and_then(|m| {
                                m.strip_prefix("en uso en ")
                                    .map(|s| clean_text(s, MAX_WHERE_BYTES))
                            })
                        });
                        (ProfileStatus::InUse, where_)
                    }
                    WireProfileState::Conflict | WireProfileState::Unknown => {
                        (ProfileStatus::Unavailable, None)
                    }
                };
                ProfileView {
                    id: clean_text(&p.id, MAX_ID_BYTES + 32),
                    name: clean_text(&p.name, MAX_NAME_BYTES),
                    image: None,
                    status,
                    where_,
                }
            })
            .collect();

        let profile = self.active_profile().map(|id| {
            if let Some(p) = self.profiles.iter().find(|p| p.id == id) {
                ProfileSummary {
                    id: clean_text(&p.id, MAX_ID_BYTES + 32),
                    name: clean_text(&p.name, MAX_NAME_BYTES),
                    image: None,
                }
            } else {
                ProfileSummary {
                    id: clean_text(&id, MAX_ID_BYTES + 32),
                    name: clean_text(&id, MAX_NAME_BYTES),
                    image: None,
                }
            }
        });

        let games = self
            .games
            .iter()
            .map(|g| {
                let mut images = GameImages::default();
                let mut description = None;
                let mut genres = None;
                let mut developer = None;
                if let Some(detail) = &g.detail {
                    description = detail.description.clone();
                    genres = detail.genres.clone();
                    developer = detail.developer.clone();
                    if detail.images.cover {
                        images.cover = Some(image_url(&g.source, &g.id, ImageKind::Cover));
                    }
                    if detail.images.wide {
                        images.wide = Some(image_url(&g.source, &g.id, ImageKind::Wide));
                    }
                    if detail.images.logo {
                        images.logo = Some(image_url(&g.source, &g.id, ImageKind::Logo));
                    }
                }
                GameView {
                    key: g.key.clone(),
                    source: clean_text(&g.source, MAX_SOURCE_BYTES),
                    name: clean_text(&g.name, MAX_NAME_BYTES),
                    installed: g.installed,
                    description,
                    genres,
                    developer,
                    images,
                }
            })
            .collect();

        let show_game = matches!(
            self.screen,
            Screen::OpeningGame | Screen::Playing | Screen::Menu | Screen::ClosingGame
        ) || (self.screen == Screen::Error && self.session_game.is_some());

        let game = if show_game {
            let reference = self.game_ref.clone().or_else(|| {
                self.session_game.as_ref().map(|g| ActiveGame {
                    key: make_game_key(&g.source, &g.id),
                    source: g.source.clone(),
                    id: g.id.clone(),
                    name: g.name.clone().unwrap_or_else(|| g.id.clone()),
                })
            });
            reference.map(|r| {
                let state = match self.screen {
                    Screen::OpeningGame => GamePhase::Opening,
                    Screen::ClosingGame => GamePhase::Closing,
                    Screen::Playing | Screen::Menu => GamePhase::Running,
                    _ => match self
                        .session_game
                        .as_ref()
                        .map(|g| g.state)
                        .unwrap_or(WireGamePhase::Running)
                    {
                        WireGamePhase::Opening => GamePhase::Opening,
                        WireGamePhase::Running => GamePhase::Running,
                        WireGamePhase::Closing => GamePhase::Closing,
                    },
                };
                let (stage, progress) =
                    if matches!(self.screen, Screen::OpeningGame | Screen::ClosingGame) {
                        self.session_game
                            .as_ref()
                            .map(|g| (g.stage, g.progress))
                            .unwrap_or((None, None))
                    } else {
                        (None, None)
                    };
                GameStatus {
                    key: r.key,
                    name: clean_text(&r.name, MAX_NAME_BYTES),
                    state,
                    stage,
                    progress,
                    client: client_label(&r.source).map(str::to_string),
                    attention: self
                        .session_game
                        .as_ref()
                        .map(|g| g.attention)
                        .unwrap_or(false),
                    waiting: false,
                    source_window: false,
                }
            })
        } else {
            None
        };

        LauncherState {
            version: INTERFACE_VERSION,
            console: ConsoleInfo {
                name: clean_text(&self.console_name, MAX_CONSOLE_BYTES),
            },
            locale: self.locale.clone(),
            connection: self.connection,
            screen: self.screen,
            profiles,
            profile,
            games,
            game,
            error: self.error.as_ref().map(|e| StateError {
                code: e.code,
                retry: e.retry,
            }),
            pad: PadView {
                connected: self.pad_connected,
            },
        }
    }
}
