//! Small debug binary for T6d and development.
//!
//! Prints launcher states as one JSON line each and accepts actions (and
//! image requests) on stdin. Pad and window support are opt-in so accidentally
//! running it outside a slot never touches real `/dev/input` or a Wayland
//! display.

use oc_launcher::client::ImageError;
use oc_launcher::image::ImageLoader;
use oc_launcher::runtime::{Launcher, LauncherConfig, PadSettings, WindowSettings};
use oc_launcher::state::{Action, InputEvent, LauncherState};
use oc_launcher::wire::DEFAULT_SOCKET_PATH;
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::time::Duration;
use tokio::sync::mpsc;

const USAGE: &str = "usage: oc-launcher-debug [options]\n\
\n\
Connects to the slot socket (default /run/oc-api/ocd.sock, or the\n\
OC_LAUNCHER_SOCKET environment variable) and prints every launcher state as\n\
one JSON line on stdout.\n\
\n\
stdin accepts:\n\
  {\"action\":\"pick_profile\",\"id\":\"a\"}   JSON action (tagged action)\n\
  {\"action\":\"launch\",\"key\":\"g:...\"}\n\
  {\"image\":\"oc-image://...\"}            load an opaque image URL\n\
  pick_profile <id> | launch <key> | leave_profile | cancel_opening |\n\
  resume_game | close_game | retry | dismiss_error\n\
\n\
options:\n\
  --socket <path>   slot socket path (default: env OC_LAUNCHER_SOCKET or /run/oc-api/ocd.sock)\n\
  --locale <code>   state locale (default es)\n\
  --pad             enable real evdev pad reading (/dev/input)\n\
  --window          enable Wayland foreign-toplevel client\n\
  --help            show this help\n";

struct Options {
    socket: PathBuf,
    locale: String,
    pad: bool,
    window: bool,
}

fn parse_args() -> Result<Options, String> {
    let mut args = std::env::args().skip(1);
    let mut socket = std::env::var("OC_LAUNCHER_SOCKET")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_SOCKET_PATH));
    let mut locale = "es".to_string();
    let mut pad = false;
    let mut window = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                print!("{USAGE}");
                std::process::exit(0);
            }
            "--socket" => {
                let value = args.next().ok_or("--socket requires a path")?;
                socket = PathBuf::from(value);
            }
            "--locale" => {
                locale = args.next().ok_or("--locale requires a value")?;
            }
            "--pad" => pad = true,
            "--window" => window = true,
            other => return Err(format!("unknown option '{other}'")),
        }
    }
    Ok(Options {
        socket,
        locale,
        pad,
        window,
    })
}

fn write_line(text: &str) {
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    let _ = writeln!(lock, "{text}");
    let _ = lock.flush();
}

fn print_state(state: &LauncherState) {
    match serde_json::to_string(state) {
        Ok(line) => write_line(&line),
        Err(err) => eprintln!("cannot serialize state: {err}"),
    }
}

fn optional_arg(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .or_else(|| {
            value
                .get("params")
                .and_then(|params| params.get(key))
                .and_then(Value::as_str)
        })
        .map(str::to_string)
}

fn parse_action(line: &str) -> Result<Action, String> {
    let trimmed = line.trim();
    if trimmed.starts_with('{') {
        let value: Value =
            serde_json::from_str(trimmed).map_err(|err| format!("invalid JSON: {err}"))?;
        let name = value
            .get("action")
            .and_then(Value::as_str)
            .ok_or("JSON line needs an \"action\" or \"image\" field")?;
        return match name {
            "pick_profile" => Ok(Action::PickProfile {
                id: optional_arg(&value, "id").ok_or("pick_profile needs id")?,
            }),
            "leave_profile" => Ok(Action::LeaveProfile),
            "launch" => Ok(Action::Launch {
                key: optional_arg(&value, "key").ok_or("launch needs key")?,
            }),
            "cancel_opening" => Ok(Action::CancelOpening),
            "resume_game" => Ok(Action::ResumeGame),
            "close_game" => Ok(Action::CloseGame),
            "retry" => Ok(Action::Retry),
            "dismiss_error" => Ok(Action::DismissError),
            other => Err(format!("unknown action '{other}'")),
        };
    }
    let mut parts = trimmed.split_whitespace();
    match parts.next() {
        Some("pick_profile") => Ok(Action::PickProfile {
            id: parts.next().ok_or("pick_profile needs an id")?.to_string(),
        }),
        Some("launch") => Ok(Action::Launch {
            key: parts.next().ok_or("launch needs a key")?.to_string(),
        }),
        Some("leave_profile") => Ok(Action::LeaveProfile),
        Some("cancel_opening") => Ok(Action::CancelOpening),
        Some("resume_game") => Ok(Action::ResumeGame),
        Some("close_game") => Ok(Action::CloseGame),
        Some("retry") => Ok(Action::Retry),
        Some("dismiss_error") => Ok(Action::DismissError),
        Some(other) => Err(format!("unknown action command '{other}'")),
        None => Err("empty line".to_string()),
    }
}

