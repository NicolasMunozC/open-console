mod common;

use common::*;
use oc_launcher::client::*;
use oc_launcher::state::ConnectionState;
use oc_launcher::wire::*;
use std::time::{Duration, Instant};

fn short_timeouts() -> ClientTimeouts {
    ClientTimeouts {
        get_ms: 500,
        mutation_ms: 500,
        close_ms: 500,
        image_ms: 500,
        ws_connect_ms: 500,
        backoff_base_ms: 20,
        backoff_max_ms: 40,
    }
}

async fn next_within(feed: &mut EventFeed, ms: u64) -> FeedEvent {
    tokio::time::timeout(Duration::from_millis(ms), feed.next())
        .await
        .expect("event feed timed out")
}

#[tokio::test(flavor = "multi_thread")]
async fn http_requests_json_and_error_mapping() {
    let temp = TempDir::new();
    let server = FakeServer::start(temp.path()).await;
    server.add_profile("a", "Perfil A", "free");
    server.add_profile("b", "Perfil B", "in_use");
    server.set_games(vec![
        ("steam", "1", "Game One", true),
        ("steam", "2", "Game Two", false),
    ]);
    server.set_detail(
        "steam",
        "1",
        serde_json::json!({
            "source": "steam", "id": "1", "name": "Game One", "fully_installed": true,
            "description": "Una descripcion", "genres": ["Accion"], "developer": "Dev",
            "images": {"cover": "/games/steam/1/images/cover", "wide": "/games/steam/1/images/wide"}
        }),
    );
    server.set_image(
        "steam",
        "1",
        "cover",
        &[1, 2, 3, 4],
        "image/png",
        "\"etag-1\"",
    );

    let client = SlotClient::with_timeouts(server.path.clone(), short_timeouts());

    client.pick_profile("a").await.expect("pick a");
    let reqs = server.requests();
    assert_eq!(reqs[0].method, "POST");
    assert_eq!(reqs[0].path, "/session/profile");
    let body: serde_json::Value = serde_json::from_str(&reqs[0].body).unwrap();
    assert_eq!(body["profile"], "a");

    // picked profile now in use -> picking it again from idle/session? server allows self;
    // another in-use profile must map the API code and status
    let err = client.pick_profile("b").await.unwrap_err();
    assert_eq!(err.status, Some(409));
    assert_eq!(err.code.as_deref(), Some("profile_in_use"));

    client.leave_profile().await.expect("leave");
    let reqs = server.requests();
    let last = reqs.last().unwrap();
    assert_eq!(last.method, "DELETE");
    assert_eq!(last.path, "/session/profile");

    client.launch("steam", "1").await.expect("launch");
    let err = client.launch("steam", "2").await.unwrap_err();
    assert_eq!(err.status, Some(409));
    assert_eq!(err.code.as_deref(), Some("game_running"));
    client.close_game().await.expect("close");
    let reqs = server.requests();
    let last = reqs.last().unwrap();
    assert_eq!(last.method, "POST");
    assert_eq!(last.path, "/session/close-game");

    let games = client.fetch_games().await.expect("games");
    assert_eq!(games.len(), 2);
    assert_eq!(games[0].source, "steam");
    assert_eq!(games[0].id, "1");
    assert_eq!(games[0].name, "Game One");
    assert!(games[0].fully_installed);
    assert!(!games[1].fully_installed);

    let detail = client.fetch_detail("steam", "1").await.expect("detail");
    assert_eq!(detail.description.as_deref(), Some("Una descripcion"));
    assert_eq!(detail.genres.as_ref().unwrap(), &vec!["Accion".to_string()]);
    assert_eq!(detail.developer.as_deref(), Some("Dev"));
    assert!(detail.images.cover);
    assert!(detail.images.wide);
    assert!(!detail.images.logo);

    let err = client.fetch_detail("steam", "99").await.unwrap_err();
    assert_eq!(err.status, Some(404));
    assert_eq!(err.code.as_deref(), Some("game_not_found"));

    server.clear_requests();
    let image = client
        .fetch_image("steam", "1", ImageKind::Cover, None)
        .await
        .expect("image");
    match image {
        ImageFetch::Ok {
            bytes,
            content_type,
            etag,
        } => {
            assert_eq!(bytes, vec![1, 2, 3, 4]);
            assert_eq!(content_type, "image/png");
            assert_eq!(etag.as_deref(), Some("\"etag-1\""));
        }
        other => panic!("unexpected image answer {other:?}"),
    }
    let second = client
        .fetch_image("steam", "1", ImageKind::Cover, Some("\"etag-1\""))
        .await
        .expect("image 304");
    assert_eq!(second, ImageFetch::NotModified);
    let reqs = server.requests();
    assert_eq!(reqs.len(), 2);
    assert_eq!(
        reqs[1].headers.get("if-none-match").map(String::as_str),
        Some("\"etag-1\"")
    );
    let missing = client
        .fetch_image("steam", "1", ImageKind::Wide, None)
        .await
        .unwrap_err();
    assert_eq!(missing, ImageError::NotFound);
}

