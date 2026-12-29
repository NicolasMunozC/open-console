//! Allow-listed admin operations.
//!
//! The page never supplies a path or HTTP method: it names an operation and
//! this module maps it to one fixed route with validated path segments.

use crate::error::AdminError;
use serde_json::{json, Map, Value};
use std::fmt;

pub(crate) const MAX_CONSOLE_INDEX: u32 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeoutClass {
    Normal,
    Long,
    /// No overall deadline: the daemon bounds this operation itself and a
    /// dead daemon is noticed when its socket closes (EOF or reset).
    Unbounded,
}

#[derive(Clone, PartialEq)]
pub struct RequestSpec {
    pub method: &'static str,
    pub path: String,
    pub body: Option<Value>,
    pub timeout: TimeoutClass,
}

#[derive(Clone, PartialEq)]
pub enum AdminOperation {
    Status,
    Profiles,
    ProfileSaves {
        profile: String,
    },
    ImportSaves {
        profile: String,
        source: String,
        id: String,
        replace: bool,
        from: Option<String>,
    },
    Consoles,
    StartConsole {
        console: u32,
    },
    StopConsole {
        console: u32,
    },
    RecheckConsole {
        console: u32,
    },
    PickProfile {
        console: u32,
        profile: String,
    },
    ReleaseProfile {
        console: u32,
    },
    LaunchGame {
        console: u32,
        source: String,
        id: String,
    },
    CloseGame {
        console: u32,
    },
    PairingRequests {
        console: u32,
    },
    PairingPin {
        console: u32,
        pin: String,
        name: Option<String>,
        request: Option<String>,
    },
    Devices {
        console: u32,
    },
    UnpairDevice {
        console: u32,
        uuid: String,
    },
    UnpairAll {
        console: u32,
    },
    Games,
    RescanGames,
    GameDetail {
        source: String,
        id: String,
    },
    ReloadConfig,
    AddProfile {
        id: String,
        name: String,
        home: Option<String>,
    },
    AddConsole {
        name: Option<String>,
    },
    RemoveConsole {
        console: u32,
    },
    AddGame {
        id: String,
        name: String,
        dir: String,
        exe: String,
        args: Option<Vec<String>>,
        proton: Option<String>,
        no_conhost: Option<bool>,
    },
    ConfirmGame {
        id: String,
        name: String,
        dir: String,
        exe: String,
        args: Option<Vec<String>>,
        proton: Option<String>,
        no_conhost: Option<bool>,
        from: Option<String>,
        edit: bool,
    },
    RemoveGame {
        id: String,
    },
    TestGame {
        console: u32,
        id: String,
        profile: String,
    },
    TestGameResult {
        id: String,
        worked: bool,
        reason: Option<String>,
    },
}

