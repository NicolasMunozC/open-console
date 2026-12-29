//! Open Console desktop admin shell (T2): the Tauri 2 host joins the admin
//! client crate (`oc-admin`) and the embedded Svelte page.
//!
//! The page never touches sockets, files or the network: this process owns
//! the admin Unix socket client and exposes only the documented Tauri commands
//! and events (`admin_ready`, `admin_request`, `admin:connection`,
//! `admin:event`) through a locked-down window with a strict CSP and minimal
//! capabilities.

use oc_admin::{
    parse_operation, AdminClient, AdminError, AdminEvent, AdminFeed, ConnectionState, FeedEvent,
};
use serde_json::Value;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;
use tauri::webview::{NewWindowResponse, PermissionResponse};
use tauri::{AppHandle, Emitter, State, WebviewWindowBuilder};

const APP_ID: &str = "open-console-desktop";

static START: OnceLock<Instant> = OnceLock::new();

fn log(message: &str) {
    let ms = START.get().map(|s| s.elapsed().as_millis()).unwrap_or(0);
    eprintln!("[desktop pid={} +{}ms] {}", std::process::id(), ms, message);
}

struct Shared {
    client: Option<AdminClient>,
    startup_error: Option<AdminError>,
    connection: Mutex<ConnectionState>,
    last_event: Mutex<Option<Value>>,
}

#[tauri::command]
fn admin_ready(app: AppHandle, shared: State<'_, Arc<Shared>>) -> Result<(), String> {
    log("page: ready");
    let connection = *shared
        .connection
        .lock()
        .map_err(|_| "connection state is poisoned")?;
    app.emit("admin:connection", connection.as_str())
        .map_err(|err| err.to_string())?;
    // Only a live, ready daemon may replay its last snapshot/state: a stopped
    // or rebuilding daemon must not resurrect old ready/fresh data.
    if connection == ConnectionState::Ready {
        let last = shared
            .last_event
            .lock()
            .map_err(|_| "last event is poisoned")?
            .clone();
        if let Some(event) = last {
            app.emit("admin:event", event)
                .map_err(|err| err.to_string())?;
        }
    }
    Ok(())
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
        oc_admin::AdminOperation::GameDetail { .. } => "game_detail",
        oc_admin::AdminOperation::ReloadConfig => "reload_config",
        oc_admin::AdminOperation::AddProfile { .. } => "add_profile",
        oc_admin::AdminOperation::AddConsole { .. } => "add_console",
        oc_admin::AdminOperation::RemoveConsole { .. } => "remove_console",
        oc_admin::AdminOperation::AddGame { .. } => "add_game",
        oc_admin::AdminOperation::RemoveGame { .. } => "remove_game",
    }
}

fn spawn_feed(client: AdminClient, app: AppHandle, shared: Arc<Shared>) {
    tauri::async_runtime::spawn(async move {
        let mut feed = AdminFeed::new(client);
        loop {
            match feed.next().await {
                FeedEvent::Connection(state) => {
                    if let Ok(mut guard) = shared.connection.lock() {
                        *guard = state;
                    }
                    if state != ConnectionState::Ready {
                        if let Ok(mut last) = shared.last_event.lock() {
                            *last = None;
                        }
                    }
                    log(&format!("connection: {state}"));
                    let _ = app.emit("admin:connection", state.as_str());
                }
                FeedEvent::Event(event) => {
                    let value = event.to_json();
                    let kind = event.kind().to_string();
                    if matches!(
                        event,
                        AdminEvent::Snapshot { .. } | AdminEvent::State { .. }
                    ) {
                        if let Ok(mut guard) = shared.last_event.lock() {
                            *guard = Some(value.clone());
                        }
                    }
                    log(&format!("event: {kind}"));
                    let _ = app.emit("admin:event", value);
                }
            }
        }
    });
}

fn main() {
    START.set(Instant::now()).ok();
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
        connection: Mutex::new(initial_connection),
        last_event: Mutex::new(None),
    });
    let shared_for_setup = shared.clone();

    let result = tauri::Builder::default()
        .manage(shared)
        .invoke_handler(tauri::generate_handler![admin_ready, admin_request])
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
            log(&format!("window: created app_id={APP_ID}"));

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
