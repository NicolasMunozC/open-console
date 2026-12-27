//! Slot client: HTTP/1.1 + JSON + WebSocket over the slot Unix socket.
//!
//! All answers are bounded before parsing; every failure is a typed value so
//! the flow and the page never see raw server text.

use crate::state::ConnectionState;
use crate::wire::*;
use futures_util::StreamExt;
use serde_json::json;
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

pub const DEFAULT_REQUEST_TIMEOUT_MS: u64 = 10_000;
/// A close-game request may wait for the game's own bounded stop (10 s), then
/// for the source's client to close within its 60 s bound, plus ocd's 20 s
/// margin: ocd's close-game limit is 90 s, so wait 100 s.
pub const DEFAULT_CLOSE_TIMEOUT_MS: u64 = 100_000;
/// Profile release/change may first have to close the source's client; ocd's
/// bound for that call is being raised in parallel to about 120 s, so wait
/// 130 s to leave room above it.
pub const DEFAULT_RELEASE_TIMEOUT_MS: u64 = 130_000;
pub const DEFAULT_IMAGE_TIMEOUT_MS: u64 = 5_000;
pub const DEFAULT_WS_CONNECT_TIMEOUT_MS: u64 = 5_000;
pub const DEFAULT_BACKOFF_BASE_MS: u64 = 250;
pub const DEFAULT_BACKOFF_MAX_MS: u64 = 30_000;

const MAX_HEADER_COUNT: usize = 64;
const MAX_CHUNKED_OVERHEAD: usize = 64 * 1024;

#[derive(Debug, Clone)]
pub struct ClientTimeouts {
    pub get_ms: u64,
    pub mutation_ms: u64,
    pub close_ms: u64,
    pub image_ms: u64,
    pub ws_connect_ms: u64,
    pub backoff_base_ms: u64,
    pub backoff_max_ms: u64,
}

