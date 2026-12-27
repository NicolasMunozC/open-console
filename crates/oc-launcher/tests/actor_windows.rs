mod common;

use common::*;
use oc_launcher::client::ClientTimeouts;
use oc_launcher::pad::*;
use oc_launcher::runtime::{Launcher, LauncherConfig};
use oc_launcher::state::*;
use oc_launcher::windows::{WindowCommand, WindowEvent, LAUNCHER_APP_ID};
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
    top_min(launcher, id, app_id, activated, false);
}

fn top_min(launcher: &Launcher, id: u64, app_id: &str, activated: bool, minimized: bool) {
    assert!(launcher.window_event(WindowEvent::Toplevel {
        id,
        app_id: app_id.into(),
        activated,
        minimized,
    }));
}

fn close(launcher: &Launcher, id: u64) {
    assert!(launcher.window_event(WindowEvent::Closed { id }));
}

fn own(launcher: &Launcher) {
    assert!(launcher.window_event(WindowEvent::Ready));
    top(launcher, 1, LAUNCHER_APP_ID, true);
}

// Minimal fake pad backend (same shape as runtime.rs).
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

fn pad_menu(pad: &TestPad, path: &Path) {
    pad_push(
        pad,
        path,
        &[
            raw_event(1, 0x13a, 1),
            raw_event(1, 0x13b, 1),
            raw_event(1, 0x13b, 0),
            raw_event(1, 0x13a, 0),
        ],
    );
}

fn pad_accept(pad: &TestPad, path: &Path) {
    pad_push(pad, path, &[raw_event(1, 0x130, 1), raw_event(1, 0x130, 0)]);
}

async fn start_launcher(server: &FakeServer) -> Launcher {
    let launcher = Launcher::spawn(config_for(server));
    wait_for(&launcher, 1500, |s| {
        s.screen == Screen::Profiles && s.connection == ConnectionState::Ok
    })
    .await;
    launcher
}

async fn to_games(launcher: &Launcher) {
    server_pick_games(launcher).await;
}

async fn server_pick_games(launcher: &Launcher) {
    assert!(launcher.action(Action::PickProfile { id: "a".into() }));
    wait_for(launcher, 1500, |s| s.screen == Screen::Games).await;
    wait_for(launcher, 1500, |s| !s.games.is_empty()).await;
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
    server.wait_launch_requested().await;
    server.set_game_state("steam", "1", Some("Game One"), "running");
    tokio::time::sleep(Duration::from_millis(100)).await;
    // The game window appeared after the game was known to run: eligible.
    top(launcher, 2, "steam_app_1", true);
    tokio::time::sleep(Duration::from_millis(60)).await;
    top(launcher, 1, LAUNCHER_APP_ID, false);
    wait_for(launcher, 1500, |s| s.screen == Screen::Playing).await;
    tokio::time::sleep(Duration::from_millis(40)).await;
    let _ = drain(commands);
}

