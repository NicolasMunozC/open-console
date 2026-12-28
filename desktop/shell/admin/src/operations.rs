//! Allow-listed admin operations.
//!
//! The page never supplies a path or HTTP method: it names an operation and
//! this module maps it to one fixed route with validated path segments.

use crate::error::AdminError;
use serde_json::{json, Map, Value};

const MAX_CONSOLE_INDEX: u32 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeoutClass {
    Normal,
    Long,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RequestSpec {
    pub method: &'static str,
    pub path: String,
    pub body: Option<Value>,
    pub timeout: TimeoutClass,
}

#[derive(Debug, Clone, PartialEq)]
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
    GameDetail {
        source: String,
        id: String,
    },
    ReloadConfig,
    AddProfile {
        id: String,
        name: String,
        home: String,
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
        args: Vec<String>,
        proton: Option<String>,
        no_conhost: bool,
    },
    RemoveGame {
        id: String,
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
                    timeout: TimeoutClass::Long,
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
                timeout: TimeoutClass::Normal,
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
                timeout: TimeoutClass::Normal,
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
            AdminOperation::GameDetail { source, id } => RequestSpec {
                method: "GET",
                path: format!("/games/{source}/{id}"),
                body: None,
                timeout: TimeoutClass::Normal,
            },
            AdminOperation::ReloadConfig => simple("POST", "/config/reload", TimeoutClass::Normal),
            AdminOperation::AddProfile { id, name, home } => RequestSpec {
                method: "POST",
                path: "/config/profiles".to_string(),
                body: Some(json!({"id": id, "name": name, "home": home})),
                timeout: TimeoutClass::Normal,
            },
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
            } => RequestSpec {
                method: "POST",
                path: "/config/games".to_string(),
                body: Some(json!({
                    "id": id,
                    "name": name,
                    "dir": dir,
                    "exe": exe,
                    "args": args,
                    "proton": proton,
                    "no_conhost": no_conhost,
                })),
                timeout: TimeoutClass::Normal,
            },
            AdminOperation::RemoveGame { id } => RequestSpec {
                method: "DELETE",
                path: format!("/config/games/{id}"),
                body: None,
                timeout: TimeoutClass::Normal,
            },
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

fn opt_str_array(obj: &Map<String, Value>, key: &str) -> Result<Vec<String>, AdminError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let text = item
                    .as_str()
                    .ok_or_else(|| invalid(format!("field '{key}' must contain strings")))?;
                out.push(text.to_string());
            }
            Ok(out)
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

fn req_profile(obj: &Map<String, Value>) -> Result<String, AdminError> {
    let profile = req_str(obj, "profile")?;
    if !valid_id(&profile) {
        return Err(invalid(format!("invalid profile id '{profile}'")));
    }
    Ok(profile)
}

fn req_game_id(obj: &Map<String, Value>, key: &str) -> Result<String, AdminError> {
    let id = req_str(obj, key)?;
    if !valid_id(&id) {
        return Err(invalid(format!("invalid game id '{id}'")));
    }
    Ok(id)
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
            let id = req_game_id(obj, "id")?;
            Ok(AdminOperation::AddProfile {
                id,
                name: req_str(obj, "name")?,
                home: req_str(obj, "home")?,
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
                no_conhost: opt_bool(obj, "no_conhost")?,
            })
        }
        "remove_game" => {
            ensure_only(obj, op, &["id"])?;
            Ok(AdminOperation::RemoveGame {
                id: req_game_id(obj, "id")?,
            })
        }
        other => Err(unknown(other)),
    }
}