impl Default for ClientTimeouts {
    fn default() -> Self {
        Self {
            get_ms: DEFAULT_REQUEST_TIMEOUT_MS,
            mutation_ms: DEFAULT_REQUEST_TIMEOUT_MS,
            close_ms: DEFAULT_CLOSE_TIMEOUT_MS,
            image_ms: DEFAULT_IMAGE_TIMEOUT_MS,
            ws_connect_ms: DEFAULT_WS_CONNECT_TIMEOUT_MS,
            backoff_base_ms: DEFAULT_BACKOFF_BASE_MS,
            backoff_max_ms: DEFAULT_BACKOFF_MAX_MS,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SlotClient {
    pub socket: PathBuf,
    pub timeouts: ClientTimeouts,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageFetch {
    Ok {
        bytes: Vec<u8>,
        content_type: String,
        etag: Option<String>,
    },
    NotModified,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageError {
    InvalidId,
    NotFound,
    Http(u16),
    Timeout,
    Transport,
    Malformed,
    TooLarge,
}

#[derive(Debug)]
struct RawResponse {
    status: u16,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

impl SlotClient {
    pub fn new(socket: PathBuf) -> Self {
        Self {
            socket,
            timeouts: ClientTimeouts::default(),
        }
    }

    pub fn with_timeouts(socket: PathBuf, timeouts: ClientTimeouts) -> Self {
        Self { socket, timeouts }
    }

    fn profile_change_timeout_ms(&self) -> u64 {
        if self.timeouts.mutation_ms == DEFAULT_REQUEST_TIMEOUT_MS {
            DEFAULT_RELEASE_TIMEOUT_MS
        } else {
            self.timeouts.mutation_ms
        }
    }

    pub async fn pick_profile(&self, profile: &str) -> Result<(), ApiFailure> {
        let body = serde_json::to_vec(&json!({"profile": profile}))
            .map_err(|_| ApiFailure::malformed())?;
        let resp = self
            .http_request(
                "POST",
                SESSION_PROFILE_PATH,
                Some(&body),
                &[],
                self.profile_change_timeout_ms(),
                MAX_JSON_BODY,
            )
            .await?;
        expect_success(resp).map(|_| ())
    }

    pub async fn leave_profile(&self) -> Result<(), ApiFailure> {
        let resp = self
            .http_request(
                "DELETE",
                SESSION_PROFILE_PATH,
                None,
                &[],
                self.profile_change_timeout_ms(),
                MAX_JSON_BODY,
            )
            .await?;
        expect_success(resp).map(|_| ())
    }

    pub async fn launch(&self, source: &str, id: &str) -> Result<(), ApiFailure> {
        let body = serde_json::to_vec(&json!({"source": source, "id": id}))
            .map_err(|_| ApiFailure::malformed())?;
        let resp = self
            .http_request(
                "POST",
                SESSION_LAUNCH_PATH,
                Some(&body),
                &[],
                self.timeouts.mutation_ms,
                MAX_JSON_BODY,
            )
            .await?;
        expect_success(resp).map(|_| ())
    }

    pub async fn close_game(&self) -> Result<(), ApiFailure> {
        let resp = self
            .http_request(
                "POST",
                SESSION_CLOSE_GAME_PATH,
                Some(b"{}"),
                &[],
                self.timeouts.close_ms,
                MAX_JSON_BODY,
            )
            .await?;
        expect_success(resp).map(|_| ())
    }

    pub async fn fetch_games(&self) -> Result<Vec<WireGame>, ApiFailure> {
        let resp = self
            .http_request(
                "GET",
                GAMES_PATH,
                None,
                &[],
                self.timeouts.get_ms,
                MAX_JSON_BODY,
            )
            .await?;
        let resp = expect_success(resp)?;
        parse_games_json(&resp.body).map_err(wire_failure)
    }

    pub async fn fetch_detail(&self, source: &str, id: &str) -> Result<WireGameDetail, ApiFailure> {
        let path = game_detail_path(source, id);
        let resp = self
            .http_request("GET", &path, None, &[], self.timeouts.get_ms, MAX_JSON_BODY)
            .await?;
        let resp = expect_success(resp)?;
        parse_detail_json(&resp.body).map_err(wire_failure)
    }

    pub async fn fetch_image(
        &self,
        source: &str,
        id: &str,
        kind: ImageKind,
        if_none_match: Option<&str>,
    ) -> Result<ImageFetch, ImageError> {
        let path = game_image_path(source, id, kind);
        let mut headers: Vec<(&str, &str)> = Vec::new();
        if let Some(etag) = if_none_match {
            headers.push(("If-None-Match", etag));
        }
        let resp = self
            .http_request(
                "GET",
                &path,
                None,
                &headers,
                self.timeouts.image_ms,
                MAX_IMAGE_BYTES,
            )
            .await
            .map_err(image_failure)?;
        match resp.status {
            304 => Ok(ImageFetch::NotModified),
            404 => Err(ImageError::NotFound),
            200..=299 => {
                let content_type = resp
                    .headers
                    .get("content-type")
                    .map(|v| {
                        v.split(';')
                            .next()
                            .unwrap_or("")
                            .trim()
                            .to_ascii_lowercase()
                    })
                    .unwrap_or_default();
                if !matches!(
                    content_type.as_str(),
                    "image/jpeg" | "image/png" | "image/webp"
                ) {
                    return Err(ImageError::Malformed);
                }
                if resp.body.is_empty() {
                    return Err(ImageError::Malformed);
                }
                let etag = resp
                    .headers
                    .get("etag")
                    .map(|v| v.trim().to_string())
                    .filter(|v| !v.is_empty());
                Ok(ImageFetch::Ok {
                    bytes: resp.body,
                    content_type,
                    etag,
                })
            }
            other => Err(ImageError::Http(other)),
        }
    }

    async fn http_request(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
        extra_headers: &[(&str, &str)],
        timeout_ms: u64,
        max_body: usize,
    ) -> Result<RawResponse, ApiFailure> {
        let fut = http_request_inner(&self.socket, method, path, body, extra_headers, max_body);
        match tokio::time::timeout(Duration::from_millis(timeout_ms), fut).await {
            Ok(result) => result,
            Err(_) => Err(ApiFailure::timeout()),
        }
    }

    async fn connect_ws(&self) -> Result<WebSocketStream<UnixStream>, ()> {
        let socket = self.socket.clone();
        let timeout_ms = self.timeouts.ws_connect_ms;
        let fut = async move {
            let stream = UnixStream::connect(&socket).await.map_err(|_| ())?;
            let mut config = WebSocketConfig::default();
            config.max_message_size = Some(MAX_WS_MESSAGE);
            config.max_frame_size = Some(MAX_WS_MESSAGE);
            let (ws, _resp) = tokio_tungstenite::client_async_with_config(
                "ws://ocd/events",
                stream,
                Some(config),
            )
            .await
            .map_err(|_| ())?;
            Ok::<_, ()>(ws)
        };
        match tokio::time::timeout(Duration::from_millis(timeout_ms), fut).await {
            Ok(result) => result,
            Err(_) => Err(()),
        }
    }
}

fn expect_success(resp: RawResponse) -> Result<RawResponse, ApiFailure> {
    if (200..300).contains(&resp.status) {
        Ok(resp)
    } else {
        Err(ApiFailure::http(resp.status, &resp.body))
    }
}

fn wire_failure(err: WireError) -> ApiFailure {
    match err {
        WireError::TooLarge | WireError::TooMany => ApiFailure::too_large(),
        WireError::Malformed => ApiFailure::malformed(),
    }
}

fn image_failure(err: ApiFailure) -> ImageError {
    match err.kind {
        FailureKind::Timeout => ImageError::Timeout,
        FailureKind::Transport => ImageError::Transport,
        FailureKind::TooLarge => ImageError::TooLarge,
        FailureKind::Malformed => ImageError::Malformed,
        FailureKind::Http => err
            .status
            .map(ImageError::Http)
            .unwrap_or(ImageError::Malformed),
    }
}

async fn http_request_inner(
    socket: &std::path::Path,
    method: &str,
    path: &str,
    body: Option<&[u8]>,
    extra_headers: &[(&str, &str)],
    max_body: usize,
) -> Result<RawResponse, ApiFailure> {
    let mut stream = UnixStream::connect(socket)
        .await
        .map_err(|_| ApiFailure::transport())?;
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: ocd\r\nConnection: close\r\nAccept: application/json\r\n"
    );
    for (name, value) in extra_headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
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
        .map_err(|_| ApiFailure::transport())?;
    if let Some(body) = body {
        stream
            .write_all(body)
            .await
            .map_err(|_| ApiFailure::transport())?;
    }

    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let header_end;
    loop {
        if let Some(pos) = find_subslice(&buf, b"\r\n\r\n") {
            if pos + 4 > MAX_HEADER_BYTES {
                return Err(ApiFailure::too_large());
            }
            header_end = pos + 4;
            break;
        }
        if buf.len() > MAX_HEADER_BYTES {
            return Err(ApiFailure::too_large());
        }
        let n = stream
            .read(&mut tmp)
            .await
            .map_err(|_| ApiFailure::transport())?;
        if n == 0 {
            return Err(ApiFailure::malformed());
        }
        buf.extend_from_slice(&tmp[..n]);
        if buf.len() > MAX_HEADER_BYTES && find_subslice(&buf, b"\r\n\r\n").is_none() {
            return Err(ApiFailure::too_large());
        }
    }
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.split("\r\n");
    let status_line = lines.next().ok_or_else(ApiFailure::malformed)?;
    let mut parts = status_line.split_whitespace();
    let version = parts.next().unwrap_or("");
    if !version.starts_with("HTTP/") {
        return Err(ApiFailure::malformed());
    }
    let status: u16 = parts
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(ApiFailure::malformed)?;
    let mut headers = HashMap::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if headers.len() >= MAX_HEADER_COUNT {
            return Err(ApiFailure::too_large());
        }
        let (name, value) = line.split_once(':').ok_or_else(ApiFailure::malformed)?;
        headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
    }

    let mut body = buf[header_end..].to_vec();
    if status == 304 || status == 204 {
        body.clear();
        return Ok(RawResponse {
            status,
            headers,
            body,
        });
    }
    let content_length = match headers.get("content-length") {
        Some(value) => Some(
            value
                .trim()
                .parse::<usize>()
                .map_err(|_| ApiFailure::malformed())?,
        ),
        None => None,
    };
    if let Some(len) = content_length {
        if len > max_body {
            return Err(ApiFailure::too_large());
        }
        while body.len() < len {
            let n = stream
                .read(&mut tmp)
                .await
                .map_err(|_| ApiFailure::transport())?;
            if n == 0 {
                return Err(ApiFailure::malformed());
            }
            body.extend_from_slice(&tmp[..n]);
            if body.len() > len {
                break;
            }
        }
        if body.len() < len {
            return Err(ApiFailure::malformed());
        }
        body.truncate(len);
    } else if headers
        .get("transfer-encoding")
        .map(|v| v.to_ascii_lowercase().contains("chunked"))
        .unwrap_or(false)
    {
        loop {
            match parse_chunked(&body, max_body)? {
                Some(decoded) => {
                    body = decoded;
                    break;
                }
                None => {
                    let n = stream
                        .read(&mut tmp)
                        .await
                        .map_err(|_| ApiFailure::transport())?;
                    if n == 0 {
                        return Err(ApiFailure::malformed());
                    }
                    body.extend_from_slice(&tmp[..n]);
                    if body.len() > max_body + MAX_CHUNKED_OVERHEAD {
                        return Err(ApiFailure::too_large());
                    }
                }
            }
        }
    } else {
        loop {
            if body.len() > max_body {
                return Err(ApiFailure::too_large());
            }
            let n = stream
                .read(&mut tmp)
                .await
                .map_err(|_| ApiFailure::transport())?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&tmp[..n]);
        }
        if body.len() > max_body {
            return Err(ApiFailure::too_large());
        }
    }
    Ok(RawResponse {
        status,
        headers,
        body,
    })
}

fn parse_chunked(buf: &[u8], max_body: usize) -> Result<Option<Vec<u8>>, ApiFailure> {
    let mut pos = 0;
    let mut out = Vec::new();
    loop {
        let Some(line_end) = find_subslice(&buf[pos..], b"\r\n") else {
            return Ok(None);
        };
        let line =
            std::str::from_utf8(&buf[pos..pos + line_end]).map_err(|_| ApiFailure::malformed())?;
        let size_text = line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_text, 16).map_err(|_| ApiFailure::malformed())?;
        pos += line_end + 2;
        if size == 0 {
            // Terminal chunk, optionally followed by trailers ending in CRLF.
            if buf.len() >= pos + 2 && &buf[pos..pos + 2] == b"\r\n" {
                return Ok(Some(out));
            }
            if buf.len() >= pos + 2 {
                if let Some(trailer_end) = find_subslice(&buf[pos..], b"\r\n\r\n") {
                    let _ = trailer_end;
                    return Ok(Some(out));
                }
            }
            return Ok(None);
        }
        if out.len() + size > max_body {
            return Err(ApiFailure::too_large());
        }
        if buf.len() < pos + size + 2 {
            return Ok(None);
        }
        out.extend_from_slice(&buf[pos..pos + size]);
        pos += size;
        if &buf[pos..pos + 2] != b"\r\n" {
            return Err(ApiFailure::malformed());
        }
        pos += 2;
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeedEvent {
    Connection(ConnectionState),
    Event(ServerEvent),
}

pub struct EventFeed {
    client: SlotClient,
    ws: Option<WebSocketStream<UnixStream>>,
    backoff_ms: u64,
    need_backoff: bool,
}

impl EventFeed {
    pub fn new(client: SlotClient) -> Self {
        let backoff_ms = client.timeouts.backoff_base_ms;
        Self {
            client,
            ws: None,
            backoff_ms,
            need_backoff: false,
        }
    }

    fn drop_ws(&mut self) {
        self.ws = None;
        self.backoff_ms = self.client.timeouts.backoff_base_ms;
        self.need_backoff = true;
    }

    pub async fn next(&mut self) -> FeedEvent {
        loop {
            if self.ws.is_none() {
                if self.need_backoff {
                    let delay = self.backoff_ms;
                    tokio::time::sleep(Duration::from_millis(delay)).await;
                    let max = self
                        .client
                        .timeouts
                        .backoff_max_ms
                        .max(self.client.timeouts.backoff_base_ms);
                    self.backoff_ms = (self.backoff_ms.saturating_mul(2)).min(max);
                    self.need_backoff = false;
                }
                match self.client.connect_ws().await {
                    Ok(ws) => {
                        self.ws = Some(ws);
                        self.backoff_ms = self.client.timeouts.backoff_base_ms;
                        return FeedEvent::Connection(ConnectionState::Ok);
                    }
                    Err(()) => {
                        self.need_backoff = true;
                        if self.backoff_ms == 0 {
                            self.backoff_ms = 1;
                        }
                        return FeedEvent::Connection(ConnectionState::Reconnecting);
                    }
                }
            }
            let ws = self.ws.as_mut().expect("ws checked");
            match ws.next().await {
                Some(Ok(Message::Text(text))) => match parse_frame(text.as_str()) {
                    Ok(event) => return FeedEvent::Event(event),
                    Err(_) => {
                        self.drop_ws();
                        return FeedEvent::Connection(ConnectionState::Reconnecting);
                    }
                },
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => {
                    self.drop_ws();
                    return FeedEvent::Connection(ConnectionState::Reconnecting);
                }
                Some(Ok(_)) => continue,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_change_timeout_defaults_above_ocds_limit_and_keeps_overrides() {
        let default = SlotClient::new(PathBuf::from("/tmp/oc-test.sock"));
        assert_eq!(
            default.profile_change_timeout_ms(),
            DEFAULT_RELEASE_TIMEOUT_MS
        );
        const {
            assert!(DEFAULT_RELEASE_TIMEOUT_MS > 120_000);
            assert!(DEFAULT_CLOSE_TIMEOUT_MS > 90_000);
        }
        let fast = SlotClient::with_timeouts(
            PathBuf::from("/tmp/oc-test.sock"),
            ClientTimeouts {
                mutation_ms: 50,
                ..ClientTimeouts::default()
            },
        );
        assert_eq!(fast.profile_change_timeout_ms(), 50);
    }
}