impl AdminOperation {
    pub fn spec(&self) -> RequestSpec {
        match self {
            AdminOperation::Status => simple("GET", "/status", TimeoutClass::Normal),
            AdminOperation::Profiles => simple("GET", "/profiles", TimeoutClass::Normal),
            AdminOperation::ProfileSaves { profile } => RequestSpec {
                method: "GET",
                path: format!("/profiles/{profile}/saves"),
                body: None,
                timeout: TimeoutClass::Normal,
            },
            AdminOperation::ImportSaves {
                profile,
                source,
                id,
                replace,
                from,
            } => {
                let mut body = json!({"source": source, "id": id, "replace": replace});
                if let Some(from) = from {
                    body["from"] = json!(from);
                }
                RequestSpec {
                    method: "POST",
                    path: format!("/profiles/{profile}/import-saves"),
                    body: Some(body),
                    timeout: TimeoutClass::Unbounded,
                }
            }
            AdminOperation::Consoles => simple("GET", "/consoles", TimeoutClass::Normal),
            AdminOperation::StartConsole { console } => RequestSpec {
                method: "POST",
                path: format!("/consoles/{console}/start"),
                body: None,
                timeout: TimeoutClass::Long,
            },
            AdminOperation::StopConsole { console } => RequestSpec {
                method: "POST",
                path: format!("/consoles/{console}/stop"),
                body: None,
                timeout: TimeoutClass::Long,
            },
            AdminOperation::RecheckConsole { console } => RequestSpec {
                method: "POST",
                path: format!("/consoles/{console}/recheck"),
                body: None,
                timeout: TimeoutClass::Long,
            },
            AdminOperation::PickProfile { console, profile } => RequestSpec {
                method: "POST",
                path: format!("/consoles/{console}/profile"),
                body: Some(json!({"profile": profile})),
                timeout: TimeoutClass::Long,
            },
            AdminOperation::ReleaseProfile { console } => RequestSpec {
                method: "DELETE",
                path: format!("/consoles/{console}/profile"),
                body: None,
                timeout: TimeoutClass::Long,
            },
            AdminOperation::LaunchGame {
                console,
                source,
                id,
            } => RequestSpec {
                method: "POST",
                path: format!("/consoles/{console}/launch"),
                body: Some(json!({"source": source, "id": id})),
                timeout: TimeoutClass::Long,
            },
            AdminOperation::CloseGame { console } => RequestSpec {
                method: "POST",
                path: format!("/consoles/{console}/close-game"),
                body: None,
                timeout: TimeoutClass::Long,
            },
            AdminOperation::PairingRequests { console } => RequestSpec {
                method: "GET",
                path: format!("/consoles/{console}/pairing/requests"),
                body: None,
                timeout: TimeoutClass::Normal,
            },
            AdminOperation::PairingPin {
                console,
                pin,
                name,
                request,
            } => {
                let mut body = json!({"pin": pin});
                if let Some(name) = name {
                    body["name"] = json!(name);
                }
                if let Some(request) = request {
                    body["request"] = json!(request);
                }
                RequestSpec {
                    method: "POST",
                    path: format!("/consoles/{console}/pairing/pin"),
                    body: Some(body),
                    timeout: TimeoutClass::Long,
                }
            }
            AdminOperation::Devices { console } => RequestSpec {
                method: "GET",
                path: format!("/consoles/{console}/devices"),
                body: None,
                timeout: TimeoutClass::Normal,
            },
            AdminOperation::UnpairDevice { console, uuid } => RequestSpec {
                method: "DELETE",
                path: format!("/consoles/{console}/devices/{uuid}"),
                body: None,
                timeout: TimeoutClass::Long,
            },
            AdminOperation::UnpairAll { console } => RequestSpec {
                method: "DELETE",
                path: format!("/consoles/{console}/devices"),
                body: None,
                timeout: TimeoutClass::Long,
            },
            AdminOperation::Games => simple("GET", "/games", TimeoutClass::Normal),
            AdminOperation::RescanGames => simple("POST", "/games/rescan", TimeoutClass::Normal),
            AdminOperation::GameDetail { source, id } => RequestSpec {
                method: "GET",
                path: format!("/games/{source}/{id}"),
                body: None,
                timeout: TimeoutClass::Normal,
            },
            AdminOperation::ReloadConfig => simple("POST", "/config/reload", TimeoutClass::Normal),
            AdminOperation::AddProfile { id, name, home } => {
                let mut body = json!({"id": id, "name": name});
                if let Some(home) = home {
                    body["home"] = json!(home);
                }
                RequestSpec {
                    method: "POST",
                    path: "/config/profiles".to_string(),
                    body: Some(body),
                    timeout: TimeoutClass::Normal,
                }
            }
            AdminOperation::AddConsole { name } => RequestSpec {
                method: "POST",
                path: "/config/consoles".to_string(),
                body: Some(json!({"name": name})),
                timeout: TimeoutClass::Normal,
            },
            AdminOperation::RemoveConsole { console } => RequestSpec {
                method: "DELETE",
                path: format!("/config/consoles/{console}"),
                body: None,
                timeout: TimeoutClass::Normal,
            },
            AdminOperation::AddGame {
                id,
                name,
                dir,
                exe,
                args,
                proton,
                no_conhost,
            } => {
                let mut body = json!({
                    "id": id,
                    "name": name,
                    "dir": dir,
                    "exe": exe,
                });
                if let Some(args) = args {
                    body["args"] = json!(args);
                }
                if let Some(proton) = proton {
                    body["proton"] = json!(proton);
                }
                if let Some(no_conhost) = no_conhost {
                    body["no_conhost"] = json!(no_conhost);
                }
                RequestSpec {
                    method: "POST",
                    path: "/config/games".to_string(),
                    body: Some(body),
                    timeout: TimeoutClass::Normal,
                }
            }
            AdminOperation::ConfirmGame {
                id,
                name,
                dir,
                exe,
                args,
                proton,
                no_conhost,
                from,
                edit,
            } => {
                let mut body = json!({
                    "id": id,
                    "name": name,
                    "dir": dir,
                    "exe": exe,
                });
                if let Some(args) = args {
                    body["args"] = json!(args);
                }
                if let Some(proton) = proton {
                    body["proton"] = json!(proton);
                }
                if let Some(no_conhost) = no_conhost {
                    body["no_conhost"] = json!(no_conhost);
                }
                if let Some(from) = from {
                    body["from"] = json!(from);
                }
                if *edit {
                    body["edit"] = json!(true);
                }
                RequestSpec {
                    method: "POST",
                    path: "/config/games/confirm".to_string(),
                    body: Some(body),
                    timeout: TimeoutClass::Normal,
                }
            }
            AdminOperation::RemoveGame { id } => RequestSpec {
                method: "DELETE",
                path: format!("/config/games/{id}"),
                body: None,
                timeout: TimeoutClass::Normal,
            },
            AdminOperation::TestGame {
                console,
                id,
                profile,
            } => RequestSpec {
                method: "POST",
                path: format!("/consoles/{console}/games/{id}/test"),
                body: Some(json!({"profile": profile})),
                timeout: TimeoutClass::Long,
            },
            AdminOperation::TestGameResult { id, worked, reason } => {
                let mut body = json!({"worked": worked});
                if let Some(reason) = reason {
                    body["reason"] = json!(reason);
                }
                RequestSpec {
                    method: "POST",
                    path: format!("/games/local/{id}/test-result"),
                    body: Some(body),
                    timeout: TimeoutClass::Normal,
                }
            }
        }
    }
}

