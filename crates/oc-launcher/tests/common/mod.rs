#![allow(dead_code)]

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::broadcast;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new() -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let n = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let base = if Path::new("/tmp").is_dir() {
            PathBuf::from("/tmp")
        } else {
            std::env::temp_dir()
        };
        let path = base.join(format!("ocl-{}-{}-{}", std::process::id(), nanos, n));
        std::fs::create_dir(&path).expect("create temp dir");
        Self { path }
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[derive(Clone)]
pub struct ProfileRec {
    pub id: String,
    pub name: String,
    pub state: String,
    pub console_name: Option<String>,
    pub message: Option<String>,
}

#[derive(Clone)]
pub struct GameRec {
    pub source: String,
    pub id: String,
    pub name: String,
    pub fully_installed: bool,
}

#[derive(Clone)]
pub struct SessionGame {
    pub source: String,
    pub id: String,
    pub name: Option<String>,
    pub state: String,
    pub stage: Option<String>,
    pub progress: Option<u8>,
    pub attention: bool,
}

#[derive(Clone)]
pub struct ImageRec {
    pub bytes: Vec<u8>,
    pub content_type: String,
    pub etag: String,
}

#[derive(Clone)]
pub struct RawOverride {
    pub delay_ms: u64,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct RequestRec {
    pub method: String,
    pub path: String,
    pub headers: HashMap<String, String>,
    pub body: String,
}

struct Inner {
    console_name: String,
    profiles: Vec<ProfileRec>,
    session_state: String,
    session_profile: Option<String>,
    session_game: Option<SessionGame>,
    games: Vec<GameRec>,
    details: HashMap<String, Value>,
    images: HashMap<String, ImageRec>,
    raw_overrides: HashMap<String, RawOverride>,
    requests: Vec<RequestRec>,
    events: broadcast::Sender<String>,
    seq: u64,
    image_delay_ms: u64,
    image_inflight: usize,
    image_max_inflight: usize,
    ws_connections: usize,
    launch_initial_state: String,
    launches: usize,
    fail_close: bool,
    close_event_before_response_ms: u64,
    close_in_flight: bool,
    release_during_close: usize,
    busy_releases: usize,
    fail_release: bool,
}

pub struct FakeServer {
    pub path: PathBuf,
    inner: Arc<Mutex<Inner>>,
    kill: broadcast::Sender<()>,
    accept: Option<JoinHandle<()>>,
}

impl FakeServer {
    pub async fn start(dir: &Path) -> Self {
        let path = dir.join("ocd.sock");
        let listener = UnixListener::bind(&path).expect("bind fake slot socket");
        let (events, _) = broadcast::channel(128);
        let inner = Arc::new(Mutex::new(Inner {
            console_name: "Sala".into(),
            profiles: Vec::new(),
            session_state: "idle".into(),
            session_profile: None,
            session_game: None,
            games: Vec::new(),
            details: HashMap::new(),
            images: HashMap::new(),
            raw_overrides: HashMap::new(),
            requests: Vec::new(),
            events,
            seq: 0,
            image_delay_ms: 0,
            image_inflight: 0,
            image_max_inflight: 0,
            ws_connections: 0,
            launch_initial_state: "opening".into(),
            launches: 0,
            fail_close: false,
            close_event_before_response_ms: 0,
            close_in_flight: false,
            release_during_close: 0,
            busy_releases: 0,
            fail_release: false,
        }));
        let (kill, _) = broadcast::channel(16);
        let accept = tokio::spawn(accept_loop(listener, inner.clone(), kill.subscribe()));
        Self {
            path,
            inner,
            kill,
            accept: Some(accept),
        }
    }

    pub fn add_profile(&self, id: &str, name: &str, state: &str) {
        self.inner.lock().unwrap().profiles.push(ProfileRec {
            id: id.into(),
            name: name.into(),
            state: state.into(),
            console_name: (state == "in_use").then(|| "TV comedor".to_string()),
            message: None,
        });
    }

