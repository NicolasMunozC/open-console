mod common;

use common::*;
use oc_admin::*;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn fast_timeouts() -> ClientTimeouts {
    ClientTimeouts {
        request_ms: 500,
        long_ms: 500,
        ws_connect_ms: 500,
        ws_keepalive_ms: 5_000,
        ws_pong_ms: 500,
        backoff_base_ms: 20,
        backoff_max_ms: 40,
    }
}

fn snapshot_event(kind: &str, seq: u64, ready: bool, rebuild_error: Option<&str>) -> String {
    json!({
        "type": kind,
        "seq": seq,
        "snapshot": {
            "ready": ready,
            "rebuild_error": rebuild_error,
            "profiles": [],
            "consoles": [],
        }
    })
    .to_string()
}

async fn next_within(feed: &mut AdminFeed, ms: u64) -> FeedEvent {
    tokio::time::timeout(Duration::from_millis(ms), feed.next())
        .await
        .expect("feed timed out")
}

#[tokio::test(flavor = "multi_thread")]
async fn ready_connection_emits_connecting_ready_and_snapshot() {
    let temp = TempDir::new();
    let socket = temp.path().join("ocd.sock");
    let server = FakeAdmin::start(
        &socket,
        Arc::new(move |req| match req.path.as_str() {
            "/status" => Reply::json(200, r#"{"ready":true,"rebuild_error":null}"#),
            "/events" => Reply::ws(vec![snapshot_event("snapshot", 7, true, None)], 1_000),
            _ => Reply::json(200, "{}"),
        }),
    );
    let client = AdminClient::with_timeouts(socket, fast_timeouts());
    let mut feed = AdminFeed::new(client);

    assert_eq!(
        next_within(&mut feed, 300).await,
        FeedEvent::Connection(ConnectionState::Connecting)
    );
    assert_eq!(
        next_within(&mut feed, 800).await,
        FeedEvent::Connection(ConnectionState::Ready)
    );
    match next_within(&mut feed, 800).await {
        FeedEvent::Event(AdminEvent::Snapshot {
            seq,
            ready,
            rebuild_error,
            snapshot,
        }) => {
            assert_eq!(seq, 7);
            assert!(ready);
            assert_eq!(rebuild_error, None);
            assert_eq!(snapshot["ready"], json!(true));
        }
        other => panic!("unexpected {other:?}"),
    }
    drop(server);
}

#[tokio::test(flavor = "multi_thread")]
async fn rebuilding_status_emits_rebuilding_and_does_not_open_events() {
    let temp = TempDir::new();
    let socket = temp.path().join("ocd.sock");
    let ws_count = Arc::new(AtomicUsize::new(0));
    let count = ws_count.clone();
    let server = FakeAdmin::start(
        &socket,
        Arc::new(move |req| match req.path.as_str() {
            "/status" => Reply::json(
                200,
                r#"{"ready":false,"rebuild_error":"podman is not answering"}"#,
            ),
            "/events" => {
                count.fetch_add(1, Ordering::SeqCst);
                Reply::ws(vec![], 0)
            }
            _ => Reply::json(200, "{}"),
        }),
    );
    let client = AdminClient::with_timeouts(socket, fast_timeouts());
    let mut feed = AdminFeed::new(client);
    assert_eq!(
        next_within(&mut feed, 300).await,
        FeedEvent::Connection(ConnectionState::Connecting)
    );
    assert_eq!(
        next_within(&mut feed, 800).await,
        FeedEvent::Connection(ConnectionState::Rebuilding)
    );
    assert_eq!(ws_count.load(Ordering::SeqCst), 0);
    drop(server);
}

#[tokio::test(flavor = "multi_thread")]
async fn stopped_daemon_reports_stopped_and_recovers_when_socket_appears() {
    let temp = TempDir::new();
    let socket = temp.path().join("ocd.sock");
    let client = AdminClient::with_timeouts(socket.clone(), fast_timeouts());
    let mut feed = AdminFeed::new(client);
    assert_eq!(
        next_within(&mut feed, 300).await,
        FeedEvent::Connection(ConnectionState::Connecting)
    );
    assert_eq!(
        next_within(&mut feed, 500).await,
        FeedEvent::Connection(ConnectionState::Stopped)
    );

    let server = FakeAdmin::start(
        &socket,
        Arc::new(move |req| match req.path.as_str() {
            "/status" => Reply::json(200, r#"{"ready":true,"rebuild_error":null}"#),
            "/events" => Reply::ws(vec![snapshot_event("snapshot", 1, true, None)], 1_000),
            _ => Reply::json(200, "{}"),
        }),
    );
    let mut states = Vec::new();
    let mut saw_snapshot = false;
    let deadline = Instant::now() + Duration::from_millis(1_000);
    while Instant::now() < deadline && !saw_snapshot {
        match next_within(&mut feed, 500).await {
            FeedEvent::Connection(state) => states.push(state),
            FeedEvent::Event(AdminEvent::Snapshot { .. }) => saw_snapshot = true,
            _ => {}
        }
    }
    assert!(saw_snapshot, "snapshot after daemon came back");
    assert!(states.contains(&ConnectionState::Connecting));
    assert!(states.contains(&ConnectionState::Ready));
    drop(server);
}

#[tokio::test(flavor = "multi_thread")]
async fn dropped_event_stream_reconnects_with_bounded_backoff_and_resyncs() {
    let temp = TempDir::new();
    let socket = temp.path().join("ocd.sock");
    let ws_count = Arc::new(AtomicUsize::new(0));
    let count = ws_count.clone();
    let server = FakeAdmin::start(
        &socket,
        Arc::new(move |req| match req.path.as_str() {
            "/status" => Reply::json(200, r#"{"ready":true,"rebuild_error":null}"#),
            "/events" => {
                let n = count.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    Reply::ws(
                        vec![
                            snapshot_event("snapshot", 1, true, None),
                            snapshot_event("state", 2, true, None),
                        ],
                        20,
                    )
                } else {
                    Reply::ws(
                        vec![
                            snapshot_event("snapshot", 3, true, None),
                            json!({"type":"game","seq":4,"console":1,"source":"steam","id":"1","state":"running"}).to_string(),
                        ],
                        1_000,
                    )
                }
            }
            _ => Reply::json(200, "{}"),
        }),
    );
    let client = AdminClient::with_timeouts(socket, fast_timeouts());
    let mut feed = AdminFeed::new(client);

    let mut seen: Vec<FeedEvent> = Vec::new();
    let mut state_events = 0;
    let mut resync = 0;
    let mut ready_count = 0;
    let mut game_events = 0;
    let started = Instant::now();
    let deadline = started + Duration::from_millis(1_500);
    while Instant::now() < deadline {
        let event = next_within(&mut feed, 800).await;
        match &event {
            FeedEvent::Connection(ConnectionState::Ready) => ready_count += 1,
            FeedEvent::Event(AdminEvent::State { .. }) => state_events += 1,
            FeedEvent::Event(AdminEvent::Resync { reason }) => {
                assert_eq!(reason, "reconnected");
                resync += 1;
            }
            FeedEvent::Event(AdminEvent::Game { .. }) => game_events += 1,
            _ => {}
        }
        seen.push(event);
        if resync > 0 && ready_count >= 2 && game_events > 0 {
            break;
        }
    }
    assert_eq!(ws_count.load(Ordering::SeqCst), 2, "{seen:?}");
    assert_eq!(state_events, 1, "{seen:?}");
    assert_eq!(resync, 1, "{seen:?}");
    assert!(ready_count >= 2, "{seen:?}");
    assert_eq!(game_events, 1, "{seen:?}");
    assert!(started.elapsed() < Duration::from_millis(1_200));

    // The resync marker is delivered before the reconnected ready/snapshot.
    let resync_pos = seen
        .iter()
        .position(|e| matches!(e, FeedEvent::Event(AdminEvent::Resync { .. })))
        .unwrap();
    let snapshot_pos = seen
        .iter()
        .position(|e| matches!(e, FeedEvent::Event(AdminEvent::Snapshot { seq: 3, .. })))
        .unwrap();
    assert!(resync_pos < snapshot_pos, "{seen:?}");
    drop(server);
}

#[tokio::test(flavor = "multi_thread")]
async fn malformed_event_frame_drops_the_stream_and_reconnects() {
    let temp = TempDir::new();
    let socket = temp.path().join("ocd.sock");
    let ws_count = Arc::new(AtomicUsize::new(0));
    let count = ws_count.clone();
    let server = FakeAdmin::start(
        &socket,
        Arc::new(move |req| match req.path.as_str() {
            "/status" => Reply::json(200, r#"{"ready":true,"rebuild_error":null}"#),
            "/events" => {
                let n = count.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    Reply::ws(vec!["not json".to_string()], 20)
                } else {
                    Reply::ws(vec![snapshot_event("snapshot", 9, true, None)], 1_000)
                }
            }
            _ => Reply::json(200, "{}"),
        }),
    );
    let client = AdminClient::with_timeouts(socket, fast_timeouts());
    let mut feed = AdminFeed::new(client);
    let mut saw_resync = false;
    let mut saw_snapshot = false;
    let deadline = Instant::now() + Duration::from_millis(1_200);
    while Instant::now() < deadline && !(saw_resync && saw_snapshot) {
        match next_within(&mut feed, 600).await {
            FeedEvent::Event(AdminEvent::Resync { .. }) => saw_resync = true,
            FeedEvent::Event(AdminEvent::Snapshot { seq: 9, .. }) => saw_snapshot = true,
            _ => {}
        }
    }
    assert!(
        saw_resync && saw_snapshot,
        "reconnected after malformed frame"
    );
    assert!(ws_count.load(Ordering::SeqCst) >= 2);
    drop(server);
}

#[tokio::test(flavor = "multi_thread")]
async fn status_not_ready_then_ready_becomes_rebuilding_then_ready() {
    let temp = TempDir::new();
    let socket = temp.path().join("ocd.sock");
    let ready = Arc::new(AtomicBool::new(false));
    let flag = ready.clone();
    let recorded = Arc::new(Mutex::new(Vec::<Value>::new()));
    let server = FakeAdmin::start(
        &socket,
        Arc::new(move |req| match req.path.as_str() {
            "/status" => {
                if flag.load(Ordering::SeqCst) {
                    Reply::json(200, r#"{"ready":true,"rebuild_error":null}"#)
                } else {
                    Reply::json(200, r#"{"ready":false,"rebuild_error":"rebuilding"}"#)
                }
            }
            "/events" => Reply::ws(vec![snapshot_event("snapshot", 1, true, None)], 1_000),
            _ => Reply::json(200, "{}"),
        }),
    );
    let client = AdminClient::with_timeouts(socket, fast_timeouts());
    let mut feed = AdminFeed::new(client);
    assert_eq!(
        next_within(&mut feed, 300).await,
        FeedEvent::Connection(ConnectionState::Connecting)
    );
    assert_eq!(
        next_within(&mut feed, 500).await,
        FeedEvent::Connection(ConnectionState::Rebuilding)
    );
    ready.store(true, Ordering::SeqCst);
    let mut states = Vec::new();
    let mut saw_snapshot = false;
    let deadline = Instant::now() + Duration::from_millis(1_000);
    while Instant::now() < deadline && !saw_snapshot {
        match next_within(&mut feed, 500).await {
            FeedEvent::Connection(state) => states.push(state),
            FeedEvent::Event(AdminEvent::Snapshot { .. }) => saw_snapshot = true,
            _ => {}
        }
    }
    assert!(saw_snapshot);
    assert!(states.contains(&ConnectionState::Ready), "{states:?}");
    let _ = recorded.lock().unwrap().len();
    drop(server);
}

fn custom_timeouts(base: u64, max: u64) -> ClientTimeouts {
    ClientTimeouts {
        request_ms: 500,
        long_ms: 500,
        ws_connect_ms: 500,
        ws_keepalive_ms: 5_000,
        ws_pong_ms: 500,
        backoff_base_ms: base,
        backoff_max_ms: max,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn backoff_grows_when_the_stream_upgrades_and_drops_at_once() {
    let temp = TempDir::new();
    let socket = temp.path().join("ocd.sock");
    let attempts = Arc::new(Mutex::new(Vec::<Instant>::new()));
    let seen = attempts.clone();
    let server = FakeAdmin::start(
        &socket,
        Arc::new(move |req| match req.path.as_str() {
            "/status" => Reply::json(200, r#"{"ready":true,"rebuild_error":null}"#),
            "/events" => {
                seen.lock().unwrap().push(Instant::now());
                Reply::ws(vec![], 0)
            }
            _ => Reply::json(200, "{}"),
        }),
    );
    let client = AdminClient::with_timeouts(socket, custom_timeouts(40, 800));
    let mut feed = AdminFeed::new(client);
    let _ = tokio::time::timeout(Duration::from_millis(900), async {
        loop {
            feed.next().await;
        }
    })
    .await;
    let times = attempts.lock().unwrap().clone();
    assert!(times.len() >= 4, "attempts: {}", times.len());
    let first_gap = times[1].duration_since(times[0]);
    let later_gap = times[times.len() - 1].duration_since(times[times.len() - 2]);
    assert!(
        later_gap >= first_gap * 2,
        "backoff did not grow: first={first_gap:?} later={later_gap:?}"
    );
    drop(server);
}

#[tokio::test(flavor = "multi_thread")]
async fn backoff_grows_when_the_stream_sends_bad_first_frames() {
    let temp = TempDir::new();
    let socket = temp.path().join("ocd.sock");
    let attempts = Arc::new(Mutex::new(Vec::<Instant>::new()));
    let seen = attempts.clone();
    let server = FakeAdmin::start(
        &socket,
        Arc::new(move |req| match req.path.as_str() {
            "/status" => Reply::json(200, r#"{"ready":true,"rebuild_error":null}"#),
            "/events" => {
                seen.lock().unwrap().push(Instant::now());
                Reply::ws(vec!["not json".to_string()], 0)
            }
            _ => Reply::json(200, "{}"),
        }),
    );
    let client = AdminClient::with_timeouts(socket, custom_timeouts(40, 800));
    let mut feed = AdminFeed::new(client);
    let _ = tokio::time::timeout(Duration::from_millis(900), async {
        loop {
            feed.next().await;
        }
    })
    .await;
    let times = attempts.lock().unwrap().clone();
    assert!(times.len() >= 4, "attempts: {}", times.len());
    let first_gap = times[1].duration_since(times[0]);
    let later_gap = times[times.len() - 1].duration_since(times[times.len() - 2]);
    assert!(
        later_gap >= first_gap * 2,
        "backoff did not grow: first={first_gap:?} later={later_gap:?}"
    );
    drop(server);
}

#[tokio::test(flavor = "multi_thread")]
async fn unparseable_frame_is_skipped_with_a_resync_not_a_reconnect_loop() {
    let temp = TempDir::new();
    let socket = temp.path().join("ocd.sock");
    let ws_count = Arc::new(AtomicUsize::new(0));
    let count = ws_count.clone();
    let server = FakeAdmin::start(
        &socket,
        Arc::new(move |req| match req.path.as_str() {
            "/status" => Reply::json(200, r#"{"ready":true,"rebuild_error":null}"#),
            "/events" => {
                count.fetch_add(1, Ordering::SeqCst);
                Reply::ws(
                    vec![
                        snapshot_event("snapshot", 1, true, None),
                        "not json".to_string(),
                        json!({"type":"game","seq":3,"console":1,"source":"steam","id":"1","state":"running"}).to_string(),
                    ],
                    500,
                )
            }
            _ => Reply::json(200, "{}"),
        }),
    );
    let client = AdminClient::with_timeouts(socket, fast_timeouts());
    let mut feed = AdminFeed::new(client);
    let mut saw_snapshot = false;
    let mut saw_resync = false;
    let mut saw_game = false;
    let deadline = Instant::now() + Duration::from_millis(1_000);
    while Instant::now() < deadline && !(saw_snapshot && saw_resync && saw_game) {
        match next_within(&mut feed, 700).await {
            FeedEvent::Event(AdminEvent::Snapshot { .. }) => saw_snapshot = true,
            FeedEvent::Event(AdminEvent::Resync { .. }) => saw_resync = true,
            FeedEvent::Event(AdminEvent::Game { .. }) => saw_game = true,
            _ => {}
        }
    }
    assert!(
        saw_snapshot && saw_resync && saw_game,
        "events were not skipped-and-resynced"
    );
    assert_eq!(
        ws_count.load(Ordering::SeqCst),
        1,
        "must not reconnect for one bad frame"
    );
    drop(server);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_large_real_snapshot_above_64_kib_is_accepted() {
    let temp = TempDir::new();
    let socket = temp.path().join("ocd.sock");
    let ws_count = Arc::new(AtomicUsize::new(0));
    let count = ws_count.clone();
    let big_snapshot = json!({
        "type": "snapshot",
        "seq": 1,
        "snapshot": {
            "ready": true,
            "rebuild_error": null,
            "profiles": [{"id": "a", "name": "x".repeat(80_000), "state": "free"}],
            "consoles": [],
        }
    })
    .to_string();
    assert!(big_snapshot.len() > 80_000);
    let server = FakeAdmin::start(
        &socket,
        Arc::new(move |req| match req.path.as_str() {
            "/status" => Reply::json(200, r#"{"ready":true,"rebuild_error":null}"#),
            "/events" => {
                count.fetch_add(1, Ordering::SeqCst);
                Reply::ws(vec![big_snapshot.clone()], 500)
            }
            _ => Reply::json(200, "{}"),
        }),
    );
    let client = AdminClient::with_timeouts(socket, fast_timeouts());
    let mut feed = AdminFeed::new(client);
    let mut saw_snapshot = false;
    let deadline = Instant::now() + Duration::from_millis(800);
    while Instant::now() < deadline && !saw_snapshot {
        if let FeedEvent::Event(AdminEvent::Snapshot { snapshot, .. }) =
            next_within(&mut feed, 600).await
        {
            assert_eq!(
                snapshot["profiles"][0]["name"].as_str().unwrap().len(),
                80_000
            );
            saw_snapshot = true;
        }
    }
    assert!(saw_snapshot, "large snapshot was not delivered");
    assert_eq!(ws_count.load(Ordering::SeqCst), 1);
    drop(server);
}

#[tokio::test(flavor = "multi_thread")]
async fn later_rebuild_error_text_reaches_the_event_stream() {
    let temp = TempDir::new();
    let socket = temp.path().join("ocd.sock");
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let server = FakeAdmin::start(
        &socket,
        Arc::new(move |req| match req.path.as_str() {
            "/status" => {
                let n = count.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    Reply::json(200, r#"{"ready":false,"rebuild_error":"first error"}"#)
                } else {
                    Reply::json(200, r#"{"ready":false,"rebuild_error":"second error"}"#)
                }
            }
            "/events" => Reply::ws(vec![], 0),
            _ => Reply::json(200, "{}"),
        }),
    );
    let client = AdminClient::with_timeouts(socket, custom_timeouts(30, 100));
    let mut feed = AdminFeed::new(client);
    let mut saw_second = false;
    let deadline = Instant::now() + Duration::from_millis(1_000);
    while Instant::now() < deadline && !saw_second {
        if let FeedEvent::Event(event) = next_within(&mut feed, 500).await {
            let value = event.to_json();
            let text = value.to_string();
            if text.contains("second error") {
                saw_second = true;
            }
        }
    }
    assert!(saw_second, "changed rebuild error never reached the stream");
    drop(server);
}

#[tokio::test(flavor = "multi_thread")]
async fn backoff_resets_only_after_a_valid_snapshot_and_short_stable_time() {
    let temp = TempDir::new();
    let socket = temp.path().join("ocd.sock");
    let attempts = Arc::new(Mutex::new(Vec::<Instant>::new()));
    let seen = attempts.clone();
    let connections = Arc::new(AtomicUsize::new(0));
    let conns = connections.clone();
    let server = FakeAdmin::start(
        &socket,
        Arc::new(move |req| match req.path.as_str() {
            "/status" => Reply::json(200, r#"{"ready":true,"rebuild_error":null}"#),
            "/events" => {
                seen.lock().unwrap().push(Instant::now());
                let n = conns.fetch_add(1, Ordering::SeqCst);
                match n {
                    0 => Reply::ws(vec![], 0),
                    1 => Reply::ws(vec![snapshot_event("snapshot", 1, true, None)], 10),
                    2 => Reply::ws(vec![snapshot_event("snapshot", 2, true, None)], 1_150),
                    3 => Reply::ws(vec![], 0),
                    _ => Reply::ws(vec![snapshot_event("snapshot", 4, true, None)], 200),
                }
            }
            _ => Reply::json(200, "{}"),
        }),
    );
    let client = AdminClient::with_timeouts(socket, custom_timeouts(30, 500));
    let mut feed = AdminFeed::new(client);
    let _ = tokio::time::timeout(Duration::from_millis(2_200), async {
        loop {
            feed.next().await;
        }
    })
    .await;
    let times = attempts.lock().unwrap().clone();
    assert!(times.len() >= 5, "attempts: {}", times.len());
    let first_gap = times[1].duration_since(times[0]);
    let short_valid_gap = times[2].duration_since(times[1]);
    let after_stable_gap = times[4].duration_since(times[3]);
    assert!(
        short_valid_gap > first_gap,
        "a valid snapshot that drops before the stable time must not reset backoff: first={first_gap:?} short_valid={short_valid_gap:?}"
    );
    assert!(
        after_stable_gap <= first_gap * 3,
        "backoff did not reset after a stable valid stream: first={first_gap:?} after_stable={after_stable_gap:?}"
    );
    drop(server);
}

#[tokio::test(flavor = "multi_thread")]
async fn oversized_frame_falls_back_to_http_resync_without_flapping() {
    let temp = TempDir::new();
    let socket = temp.path().join("ocd.sock");
    let ws_count = Arc::new(AtomicUsize::new(0));
    let count = ws_count.clone();
    let server = FakeAdmin::start(
        &socket,
        Arc::new(move |req| match req.path.as_str() {
            "/status" => Reply::json(200, r#"{"ready":true,"rebuild_error":null}"#),
            "/events" => {
                count.fetch_add(1, Ordering::SeqCst);
                Reply::ws(
                    vec![
                        "x".repeat(4 * 1024 * 1024 + 64),
                        json!({"type":"game","seq":3,"console":1,"source":"steam","id":"1","state":"running"}).to_string(),
                    ],
                    300,
                )
            }
            _ => Reply::json(200, "{}"),
        }),
    );
    let client = AdminClient::with_timeouts(socket, fast_timeouts());
    let mut feed = AdminFeed::new(client);
    let mut saw_resync = false;
    let mut saw_game = false;
    let deadline = Instant::now() + Duration::from_millis(1_200);
    while Instant::now() < deadline && !(saw_resync && saw_game) {
        match next_within(&mut feed, 700).await {
            FeedEvent::Event(AdminEvent::Resync { .. }) => saw_resync = true,
            FeedEvent::Event(AdminEvent::Game { .. }) => saw_game = true,
            _ => {}
        }
    }
    assert!(
        saw_resync && saw_game,
        "oversized frame did not fall back to resync"
    );
    assert_eq!(
        ws_count.load(Ordering::SeqCst),
        1,
        "oversized frame must not flap reconnects"
    );
    drop(server);
}