fn redact_request_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = Map::new();
            for (key, item) in map {
                if key == "pin" {
                    out.insert(key.clone(), Value::String("<redacted>".to_string()));
                } else {
                    out.insert(key.clone(), redact_request_value(item));
                }
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(redact_request_value).collect()),
        other => other.clone(),
    }
}

impl fmt::Debug for RequestSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let body = self.body.as_ref().map(redact_request_value);
        f.debug_struct("RequestSpec")
            .field("method", &self.method)
            .field("path", &self.path)
            .field("body", &body)
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl fmt::Debug for AdminOperation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AdminOperation::Status => f.debug_tuple("Status").finish(),
            AdminOperation::Profiles => f.debug_tuple("Profiles").finish(),
            AdminOperation::ProfileSaves { profile } => f
                .debug_struct("ProfileSaves")
                .field("profile", profile)
                .finish(),
            AdminOperation::ImportSaves {
                profile,
                source,
                id,
                replace,
                from,
            } => f
                .debug_struct("ImportSaves")
                .field("profile", profile)
                .field("source", source)
                .field("id", id)
                .field("replace", replace)
                .field("from", from)
                .finish(),
            AdminOperation::Consoles => f.debug_tuple("Consoles").finish(),
            AdminOperation::StartConsole { console } => f
                .debug_struct("StartConsole")
                .field("console", console)
                .finish(),
            AdminOperation::StopConsole { console } => f
                .debug_struct("StopConsole")
                .field("console", console)
                .finish(),
            AdminOperation::RecheckConsole { console } => f
                .debug_struct("RecheckConsole")
                .field("console", console)
                .finish(),
            AdminOperation::PickProfile { console, profile } => f
                .debug_struct("PickProfile")
                .field("console", console)
                .field("profile", profile)
                .finish(),
            AdminOperation::ReleaseProfile { console } => f
                .debug_struct("ReleaseProfile")
                .field("console", console)
                .finish(),
            AdminOperation::LaunchGame {
                console,
                source,
                id,
            } => f
                .debug_struct("LaunchGame")
                .field("console", console)
                .field("source", source)
                .field("id", id)
                .finish(),
            AdminOperation::CloseGame { console } => f
                .debug_struct("CloseGame")
                .field("console", console)
                .finish(),
            AdminOperation::PairingRequests { console } => f
                .debug_struct("PairingRequests")
                .field("console", console)
                .finish(),
            AdminOperation::PairingPin {
                console,
                pin: _,
                name,
                request,
            } => f
                .debug_struct("PairingPin")
                .field("console", console)
                .field("pin", &"<redacted>")
                .field("name", name)
                .field("request", request)
                .finish(),
            AdminOperation::Devices { console } => {
                f.debug_struct("Devices").field("console", console).finish()
            }
            AdminOperation::UnpairDevice { console, uuid } => f
                .debug_struct("UnpairDevice")
                .field("console", console)
                .field("uuid", uuid)
                .finish(),
            AdminOperation::UnpairAll { console } => f
                .debug_struct("UnpairAll")
                .field("console", console)
                .finish(),
            AdminOperation::Games => f.debug_tuple("Games").finish(),
            AdminOperation::RescanGames => f.debug_tuple("RescanGames").finish(),
            AdminOperation::GameDetail { source, id } => f
                .debug_struct("GameDetail")
                .field("source", source)
                .field("id", id)
                .finish(),
            AdminOperation::ReloadConfig => f.debug_tuple("ReloadConfig").finish(),
            AdminOperation::AddProfile { id, name, home } => f
                .debug_struct("AddProfile")
                .field("id", id)
                .field("name", name)
                .field("home", home)
                .finish(),
            AdminOperation::AddConsole { name } => {
                f.debug_struct("AddConsole").field("name", name).finish()
            }
            AdminOperation::RemoveConsole { console } => f
                .debug_struct("RemoveConsole")
                .field("console", console)
                .finish(),
            AdminOperation::AddGame {
                id,
                name,
                dir,
                exe,
                args,
                proton,
                no_conhost,
            } => f
                .debug_struct("AddGame")
                .field("id", id)
                .field("name", name)
                .field("dir", dir)
                .field("exe", exe)
                .field("args", args)
                .field("proton", proton)
                .field("no_conhost", no_conhost)
                .finish(),
            AdminOperation::ConfirmGame {
                id,
                name,
                dir,
                exe,
                args,
                proton,
                no_conhost,
                from,
                edit,
            } => f
                .debug_struct("ConfirmGame")
                .field("id", id)
                .field("name", name)
                .field("dir", dir)
                .field("exe", exe)
                .field("args", args)
                .field("proton", proton)
                .field("no_conhost", no_conhost)
                .field("from", from)
                .field("edit", edit)
                .finish(),
            AdminOperation::RemoveGame { id } => {
                f.debug_struct("RemoveGame").field("id", id).finish()
            }
            AdminOperation::TestGame {
                console,
                id,
                profile,
            } => f
                .debug_struct("TestGame")
                .field("console", console)
                .field("id", id)
                .field("profile", profile)
                .finish(),
            AdminOperation::TestGameResult { id, worked, reason } => f
                .debug_struct("TestGameResult")
                .field("id", id)
                .field("worked", worked)
                .field("reason", reason)
                .finish(),
        }
    }
}

