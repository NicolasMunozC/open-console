mod common;

use common::{validator_command, TempDir};
use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

const DESKTOP_APP_ID: &str = "io.github.nicolasmunozc.open-console";
const DESKTOP_UNIT: &str = "packaging/systemd/open-console-desktop.service";
const DESKTOP_ENTRY: &str = "packaging/applications/io.github.nicolasmunozc.open-console.desktop";
const DESKTOP_ICON: &str = "desktop/shell/icons/io.github.nicolasmunozc.open-console.svg";
const TAURI_CONFIG: &str = "desktop/shell/tauri.conf.json";
const SHELL_MAIN: &str = "desktop/shell/src/main.rs";

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|path| path.parent())
        .expect("repo root")
        .to_path_buf()
}

fn read_repo_file(path: &str) -> String {
    let full = repo_root().join(path);
    fs::read_to_string(&full).unwrap_or_else(|err| panic!("read {}: {err}", full.display()))
}

fn units(text: &str) -> Vec<(String, String)> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#') && !line.starts_with('['))
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.trim().to_string(), value.trim().to_string()))
        .collect()
}

fn unit_value(units: &[(String, String)], key: &str) -> Option<String> {
    units
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.clone())
}

/// The window class the app really gets on Wayland (the xdg-toplevel app id),
/// read from the constant the shell logs and uses, never from the GTK
/// application id: on the owner's Hyprland session `hyprctl clients` reports
/// `open-console-desktop` (L18), because GTK 3 takes the Wayland app id from
/// the program name (`g_get_prgname`, the installed binary name) and tao
/// never sets a window role.
fn shell_window_class() -> String {
    let text = read_repo_file(SHELL_MAIN);
    let prefix = "const WINDOW_CLASS: &str = \"";
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with(prefix))
        .unwrap_or_else(|| panic!("WINDOW_CLASS constant in {SHELL_MAIN}"));
    let rest = line[prefix.len()..].trim_end_matches(';');
    let value = rest
        .strip_suffix('"')
        .unwrap_or_else(|| panic!("WINDOW_CLASS must be a string literal: {line}"));
    assert!(!value.is_empty(), "WINDOW_CLASS must not be empty");
    value.to_string()
}

fn desktop_entry_value(text: &str, key: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|line| line.split_once('='))
        .find(|(name, _)| name.trim() == key)
        .map(|(_, value)| value.trim().to_string())
}

#[test]
fn desktop_unit_starts_with_the_graphical_session_and_brings_up_ocd() {
    let text = read_repo_file(DESKTOP_UNIT);
    let parsed = units(&text);

    let after = unit_value(&parsed, "After").expect("After= in the desktop unit");
    let after_items: Vec<&str> = after.split_whitespace().collect();
    assert!(
        after_items.contains(&"graphical-session.target"),
        "After must wait for graphical-session.target: {after}"
    );
    assert!(
        after_items.contains(&"ocd.service"),
        "After must order the app after ocd.service: {after}"
    );
    assert_eq!(
        unit_value(&parsed, "PartOf").as_deref(),
        Some("graphical-session.target")
    );
    assert_eq!(
        unit_value(&parsed, "Wants").as_deref(),
        Some("ocd.service"),
        "S5: starting the app must pull in ocd.service"
    );

    for key in ["Requires", "BindsTo", "Requisite", "Conflicts"] {
        if let Some(value) = unit_value(&parsed, key) {
            assert!(
                !value.contains("ocd.service"),
                "{key}=ocd.service could stop ocd when the app stops: {value}"
            );
        }
    }
    assert!(
        !parsed.iter().any(|(key, value)| key == "ExecStop"
            && (value.contains("ocd") || value.contains("systemctl"))),
        "stopping or closing the app must never stop ocd or a console"
    );
    assert_eq!(
        unit_value(&parsed, "WantedBy").as_deref(),
        Some("graphical-session.target")
    );

    assert_eq!(unit_value(&parsed, "Type").as_deref(), Some("simple"));
    assert_eq!(
        unit_value(&parsed, "ExecStart").as_deref(),
        Some("%h/.local/bin/open-console-desktop")
    );
    assert_eq!(
        unit_value(&parsed, "Restart").as_deref(),
        Some("on-failure"),
        "closing the window exits cleanly and must not be restarted; only a crash may restart"
    );
    assert!(!matches!(
        unit_value(&parsed, "Restart").as_deref(),
        Some("always") | Some("on-success") | Some("on-abnormal")
    ));
    assert!(unit_value(&parsed, "StartLimitIntervalSec").is_some());
    assert!(unit_value(&parsed, "StartLimitBurst").is_some());
    assert!(unit_value(&parsed, "RestartSec").is_some());
    let path = unit_value(&parsed, "Environment").expect("deterministic PATH");
    assert!(path.starts_with("PATH=%h/.local/bin:"), "PATH={path}");
}