    pub fn set_profile_state(&self, id: &str, state: &str, where_: Option<&str>) {
        {
            let mut inner = self.inner.lock().unwrap();
            if let Some(p) = inner.profiles.iter_mut().find(|p| p.id == id) {
                p.state = state.into();
                p.console_name = where_.map(str::to_string);
            }
        }
        self.broadcast_snapshot();
    }

    pub fn set_session_active(&self, profile: Option<&str>) {
        {
            let mut inner = self.inner.lock().unwrap();
            match profile {
                Some(p) => {
                    inner.session_state = "active".into();
                    inner.session_profile = Some(p.into());
                }
                None => {
                    inner.session_state = "idle".into();
                    inner.session_profile = None;
                    inner.session_game = None;
                }
            }
        }
        self.broadcast_snapshot();
    }

    pub fn set_game_state(&self, source: &str, id: &str, name: Option<&str>, state: &str) {
        self.set_game_state_stage(source, id, name, state, None, None);
    }

    pub fn set_game_state_stage(
        &self,
        source: &str,
        id: &str,
        name: Option<&str>,
        state: &str,
        stage: Option<&str>,
        progress: Option<u8>,
    ) {
        {
            let mut inner = self.inner.lock().unwrap();
            inner.session_game = Some(SessionGame {
                source: source.into(),
                id: id.into(),
                name: name.map(str::to_string),
                state: state.into(),
                stage: stage.map(str::to_string),
                progress,
                attention: false,
            });
        }
        self.broadcast_snapshot();
    }

    pub fn set_game_attention(&self, attention: bool) {
        {
            let mut inner = self.inner.lock().unwrap();
            if let Some(g) = &mut inner.session_game {
                g.attention = attention;
            }
        }
        self.broadcast_snapshot();
    }

    pub fn set_game_state_attention(
        &self,
        source: &str,
        id: &str,
        name: Option<&str>,
        state: &str,
        attention: bool,
    ) {
        {
            let mut inner = self.inner.lock().unwrap();
            inner.session_game = Some(SessionGame {
                source: source.into(),
                id: id.into(),
                name: name.map(str::to_string),
                state: state.into(),
                stage: None,
                progress: None,
                attention,
            });
        }
        self.broadcast_snapshot();
    }

    pub fn end_game(&self, source: &str, id: &str, reason: &str) {
        let frame = {
            let mut inner = self.inner.lock().unwrap();
            if let Some(g) = &inner.session_game {
                if g.source == source && g.id == id {
                    inner.session_game = None;
                }
            }
            inner.seq += 1;
            let seq = inner.seq;
            let text = json!({
                "type": "game_ended",
                "seq": seq,
                "source": source,
                "id": id,
                "reason": reason
            })
            .to_string();
            let _ = inner.events.send(text);
            None::<()>
        };
        let _ = frame;
        self.broadcast_snapshot();
    }

    pub fn set_games(&self, games: Vec<(&str, &str, &str, bool)>) {
        let mut inner = self.inner.lock().unwrap();
        inner.games = games
            .into_iter()
            .map(|(source, id, name, installed)| GameRec {
                source: source.into(),
                id: id.into(),
                name: name.into(),
                fully_installed: installed,
            })
            .collect();
    }

    pub fn set_detail(&self, source: &str, id: &str, detail: Value) {
        self.inner
            .lock()
            .unwrap()
            .details
            .insert(format!("{source}:{id}"), detail);
    }

    pub fn set_image(
        &self,
        source: &str,
        id: &str,
        kind: &str,
        bytes: &[u8],
        content_type: &str,
        etag: &str,
    ) {
        self.inner.lock().unwrap().images.insert(
            format!("{source}:{id}:{kind}"),
            ImageRec {
                bytes: bytes.to_vec(),
                content_type: content_type.into(),
                etag: etag.into(),
            },
        );
    }

    pub fn raw_override(&self, path: &str, delay_ms: u64, bytes: Vec<u8>) {
        self.inner
            .lock()
            .unwrap()
            .raw_overrides
            .insert(path.into(), RawOverride { delay_ms, bytes });
    }

    pub fn clear_raw_override(&self, path: &str) {
        self.inner.lock().unwrap().raw_overrides.remove(path);
    }

    pub fn set_image_delay(&self, ms: u64) {
        self.inner.lock().unwrap().image_delay_ms = ms;
    }

