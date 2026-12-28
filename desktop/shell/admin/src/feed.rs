//! Admin WebSocket event stream with bounded reconnect backoff and resync.

use crate::client::{AdminClient, Status};
use crate::error::AdminError;
use crate::ConnectionState;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::time::Duration;
use tokio::net::UnixStream;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

const MAX_WS_MESSAGE: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub enum AdminEvent {
    Snapshot {
        seq: u64,
        ready: bool,
        rebuild_error: Option<String>,
        snapshot: Value,
    },
    State {
        seq: u64,
        ready: bool,
        rebuild_error: Option<String>,
        snapshot: Value,
    },
    LibraryWarning {
        seq: u64,
        warning: Value,
    },
    Game {
        seq: u64,
        event: Value,
    },
    GameEnded {
        seq: u64,
        event: Value,
    },
    GameDetails {
        seq: u64,
        source: String,
        id: String,
    },
    Resync {
        reason: String,
    },
    Unknown {
        kind: String,
        raw: Value,
    },
}

impl AdminEvent {
    pub fn to_json(&self) -> Value {
        match self {
            AdminEvent::Snapshot { seq, snapshot, .. } => {
                json!({"type": "snapshot", "seq": seq, "snapshot": snapshot})
            }
            AdminEvent::State { seq, snapshot, .. } => {
                json!({"type": "state", "seq": seq, "snapshot": snapshot})
            }
            AdminEvent::LibraryWarning { seq, warning } => {
                json!({"type": "library_warning", "seq": seq, "warning": warning})
            }
            AdminEvent::Game { event, .. } | AdminEvent::GameEnded { event, .. } => event.clone(),
            AdminEvent::GameDetails { seq, source, id } => {
                json!({"type": "game_details", "seq": seq, "source": source, "id": id})
            }
            AdminEvent::Resync { reason } => json!({"type": "resync", "reason": reason}),
            AdminEvent::Unknown { raw, .. } => raw.clone(),
        }
    }

