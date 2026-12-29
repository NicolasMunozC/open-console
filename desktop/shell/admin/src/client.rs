//! HTTP/1.1 JSON client over the admin Unix socket.
//!
//! This is a deliberately small duplicate of the transport parser in
//! `crates/oc-launcher/src/client.rs`: that client is bound to slot socket
//! paths, slot snapshots and image bodies, and `crates/oc-launcher` is outside
//! this task's edit surface. Here only JSON requests to the admin socket are
//! allowed, with bounded headers/bodies, a timeout on every request and the
//! daemon error `code`/`message` preserved.

use crate::error::{AdminError, PairingOutcome, PairingOutcomeDevice};
use crate::operations::{parse_operation, AdminOperation, RequestSpec, TimeoutClass};
use serde_json::Value;
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_HEADER_COUNT: usize = 64;
const MAX_JSON_BODY: usize = 4 * 1024 * 1024;
const MAX_CHUNKED_OVERHEAD: usize = 64 * 1024;
/// Same bound and code as the daemon's request parser (`MAX_BODY_BYTES`).
pub const MAX_REQUEST_BODY: usize = 64 * 1024;
/// Upper bound for each pairing outcome device list accepted from the daemon.
const MAX_PAIRING_OUTCOME_DEVICES: usize = 16;
const MAX_OUTCOME_DEVICE_NAME_BYTES: usize = 128;
const MAX_OUTCOME_DEVICE_UUID_BYTES: usize = 128;

#[derive(Debug, Clone)]
pub struct ClientTimeouts {
    pub request_ms: u64,
    pub long_ms: u64,
    pub ws_connect_ms: u64,
    pub ws_keepalive_ms: u64,
    pub ws_pong_ms: u64,
    pub backoff_base_ms: u64,
    pub backoff_max_ms: u64,
}

