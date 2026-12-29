//! Contract test: the desktop app's real admin client against the real `ocd
//! serve`. Every allow-listed operation is built from the page's JSON and its
//! answer is checked against the fields the page reads, with real refusals.

mod common;

use common::{
    console_at, expect_snapshot, field, find_game, flag, list, nullable_text, num, shape, text,
    wait_feed, wait_ready, wait_until, ContractDaemon, Harness,
};
use oc_admin::{AdminEvent, AdminFeed, ConnectionState, FeedEvent};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use tokio::sync::mpsc;

const REQUEST_ONE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const REQUEST_TWO: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const DEVICE_ONE: &str = "11111111-2222-3333-4444-555555555555";
const DEVICE_TWO: &str = "22222222-2222-3333-4444-555555555555";
const DEVICE_THREE: &str = "33333333-2222-3333-4444-555555555555";

/// A new `AdminOperation` breaks the exhaustive match in `operation_name`;
/// this list is also checked against the operations actually executed.
const ALL_OPERATIONS: &[&str] = &[
    "status",
    "profiles",
    "profile_saves",
    "import_saves",
    "consoles",
    "start_console",
    "stop_console",
    "recheck_console",
    "pick_profile",
    "release_profile",
    "launch_game",
    "close_game",
    "pairing_requests",
    "pairing_pin",
    "devices",
    "unpair_device",
    "unpair_all",
    "games",
    "rescan_games",
    "game_detail",
    "reload_config",
    "add_profile",
    "add_console",
    "remove_console",
    "add_game",
    "confirm_game",
    "remove_game",
    "test_game",
    "test_game_result",
];

