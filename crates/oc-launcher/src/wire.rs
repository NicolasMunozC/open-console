//! Isolated wire names and untrusted-text bounds for the slot API and the
//! T6b2 game-state contract.
//!
//! Every protocol name, JSON field and loose-ended event shape used against
//! `ocd` lives here, so a late naming change (for example T6b2's ended event)
//! touches this module only.

use crate::state::GameStage;
use serde_json::Value;
use std::fmt;

pub const DEFAULT_SOCKET_PATH: &str = "/run/oc-api/ocd.sock";
pub const EVENTS_PATH: &str = "/events";
pub const SESSION_PROFILE_PATH: &str = "/session/profile";
pub const SESSION_LAUNCH_PATH: &str = "/session/launch";
pub const SESSION_CLOSE_GAME_PATH: &str = "/session/close-game";
pub const GAMES_PATH: &str = "/games";

pub const MAX_PROFILES: usize = 128;
pub const MAX_GAMES: usize = 1000;
pub const MAX_ID_BYTES: usize = 128;
pub const MAX_SOURCE_BYTES: usize = 32;
pub const MAX_NAME_BYTES: usize = 256;
pub const MAX_CONSOLE_BYTES: usize = 128;
pub const MAX_WHERE_BYTES: usize = 128;
pub const MAX_MESSAGE_BYTES: usize = 256;
pub const MAX_DESCRIPTION_BYTES: usize = 2000;
pub const MAX_GENRES: usize = 16;
pub const MAX_GENRE_BYTES: usize = 64;
pub const MAX_DEVELOPER_BYTES: usize = 256;
pub const MAX_JSON_BODY: usize = 4 * 1024 * 1024;
pub const MAX_IMAGE_BYTES: usize = 10 * 1024 * 1024;
pub const MAX_WS_MESSAGE: usize = 64 * 1024;
pub const MAX_HEADER_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WireError {
    Malformed,
    TooLarge,
    TooMany,
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WireError::Malformed => write!(f, "malformed slot answer"),
            WireError::TooLarge => write!(f, "oversized slot answer"),
            WireError::TooMany => write!(f, "too many slot entries"),
        }
    }
}

impl std::error::Error for WireError {}

/// Keep untrusted text single-line-ish and bounded by bytes on a UTF-8
/// boundary. Control characters become spaces; no markup is interpreted here.
pub fn clean_text(value: &str, max_bytes: usize) -> String {
    let mut out = String::new();
    for ch in value.chars() {
        let ch = if ch.is_control() { ' ' } else { ch };
        let len = ch.len_utf8();
        if out.len() + len > max_bytes {
            break;
        }
        out.push(ch);
    }
    out
}

fn valid_id(value: &str, max: usize) -> Option<String> {
    if value.is_empty() || value.len() > max || value.chars().any(|c| c.is_control()) {
        return None;
    }
    Some(value.to_string())
}

pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn hex_decode(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks(2) {
        let hi = (pair[0] as char).to_digit(16)?;
        let lo = (pair[1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
    }
    Some(out)
}

/// Canonical key format with an explicit separator that cannot occur in hex.
pub fn make_game_key(source: &str, id: &str) -> String {
    format!(
        "g:{}:{}",
        hex_encode(source.as_bytes()),
        hex_encode(id.as_bytes())
    )
}

pub fn split_game_key(key: &str) -> Option<(String, String)> {
    let rest = key.strip_prefix("g:")?;
    let (s, i) = rest.split_once(':')?;
    let source = String::from_utf8(hex_decode(s)?).ok()?;
    let id = String::from_utf8(hex_decode(i)?).ok()?;
    if source.is_empty()
        || source.len() > MAX_SOURCE_BYTES
        || id.is_empty()
        || id.len() > MAX_ID_BYTES
    {
        return None;
    }
    Some((source, id))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageKind {
    Cover,
    Wide,
    Logo,
}

impl ImageKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ImageKind::Cover => "cover",
            ImageKind::Wide => "wide",
            ImageKind::Logo => "logo",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "cover" => Some(ImageKind::Cover),
            "wide" => Some(ImageKind::Wide),
            "logo" => Some(ImageKind::Logo),
            _ => None,
        }
    }
}