impl Default for ClientTimeouts {
    fn default() -> Self {
        Self {
            request_ms: 15_000,
            long_ms: 600_000,
            ws_connect_ms: 5_000,
            ws_keepalive_ms: 15_000,
            ws_pong_ms: 5_000,
            backoff_base_ms: 250,
            backoff_max_ms: 30_000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub ready: bool,
    pub rebuild_error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AdminClient {
    pub socket: PathBuf,
    pub timeouts: ClientTimeouts,
}

impl AdminClient {
    pub fn new(socket: PathBuf) -> Self {
        Self::with_timeouts(socket, ClientTimeouts::default())
    }

    pub fn with_timeouts(socket: PathBuf, timeouts: ClientTimeouts) -> Self {
        Self { socket, timeouts }
    }

    /// Resolve `$XDG_RUNTIME_DIR/open-console/ocd.sock`. Never falls back to
    /// TCP, `/tmp` or a slot socket.
    pub fn from_env() -> Result<Self, AdminError> {
        Ok(Self::new(admin_socket_path_from_env()?))
    }

    pub fn parse_operation(value: &Value) -> Result<AdminOperation, AdminError> {
        parse_operation(value)
    }

    pub async fn execute(&self, operation: AdminOperation) -> Result<Value, AdminError> {
        let spec = operation.spec();
        self.execute_spec(&spec).await
    }

    pub async fn execute_spec(&self, spec: &RequestSpec) -> Result<Value, AdminError> {
        let body = match &spec.body {
            Some(value) => {
                Some(
                    serde_json::to_vec(value).map_err(|err| AdminError::Malformed {
                        message: format!("cannot serialize admin request: {err}"),
                    })?,
                )
            }
            None => None,
        };
        if let Some(body) = &body {
            if body.len() > MAX_REQUEST_BODY {
                return Err(AdminError::Api {
                    status: 413,
                    code: "body_too_large".to_string(),
                    message: format!("request body exceeds {MAX_REQUEST_BODY} bytes"),
                });
            }
        }
        let timeout_ms = match spec.timeout {
            TimeoutClass::Normal => Some(self.timeouts.request_ms),
            TimeoutClass::Long => Some(self.timeouts.long_ms),
            TimeoutClass::Unbounded => None,
        };
        let raw = match timeout_ms {
            Some(timeout_ms) => {
                self.http_request(spec.method, &spec.path, body.as_deref(), timeout_ms)
                    .await?
            }
            None => {
                // Imports have no daemon-side deadline; a dead daemon is still
                // noticed when the Unix socket closes (EOF or reset).
                http_request_inner(
                    &self.socket,
                    spec.method,
                    &spec.path,
                    body.as_deref(),
                    MAX_JSON_BODY,
                )
                .await?
            }
        };
        if !(200..300).contains(&raw.status) {
            return Err(api_error(raw.status, &raw.body));
        }
        if raw.body.is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_slice::<Value>(&raw.body).map_err(|err| AdminError::Malformed {
            message: format!("invalid JSON response from daemon: {err}"),
        })
    }

    pub async fn fetch_status(&self) -> Result<Status, AdminError> {
        let value = self.execute(AdminOperation::Status).await?;
        let ready =
            value
                .get("ready")
                .and_then(Value::as_bool)
                .ok_or_else(|| AdminError::Malformed {
                    message: "status response has no boolean 'ready'".to_string(),
                })?;
        let rebuild_error = match value.get("rebuild_error") {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) => Some(text.clone()),
            Some(_) => {
                return Err(AdminError::Malformed {
                    message: "status response has an invalid 'rebuild_error'".to_string(),
                })
            }
        };
        Ok(Status {
            ready,
            rebuild_error,
        })
    }

    async fn http_request(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
        timeout_ms: u64,
    ) -> Result<RawResponse, AdminError> {
        let fut = http_request_inner(&self.socket, method, path, body, MAX_JSON_BODY);
        match tokio::time::timeout(Duration::from_millis(timeout_ms), fut).await {
            Ok(result) => result,
            Err(_) => Err(AdminError::Timeout {
                message: format!("daemon did not answer {method} {path} in time"),
            }),
        }
    }
}

/// `$XDG_RUNTIME_DIR/open-console/ocd.sock`.
pub fn admin_socket_path(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join("open-console").join("ocd.sock")
}

pub fn admin_socket_path_from_env() -> Result<PathBuf, AdminError> {
    admin_socket_path_from_value(std::env::var_os("XDG_RUNTIME_DIR"))
}

fn admin_socket_path_from_value(value: Option<OsString>) -> Result<PathBuf, AdminError> {
    let Some(value) = value else {
        return Err(AdminError::NotRunning {
            message: "cannot determine runtime directory: set XDG_RUNTIME_DIR to an absolute path"
                .to_string(),
        });
    };
    let path = PathBuf::from(value);
    if path.as_os_str().is_empty() || !path.is_absolute() {
        return Err(AdminError::NotRunning {
            message: "cannot determine runtime directory: set XDG_RUNTIME_DIR to an absolute path"
                .to_string(),
        });
    }
    Ok(admin_socket_path(&path))
}

#[derive(Debug)]
struct RawResponse {
    status: u16,
    body: Vec<u8>,
}

async fn http_request_inner(
    socket: &Path,
    method: &str,
    path: &str,
    body: Option<&[u8]>,
    max_body: usize,
) -> Result<RawResponse, AdminError> {
    let mut stream = UnixStream::connect(socket)
        .await
        .map_err(|err| match err.kind() {
            std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused => {
                AdminError::NotRunning {
                    message: format!(
                        "no daemon is running at {} ({})",
                        socket.display(),
                        if err.kind() == std::io::ErrorKind::NotFound {
                            "socket not found"
                        } else {
                            "connection refused"
                        }
                    ),
                }
            }
            _ => AdminError::Transport {
                message: format!(
                    "cannot connect to daemon socket {}: {err}",
                    socket.display()
                ),
            },
        })?;
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: ocd\r\nConnection: close\r\nAccept: application/json\r\n"
    );
    if let Some(body) = body {
        request.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        ));
    }
    request.push_str("\r\n");
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(|err| AdminError::Transport {
            message: format!("cannot write to daemon: {err}"),
        })?;
    if let Some(body) = body {
        stream
            .write_all(body)
            .await
            .map_err(|err| AdminError::Transport {
                message: format!("cannot write to daemon: {err}"),
            })?;
    }

    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let header_end;
    loop {
        if let Some(pos) = find_subslice(&buf, b"\r\n\r\n") {
            if pos + 4 > MAX_HEADER_BYTES {
                return Err(AdminError::TooLarge {
                    message: "daemon sent oversized HTTP headers".to_string(),
                });
            }
            header_end = pos + 4;
            break;
        }
        if buf.len() > MAX_HEADER_BYTES {
            return Err(AdminError::TooLarge {
                message: "daemon sent oversized HTTP headers".to_string(),
            });
        }
        let n = stream
            .read(&mut tmp)
            .await
            .map_err(|err| AdminError::Transport {
                message: format!("cannot read from daemon: {err}"),
            })?;
        if n == 0 {
            return Err(AdminError::Malformed {
                message: "malformed HTTP response from daemon: connection closed before headers"
                    .to_string(),
            });
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.split("\r\n");
    let status_line = lines.next().ok_or_else(|| AdminError::Malformed {
        message: "empty HTTP response from daemon".to_string(),
    })?;
    let mut parts = status_line.split_whitespace();
    let version = parts.next().unwrap_or("");
    if !version.starts_with("HTTP/") {
        return Err(AdminError::Malformed {
            message: format!("malformed HTTP status line from daemon: '{status_line}'"),
        });
    }
    let status = parts
        .next()
        .and_then(|value| value.parse::<u16>().ok())
        .ok_or_else(|| AdminError::Malformed {
            message: "malformed HTTP status code from daemon".to_string(),
        })?;
    let mut headers = HashMap::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if headers.len() >= MAX_HEADER_COUNT {
            return Err(AdminError::TooLarge {
                message: "daemon sent too many HTTP headers".to_string(),
            });
        }
        let (name, value) = line.split_once(':').ok_or_else(|| AdminError::Malformed {
            message: "malformed HTTP header from daemon".to_string(),
        })?;
        headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
    }

    let mut body_bytes = buf[header_end..].to_vec();
    if status == 204 || status == 304 {
        body_bytes.clear();
        return Ok(RawResponse {
            status,
            body: body_bytes,
        });
    }
    if let Some(content_length) = headers.get("content-length") {
        let len = content_length
            .trim()
            .parse::<usize>()
            .map_err(|_| AdminError::Malformed {
                message: "invalid Content-Length from daemon".to_string(),
            })?;
        if len > max_body {
            return Err(AdminError::TooLarge {
                message: "daemon answer is too large".to_string(),
            });
        }
        while body_bytes.len() < len {
            let n = stream
                .read(&mut tmp)
                .await
                .map_err(|err| AdminError::Transport {
                    message: format!("cannot read from daemon: {err}"),
                })?;
            if n == 0 {
                return Err(AdminError::Malformed {
                    message: "truncated HTTP body from daemon".to_string(),
                });
            }
            body_bytes.extend_from_slice(&tmp[..n]);
        }
        body_bytes.truncate(len);
    } else if headers
        .get("transfer-encoding")
        .map(|value| value.to_ascii_lowercase().contains("chunked"))
        .unwrap_or(false)
    {
        loop {
            match parse_chunked(&body_bytes, max_body)? {
                Some(decoded) => {
                    body_bytes = decoded;
                    break;
                }
                None => {
                    let n = stream
                        .read(&mut tmp)
                        .await
                        .map_err(|err| AdminError::Transport {
                            message: format!("cannot read from daemon: {err}"),
                        })?;
                    if n == 0 {
                        return Err(AdminError::Malformed {
                            message: "truncated chunked HTTP response from daemon".to_string(),
                        });
                    }
                    body_bytes.extend_from_slice(&tmp[..n]);
                    if body_bytes.len() > max_body + MAX_CHUNKED_OVERHEAD {
                        return Err(AdminError::TooLarge {
                            message: "daemon answer is too large".to_string(),
                        });
                    }
                }
            }
        }
    } else {
        loop {
            if body_bytes.len() > max_body {
                return Err(AdminError::TooLarge {
                    message: "daemon answer is too large".to_string(),
                });
            }
            let n = stream
                .read(&mut tmp)
                .await
                .map_err(|err| AdminError::Transport {
                    message: format!("cannot read from daemon: {err}"),
                })?;
            if n == 0 {
                break;
            }
            body_bytes.extend_from_slice(&tmp[..n]);
        }
        if body_bytes.len() > max_body {
            return Err(AdminError::TooLarge {
                message: "daemon answer is too large".to_string(),
            });
        }
    }
    Ok(RawResponse {
        status,
        body: body_bytes,
    })
}