#[test]
fn desktop_unit_has_no_options_that_break_pkexec_in_a_user_manager() {
    let text = read_repo_file(DESKTOP_UNIT);
    let parsed = units(&text);

    // In a systemd user manager these options either put the service in a
    // user namespace that maps only the user's uid (so setuid pkexec cannot
    // become root) or imply NoNewPrivs=1 (so pkexec refuses to run). The app
    // runs pkexec for the firewall button, so none of them is allowed.
    let forbidden_prefixes = [
        "Protect",
        "Private",
        "Restrict",
        "Lock",
        "SystemCall",
        "MemoryDeny",
        "NoNewPrivileges",
        "DynamicUser",
        "ReadOnlyPaths",
        "ReadWritePaths",
        "ReadOnlyDirectories",
        "ReadWriteDirectories",
        "Inaccessible",
        "Bind",
        "Temporary",
        "Capability",
        "Ambient",
        "RootDirectory",
        "RootImage",
        "MountFlags",
        "MountAPIVFS",
        "ProcSubset",
        "DevicePolicy",
        "DeviceAllow",
        "Personality",
        "SecureBits",
    ];
    for (key, value) in &parsed {
        if let Some(prefix) = forbidden_prefixes
            .iter()
            .find(|prefix| key.starts_with(**prefix))
        {
            panic!(
                "unit option {key}={value} matches forbidden prefix {prefix}: it implies a user namespace or NoNewPrivs=1 in a user manager and breaks pkexec"
            );
        }
    }

    for expected in ["pkexec", "user namespace", "NoNewPrivs", "uid_map"] {
        assert!(
            text.contains(expected),
            "unit comments must explain why a pkexec user service cannot use sandbox options ({expected})"
        );
    }
}