/// Opaque URL given to the page for an image; the image loader answers it.
pub fn image_url(source: &str, id: &str, kind: ImageKind) -> String {
    format!(
        "oc-image://{}/{}/{}",
        hex_encode(source.as_bytes()),
        hex_encode(id.as_bytes()),
        kind.as_str()
    )
}

pub fn parse_image_url(url: &str) -> Option<(String, String, ImageKind)> {
    let rest = url.strip_prefix("oc-image://")?;
    let mut parts = rest.split('/');
    let source_hex = parts.next()?;
    let id_hex = parts.next()?;
    let kind = ImageKind::parse(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    let source = String::from_utf8(hex_decode(source_hex)?).ok()?;
    let id = String::from_utf8(hex_decode(id_hex)?).ok()?;
    if source.is_empty()
        || source.len() > MAX_SOURCE_BYTES
        || id.is_empty()
        || id.len() > MAX_ID_BYTES
        || source.chars().any(|c| c.is_control())
        || id.chars().any(|c| c.is_control())
    {
        return None;
    }
    Some((source, id, kind))
}

/// Canonicalize an image request received by the Tauri host (`oc-image:` or
/// the Linux custom-protocol form `http://oc-image.localhost/`). Anything that
/// is not a valid opaque image URL returns `None` (the host answers 404); a
/// filesystem path or another scheme never becomes a path.
pub fn normalize_image_request(uri: &str) -> Option<String> {
    let canonical = if uri.starts_with("oc-image://") {
        uri.to_string()
    } else {
        let rest = uri.strip_prefix("http://oc-image.localhost/")?;
        format!("oc-image://{rest}")
    };
    parse_image_url(&canonical)?;
    Some(canonical)
}

fn percent_encode_segment(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for b in segment.as_bytes() {
        let ok = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~');
        if ok {
            out.push(*b as char);
        } else {
            out.push('%');
            out.push_str(&format!("{:02X}", b));
        }
    }
    out
}

pub fn game_detail_path(source: &str, id: &str) -> String {
    format!(
        "{}/{}/{}",
        GAMES_PATH,
        percent_encode_segment(source),
        percent_encode_segment(id)
    )
}

pub fn game_image_path(source: &str, id: &str, kind: ImageKind) -> String {
    format!(
        "{}/{}/{}/images/{}",
        GAMES_PATH,
        percent_encode_segment(source),
        percent_encode_segment(id),
        kind.as_str()
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireProfileState {
    Free,
    InUse,
    Conflict,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireProfile {
    pub id: String,
    pub name: String,
    pub state: WireProfileState,
    pub console_name: Option<String>,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireGamePhase {
    Opening,
    Running,
    Closing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireGameState {
    pub source: String,
    pub id: String,
    pub name: Option<String>,
    pub state: WireGamePhase,
    pub stage: Option<GameStage>,
    pub progress: Option<u8>,
    pub attention: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireSession {
    pub state: String,
    pub profile: Option<String>,
    pub game: Option<WireGameState>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotSnapshot {
    pub ready: bool,
    pub console_name: String,
    pub profiles: Vec<WireProfile>,
    pub session: WireSession,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireGame {
    pub source: String,
    pub id: String,
    pub name: String,
    pub fully_installed: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WireImages {
    pub cover: bool,
    pub wide: bool,
    pub logo: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WireGameDetail {
    pub description: Option<String>,
    pub genres: Option<Vec<String>>,
    pub developer: Option<String>,
    pub images: WireImages,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GameEndReason {
    Exited,
    Closed,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerEvent {
    Snapshot(SlotSnapshot),
    GameEnded {
        source: String,
        id: String,
        reason: GameEndReason,
    },
    GameDetails {
        source: String,
        id: String,
    },
    Ignored,
}

fn parse_profile_id(value: &Value) -> Result<String, WireError> {
    let raw = value.as_str().ok_or(WireError::Malformed)?;
    valid_id(raw, MAX_ID_BYTES + 32).ok_or(WireError::Malformed)
}

fn parse_source_id(source: &Value, id: &Value) -> Result<(String, String), WireError> {
    let s = source.as_str().ok_or(WireError::Malformed)?;
    let i = id.as_str().ok_or(WireError::Malformed)?;
    let s = valid_id(s, MAX_SOURCE_BYTES).ok_or(WireError::Malformed)?;
    let i = valid_id(i, MAX_ID_BYTES).ok_or(WireError::Malformed)?;
    Ok((s, i))
}

fn parse_game_state(value: &Value) -> Result<WireGameState, WireError> {
    let obj = value.as_object().ok_or(WireError::Malformed)?;
    let source = obj.get("source").ok_or(WireError::Malformed)?;
    let id = obj.get("id").ok_or(WireError::Malformed)?;
    let (source, id) = parse_source_id(source, id)?;
    let name = match obj.get("name") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(clean_text(s, MAX_NAME_BYTES)),
        Some(_) => return Err(WireError::Malformed),
    };
    let state = match obj.get("state").and_then(Value::as_str) {
        Some("opening") => WireGamePhase::Opening,
        Some("running") => WireGamePhase::Running,
        Some("closing") => WireGamePhase::Closing,
        _ => return Err(WireError::Malformed),
    };
    let attention = match obj.get("attention") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => return Err(WireError::Malformed),
    };
    // T11 additive fields: unknown/wrong stage and invalid/missing progress
    // simply become absent; they never make the whole snapshot malformed.
    let stage = obj
        .get("stage")
        .and_then(Value::as_str)
        .and_then(GameStage::parse);
    let progress = if stage.is_some() {
        obj.get("progress")
            .and_then(Value::as_u64)
            .and_then(|value| u8::try_from(value).ok())
            .filter(|value| *value <= 100)
    } else {
        None
    };
    Ok(WireGameState {
        source,
        id,
        name,
        state,
        stage,
        progress,
        attention,
    })
}

fn parse_profile(value: &Value) -> Result<WireProfile, WireError> {
    let obj = value.as_object().ok_or(WireError::Malformed)?;
    let id = parse_profile_id(obj.get("id").ok_or(WireError::Malformed)?)?;
    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .map(|s| clean_text(s, MAX_NAME_BYTES))
        .ok_or(WireError::Malformed)?;
    let state = match obj.get("state").and_then(Value::as_str) {
        Some("free") => WireProfileState::Free,
        Some("in_use") => WireProfileState::InUse,
        Some("conflict") => WireProfileState::Conflict,
        Some("unknown") => WireProfileState::Unknown,
        _ => return Err(WireError::Malformed),
    };
    let console_name = match obj.get("console_name") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(clean_text(s, MAX_WHERE_BYTES)),
        Some(_) => return Err(WireError::Malformed),
    };
    let message = match obj.get("message") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(clean_text(s, MAX_MESSAGE_BYTES)),
        Some(_) => return Err(WireError::Malformed),
    };
    Ok(WireProfile {
        id,
        name,
        state,
        console_name,
        message,
    })
}

fn parse_snapshot(value: &Value) -> Result<SlotSnapshot, WireError> {
    let obj = value.as_object().ok_or(WireError::Malformed)?;
    let ready = obj
        .get("ready")
        .and_then(Value::as_bool)
        .ok_or(WireError::Malformed)?;
    let console_name = obj
        .get("console_name")
        .and_then(Value::as_str)
        .map(|s| clean_text(s, MAX_CONSOLE_BYTES))
        .ok_or(WireError::Malformed)?;
    let profiles_value = obj
        .get("profiles")
        .and_then(Value::as_array)
        .ok_or(WireError::Malformed)?;
    if profiles_value.len() > MAX_PROFILES {
        return Err(WireError::TooMany);
    }
    let mut profiles = Vec::with_capacity(profiles_value.len());
    for p in profiles_value {
        profiles.push(parse_profile(p)?);
    }
    let session_obj = obj
        .get("session")
        .and_then(Value::as_object)
        .ok_or(WireError::Malformed)?;
    let state = session_obj
        .get("state")
        .and_then(Value::as_str)
        .map(|s| clean_text(s, 32))
        .ok_or(WireError::Malformed)?;
    let profile = match session_obj.get("profile") {
        None | Some(Value::Null) => None,
        Some(v) => Some(parse_profile_id(v)?),
    };
    let game = match session_obj.get("game") {
        None | Some(Value::Null) => None,
        Some(v) => Some(parse_game_state(v)?),
    };
    Ok(SlotSnapshot {
        ready,
        console_name,
        profiles,
        session: WireSession {
            state,
            profile,
            game,
        },
    })
}

fn parse_reason(value: &str) -> Option<GameEndReason> {
    match value {
        "exited" => Some(GameEndReason::Exited),
        "closed" => Some(GameEndReason::Closed),
        "failed" => Some(GameEndReason::Failed),
        _ => None,
    }
}

/// Parse one WebSocket text frame. Unknown event types are ignored so later
/// additive events do not break an older launcher.
pub fn parse_frame(text: &str) -> Result<ServerEvent, WireError> {
    if text.len() > MAX_WS_MESSAGE {
        return Err(WireError::TooLarge);
    }
    let value: Value = serde_json::from_str(text).map_err(|_| WireError::Malformed)?;
    let obj = value.as_object().ok_or(WireError::Malformed)?;
    let kind = obj.get("type").and_then(Value::as_str).unwrap_or("");
    match kind {
        "snapshot" | "state" => {
            let snapshot = obj.get("snapshot").ok_or(WireError::Malformed)?;
            Ok(ServerEvent::Snapshot(parse_snapshot(snapshot)?))
        }
        "game_details" => {
            let (source, id) = parse_source_id(
                obj.get("source").ok_or(WireError::Malformed)?,
                obj.get("id").ok_or(WireError::Malformed)?,
            )?;
            Ok(ServerEvent::GameDetails { source, id })
        }
        other
            if other == "game_ended"
                || (other.starts_with("game_")
                    && (other.contains("end") || other.contains("exit"))) =>
        {
            let (source, id) = parse_source_id(
                obj.get("source").ok_or(WireError::Malformed)?,
                obj.get("id").ok_or(WireError::Malformed)?,
            )?;
            let reason = obj
                .get("reason")
                .and_then(Value::as_str)
                .and_then(parse_reason)
                .ok_or(WireError::Malformed)?;
            Ok(ServerEvent::GameEnded { source, id, reason })
        }
        _ => Ok(ServerEvent::Ignored),
    }
}

pub fn parse_games_json(body: &[u8]) -> Result<Vec<WireGame>, WireError> {
    if body.len() > MAX_JSON_BODY {
        return Err(WireError::TooLarge);
    }
    let value: Value = serde_json::from_slice(body).map_err(|_| WireError::Malformed)?;
    let list = value
        .get("games")
        .and_then(Value::as_array)
        .ok_or(WireError::Malformed)?;
    if list.len() > MAX_GAMES {
        return Err(WireError::TooMany);
    }
    let mut games = Vec::with_capacity(list.len());
    for item in list {
        let obj = item.as_object().ok_or(WireError::Malformed)?;
        let (source, id) = parse_source_id(
            obj.get("source").ok_or(WireError::Malformed)?,
            obj.get("id").ok_or(WireError::Malformed)?,
        )?;
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .map(|s| clean_text(s, MAX_NAME_BYTES))
            .ok_or(WireError::Malformed)?;
        let fully_installed = obj
            .get("fully_installed")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        games.push(WireGame {
            source,
            id,
            name,
            fully_installed,
        });
    }
    Ok(games)
}

pub fn parse_detail_json(body: &[u8]) -> Result<WireGameDetail, WireError> {
    if body.len() > MAX_JSON_BODY {
        return Err(WireError::TooLarge);
    }
    let value: Value = serde_json::from_slice(body).map_err(|_| WireError::Malformed)?;
    let obj = value.as_object().ok_or(WireError::Malformed)?;
    let description = match obj.get("description") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(clean_text(s, MAX_DESCRIPTION_BYTES)),
        Some(_) => return Err(WireError::Malformed),
    };
    let genres = match obj.get("genres") {
        None | Some(Value::Null) => None,
        Some(Value::Array(items)) => {
            if items.len() > MAX_GENRES {
                return Err(WireError::TooMany);
            }
            let mut out = Vec::new();
            for item in items {
                let s = item.as_str().ok_or(WireError::Malformed)?;
                let cleaned = clean_text(s, MAX_GENRE_BYTES);
                if !cleaned.is_empty() {
                    out.push(cleaned);
                }
            }
            if out.is_empty() {
                None
            } else {
                Some(out)
            }
        }
        Some(_) => return Err(WireError::Malformed),
    };
    let developer = match obj.get("developer") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            let cleaned = clean_text(s, MAX_DEVELOPER_BYTES);
            (!cleaned.is_empty()).then_some(cleaned)
        }
        Some(_) => return Err(WireError::Malformed),
    };
    let mut images = WireImages::default();
    if let Some(map) = obj.get("images") {
        let map = map.as_object().ok_or(WireError::Malformed)?;
        // Only presence matters: the launcher builds its own relative path
        // from the validated source/id, never following a server URL.
        images.cover = matches!(map.get("cover"), Some(Value::String(_)));
        images.wide = matches!(map.get("wide"), Some(Value::String(_)));
        images.logo = matches!(map.get("logo"), Some(Value::String(_)));
    }
    Ok(WireGameDetail {
        description,
        genres,
        developer,
        images,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    Http,
    Timeout,
    Transport,
    Malformed,
    TooLarge,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiFailure {
    pub kind: FailureKind,
    pub status: Option<u16>,
    pub code: Option<String>,
}

impl ApiFailure {
    pub fn transport() -> Self {
        Self {
            kind: FailureKind::Transport,
            status: None,
            code: None,
        }
    }

    pub fn timeout() -> Self {
        Self {
            kind: FailureKind::Timeout,
            status: None,
            code: None,
        }
    }

    pub fn malformed() -> Self {
        Self {
            kind: FailureKind::Malformed,
            status: None,
            code: None,
        }
    }

    pub fn too_large() -> Self {
        Self {
            kind: FailureKind::TooLarge,
            status: None,
            code: None,
        }
    }

    pub fn http(status: u16, body: &[u8]) -> Self {
        let code = parse_error_code(body);
        Self {
            kind: FailureKind::Http,
            status: Some(status),
            code,
        }
    }

    pub fn is_connection(&self) -> bool {
        matches!(self.kind, FailureKind::Transport | FailureKind::Timeout)
    }
}

pub fn parse_error_code(body: &[u8]) -> Option<String> {
    if body.len() > MAX_JSON_BODY {
        return None;
    }
    let value: Value = serde_json::from_slice(body).ok()?;
    let code = value.get("error")?.get("code")?.as_str()?;
    let code = clean_text(code, 64);
    (!code.is_empty()).then_some(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_and_image_roundtrip() {
        let (s, i) = split_game_key(&make_game_key("steam", "332310")).unwrap();
        assert_eq!((s.as_str(), i.as_str()), ("steam", "332310"));
        let (s, i, k) = parse_image_url(&image_url("steam", "332310", ImageKind::Cover)).unwrap();
        assert_eq!(
            (s.as_str(), i.as_str(), k),
            ("steam", "332310", ImageKind::Cover)
        );
    }

    #[test]
    fn text_is_bounded_and_control_free() {
        let text = format!("a\u{0}b{}", "x".repeat(1000));
        let cleaned = clean_text(&text, 20);
        assert!(cleaned.len() <= 20);
        assert!(!cleaned.contains('\u{0}'));
    }
}
