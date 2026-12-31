//! Open Console desktop admin shell (T2): the Tauri 2 host joins the admin
//! client crate (`oc-admin`) and the embedded Svelte page.
//!
//! The page never touches sockets, files or the network: this process owns
//! the admin Unix socket client and exposes only the documented Tauri commands
//! and events (`admin_ready`, `admin_request`, `admin:connection`,
//! `admin:event`) through a locked-down window with a strict CSP and minimal
//! capabilities.

mod single_instance;

use oc_admin::{
    parse_operation, AdminClient, AdminError, AdminEvent, AdminFeed, ConnectionState, FeedEvent,
    FirewallError,
};
use serde_json::Value;
use single_instance::SingletonOutcome;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Instant;
use tauri::webview::{NewWindowResponse, PermissionResponse};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindowBuilder};

/// Window class the desktop sees for the app window (the xdg-toplevel app id
/// on Wayland).
///
/// GTK 3 takes the Wayland app id from the program name (glib's
/// `g_get_prgname`, initialized to the binary name) and tao never sets a window
/// role, so the window class is `open-console-desktop`, not the GTK
/// application id (`io.github.nicolasmunozc.open-console`, passed to
/// `gtk::Application::new` through `enableGTKAppId`). The desktop entry's
/// `StartupWMClass` must equal this value or the desktop cannot associate the
/// window with its icon; `crates/ocd/tests/packaging.rs` keeps both in sync.
const WINDOW_CLASS: &str = "open-console-desktop";

static START: OnceLock<Instant> = OnceLock::new();

fn log(message: &str) {
    let ms = START.get().map(|s| s.elapsed().as_millis()).unwrap_or(0);
    eprintln!("[desktop pid={} +{}ms] {}", std::process::id(), ms, message);
}

fn show_main_window(app: &AppHandle) {
    match app.get_webview_window("main") {
        Some(window) => {
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
            log("window: shown by another start");
        }
        None => log("window: show requested but the main window is not ready"),
    }
}

struct Shared {
    client: Option<AdminClient>,
    startup_error: Option<AdminError>,
    state: BridgeState,
}

type Emit = Result<(), String>;
type Conn = ConnectionState;
struct BridgeState {
    inner: Mutex<BridgeData>,
}
struct BridgeData {
    connection: Conn,
    last_event: Option<Value>,
}
impl BridgeState {
    fn new(connection: Conn) -> Self {
        Self {
            inner: Mutex::new(BridgeData {
                connection,
                last_event: None,
            }),
        }
    }
    fn lock(&self) -> MutexGuard<'_, BridgeData> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn connection(&self, next: Conn, emit: impl FnOnce(Conn) -> Emit) -> Emit {
        let mut data = self.lock();
        data.connection = next;
        if next != ConnectionState::Ready {
            data.last_event = None;
        }
        emit(next)
    }
    fn event(&self, val: Value, keep: bool, emit: impl FnOnce(Value) -> Emit) -> Emit {
        let mut data = self.lock();
        if keep {
            data.last_event = Some(val.clone());
        }
        emit(val)
    }
    fn replay(&self, mut emit: impl FnMut(&'static str, Value) -> Emit) -> Emit {
        let data = self.lock();
        let conn = Value::String(data.connection.as_str().into());
        emit("admin:connection", conn)?;
        if let (ConnectionState::Ready, Some(event)) = (data.connection, &data.last_event) {
            emit("admin:event", event.clone())?;
        }
        Ok(())
    }
}
#[tauri::command]
fn admin_ready(app: AppHandle, shared: State<'_, Arc<Shared>>) -> Result<(), String> {
    log("page: ready");
    shared
        .state
        .replay(|event, payload| app.emit(event, payload).map_err(|err| err.to_string()))
}

#[tauri::command]
async fn admin_request(
    operation: Value,
    shared: State<'_, Arc<Shared>>,
) -> Result<Value, AdminError> {
    let parsed = parse_operation(&operation)?;
    let client = match shared.client.clone() {
        Some(client) => client,
        None => {
            return Err(shared
                .startup_error
                .clone()
                .unwrap_or_else(|| AdminError::NotRunning {
                    message: "admin client is not available".to_string(),
                }))
        }
    };
    log(&format!("request: {}", operation_name(&parsed)));
    client.execute(parsed).await
}