fn api_error(status: u16, body: &[u8]) -> AdminError {
    if let Ok(value) = serde_json::from_slice::<Value>(body) {
        if let Some(error) = value.get("error") {
            if let (Some(code), Some(message)) = (
                error.get("code").and_then(Value::as_str),
                error.get("message").and_then(Value::as_str),
            ) {
                let outcome = parse_pairing_outcome(&value);
                if outcome.has_fields() {
                    return AdminError::ApiOutcome {
                        status,
                        code: code.to_string(),
                        message: message.to_string(),
                        outcome: Box::new(outcome),
                    };
                }
                return AdminError::Api {
                    status,
                    code: code.to_string(),
                    message: message.to_string(),
                };
            }
        }
    }
    let text = String::from_utf8_lossy(body);
    let trimmed = text.trim();
    let message = if trimmed.is_empty() {
        format!("daemon returned HTTP {status}")
    } else {
        let mut end = trimmed.len().min(512);
        while end > 0 && !trimmed.is_char_boundary(end) {
            end -= 1;
        }
        format!("daemon returned HTTP {status}: {}", &trimmed[..end])
    };
    AdminError::Api {
        status,
        code: "http_error".to_string(),
        message,
    }
}

/// Reads only the six documented pairing outcome fields from a daemon error
/// body. Unknown names, wrong types, malformed device entries and lists over
/// the entry limit are ignored field by field so the error itself survives.
fn parse_pairing_outcome(body: &Value) -> PairingOutcome {
    let Some(object) = body.as_object() else {
        return PairingOutcome {
            confirmed: None,
            paired: None,
            previously_paired: None,
            replaced: None,
            remaining: None,
            unverified: None,
        };
    };
    PairingOutcome {
        confirmed: object.get("confirmed").and_then(Value::as_bool),
        paired: match object.get("paired") {
            None => None,
            Some(Value::Null) => Some(None),
            Some(value) => parse_outcome_device(value).map(Some),
        },
        previously_paired: object.get("previously_paired").and_then(Value::as_bool),
        replaced: parse_outcome_devices(object.get("replaced")),
        remaining: parse_outcome_devices(object.get("remaining")),
        unverified: parse_outcome_devices(object.get("unverified")),
    }
}