#[tokio::test(flavor = "multi_thread")]
async fn desktop_contract_matches_the_real_app_and_daemon() {
    let mut fixture = ContractDaemon::new();
    let steam_root = fixture.world.home.join(".local/share/Steam");
    let detected_own_dir = fixture.world.home.join("Juegos/Contract Own Proton");
    let detected_default_dir = fixture.world.home.join("Juegos/Contract Default Proton");
    for (dir, exe) in [
        (&detected_own_dir, "own.exe"),
        (&detected_default_dir, "default.exe"),
    ] {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join(exe), b"Windows executable bytes\n").unwrap();
    }
    write_contract_shortcuts(
        &steam_root,
        "1",
        &[
            ContractShortcut {
                name: "Contract Own Proton",
                exe: detected_own_dir.join("own.exe"),
                start: detected_own_dir.clone(),
                proton: Some("GE-Proton11-14"),
            },
            ContractShortcut {
                name: "Contract Default Proton",
                exe: detected_default_dir.join("default.exe"),
                start: detected_default_dir.clone(),
                proton: None,
            },
        ],
    );
    fixture.spawn();
    let client = fixture.client();
    wait_ready(&client).await;
    let port_file = fixture.sunshine.control.join("port");
    wait_until("fake Sunshine port file", || port_file.exists()).await;
    assert_eq!(
        fs::read_to_string(port_file).unwrap().trim(),
        fixture.port.to_string()
    );
    let mut h = Harness::new(client.clone());

    // Reads and the fields the page reads from each answer.
    let status = h.ok(json!({"op": "status"})).await;
    shape(&status, "ready:b rebuild_error:?s version:s discovery:o");
    assert!(flag(&status, "ready"));
    assert_eq!(nullable_text(&status, "rebuild_error"), None);
    let discovery = field(&status, "discovery");
    shape(discovery, "enabled:b state:s reason:?s consoles:a");

    let profiles = h.ok(json!({"op": "profiles"})).await;
    shape(&profiles, "profiles:a");
    let profile_list = list(&profiles, "profiles");
    assert_eq!(profile_list.len(), 2);
    for profile in profile_list {
        shape(profile, "id:s name:s state:s");
        assert_eq!(text(profile, "state"), "free");
    }

    let consoles = h.ok(json!({"op": "consoles"})).await;
    shape(&consoles, "consoles:a");
    let console = console_at(list(&consoles, "consoles"), 1);
    shape(console, "index:n name:s port:n running:b session:o");
    assert_eq!(text(console, "name"), "TV comedor");
    assert!(!flag(console, "running"));
    assert_eq!(text(field(console, "session"), "state"), "idle");

    let games = h.ok(json!({"op": "games"})).await;
    shape(&games, "games:a");
    let steam = find_game(list(&games, "games"), "steam", "100");
    shape(
        steam,
        "source:s id:s name:s fully_installed:b state:s reason:?s",
    );
    assert_eq!(text(steam, "state"), "ready");
    assert_eq!(nullable_text(steam, "reason"), None);

    let local_list = list(&games, "games");
    let detected_own = local_list
        .iter()
        .find(|game| text(game, "name") == "Contract Own Proton")
        .expect("detected own-proton shortcut");
    shape(
        detected_own,
        "source:s id:s name:s fully_installed:b state:s reason:?s dir:s exe:s proton:s proton_default:b detected:b",
    );
    assert_eq!(text(detected_own, "proton"), "GE-Proton11-14");
    assert!(!flag(detected_own, "proton_default"));
    let detected_default = local_list
        .iter()
        .find(|game| text(game, "name") == "Contract Default Proton")
        .expect("detected default-proton shortcut");
    shape(
        detected_default,
        "source:s id:s name:s fully_installed:b state:s reason:?s dir:s exe:s proton:s proton_default:b detected:b",
    );
    assert_eq!(text(detected_default, "proton"), "Proton - Experimental");
    assert!(flag(detected_default, "proton_default"));

    let detail = h
        .ok(json!({"op": "game_detail", "source": "steam", "id": "100"}))
        .await;
    shape(
        &detail,
        "source:s id:s name:s fully_installed:b state:s reason:?s images:o",
    );
    assert_eq!(text(&detail, "name"), "Fake Game");

    let rescanned = h.ok(json!({"op": "rescan_games"})).await;
    shape(&rescanned, "games:a");
    find_game(list(&rescanned, "games"), "steam", "100");
    for (name, expected) in [
        ("Contract Own Proton", false),
        ("Contract Default Proton", true),
    ] {
        let detected = list(&rescanned, "games")
            .iter()
            .find(|game| text(game, "name") == name)
            .unwrap_or_else(|| panic!("missing detected {name} in {rescanned}"));
        shape(
            detected,
            "source:s id:s name:s fully_installed:b state:s reason:?s dir:s exe:s proton:s proton_default:b detected:b",
        );
        assert_eq!(
            flag(detected, "proton_default"),
            expected,
            "{name}: {detected}"
        );
    }

    let saves = h.ok(json!({"op": "profile_saves", "profile": "a"})).await;
    shape(&saves, "profile:s games:a");
    let save = find_game(list(&saves, "games"), "steam", "100");
    shape(
        save,
        "name:s source:s id:s size:n in_profile:b pc_has_data:b",
    );
    assert!(!flag(save, "in_profile"));
    assert!(flag(save, "pc_has_data"));

    let imported = h
        .ok(json!({"op": "import_saves", "profile": "a", "source": "steam", "id": "100", "replace": false}))
        .await;
    shape(&imported, "profile:s imported:o");
    let report = field(&imported, "imported");
    shape(
        report,
        "source:s id:s bytes:n files:n symlinks:n skipped:a replaced:b backup:?s",
    );
    assert!(num(report, "bytes") > 0 && num(report, "files") > 0);
    assert!(!flag(report, "replaced"));
    assert_eq!(nullable_text(report, "backup"), None);
    let saves_after = h.ok(json!({"op": "profile_saves", "profile": "a"})).await;
    let save_after = find_game(list(&saves_after, "games"), "steam", "100");
    assert!(flag(save_after, "in_profile") && num(save_after, "size") > 0);

    h.refusals(&[
        (json!({"op": "import_saves", "profile": "a", "source": "steam", "id": "100", "replace": false}), 409, "saves_already_present", "already has data"),
        (json!({"op": "profile_saves", "profile": "missing"}), 404, "profile_not_found", "does not exist"),
    ]).await;

    // Config writes: profiles, consoles and reload.
    let added_profile = h
        .ok(json!({"op": "add_profile", "id": "new", "name": "New Profile"}))
        .await;
    shape(&added_profile, "profile:o");
    let profile = field(&added_profile, "profile");
    shape(profile, "id:s name:s home:s");
    assert!(Path::new(text(profile, "home")).is_absolute());
    let profiles_after = h.ok(json!({"op": "profiles"})).await;
    let new_profile = list(&profiles_after, "profiles")
        .iter()
        .find(|p| text(p, "id") == "new")
        .unwrap();
    assert_eq!(text(new_profile, "state"), "free");
    h.refusal(
        json!({"op": "add_profile", "id": "new", "name": "Duplicate"}),
        400,
        "invalid_config",
        "already exists",
    )
    .await;

    let added_console = h.ok(json!({"op": "add_console", "name": "Sala"})).await;
    shape(&added_console, "console:o skipped:a");
    let created = field(&added_console, "console");
    shape(created, "index:n name:s port:n");
    assert_eq!(num(created, "index"), 2);
    let reloaded = h.ok(json!({"op": "reload_config"})).await;
    shape(&reloaded, "reloaded:b profiles:n consoles:n");
    assert!(flag(&reloaded, "reloaded"));
    let removed_console = h.ok(json!({"op": "remove_console", "console": 2})).await;
    shape(&removed_console, "removed:o");
    let removed = field(&removed_console, "removed");
    shape(removed, "index:n name:s port:n");
    assert_eq!(num(removed, "index"), 2);
    h.refusal(
        json!({"op": "remove_console", "console": 2}),
        404,
        "console_not_found",
        "does not exist",
    )
    .await;

    // Manual game config.
    let manual_dir = fixture.manual_dir.display().to_string();
    let added_game = h
        .ok(json!({"op": "add_game", "id": "manual", "name": "Manual Game", "dir": manual_dir, "exe": "game.exe", "args": ["--windowed"], "proton": "Proton - Experimental", "no_conhost": false}))
        .await;
    shape(&added_game, "game:o");
    let created_game = field(&added_game, "game");
    shape(created_game, "id:s name:s state:s");
    assert_eq!(text(created_game, "state"), "ready");
    let games_after = h.ok(json!({"op": "games"})).await;
    let manual = find_game(list(&games_after, "games"), "local", "manual");
    shape(manual, "source:s id:s name:s fully_installed:b state:s reason:?s dir:s exe:s proton:s args:a no_conhost:b proton_default:b");
    assert_eq!(text(manual, "dir"), manual_dir);
    assert_eq!(list(manual, "args"), &vec![json!("--windowed")]);
    assert!(!flag(manual, "no_conhost"));
    assert!(!flag(manual, "proton_default"));
    let added_default = h
        .ok(json!({"op": "add_game", "id": "manual-default", "name": "Manual Default", "dir": manual_dir, "exe": "game.exe", "args": [], "proton": "", "no_conhost": false}))
        .await;
    shape(field(&added_default, "game"), "id:s name:s state:s");
    let games_default = h.ok(json!({"op": "games"})).await;
    let manual_default = find_game(list(&games_default, "games"), "local", "manual-default");
    shape(manual_default, "source:s id:s name:s fully_installed:b state:s reason:?s dir:s exe:s proton:s args:a no_conhost:b proton_default:b");
    assert_eq!(text(manual_default, "proton"), "Proton - Experimental");
    assert!(flag(manual_default, "proton_default"));
    h.refusal(json!({"op": "add_game", "id": "manual", "name": "Duplicate", "dir": manual_dir, "exe": "game.exe", "args": [], "proton": "Proton - Experimental", "no_conhost": false}), 400, "invalid_config", "already exists").await;

    let pending_dir = fixture.pending_dir.display().to_string();
    let confirmed = h
        .ok(json!({"op": "confirm_game", "id": "pending", "name": "Pending Game", "dir": pending_dir, "exe": "game.exe", "args": [], "proton": "GE-Proton11-14", "no_conhost": true}))
        .await;
    shape(&confirmed, "game:o linked_shortcut:?s");
    let pending_game = field(&confirmed, "game");
    shape(pending_game, "id:s name:s state:s");
    assert_eq!(text(pending_game, "state"), "pending");
    assert_eq!(nullable_text(&confirmed, "linked_shortcut"), None);
    let removed_game = h.ok(json!({"op": "remove_game", "id": "manual"})).await;
    shape(&removed_game, "removed:o");
    shape(field(&removed_game, "removed"), "id:s");
    h.refusal(
        json!({"op": "remove_game", "id": "manual"}),
        404,
        "game_not_found",
        "does not exist",
    )
    .await;

    // Console power, pairing, session and the pending-game test.
    fixture.sunshine.set_pending(json!([{
        "id": REQUEST_ONE, "name": "phone", "address": "192.168.1.50",
        "expected_pin": "1234", "new_uuid": DEVICE_ONE, "client_cert_file": fixture.client_cert
    }]));
    let started = h.ok(json!({"op": "start_console", "console": 1})).await;
    shape(&started, "console:n running:b warnings:a");
    assert!(flag(&started, "running"));
    assert!(list(&started, "warnings").iter().all(Value::is_string));
    let consoles_up = h.ok(json!({"op": "consoles"})).await;
    assert!(flag(
        console_at(list(&consoles_up, "consoles"), 1),
        "running"
    ));
    h.refusal(
        json!({"op": "start_console", "console": 1}),
        409,
        "console_already_running",
        "already running",
    )
    .await;

    let requests = h.ok(json!({"op": "pairing_requests", "console": 1})).await;
    shape(&requests, "console:n requests:a");
    let request_list = list(&requests, "requests");
    assert_eq!(request_list.len(), 1);
    shape(&request_list[0], "id:s name:s address:s");
    assert_eq!(text(&request_list[0], "id"), REQUEST_ONE);
    let empty_devices = h.ok(json!({"op": "devices", "console": 1})).await;
    shape(&empty_devices, "console:n devices:a");
    assert!(list(&empty_devices, "devices").is_empty());

    let paired = h
        .ok(json!({"op": "pairing_pin", "console": 1, "pin": "1234", "name": "phone", "request": REQUEST_ONE}))
        .await;
    shape(
        &paired,
        "console:n paired:o confirmed:b previously_paired:b replaced:a remaining:a unverified:a",
    );
    let device = field(&paired, "paired");
    shape(device, "name:s uuid:s enabled:b");
    assert_eq!(text(device, "uuid"), DEVICE_ONE);
    assert!(
        flag(device, "enabled")
            && flag(&paired, "confirmed")
            && !flag(&paired, "previously_paired")
    );
    let devices = h.ok(json!({"op": "devices", "console": 1})).await;
    let device_list = list(&devices, "devices");
    assert_eq!(device_list.len(), 1);
    shape(&device_list[0], "name:s uuid:s enabled:b");
    assert_eq!(text(&device_list[0], "uuid"), DEVICE_ONE);
    let unpaired = h
        .ok(json!({"op": "unpair_device", "console": 1, "uuid": DEVICE_ONE}))
        .await;
    shape(&unpaired, "console:n uuid:s removed:b");
    assert!(flag(&unpaired, "removed"));

    let pending_two = json!([{
        "id": REQUEST_TWO, "name": "tablet", "address": "192.168.1.51",
        "expected_pin": "5678", "new_uuid": DEVICE_TWO, "client_cert_file": fixture.client_cert
    }]);
    fixture.sunshine.set_pending(pending_two.clone());
    h.refusal(json!({"op": "pairing_pin", "console": 1, "pin": "0000", "name": "tablet", "request": REQUEST_TWO}), 409, "pin_rejected", "PIN was rejected or the pairing request expired").await;
    // A wrong PIN consumed the fake request; ask again before the good PIN.
    fixture.sunshine.set_pending(pending_two);
    let paired_two = h
        .ok(json!({"op": "pairing_pin", "console": 1, "pin": "5678", "name": "tablet", "request": REQUEST_TWO}))
        .await;
    assert_eq!(text(field(&paired_two, "paired"), "uuid"), DEVICE_TWO);
    let unpaired_all = h.ok(json!({"op": "unpair_all", "console": 1})).await;
    shape(&unpaired_all, "console:n unpaired:b");
    assert!(flag(&unpaired_all, "unpaired"));

    // A post-PIN failure keeps the error and carries the pairing outcome to
    // the page in the same top-level shape as a successful pairing.
    fixture.sunshine.set_pending(json!([{
        "id": REQUEST_ONE, "name": "phone", "address": "192.168.1.50",
        "expected_pin": "2468", "new_uuid": DEVICE_THREE, "client_cert_file": fixture.client_cert
    }]));
    let _ = fs::remove_file(fixture.sunshine.control.join("pin.started"));
    fs::write(fixture.sunshine.control.join("list_fail_after_pin"), "1").unwrap();
    let err = h
        .request(json!({"op": "pairing_pin", "console": 1, "pin": "2468", "name": "phone", "request": REQUEST_ONE}))
        .await
        .expect_err("the unreadable device list after the PIN must fail");
    assert_eq!(err.status(), Some(502));
    assert_eq!(err.code(), "sunshine_unexpected_response");
    assert!(err.message().contains("was accepted"), "{err}");
    assert!(!err.message().contains("2468"), "{err}");
    let serialized = serde_json::to_value(&err).unwrap();
    assert_eq!(serialized["code"], json!("sunshine_unexpected_response"));
    assert_eq!(serialized["status"], json!(502));
    assert_eq!(serialized["confirmed"], json!(false));
    assert!(serialized["paired"].is_null());
    assert_eq!(serialized["previously_paired"], json!(false));
    assert_eq!(serialized["replaced"], json!([]));
    assert_eq!(serialized["remaining"], json!([]));
    assert_eq!(serialized["unverified"], json!([]));
    let serialized_text = serialized.to_string();
    assert!(!serialized_text.contains("2468"), "{serialized_text}");
    assert!(!format!("{err:?}").contains("2468"), "{err:?}");
    let _ = fs::remove_file(fixture.sunshine.control.join("list_fail_after_pin"));
    let _ = fs::remove_file(fixture.sunshine.control.join("pin.started"));
    h.ok(json!({"op": "unpair_all", "console": 1})).await;

    let picked = h
        .ok(json!({"op": "pick_profile", "console": 1, "profile": "a"}))
        .await;
    shape(&picked, "console:n profile:s state:s");
    assert_eq!(text(&picked, "state"), "active");
    let consoles_active = h.ok(json!({"op": "consoles"})).await;
    let session = field(console_at(list(&consoles_active, "consoles"), 1), "session");
    shape(session, "state:s profile:s access:s");
    assert_eq!(text(session, "profile"), "a");
    let profiles_busy = h.ok(json!({"op": "profiles"})).await;
    let profile_a = list(&profiles_busy, "profiles")
        .iter()
        .find(|p| text(p, "id") == "a")
        .unwrap();
    shape(profile_a, "id:s name:s state:s console_name:s message:s");
    assert_eq!(text(profile_a, "state"), "in_use");

    fixture.fake.status_file(
        "open-console-1",
        r#"{"profile":"a","running":true,"session_ready":true,"busy":false}"#,
    );
    let rechecked = h.ok(json!({"op": "recheck_console", "console": 1})).await;
    shape(&rechecked, "console:n outcome:s profile:s");
    assert_eq!(text(&rechecked, "outcome"), "active");
    assert_eq!(text(&rechecked, "profile"), "a");

    let launched = h
        .ok(json!({"op": "launch_game", "console": 1, "source": "steam", "id": "100"}))
        .await;
    shape(&launched, "console:n launched:o");
    shape(field(&launched, "launched"), "source:s id:s");
    let consoles_playing = h.ok(json!({"op": "consoles"})).await;
    let playing = field(
        console_at(list(&consoles_playing, "consoles"), 1),
        "session",
    );
    shape(field(playing, "game"), "source:s id:s name:s state:s");
    fixture
        .fake
        .set("oc-profile.close-game.stdout", "outcome=closed\n");
    let closed = h.ok(json!({"op": "close_game", "console": 1})).await;
    shape(&closed, "console:n source:s id:s outcome:s message:s");
    assert_eq!(text(&closed, "outcome"), "closed");
    assert!(!text(&closed, "message").is_empty());
    h.refusals(&[
        (
            json!({"op": "close_game", "console": 1}),
            409,
            "no_game",
            "has no game to close",
        ),
        (
            json!({"op": "launch_game", "console": 1, "source": "local", "id": "pending"}),
            409,
            "game_not_ready",
            "pending confirmation",
        ),
    ])
    .await;
    let released = h.ok(json!({"op": "release_profile", "console": 1})).await;
    shape(&released, "console:n profile:?s state:s");
    assert_eq!(nullable_text(&released, "profile"), None);
    assert_eq!(text(&released, "state"), "idle");
    h.refusal(
        json!({"op": "pick_profile", "console": 1, "profile": "missing"}),
        404,
        "profile_not_found",
        "does not exist",
    )
    .await;

    h.refusal(
        json!({"op": "test_game_result", "id": "pending", "worked": true}),
        409,
        "test_not_started",
        "has no test launch to report",
    )
    .await;
    let test_launched = h
        .ok(json!({"op": "test_game", "console": 1, "id": "pending", "profile": "a"}))
        .await;
    shape(&test_launched, "console:n test_launch:o");
    shape(
        field(&test_launched, "test_launch"),
        "source:s id:s profile:s",
    );
    let test_result = h
        .ok(json!({"op": "test_game_result", "id": "pending", "worked": true}))
        .await;
    shape(&test_result, "game:o");
    let result_game = field(&test_result, "game");
    shape(result_game, "id:s name:s state:s reason:?s");
    assert_eq!(text(result_game, "state"), "ready");
    assert_eq!(nullable_text(result_game, "reason"), None);
    let games_ready = h.ok(json!({"op": "games"})).await;
    assert_eq!(
        text(
            find_game(list(&games_ready, "games"), "local", "pending"),
            "state"
        ),
        "ready"
    );

    let stopped = h.ok(json!({"op": "stop_console", "console": 1})).await;
    shape(&stopped, "console:n running:b");
    assert!(!flag(&stopped, "running"));

    // AdminFeed: first snapshot, start/stop state, games_changed and reconnect.
    let (tx, mut rx) = mpsc::unbounded_channel::<FeedEvent>();
    let feed_client = client.clone();
    let feed_task = tokio::spawn(async move {
        let mut feed = AdminFeed::new(feed_client);
        while tx.send(feed.next().await).is_ok() {}
    });
    let snapshot = expect_snapshot(&mut rx, "initial snapshot").await;
    shape(&snapshot, "ready:b rebuild_error:?s profiles:a consoles:a");
    assert!(list(&snapshot, "profiles").len() >= 2);
    console_at(list(&snapshot, "consoles"), 1);

    h.ok(json!({"op": "start_console", "console": 1})).await;
    let started_event = wait_feed(&mut rx, "state after start", |event| {
        matches!(event, FeedEvent::Event(AdminEvent::State { snapshot, .. })
            if snapshot["consoles"][0]["running"] == json!(true))
    })
    .await;
    if let FeedEvent::Event(AdminEvent::State { snapshot, .. }) = started_event {
        shape(&snapshot, "ready:b rebuild_error:?s profiles:a consoles:a");
    }
    h.ok(json!({"op": "stop_console", "console": 1})).await;
    wait_feed(&mut rx, "state after stop", |event| {
        matches!(event, FeedEvent::Event(AdminEvent::State { snapshot, .. })
            if snapshot["consoles"][0]["running"] == json!(false))
    })
    .await;

    let feed_dir = fixture.feed_dir.display().to_string();
    h.ok(json!({"op": "confirm_game", "id": "feedgame", "name": "Feed Game", "dir": feed_dir, "exe": "game.exe", "args": [], "proton": "GE-Proton11-14", "no_conhost": false})).await;
    let changed = wait_feed(&mut rx, "games_changed", |event| {
        matches!(event, FeedEvent::Event(AdminEvent::Unknown { kind, raw })
            if kind == "games_changed" && raw["id"] == json!("feedgame") && raw["source"] == json!("local"))
    }).await;
    if let FeedEvent::Event(AdminEvent::Unknown { raw, .. }) = changed {
        assert!(raw["seq"].as_u64().is_some());
    }

    fixture.kill_daemon();
    wait_feed(&mut rx, "stopped after exit", |event| {
        matches!(event, FeedEvent::Connection(ConnectionState::Stopped))
    })
    .await;
    fixture.spawn();
    wait_ready(&client).await;
    wait_feed(&mut rx, "resync after restart", |event| {
        matches!(event, FeedEvent::Event(AdminEvent::Resync { reason }) if reason == "reconnected")
    }).await;
    let snapshot = expect_snapshot(&mut rx, "snapshot after restart").await;
    shape(&snapshot, "ready:b rebuild_error:?s profiles:a consoles:a");
    assert!(!flag(console_at(list(&snapshot, "consoles"), 1), "running"));
    feed_task.abort();
    let _ = feed_task.await;

    let expected: BTreeSet<&str> = ALL_OPERATIONS.iter().copied().collect();
    assert_eq!(
        expected.len(),
        ALL_OPERATIONS.len(),
        "operation list has duplicates"
    );
    assert_eq!(
        h.seen, expected,
        "contract cases must cover every allow-listed operation"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn edit_semantics_keep_absent_fields_use_default_proton_and_clear_with_empty_args() {
    let mut fixture = ContractDaemon::new();
    fixture.spawn();
    let client = fixture.client();
    wait_ready(&client).await;
    let mut h = Harness::new(client);
    let dir = fixture.edit_dir.display().to_string();
    let added = h
        .ok(json!({"op": "add_game", "id": "editgame", "name": "Edit Game", "dir": dir, "exe": "game.exe", "args": ["--old"], "proton": "GE-Proton11-14", "no_conhost": true}))
        .await;
    assert_eq!(text(field(&added, "game"), "state"), "ready");
    let mut failures = Vec::new();
    macro_rules! expect {
        ($condition:expr, $($message:tt)*) => {
            if !$condition { failures.push(format!($($message)*)); }
        };
    }

    // Absent args, no_conhost and proton keep the current values. The absent
    // args/no_conhost checks wait for the operations.rs merge.
    h.ok(json!({"op": "confirm_game", "id": "editgame", "name": "Edit Game Renamed", "dir": dir, "exe": "game.exe", "edit": true})).await;
    let games = h.ok(json!({"op": "games"})).await;
    let game = find_game(list(&games, "games"), "local", "editgame");
    expect!(
        text(game, "state") == "pending",
        "edit must leave the game pending, got {}",
        field(game, "state")
    );
    expect!(
        list(game, "args") == &vec![json!("--old")],
        "edit without args must keep arguments (waits for operations.rs merge); got {}",
        field(game, "args")
    );
    expect!(
        flag(game, "no_conhost"),
        "edit without no_conhost must keep the flag (waits for operations.rs merge); got {}",
        field(game, "no_conhost")
    );
    expect!(
        text(game, "proton") == "GE-Proton11-14",
        "edit without proton must keep it; got {}",
        field(game, "proton")
    );

    // "" proton selects the PC default.
    h.ok(json!({"op": "confirm_game", "id": "editgame", "name": "Edit Game Default", "dir": dir, "exe": "game.exe", "edit": true, "proton": ""})).await;
    let games = h.ok(json!({"op": "games"})).await;
    let game = find_game(list(&games, "games"), "local", "editgame");
    expect!(
        text(game, "proton") == "Proton - Experimental",
        "empty proton must select the PC default; got {}",
        field(game, "proton")
    );
    expect!(
        flag(game, "proton_default"),
        "empty proton must report proton_default true; got {}",
        field(game, "proton_default")
    );

    // [] clears args; absent no_conhost/proton keep their values.
    h.ok(json!({"op": "confirm_game", "id": "editgame", "name": "Edit Game No Args", "dir": dir, "exe": "game.exe", "edit": true, "args": []})).await;
    let games = h.ok(json!({"op": "games"})).await;
    let game = find_game(list(&games, "games"), "local", "editgame");
    expect!(
        list(game, "args").is_empty(),
        "edit with [] must clear args; got {}",
        field(game, "args")
    );
    expect!(
        flag(game, "no_conhost"),
        "edit without no_conhost after clearing args must keep the flag (waits for operations.rs merge); got {}",
        field(game, "no_conhost")
    );
    expect!(
        text(game, "proton") == "Proton - Experimental",
        "edit without proton must keep the default; got {}",
        field(game, "proton")
    );

    assert!(
        failures.is_empty(),
        "edit contract mismatches ({}):\n- {}",
        failures.len(),
        failures.join("\n- ")
    );
}

struct ContractShortcut<'a> {
    name: &'a str,
    exe: PathBuf,
    start: PathBuf,
    proton: Option<&'a str>,
}