#[tokio::test(flavor = "multi_thread")]
async fn f1_close_failure_shows_error_with_launcher_front_and_pad() {
    let temp = TempDir::new();
    let server = base_server(&temp).await;
    let pad = TestPad::default();
    let pad_path = PathBuf::from("/dev/input/event21");
    pad.0.lock().unwrap().paths.push(pad_path.clone());
    let launcher = Launcher::spawn_with_pad(config_for(&server), PadHub::new(pad.clone()));
    let mut commands = launcher.window_commands();
    let mut inputs = launcher.inputs();
    wait_for(&launcher, 1500, |s| {
        s.screen == Screen::Profiles && s.connection == ConnectionState::Ok
    })
    .await;
    to_games(&launcher).await;
    running_game_with_window(&launcher, &server, &mut commands).await;
    // The game owns the front and the pad after its window appeared.
    let deadline = Instant::now() + Duration::from_millis(800);
    while pad.0.lock().unwrap().grabbed.contains(&pad_path) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!pad.0.lock().unwrap().grabbed.contains(&pad_path));

    pad_menu(&pad, &pad_path);
    wait_for(&launcher, 1000, |s| s.screen == Screen::Menu).await;
    let _ = drain(&mut commands);
    server.set_fail_close(true);
    assert!(launcher.action(Action::CloseGame));
    let state = wait_for(&launcher, 1500, |s| s.screen == Screen::Error).await;
    assert_eq!(state.error.as_ref().unwrap().code, ErrorCode::CloseFailed);
    tokio::time::sleep(Duration::from_millis(60)).await;
    let after = drain(&mut commands);
    assert!(
        !after.contains(&WindowCommand::Activate(2)),
        "Error screen sent the game window back to the front: {after:?}"
    );
    let deadline = Instant::now() + Duration::from_millis(800);
    while !pad.0.lock().unwrap().grabbed.contains(&pad_path) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        pad.0.lock().unwrap().grabbed.contains(&pad_path),
        "the pad is not grabbed on the Error screen"
    );
    // Pad input reaches the page on Error, never the game behind.
    pad_accept(&pad, &pad_path);
    let ev = tokio::time::timeout(Duration::from_millis(500), inputs.recv())
        .await
        .expect("pad input missing on Error screen")
        .expect("input event");
    assert_eq!(ev, InputEvent::Accept);
    launcher.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn f2_close_and_change_profile_from_menu_keep_launcher_front_at_once() {
    for leave in [false, true] {
        let temp = TempDir::new();
        let server = base_server(&temp).await;
        let pad = TestPad::default();
        let pad_path = PathBuf::from("/dev/input/event22");
        pad.0.lock().unwrap().paths.push(pad_path.clone());
        let launcher = Launcher::spawn_with_pad(config_for(&server), PadHub::new(pad.clone()));
        let mut commands = launcher.window_commands();
        wait_for(&launcher, 1500, |s| {
            s.screen == Screen::Profiles && s.connection == ConnectionState::Ok
        })
        .await;
        to_games(&launcher).await;
        running_game_with_window(&launcher, &server, &mut commands).await;
        pad_menu(&pad, &pad_path);
        wait_for(&launcher, 1000, |s| s.screen == Screen::Menu).await;
        let _ = drain(&mut commands);
        // The close request is slow and ocd has not reported closing yet.
        let body = br#"{"closed":true}"#;
        let mut raw = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        raw.extend_from_slice(body);
        server.raw_override("/session/close-game", 500, raw);
        if leave {
            assert!(launcher.action(Action::LeaveProfile));
        } else {
            assert!(launcher.action(Action::CloseGame));
        }
        let state = wait_for(&launcher, 1000, |s| s.screen == Screen::ClosingGame).await;
        assert_eq!(
            state.game.as_ref().unwrap().state,
            GamePhase::Closing,
            "closing screen must be shown from the action at once"
        );
        tokio::time::sleep(Duration::from_millis(80)).await;
        let after = drain(&mut commands);
        assert!(
            !after.contains(&WindowCommand::Activate(2)),
            "closing screen (leave={leave}) jumped back to the game: {after:?}"
        );
        launcher.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn f3_f4_running_without_window_is_playing_waiting_with_menu_and_safe_cancel() {
    let temp = TempDir::new();
    let server = base_server(&temp).await;
    let launcher = start_launcher(&server).await;
    let mut commands = launcher.window_commands();
    to_games(&launcher).await;
    own(&launcher);
    tokio::time::sleep(Duration::from_millis(40)).await;
    let _ = drain(&mut commands);
    assert!(launcher.action(Action::Launch {
        key: key("steam", "1")
    }));
    wait_for(&launcher, 1500, |s| s.screen == Screen::OpeningGame).await;
    server.wait_launch_requested().await;
    // No game/source window ever took the front after running.
    server.set_game_state("steam", "1", Some("Game One"), "running");
    let state = wait_for(&launcher, 1500, |s| s.screen == Screen::Playing).await;
    assert_eq!(state.game.as_ref().unwrap().state, GamePhase::Running);
    assert!(
        state.game.as_ref().unwrap().waiting,
        "Playing in front without a window must expose the waiting view"
    );
    assert!(!state.game.as_ref().unwrap().source_window);
    let before = server.requests().len();
    assert!(launcher.action(Action::CancelOpening));
    tokio::time::sleep(Duration::from_millis(80)).await;
    let state = launcher.current_state();
    assert_eq!(state.screen, Screen::Playing);
    assert_eq!(state.game.as_ref().unwrap().state, GamePhase::Running);
    assert!(
        !server.requests()[before..]
            .iter()
            .any(|r| r.path == "/session/close-game"),
        "cancel_opening closed a running game"
    );
    // F4: the visible menu option (and SELECT+START) opens the menu.
    assert!(launcher.action(Action::OpenMenu));
    wait_for(&launcher, 1000, |s| s.screen == Screen::Menu).await;
    launcher.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn f5_resume_after_game_window_closes_activates_only_remaining_window() {
    let temp = TempDir::new();
    let server = base_server(&temp).await;
    let pad = TestPad::default();
    let pad_path = PathBuf::from("/dev/input/event23");
    pad.0.lock().unwrap().paths.push(pad_path.clone());
    let launcher = Launcher::spawn_with_pad(config_for(&server), PadHub::new(pad.clone()));
    let mut commands = launcher.window_commands();
    wait_for(&launcher, 1500, |s| {
        s.screen == Screen::Profiles && s.connection == ConnectionState::Ok
    })
    .await;
    to_games(&launcher).await;
    own(&launcher);
    // Older source window already present before Launch/Playing.
    top(&launcher, 2, "steam", false);
    tokio::time::sleep(Duration::from_millis(50)).await;
    let _ = drain(&mut commands);
    assert!(launcher.action(Action::Launch {
        key: key("steam", "1")
    }));
    wait_for(&launcher, 1500, |s| s.screen == Screen::OpeningGame).await;
    server.wait_launch_requested().await;
    server.set_game_state("steam", "1", Some("Game One"), "running");
    tokio::time::sleep(Duration::from_millis(100)).await;
    // Game window appears after running: eligible, hides the launcher and
    // takes the seat focus.
    top(&launcher, 3, "steam_app_1", false);
    wait_for(&launcher, 1500, |s| s.screen == Screen::Playing).await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    let during = drain(&mut commands);
    assert!(
        during.contains(&WindowCommand::HideLauncher),
        "playing with an eligible window did not hide the launcher: {during:?}"
    );
    assert!(
        during.contains(&WindowCommand::Activate(3)),
        "eligible game window did not get focus: {during:?}"
    );
    pad_menu(&pad, &pad_path);
    wait_for(&launcher, 1000, |s| s.screen == Screen::Menu).await;
    let _ = drain(&mut commands);
    close(&launcher, 3);
    tokio::time::sleep(Duration::from_millis(60)).await;
    let _ = drain(&mut commands);
    assert!(launcher.action(Action::ResumeGame));
    wait_for(&launcher, 1000, |s| s.screen == Screen::Playing).await;
    tokio::time::sleep(Duration::from_millis(80)).await;
    let after = drain(&mut commands);
    assert!(
        after.contains(&WindowCommand::HideLauncher),
        "resume did not hide the launcher over the remaining window: {after:?}"
    );
    assert!(
        !after.contains(&WindowCommand::Activate(3)),
        "resume activated the closed window: {after:?}"
    );
    launcher.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn f6_first_snapshot_running_never_brings_an_old_window_forward() {
    let temp = TempDir::new();
    let server = base_server(&temp).await;
    server.set_launch_initial_state("running");
    let launcher = start_launcher(&server).await;
    let mut commands = launcher.window_commands();
    to_games(&launcher).await;
    own(&launcher);
    top(&launcher, 2, "steam", false);
    tokio::time::sleep(Duration::from_millis(50)).await;
    let _ = drain(&mut commands);
    assert!(launcher.action(Action::Launch {
        key: key("steam", "1")
    }));
    let state = wait_for(&launcher, 1500, |s| {
        s.screen == Screen::Playing && s.game.as_ref().map(|g| g.state) == Some(GamePhase::Running)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(80)).await;
    let after = drain(&mut commands);
    assert!(
        !after.contains(&WindowCommand::Activate(2)),
        "old source window was brought forward by the first running snapshot: {after:?}"
    );
    assert!(
        state.game.as_ref().unwrap().waiting,
        "launcher in front with an old, ineligible window must wait"
    );
    assert!(
        state.game.as_ref().unwrap().source_window,
        "waiting view must know the old window can be shown on request"
    );
    // Asking to see it is the only way it comes forward (exception b/a).
    assert!(launcher.action(Action::ShowSource));
    tokio::time::sleep(Duration::from_millis(80)).await;
    let after = drain(&mut commands);
    assert!(
        after.contains(&WindowCommand::HideLauncher),
        "show_source did not hide the launcher to show the existing window: {after:?}"
    );
    launcher.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_window_opened_under_the_menu_never_takes_the_front_and_wins_resume() {
    let temp = TempDir::new();
    let server = base_server(&temp).await;
    let launcher = start_launcher(&server).await;
    let mut commands = launcher.window_commands();
    to_games(&launcher).await;
    running_game_with_window(&launcher, &server, &mut commands).await;
    assert!(launcher.action(Action::OpenMenu));
    wait_for(&launcher, 1000, |s| s.screen == Screen::Menu).await;
    let _ = drain(&mut commands);
    top(&launcher, 3, "late", true);
    tokio::time::sleep(Duration::from_millis(80)).await;
    let under_menu = drain(&mut commands);
    assert!(
        !under_menu.contains(&WindowCommand::HideLauncher),
        "a window under the menu hid the launcher: {under_menu:?}"
    );
    assert!(
        !under_menu.contains(&WindowCommand::Activate(3)),
        "a window under the menu took the front: {under_menu:?}"
    );
    top(&launcher, 3, "late", false);
    top(&launcher, 1, LAUNCHER_APP_ID, true);
    tokio::time::sleep(Duration::from_millis(60)).await;
    let _ = drain(&mut commands);
    assert!(launcher.action(Action::ResumeGame));
    wait_for(&launcher, 1000, |s| s.screen == Screen::Playing).await;
    tokio::time::sleep(Duration::from_millis(80)).await;
    let resumed = drain(&mut commands);
    assert!(
        resumed.contains(&WindowCommand::HideLauncher),
        "resume did not hide the launcher: {resumed:?}"
    );
    assert!(
        resumed.contains(&WindowCommand::Activate(3)),
        "resume did not focus the window mapped after the menu opened: {resumed:?}"
    );
    assert!(
        !resumed.contains(&WindowCommand::Activate(2)),
        "resume focused the older window instead of the one mapped under the menu: {resumed:?}"
    );
    launcher.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn resume_uses_the_front_before_menu_known_before_the_screen_change() {
    let temp = TempDir::new();
    let server = base_server(&temp).await;
    let launcher = start_launcher(&server).await;
    let mut commands = launcher.window_commands();
    to_games(&launcher).await;
    own(&launcher);
    tokio::time::sleep(Duration::from_millis(40)).await;
    let _ = drain(&mut commands);
    assert!(launcher.action(Action::Launch {
        key: key("steam", "1")
    }));
    wait_for(&launcher, 1500, |s| s.screen == Screen::OpeningGame).await;
    server.wait_launch_requested().await;
    server.set_game_state("steam", "1", Some("Game One"), "running");
    wait_for(&launcher, 1500, |s| s.screen == Screen::Playing).await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    let _ = drain(&mut commands);
    // Two game windows appeared after running: the newer by appearance (3)
    // owns the front. Activating the older one later changes activation order,
    // not the front window.
    top(&launcher, 2, "steam_app_1", false);
    tokio::time::sleep(Duration::from_millis(60)).await;
    top(&launcher, 3, "steam_app_1_main", false);
    tokio::time::sleep(Duration::from_millis(60)).await;
    top(&launcher, 2, "steam_app_1", true);
    tokio::time::sleep(Duration::from_millis(60)).await;
    let _ = drain(&mut commands);
    assert!(launcher.action(Action::OpenMenu));
    wait_for(&launcher, 1000, |s| s.screen == Screen::Menu).await;
    let _ = drain(&mut commands);
    assert!(launcher.action(Action::ResumeGame));
    wait_for(&launcher, 1000, |s| s.screen == Screen::Playing).await;
    tokio::time::sleep(Duration::from_millis(80)).await;
    let resumed = drain(&mut commands);
    assert!(
        resumed.contains(&WindowCommand::Activate(3)),
        "resume did not use the front window known before the screen changed: {resumed:?}"
    );
    assert!(
        !resumed.contains(&WindowCommand::Activate(2)),
        "resume used the later activation order instead of the pre-menu front: {resumed:?}"
    );
    launcher.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn z1_seen_and_focus_are_separate_and_pad_follows_seen() {
    let temp = TempDir::new();
    let server = base_server(&temp).await;
    let pad = TestPad::default();
    let pad_path = PathBuf::from("/dev/input/event24");
    pad.0.lock().unwrap().paths.push(pad_path.clone());
    let launcher = Launcher::spawn_with_pad(config_for(&server), PadHub::new(pad.clone()));
    let mut commands = launcher.window_commands();
    let mut inputs = launcher.inputs();
    wait_for(&launcher, 1500, |s| {
        s.screen == Screen::Profiles && s.connection == ConnectionState::Ok
    })
    .await;
    to_games(&launcher).await;
    own(&launcher);
    tokio::time::sleep(Duration::from_millis(60)).await;
    let _ = drain(&mut commands);

    assert!(launcher.action(Action::Launch {
        key: key("steam", "1")
    }));
    wait_for(&launcher, 1500, |s| s.screen == Screen::OpeningGame).await;
    server.wait_launch_requested().await;
    let _ = drain(&mut commands);

    // Source window appears while opening (attention false): the launcher
    // stays seen on top and keeps the pad, but the window gets the seat focus.
    top(&launcher, 2, "steam", false);
    let mut got_focus = false;
    for _ in 0..80 {
        let cmds = drain(&mut commands);
        assert!(
            !cmds.contains(&WindowCommand::HideLauncher),
            "source window hid the launcher while opening: {cmds:?}"
        );
        if cmds.contains(&WindowCommand::Activate(2)) {
            got_focus = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(got_focus, "source window did not get seat focus");
    let deadline = Instant::now() + Duration::from_millis(800);
    while !pad.0.lock().unwrap().grabbed.contains(&pad_path) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(pad.0.lock().unwrap().grabbed.contains(&pad_path));
    // The launcher page gets pad events because the launcher is seen.
    pad_accept(&pad, &pad_path);
    let ev = tokio::time::timeout(Duration::from_millis(500), inputs.recv())
        .await
        .expect("pad input missing while the launcher is seen")
        .expect("input event");
    assert_eq!(ev, InputEvent::Accept);

    // A real waiting step raises attention: launcher hides to show the source
    // and the pad follows what is seen (the source, which already has focus).
    server.set_game_attention(true);
    let mut hidden = false;
    for _ in 0..100 {
        if drain(&mut commands).contains(&WindowCommand::HideLauncher) {
            hidden = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(hidden, "attention did not hide the launcher");
    let deadline = Instant::now() + Duration::from_millis(800);
    while pad.0.lock().unwrap().grabbed.contains(&pad_path) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!pad.0.lock().unwrap().grabbed.contains(&pad_path));
    pad_accept(&pad, &pad_path);
    assert!(
        tokio::time::timeout(Duration::from_millis(150), inputs.recv())
            .await
            .is_err(),
        "launcher page received pad input while hidden (source shown)"
    );
    let state = launcher.current_state();
    assert_eq!(state.screen, Screen::OpeningGame);
    assert!(state.game.as_ref().unwrap().attention);
    assert_eq!(
        server
            .requests()
            .iter()
            .filter(|r| r.method == "POST" && r.path == "/session/launch")
            .count(),
        1
    );

    // SELECT+START brings the opening screen back on top; pad goes to the
    // launcher again and the source keeps the seat focus; mapping the launcher
    // into focus takes it back at once.
    pad_menu(&pad, &pad_path);
    let mut shown = false;
    for _ in 0..120 {
        if drain(&mut commands).contains(&WindowCommand::ShowLauncher) {
            shown = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        shown,
        "chord did not show the opening screen over the source"
    );
    let deadline = Instant::now() + Duration::from_millis(800);
    while !pad.0.lock().unwrap().grabbed.contains(&pad_path) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(pad.0.lock().unwrap().grabbed.contains(&pad_path));
    top(&launcher, 1, LAUNCHER_APP_ID, true);
    let mut refocused = false;
    for _ in 0..80 {
        if drain(&mut commands).contains(&WindowCommand::Activate(2)) {
            refocused = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(refocused, "launcher kept focus over the source window");
    let state = launcher.current_state();
    assert_eq!(state.screen, Screen::OpeningGame);
    assert!(state.game.as_ref().unwrap().attention);

    // Source window closing and reopening must not hide the launcher again
    // after the chord.
    close(&launcher, 2);
    top(&launcher, 3, "steam", true);
    tokio::time::sleep(Duration::from_millis(80)).await;
    let after = drain(&mut commands);
    assert!(
        !after.contains(&WindowCommand::HideLauncher),
        "launcher gave way again by itself after the chord: {after:?}"
    );
    assert!(pad.0.lock().unwrap().grabbed.contains(&pad_path));

    // «Ver qué está pasando» explicitly hides the launcher to show the source.
    assert!(launcher.action(Action::ShowSource));
    let mut hidden_again = false;
    for _ in 0..120 {
        if drain(&mut commands).contains(&WindowCommand::HideLauncher) {
            hidden_again = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(hidden_again, "show_source did not show the source window");
    let deadline = Instant::now() + Duration::from_millis(800);
    while pad.0.lock().unwrap().grabbed.contains(&pad_path) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!pad.0.lock().unwrap().grabbed.contains(&pad_path));

    // Closing the shown window brings the launcher back; a new source window
    // does not hide it by itself after the chord.
    close(&launcher, 3);
    top(&launcher, 4, "steam", true);
    tokio::time::sleep(Duration::from_millis(80)).await;
    let after = drain(&mut commands);
    assert!(
        !after.contains(&WindowCommand::HideLauncher),
        "launcher gave way again by itself after the chord: {after:?}"
    );
    let deadline = Instant::now() + Duration::from_millis(800);
    while !pad.0.lock().unwrap().grabbed.contains(&pad_path) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(pad.0.lock().unwrap().grabbed.contains(&pad_path));

    // Failure ends the opening ahead of windows; the launcher is seen with the pad.
    server.end_game("steam", "1", "failed");
    wait_for(&launcher, 1500, |s| s.screen == Screen::Error).await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    let deadline = Instant::now() + Duration::from_millis(800);
    while !pad.0.lock().unwrap().grabbed.contains(&pad_path) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(pad.0.lock().unwrap().grabbed.contains(&pad_path));
    launcher.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn foreign_steam_window_never_takes_front_or_focus_from_a_local_game() {
    let temp = TempDir::new();
    let server = FakeServer::start(temp.path()).await;
    server.add_profile("a", "Perfil A", "free");
    server.set_games(vec![("local", "g1", "Local Game", true)]);
    let launcher = start_launcher(&server).await;
    let mut commands = launcher.window_commands();
    to_games(&launcher).await;
    own(&launcher);
    tokio::time::sleep(Duration::from_millis(40)).await;
    let _ = drain(&mut commands);

    assert!(launcher.action(Action::Launch {
        key: key("local", "g1")
    }));
    wait_for(&launcher, 1500, |s| s.screen == Screen::OpeningGame).await;
    server.wait_launch_requested().await;
    let _ = drain(&mut commands);

    // Steam's own client window maps while the local game opens: it never
    // hides the launcher and never gets the focus.
    top(&launcher, 2, "steam", false);
    tokio::time::sleep(Duration::from_millis(80)).await;
    let cmds = drain(&mut commands);
    assert!(
        !cmds.contains(&WindowCommand::HideLauncher),
        "foreign Steam hid the launcher while opening: {cmds:?}"
    );
    assert!(
        !cmds.contains(&WindowCommand::Activate(2)),
        "foreign Steam took focus while opening: {cmds:?}"
    );

    // The game is known to run before its window appears; Steam asks for
    // activation. The launcher stays seen and keeps the focus.
    server.set_game_state("local", "g1", Some("Local Game"), "running");
    wait_for(&launcher, 1500, |s| s.screen == Screen::Playing).await;
    let _ = drain(&mut commands);
    top(&launcher, 2, "steam", true);
    tokio::time::sleep(Duration::from_millis(80)).await;
    let cmds = drain(&mut commands);
    assert!(
        !cmds.contains(&WindowCommand::HideLauncher),
        "foreign Steam hid the launcher while playing: {cmds:?}"
    );
    assert!(
        !cmds.contains(&WindowCommand::Activate(2)),
        "foreign Steam took the seat focus while playing: {cmds:?}"
    );
    assert!(
        cmds.contains(&WindowCommand::Activate(1)),
        "focus did not stay on the launcher: {cmds:?}"
    );

    // The local game's own window appears: it hides the launcher and takes
    // the front and the focus; Steam never does.
    top(&launcher, 3, "steam_app_0", false);
    tokio::time::sleep(Duration::from_millis(80)).await;
    let cmds = drain(&mut commands);
    assert!(
        cmds.contains(&WindowCommand::HideLauncher),
        "the local game window did not hide the launcher: {cmds:?}"
    );
    assert!(
        cmds.contains(&WindowCommand::Activate(3)),
        "the local game window did not get the focus: {cmds:?}"
    );
    assert!(
        !cmds.contains(&WindowCommand::Activate(2)),
        "a command went to foreign Steam: {cmds:?}"
    );
    launcher.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn resume_replays_the_observed_steam_fight_and_three_menu_cycles() {
    let temp = TempDir::new();
    let server = base_server(&temp).await;
    let pad = TestPad::default();
    let pad_path = PathBuf::from("/dev/input/event26");
    pad.0.lock().unwrap().paths.push(pad_path.clone());
    let launcher = Launcher::spawn_with_pad(config_for(&server), PadHub::new(pad.clone()));
    let mut commands = launcher.window_commands();
    wait_for(&launcher, 1500, |s| {
        s.screen == Screen::Profiles && s.connection == ConnectionState::Ok
    })
    .await;
    to_games(&launcher).await;
    own(&launcher);
    tokio::time::sleep(Duration::from_millis(40)).await;
    let _ = drain(&mut commands);

    assert!(launcher.action(Action::Launch {
        key: key("steam", "1")
    }));
    wait_for(&launcher, 1500, |s| s.screen == Screen::OpeningGame).await;
    server.wait_launch_requested().await;
    // Steam's own client window maps while the game opens.
    top(&launcher, 26, "steam", true);
    tokio::time::sleep(Duration::from_millis(40)).await;
    let _ = drain(&mut commands);
    server.set_game_state("steam", "1", Some("Game One"), "running");
    tokio::time::sleep(Duration::from_millis(100)).await;
    // The game window appears after running: eligible and front.
    top(&launcher, 27, "steam_app_332310", false);
    wait_for(&launcher, 1500, |s| s.screen == Screen::Playing).await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    let during = drain(&mut commands);
    assert!(during.contains(&WindowCommand::HideLauncher), "{during:?}");
    assert!(during.contains(&WindowCommand::Activate(27)), "{during:?}");

    for cycle in 0..3 {
        pad_menu(&pad, &pad_path);
        wait_for(&launcher, 1000, |s| s.screen == Screen::Menu).await;
        // The menu keeps the pad.
        let deadline = Instant::now() + Duration::from_millis(800);
        while !pad.0.lock().unwrap().grabbed.contains(&pad_path) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            pad.0.lock().unwrap().grabbed.contains(&pad_path),
            "menu did not keep the pad in cycle {cycle}"
        );
        let _ = drain(&mut commands);
        // Replay the observed focus fight: launcher/Steam activation, game
        // minimizing itself on focus loss, then Steam activating again.
        let mut fight = Vec::new();
        top(&launcher, 1, LAUNCHER_APP_ID, true);
        token_delay().await;
        fight.extend(drain(&mut commands));
        for _ in 0..4 {
            top_min(&launcher, 27, "steam_app_332310", false, true);
            token_delay().await;
            fight.extend(drain(&mut commands));
            top(&launcher, 26, "steam", true);
            token_delay().await;
            fight.extend(drain(&mut commands));
            top(&launcher, 1, LAUNCHER_APP_ID, false);
            token_delay().await;
            fight.extend(drain(&mut commands));
            top(&launcher, 26, "steam", true);
            token_delay().await;
            fight.extend(drain(&mut commands));
            top(&launcher, 27, "steam_app_332310", false);
            token_delay().await;
            fight.extend(drain(&mut commands));
            top(&launcher, 26, "steam", true);
            token_delay().await;
            fight.extend(drain(&mut commands));
            top(&launcher, 26, "steam", false);
            token_delay().await;
            fight.extend(drain(&mut commands));
        }
        assert!(
            !fight.contains(&WindowCommand::Activate(26)),
            "cycle {cycle}: Steam client was focused over the game: {fight:?}"
        );
        let game_activations = fight
            .iter()
            .filter(|c| **c == WindowCommand::Activate(27))
            .count();
        assert!(
            game_activations <= 3,
            "cycle {cycle}: focus fight was not bounded: {fight:?}"
        );
        assert!(
            launcher.current_state().screen == Screen::Menu,
            "cycle {cycle}: menu left the screen"
        );

        // Resume: launcher hides and focuses/unminimizes the game, never Steam.
        pad_menu(&pad, &pad_path);
        wait_for(&launcher, 1000, |s| s.screen == Screen::Playing).await;
        token_delay().await;
        let resumed = drain(&mut commands);
        assert!(
            resumed.contains(&WindowCommand::HideLauncher),
            "{resumed:?}"
        );
        assert!(
            resumed.contains(&WindowCommand::Activate(27)),
            "{resumed:?}"
        );
        assert!(
            !resumed.contains(&WindowCommand::Activate(26)),
            "{resumed:?}"
        );
        // Keep the game active for the next cycle.
        top(&launcher, 27, "steam_app_332310", true);
        token_delay().await;
        let _ = drain(&mut commands);
    }
    launcher.shutdown().await;
}

async fn token_delay() {
    tokio::time::sleep(Duration::from_millis(40)).await;
}
