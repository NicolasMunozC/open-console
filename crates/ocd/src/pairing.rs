//! Moonlight pairing and device management through a running console's
//! Sunshine web API. Secrets (password, PIN, certificates and Sunshine state)
//! never appear in errors, API answers or debug output.

use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fmt;
use std::fs::OpenOptions;
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MAX_RESPONSE_BYTES: u64 = 256 * 1024;
const MAX_PASSWORD_BYTES: u64 = 256;
const MAX_STATE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_CLIENT_NAME_BYTES: usize = 128;
const POLL_INTERVAL: Duration = Duration::from_millis(25);

fn env_ms(name: &str, default_ms: u64, minimum_ms: u64) -> Duration {
    crate::test_overrides::var(name)
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value >= minimum_ms)
        .map(Duration::from_millis)
        .unwrap_or_else(|| Duration::from_millis(default_ms))
}

fn request_timeout() -> Duration {
    env_ms("OCD_PAIRING_REQUEST_TIMEOUT_MS", 5_000, 20)
}

fn pairing_timeout() -> Duration {
    env_ms("OCD_PAIRING_TIMEOUT_MS", 30_000, 20)
}

fn confirm_timeout() -> Duration {
    env_ms("OCD_PAIRING_CONFIRM_TIMEOUT_MS", 2_000, 20)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingRequest {
    pub id: String,
    pub name: String,
    pub address: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairedDevice {
    pub name: String,
    pub uuid: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairOutcome {
    pub device: PairedDevice,
    pub replaced: Vec<PairedDevice>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairingError {
    UnknownConsole {
        console: u32,
    },
    ConsoleNotRunning {
        console: u32,
    },
    CredentialsUnavailable {
        console: u32,
    },
    SunshineUnavailable {
        console: u32,
    },
    SunshineAuthFailed {
        console: u32,
    },
    SunshineUnexpected {
        console: u32,
        status: u16,
    },
    SunshineBadResponse {
        console: u32,
    },
    NoPendingRequest {
        console: u32,
    },
    MultiplePendingRequests {
        console: u32,
        requests: Vec<PairingRequest>,
    },
    RequestNotFound {
        console: u32,
        id: String,
    },
    PinRejected {
        console: u32,
    },
    PairingTimeout {
        console: u32,
    },
    PairingNotConfirmed {
        console: u32,
    },
    DuplicateCleanupFailed {
        console: u32,
    },
    StateUnavailable {
        console: u32,
    },
    DeviceNotFound {
        console: u32,
        device: String,
    },
    Busy {
        console: u32,
    },
}

#[derive(Default)]
pub struct PairingGate {
    busy: Mutex<BTreeSet<u32>>,
}

pub struct PairingSlot {
    gate: Arc<PairingGate>,
    console: u32,
}

impl PairingGate {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn try_acquire(self: &Arc<Self>, console: u32) -> Option<PairingSlot> {
        let mut busy = self
            .busy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if busy.insert(console) {
            Some(PairingSlot {
                gate: Arc::clone(self),
                console,
            })
        } else {
            None
        }
    }
}

impl Drop for PairingSlot {
    fn drop(&mut self) {
        let mut busy = self
            .gate
            .busy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        busy.remove(&self.console);
    }
}

pub fn maybe_panic_for_test() {
    #[cfg(debug_assertions)]
    {
        if let Some(marker) = crate::test_overrides::path("OCD_TEST_PAIRING_PANIC_MARKER") {
            if std::fs::remove_file(&marker).is_ok() {
                panic!("test pairing panic");
            }
        }
    }
}

impl fmt::Display for PairingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownConsole { console } => write!(f, "console {console} does not exist"),
            Self::ConsoleNotRunning { console } => {
                write!(f, "console {console} is not running")
            }
            Self::CredentialsUnavailable { console } => write!(
                f,
                "console {console} Sunshine password is not available; is the console running?"
            ),
            Self::SunshineUnavailable { console } => {
                write!(f, "console {console} Sunshine is not answering")
            }
            Self::SunshineAuthFailed { console } => write!(
                f,
                "console {console} Sunshine rejected the daemon credentials"
            ),
            Self::SunshineUnexpected { console, status } => write!(
                f,
                "console {console} Sunshine returned an unexpected response (HTTP {status})"
            ),
            Self::SunshineBadResponse { console } => write!(
                f,
                "console {console} Sunshine returned an unexpected response"
            ),
            Self::NoPendingRequest { console } => write!(
                f,
                "no pairing request is waiting for console {console}; ask Moonlight for a PIN first"
            ),
            Self::MultiplePendingRequests { console, requests } => {
                write!(
                    f,
                    "{} pairing requests are waiting for console {console}: ",
                    requests.len()
                )?;
                for (index, request) in requests.iter().enumerate() {
                    if index > 0 {
                        write!(f, ", ")?;
                    }
                    let name = if request.name.is_empty() {
                        "?"
                    } else {
                        &request.name
                    };
                    let address = if request.address.is_empty() {
                        "?"
                    } else {
                        &request.address
                    };
                    write!(f, "{name} ({address}) [{}]", request.id)?;
                }
                write!(f, "; choose one with --request <id>")
            }
            Self::RequestNotFound { console, id } => write!(
                f,
                "pairing request '{id}' is no longer waiting for console {console}; ask Moonlight for a new PIN"
            ),
            Self::PinRejected { console } => write!(
                f,
                "the PIN was rejected or the pairing request expired for console {console}; ask Moonlight for a new PIN"
            ),
            Self::PairingTimeout { console } => write!(
                f,
                "pairing for console {console} timed out; the PIN may be wrong or Moonlight stopped waiting"
            ),
            Self::PairingNotConfirmed { console } => write!(
                f,
                "console {console} did not record a new paired device; pairing was not confirmed"
            ),
            Self::DuplicateCleanupFailed { console } => write!(
                f,
                "the device was paired to console {console}, but an earlier record with the same certificate could not be removed; unpair devices and pair again"
            ),
            Self::StateUnavailable { console } => write!(
                f,
                "the device was paired to console {console}, but Sunshine's state could not be checked for an earlier record; unpair devices and pair again"
            ),
            Self::DeviceNotFound { console, device } => {
                write!(f, "console {console} has no paired device '{device}'")
            }
            Self::Busy { console } => write!(
                f,
                "console {console} already has a pairing or unpairing in progress"
            ),
        }
    }
}

impl std::error::Error for PairingError {}

pub fn valid_pin(pin: &str) -> bool {
    pin.len() == 4 && pin.bytes().all(|byte| byte.is_ascii_digit())
}

pub fn valid_pairing_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub fn valid_client_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= MAX_CLIENT_NAME_BYTES
}