#[tokio::test(flavor = "multi_thread")]
async fn malformed_oversized_slow_and_bad_image_answers() {
    let temp = TempDir::new();
    let server = FakeServer::start(temp.path()).await;
    let mut timeouts = short_timeouts();
    timeouts.get_ms = 80;
    timeouts.image_ms = 80;
    let client = SlotClient::with_timeouts(server.path.clone(), timeouts);

    // malformed JSON body in a valid HTTP answer
    server.raw_override(
        "/games",
        0,
        b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n{bad}".to_vec(),
    );
    let err = client.fetch_games().await.unwrap_err();
    assert_eq!(err.kind, FailureKind::Malformed);

    // declared body larger than the JSON limit
    server.raw_override(
        "/games",
        0,
        b"HTTP/1.1 200 OK\r\nContent-Length: 999999999\r\n\r\n".to_vec(),
    );
    let err = client.fetch_games().await.unwrap_err();
    assert_eq!(err.kind, FailureKind::TooLarge);

    // header block over the limit
    let mut huge = b"HTTP/1.1 200 OK\r\nX-Pad: ".to_vec();
    huge.extend(std::iter::repeat_n(b'a', 20_000));
    huge.extend_from_slice(b"\r\n\r\n");
    server.raw_override("/games", 0, huge);
    let err = client.fetch_games().await.unwrap_err();
    assert_eq!(err.kind, FailureKind::TooLarge);

    // truncated body before content-length
    server.raw_override(
        "/games",
        0,
        b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{}".to_vec(),
    );
    let err = client.fetch_games().await.unwrap_err();
    assert_eq!(err.kind, FailureKind::Malformed);

    // slow answer times out instead of blocking forever
    server.raw_override(
        "/games",
        400,
        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}".to_vec(),
    );
    let start = Instant::now();
    let err = client.fetch_games().await.unwrap_err();
    assert_eq!(err.kind, FailureKind::Timeout);
    assert!(start.elapsed() < Duration::from_millis(350));
    server.clear_raw_override("/games");

    // oversized image declared size
    server.raw_override(
        "/games/steam/1/images/cover",
        0,
        b"HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: 20000000\r\n\r\n".to_vec(),
    );
    let err = client
        .fetch_image("steam", "1", ImageKind::Cover, None)
        .await
        .unwrap_err();
    assert_eq!(err, ImageError::TooLarge);

    // wrong content type
    server.raw_override(
        "/games/steam/1/images/cover",
        0,
        b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 2\r\n\r\nhi".to_vec(),
    );
    let err = client
        .fetch_image("steam", "1", ImageKind::Cover, None)
        .await
        .unwrap_err();
    assert_eq!(err, ImageError::Malformed);

    // server error status
    server.raw_override(
        "/games/steam/1/images/cover",
        0,
        b"HTTP/1.1 500 Nope\r\nContent-Length: 2\r\n\r\n{}".to_vec(),
    );
    let err = client
        .fetch_image("steam", "1", ImageKind::Cover, None)
        .await
        .unwrap_err();
    assert_eq!(err, ImageError::Http(500));
    server.clear_raw_override("/games/steam/1/images/cover");

    // missing socket -> transport failure, not a hang
    client_dummy_path(&temp).await;
}

async fn client_dummy_path(temp: &TempDir) {
    let client = SlotClient::with_timeouts(temp.path().join("absent.sock"), short_timeouts());
    let err = client.fetch_games().await.unwrap_err();
    assert_eq!(err.kind, FailureKind::Transport);
}

