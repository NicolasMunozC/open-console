#![allow(dead_code)]

use futures_util::SinkExt;
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::{UnixListener, UnixStream};
use tokio::task::JoinHandle;
use tokio::time::sleep;
use tokio_tungstenite::tungstenite::Message;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new() -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!("oc-admin-test-{}-{id}", std::process::id()));
        std::fs::create_dir_all(&path).expect("create temp dir");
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

#[derive(Debug, Clone)]
pub struct HttpRequest {
    pub method: String,
    pub path: String,
    pub headers: HashMap<String, String>,
    pub body: String,
}

#[derive(Clone)]
pub enum Reply {
    Raw {
        bytes: Vec<u8>,
        delay_ms: u64,
    },
    Close,
    Ws {
        frames: Vec<String>,
        close_after_ms: u64,
    },
}

impl Reply {
    pub fn json(status: u16, body: &str) -> Self {
        Self::Raw {
            bytes: http_json(status, body),
            delay_ms: 0,
        }
    }

    pub fn delayed_json(status: u16, body: &str, delay_ms: u64) -> Self {
        Self::Raw {
            bytes: http_json(status, body),
            delay_ms,
        }
    }

    pub fn raw(bytes: &[u8]) -> Self {
        Self::Raw {
            bytes: bytes.to_vec(),
            delay_ms: 0,
        }
    }

    pub fn ws(frames: Vec<String>, close_after_ms: u64) -> Self {
        Self::Ws {
            frames,
            close_after_ms,
        }
    }
}

pub fn http_json(status: u16, body: &str) -> Vec<u8> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        409 => "Conflict",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Status",
    };
    format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

pub type Handler = std::sync::Arc<dyn Fn(&HttpRequest) -> Reply + Send + Sync>;

pub struct FakeAdmin {
    handle: JoinHandle<()>,
}

impl Drop for FakeAdmin {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

impl FakeAdmin {
    pub fn start(socket: &Path, handler: Handler) -> Self {
        if let Some(parent) = socket.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let listener = UnixListener::bind(socket).expect("bind fake admin socket");
        let handle = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let handler = handler.clone();
                tokio::spawn(async move {
                    let mut stream = stream;
                    let Some((request, raw_head)) = read_request(&mut stream).await else {
                        return;
                    };
                    match handler(&request) {
                        Reply::Raw { bytes, delay_ms } => {
                            if delay_ms > 0 {
                                sleep(std::time::Duration::from_millis(delay_ms)).await;
                            }
                            let _ = stream.write_all(&bytes).await;
                            let _ = stream.shutdown().await;
                        }
                        Reply::Close => {}
                        Reply::Ws {
                            frames,
                            close_after_ms,
                        } => {
                            let prefixed = PrefixedStream {
                                prefix: raw_head,
                                pos: 0,
                                inner: stream,
                            };
                            let Ok(mut ws) = tokio_tungstenite::accept_async(prefixed).await else {
                                return;
                            };
                            for frame in frames {
                                if ws.send(Message::Text(frame.into())).await.is_err() {
                                    return;
                                }
                                sleep(std::time::Duration::from_millis(5)).await;
                            }
                            if close_after_ms > 0 {
                                sleep(std::time::Duration::from_millis(close_after_ms)).await;
                            }
                            let _ = ws.close(None).await;
                        }
                    }
                });
            }
        });
        Self { handle }
    }
}

struct PrefixedStream {
    prefix: Vec<u8>,
    pos: usize,
    inner: UnixStream,
}

impl AsyncRead for PrefixedStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.pos < this.prefix.len() {
            let remaining = this.prefix.len() - this.pos;
            let n = remaining.min(buf.remaining());
            if n > 0 {
                let start = this.pos;
                buf.put_slice(&this.prefix[start..start + n]);
                this.pos += n;
            }
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut this.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for PrefixedStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}

async fn read_request(stream: &mut UnixStream) -> Option<(HttpRequest, Vec<u8>)> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        if let Some(pos) = find_subslice(&buffer, b"\r\n\r\n") {
            break pos + 4;
        }
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
    };
    let raw_head = buffer[..header_end].to_vec();
    let head = String::from_utf8_lossy(&raw_head).to_string();
    let mut lines = head.split("\r\n");
    let request_line = lines.next()?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_string();
    let path = parts.next()?.to_string();
    let mut headers = HashMap::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    let content_length = headers
        .get("content-length")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = buffer[header_end..].to_vec();
    while body.len() < content_length {
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
    }
    body.truncate(content_length);
    Some((
        HttpRequest {
            method,
            path,
            headers,
            body: String::from_utf8_lossy(&body).to_string(),
        },
        raw_head,
    ))
}

pub fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}