    pub fn set_launch_initial_state(&self, state: &str) {
        self.inner.lock().unwrap().launch_initial_state = state.into();
    }

    pub fn set_fail_close(&self, fail: bool) {
        self.inner.lock().unwrap().fail_close = fail;
    }

    /// When non-zero, POST /session/close-game clears the game and sends its
    /// `game_ended` event this many milliseconds before answering the request;
    /// DELETE /session/profile is refused with console_busy meanwhile (the
    /// real ocd close operation still holds the console).
    pub fn set_close_event_before_response(&self, ms: u64) {
        self.inner.lock().unwrap().close_event_before_response_ms = ms;
    }

    /// Refuse the next N profile releases with 409 console_busy.
    pub fn set_busy_releases(&self, count: usize) {
        self.inner.lock().unwrap().busy_releases = count;
    }

    pub fn set_fail_release(&self, fail: bool) {
        self.inner.lock().unwrap().fail_release = fail;
    }

    pub fn release_during_close(&self) -> usize {
        self.inner.lock().unwrap().release_during_close
    }

    pub fn close_in_flight(&self) -> bool {
        self.inner.lock().unwrap().close_in_flight
    }

    pub fn image_max_inflight(&self) -> usize {
        self.inner.lock().unwrap().image_max_inflight
    }

    pub fn requests(&self) -> Vec<RequestRec> {
        self.inner.lock().unwrap().requests.clone()
    }