#[test]
fn desktop_unit_and_ocd_unit_verify_in_a_temp_dir_without_host_systemd() {
    let temp = TempDir::new();
    let unit_dir = temp.path().join("systemd");
    fs::create_dir_all(&unit_dir).expect("create temp unit dir");
    for name in ["ocd.service", "open-console-desktop.service"] {
        let source = repo_root().join("packaging/systemd").join(name);
        fs::copy(&source, unit_dir.join(name)).expect("copy unit");
    }
    let home = temp.path().join("home");
    let bin = home.join(".local/bin/open-console-desktop");
    fs::create_dir_all(bin.parent().expect("bin dir")).expect("create temp bin dir");
    fs::write(&bin, "#!/bin/sh\nexit 0\n").expect("write fake binary");
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).expect("chmod fake binary");
    let config = temp.path().join("config");
    let runtime = temp.path().join("runtime");
    fs::create_dir_all(&config).expect("create temp config dir");
    fs::create_dir_all(&runtime).expect("create temp runtime dir");
    fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).expect("chmod temp runtime");
    let mut verify_cmd = validator_command("systemd-analyze");
    verify_cmd
        .args(["--user", "verify", "--man=no"])
        .arg(unit_dir.join("open-console-desktop.service"))
        .env("SYSTEMD_UNIT_PATH", format!("{}:", unit_dir.display()))
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", &config)
        .env("XDG_RUNTIME_DIR", &runtime)
        .env_remove("DBUS_SESSION_BUS_ADDRESS");
    let verify = verify_cmd.output();
    let output = match verify {
        Ok(output) => output,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("skipped systemd-analyze --user verify: systemd-analyze not found");
            return;
        }
        Err(err) => panic!("run systemd-analyze: {err}"),
    };
    assert!(
        output.status.success(),
        "systemd-analyze --user verify failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "systemd-analyze --user verify wrote warnings: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn desktop_entry_matches_the_app_window_class_icon_and_install_path() {
    let text = read_repo_file(DESKTOP_ENTRY);
    assert_eq!(
        desktop_entry_value(&text, "Type").as_deref(),
        Some("Application")
    );
    assert_eq!(
        desktop_entry_value(&text, "Name").as_deref(),
        Some("Open Console")
    );
    assert_eq!(
        desktop_entry_value(&text, "Terminal").as_deref(),
        Some("false")
    );
    let exec = desktop_entry_value(&text, "Exec").expect("Exec=");
    assert!(
        exec.contains("$HOME/.local/bin/open-console-desktop"),
        "Exec must launch the installed binary under the user's home: {exec}"
    );
    // StartupWMClass must name the window the app really opens, which is the
    // constant the shell uses, not the GTK application id.
    let window_class = shell_window_class();
    assert_eq!(
        desktop_entry_value(&text, "StartupWMClass").as_deref(),
        Some(window_class.as_str()),
        "StartupWMClass must match the window class the app really gets ({window_class})"
    );
    let unit = units(&read_repo_file(DESKTOP_UNIT));
    let exec_start = unit_value(&unit, "ExecStart").expect("ExecStart in the desktop unit");
    let binary = exec_start
        .rsplit('/')
        .next()
        .expect("program name in ExecStart");
    assert_eq!(
        window_class, binary,
        "GTK on Wayland uses the program name as the window's app id, so the window class must be the installed binary's name"
    );
    assert_eq!(
        desktop_entry_value(&text, "Icon").as_deref(),
        Some(DESKTOP_APP_ID)
    );

    let icon_path = repo_root().join(DESKTOP_ICON);
    let icon = fs::read_to_string(&icon_path)
        .unwrap_or_else(|err| panic!("read {}: {err}", icon_path.display()));
    assert!(icon.contains("<svg"), "icon must be an SVG");
    assert!(!icon.trim().is_empty());

    let config_text = read_repo_file(TAURI_CONFIG);
    let config: Value = serde_json::from_str(&config_text).expect("parse tauri.conf.json");
    assert_eq!(
        config["identifier"].as_str(),
        Some(DESKTOP_APP_ID),
        "the GTK app id must match the desktop entry id {DESKTOP_APP_ID}"
    );
    assert_eq!(
        config["app"]["enableGTKAppId"].as_bool(),
        Some(true),
        "the app must really set the GTK application id/window class"
    );
    assert_eq!(
        config["build"]["frontendDist"].as_str(),
        Some("../page/dist")
    );
    assert!(
        config["build"].get("devUrl").is_none(),
        "the release binary must not look for a dev server"
    );
}

#[test]
fn desktop_entry_validates_in_a_temp_dir() {
    let temp = TempDir::new();
    let copy = temp
        .path()
        .join("io.github.nicolasmunozc.open-console.desktop");
    fs::copy(repo_root().join(DESKTOP_ENTRY), &copy).expect("copy desktop entry");
    let mut validate_cmd = validator_command("desktop-file-validate");
    validate_cmd.arg(&copy);
    let output = validate_cmd.output();
    let output = match output {
        Ok(output) => output,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("skipped desktop-file-validate: desktop-file-validate not found");
            return;
        }
        Err(err) => panic!("run desktop-file-validate: {err}"),
    };
    assert!(
        output.status.success(),
        "desktop-file-validate failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "",
        "desktop-file-validate hints should be fixed"
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stderr).trim(),
        "",
        "desktop-file-validate warnings should be fixed"
    );
}

#[test]
fn first_run_app_commands_work_on_a_real_session() {
    let text = read_repo_file("docs/FIRST-RUN.md");
    // Blocker 1: process names are cut at 15 characters.
    assert!(!text.contains("pgrep -a open-console-desktop"));
    // Blocker 2: ordering cycle with ocd.service (After=default.target).
    assert!(!text.contains("add-wants default.target open-console-desktop.service"));
    // Blocker 3: graphical-session.target has RefuseManualStart=yes.
    assert!(!text.contains("systemctl --user start graphical-session.target"));
    // Blocker 4: a menu-started app is outside the unit.
    let update = text
        .split("### Update, rollback and uninstall")
        .nth(1)
        .expect("update section");
    assert!(update.contains("pkill -x open-console-de"));
}

#[test]
fn first_run_documents_fish_safe_app_install_and_removal() {
    let text = read_repo_file("docs/FIRST-RUN.md");
    for expected in [
        DESKTOP_UNIT,
        DESKTOP_ENTRY,
        "~/.local/bin/open-console-desktop",
        "graphical-session.target",
        "systemctl --user enable --now open-console-desktop.service",
    ] {
        assert!(
            text.contains(expected),
            "FIRST-RUN.md must mention {expected}"
        );
    }
    assert!(
        !text.contains("<<"),
        "FIRST-RUN commands must be copy-pasteable in fish (no heredocs)"
    );
    assert!(
        !text.contains("$("),
        "FIRST-RUN commands must be copy-pasteable in fish (no command substitution)"
    );
}