pub fn valid_device_id(device: &str) -> bool {
    !device.is_empty()
        && device.len() <= 64
        && device
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

fn sanitize_text(value: &str, max_chars: usize) -> String {
    crate::text::bounded_echo(value, max_chars)
}

fn truncate_utf8_bytes(value: &str, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_string()
}

fn json_truthy(value: &Value) -> bool {
    match value {
        Value::Bool(value) => *value,
        Value::String(value) => value.eq_ignore_ascii_case("true"),
        Value::Number(value) => value.as_i64().is_some_and(|number| number != 0),
        _ => false,
    }
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let first = chunk[0] as u32;
        let second = chunk.get(1).copied().unwrap_or(0) as u32;
        let third = chunk.get(2).copied().unwrap_or(0) as u32;
        let combined = (first << 16) | (second << 8) | third;
        out.push(TABLE[((combined >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((combined >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((combined >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(combined & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn read_password(path: &Path) -> Option<String> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let file = options.open(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > MAX_PASSWORD_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_PASSWORD_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_PASSWORD_BYTES {
        return None;
    }
    let text = String::from_utf8(bytes).ok()?;
    let password = text.trim_matches(|ch| matches!(ch, ' ' | '\t' | '\r' | '\n'));
    if password.is_empty() || password.contains('\0') {
        return None;
    }
    Some(password.to_string())
}

struct SunshineClient {
    console: u32,
    port: u16,
    password: String,
}

impl SunshineClient {
    fn connect(data_dir: &Path, console: u32, port: u16) -> Result<Self, PairingError> {
        let password_path = data_dir
            .join("consoles")
            .join(console.to_string())
            .join("session")
            .join("sunshine-web-password");
        let password = read_password(&password_path)
            .ok_or(PairingError::CredentialsUnavailable { console })?;
        Ok(Self {
            console,
            port: port.saturating_add(1),
            password,
        })
    }

    fn map_error(&self, error: ureq::Error, pairing: bool) -> PairingError {
        match error {
            ureq::Error::Timeout(_) => {
                if pairing {
                    PairingError::PairingTimeout {
                        console: self.console,
                    }
                } else {
                    PairingError::SunshineUnavailable {
                        console: self.console,
                    }
                }
            }
            _ => PairingError::SunshineUnavailable {
                console: self.console,
            },
        }
    }

    fn request_json(
        &self,
        method: &str,
        path: &str,
        body: Option<&str>,
        timeout: Duration,
        pairing: bool,
    ) -> Result<Value, PairingError> {
        let url = format!("https://127.0.0.1:{}{}", self.port, path);
        let credentials = format!("slot:{}", self.password);
        let authorization = format!("Basic {}", base64_encode(credentials.as_bytes()));
        let tls = ureq::tls::TlsConfig::builder()
            .disable_verification(true)
            .build();
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(timeout))
            .max_redirects(0)
            .http_status_as_error(false)
            .tls_config(tls)
            .build()
            .into();
        let result = match method {
            "GET" => agent
                .get(&url)
                .header("Authorization", &authorization)
                .call(),
            "POST" => {
                let payload = body.unwrap_or("{}");
                agent
                    .post(&url)
                    .header("Authorization", &authorization)
                    .content_type("application/json")
                    .send(payload)
            }
            "DELETE" => agent
                .delete(&url)
                .header("Authorization", &authorization)
                .call(),
            _ => {
                return Err(PairingError::SunshineBadResponse {
                    console: self.console,
                })
            }
        };
        let mut response = match result {
            Ok(response) => response,
            Err(error) => return Err(self.map_error(error, pairing)),
        };
        let status = response.status().as_u16();
        if status == 401 {
            return Err(PairingError::SunshineAuthFailed {
                console: self.console,
            });
        }
        if !(200..300).contains(&status) {
            return Err(PairingError::SunshineUnexpected {
                console: self.console,
                status,
            });
        }
        let bytes = match response
            .body_mut()
            .with_config()
            .limit(MAX_RESPONSE_BYTES)
            .read_to_vec()
        {
            Ok(bytes) => bytes,
            Err(error) => return Err(self.map_error(error, pairing)),
        };
        serde_json::from_slice(&bytes).map_err(|_| PairingError::SunshineBadResponse {
            console: self.console,
        })
    }

    fn pending_requests(&self) -> Result<Vec<PairingRequest>, PairingError> {
        let value = self.request_json("GET", "/api/pin", None, request_timeout(), false)?;
        let pairings = value.get("pairings").and_then(Value::as_array).ok_or(
            PairingError::SunshineBadResponse {
                console: self.console,
            },
        )?;
        let mut requests = Vec::new();
        for entry in pairings {
            let Some(object) = entry.as_object() else {
                continue;
            };
            let Some(id) = object.get("id").and_then(Value::as_str) else {
                continue;
            };
            if !valid_pairing_id(id) {
                continue;
            }
            let name = object
                .get("name")
                .and_then(Value::as_str)
                .map(|value| sanitize_text(value, MAX_CLIENT_NAME_BYTES))
                .unwrap_or_default();
            let address = object
                .get("address")
                .and_then(Value::as_str)
                .map(|value| sanitize_text(value, 64))
                .unwrap_or_default();
            requests.push(PairingRequest {
                id: id.to_string(),
                name,
                address,
            });
        }
        Ok(requests)
    }

    fn devices(&self) -> Result<Vec<PairedDevice>, PairingError> {
        let value =
            self.request_json("GET", "/api/clients/list", None, request_timeout(), false)?;
        let certs = value.get("named_certs").and_then(Value::as_array).ok_or(
            PairingError::SunshineBadResponse {
                console: self.console,
            },
        )?;
        let mut devices = Vec::new();
        for entry in certs {
            let Some(object) = entry.as_object() else {
                continue;
            };
            let Some(uuid) = object.get("uuid").and_then(Value::as_str) else {
                continue;
            };
            if uuid.is_empty()
                || uuid.len() > MAX_CLIENT_NAME_BYTES
                || uuid.chars().any(char::is_control)
            {
                continue;
            }
            let name = object
                .get("name")
                .and_then(Value::as_str)
                .map(|value| sanitize_text(value, MAX_CLIENT_NAME_BYTES))
                .unwrap_or_default();
            let enabled = object.get("enabled").map(json_truthy).unwrap_or(true);
            devices.push(PairedDevice {
                name,
                uuid: uuid.to_string(),
                enabled,
            });
        }
        Ok(devices)
    }

    fn unpair(&self, uuid: &str) -> Result<(), PairingError> {
        let payload = json!({"uuid": uuid}).to_string();
        let value = self.request_json(
            "POST",
            "/api/clients/unpair",
            Some(&payload),
            request_timeout(),
            false,
        )?;
        if value.get("status").is_some_and(json_truthy) {
            Ok(())
        } else {
            Err(PairingError::DeviceNotFound {
                console: self.console,
                device: uuid.to_string(),
            })
        }
    }

    fn unpair_all(&self) -> Result<(), PairingError> {
        let value = self.request_json(
            "POST",
            "/api/clients/unpair-all",
            Some("{}"),
            request_timeout(),
            false,
        )?;
        if value.get("status").is_some_and(json_truthy) {
            Ok(())
        } else {
            Err(PairingError::SunshineBadResponse {
                console: self.console,
            })
        }
    }

    fn submit_pin(&self, pairing_id: &str, pin: &str, name: &str) -> Result<bool, PairingError> {
        let payload = json!({
            "pin": pin,
            "name": name,
            "pairing_id": pairing_id,
        })
        .to_string();
        let value =
            self.request_json("POST", "/api/pin", Some(&payload), pairing_timeout(), true)?;
        Ok(value.get("status").is_some_and(json_truthy))
    }
}

#[derive(Clone)]
struct StateDevice {
    name: String,
    cert: String,
    uuid: String,
    enabled: bool,
}

fn normalize_cert(cert: &str) -> String {
    cert.chars().filter(|ch| !ch.is_whitespace()).collect()
}

fn read_state_devices(path: &Path) -> Result<Vec<StateDevice>, ()> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let file = options.open(path).map_err(|_| ())?;
    let metadata = file.metadata().map_err(|_| ())?;
    if !metadata.is_file() || metadata.len() > MAX_STATE_BYTES {
        return Err(());
    }
    let mut bytes = Vec::new();
    file.take(MAX_STATE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| ())?;
    if bytes.len() as u64 > MAX_STATE_BYTES {
        return Err(());
    }
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| ())?;
    let Some(devices) = value
        .get("root")
        .and_then(|root| root.get("named_devices"))
        .and_then(Value::as_array)
    else {
        return Ok(Vec::new());
    };
    let mut result = Vec::new();
    for entry in devices {
        let Some(object) = entry.as_object() else {
            continue;
        };
        let Some(uuid) = object.get("uuid").and_then(Value::as_str) else {
            continue;
        };
        if uuid.is_empty()
            || uuid.len() > MAX_CLIENT_NAME_BYTES
            || uuid.chars().any(char::is_control)
        {
            continue;
        }
        let Some(cert) = object.get("cert").and_then(Value::as_str) else {
            continue;
        };
        let name = object
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let enabled = object.get("enabled").map(json_truthy).unwrap_or(true);
        result.push(StateDevice {
            name,
            cert: cert.to_string(),
            uuid: uuid.to_string(),
            enabled,
        });
    }
    Ok(result)
}

fn state_path(data_dir: &Path, console: u32) -> std::path::PathBuf {
    data_dir
        .join("consoles")
        .join(console.to_string())
        .join("session")
        .join(".config")
        .join("sunshine")
        .join("sunshine_state.json")
}

fn sleep_until_poll(deadline: Instant) -> bool {
    let now = Instant::now();
    if now >= deadline {
        return false;
    }
    let remaining = deadline - now;
    std::thread::sleep(remaining.min(POLL_INTERVAL));
    true
}

pub fn list_requests(
    data_dir: &Path,
    console: u32,
    port: u16,
) -> Result<Vec<PairingRequest>, PairingError> {
    let client = SunshineClient::connect(data_dir, console, port)?;
    client.pending_requests()
}

pub fn list_devices(
    data_dir: &Path,
    console: u32,
    port: u16,
) -> Result<Vec<PairedDevice>, PairingError> {
    let client = SunshineClient::connect(data_dir, console, port)?;
    client.devices()
}

pub fn unpair_device(
    data_dir: &Path,
    console: u32,
    port: u16,
    device: &str,
) -> Result<(), PairingError> {
    let client = SunshineClient::connect(data_dir, console, port)?;
    let before = client.devices()?;
    if !before.iter().any(|entry| entry.uuid == device) {
        return Err(PairingError::DeviceNotFound {
            console,
            device: device.to_string(),
        });
    }
    client.unpair(device)?;
    Ok(())
}

pub fn unpair_all(data_dir: &Path, console: u32, port: u16) -> Result<(), PairingError> {
    let client = SunshineClient::connect(data_dir, console, port)?;
    client.unpair_all()
}

pub fn pair_device(
    data_dir: &Path,
    console: u32,
    port: u16,
    pin: &str,
    requested_name: Option<&str>,
    requested_id: Option<&str>,
) -> Result<PairOutcome, PairingError> {
    let client = SunshineClient::connect(data_dir, console, port)?;
    let before = client.devices()?;
    let pending = client.pending_requests()?;
    if pending.is_empty() {
        return Err(PairingError::NoPendingRequest { console });
    }
    let target = if let Some(id) = requested_id {
        pending
            .iter()
            .find(|request| request.id.eq_ignore_ascii_case(id))
            .cloned()
            .ok_or_else(|| PairingError::RequestNotFound {
                console,
                id: id.to_string(),
            })?
    } else if pending.len() > 1 {
        return Err(PairingError::MultiplePendingRequests {
            console,
            requests: pending,
        });
    } else {
        pending[0].clone()
    };

    let fallback_name = if !target.name.is_empty() {
        truncate_utf8_bytes(&target.name, MAX_CLIENT_NAME_BYTES)
    } else {
        "Moonlight".to_string()
    };
    let device_name = requested_name.map(str::to_string).unwrap_or(fallback_name);
    if !valid_client_name(&device_name) {
        return Err(PairingError::SunshineBadResponse { console });
    }

    if !client.submit_pin(&target.id, pin, &device_name)? {
        return Err(PairingError::PinRejected { console });
    }

    let before_uuids: BTreeSet<&str> = before.iter().map(|device| device.uuid.as_str()).collect();
    let confirm_deadline = Instant::now() + confirm_timeout();
    let new_device = loop {
        let after = client.devices()?;
        if let Some(device) = after
            .iter()
            .rev()
            .find(|device| !before_uuids.contains(device.uuid.as_str()))
        {
            break device.clone();
        }
        if !sleep_until_poll(confirm_deadline) {
            return Err(PairingError::PairingNotConfirmed { console });
        }
    };

    let state_file = state_path(data_dir, console);
    let state_deadline = Instant::now() + confirm_timeout();
    let state_devices = loop {
        if let Ok(devices) = read_state_devices(&state_file) {
            if let Some(current) = devices.iter().find(|entry| entry.uuid == new_device.uuid) {
                if !normalize_cert(&current.cert).is_empty() {
                    break devices;
                }
            }
        }
        if !sleep_until_poll(state_deadline) {
            return Err(PairingError::StateUnavailable { console });
        }
    };
    let new_state = state_devices
        .iter()
        .find(|entry| entry.uuid == new_device.uuid)
        .cloned()
        .ok_or(PairingError::StateUnavailable { console })?;
    let normalized_new = normalize_cert(&new_state.cert);
    let old_records: Vec<StateDevice> = state_devices
        .iter()
        .filter(|entry| {
            entry.uuid != new_device.uuid
                && !normalized_new.is_empty()
                && normalize_cert(&entry.cert) == normalized_new
        })
        .cloned()
        .collect();

    if !old_records.is_empty() {
        for old in &old_records {
            let payload = json!({"uuid": old.uuid}).to_string();
            let removed = client
                .request_json(
                    "POST",
                    "/api/clients/unpair",
                    Some(&payload),
                    request_timeout(),
                    false,
                )
                .ok()
                .and_then(|value| value.get("status").map(json_truthy))
                .unwrap_or(false);
            if !removed {
                return Err(PairingError::DuplicateCleanupFailed { console });
            }
        }
        let after_cleanup = client
            .devices()
            .map_err(|_| PairingError::DuplicateCleanupFailed { console })?;
        let new_still_present = after_cleanup
            .iter()
            .any(|device| device.uuid == new_device.uuid);
        let old_still_present = old_records
            .iter()
            .any(|old| after_cleanup.iter().any(|device| device.uuid == old.uuid));
        if !new_still_present || old_still_present {
            return Err(PairingError::DuplicateCleanupFailed { console });
        }
    }

    Ok(PairOutcome {
        device: new_device,
        replaced: old_records
            .into_iter()
            .map(|old| PairedDevice {
                name: sanitize_text(&old.name, MAX_CLIENT_NAME_BYTES),
                uuid: old.uuid,
                enabled: old.enabled,
            })
            .collect(),
    })
}
