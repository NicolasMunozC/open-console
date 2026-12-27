//! Open Console console launcher shell (T6d): the Tauri 2 host joins the
//! launcher logic crate (`oc-launcher`) and the embedded Svelte page.
//!
//! The page never touches the slot socket, the pad, files or network: this
//! process owns all of that and exposes only the documented Tauri commands and
//! events (`launcher_ready`, `launcher_send`, `launcher:state`,
//! `launcher:input`) through a locked-down window.

use oc_launcher::client::ImageError;
use oc_launcher::runtime::{Launcher, LauncherConfig};
use oc_launcher::state::parse_page_action;
use oc_launcher::wire::{normalize_image_request, DEFAULT_SOCKET_PATH};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;
use tauri::webview::{NewWindowResponse, PageLoadEvent, PermissionResponse};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow, WebviewWindowBuilder};

const APP_ID: &str = "open-console-launcher";

static START: OnceLock<Instant> = OnceLock::new();
static APP_ID_LOGGED: AtomicBool = AtomicBool::new(false);

fn log(message: &str) {
    let ms = START.get().map(|s| s.elapsed().as_millis()).unwrap_or(0);
    eprintln!(
        "[launcher pid={} +{}ms] {}",
        std::process::id(),
        ms,
        message
    );
}

struct Shared {
    launcher: Mutex<Option<Launcher>>,
    images: Mutex<Option<oc_launcher::image::ImageLoader>>,
    app: Mutex<Option<AppHandle>>,
    shown: Mutex<bool>,
}

fn image_response(
    status: u16,
    content_type: &str,
    body: Vec<u8>,
) -> tauri::http::Response<Vec<u8>> {
    tauri::http::Response::builder()
        .status(status)
        .header(tauri::http::header::CONTENT_TYPE, content_type)
        .header(tauri::http::header::CACHE_CONTROL, "no-store, max-age=0")
        .header("X-Content-Type-Options", "nosniff")
        .body(body)
        .unwrap_or_else(|_| {
            tauri::http::Response::builder()
                .status(500)
                .body(Vec::new())
                .unwrap()
        })
}

fn not_found() -> tauri::http::Response<Vec<u8>> {
    image_response(404, "text/plain; charset=utf-8", b"not found".to_vec())
}