    /// Wait until the server has received and handled POST /session/launch,
    /// so a test can then move the fake game to `running` without racing the
    /// launch route (which would refuse it with `game_running`).
    pub async fn wait_launch_requested(&self) {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if self.inner.lock().unwrap().launches > 0 {
                return;
            }
            assert!(Instant::now() < deadline, "launch request was not sent");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    pub fn clear_requests(&self) {
        self.inner.lock().unwrap().requests.clear();
    }

    pub fn ws_connections(&self) -> usize {
        self.inner.lock().unwrap().ws_connections
    }

    pub fn broadcast_text(&self, text: &str) {
        let inner = self.inner.lock().unwrap();
        let _ = inner.events.send(text.to_string());
    }

    fn broadcast_snapshot(&self) {
        let _ = snapshot_frame(&self.inner);
    }

    pub fn force_close_ws(&self) {
        let _ = self.kill.send(());
    }

    pub async fn go_down(&mut self) {
        let _ = self.kill.send(());
        if let Some(task) = self.accept.take() {
            let _ = task.await;
        }
        let _ = std::fs::remove_file(&self.path);
    }

    pub async fn come_back(&mut self) {
        let listener = loop {
            match UnixListener::bind(&self.path) {
                Ok(listener) => break listener,
                Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        };
        let inner = self.inner.clone();
        let kill_rx = self.kill.subscribe();
        self.accept = Some(tokio::spawn(accept_loop(listener, inner, kill_rx)));
    }

    pub async fn restart(&mut self) {
        self.go_down().await;
        self.come_back().await;
    }
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        let _ = self.kill.send(());
        if let Some(task) = self.accept.take() {
            task.abort();
        }
    }
}

async fn accept_loop(
    listener: UnixListener,
    inner: Arc<Mutex<Inner>>,
    mut kill_rx: broadcast::Receiver<()>,
) {
    loop {
        tokio::select! {
            _ = kill_rx.recv() => break,
            res = listener.accept() => {
                match res {
                    Ok((stream, _)) => {
                        let inner = inner.clone();
                        let kill = kill_rx.resubscribe();
                        tokio::spawn(async move {
                            let _ = handle_conn(stream, inner, kill).await;
                        });
                    }
                    Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
                }
            }
        }
    }
}

fn snapshot_frame(inner: &Arc<Mutex<Inner>>) -> String {
    let mut inner = inner.lock().unwrap();
    inner.seq += 1;
    let text = render_snapshot(&inner);
    let _ = inner.events.send(text.clone());
    text
}

fn render_snapshot(inner: &Inner) -> String {
    let profiles: Vec<Value> = inner
        .profiles
        .iter()
        .map(|p| {
            let mut v = json!({"id": p.id, "name": p.name, "state": p.state});
            if let Some(c) = &p.console_name {
                v["console_name"] = json!(c);
            }
            if let Some(m) = &p.message {
                v["message"] = json!(m);
            }
            v
        })
        .collect();
    let mut session = json!({"state": inner.session_state});
    if let Some(p) = &inner.session_profile {
        session["profile"] = json!(p);
    }
    if let Some(g) = &inner.session_game {
        let mut gv = json!({"source": g.source, "id": g.id, "state": g.state});
        if let Some(n) = &g.name {
            gv["name"] = json!(n);
        }
        if let Some(stage) = &g.stage {
            gv["stage"] = json!(stage);
        }
        if let Some(progress) = g.progress {
            gv["progress"] = json!(progress);
        }
        if g.attention {
            gv["attention"] = json!(true);
        }
        session["game"] = gv;
    }
    json!({
        "type": "snapshot",
        "seq": inner.seq,
        "snapshot": {
            "ready": true,
            "console_name": inner.console_name,
            "profiles": profiles,
            "session": session,
        }
    })
    .to_string()
}

struct PrefixedStream {
    prefix: Vec<u8>,
    pos: usize,
    inner: UnixStream,
}

impl AsyncRead for PrefixedStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if self.pos < self.prefix.len() {
            let n = (self.prefix.len() - self.pos).min(buf.remaining());
            let start = self.pos;
            self.pos += n;
            buf.put_slice(&self.prefix[start..start + n]);
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for PrefixedStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

async fn handle_conn(
    mut stream: UnixStream,
    inner: Arc<Mutex<Inner>>,
    kill_rx: broadcast::Receiver<()>,
) -> std::io::Result<()> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let header_end;
    loop {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&tmp[..n]);
        if buf.len() > 128 * 1024 {
            return Ok(());
        }
        if let Some(pos) = find_subslice(&buf, b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
    }
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("").to_string();
    if path == "/events" || path.starts_with("/events?") {
        let prefixed = PrefixedStream {
            prefix: buf[..header_end].to_vec(),
            pos: 0,
            inner: stream,
        };
        return handle_ws(prefixed, inner, kill_rx).await;
    }
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let content_length: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    while buf.len() < header_end + content_length {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let body = String::from_utf8_lossy(&buf[header_end..])
        .chars()
        .take(content_length)
        .collect::<String>();

    let override_answer = {
        let recorded = RequestRec {
            method: method.clone(),
            path: path.clone(),
            headers: headers.clone(),
            body: body.clone(),
        };
        let mut inner = inner.lock().unwrap();
        inner.requests.push(recorded);
        inner.raw_overrides.get(&path).cloned()
    };
    if let Some(raw) = override_answer {
        if raw.delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(raw.delay_ms)).await;
        }
        let _ = stream.write_all(&raw.bytes).await;
        let _ = stream.shutdown().await;
        return Ok(());
    }

