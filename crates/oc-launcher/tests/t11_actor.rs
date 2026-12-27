mod common;

use common::*;
use oc_launcher::client::ClientTimeouts;
use oc_launcher::pad::*;
use oc_launcher::runtime::{Launcher, LauncherConfig};
use oc_launcher::state::*;
use oc_launcher::windows::{WindowCommand, WindowEvent};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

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
    config.window.enabled = true;
    config.window.wayland = false;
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

fn drain(rx: &mut broadcast::Receiver<WindowCommand>) -> Vec<WindowCommand> {
    let mut out = Vec::new();
    loop {
        match rx.try_recv() {
            Ok(command) => out.push(command),
            Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
            Err(_) => break,
        }
    }
    out
}

fn top(launcher: &Launcher, id: u64, app_id: &str, activated: bool) {
    assert!(launcher.window_event(WindowEvent::Toplevel {
        id,
        app_id: app_id.into(),
        activated,
        minimized: false,
    }));
}

fn own(launcher: &Launcher) {
    assert!(launcher.window_event(WindowEvent::Ready));
    top(launcher, 1, oc_launcher::windows::LAUNCHER_APP_ID, true);
}

#[derive(Default)]
struct PadShared {
    paths: Vec<PathBuf>,
    chunks: HashMap<PathBuf, VecDeque<Vec<u8>>>,
    grabbed: HashSet<PathBuf>,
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

fn pad_push(pad: &TestPad, path: &Path, chunks: &[Vec<u8>]) {
    let mut s = pad.0.lock().unwrap();
    let q = s.chunks.entry(path.to_path_buf()).or_default();
    for chunk in chunks {
        q.push_back(chunk.clone());
    }
}

fn pad_accept(pad: &TestPad, path: &Path) {
    pad_push(pad, path, &[raw_event(1, 0x130, 1), raw_event(1, 0x130, 0)]);
}

async fn base_server(temp: &TempDir) -> FakeServer {
    let server = FakeServer::start(temp.path()).await;
    server.add_profile("a", "Perfil A", "free");
    server.set_games(vec![("steam", "1", "Game One", true)]);
    server
}

async fn running_game_with_window(
    launcher: &Launcher,
    server: &FakeServer,
    commands: &mut broadcast::Receiver<WindowCommand>,
) {
    own(launcher);
    tokio::time::sleep(Duration::from_millis(40)).await;
    let _ = drain(commands);
    assert!(launcher.action(Action::Launch {
        key: key("steam", "1")
    }));
    wait_for(launcher, 1500, |s| s.screen == Screen::OpeningGame).await;
    let deadline = Instant::now() + Duration::from_millis(1000);
    loop {
        if server
            .requests()
            .iter()
            .any(|r| r.method == "POST" && r.path == "/session/launch")
        {
            tokio::time::sleep(Duration::from_millis(60)).await;
            break;
        }
        assert!(Instant::now() < deadline, "launch request was not sent");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    server.set_game_state("steam", "1", Some("Game One"), "running");
    tokio::time::sleep(Duration::from_millis(100)).await;
    top(launcher, 2, "steam_app_1", true);
    tokio::time::sleep(Duration::from_millis(60)).await;
    top(launcher, 1, oc_launcher::windows::LAUNCHER_APP_ID, false);
    wait_for(launcher, 1500, |s| s.screen == Screen::Playing).await;
    tokio::time::sleep(Duration::from_millis(40)).await;
    let _ = drain(commands);
}

#[tokio::test(flavor = "multi_thread")]
async fn t11_natural_closing_shows_launcher_owns_pad_and_returns_to_games() {
    let temp = TempDir::new();
    let server = base_server(&temp).await;
    let pad = TestPad::default();
    let pad_path = PathBuf::from("/dev/input/event25");
    pad.0.lock().unwrap().paths.push(pad_path.clone());
    let launcher = Launcher::spawn_with_pad(config_for(&server), PadHub::new(pad.clone()));
    let mut commands = launcher.window_commands();
    let mut inputs = launcher.inputs();
    wait_for(&launcher, 1500, |s| {
        s.screen == Screen::Profiles && s.connection == ConnectionState::Ok
    })
    .await;
    assert!(launcher.action(Action::PickProfile { id: "a".into() }));
    wait_for(&launcher, 1500, |s| s.screen == Screen::Games).await;
    wait_for(&launcher, 1500, |s| !s.games.is_empty()).await;
    running_game_with_window(&launcher, &server, &mut commands).await;

    // Playing with the game window in front: launcher hidden, pad released.
    let deadline = Instant::now() + Duration::from_millis(800);
    while pad.0.lock().unwrap().grabbed.contains(&pad_path) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!pad.0.lock().unwrap().grabbed.contains(&pad_path));
    let _ = drain(&mut commands);

    // The game ends by itself: the closing snapshot shows the closing screen
    // with the client stage and the launcher seen with the pad.
    server.set_game_state_stage(
        "steam",
        "1",
        Some("Game One"),
        "closing",
        Some("closing_game"),
        None,
    );
    let state = wait_for(&launcher, 1500, |s| s.screen == Screen::ClosingGame).await;
    assert_eq!(state.game.as_ref().unwrap().state, GamePhase::Closing);
    assert_eq!(
        state.game.as_ref().unwrap().stage,
        Some(GameStage::ClosingGame)
    );
    assert!(!state.game.as_ref().unwrap().waiting);
    assert!(!state.game.as_ref().unwrap().source_window);
    assert!(state.error.is_none());
    tokio::time::sleep(Duration::from_millis(80)).await;
    let cmds = drain(&mut commands);
    assert!(
        cmds.contains(&WindowCommand::ShowLauncher),
        "closing snapshot did not show the launcher: {cmds:?}"
    );
    assert!(
        !cmds.contains(&WindowCommand::HideLauncher),
        "closing snapshot hid the launcher: {cmds:?}"
    );
    let deadline = Instant::now() + Duration::from_millis(800);
    while !pad.0.lock().unwrap().grabbed.contains(&pad_path) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        pad.0.lock().unwrap().grabbed.contains(&pad_path),
        "the launcher did not own the pad during closing"
    );
    pad_accept(&pad, &pad_path);
    let ev = tokio::time::timeout(Duration::from_millis(500), inputs.recv())
        .await
        .expect("pad input missing during closing")
        .expect("input event");
    assert_eq!(ev, InputEvent::Accept);