#[tokio::test(flavor = "multi_thread")]
async fn events_snapshot_updates_malformed_frame_and_restart() {
    let temp = TempDir::new();
    let mut server = FakeServer::start(temp.path()).await;
    server.add_profile("a", "Perfil A", "free");
    server.set_games(vec![("steam", "1", "Game One", true)]);

    let client = SlotClient::with_timeouts(server.path.clone(), short_timeouts());
    let mut feed = EventFeed::new(client.clone());
    assert_eq!(
        next_within(&mut feed, 1000).await,
        FeedEvent::Connection(ConnectionState::Ok)
    );
    match next_within(&mut feed, 1000).await {
        FeedEvent::Event(ServerEvent::Snapshot(s)) => {
            assert_eq!(s.console_name, "Sala");
            assert_eq!(s.profiles.len(), 1);
            assert!(s.session.game.is_none());
        }
        other => panic!("expected snapshot, got {other:?}"),
    }

    server.set_game_state("steam", "1", Some("Game One"), "running");
    match next_within(&mut feed, 1000).await {
        FeedEvent::Event(ServerEvent::Snapshot(s)) => {
            let game = s.session.game.expect("game in snapshot");
            assert_eq!(game.source, "steam");
            assert_eq!(game.id, "1");
            assert_eq!(game.state, WireGamePhase::Running);
        }
        other => panic!("expected state snapshot, got {other:?}"),
    }

    // malformed frame: dropped and reconnected with a fresh snapshot
    server.broadcast_text("this is not json");
    let dropped = next_within(&mut feed, 1000).await;
    assert_eq!(
        dropped,
        FeedEvent::Connection(ConnectionState::Reconnecting)
    );
    loop {
        match next_within(&mut feed, 1000).await {
            FeedEvent::Connection(ConnectionState::Ok) => break,
            FeedEvent::Connection(ConnectionState::Reconnecting) => continue,
            FeedEvent::Event(_) => continue,
        }
    }
    match next_within(&mut feed, 1000).await {
        FeedEvent::Event(ServerEvent::Snapshot(s)) => {
            assert!(
                s.session.game.is_some(),
                "fresh snapshot must rebuild state"
            );
        }
        other => panic!("expected fresh snapshot, got {other:?}"),
    }

    // game ended event and state snapshot
    server.end_game("steam", "1", "exited");
    let mut ended = None;
    let mut snap_none = false;
    for _ in 0..4 {
        match next_within(&mut feed, 1000).await {
            FeedEvent::Event(ServerEvent::GameEnded { source, id, reason }) => {
                ended = Some((source, id, reason));
            }
            FeedEvent::Event(ServerEvent::Snapshot(s)) => {
                if s.session.game.is_none() {
                    snap_none = true;
                }
            }
            FeedEvent::Connection(ConnectionState::Reconnecting) => continue,
            _ => {}
        }
        if ended.is_some() && snap_none {
            break;
        }
    }
    assert_eq!(
        ended,
        Some(("steam".into(), "1".into(), GameEndReason::Exited))
    );
    assert!(snap_none);

    // ocd restart: the socket disappears and comes back; client reconnects
    let connections_before = server.ws_connections();
    server.restart().await;
    let mut reconnected_snapshot = false;
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline && !reconnected_snapshot {
        match tokio::time::timeout(Duration::from_millis(300), feed.next()).await {
            Ok(FeedEvent::Connection(ConnectionState::Reconnecting)) => continue,
            Ok(FeedEvent::Connection(ConnectionState::Ok)) => {
                if let Ok(FeedEvent::Event(ServerEvent::Snapshot(s))) =
                    tokio::time::timeout(Duration::from_millis(500), feed.next()).await
                {
                    assert_eq!(s.console_name, "Sala");
                    reconnected_snapshot = true;
                }
            }
            Ok(FeedEvent::Event(ServerEvent::Snapshot(_))) => {
                reconnected_snapshot = true;
            }
            Ok(FeedEvent::Event(_)) => continue,
            Err(_) => continue,
        }
    }
    assert!(
        reconnected_snapshot,
        "did not get a fresh snapshot after restart"
    );
    assert!(server.ws_connections() > connections_before);
    let games = client.fetch_games().await.expect("HTTP after restart");
    assert_eq!(games.len(), 1);
}

#[test]
#[allow(clippy::assertions_on_constants)]
fn t11_close_request_outlasts_ocds_close_limit() {
    assert!(oc_launcher::client::DEFAULT_CLOSE_TIMEOUT_MS > 90_000);
    assert!(oc_launcher::client::DEFAULT_RELEASE_TIMEOUT_MS > 120_000);
}

#[tokio::test(flavor = "multi_thread")]
async fn close_and_release_timeouts_are_configured_and_dropped_connection_fails_promptly() {
    let temp = TempDir::new();
    let server = FakeServer::start(temp.path()).await;
    server.add_profile("a", "Perfil A", "free");

    // A slow close request uses the configured close limit and times out
    // there, not earlier.
    let mut timeouts = short_timeouts();
    timeouts.get_ms = 80;
    timeouts.image_ms = 80;
    timeouts.close_ms = 80;
    let client = SlotClient::with_timeouts(server.path.clone(), timeouts.clone());
    server.raw_override(
        "/session/close-game",
        300,
        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}".to_vec(),
    );
    let start = Instant::now();
    let err = client.close_game().await.unwrap_err();
    assert_eq!(err.kind, FailureKind::Timeout);
    assert!(start.elapsed() < Duration::from_millis(250));
    server.clear_raw_override("/session/close-game");

    // A dropped connection fails promptly even with a long configured limit.
    let mut long = short_timeouts();
    long.close_ms = 5_000;
    let client_long = SlotClient::with_timeouts(server.path.clone(), long.clone());
    server.raw_override(
        "/session/close-game",
        0,
        b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{}".to_vec(),
    );
    let start = Instant::now();
    let err = client_long.close_game().await.unwrap_err();
    assert_eq!(err.kind, FailureKind::Malformed);
    assert!(start.elapsed() < Duration::from_millis(500));
    server.clear_raw_override("/session/close-game");

    // Profile release/change uses its own configured limit.
    let mut release = short_timeouts();
    release.mutation_ms = 80;
    let client_release = SlotClient::with_timeouts(server.path.clone(), release);
    server.raw_override(
        "/session/profile",
        300,
        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}".to_vec(),
    );
    let start = Instant::now();
    let err = client_release.leave_profile().await.unwrap_err();
    assert_eq!(err.kind, FailureKind::Timeout);
    assert!(start.elapsed() < Duration::from_millis(250));
    server.clear_raw_override("/session/profile");
}