#[tauri::command]
fn launcher_ready(shared: State<'_, std::sync::Arc<Shared>>) -> Result<(), String> {
    log("page: ready");
    let state = {
        let guard = shared.launcher.lock().map_err(|_| "poisoned")?;
        guard
            .as_ref()
            .map(|launcher| launcher.current_state())
            .ok_or_else(|| "launcher is not running".to_string())?
    };
    let app = {
        let guard = shared.app.lock().map_err(|_| "poisoned")?;
        guard
            .clone()
            .ok_or_else(|| "app handle missing".to_string())?
    };
    let state_json = serde_json::to_value(state.as_ref()).map_err(|e| e.to_string())?;
    app.emit("launcher:state", state_json)
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
fn launcher_send(
    action: String,
    arg: Option<Value>,
    shared: State<'_, std::sync::Arc<Shared>>,
) -> Result<(), String> {
    let parsed = parse_page_action(&action, arg.as_ref());
    if let Some(action) = parsed {
        log(&format!("page: action {action:?}"));
        let guard = shared.launcher.lock().map_err(|_| "poisoned")?;
        if let Some(launcher) = guard.as_ref() {
            let _ = launcher.action(action);
        }
    } else {
        log(&format!("page: ignored unknown/invalid action {action:?}"));
    }
    Ok(())
}

fn set_wayland_app_id(gtk_window: &gtk::ApplicationWindow) {
    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::*;
        let wayland = std::env::var("WAYLAND_DISPLAY").is_ok()
            && std::env::var("GDK_BACKEND")
                .map(|v| v != "x11")
                .unwrap_or(true);
        if !wayland {
            return;
        }
        if let Some(gdk_window) = gtk_window.window() {
            let id = std::ffi::CString::new(APP_ID).expect("valid app id");
            let ok = unsafe {
                gdk_wayland_sys::gdk_wayland_window_set_application_id(
                    gdk_window.as_ptr() as *mut _,
                    id.as_ptr(),
                )
            };
            if ok != 0 && !APP_ID_LOGGED.swap(true, Ordering::SeqCst) {
                log(&format!("window: app_id={APP_ID}"));
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = gtk_window;
}

fn install_window_guards(window: &WebviewWindow) -> tauri::Result<()> {
    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::*;
        let gtk_window = window.gtk_window()?;
        set_wayland_app_id(&gtk_window);
        gtk_window.connect_realize(set_wayland_app_id);
        if let Some(display) = gtk::gdk::Display::default() {
            let cursor = gtk::gdk::Cursor::for_display(&display, gtk::gdk::CursorType::BlankCursor);
            if let Some(cursor) = cursor {
                if let Some(gdk_window) = gtk_window.window() {
                    gdk_window.set_cursor(Some(&cursor));
                }
            }
        }
        window.with_webview(|platform| {
            use webkit2gtk::{SettingsExt, WebViewExt};
            let webview = platform.inner();
            // The toplevel is transparent to the compositor (no opaque region)
            // so windows behind it keep receiving frames, while the visible
            // content stays fully opaque: the window background is set in
            // tauri.conf.json and WebKit's own background is set opaque here
            // before the page paints.
            webview.set_background_color(&gtk::gdk::RGBA::new(
                (0x0d as f64) / 255.0,
                (0x14 as f64) / 255.0,
                (0x12 as f64) / 255.0,
                1.0,
            ));
            // No context menu (right click / long press) in the console UI.
            webview.connect_context_menu(|_, _, _, _| true);
            if let Some(settings) = WebViewExt::settings(&webview) {
                settings.set_enable_developer_extras(false);
            }
            if let Some(cursor) = gtk::gdk::Display::default().and_then(|display| {
                gtk::gdk::Cursor::for_display(&display, gtk::gdk::CursorType::BlankCursor)
            }) {
                if let Some(gdk_window) = gtk::prelude::WidgetExt::window(&webview) {
                    gdk_window.set_cursor(Some(&cursor));
                }
            }
        })?;
    }
    #[cfg(not(target_os = "linux"))]
    let _ = window;
    Ok(())
}

fn show_launcher(window: &WebviewWindow) {
    log("window: show fullscreen");
    // Fullscreen before mapping avoids showing a smaller frame over what is
    // behind; never take focus: a source/game window keeps the seat focus
    // while the launcher is on top (labwc may focus a mapped window; the
    // window policy takes it back at once).
    let _ = window.set_fullscreen(true);
    let _ = window.show();
}

fn hide_launcher(window: &WebviewWindow) {
    log("window: hide");
    let _ = window.hide();
}

fn spawn_state_and_window_tasks(
    launcher: &Launcher,
    app: AppHandle,
    shared: std::sync::Arc<Shared>,
) {
    let state_rx = launcher.state();
    let state_app = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut state_rx = state_rx;
        let mut last_key = String::new();
        let mut emit_current = true;
        loop {
            if !emit_current && state_rx.changed().await.is_err() {
                break;
            }
            emit_current = false;
            let state = state_rx.borrow_and_update().clone();
            match serde_json::to_value(state.as_ref()) {
                Ok(value) => {
                    let screen = value.get("screen").and_then(Value::as_str).unwrap_or("?");
                    let connection = value
                        .get("connection")
                        .and_then(Value::as_str)
                        .unwrap_or("?");
                    let profile = value
                        .get("profile")
                        .and_then(|p| p.get("id"))
                        .and_then(Value::as_str)
                        .unwrap_or("-");
                    let game_key = value
                        .get("game")
                        .and_then(|g| g.get("key"))
                        .and_then(Value::as_str)
                        .unwrap_or("-");
                    let game_state = value
                        .get("game")
                        .and_then(|g| g.get("state"))
                        .and_then(Value::as_str)
                        .unwrap_or("-");
                    let pad = value
                        .get("pad")
                        .and_then(|p| p.get("connected"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let key =
                        format!("{screen}|{connection}|{profile}|{game_key}|{game_state}|{pad}");
                    if key != last_key {
                        log(&format!(
                            "state: screen={screen} connection={connection} profile={profile} game={game_state} pad={pad}"
                        ));
                        last_key = key;
                    }
                    let _ = state_app.emit("launcher:state", value);
                }
                Err(err) => log(&format!("state: serialize failed: {err}")),
            }
        }
    });

    let mut inputs = launcher.inputs();
    let input_app = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            match inputs.recv().await {
                Ok(event) => {
                    let name = serde_json::to_value(event)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_string))
                        .unwrap_or_default();
                    if !name.is_empty() {
                        log(&format!("input: {name}"));
                        let _ = input_app.emit("launcher:input", name);
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });

    let shown_rx = launcher.window_shown();
    let window_app = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut shown = shown_rx;
        loop {
            let want = *shown.borrow_and_update();
            let changed = {
                let mut guard = shared.shown.lock().unwrap();
                if *guard == want {
                    false
                } else {
                    *guard = want;
                    true
                }
            };
            if changed {
                if let Some(window) = window_app.get_webview_window("main") {
                    if want {
                        show_launcher(&window);
                    } else {
                        hide_launcher(&window);
                    }
                }
            }
            if shown.changed().await.is_err() {
                break;
            }
        }
    });
}

