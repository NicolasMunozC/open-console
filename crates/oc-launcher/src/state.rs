//! Public interface to the page (launcher interface version 1).
//!
//! The typed state is serialized whole on every change. Optional fields are
//! omitted when absent. The page owns focus, dialogs, animation and every
//! text; this module only names the facts and the closed error-code list.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const INTERFACE_VERSION: u8 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LauncherState {
    pub version: u8,
    pub console: ConsoleInfo,
    pub locale: String,
    pub connection: ConnectionState,
    pub screen: Screen,
    pub profiles: Vec<ProfileView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<ProfileSummary>,
    pub games: Vec<GameView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub game: Option<GameStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<StateError>,
    pub pad: PadView,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsoleInfo {
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionState {
    Ok,
    Reconnecting,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Screen {
    Loading,
    Profiles,
    OpeningProfile,
    Games,
    OpeningGame,
    Playing,
    Menu,
    ClosingGame,
    ClosingProfile,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileView {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    pub status: ProfileStatus,
    #[serde(skip_serializing_if = "Option::is_none", rename = "where")]
    pub where_: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileStatus {
    Free,
    InUse,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileSummary {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameView {
    pub key: String,
    pub source: String,
    pub name: String,
    pub installed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub genres: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub developer: Option<String>,
    pub images: GameImages,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameImages {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cover: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wide: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameStatus {
    pub key: String,
    pub name: String,
    pub state: GamePhase,
    /// Additive (T11): the source's own step while opening or closing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<GameStage>,
    /// Additive (T11): 0-100, meaningful only together with `stage`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<u8>,
    /// Additive (T11): display label of the source's client, from the label
    /// table; omitted for sources without a client (such as local games).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub attention: bool,
    /// Additive (L90): the running game has no eligible window in front and
    /// the launcher is showing its waiting view.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub waiting: bool,
    /// Additive (L90): a source/game window already exists that the waiting
    /// view can show on request.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub source_window: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GamePhase {
    Opening,
    Running,
    Closing,
}

/// Additive stage values in the slot API game object (T11). Unknown values
/// are treated as absent by the wire parser.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GameStage {
    StartingClient,
    UpdatingClient,
    SigningIn,
    Syncing,
    Installing,
    PreparingGraphics,
    Launching,
    ClosingGame,
    ClosingClient,
}

impl GameStage {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "starting_client" => Some(GameStage::StartingClient),
            "updating_client" => Some(GameStage::UpdatingClient),
            "signing_in" => Some(GameStage::SigningIn),
            "syncing" => Some(GameStage::Syncing),
            "installing" => Some(GameStage::Installing),
            "preparing_graphics" => Some(GameStage::PreparingGraphics),
            "launching" => Some(GameStage::Launching),
            "closing_game" => Some(GameStage::ClosingGame),
            "closing_client" => Some(GameStage::ClosingClient),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            GameStage::StartingClient => "starting_client",
            GameStage::UpdatingClient => "updating_client",
            GameStage::SigningIn => "signing_in",
            GameStage::Syncing => "syncing",
            GameStage::Installing => "installing",
            GameStage::PreparingGraphics => "preparing_graphics",
            GameStage::Launching => "launching",
            GameStage::ClosingGame => "closing_game",
            GameStage::ClosingClient => "closing_client",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateError {
    pub code: ErrorCode,
    pub retry: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    ConnectionLost,
    NotReady,
    GamesUnavailable,
    ProfileInUse,
    ProfileUnavailable,
    ProfileMissing,
    RestartRequired,
    ImageUpdateRequired,
    GameNotReady,
    GameMissing,
    PickFailed,
    ReleaseFailed,
    LaunchFailed,
    GameRunning,
    GameFailed,
    CloseFailed,
}

impl ErrorCode {
    pub const ALL: &'static [ErrorCode] = &[
        ErrorCode::ConnectionLost,
        ErrorCode::NotReady,
        ErrorCode::GamesUnavailable,
        ErrorCode::ProfileInUse,
        ErrorCode::ProfileUnavailable,
        ErrorCode::ProfileMissing,
        ErrorCode::RestartRequired,
        ErrorCode::ImageUpdateRequired,
        ErrorCode::GameNotReady,
        ErrorCode::GameMissing,
        ErrorCode::PickFailed,
        ErrorCode::ReleaseFailed,
        ErrorCode::LaunchFailed,
        ErrorCode::GameRunning,
        ErrorCode::GameFailed,
        ErrorCode::CloseFailed,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ErrorCode::ConnectionLost => "connection_lost",
            ErrorCode::NotReady => "not_ready",
            ErrorCode::GamesUnavailable => "games_unavailable",
            ErrorCode::ProfileInUse => "profile_in_use",
            ErrorCode::ProfileUnavailable => "profile_unavailable",
            ErrorCode::ProfileMissing => "profile_missing",
            ErrorCode::RestartRequired => "restart_required",
            ErrorCode::ImageUpdateRequired => "image_update_required",
            ErrorCode::GameNotReady => "game_not_ready",
            ErrorCode::GameMissing => "game_missing",
            ErrorCode::PickFailed => "pick_failed",
            ErrorCode::ReleaseFailed => "release_failed",
            ErrorCode::LaunchFailed => "launch_failed",
            ErrorCode::GameRunning => "game_running",
            ErrorCode::GameFailed => "game_failed",
            ErrorCode::CloseFailed => "close_failed",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PadView {
    pub connected: bool,
}

/// Actions from the page. An action that does not fit the current screen or
/// connection is ignored by the flow.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Action {
    PickProfile { id: String },
    LeaveProfile,
    Launch { key: String },
    CancelOpening,
    ShowSource,
    OpenMenu,
    ResumeGame,
    CloseGame,
    Retry,
    DismissError,
}

/// Pad input events delivered to the page only while the launcher is in
/// front, with repeats already applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputEvent {
    Up,
    Down,
    Left,
    Right,
    Accept,
    Back,
    Prev,
    Next,
    Menu,
}

impl InputEvent {
    pub fn parse_wire(value: &str) -> Option<Self> {
        match value {
            "up" => Some(InputEvent::Up),
            "down" => Some(InputEvent::Down),
            "left" => Some(InputEvent::Left),
            "right" => Some(InputEvent::Right),
            "accept" => Some(InputEvent::Accept),
            "back" => Some(InputEvent::Back),
            "prev" => Some(InputEvent::Prev),
            "next" => Some(InputEvent::Next),
            "menu" => Some(InputEvent::Menu),
            _ => None,
        }
    }
}

/// Parse one page action as the Tauri host receives it (`launcher_send`):
/// `arg` is omitted/`null` for actions without arguments. Unknown actions,
/// wrong or oversized arguments return `None` so the host ignores them without
/// touching launcher state.
pub fn parse_page_action(action: &str, arg: Option<&Value>) -> Option<Action> {
    const MAX_ARG_BYTES: usize = 4096;
    fn text_arg(arg: Option<&Value>, max: usize) -> Option<&str> {
        let value = arg?.as_str()?;
        if value.is_empty() || value.len() > max || value.chars().any(|c| c.is_control()) {
            return None;
        }
        Some(value)
    }
    match action {
        "pick_profile" => Some(Action::PickProfile {
            id: text_arg(arg, crate::wire::MAX_ID_BYTES + 32)?.to_string(),
        }),
        "launch" => Some(Action::Launch {
            key: text_arg(arg, MAX_ARG_BYTES)?.to_string(),
        }),
        "leave_profile" => Some(Action::LeaveProfile),
        "cancel_opening" => Some(Action::CancelOpening),
        "show_source" => Some(Action::ShowSource),
        "open_menu" => Some(Action::OpenMenu),
        "resume_game" => Some(Action::ResumeGame),
        "close_game" => Some(Action::CloseGame),
        "retry" => Some(Action::Retry),
        "dismiss_error" => Some(Action::DismissError),
        _ => None,
    }
}
