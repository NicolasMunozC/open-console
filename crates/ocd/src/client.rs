//! Minimal blocking HTTP/1.1 client over the admin Unix socket for the CLI.

use crate::config::admin_socket_path_from_env;
use crate::error::OcdError;
use serde_json::Value;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

const CLIENT_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug)]
pub struct Response {
    pub status: u16,
    pub body: String,
}

#[derive(Debug)]
pub enum RequestError {
    NotRunning { socket: PathBuf, reason: String },
    Failed(String),
}

pub fn request(method: &str, path: &str, body: Option<&str>) -> Result<Response, RequestError> {
    request_with_timeout(method, path, body, Some(CLIENT_TIMEOUT))
}

/// Like [`request`], without a client read timeout, for long operations such
/// as a saves import that can take minutes. A disconnected client does not
/// cancel the daemon-side operation.
pub fn request_unbounded(
    method: &str,
    path: &str,
    body: Option<&str>,
) -> Result<Response, RequestError> {
    request_with_timeout(method, path, body, None)
}

fn request_with_timeout(
    method: &str,
    path: &str,
    body: Option<&str>,
    timeout: Option<Duration>,
) -> Result<Response, RequestError> {
    let socket = match admin_socket_path_from_env() {
        Ok(socket) => socket,
        Err(err) => {
            let message = err.to_string();
            if message.contains("cannot use XDG_RUNTIME_DIR") {
                return Err(RequestError::Failed(message));
            }
            return Err(RequestError::NotRunning {
                socket: PathBuf::from("$XDG_RUNTIME_DIR/open-console/ocd.sock"),
                reason: message,
            });
        }
    };
    let mut stream = UnixStream::connect(&socket).map_err(|err| match err.kind() {
        std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused => {
            RequestError::NotRunning {
                socket: socket.clone(),
                reason: if err.kind() == std::io::ErrorKind::NotFound {
                    "socket not found".to_string()
                } else {
                    "connection refused".to_string()
                },
            }
        }
        _ => RequestError::Failed(format!(
            "cannot connect to daemon socket {}: {err}",
            socket.display()
        )),
    })?;
    if let Some(timeout) = timeout {
        let _ = stream.set_read_timeout(Some(timeout));
        let _ = stream.set_write_timeout(Some(timeout));
    }
    let payload = body.unwrap_or("");
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: ocd\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{payload}",
        payload.len()
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|err| RequestError::Failed(format!("cannot write to daemon: {err}")))?;
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|err| RequestError::Failed(format!("cannot read from daemon: {err}")))?;
    let text = String::from_utf8_lossy(&raw);
    let (head, body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| RequestError::Failed("malformed HTTP response from daemon".to_string()))?;
    let status_line = head
        .lines()
        .next()
        .ok_or_else(|| RequestError::Failed("empty HTTP response from daemon".to_string()))?;
    let mut parts = status_line.split_whitespace();
    let version = parts.next().unwrap_or("");
    if !version.starts_with("HTTP/") {
        return Err(RequestError::Failed(format!(
            "malformed HTTP status line from daemon: '{status_line}'"
        )));
    }
    let status: u16 = parts
        .next()
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| {
            RequestError::Failed("malformed HTTP status code from daemon".to_string())
        })?;
    let chunked = head.lines().any(|line| {
        let lower = line.to_ascii_lowercase();
        lower.starts_with("transfer-encoding:") && lower.contains("chunked")
    });
    let body = if chunked {
        decode_chunked(body)?
    } else {
        body.to_string()
    };
    Ok(Response { status, body })
}

fn decode_chunked(mut input: &str) -> Result<String, RequestError> {
    let mut out = String::new();
    loop {
        let Some((size_line, rest)) = input.split_once("\r\n") else {
            return Err(RequestError::Failed(
                "malformed chunked HTTP response from daemon".to_string(),
            ));
        };
        let size_text = size_line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_text, 16)
            .map_err(|_| RequestError::Failed("invalid HTTP chunk size".to_string()))?;
        if size == 0 {
            break;
        }
        let Some(chunk) = rest.get(..size) else {
            return Err(RequestError::Failed("truncated HTTP chunk".to_string()));
        };
        out.push_str(chunk);
        input = rest
            .get(size..)
            .and_then(|rest| rest.strip_prefix("\r\n"))
            .ok_or_else(|| RequestError::Failed("malformed HTTP chunk terminator".to_string()))?;
    }
    Ok(out)
}

pub fn error_message(response: &Response) -> String {
    if let Ok(value) = serde_json::from_str::<Value>(&response.body) {
        if let Some(message) = value
            .get("error")
            .and_then(|error| error.get("message"))
            .and_then(Value::as_str)
        {
            return message.to_string();
        }
    }
    if response.body.trim().is_empty() {
        format!("daemon returned HTTP {}", response.status)
    } else {
        format!(
            "daemon returned HTTP {}: {}",
            response.status,
            response.body.trim()
        )
    }
}

pub fn is_success(response: &Response) -> bool {
    (200..300).contains(&response.status)
}

pub fn admin_call(method: &str, path: &str, body: Option<&str>) -> Result<Value, OcdError> {
    admin_value(request(method, path, body))
}

/// Like [`admin_call`] but waits without the default 120 s client timeout.
pub fn admin_call_unbounded(
    method: &str,
    path: &str,
    body: Option<&str>,
) -> Result<Value, OcdError> {
    admin_value(request_unbounded(method, path, body))
}

/// Returns the raw HTTP response (success or error) with the JSON body
/// available for callers that need additive fields on error answers.
pub fn admin_response(method: &str, path: &str, body: Option<&str>) -> Result<Response, OcdError> {
    request(method, path, body).map_err(request_to_ocd_error)
}

pub fn parse_admin_body(response: &Response) -> Result<Value, OcdError> {
    if response.body.trim().is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_str(&response.body)
        .map_err(|err| OcdError::failure(format!("invalid response from daemon: {err}")))
}

fn request_to_ocd_error(err: RequestError) -> OcdError {
    match err {
        RequestError::NotRunning { socket, reason } => OcdError::failure(format!(
            "no daemon is running at {} ({reason})",
            socket.display()
        )),
        RequestError::Failed(message) => OcdError::failure(message),
    }
}

fn admin_value(response: Result<Response, RequestError>) -> Result<Value, OcdError> {
    let response = response.map_err(request_to_ocd_error)?;
    if !is_success(&response) {
        return Err(OcdError::failure(error_message(&response)));
    }
    parse_admin_body(&response)
}

/// Like [`admin_call`], but returns `Ok(None)` when no daemon is running.
pub fn admin_call_if_running(
    method: &str,
    path: &str,
    body: Option<&str>,
) -> Result<Option<Value>, OcdError> {
    match request(method, path, body) {
        Err(RequestError::NotRunning { .. }) => Ok(None),
        Err(RequestError::Failed(message)) => Err(OcdError::failure(message)),
        Ok(response) if !is_success(&response) => Err(OcdError::failure(error_message(&response))),
        Ok(response) => {
            if response.body.trim().is_empty() {
                Ok(Some(Value::Null))
            } else {
                serde_json::from_str(&response.body)
                    .map(Some)
                    .map_err(|err| {
                        OcdError::failure(format!("invalid response from daemon: {err}"))
                    })
            }
        }
    }
}
