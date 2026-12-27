mod common;

use common::*;
use oc_launcher::client::ClientTimeouts;
use oc_launcher::flow::FOCUS_NEIGHBOURHOOD;
use oc_launcher::pad::*;
use oc_launcher::runtime::{Launcher, LauncherConfig};
use oc_launcher::state::*;
use oc_launcher::windows::WindowCommand;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn fast_timeouts() -> ClientTimeouts {
    ClientTimeouts {
        get_ms: 500,
        mutation_ms: 500,
        close_ms: 500,
        image_ms: 500,
        ws_connect_ms: 500,
        backoff_base_ms: 20,
        backoff_max_ms: 60,
    }
}

fn config_for(server: &FakeServer) -> LauncherConfig {
    let mut config = LauncherConfig::for_test(server.path.clone());
    config.timeouts = fast_timeouts();
    config
}

async fn wait_for<F>(launcher: &Launcher, ms: u64, mut pred: F) -> Arc<LauncherState>
where
    F: FnMut(&LauncherState) -> bool,
{
    let deadline = Instant::now() + Duration::from_millis(ms);
    loop {
        let state = launcher.current_state();
        if pred(&state) {
            return state;
        }
        if Instant::now() >= deadline {
            panic!("state wait timed out; last state: {state:?}");
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn key(source: &str, id: &str) -> String {
    oc_launcher::wire::make_game_key(source, id)
}

#[tokio::test(flavor = "multi_thread")]
async fn runtime_flow_actions_and_external_snapshots() {
    let temp = TempDir::new();
    let server = FakeServer::start(temp.path()).await;
    server.add_profile("a", "Perfil A", "free");
    server.add_profile("b", "Perfil B", "free");
    server.set_games(vec![
        ("steam", "1", "Game One", true),
        ("steam", "2", "Game Two", false),
    ]);
    server.set_detail(
        "steam",
        "1",
        serde_json::json!({
            "source": "steam", "id": "1", "name": "Game One", "fully_installed": true,
            "description": "Descripcion uno", "genres": ["Accion"], "developer": "Dev Uno",
            "images": {"cover": "/games/steam/1/images/cover", "wide": "/games/steam/1/images/wide"}
        }),
    );
    server.set_image("steam", "1", "cover", &[1, 2, 3], "image/png", "\"c1\"");
    server.set_image("steam", "1", "wide", &[4, 5, 6], "image/jpeg", "\"w1\"");

    let launcher = Launcher::spawn(config_for(&server));
    let state = wait_for(&launcher, 1500, |s| {
        s.screen == Screen::Profiles && s.connection == ConnectionState::Ok
    })
    .await;
    assert_eq!(state.version, 1);
    assert_eq!(state.console.name, "Sala");
    assert_eq!(state.profiles.len(), 2);
    assert_eq!(state.locale, "es");

    assert!(launcher.action(Action::PickProfile { id: "a".into() }));
    let state = wait_for(&launcher, 1500, |s| s.screen == Screen::Games).await;
    assert_eq!(state.profile.as_ref().unwrap().id, "a");
    let state = wait_for(&launcher, 1500, |s| {
        s.games.len() == 2
            && s.games[0].description.as_deref() == Some("Descripcion uno")
            && s.games[0].images.cover.is_some()
    })
    .await;
    assert_eq!(state.games[1].name, "Game Two");
    assert!(!state.games[1].installed);

    // timeouts never block actions; launch and game phases follow snapshots
    assert!(launcher.action(Action::Launch {
        key: key("steam", "1")
    }));
    wait_for(&launcher, 1500, |s| s.screen == Screen::OpeningGame).await;
    wait_for(&launcher, 1500, |s| {
        s.screen == Screen::OpeningGame
            && s.game.as_ref().map(|g| g.state) == Some(GamePhase::Opening)
    })
    .await;
    server.wait_launch_requested().await;
    server.set_game_state("steam", "1", Some("Game One"), "running");
    let state = wait_for(&launcher, 1500, |s| s.screen == Screen::Playing).await;
    assert_eq!(state.game.as_ref().unwrap().state, GamePhase::Running);
    assert_eq!(state.game.as_ref().unwrap().name, "Game One");

    server.set_game_state("steam", "1", Some("Game One"), "closing");
    wait_for(&launcher, 1500, |s| s.screen == Screen::ClosingGame).await;
    server.end_game("steam", "1", "closed");
    let state = wait_for(&launcher, 1500, |s| s.screen == Screen::Games).await;
    assert!(state.game.is_none());

    // leave_profile goes through DELETE and returns to profiles
    assert!(launcher.action(Action::LeaveProfile));
    let state = wait_for(&launcher, 1500, |s| s.screen == Screen::Profiles).await;
    assert!(state.profile.is_none());
    assert!(state.games.is_empty());

    // profile activated from the admin socket appears without any local action
    let games_before = server
        .requests()
        .iter()
        .filter(|r| r.path == "/games")
        .count();
    server.set_session_active(Some("b"));
    let state = wait_for(&launcher, 1500, |s| {
        s.screen == Screen::Games && s.profile.as_ref().map(|p| p.id.as_str()) == Some("b")
    })
    .await;
    assert!(state.games.is_empty() || state.games.len() == 2);
    wait_for(&launcher, 1500, |s| s.games.len() == 2).await;
    let games_after = server
        .requests()
        .iter()
        .filter(|r| r.path == "/games")
        .count();
    assert!(games_after > games_before);

    // profile released from outside returns to profiles
    server.set_session_active(None);
    let state = wait_for(&launcher, 1500, |s| s.screen == Screen::Profiles).await;
    assert!(state.profile.is_none());

    launcher.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn runtime_rebuilds_after_ocd_goes_down_and_comes_back() {
    let temp = TempDir::new();
    let mut server = FakeServer::start(temp.path()).await;
    server.add_profile("a", "Perfil A", "free");
    server.set_games(vec![("steam", "1", "Game One", true)]);
    server.set_detail(
        "steam",
        "1",
        serde_json::json!({"source":"steam","id":"1","name":"Game One","fully_installed":true,"description":"old"}),
    );
    server.set_session_active(Some("a"));

    let launcher = Launcher::spawn(config_for(&server));
    wait_for(&launcher, 1500, |s| {
        s.screen == Screen::Games
            && s.games.len() == 1
            && s.games[0].description.as_deref() == Some("old")
    })
    .await;
    let games_count = |server: &FakeServer| {
        server
            .requests()
            .iter()
            .filter(|r| r.path == "/games")
            .count()
    };
    let detail_count = |server: &FakeServer| {
        server
            .requests()
            .iter()
            .filter(|r| r.path == "/games/steam/1")
            .count()
    };
    let games_before = games_count(&server);
    let details_before = detail_count(&server);

    // ocd gone: connection reconnecting is published and the process survives
    server.go_down().await;
    let state = wait_for(&launcher, 1500, |s| {
        s.connection == ConnectionState::Reconnecting
    })
    .await;
    assert!(matches!(state.screen, Screen::Games | Screen::Loading));

    // ocd back with changed details: fresh snapshot rebuilds games and details
    server.set_detail(
        "steam",
        "1",
        serde_json::json!({"source":"steam","id":"1","name":"Game One","fully_installed":true,"description":"new"}),
    );
    server.come_back().await;
    let state = wait_for(&launcher, 2000, |s| {
        s.connection == ConnectionState::Ok
            && s.screen == Screen::Games
            && s.games.len() == 1
            && s.games[0].description.as_deref() == Some("new")
    })
    .await;
    assert_eq!(state.profile.as_ref().unwrap().id, "a");
    assert!(
        games_count(&server) > games_before,
        "games refetched after reconnect"
    );
    assert!(
        detail_count(&server) > details_before,
        "details refetched after reconnect"
    );
    // fresh snapshot cleared transient error state
    assert!(state.error.is_none());

    // a real socket restart (new listener) also recovers
    server.restart().await;
    wait_for(&launcher, 2500, |s| {
        s.connection == ConnectionState::Ok && s.screen == Screen::Games && s.games.len() == 1
    })
    .await;
    launcher.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn slow_details_and_images_never_block_the_flow() {
    let temp = TempDir::new();
    let server = FakeServer::start(temp.path()).await;
    server.add_profile("a", "Perfil A", "free");
    server.set_session_active(Some("a"));
    server.set_games(vec![
        ("steam", "1", "Game One", true),
        ("steam", "2", "Game Two", true),
    ]);
    // detail for game 1 hangs long; image hangs long; game 2 detail malformed
    server.raw_override(
        "/games/steam/1",
        400,
        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 60\r\n\r\n{\"source\":\"steam\",\"id\":\"1\",\"name\":\"Game One\"}      ".to_vec(),
    );
    server.raw_override(
        "/games/steam/2",
        0,
        b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n{bad}".to_vec(),
    );
    let launcher = Launcher::spawn(config_for(&server));
    let state = wait_for(&launcher, 1500, |s| {
        s.screen == Screen::Games && s.games.len() == 2
    })
    .await;
    // games list is visible while details are still in flight
    assert!(state.error.is_none());
    assert!(state.games[0].description.is_none());
    // action works immediately even with details hanging
    assert!(launcher.action(Action::Launch {
        key: key("steam", "1")
    }));
    wait_for(&launcher, 500, |s| s.screen == Screen::OpeningGame).await;
    // let slow detail finish / malformed one fail: game stays name-only, no error screen
    tokio::time::sleep(Duration::from_millis(500)).await;
    let state = launcher.current_state();
    assert!(state.screen != Screen::Error);
    assert!(state.error.is_none());
    launcher.shutdown().await;
}

// Minimal fake pad backend for runtime integration (real grab is T6e).
#[derive(Default)]
struct PadShared {
    paths: Vec<PathBuf>,
    chunks: HashMap<PathBuf, VecDeque<Vec<u8>>>,
    grabbed: HashSet<PathBuf>,
    grab_calls: Vec<(PathBuf, bool)>,
}

#[derive(Clone, Default)]
struct TestPad(Arc<Mutex<PadShared>>);

impl PadBackend for TestPad {
    fn scan(&mut self) -> Vec<PathBuf> {
        self.0.lock().unwrap().paths.clone()
    }
    fn open(&mut self, path: &Path) -> Result<(), OpenError> {
        if self.0.lock().unwrap().paths.iter().any(|p| p == path) {
            Ok(())
        } else {
            Err(OpenError::Gone)
        }
    }
    fn read(&mut self, path: &Path) -> Result<Vec<u8>, ReadError> {
        let mut s = self.0.lock().unwrap();
        if let Some(q) = s.chunks.get_mut(path) {
            if let Some(bytes) = q.pop_front() {
                return Ok(bytes);
            }
        }
        Err(ReadError::WouldBlock)
    }
    fn set_grab(&mut self, path: &Path, grab: bool) -> Result<(), GrabError> {
        let mut s = self.0.lock().unwrap();
        s.grab_calls.push((path.to_path_buf(), grab));
        if grab {
            s.grabbed.insert(path.to_path_buf());
        } else {
            s.grabbed.remove(path);
        }
        Ok(())
    }
    fn close(&mut self, path: &Path) {
        self.0.lock().unwrap().grabbed.remove(path);
    }
}

fn raw_event(ty: u16, code: u16, value: i32) -> Vec<u8> {
    let mut out = vec![0u8; 16];
    out.extend_from_slice(&ty.to_ne_bytes());
    out.extend_from_slice(&code.to_ne_bytes());
    out.extend_from_slice(&value.to_ne_bytes());
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn pad_input_arrives_during_slow_http_and_grab_follows_front() {
    let temp = TempDir::new();
    let server = FakeServer::start(temp.path()).await;
    server.add_profile("a", "Perfil A", "free");
    server.set_session_active(Some("a"));
    server.set_games(vec![("steam", "1", "Game One", true)]);
    // slow /games so the list stays empty while we exercise the pad
    let slow_games =
        br#"{"games":[{"source":"steam","id":"1","name":"Game One","fully_installed":true}]}"#;
    let mut raw = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        slow_games.len()
    )
    .into_bytes();
    raw.extend_from_slice(slow_games);
    server.raw_override("/games", 400, raw);

    let pad = TestPad::default();
    let pad_path = PathBuf::from("/dev/input/event20");
    pad.0.lock().unwrap().paths.push(pad_path.clone());
    let hub = PadHub::new(pad.clone());
    let launcher = Launcher::spawn_with_pad(config_for(&server), hub);
    let mut inputs = launcher.inputs();

    // wait for Games screen while /games is still delayed
    wait_for(&launcher, 1000, |s| s.screen == Screen::Games).await;
    let start = Instant::now();
    pad.0
        .lock()
        .unwrap()
        .chunks
        .entry(pad_path.clone())
        .or_default()
        .push_back(raw_event(1, 0x130, 1));
    let ev = tokio::time::timeout(Duration::from_millis(250), inputs.recv())
        .await
        .expect("pad input must not wait for slow HTTP")
        .expect("input event");
    assert_eq!(ev, InputEvent::Accept);
    assert!(start.elapsed() < Duration::from_millis(300));
    wait_for(&launcher, 1000, |s| s.pad.connected).await;
    // front with no game open: the pad belongs to the launcher
    assert!(pad.0.lock().unwrap().grabbed.contains(&pad_path));

    // let games finish loading, launch, game opens -> grab while launcher front
    server.clear_raw_override("/games");
    wait_for(&launcher, 1500, |s| s.games.len() == 1).await;
    assert!(launcher.action(Action::Launch {
        key: key("steam", "1")
    }));
    wait_for(&launcher, 1000, |s| s.screen == Screen::OpeningGame).await;
    server.wait_launch_requested().await;
    let deadline = Instant::now() + Duration::from_millis(800);
    while !pad.0.lock().unwrap().grabbed.contains(&pad_path) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(pad.0.lock().unwrap().grabbed.contains(&pad_path));
    server.set_game_state("steam", "1", Some("Game One"), "running");
    wait_for(&launcher, 1000, |s| s.screen == Screen::Playing).await;
    // chord toggles menu; grab stays while game is open
    for (code, value) in [(0x13a, 1), (0x13b, 1)] {
        pad.0
            .lock()
            .unwrap()
            .chunks
            .entry(pad_path.clone())
            .or_default()
            .push_back(raw_event(1, code, value));
    }
    wait_for(&launcher, 1000, |s| s.screen == Screen::Menu).await;
    assert!(pad.0.lock().unwrap().grabbed.contains(&pad_path));
    // game ends -> launcher still front, pad still grabbed until shutdown
    server.end_game("steam", "1", "exited");
    wait_for(&launcher, 1000, |s| s.screen == Screen::Games).await;
    assert!(pad.0.lock().unwrap().grabbed.contains(&pad_path));
    launcher.shutdown().await;
    assert!(pad.0.lock().unwrap().grabbed.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn window_commands_stream_is_present_and_quiet_without_window() {
    let temp = TempDir::new();
    let server = FakeServer::start(temp.path()).await;
    server.add_profile("a", "A", "free");
    let launcher = Launcher::spawn(config_for(&server));
    let mut commands = launcher.window_commands();
    wait_for(&launcher, 1000, |s| s.screen == Screen::Profiles).await;
    let quiet = tokio::time::timeout(Duration::from_millis(100), commands.recv()).await;
    assert!(
        quiet.is_err(),
        "window disabled mode emits no window commands"
    );
    let _ = WindowCommand::ShowLauncher;
    launcher.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn focus_neighbourhood_constant_is_five() {
    assert_eq!(FOCUS_NEIGHBOURHOOD, 5);
}

#[tokio::test(flavor = "multi_thread")]
async fn change_profile_waits_for_close_answer_and_retries_console_busy() {
    let temp = TempDir::new();
    let server = FakeServer::start(temp.path()).await;
    server.add_profile("a", "Perfil A", "free");
    server.set_session_active(Some("a"));
    server.set_games(vec![("steam", "1", "Game One", true)]);
    let launcher = Launcher::spawn(config_for(&server));
    wait_for(&launcher, 1500, |s| {
        s.screen == Screen::Games && s.games.len() == 1
    })
    .await;
    assert!(launcher.action(Action::Launch {
        key: key("steam", "1")
    }));
    server.wait_launch_requested().await;
    server.set_game_state("steam", "1", Some("Game One"), "running");
    wait_for(&launcher, 1500, |s| {
        s.screen == Screen::Playing && s.game.as_ref().map(|g| g.state) == Some(GamePhase::Running)
    })
    .await;
    assert!(launcher.action(Action::OpenMenu));
    wait_for(&launcher, 1500, |s| s.screen == Screen::Menu).await;

    // The slot server emits game_ended and removes the game some ms before
    // answering POST /session/close-game, holds the console busy meanwhile,
    // and refuses the first release even after that with console_busy.
    server.set_close_event_before_response(180);
    server.set_busy_releases(1);
    assert!(launcher.action(Action::LeaveProfile));
    wait_for(&launcher, 1500, |s| s.screen == Screen::ClosingGame).await;
    let deadline = Instant::now() + Duration::from_millis(1200);
    while !server
        .requests()
        .iter()
        .any(|r| r.path == "/session/close-game")
    {
        assert!(Instant::now() < deadline, "close-game was never requested");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // While our own close request is unanswered no release may be sent and
    // the closing screen stays up (never an immediate error).
    let state = wait_for(&launcher, 1500, |s| s.screen == Screen::Profiles).await;
    assert!(state.error.is_none(), "unexpected error: {:?}", state.error);
    assert!(state.profile.is_none());
    assert_eq!(
        server.release_during_close(),
        0,
        "launcher released the profile while its close request was still unanswered"
    );
    assert!(
        server
            .requests()
            .iter()
            .filter(|r| r.method == "DELETE" && r.path == "/session/profile")
            .count()
            >= 2,
        "the console_busy release was not retried"
    );
    launcher.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn profile_change_real_failure_shows_release_failed_error() {
    let temp = TempDir::new();
    let server = FakeServer::start(temp.path()).await;
    server.add_profile("a", "Perfil A", "free");
    server.set_session_active(Some("a"));
    server.set_games(vec![("steam", "1", "Game One", true)]);
    server.set_fail_release(true);
    let launcher = Launcher::spawn(config_for(&server));
    wait_for(&launcher, 1500, |s| s.screen == Screen::Games).await;
    assert!(launcher.action(Action::LeaveProfile));
    let state = wait_for(&launcher, 1500, |s| s.screen == Screen::Error).await;
    assert_eq!(state.error.as_ref().unwrap().code, ErrorCode::ReleaseFailed);
    assert!(state.error.as_ref().unwrap().retry);
    launcher.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn t11_slow_player_close_keeps_closing_and_releases_profile_without_retry() {
    let temp = TempDir::new();
    let server = FakeServer::start(temp.path()).await;
    server.add_profile("a", "Perfil A", "free");
    server.set_session_active(Some("a"));
    server.set_games(vec![("steam", "1", "Game One", true)]);
    let mut timeouts = fast_timeouts();
    timeouts.close_ms = 1_000;
    timeouts.mutation_ms = 1_000;
    let mut config = LauncherConfig::for_test(server.path.clone());
    config.timeouts = timeouts;
    let launcher = Launcher::spawn(config);
    wait_for(&launcher, 1500, |s| {
        s.screen == Screen::Games && s.games.len() == 1
    })
    .await;
    assert!(launcher.action(Action::Launch {
        key: key("steam", "1")
    }));
    server.wait_launch_requested().await;
    server.set_game_state("steam", "1", Some("Game One"), "running");
    wait_for(&launcher, 1500, |s| {
        s.screen == Screen::Playing && s.game.as_ref().map(|g| g.state) == Some(GamePhase::Running)
    })
    .await;
    assert!(launcher.action(Action::OpenMenu));
    wait_for(&launcher, 1500, |s| s.screen == Screen::Menu).await;

    server.set_close_event_before_response(180);
    assert!(launcher.action(Action::LeaveProfile));
    wait_for(&launcher, 1500, |s| s.screen == Screen::ClosingGame).await;
    let state = wait_for(&launcher, 1500, |s| s.screen == Screen::Profiles).await;
    assert!(state.error.is_none(), "unexpected error: {:?}", state.error);
    assert!(state.profile.is_none());
    assert_eq!(server.release_during_close(), 0);
    let releases = server
        .requests()
        .iter()
        .filter(|r| r.method == "DELETE" && r.path == "/session/profile")
        .count();
    assert_eq!(releases, 1, "profile release was attempted more than once");
    launcher.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn t11_dropped_close_connection_shows_close_error_promptly() {
    let temp = TempDir::new();
    let server = FakeServer::start(temp.path()).await;
    server.add_profile("a", "Perfil A", "free");
    server.set_session_active(Some("a"));
    server.set_games(vec![("steam", "1", "Game One", true)]);
    let mut timeouts = fast_timeouts();
    timeouts.close_ms = 5_000;
    let mut config = LauncherConfig::for_test(server.path.clone());
    config.timeouts = timeouts;
    let launcher = Launcher::spawn(config);
    wait_for(&launcher, 1500, |s| {
        s.screen == Screen::Games && s.games.len() == 1
    })
    .await;
    assert!(launcher.action(Action::Launch {
        key: key("steam", "1")
    }));
    server.wait_launch_requested().await;
    server.set_game_state("steam", "1", Some("Game One"), "running");
    wait_for(&launcher, 1500, |s| {
        s.screen == Screen::Playing && s.game.as_ref().map(|g| g.state) == Some(GamePhase::Running)
    })
    .await;
    assert!(launcher.action(Action::OpenMenu));
    wait_for(&launcher, 1500, |s| s.screen == Screen::Menu).await;
    server.raw_override(
        "/session/close-game",
        0,
        b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{}".to_vec(),
    );
    let start = Instant::now();
    assert!(launcher.action(Action::CloseGame));
    let state = wait_for(&launcher, 1000, |s| {
        s.screen == Screen::Error
            && s.error.as_ref().map(|e| e.code) == Some(ErrorCode::CloseFailed)
    })
    .await;
    assert!(state.error.as_ref().unwrap().retry);
    assert!(start.elapsed() < Duration::from_millis(800));
    launcher.shutdown().await;
}