#[tauri::command]
async fn open_console_firewall(console: u32) -> Result<(), FirewallError> {
    // The page only supplies the console number; everything else (program
    // paths, helper path and verb) is fixed here and validated before spawn.
    oc_admin::validate_console_number(console)?;
    log(&format!("firewall: open console {console}"));
    match tauri::async_runtime::spawn_blocking(move || oc_admin::open_console_firewall(console))
        .await
    {
        Ok(result) => result,
        Err(err) => Err(FirewallError::failed(format!(
            "firewall task failed: {err}"
        ))),
    }
}

#[tauri::command]
async fn run_doctor() -> Result<oc_admin::DoctorRun, oc_admin::DoctorError> {
    // No page input at all: the host resolves the installed ocd binary, runs
    // the fixed `doctor` argument, and never executes any fix command.
    log("doctor: run");
    match tauri::async_runtime::spawn_blocking(oc_admin::run_doctor).await {
        Ok(result) => result,
        Err(err) => Err(oc_admin::DoctorError::failed(format!(
            "doctor task failed: {err}"
        ))),
    }
}

#[tauri::command]
async fn run_doctor_action(action: Value) -> Result<oc_admin::ActionResult, oc_admin::ActionError> {
    // The action id is a key into the host's fixed allowlist; console numbers
    // are validated in Rust and CDI output paths come only from the host's
    // fixed literal list before anything runs.
    log("doctor: action");
    match tauri::async_runtime::spawn_blocking(move || oc_admin::execute_doctor_action(&action))
        .await
    {
        Ok(result) => result,
        Err(err) => Err(oc_admin::ActionError {
            code: "action_failed",
            message: format!("doctor action task failed: {err}"),
            partial: None,
        }),
    }
}

fn operation_name(operation: &oc_admin::AdminOperation) -> &'static str {
    match operation {
        oc_admin::AdminOperation::Status => "status",
        oc_admin::AdminOperation::Profiles => "profiles",
        oc_admin::AdminOperation::ProfileSaves { .. } => "profile_saves",
        oc_admin::AdminOperation::ImportSaves { .. } => "import_saves",
        oc_admin::AdminOperation::Consoles => "consoles",
        oc_admin::AdminOperation::StartConsole { .. } => "start_console",
        oc_admin::AdminOperation::StopConsole { .. } => "stop_console",
        oc_admin::AdminOperation::RecheckConsole { .. } => "recheck_console",
        oc_admin::AdminOperation::PickProfile { .. } => "pick_profile",
        oc_admin::AdminOperation::ReleaseProfile { .. } => "release_profile",
        oc_admin::AdminOperation::LaunchGame { .. } => "launch_game",
        oc_admin::AdminOperation::CloseGame { .. } => "close_game",
        oc_admin::AdminOperation::PairingRequests { .. } => "pairing_requests",
        oc_admin::AdminOperation::PairingPin { .. } => "pairing_pin",
        oc_admin::AdminOperation::Devices { .. } => "devices",
        oc_admin::AdminOperation::UnpairDevice { .. } => "unpair_device",
        oc_admin::AdminOperation::UnpairAll { .. } => "unpair_all",
        oc_admin::AdminOperation::Games => "games",
        oc_admin::AdminOperation::RescanGames => "rescan_games",
        oc_admin::AdminOperation::GameDetail { .. } => "game_detail",
        oc_admin::AdminOperation::ReloadConfig => "reload_config",
        oc_admin::AdminOperation::AddProfile { .. } => "add_profile",
        oc_admin::AdminOperation::AddConsole { .. } => "add_console",
        oc_admin::AdminOperation::RemoveConsole { .. } => "remove_console",
        oc_admin::AdminOperation::AddGame { .. } => "add_game",
        oc_admin::AdminOperation::ConfirmGame { .. } => "confirm_game",
        oc_admin::AdminOperation::RemoveGame { .. } => "remove_game",
        oc_admin::AdminOperation::TestGame { .. } => "test_game",
        oc_admin::AdminOperation::TestGameResult { .. } => "test_game_result",
    }
}

fn spawn_feed(client: AdminClient, app: AppHandle, shared: Arc<Shared>) {
    tauri::async_runtime::spawn(async move {
        let mut feed = AdminFeed::new(client);
        loop {
            match feed.next().await {
                FeedEvent::Connection(state) => {
                    let _ = shared.state.connection(state, |next| {
                        log(&format!("connection: {next}"));
                        let _ = app.emit("admin:connection", next.as_str());
                        Ok(())
                    });
                }
                FeedEvent::Event(event) => {
                    let value = event.to_json();
                    let kind = event.kind().to_string();
                    let replayable = matches!(
                        event,
                        AdminEvent::Snapshot { .. } | AdminEvent::State { .. }
                    );
                    let _ = shared.state.event(value, replayable, |value| {
                        log(&format!("event: {kind}"));
                        let _ = app.emit("admin:event", value);
                        Ok(())
                    });
                }
            }
        }
    });
}