fn main() {
    START.set(Instant::now()).ok();
    let socket = std::env::var("OC_LAUNCHER_SOCKET")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_SOCKET_PATH));
    log(&format!(
        "start app_id={} socket={} WAYLAND_DISPLAY={:?} TZ={:?}",
        APP_ID,
        socket.display(),
        std::env::var("WAYLAND_DISPLAY").ok(),
        std::env::var("TZ").ok()
    ));

    #[cfg(target_os = "linux")]
    {
        let _ = gtk::init();
        gtk::glib::set_prgname(Some(APP_ID));
        gtk::glib::set_application_name(APP_ID);
        // Keep the Wayland program class stable even before the first window.
        if let Some(display) = gtk::gdk::Display::default() {
            let _ = display;
        }
        gtk::gdk::set_program_class(APP_ID);
    }

    let shared = std::sync::Arc::new(Shared {
        launcher: Mutex::new(None),
        images: Mutex::new(None),
        app: Mutex::new(None),
        shown: Mutex::new(false),
    });
    let shared_for_builder = shared.clone();
    let shared_for_protocol = shared.clone();

    let result = tauri::Builder::default()
        .manage(shared)
        .invoke_handler(tauri::generate_handler![launcher_ready, launcher_send])
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::Focused(focused) = event {
                log(&format!("window: focused={focused} label={}", window.label()));
            }
        })
        .on_permission_request(|_webview, _kind| PermissionResponse::Deny)
        .register_asynchronous_uri_scheme_protocol("oc-image", move |_ctx, request, responder| {
            let uri = request.uri().to_string();
            let shared = shared_for_protocol.clone();
            tauri::async_runtime::spawn(async move {
                let canonical = normalize_image_request(&uri);
                let response = match canonical {
                    Some(url) => {
                        let loader = shared.images.lock().ok().and_then(|g| g.clone());
                        match loader {
                            Some(loader) => match loader.load(&url).await {
                                Ok(image) => {
                                    log(&format!(
                                        "image: ok url={} type={} bytes={}",
                                        url,
                                        image.content_type,
                                        image.bytes.len()
                                    ));
                                    image_response(
                                        200,
                                        &image.content_type,
                                        image.bytes.as_ref().to_vec(),
                                    )
                                }
                                Err(err) => {
                                    let kind = match err {
                                        ImageError::InvalidId => "invalid",
                                        ImageError::NotFound => "not_found",
                                        ImageError::Http(_) => "http",
                                        ImageError::Transport => "transport",
                                        ImageError::Timeout => "timeout",
                                        ImageError::Malformed => "malformed",
                                        ImageError::TooLarge => "too_large",
                                    };
                                    log(&format!("image: 404 url={} reason={}", url, kind));
                                    not_found()
                                }
                            },
                            None => not_found(),
                        }
                    }
                    None => {
                        log(&format!("image: 404 bad-uri len={}", uri.len()));
                        not_found()
                    }
                };
                responder.respond(response);
            });
        })
        .setup(move |app| {
            let shared = shared_for_builder.clone();
            *shared.app.lock().unwrap() = Some(app.handle().clone());

            let launcher = {
                let _guard = tauri::async_runtime::handle().inner().enter();
                let config = LauncherConfig {
                    socket,
                    ..Default::default()
                };
                Launcher::spawn(config)
            };
            *shared.images.lock().unwrap() = Some(launcher.images());
            *shared.launcher.lock().unwrap() = Some(launcher);
            log("logic: launcher spawned");

            let window_config = app
                .config()
                .app
                .windows
                .first()
                .cloned()
                .ok_or_else(|| tauri::Error::InvalidWebviewUrl("missing window config"))?;
            let window = WebviewWindowBuilder::from_config(app.handle(), &window_config)?
                .visible(false)
                .devtools(false)
                .disable_drag_drop_handler()
                .on_navigation(|url| {
                    let allowed = url.scheme() == "tauri"
                        && url.host_str() == Some("localhost")
                        && matches!(url.path(), "/" | "/index.html");
                    if !allowed {
                        log(&format!("window: navigation blocked scheme={}", url.scheme()));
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
                .on_page_load(|_page_window, payload| {
                    if payload.event() == PageLoadEvent::Finished {
                        log("page: load finished");
                    }
                })
                .build()?;
            install_window_guards(&window)?;
            log("window: created hidden");

            let launcher_ref = shared.launcher.lock().unwrap();
            if let Some(launcher) = launcher_ref.as_ref() {
                spawn_state_and_window_tasks(launcher, app.handle().clone(), shared.clone());
            }
            drop(launcher_ref);

            // SIGTERM/SIGINT: shut the logic down (releases the pad) and exit 0.
            let signal_app = app.handle().clone();
            let signal_shared = shared.clone();
            tauri::async_runtime::spawn(async move {
                let mut term = match tokio::signal::unix::signal(
                    tokio::signal::unix::SignalKind::terminate(),
                ) {
                    Ok(s) => s,
                    Err(err) => {
                        log(&format!("signal: cannot install SIGTERM handler: {err}"));
                        return;
                    }
                };
                let mut int = tokio::signal::unix::signal(
                    tokio::signal::unix::SignalKind::interrupt(),
                )
                .ok();
                tokio::select! {
                    _ = term.recv() => log("signal: SIGTERM"),
                    _ = async {
                        if let Some(int) = int.as_mut() { int.recv().await; } else { std::future::pending::<()>().await; }
                    } => log("signal: SIGINT"),
                }
                let launcher = signal_shared
                    .launcher
                    .lock()
                    .ok()
                    .and_then(|mut guard| guard.take());
                if let Some(launcher) = launcher {
                    launcher.shutdown().await;
                    log("shutdown: complete (pad released)");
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
            eprintln!("[launcher] failed to start: {err}");
            std::process::exit(1);
        }
    }
}