fn image_result_line(url: &str, result: Result<(String, usize), ImageError>) -> String {
    match result {
        Ok((content_type, bytes)) => json!({
            "image_result": {
                "id": url,
                "ok": true,
                "content_type": content_type,
                "bytes": bytes
            }
        })
        .to_string(),
        Err(err) => json!({
            "image_result": {
                "id": url,
                "ok": false,
                "error": format!("{err:?}")
            }
        })
        .to_string(),
    }
}

async fn run(options: Options) {
    let config = LauncherConfig {
        socket: options.socket,
        locale: options.locale,
        pad: PadSettings {
            enabled: options.pad,
            input_dir: PathBuf::from("/dev/input"),
        },
        window: WindowSettings {
            enabled: options.window,
            wayland: options.window,
        },
        ..LauncherConfig::default()
    };
    let launcher = Launcher::spawn(config);
    let loader: ImageLoader = launcher.images();
    let mut state_rx = launcher.state();
    print_state(&state_rx.borrow());

    let (line_tx, mut line_rx) = mpsc::unbounded_channel::<String>();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines() {
            match line {
                Ok(line) => {
                    if line_tx.send(line).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });
    let (output_tx, mut output_rx) = mpsc::unbounded_channel::<String>();
    let mut pending_images = 0usize;
    let mut stdin_closed = false;
    let mut eof_deadline: Option<tokio::time::Instant> = None;

    loop {
        tokio::select! {
            changed = state_rx.changed() => {
                if changed.is_err() {
                    break;
                }
                print_state(&state_rx.borrow());
                if stdin_closed {
                    eof_deadline = Some(tokio::time::Instant::now() + Duration::from_millis(250));
                }
            }
            line = line_rx.recv(), if !stdin_closed => {
                let Some(line) = line else {
                    stdin_closed = true;
                    if pending_images == 0 {
                        eof_deadline = Some(tokio::time::Instant::now() + Duration::from_millis(250));
                    }
                    continue;
                };
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if trimmed.starts_with('{') {
                    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
                        if let Some(url) = value.get("image").and_then(Value::as_str) {
                            let url = url.to_string();
                            let loader = loader.clone();
                            let tx = output_tx.clone();
                            pending_images += 1;
                            tokio::spawn(async move {
                                let result = loader
                                    .load(&url)
                                    .await
                                    .map(|image| (image.content_type, image.bytes.len()));
                                let _ = tx.send(image_result_line(&url, result));
                            });
                            continue;
                        }
                    }
                }
                match parse_action(trimmed) {
                    Ok(action) => {
                        if !launcher.action(action.clone()) {
                            eprintln!("action channel closed or full: {action:?}");
                        }
                    }
                    Err(err) => eprintln!("{err}"),
                }
            }
            output = output_rx.recv() => {
                if let Some(line) = output {
                    pending_images = pending_images.saturating_sub(1);
                    write_line(&line);
                    if stdin_closed && pending_images == 0 {
                        eof_deadline = Some(tokio::time::Instant::now() + Duration::from_millis(250));
                    }
                }
            }
            _ = tokio::time::sleep_until(
                eof_deadline.unwrap_or_else(|| tokio::time::Instant::now() + Duration::from_secs(3600))
            ), if eof_deadline.is_some() && pending_images == 0 => break,
            _ = tokio::signal::ctrl_c() => break,
        }
    }
    // Give already queued actions a brief chance to publish before exiting on EOF.
    let _ = tokio::time::timeout(Duration::from_millis(50), async {
        while state_rx.changed().await.is_ok() {}
    })
    .await;
    launcher.shutdown().await;
}

#[tokio::main]
async fn main() {
    let options = match parse_args() {
        Ok(options) => options,
        Err(err) => {
            eprintln!("oc-launcher-debug: {err}\n\n{USAGE}");
            std::process::exit(2);
        }
    };
    run(options).await;
}

// Keep InputEvent referenced for documentation/JSON bridge parity.
#[allow(dead_code)]
fn _input_event_names() -> &'static [&'static str] {
    &[
        "up", "down", "left", "right", "accept", "back", "prev", "next", "menu",
    ]
}

#[allow(dead_code)]
fn _parse_input(value: &str) -> Option<InputEvent> {
    InputEvent::parse_wire(value)
}
