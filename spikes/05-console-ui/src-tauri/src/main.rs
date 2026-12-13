// Spike 05 (throwaway): a Tauri 2 window for the console launcher, plus a
// fallback gamepad path that reads evdev directly (no udev needed) and emits
// "pad" events to the page. Every line it prints goes to the slot's log, so the
// spike can be verified by machine (first frame, gamepads seen, presses).
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tauri::{AppHandle, Emitter};

static START: OnceLock<Instant> = OnceLock::new();
static PADS: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();

fn epoch_ms() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
}

fn log(msg: &str) {
    let up = START.get().map(|s| s.elapsed().as_millis()).unwrap_or(0);
    println!("[app +{up}ms epoch_ms={}] {msg}", epoch_ms());
}

/// The page reports what it sees (Gamepad API state, first frame).
#[tauri::command]
fn ui_log(msg: String) {
    log(&format!("ui: {msg}"));
}

/// Pads currently open by the evdev fallback (path -> name).
#[tauri::command]
fn evdev_pads() -> HashMap<String, String> {
    PADS.get().map(|m| m.lock().unwrap().clone()).unwrap_or_default()
}

#[derive(Clone, Serialize)]
struct PadEvent {
    kind: &'static str, // connected | disconnected | button | axis
    path: String,
    name: String,
    code: u16,
    value: i32,
}

fn is_gamepad(dev: &evdev::Device) -> bool {
    dev.supported_keys()
        .map(|keys| keys.iter().any(|k| (0x120..=0x13f).contains(&k.code())))
        .unwrap_or(false)
}

fn read_pad(app: AppHandle, path: String, mut dev: evdev::Device, open: Arc<Mutex<HashSet<String>>>) {
    let name = dev.name().unwrap_or("?").to_string();
    let id = dev.input_id();
    log(&format!(
        "evdev: connected {path} \"{name}\" {:04x}:{:04x}",
        id.vendor(),
        id.product()
    ));
    PADS.get().unwrap().lock().unwrap().insert(path.clone(), name.clone());
    let send = |kind, code, value| {
        let _ = app.emit("pad", PadEvent { kind, path: path.clone(), name: name.clone(), code, value });
    };
    send("connected", 0, 0);
    loop {
        match dev.fetch_events() {
            Ok(events) => {
                for ev in events {
                    match ev.kind() {
                        evdev::InputEventKind::Key(k) => {
                            log(&format!("evdev: {path} key {:#x} = {}", k.code(), ev.value()));
                            send("button", k.code(), ev.value());
                        }
                        evdev::InputEventKind::AbsAxis(a) => send("axis", a.0, ev.value()),
                        _ => {}
                    }
                }
            }
            Err(e) => {
                log(&format!("evdev: disconnected {path} ({e})"));
                break;
            }
        }
    }
    PADS.get().unwrap().lock().unwrap().remove(&path);
    open.lock().unwrap().remove(&path);
    send("disconnected", 0, 0);
}

/// Poll /dev/input for new event nodes (the slot broker hot-plugs them by
/// bind mount; there is no udev in the slot to announce them).
fn evdev_watch(app: AppHandle) {
    let open: Arc<Mutex<HashSet<String>>> = Arc::default();
    let mut rejected: HashSet<String> = HashSet::new();
    loop {
        if let Ok(dir) = std::fs::read_dir("/dev/input") {
            for entry in dir.flatten() {
                let path = entry.path().to_string_lossy().to_string();
                if !path.contains("/event") || open.lock().unwrap().contains(&path) || rejected.contains(&path) {
                    continue;
                }
                match evdev::Device::open(&path) {
                    Ok(dev) if is_gamepad(&dev) => {
                        open.lock().unwrap().insert(path.clone());
                        let (app, open) = (app.clone(), open.clone());
                        std::thread::spawn(move || read_pad(app, path, dev, open));
                    }
                    Ok(_) => {
                        rejected.insert(path);
                    }
                    Err(e) => {
                        log(&format!("evdev: cannot open {path}: {e}"));
                        rejected.insert(path);
                    }
                }
            }
        }
        // Forget rejected nodes that vanished (numbers get reused).
        rejected.retain(|p| std::path::Path::new(p).exists());
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn main() {
    START.set(Instant::now()).ok();
    PADS.set(Mutex::default()).ok();
    log(&format!(
        "start pid={} GDK_BACKEND={:?} WAYLAND_DISPLAY={:?} DISPLAY={:?}",
        std::process::id(),
        std::env::var("GDK_BACKEND").ok(),
        std::env::var("WAYLAND_DISPLAY").ok(),
        std::env::var("DISPLAY").ok()
    ));
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![ui_log, evdev_pads])
        .on_window_event(|w, e| {
            if let tauri::WindowEvent::Focused(f) = e {
                log(&format!("window {} focused={f}", w.label()));
            }
        })
        .setup(|app| {
            let handle = app.handle().clone();
            std::thread::spawn(move || evdev_watch(handle));
            log("setup done");
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("tauri run");
}