fn parse_outcome_devices(value: Option<&Value>) -> Option<Vec<PairingOutcomeDevice>> {
    let items = value?.as_array()?;
    if items.len() > MAX_PAIRING_OUTCOME_DEVICES {
        return None;
    }
    let mut devices = Vec::with_capacity(items.len());
    for item in items {
        devices.push(parse_outcome_device(item)?);
    }
    Some(devices)
}

fn parse_outcome_device(value: &Value) -> Option<PairingOutcomeDevice> {
    let object = value.as_object()?;
    let name = object.get("name")?.as_str()?;
    let uuid = object.get("uuid")?.as_str()?;
    if name.len() > MAX_OUTCOME_DEVICE_NAME_BYTES
        || uuid.is_empty()
        || uuid.len() > MAX_OUTCOME_DEVICE_UUID_BYTES
    {
        return None;
    }
    if name.chars().any(char::is_control) || uuid.chars().any(char::is_control) {
        return None;
    }
    Some(PairingOutcomeDevice {
        name: name.to_string(),
        uuid: uuid.to_string(),
    })
}

fn parse_chunked(buf: &[u8], max_body: usize) -> Result<Option<Vec<u8>>, AdminError> {
    let mut pos = 0;
    let mut out = Vec::new();
    loop {
        let Some(line_end) = find_subslice(&buf[pos..], b"\r\n") else {
            return Ok(None);
        };
        let line =
            std::str::from_utf8(&buf[pos..pos + line_end]).map_err(|_| AdminError::Malformed {
                message: "malformed chunked HTTP response from daemon".to_string(),
            })?;
        let size_text = line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_text, 16).map_err(|_| AdminError::Malformed {
            message: "invalid HTTP chunk size from daemon".to_string(),
        })?;
        pos += line_end + 2;
        if size == 0 {
            if buf.len() >= pos + 2 && &buf[pos..pos + 2] == b"\r\n" {
                return Ok(Some(out));
            }
            if buf.len() >= pos + 2 && find_subslice(&buf[pos..], b"\r\n\r\n").is_some() {
                return Ok(Some(out));
            }
            return Ok(None);
        }
        let total = out
            .len()
            .checked_add(size)
            .ok_or_else(|| AdminError::TooLarge {
                message: "daemon answer is too large".to_string(),
            })?;
        if total > max_body {
            return Err(AdminError::TooLarge {
                message: "daemon answer is too large".to_string(),
            });
        }
        let chunk_end = pos
            .checked_add(size)
            .and_then(|end| end.checked_add(2))
            .ok_or_else(|| AdminError::TooLarge {
                message: "daemon answer is too large".to_string(),
            })?;
        if buf.len() < chunk_end {
            return Ok(None);
        }
        out.extend_from_slice(&buf[pos..pos + size]);
        pos += size;
        if &buf[pos..pos + 2] != b"\r\n" {
            return Err(AdminError::Malformed {
                message: "malformed HTTP chunk terminator from daemon".to_string(),
            });
        }
        pos += 2;
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunked_parser_waits_for_prefixes_rejects_bad_sizes_and_decodes_with_trailers() {
        for raw in [
            &b"3\r\n{\"a\r\n4;ext=1\r\n\":1}\r\n0\r\n\r\n"[..],
            &b"7\r\n{\"a\":1}\r\n0\r\nX: y\r\nZ: w\r\n\r\n"[..],
        ] {
            for len in 0..raw.len() {
                let parsed = parse_chunked(&raw[..len], 100);
                assert!(
                    matches!(parsed, Ok(None)),
                    "prefix of {} bytes of {:?} must be incomplete, got {parsed:?}",
                    len,
                    String::from_utf8_lossy(raw)
                );
            }
            let decoded = parse_chunked(raw, 100)
                .expect("full chunked body must parse")
                .expect("full chunked body must be complete");
            assert_eq!(decoded, b"{\"a\":1}");
        }

        let bad: &[&[u8]] = &[
            b"zz\r\n",
            b"\r\n",
            b"-1\r\n",
            b"2\r\nabXX",
            b"ffffffffffffffff\r\n",
            b"65\r\n",
        ];
        for raw in bad {
            let parsed = parse_chunked(raw, 100);
            assert!(
                parsed.is_err(),
                "bad chunk size {:?} must be an error, got {parsed:?}",
                String::from_utf8_lossy(raw)
            );
        }
    }

    #[test]
    fn runtime_dir_must_be_absolute_and_set() {
        assert!(matches!(
            admin_socket_path_from_value(None),
            Err(AdminError::NotRunning { .. })
        ));
        assert!(matches!(
            admin_socket_path_from_value(Some(OsString::from("relative"))),
            Err(AdminError::NotRunning { .. })
        ));
        assert_eq!(
            admin_socket_path_from_value(Some(OsString::from("/run/user/1000"))).unwrap(),
            PathBuf::from("/run/user/1000/open-console/ocd.sock")
        );
    }
}