    server.set_game_state_stage(
        "steam",
        "1",
        Some("Game One"),
        "closing",
        Some("closing_client"),
        None,
    );
    let state = wait_for(&launcher, 1500, |s| {
        s.game.as_ref().and_then(|g| g.stage) == Some(GameStage::ClosingClient)
    })
    .await;
    assert_eq!(state.screen, Screen::ClosingGame);
    assert_eq!(
        state.game.as_ref().unwrap().client.as_deref(),
        Some("Steam")
    );
    // A source window mapping and asking for activation during closing never
    // takes the front from the launcher.
    top(&launcher, 9, "steam", true);
    tokio::time::sleep(Duration::from_millis(80)).await;
    let cmds = drain(&mut commands);
    assert!(
        !cmds.contains(&WindowCommand::HideLauncher),
        "closing source window hid the launcher: {cmds:?}"
    );
    assert!(
        pad.0.lock().unwrap().grabbed.contains(&pad_path),
        "the pad left the launcher during closing"
    );

    // Its normal ended event comes only after the client closed.
    server.end_game("steam", "1", "exited");
    let state = wait_for(&launcher, 1500, |s| {
        s.screen == Screen::Games && s.game.is_none()
    })
    .await;
    assert!(state.error.is_none());
    assert_eq!(state.games.len(), 1);
    let GameView { key: first_key, .. } = &state.games[0];
    assert_eq!(first_key, &key("steam", "1"));
    tokio::time::sleep(Duration::from_millis(60)).await;
    let cmds = drain(&mut commands);
    assert!(
        !cmds.contains(&WindowCommand::HideLauncher),
        "games screen after natural end hid the launcher: {cmds:?}"
    );
    assert!(pad.0.lock().unwrap().grabbed.contains(&pad_path));
    launcher.shutdown().await;
}