    let (status, extra_headers, body_bytes) = route(&inner, &method, &path, &headers, &body).await;
    let reason = match status {
        200 => "OK",
        304 => "Not Modified",
        400 => "Bad Request",
        404 => "Not Found",
        409 => "Conflict",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Status",
    };
    let mut answer = format!(
        "HTTP/1.1 {status} {reason}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body_bytes.len()
    );
    for (k, v) in extra_headers {
        answer.push_str(&format!("{k}: {v}\r\n"));
    }
    answer.push_str("\r\n");
    let mut out = answer.into_bytes();
    if status != 304 {
        out.extend_from_slice(&body_bytes);
    }
    let _ = stream.write_all(&out).await;
    let _ = stream.shutdown().await;
    Ok(())
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

async fn handle_ws<S>(
    stream: S,
    inner: Arc<Mutex<Inner>>,
    mut kill_rx: broadcast::Receiver<()>,
) -> std::io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
        return Ok(());
    };
    let mut events = {
        let mut inner = inner.lock().unwrap();
        inner.ws_connections += 1;
        inner.events.subscribe()
    };
    let first = {
        let mut inner = inner.lock().unwrap();
        inner.seq += 1;
        render_snapshot(&inner)
    };
    if ws.send(Message::text(first)).await.is_err() {
        return Ok(());
    }
    loop {
        tokio::select! {
            _ = kill_rx.recv() => {
                let _ = ws.close(None).await;
                break;
            }
            event = events.recv() => {
                match event {
                    Ok(text) => {
                        if ws.send(Message::text(text)).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            msg = ws.next() => {
                match msg {
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    _ => {}
                }
            }
        }
    }
    Ok(())
}

async fn route(
    inner: &Arc<Mutex<Inner>>,
    method: &str,
    path: &str,
    headers: &HashMap<String, String>,
    body: &str,
) -> (u16, Vec<(String, String)>, Vec<u8>) {
    let json_reply = |status: u16, value: Value| {
        (
            status,
            vec![("Content-Type".to_string(), "application/json".to_string())],
            value.to_string().into_bytes(),
        )
    };
    let segments: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    match (method, segments.as_slice()) {
        ("GET", ["games"]) => {
            let inner = inner.lock().unwrap();
            let games: Vec<Value> = inner
                .games
                .iter()
                .map(|g| {
                    json!({
                        "source": g.source,
                        "id": g.id,
                        "name": g.name,
                        "fully_installed": g.fully_installed
                    })
                })
                .collect();
            json_reply(200, json!({"games": games}))
        }
        ("GET", ["games", source, id]) => {
            let key = format!("{source}:{id}");
            let detail = inner.lock().unwrap().details.get(&key).cloned();
            match detail {
                Some(value) => json_reply(200, value),
                None => json_reply(
                    404,
                    json!({"error": {"code": "game_not_found", "message": "game not found"}}),
                ),
            }
        }
        ("GET", ["games", source, id, "images", kind]) => {
            let key = format!("{source}:{id}:{kind}");
            let (image, delay) = {
                let mut inner = inner.lock().unwrap();
                inner.image_inflight += 1;
                let inflight = inner.image_inflight;
                if inflight > inner.image_max_inflight {
                    inner.image_max_inflight = inflight;
                }
                let delay = inner.image_delay_ms;
                (inner.images.get(&key).cloned(), delay)
            };
            if delay > 0 {
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            let result = match image {
                Some(image) => {
                    let not_modified = headers
                        .get("if-none-match")
                        .map(|v| v == &image.etag)
                        .unwrap_or(false);
                    if not_modified {
                        (
                            304,
                            vec![("ETag".to_string(), image.etag.clone())],
                            Vec::new(),
                        )
                    } else {
                        (
                            200,
                            vec![
                                ("Content-Type".to_string(), image.content_type.clone()),
                                ("ETag".to_string(), image.etag.clone()),
                                ("Cache-Control".to_string(), "no-cache".to_string()),
                            ],
                            image.bytes.clone(),
                        )
                    }
                }
                None => (
                    404,
                    vec![("Content-Type".to_string(), "application/json".to_string())],
                    json!({"error": {"code": "image_not_found", "message": "image not found"}})
                        .to_string()
                        .into_bytes(),
                ),
            };
            inner.lock().unwrap().image_inflight -= 1;
            result
        }
        ("POST", ["session", "profile"]) => {
            let value: Value = serde_json::from_str(body).unwrap_or(Value::Null);
            let id = value.get("profile").and_then(Value::as_str).unwrap_or("");
            let mut inner = inner.lock().unwrap();
            let profile = inner.profiles.iter().find(|p| p.id == id).cloned();
            match profile {
                None => json_reply(
                    404,
                    json!({"error": {"code": "profile_not_found", "message": "nope"}}),
                ),
                Some(p) if p.state == "in_use" && inner.session_profile.as_deref() != Some(id) => {
                    json_reply(
                        409,
                        json!({"error": {"code": "profile_in_use", "message": "en uso en TV comedor"}}),
                    )
                }
                Some(_) => {
                    inner.session_state = "active".into();
                    inner.session_profile = Some(id.into());
                    inner.session_game = None;
                    if let Some(p) = inner.profiles.iter_mut().find(|p| p.id == id) {
                        p.state = "in_use".into();
                        p.console_name = Some("Sala".into());
                    }
                    let _ = snapshot_frame_lock(&mut inner);
                    json_reply(200, json!({"profile": id, "state": "active"}))
                }
            }
        }
        ("DELETE", ["session", "profile"]) => {
            let mut inner = inner.lock().unwrap();
            if inner.close_in_flight {
                inner.release_during_close += 1;
                return json_reply(
                    409,
                    json!({"error": {"code": "console_busy", "message": "console is busy"}}),
                );
            }
            if inner.busy_releases > 0 {
                inner.busy_releases -= 1;
                return json_reply(
                    409,
                    json!({"error": {"code": "console_busy", "message": "console is busy"}}),
                );
            }
            if inner.fail_release {
                return json_reply(
                    500,
                    json!({"error": {"code": "internal_error", "message": "release failed"}}),
                );
            }
            if let Some(id) = inner.session_profile.take() {
                if let Some(p) = inner.profiles.iter_mut().find(|p| p.id == id) {
                    p.state = "free".into();
                    p.console_name = None;
                }
            }
            inner.session_state = "idle".into();
            inner.session_game = None;
            let _ = snapshot_frame_lock(&mut inner);
            json_reply(200, json!({"profile": null, "state": "idle"}))
        }
        ("GET", ["session"]) => {
            let inner = inner.lock().unwrap();
            let mut session = json!({"state": inner.session_state});
            if let Some(p) = &inner.session_profile {
                session["profile"] = json!(p);
            }
            json_reply(200, json!({"session": session}))
        }
        ("POST", ["session", "launch"]) => {
            let value: Value = serde_json::from_str(body).unwrap_or(Value::Null);
            let source = value.get("source").and_then(Value::as_str).unwrap_or("");
            let id = value.get("id").and_then(Value::as_str).unwrap_or("");
            let mut inner = inner.lock().unwrap();
            inner.launches += 1;
            if inner.session_game.is_some() {
                json_reply(
                    409,
                    json!({"error": {"code": "game_running", "message": "a game is already running"}}),
                )
            } else {
                let name = inner
                    .games
                    .iter()
                    .find(|g| g.source == source && g.id == id)
                    .map(|g| g.name.clone());
                let initial = inner.launch_initial_state.clone();
                inner.session_game = Some(SessionGame {
                    source: source.into(),
                    id: id.into(),
                    name,
                    state: initial,
                    stage: None,
                    progress: None,
                    attention: false,
                });
                let _ = snapshot_frame_lock(&mut inner);
                json_reply(200, json!({"launched": {"source": source, "id": id}}))
            }
        }
        ("POST", ["session", "close-game"]) => {
            let delay_ms = {
                let mut inner = inner.lock().unwrap();
                if inner.fail_close {
                    return json_reply(
                        500,
                        json!({"error": {"code": "internal_error", "message": "close failed"}}),
                    );
                }
                let delay_ms = inner.close_event_before_response_ms;
                if delay_ms > 0 {
                    inner.close_in_flight = true;
                    let ended = inner
                        .session_game
                        .take()
                        .map(|g| (g.source, g.id))
                        .unwrap_or_else(|| ("steam".into(), "1".into()));
                    inner.seq += 1;
                    let seq = inner.seq;
                    let text = json!({
                        "type": "game_ended",
                        "seq": seq,
                        "source": ended.0,
                        "id": ended.1,
                        "reason": "closed"
                    })
                    .to_string();
                    let _ = inner.events.send(text);
                    let _ = snapshot_frame_lock(&mut inner);
                } else if let Some(game) = &mut inner.session_game {
                    game.state = "closing".into();
                    let _ = snapshot_frame_lock(&mut inner);
                }
                delay_ms
            };
            if delay_ms > 0 {
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                let mut inner = inner.lock().unwrap();
                inner.close_in_flight = false;
            }
            json_reply(200, json!({"closed": true}))
        }
        _ => json_reply(
            404,
            json!({"error": {"code": "not_found", "message": "no such route"}}),
        ),
    }
}

fn snapshot_frame_lock(inner: &mut Inner) -> String {
    inner.seq += 1;
    let text = render_snapshot(inner);
    let _ = inner.events.send(text.clone());
    text
}