fn simple(method: &'static str, path: &str, timeout: TimeoutClass) -> RequestSpec {
    RequestSpec {
        method,
        path: path.to_string(),
        body: None,
        timeout,
    }
}

fn invalid(message: impl Into<String>) -> AdminError {
    AdminError::InvalidOperation {
        message: message.into(),
    }
}

fn object(value: &Value) -> Result<&Map<String, Value>, AdminError> {
    value
        .as_object()
        .ok_or_else(|| invalid("operation must be a JSON object"))
}

fn ensure_only(obj: &Map<String, Value>, op: &str, allowed: &[&str]) -> Result<(), AdminError> {
    for key in obj.keys() {
        if key == "op" {
            continue;
        }
        if !allowed.contains(&key.as_str()) {
            return Err(invalid(format!(
                "invalid field '{key}' for operation '{op}'"
            )));
        }
    }
    Ok(())
}

fn req_str(obj: &Map<String, Value>, key: &str) -> Result<String, AdminError> {
    obj.get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| invalid(format!("field '{key}' must be a string")))
}

fn opt_str(obj: &Map<String, Value>, key: &str) -> Result<Option<String>, AdminError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(invalid(format!("field '{key}' must be a string"))),
    }
}

fn opt_bool(obj: &Map<String, Value>, key: &str) -> Result<bool, AdminError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(invalid(format!("field '{key}' must be a boolean"))),
    }
}