fn main() {
    START.set(Instant::now()).ok();
    let (show_tx, show_rx) = std::sync::mpsc::channel::<()>();
    let _instance = match single_instance::acquire_from_env(move || {
        let _ = show_tx.send(());
    }) {
        SingletonOutcome::Primary(guard) => Some(guard),
        SingletonOutcome::Secondary { show_sent, error } => {
            if show_sent {
                log("instance: show acknowledged by the running instance");
                return;
            }
            log(&format!(
                "instance: another instance holds the lock but did not acknowledge show: {}",
                error.unwrap_or_else(|| "unknown error".to_string())
            ));
            // Exit non-zero so a menu/autostart start reports failure. Under the
            // systemd unit Restart=on-failure retries are bounded by the start
            // limit (5 per 120 s), leaving a failed unit, not a loop; each retry
            // re-checks the lock and becomes primary once the stuck process exits.
            std::process::exit(1);
        }
        SingletonOutcome::Disabled { reason } => {
            log(&format!("instance: {reason}"));
            None
        }
    };
    let resolved = AdminClient::from_env();
    let initial_connection = if resolved.is_ok() {
        ConnectionState::Connecting
    } else {
        ConnectionState::Stopped
    };
    let (client, startup_error) = match resolved {
        Ok(client) => (Some(client), None),
        Err(err) => {
            log(&format!("client: {err}"));
            (None, Some(err))
        }
    };
    let shared = Arc::new(Shared {
        client,
        startup_error,
        state: BridgeState::new(initial_connection),
    });
    let shared_for_setup = shared.clone();

    let result = tauri::Builder::default()
        .manage(shared)
        .invoke_handler(tauri::generate_handler![
            admin_ready,
            admin_request,
            open_console_firewall,
            run_doctor,
            run_doctor_action
        ])
        .on_permission_request(|_webview, _kind| PermissionResponse::Deny)
        .setup(move |app| {
            let window_config = app
                .config()
                .app
                .windows
                .first()
                .cloned()
                .ok_or_else(|| tauri::Error::InvalidWebviewUrl("missing window config"))?;
            let _window = WebviewWindowBuilder::from_config(app.handle(), &window_config)?
                .devtools(false)
                .disable_drag_drop_handler()
                .on_navigation(|url| {
                    let allowed = url.scheme() == "tauri"
                        && url.host_str() == Some("localhost")
                        && matches!(url.path(), "/" | "/index.html");
                    if !allowed {
                        log(&format!(
                            "window: navigation blocked scheme={}",
                            url.scheme()
                        ));
                    }
                    allowed
                })
                .on_new_window(|_url, _features| {
                    log("window: new window blocked");
                    NewWindowResponse::Deny
                })
                .on_download(|_webview, _event| {
                    log("window: download blocked");
                    false
                })
                .build()?;
            log(&format!("window: created wm_class={WINDOW_CLASS}"));

            let show_app = app.handle().clone();
            if let Err(err) = std::thread::Builder::new()
                .name("single-instance-show".to_string())
                .spawn(move || {
                    while show_rx.recv().is_ok() {
                        let handle = show_app.clone();
                        let callback_handle = handle.clone();
                        if let Err(err) =
                            handle.run_on_main_thread(move || show_main_window(&callback_handle))
                        {
                            log(&format!("instance: show on main thread failed: {err}"));
                        }
                    }
                })
            {
                log(&format!("instance: cannot start show listener: {err}"));
            }

            if let Some(client) = shared_for_setup.client.clone() {
                spawn_feed(client, app.handle().clone(), shared_for_setup.clone());
            } else {
                log("feed: no admin client (daemon socket path unavailable)");
            }

            let signal_app = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let mut term =
                    match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                    {
                        Ok(signal) => signal,
                        Err(err) => {
                            log(&format!("signal: cannot install SIGTERM handler: {err}"));
                            return;
                        }
                    };
                let mut int =
                    tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt()).ok();
                tokio::select! {
                    _ = term.recv() => log("signal: SIGTERM"),
                    _ = async {
                        if let Some(int) = int.as_mut() {
                            int.recv().await;
                        } else {
                            std::future::pending::<()>().await;
                        }
                    } => log("signal: SIGINT"),
                }
                signal_app.exit(0);
            });

            Ok(())
        })
        .build(tauri::generate_context!());

    match result {
        Ok(app) => app.run(|_app_handle, event| {
            if let tauri::RunEvent::Exit = event {
                log("exit");
            }
        }),
        Err(err) => {
            eprintln!("[desktop] failed to start: {err}");
            std::process::exit(1);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use ConnectionState::{Connecting, Ready, Rebuilding};
    fn conn(s: Conn) -> Value {
        Value::String(s.as_str().into())
    }
    fn snap() -> Value {
        serde_json::json!({"type": "snapshot"})
    }
    fn record(log: &Mutex<String>, name: &str, v: Value) -> Emit {
        let mut out = log.lock().unwrap();
        let s = v.as_str().unwrap_or("snapshot");
        out.push_str(&format!("{}:{s};", name.as_bytes()[6] as char));
        Ok(())
    }
    #[test]
    fn replay_and_feed_updates_are_serialized_under_one_lock() {
        let state = BridgeState::new(Connecting);
        let log: Mutex<String> = Mutex::new(String::new());
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let (state_ref, log_ref) = (&state, &log);
        std::thread::scope(|scope| {
            let replay = scope.spawn(move || {
                state_ref.replay(|n, v| {
                    entered_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    record(log_ref, n, v)
                })
            });
            entered_rx.recv().unwrap();
            let serialized = state.inner.try_lock().is_err();
            let mut feed = Some(scope.spawn(|| -> Emit {
                state.connection(Ready, |s| record(&log, "admin:connection", conn(s)))?;
                state.event(snap(), true, |v| record(&log, "admin:event", v))
            }));
            if !serialized {
                feed.take().unwrap().join().unwrap().unwrap();
            }
            release_tx.send(()).unwrap();
            replay.join().unwrap().unwrap();
            let _ = feed.map(|f| f.join().unwrap().unwrap());
        });
        let out = log.into_inner().unwrap();
        assert_eq!(out, "c:connecting;c:ready;e:snapshot;");
        assert_eq!(state.lock().connection, Ready);
        assert_eq!(state.lock().last_event, Some(snap()));
    }
    #[test]
    fn replay_rules_and_poison_recovery() -> Emit {
        let state = BridgeState::new(Ready);
        let log: Mutex<String> = Mutex::new(String::new());
        let out = || std::mem::take(&mut *log.lock().unwrap());
        state.event(snap(), true, |v| record(&log, "admin:event", v))?;
        state.replay(|n, v| record(&log, n, v))?;
        assert_eq!(out(), "e:snapshot;c:ready;e:snapshot;");
        state.connection(Rebuilding, |s| record(&log, "admin:connection", conn(s)))?;
        state.replay(|n, v| record(&log, n, v))?;
        state.connection(Ready, |s| record(&log, "admin:connection", conn(s)))?;
        state.replay(|n, v| record(&log, n, v))?;
        assert_eq!(out(), "c:rebuilding;c:rebuilding;c:ready;c:ready;");
        let err = state.replay(|n, _| Err(n.into()));
        assert_eq!(err, Err("admin:connection".into()));
        use std::panic::{catch_unwind, AssertUnwindSafe};
        let _ = catch_unwind(AssertUnwindSafe(|| panic!("{:?}", state.lock().connection)));
        assert!(state.inner.is_poisoned());
        state.connection(Ready, |s| record(&log, "admin:connection", conn(s)))?;
        state.replay(|n, v| record(&log, n, v))?;
        assert_eq!(out(), "c:ready;c:ready;");
        Ok(())
    }
    #[test]
    fn request_logging_uses_only_operation_names_without_the_pin() {
        let pin = "4821";
        let operation = parse_operation(&serde_json::json!({
            "op": "pairing_pin",
            "console": 2,
            "pin": pin,
            "name": "deck",
            "request": "0123456789abcdef0123456789abcdef"
        }))
        .expect("valid pairing operation");
        let name = operation_name(&operation);
        assert_eq!(name, "pairing_pin");
        let logged = format!("request: {name}");
        assert!(!logged.contains(pin));
        assert!(!format!("{operation:?}").contains(pin));
        assert!(!format!("{:?}", operation.spec()).contains(pin));
    }
}