fn contract_cstr(out: &mut Vec<u8>, text: &str) {
    out.extend_from_slice(text.as_bytes());
    out.push(0);
}

fn contract_vdf_string(out: &mut Vec<u8>, key: &str, value: &str) {
    out.push(1);
    contract_cstr(out, key);
    contract_cstr(out, value);
}

fn contract_crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xedb8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

fn write_contract_shortcuts(steam_root: &Path, account: &str, fixtures: &[ContractShortcut]) {
    let mut shortcuts = Vec::new();
    shortcuts.push(0);
    contract_cstr(&mut shortcuts, "shortcuts");
    for (index, fixture) in fixtures.iter().enumerate() {
        shortcuts.push(0);
        contract_cstr(&mut shortcuts, &index.to_string());
        contract_vdf_string(&mut shortcuts, "AppName", fixture.name);
        contract_vdf_string(
            &mut shortcuts,
            "Exe",
            &format!("\"{}\"", fixture.exe.display()),
        );
        contract_vdf_string(
            &mut shortcuts,
            "StartDir",
            &format!("\"{}\"", fixture.start.display()),
        );
        contract_vdf_string(&mut shortcuts, "LaunchOptions", "");
        shortcuts.push(8);
    }
    shortcuts.push(8);
    let shortcuts_path = steam_root
        .join("userdata")
        .join(account)
        .join("config/shortcuts.vdf");
    fs::create_dir_all(shortcuts_path.parent().unwrap()).unwrap();
    fs::write(&shortcuts_path, shortcuts).unwrap();
    let mut config = String::from(
        "\"InstallConfigStore\"\n{\n  \"Software\"\n  {\n    \"Valve\"\n    {\n      \"Steam\"\n      {\n        \"CompatToolMapping\"\n        {\n",
    );
    for fixture in fixtures {
        if let Some(proton) = fixture.proton {
            let raw_exe = format!("\"{}\"", fixture.exe.display());
            let appid =
                contract_crc32(format!("{raw_exe}{}", fixture.name).as_bytes()) | 0x8000_0000;
            config.push_str(&format!(
                "          \"{appid}\"\n          {{\n            \"name\" \"{proton}\"\n            \"config\" \"\"\n            \"priority\" \"250\"\n          }}\n"
            ));
        }
    }
    config.push_str("        }\n      }\n    }\n  }\n}\n");
    let config_path = steam_root.join("config/config.vdf");
    fs::create_dir_all(config_path.parent().unwrap()).unwrap();
    if !config_path.exists() {
        fs::write(&config_path, config).unwrap();
    }
}