fn opt_bool_value(obj: &Map<String, Value>, key: &str) -> Result<Option<bool>, AdminError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(invalid(format!("field '{key}' must be a boolean"))),
    }
}

fn req_bool(obj: &Map<String, Value>, key: &str) -> Result<bool, AdminError> {
    match obj.get(key) {
        Some(Value::Bool(value)) => Ok(*value),
        _ => Err(invalid(format!("field '{key}' must be a boolean"))),
    }
}

fn opt_str_array(obj: &Map<String, Value>, key: &str) -> Result<Option<Vec<String>>, AdminError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let text = item
                    .as_str()
                    .ok_or_else(|| invalid(format!("field '{key}' must contain strings")))?;
                out.push(text.to_string());
            }
            Ok(Some(out))
        }
        Some(_) => Err(invalid(format!(
            "field '{key}' must be an array of strings"
        ))),
    }
}

fn req_console(obj: &Map<String, Value>) -> Result<u32, AdminError> {
    let raw = obj
        .get("console")
        .and_then(Value::as_u64)
        .ok_or_else(|| invalid("field 'console' must be a number"))?;
    let console = u32::try_from(raw).map_err(|_| invalid("invalid console number"))?;
    if console == 0 || console > MAX_CONSOLE_INDEX {
        return Err(invalid(format!(
            "console number must be between 1 and {MAX_CONSOLE_INDEX}"
        )));
    }
    Ok(console)
}