    pub fn kind(&self) -> &str {
        match self {
            AdminEvent::Snapshot { .. } => "snapshot",
            AdminEvent::State { .. } => "state",
            AdminEvent::LibraryWarning { .. } => "library_warning",
            AdminEvent::Game { .. } => "game",
            AdminEvent::GameEnded { .. } => "game_ended",
            AdminEvent::GameDetails { .. } => "game_details",
            AdminEvent::Resync { .. } => "resync",
            AdminEvent::Unknown { kind, .. } => kind,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum FeedEvent {
    Connection(ConnectionState),
    Event(AdminEvent),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConnectFailure {
    Stopped,
    Rebuilding,
    Retry,
}

enum WsRead {
    Text(String),
    FirstIgnored,
    Closed,
}

pub struct AdminFeed {
    client: AdminClient,
    ws: Option<WebSocketStream<UnixStream>>,
    state: Option<ConnectionState>,
    pending: VecDeque<FeedEvent>,
    need_backoff: bool,
    backoff_ms: u64,
    ever_connected: bool,
    reconnect_on_snapshot: bool,
    first_frame: bool,
}

impl AdminFeed {
    pub fn new(client: AdminClient) -> Self {
        let backoff_ms = client.timeouts.backoff_base_ms.max(1);
        Self {
            client,
            ws: None,
            state: None,
            pending: VecDeque::new(),
            need_backoff: false,
            backoff_ms,
            ever_connected: false,
            reconnect_on_snapshot: false,
            first_frame: false,
        }
    }

    pub fn connection_state(&self) -> Option<ConnectionState> {
        self.state
    }

    fn queue_state(&mut self, next: ConnectionState) {
        if self.state != Some(next) {
            self.state = Some(next);
            self.pending.push_back(FeedEvent::Connection(next));
        }
    }

    fn drop_ws(&mut self) {
        self.ws = None;
        self.first_frame = false;
        self.reconnect_on_snapshot = false;
        self.backoff_ms = self.client.timeouts.backoff_base_ms.max(1);
        self.need_backoff = true;
    }

    async fn connect(&mut self) -> Result<(), ConnectFailure> {
        let socket = self.client.socket.clone();
        let timeout_ms = self.client.timeouts.ws_connect_ms.max(1);
        let fut = async move {
            let stream = UnixStream::connect(&socket).await.map_err(|err| {
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                ) {
                    ConnectFailure::Stopped
                } else {
                    ConnectFailure::Retry
                }
            })?;
            let mut config = WebSocketConfig::default();
            config.max_message_size = Some(MAX_WS_MESSAGE);
            config.max_frame_size = Some(MAX_WS_MESSAGE);
            let (ws, _) = tokio_tungstenite::client_async_with_config(
                "ws://ocd/events",
                stream,
                Some(config),
            )
            .await
            .map_err(|err| match err {
                tokio_tungstenite::tungstenite::Error::Http(response)
                    if response.status().as_u16() == 503 =>
                {
                    ConnectFailure::Rebuilding
                }
                _ => ConnectFailure::Retry,
            })?;
            Ok::<_, ConnectFailure>(ws)
        };
        match timeout(Duration::from_millis(timeout_ms), fut).await {
            Ok(Ok(ws)) => {
                let was_connected = self.ever_connected;
                self.ever_connected = true;
                self.reconnect_on_snapshot = was_connected;
                self.first_frame = true;
                self.backoff_ms = self.client.timeouts.backoff_base_ms.max(1);
                self.ws = Some(ws);
                Ok(())
            }
            Ok(Err(failure)) => Err(failure),
            Err(_) => Err(ConnectFailure::Retry),
        }
    }

    pub async fn next(&mut self) -> FeedEvent {
        loop {
            if let Some(event) = self.pending.pop_front() {
                return event;
            }
            if self.ws.is_none() {
                if self.need_backoff {
                    let base = self.client.timeouts.backoff_base_ms.max(1);
                    let max = self.client.timeouts.backoff_max_ms.max(base);
                    let delay = self.backoff_ms;
                    tokio::time::sleep(Duration::from_millis(delay)).await;
                    self.backoff_ms = next_backoff_ms(delay, base, max);
                    self.need_backoff = false;
                }
                if self.state.is_none() {
                    self.queue_state(ConnectionState::Connecting);
                    if let Some(event) = self.pending.pop_front() {
                        return event;
                    }
                }
                match self.client.fetch_status().await {
                    Ok(Status { ready: true, .. }) => {
                        self.queue_state(ConnectionState::Connecting);
                        if let Some(event) = self.pending.pop_front() {
                            return event;
                        }
                        match self.connect().await {
                            Ok(()) => continue,
                            Err(failure) => {
                                self.need_backoff = true;
                                match failure {
                                    ConnectFailure::Stopped => {
                                        self.queue_state(ConnectionState::Stopped)
                                    }
                                    ConnectFailure::Rebuilding => {
                                        self.queue_state(ConnectionState::Rebuilding)
                                    }
                                    ConnectFailure::Retry => {
                                        self.queue_state(ConnectionState::Connecting)
                                    }
                                }
                                if let Some(event) = self.pending.pop_front() {
                                    return event;
                                }
                                continue;
                            }
                        }
                    }
                    Ok(_not_ready) => {
                        self.need_backoff = true;
                        self.queue_state(ConnectionState::Rebuilding);
                        if let Some(event) = self.pending.pop_front() {
                            return event;
                        }
                        continue;
                    }
                    Err(AdminError::NotRunning { .. }) => {
                        self.need_backoff = true;
                        self.queue_state(ConnectionState::Stopped);
                        if let Some(event) = self.pending.pop_front() {
                            return event;
                        }
                        continue;
                    }
                    Err(_) => {
                        self.need_backoff = true;
                        self.queue_state(ConnectionState::Connecting);
                        if let Some(event) = self.pending.pop_front() {
                            return event;
                        }
                        continue;
                    }
                }
            }

            let timeouts = self.client.timeouts.clone();
            let first = self.first_frame;
            let read = {
                let ws = self.ws.as_mut().expect("ws checked");
                if first {
                    match timeout(
                        Duration::from_millis(timeouts.ws_connect_ms.max(1)),
                        ws.next(),
                    )
                    .await
                    {
                        Ok(Some(Ok(Message::Text(text)))) => WsRead::Text(text.to_string()),
                        Ok(Some(Ok(Message::Ping(payload)))) => {
                            if ws.send(Message::Pong(payload)).await.is_err() {
                                WsRead::Closed
                            } else {
                                WsRead::FirstIgnored
                            }
                        }
                        Ok(Some(Ok(Message::Close(_)))) | Ok(None) | Ok(Some(Err(_))) | Err(_) => {
                            WsRead::Closed
                        }
                        Ok(Some(Ok(_))) => WsRead::FirstIgnored,
                    }
                } else {
                    read_ws_frame(ws, timeouts.ws_keepalive_ms, timeouts.ws_pong_ms).await
                }
            };
            match read {
                WsRead::FirstIgnored => continue,
                WsRead::Closed => {
                    self.drop_ws();
                    self.queue_state(ConnectionState::Connecting);
                    if let Some(event) = self.pending.pop_front() {
                        return event;
                    }
                    continue;
                }
                WsRead::Text(text) => {
                    let event = match parse_event_frame(&text) {
                        Ok(event) => event,
                        Err(()) => {
                            self.drop_ws();
                            self.queue_state(ConnectionState::Connecting);
                            if let Some(event) = self.pending.pop_front() {
                                return event;
                            }
                            continue;
                        }
                    };
                    if self.first_frame {
                        let ready = match &event {
                            AdminEvent::Snapshot { ready, .. } => *ready,
                            _ => {
                                self.drop_ws();
                                self.queue_state(ConnectionState::Connecting);
                                if let Some(event) = self.pending.pop_front() {
                                    return event;
                                }
                                continue;
                            }
                        };
                        self.first_frame = false;
                        let reconnect = self.reconnect_on_snapshot;
                        self.reconnect_on_snapshot = false;
                        if reconnect {
                            self.pending.push_back(FeedEvent::Event(AdminEvent::Resync {
                                reason: "reconnected".to_string(),
                            }));
                        }
                        let state = if ready {
                            ConnectionState::Ready
                        } else {
                            ConnectionState::Rebuilding
                        };
                        self.queue_state(state);
                        self.pending.push_back(FeedEvent::Event(event));
                        return self.pending.pop_front().expect("queued");
                    }
                    if let AdminEvent::Snapshot { ready, .. } | AdminEvent::State { ready, .. } =
                        &event
                    {
                        let ready = *ready;
                        let state = if ready {
                            ConnectionState::Ready
                        } else {
                            ConnectionState::Rebuilding
                        };
                        self.queue_state(state);
                    }
                    self.pending.push_back(FeedEvent::Event(event));
                    return self.pending.pop_front().expect("queued");
                }
            }
        }
    }
}

async fn read_ws_frame(
    ws: &mut WebSocketStream<UnixStream>,
    keepalive_ms: u64,
    pong_ms: u64,
) -> WsRead {
    loop {
        match timeout(Duration::from_millis(keepalive_ms.max(1)), ws.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => return WsRead::Text(text.to_string()),
            Ok(Some(Ok(Message::Ping(payload)))) => {
                if ws.send(Message::Pong(payload)).await.is_err() {
                    return WsRead::Closed;
                }
            }
            Ok(Some(Ok(Message::Close(_)))) | Ok(None) | Ok(Some(Err(_))) => return WsRead::Closed,
            Ok(Some(Ok(_))) => {}
            Err(_) => {
                if ws.send(Message::Ping(Default::default())).await.is_err() {
                    return WsRead::Closed;
                }
                match timeout(Duration::from_millis(pong_ms.max(1)), ws.next()).await {
                    Ok(Some(Ok(Message::Text(text)))) => return WsRead::Text(text.to_string()),
                    Ok(Some(Ok(Message::Pong(_)))) => {}
                    Ok(Some(Ok(Message::Ping(payload)))) => {
                        if ws.send(Message::Pong(payload)).await.is_err() {
                            return WsRead::Closed;
                        }
                    }
                    Ok(Some(Ok(Message::Close(_)))) | Ok(None) | Ok(Some(Err(_))) => {
                        return WsRead::Closed
                    }
                    Ok(Some(Ok(_))) => {}
                    Err(_) => return WsRead::Closed,
                }
            }
        }
    }
}

fn parse_event_frame(text: &str) -> Result<AdminEvent, ()> {
    if text.len() > MAX_WS_MESSAGE {
        return Err(());
    }
    let value: Value = serde_json::from_str(text).map_err(|_| ())?;
    let obj = value.as_object().ok_or(())?;
    let kind = obj.get("type").and_then(Value::as_str).ok_or(())?;
    let seq = obj.get("seq").and_then(Value::as_u64).ok_or(())?;
    match kind {
        "snapshot" | "state" => {
            let snapshot = obj.get("snapshot").cloned().ok_or(())?;
            let ready = snapshot.get("ready").and_then(Value::as_bool).ok_or(())?;
            let rebuild_error = match snapshot.get("rebuild_error") {
                None | Some(Value::Null) => None,
                Some(Value::String(text)) => Some(text.clone()),
                Some(_) => return Err(()),
            };
            if kind == "snapshot" {
                Ok(AdminEvent::Snapshot {
                    seq,
                    ready,
                    rebuild_error,
                    snapshot,
                })
            } else {
                Ok(AdminEvent::State {
                    seq,
                    ready,
                    rebuild_error,
                    snapshot,
                })
            }
        }
        "library_warning" => Ok(AdminEvent::LibraryWarning {
            seq,
            warning: obj.get("warning").cloned().ok_or(())?,
        }),
        "game" => Ok(AdminEvent::Game { seq, event: value }),
        "game_ended" => Ok(AdminEvent::GameEnded { seq, event: value }),
        "game_details" => Ok(AdminEvent::GameDetails {
            seq,
            source: obj
                .get("source")
                .and_then(Value::as_str)
                .ok_or(())?
                .to_string(),
            id: obj.get("id").and_then(Value::as_str).ok_or(())?.to_string(),
        }),
        other => Ok(AdminEvent::Unknown {
            kind: other.to_string(),
            raw: value,
        }),
    }
}

fn next_backoff_ms(current: u64, base: u64, max: u64) -> u64 {
    let base = base.max(1);
    let max = max.max(base);
    current.max(base).saturating_mul(2).min(max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_and_stays_bounded_by_max() {
        let mut delay = 25;
        let mut seen = Vec::new();
        for _ in 0..8 {
            seen.push(delay);
            delay = next_backoff_ms(delay, 25, 100);
        }
        assert_eq!(seen, vec![25, 50, 100, 100, 100, 100, 100, 100]);
        assert_eq!(next_backoff_ms(0, 0, 0), 1);
        assert_eq!(next_backoff_ms(5, 10, 3), 10);
    }

    #[test]
    fn events_roundtrip_to_the_documented_wire_json() {
        let snapshot =
            json!({"ready": true, "rebuild_error": null, "profiles": [], "consoles": []});
        let event = AdminEvent::Snapshot {
            seq: 3,
            ready: true,
            rebuild_error: None,
            snapshot: snapshot.clone(),
        };
        assert_eq!(
            event.to_json(),
            json!({"type": "snapshot", "seq": 3, "snapshot": snapshot})
        );
        assert_eq!(event.kind(), "snapshot");
        let resync = AdminEvent::Resync {
            reason: "reconnected".to_string(),
        };
        assert_eq!(
            resync.to_json(),
            json!({"type": "resync", "reason": "reconnected"})
        );
        assert_eq!(resync.kind(), "resync");
    }
}