fn valid_id(value: &str) -> bool {
    let mut chars = value.chars();
    let first_ok = matches!(chars.next(), Some(c) if c.is_ascii_lowercase() || c.is_ascii_digit());
    first_ok
        && value.len() <= 32
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

fn valid_source(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 32
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

fn valid_device_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn valid_pin(value: &str) -> bool {
    value.len() == 4 && value.bytes().all(|b| b.is_ascii_digit())
}

fn valid_pairing_request(value: &str) -> bool {
    value.len() == 32 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn invalid_profile_id(value: &str) -> AdminError {
    invalid(format!(
        "invalid profile id '{value}': must be 1-32 characters of a-z, 0-9, '-' or '_', starting with a letter or digit"
    ))
}

fn req_profile_id(obj: &Map<String, Value>, key: &str) -> Result<String, AdminError> {
    let id = req_str(obj, key)?;
    if !valid_id(&id) {
        return Err(invalid_profile_id(&id));
    }
    Ok(id)
}

fn req_profile(obj: &Map<String, Value>) -> Result<String, AdminError> {
    req_profile_id(obj, "profile")
}

fn req_game_id(obj: &Map<String, Value>, key: &str) -> Result<String, AdminError> {
    let id = req_str(obj, key)?;
    if !valid_id(&id) {
        return Err(invalid(format!("invalid game id '{id}'")));
    }
    Ok(id)
}

fn opt_detected_id(obj: &Map<String, Value>, key: &str) -> Result<Option<String>, AdminError> {
    match opt_str(obj, key)? {
        None => Ok(None),
        Some(id) => {
            if !valid_id(&id) {
                return Err(invalid(format!("invalid detected shortcut id '{id}'")));
            }
            Ok(Some(id))
        }
    }
}

fn opt_test_reason(obj: &Map<String, Value>, worked: bool) -> Result<Option<String>, AdminError> {
    let reason = opt_str(obj, "reason")?;
    if worked && reason.is_some() {
        return Err(invalid(
            "field 'reason' is only valid when 'worked' is false",
        ));
    }
    if let Some(reason) = &reason {
        if reason.trim().is_empty() {
            return Err(invalid("field 'reason' must not be empty"));
        }
        if reason.chars().count() > 512 {
            return Err(invalid("field 'reason' must be at most 512 characters"));
        }
        if reason.chars().any(char::is_control) {
            return Err(invalid(
                "field 'reason' must not contain control characters",
            ));
        }
    }
    Ok(reason)
}

fn req_source(obj: &Map<String, Value>) -> Result<String, AdminError> {
    let source = req_str(obj, "source")?;
    if !valid_source(&source) {
        return Err(invalid(format!("invalid game source '{source}'")));
    }
    Ok(source)
}

/// Parse one page-supplied operation JSON value. Unknown operations and
/// unknown fields are refused before any socket connection is made.
pub fn parse_operation(value: &Value) -> Result<AdminOperation, AdminError> {
    let obj = object(value)?;
    let op = obj
        .get("op")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("operation needs a string 'op'"))?;
    let unknown = |op: &str| invalid(format!("unsupported admin operation '{op}'"));
    match op {
        "status" => {
            ensure_only(obj, op, &[])?;
            Ok(AdminOperation::Status)
        }
        "profiles" => {
            ensure_only(obj, op, &[])?;
            Ok(AdminOperation::Profiles)
        }
        "profile_saves" => {
            ensure_only(obj, op, &["profile"])?;
            Ok(AdminOperation::ProfileSaves {
                profile: req_profile(obj)?,
            })
        }
        "import_saves" => {
            ensure_only(obj, op, &["profile", "source", "id", "replace", "from"])?;
            Ok(AdminOperation::ImportSaves {
                profile: req_profile(obj)?,
                source: req_source(obj)?,
                id: req_game_id(obj, "id")?,
                replace: opt_bool(obj, "replace")?,
                from: opt_str(obj, "from")?,
            })
        }
        "consoles" => {
            ensure_only(obj, op, &[])?;
            Ok(AdminOperation::Consoles)
        }
        "start_console" => {
            ensure_only(obj, op, &["console"])?;
            Ok(AdminOperation::StartConsole {
                console: req_console(obj)?,
            })
        }
        "stop_console" => {
            ensure_only(obj, op, &["console"])?;
            Ok(AdminOperation::StopConsole {
                console: req_console(obj)?,
            })
        }
        "recheck_console" => {
            ensure_only(obj, op, &["console"])?;
            Ok(AdminOperation::RecheckConsole {
                console: req_console(obj)?,
            })
        }
        "pick_profile" => {
            ensure_only(obj, op, &["console", "profile"])?;
            Ok(AdminOperation::PickProfile {
                console: req_console(obj)?,
                profile: req_profile(obj)?,
            })
        }
        "release_profile" => {
            ensure_only(obj, op, &["console"])?;
            Ok(AdminOperation::ReleaseProfile {
                console: req_console(obj)?,
            })
        }
        "launch_game" => {
            ensure_only(obj, op, &["console", "source", "id"])?;
            Ok(AdminOperation::LaunchGame {
                console: req_console(obj)?,
                source: req_source(obj)?,
                id: req_game_id(obj, "id")?,
            })
        }
        "close_game" => {
            ensure_only(obj, op, &["console"])?;
            Ok(AdminOperation::CloseGame {
                console: req_console(obj)?,
            })
        }
        "pairing_requests" => {
            ensure_only(obj, op, &["console"])?;
            Ok(AdminOperation::PairingRequests {
                console: req_console(obj)?,
            })
        }
        "pairing_pin" => {
            ensure_only(obj, op, &["console", "pin", "name", "request"])?;
            let console = req_console(obj)?;
            let pin = req_str(obj, "pin")?;
            if !valid_pin(&pin) {
                return Err(invalid("PIN must contain exactly 4 numeric digits"));
            }
            let name = opt_str(obj, "name")?;
            let request = opt_str(obj, "request")?;
            if let Some(request) = &request {
                if !valid_pairing_request(request) {
                    return Err(invalid("pairing request must be 32 hexadecimal characters"));
                }
            }
            Ok(AdminOperation::PairingPin {
                console,
                pin,
                name,
                request,
            })
        }
        "devices" => {
            ensure_only(obj, op, &["console"])?;
            Ok(AdminOperation::Devices {
                console: req_console(obj)?,
            })
        }
        "unpair_device" => {
            ensure_only(obj, op, &["console", "uuid"])?;
            let console = req_console(obj)?;
            let uuid = req_str(obj, "uuid")?;
            if !valid_device_id(&uuid) {
                return Err(invalid(format!("invalid device id '{uuid}'")));
            }
            Ok(AdminOperation::UnpairDevice { console, uuid })
        }
        "unpair_all" => {
            ensure_only(obj, op, &["console"])?;
            Ok(AdminOperation::UnpairAll {
                console: req_console(obj)?,
            })
        }
        "games" => {
            ensure_only(obj, op, &[])?;
            Ok(AdminOperation::Games)
        }
        "rescan_games" => {
            ensure_only(obj, op, &[])?;
            Ok(AdminOperation::RescanGames)
        }
        "game_detail" => {
            ensure_only(obj, op, &["source", "id"])?;
            Ok(AdminOperation::GameDetail {
                source: req_source(obj)?,
                id: req_game_id(obj, "id")?,
            })
        }
        "reload_config" => {
            ensure_only(obj, op, &[])?;
            Ok(AdminOperation::ReloadConfig)
        }
        "add_profile" => {
            ensure_only(obj, op, &["id", "name", "home"])?;
            let home = opt_str(obj, "home")?;
            if let Some(home) = &home {
                if home.is_empty() {
                    return Err(invalid("field 'home' must not be empty"));
                }
            }
            Ok(AdminOperation::AddProfile {
                id: req_profile_id(obj, "id")?,
                name: req_str(obj, "name")?,
                home,
            })
        }
        "add_console" => {
            ensure_only(obj, op, &["name"])?;
            Ok(AdminOperation::AddConsole {
                name: opt_str(obj, "name")?,
            })
        }
        "remove_console" => {
            ensure_only(obj, op, &["console"])?;
            Ok(AdminOperation::RemoveConsole {
                console: req_console(obj)?,
            })
        }
        "add_game" => {
            ensure_only(
                obj,
                op,
                &["id", "name", "dir", "exe", "args", "proton", "no_conhost"],
            )?;
            Ok(AdminOperation::AddGame {
                id: req_game_id(obj, "id")?,
                name: req_str(obj, "name")?,
                dir: req_str(obj, "dir")?,
                exe: req_str(obj, "exe")?,
                args: opt_str_array(obj, "args")?,
                proton: opt_str(obj, "proton")?,
                no_conhost: opt_bool_value(obj, "no_conhost")?,
            })
        }
        "confirm_game" => {
            ensure_only(
                obj,
                op,
                &[
                    "id",
                    "name",
                    "dir",
                    "exe",
                    "args",
                    "proton",
                    "no_conhost",
                    "from",
                    "edit",
                ],
            )?;
            Ok(AdminOperation::ConfirmGame {
                id: req_game_id(obj, "id")?,
                name: req_str(obj, "name")?,
                dir: req_str(obj, "dir")?,
                exe: req_str(obj, "exe")?,
                args: opt_str_array(obj, "args")?,
                proton: opt_str(obj, "proton")?,
                no_conhost: opt_bool_value(obj, "no_conhost")?,
                from: opt_detected_id(obj, "from")?,
                edit: opt_bool(obj, "edit")?,
            })
        }
        "remove_game" => {
            ensure_only(obj, op, &["id"])?;
            Ok(AdminOperation::RemoveGame {
                id: req_game_id(obj, "id")?,
            })
        }
        "test_game" => {
            ensure_only(obj, op, &["console", "id", "profile"])?;
            Ok(AdminOperation::TestGame {
                console: req_console(obj)?,
                id: req_game_id(obj, "id")?,
                profile: req_profile(obj)?,
            })
        }
        "test_game_result" => {
            ensure_only(obj, op, &["id", "worked", "reason"])?;
            let id = req_game_id(obj, "id")?;
            let worked = req_bool(obj, "worked")?;
            let reason = opt_test_reason(obj, worked)?;
            Ok(AdminOperation::TestGameResult { id, worked, reason })
        }
        other => Err(unknown(other)),
    }
}
