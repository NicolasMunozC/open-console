mod common;

use common::*;
use oc_admin::*;
use serde_json::json;
use std::path::Path;
use std::sync::{Arc, Mutex};

fn fast_timeouts() -> ClientTimeouts {
    ClientTimeouts {
        request_ms: 500,
        long_ms: 500,
        ws_connect_ms: 500,
        ws_keepalive_ms: 5_000,
        ws_pong_ms: 500,
        backoff_base_ms: 20,
        backoff_max_ms: 40,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn admin_operations_use_the_admin_socket_http_and_an_allow_list() {
    let temp = TempDir::new();
    let socket = temp.path().join("ocd.sock");
    let recorded = Arc::new(Mutex::new(Vec::<HttpRequest>::new()));
    let rec = recorded.clone();
    let server = FakeAdmin::start(
        &socket,
        Arc::new(move |req| {
            rec.lock().unwrap().push(req.clone());
            match req.path.as_str() {
                "/status" => Reply::json(200, r#"{"ready":true,"rebuild_error":null}"#),
                "/consoles" => Reply::json(200, r#"{"consoles":[]}"#),
                _ => Reply::json(200, r#"{"ok":true}"#),
            }
        }),
    );
    let client = AdminClient::with_timeouts(socket, fast_timeouts());

    let status = client.fetch_status().await.expect("status");
    assert!(status.ready);
    assert_eq!(status.rebuild_error, None);

    let ops = [
        json!({"op": "consoles"}),
        json!({"op": "start_console", "console": 2}),
        json!({"op": "pick_profile", "console": 1, "profile": "a"}),
        json!({"op": "add_console", "name": "Sala"}),
        json!({"op": "remove_game", "id": "my-game"}),
        json!({"op": "pairing_pin", "console": 3, "pin": "1234", "request": "0123456789abcdef0123456789abcdef"}),
        json!({"op": "import_saves", "profile": "a", "source": "steam", "id": "332310", "replace": true}),
    ];
    for op in &ops {
        let operation = parse_operation(op).unwrap_or_else(|err| panic!("{op}: {err}"));
        client.execute(operation).await.expect("execute");
    }

    let reqs = recorded.lock().unwrap().clone();
    assert_eq!(reqs[0].method, "GET");
    assert_eq!(reqs[0].path, "/status");
    assert_eq!(reqs[1].method, "GET");
    assert_eq!(reqs[1].path, "/consoles");

    assert_eq!(reqs[2].method, "POST");
    assert_eq!(reqs[2].path, "/consoles/2/start");

    assert_eq!(reqs[3].method, "POST");
    assert_eq!(reqs[3].path, "/consoles/1/profile");
    let body: serde_json::Value = serde_json::from_str(&reqs[3].body).unwrap();
    assert_eq!(body["profile"], "a");

    assert_eq!(reqs[4].method, "POST");
    assert_eq!(reqs[4].path, "/config/consoles");
    let body: serde_json::Value = serde_json::from_str(&reqs[4].body).unwrap();
    assert_eq!(body["name"], "Sala");

    assert_eq!(reqs[5].method, "DELETE");
    assert_eq!(reqs[5].path, "/config/games/my-game");

    assert_eq!(reqs[6].method, "POST");
    assert_eq!(reqs[6].path, "/consoles/3/pairing/pin");
    let body: serde_json::Value = serde_json::from_str(&reqs[6].body).unwrap();
    assert_eq!(body["pin"], "1234");
    assert_eq!(body["request"], "0123456789abcdef0123456789abcdef");

    assert_eq!(reqs[7].method, "POST");
    assert_eq!(reqs[7].path, "/profiles/a/import-saves");
    let body: serde_json::Value = serde_json::from_str(&reqs[7].body).unwrap();
    assert_eq!(body["source"], "steam");
    assert_eq!(body["id"], "332310");
    assert_eq!(body["replace"], true);

    drop(server);
}

#[test]
fn unknown_or_malformed_operations_are_refused_without_a_path_or_method() {
    let bad = [
        json!({"op": "exec", "path": "/status"}),
        json!({"op": "status", "path": "/status"}),
        json!({"op": "status", "method": "DELETE"}),
        json!({"op": "start_console", "console": 0}),
        json!({"op": "start_console"}),
        json!({"op": "profile_saves", "profile": "../x"}),
        json!({"op": "remove_game", "id": "a/b"}),
        json!({"op": "pairing_pin", "console": 1, "pin": "12"}),
        json!({"op": "pairing_pin", "console": 1, "pin": "1234", "request": "short"}),
        json!({"op": "pairing_pin", "console": 1, "pin": "1234", "replace": true}),
        json!({"op": "pairing_pin", "console": 1, "pin": "1234", "replace": false}),
        json!({"op": "unpair_device", "console": 1, "uuid": "../x"}),
        json!({"op": "games", "extra": true}),
        json!({"op": "rescan_games", "path": "/games/rescan"}),
        json!({"op": "confirm_game", "id": "a", "name": "A", "dir": "/x", "exe": "a.exe", "from": "../bad"}),
        json!({"op": "confirm_game", "id": "a", "name": "A", "dir": "/x", "exe": "a.exe", "unknown": true}),
        json!({"op": "test_game", "console": 0, "id": "a", "profile": "p"}),
        json!({"op": "test_game", "console": 1, "id": "a", "profile": "Mi Perfil"}),
        json!({"op": "test_game", "console": 1, "id": "a"}),
        json!({"op": "test_game_result", "id": "a"}),
        json!({"op": "test_game_result", "id": "a", "worked": "yes"}),
        json!({"op": "test_game_result", "id": "a", "worked": true, "reason": "black screen"}),
        json!({"op": "test_game_result", "id": "a", "worked": false, "reason": ""}),
        json!({"op": "test_game_result", "id": "a", "worked": false, "reason": "bad\nreason"}),
        json!({"op": "add_profile", "id": "p", "name": "P", "home": ""}),
        json!("status"),
        json!({}),
    ];
    for value in bad {
        let err = parse_operation(&value).expect_err(&format!("{value} must be refused"));
        assert!(
            matches!(err, AdminError::InvalidOperation { .. }),
            "{value}: {err:?}"
        );
        assert_eq!(err.code(), "invalid_operation");
    }
}

#[test]
fn pin_never_appears_in_parse_errors() {
    let pin = "4821";
    let cases = [
        (json!({"op": "pairing_pin", "console": 9, "pin": pin}), pin),
        (
            json!({"op": "pairing_pin", "console": 1, "pin": "48219"}),
            "48219",
        ),
        (
            json!({"op": "pairing_pin", "console": 1, "pin": pin, "name": 9}),
            pin,
        ),
        (
            json!({"op": "pairing_pin", "console": 1, "pin": pin, "request": "zz"}),
            pin,
        ),
        (
            json!({"op": "pairing_pin", "console": 1, "pin": pin, "extra": true}),
            pin,
        ),
    ];
    for (value, secret) in cases {
        let err = parse_operation(&value).expect_err(&format!("{value} must be refused"));
        for rendered in [format!("{err}"), format!("{err:?}"), format!("{err:#?}")] {
            assert!(
                !rendered.contains(secret),
                "PIN leaked in parse error for {value}: {rendered}"
            );
        }
    }
}

#[test]
fn admin_socket_path_uses_xdg_runtime_layout_never_tcp_or_slot() {
    let path = admin_socket_path(Path::new("/run/user/1000"));
    assert_eq!(
        path,
        std::path::PathBuf::from("/run/user/1000/open-console/ocd.sock")
    );
    let text = path.to_string_lossy();
    assert!(!text.contains("consoles/"));
    assert!(!text.contains("tcp"));
}

#[test]
fn pin_never_appears_in_debug_output() {
    let pin = "9137";
    let request = "0123456789abcdef0123456789abcdef";
    let operation = parse_operation(&json!({
        "op": "pairing_pin",
        "console": 2,
        "pin": pin,
        "name": "deck",
        "request": request
    }))
    .unwrap();
    for rendered in [
        format!("{operation:?}"),
        format!("{operation:#?}"),
        format!("{:?}", vec![&operation]),
        format!("{:?}", Some(&operation)),
    ] {
        assert!(!rendered.contains(pin), "PIN leaked in {rendered}");
    }

    let spec = operation.spec();
    for rendered in [
        format!("{spec:?}"),
        format!("{spec:#?}"),
        format!("{:?}", vec![&spec]),
        format!("{:?}", Some(&spec)),
    ] {
        assert!(
            !rendered.contains(pin),
            "PIN leaked in spec debug: {rendered}"
        );
    }
    assert!(format!("{operation:?}").contains("PairingPin"));
    assert_eq!(
        spec.body
            .as_ref()
            .unwrap()
            .get("pin")
            .and_then(|v| v.as_str()),
        Some(pin),
        "the real request body still carries the PIN"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn every_allow_listed_operation_matches_the_documented_route_and_body() {
    let temp = TempDir::new();
    let socket = temp.path().join("ocd.sock");
    let recorded = Arc::new(Mutex::new(Vec::<HttpRequest>::new()));
    let rec = recorded.clone();
    let server = FakeAdmin::start(
        &socket,
        Arc::new(move |req| {
            rec.lock().unwrap().push(req.clone());
            Reply::json(200, r#"{"ok":true}"#)
        }),
    );
    let client = AdminClient::with_timeouts(socket, fast_timeouts());

    let cases: Vec<(serde_json::Value, &str, &str, Option<serde_json::Value>)> = vec![
        (json!({"op":"status"}), "GET", "/status", None),
        (json!({"op":"profiles"}), "GET", "/profiles", None),
        (
            json!({"op":"profile_saves","profile":"a"}),
            "GET",
            "/profiles/a/saves",
            None,
        ),
        (
            json!({"op":"import_saves","profile":"a","source":"steam","id":"332310","replace":true}),
            "POST",
            "/profiles/a/import-saves",
            Some(json!({"source":"steam","id":"332310","replace":true})),
        ),
        (
            json!({"op":"import_saves","profile":"a","source":"local","id":"my-game","from":"/home/example/pc-prefix"}),
            "POST",
            "/profiles/a/import-saves",
            Some(
                json!({"source":"local","id":"my-game","replace":false,"from":"/home/example/pc-prefix"}),
            ),
        ),
        (json!({"op":"consoles"}), "GET", "/consoles", None),
        (
            json!({"op":"start_console","console":2}),
            "POST",
            "/consoles/2/start",
            None,
        ),
        (
            json!({"op":"stop_console","console":2}),
            "POST",
            "/consoles/2/stop",
            None,
        ),
        (
            json!({"op":"recheck_console","console":2}),
            "POST",
            "/consoles/2/recheck",
            None,
        ),
        (
            json!({"op":"pick_profile","console":1,"profile":"a"}),
            "POST",
            "/consoles/1/profile",
            Some(json!({"profile":"a"})),
        ),
        (
            json!({"op":"release_profile","console":1}),
            "DELETE",
            "/consoles/1/profile",
            None,
        ),
        (
            json!({"op":"launch_game","console":1,"source":"steam","id":"332310"}),
            "POST",
            "/consoles/1/launch",
            Some(json!({"source":"steam","id":"332310"})),
        ),
        (
            json!({"op":"close_game","console":1}),
            "POST",
            "/consoles/1/close-game",
            None,
        ),
        (
            json!({"op":"pairing_requests","console":3}),
            "GET",
            "/consoles/3/pairing/requests",
            None,
        ),
        (
            json!({
                "op":"pairing_pin",
                "console":3,
                "pin":"1234",
                "name":"deck",
                "request":"0123456789abcdef0123456789abcdef"
            }),
            "POST",
            "/consoles/3/pairing/pin",
            Some(json!({
                "pin":"1234",
                "name":"deck",
                "request":"0123456789abcdef0123456789abcdef"
            })),
        ),
        (
            json!({"op":"pairing_pin","console":3,"pin":"1234"}),
            "POST",
            "/consoles/3/pairing/pin",
            Some(json!({"pin":"1234"})),
        ),
        (
            json!({"op":"devices","console":3}),
            "GET",
            "/consoles/3/devices",
            None,
        ),
        (
            json!({"op":"unpair_device","console":3,"uuid":"device-1"}),
            "DELETE",
            "/consoles/3/devices/device-1",
            None,
        ),
        (
            json!({"op":"unpair_all","console":3}),
            "DELETE",
            "/consoles/3/devices",
            None,
        ),
        (json!({"op":"games"}), "GET", "/games", None),
        (json!({"op":"rescan_games"}), "POST", "/games/rescan", None),
        (
            json!({"op":"game_detail","source":"steam","id":"332310"}),
            "GET",
            "/games/steam/332310",
            None,
        ),
        (
            json!({"op":"reload_config"}),
            "POST",
            "/config/reload",
            None,
        ),
        (
            json!({"op":"add_profile","id":"c","name":"Profile C","home":"/home/example/profiles/c"}),
            "POST",
            "/config/profiles",
            Some(json!({"id":"c","name":"Profile C","home":"/home/example/profiles/c"})),
        ),
        (
            json!({"op":"add_console","name":"Extra"}),
            "POST",
            "/config/consoles",
            Some(json!({"name":"Extra"})),
        ),
        (
            json!({"op":"add_console"}),
            "POST",
            "/config/consoles",
            Some(json!({"name":null})),
        ),
        (
            json!({"op":"remove_console","console":2}),
            "DELETE",
            "/config/consoles/2",
            None,
        ),
        (
            json!({
                "op":"add_game",
                "id":"graveyard-keeper",
                "name":"Graveyard Keeper",
                "dir":"/home/example/Juegos/Graveyard Keeper v1.4",
                "exe":"Graveyard Keeper.exe",
                "args":["--windowed"],
                "proton":"GE-Proton11-14",
                "no_conhost":true
            }),
            "POST",
            "/config/games",
            Some(json!({
                "id":"graveyard-keeper",
                "name":"Graveyard Keeper",
                "dir":"/home/example/Juegos/Graveyard Keeper v1.4",
                "exe":"Graveyard Keeper.exe",
                "args":["--windowed"],
                "proton":"GE-Proton11-14",
                "no_conhost":true
            })),
        ),
        (
            json!({
                "op":"confirm_game",
                "id":"detected-game",
                "name":"Detected Game",
                "dir":"/home/example/Juegos/Detected Game",
                "exe":"Detected Game.exe",
                "args":["-f","D:\\roms\\game.iso"],
                "proton":"GE-Proton11-14",
                "no_conhost":false,
                "from":"detected-game"
            }),
            "POST",
            "/config/games/confirm",
            Some(json!({
                "id":"detected-game",
                "name":"Detected Game",
                "dir":"/home/example/Juegos/Detected Game",
                "exe":"Detected Game.exe",
                "args":["-f","D:\\roms\\game.iso"],
                "proton":"GE-Proton11-14",
                "no_conhost":false,
                "from":"detected-game"
            })),
        ),
        (
            json!({
                "op":"confirm_game",
                "id":"detected-game",
                "name":"Detected Game",
                "dir":"/home/example/Juegos/Detected Game",
                "exe":"Detected Game.exe"
            }),
            "POST",
            "/config/games/confirm",
            Some(json!({
                "id":"detected-game",
                "name":"Detected Game",
                "dir":"/home/example/Juegos/Detected Game",
                "exe":"Detected Game.exe"
            })),
        ),
        (
            json!({"op":"remove_game","id":"my-game"}),
            "DELETE",
            "/config/games/my-game",
            None,
        ),
        (
            json!({"op":"test_game","console":2,"id":"detected-game","profile":"a"}),
            "POST",
            "/consoles/2/games/detected-game/test",
            Some(json!({"profile":"a"})),
        ),
        (
            json!({"op":"test_game_result","id":"detected-game","worked":true}),
            "POST",
            "/games/local/detected-game/test-result",
            Some(json!({"worked":true})),
        ),
        (
            json!({"op":"test_game_result","id":"detected-game","worked":false,"reason":"black screen"}),
            "POST",
            "/games/local/detected-game/test-result",
            Some(json!({"worked":false,"reason":"black screen"})),
        ),
    ];

    for (index, (op, method, path, body)) in cases.iter().enumerate() {
        let operation = parse_operation(op).unwrap_or_else(|err| panic!("{op}: {err}"));
        client
            .execute(operation)
            .await
            .unwrap_or_else(|err| panic!("{op}: {err}"));
        let req = recorded.lock().unwrap()[index].clone();
        assert_eq!(req.method, *method, "{op}: method");
        assert_eq!(req.path, *path, "{op}: path");
        match body {
            None => assert!(req.body.is_empty(), "{op}: unexpected body {:?}", req.body),
            Some(expected) => {
                let actual: serde_json::Value =
                    serde_json::from_str(&req.body).unwrap_or_else(|err| panic!("{op}: {err}"));
                assert_eq!(&actual, expected, "{op}: body");
            }
        }
    }
    assert_eq!(recorded.lock().unwrap().len(), cases.len());
    drop(server);
}

#[test]
fn launch_and_recheck_wait_at_least_as_long_as_the_daemon_bounds() {
    assert!(ClientTimeouts::default().long_ms >= 115_000);
    assert_eq!(
        parse_operation(&json!({"op":"launch_game","console":1,"source":"steam","id":"332310"}))
            .unwrap()
            .spec()
            .timeout,
        TimeoutClass::Long
    );
    assert_eq!(
        parse_operation(&json!({"op":"recheck_console","console":1}))
            .unwrap()
            .spec()
            .timeout,
        TimeoutClass::Long
    );
    assert_eq!(
        parse_operation(&json!({"op":"test_game","console":1,"id":"my-game","profile":"a"}))
            .unwrap()
            .spec()
            .timeout,
        TimeoutClass::Long
    );
    assert_eq!(
        parse_operation(&json!({"op":"rescan_games"}))
            .unwrap()
            .spec()
            .timeout,
        TimeoutClass::Long
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn add_profile_home_is_optional_and_omitted_when_absent() {
    let temp = TempDir::new();
    let socket = temp.path().join("ocd.sock");
    let recorded = Arc::new(Mutex::new(Vec::<HttpRequest>::new()));
    let rec = recorded.clone();
    let server = FakeAdmin::start(
        &socket,
        Arc::new(move |req| {
            rec.lock().unwrap().push(req.clone());
            Reply::json(200, r#"{"profile":{"id":"a","name":"A"}}"#)
        }),
    );
    let client = AdminClient::with_timeouts(socket, fast_timeouts());

    let absent = parse_operation(&json!({"op":"add_profile","id":"a","name":"A"})).unwrap();
    client.execute(absent).await.expect("absent home");
    let explicit = parse_operation(
        &json!({"op":"add_profile","id":"b","name":"B","home":"/home/example/profiles/b"}),
    )
    .unwrap();
    client.execute(explicit).await.expect("explicit home");
    let null_home =
        parse_operation(&json!({"op":"add_profile","id":"c","name":"C","home":null})).unwrap();
    client.execute(null_home).await.expect("null home");

    let reqs = recorded.lock().unwrap().clone();
    assert_eq!(reqs.len(), 3);
    for req in &reqs {
        assert_eq!(req.method, "POST");
        assert_eq!(req.path, "/config/profiles");
    }
    let first: serde_json::Value = serde_json::from_str(&reqs[0].body).unwrap();
    assert_eq!(first, json!({"id":"a","name":"A"}));
    assert!(first.get("home").is_none());
    let second: serde_json::Value = serde_json::from_str(&reqs[1].body).unwrap();
    assert_eq!(
        second,
        json!({"id":"b","name":"B","home":"/home/example/profiles/b"})
    );
    let third: serde_json::Value = serde_json::from_str(&reqs[2].body).unwrap();
    assert_eq!(third, json!({"id":"c","name":"C"}));
    assert!(third.get("home").is_none());

    let empty = parse_operation(&json!({"op":"add_profile","id":"d","name":"D","home":""}))
        .expect_err("empty home must be refused");
    assert_eq!(empty.code(), "invalid_operation");

    drop(server);
}

#[tokio::test(flavor = "multi_thread")]
async fn import_saves_is_not_cut_short_while_the_daemon_is_still_working() {
    let temp = TempDir::new();
    let socket = temp.path().join("ocd.sock");
    let server = FakeAdmin::start(
        &socket,
        Arc::new(|_| Reply::delayed_json(200, r#"{"profile":"a"}"#, 250)),
    );
    let client = AdminClient::with_timeouts(
        socket,
        ClientTimeouts {
            request_ms: 80,
            long_ms: 80,
            ws_connect_ms: 500,
            ws_keepalive_ms: 5_000,
            ws_pong_ms: 500,
            backoff_base_ms: 20,
            backoff_max_ms: 40,
        },
    );
    let imported = client
        .execute(AdminOperation::ImportSaves {
            profile: "a".to_string(),
            source: "steam".to_string(),
            id: "332310".to_string(),
            replace: false,
            from: None,
        })
        .await
        .expect("import must wait for the daemon instead of using the long timeout");
    assert_eq!(imported["profile"], json!("a"));
    drop(server);
}

#[tokio::test(flavor = "multi_thread")]
async fn oversized_request_body_is_refused_before_sending_with_daemons_code() {
    let temp = TempDir::new();
    let socket = temp.path().join("ocd.sock");
    let recorded = Arc::new(Mutex::new(Vec::<HttpRequest>::new()));
    let rec = recorded.clone();
    let server = FakeAdmin::start(
        &socket,
        Arc::new(move |req| {
            rec.lock().unwrap().push(req.clone());
            Reply::json(200, r#"{"profile":{"id":"a"}}"#)
        }),
    );
    let client = AdminClient::with_timeouts(socket.clone(), fast_timeouts());
    let operation = AdminOperation::AddProfile {
        id: "a".to_string(),
        name: "x".repeat(70_000),
        home: Some("/home/example/profiles/a".to_string()),
    };
    let err = client
        .execute(operation)
        .await
        .expect_err("oversized body must be refused");
    assert!(matches!(
        &err,
        AdminError::Api {
            status: 413,
            ref code,
            ref message
        } if code == "body_too_large" && message == "request body exceeds 65536 bytes"
    ));
    assert_eq!(err.status(), Some(413));
    assert_eq!(err.code(), "body_too_large");
    assert!(recorded.lock().unwrap().is_empty());
    assert!(socket.exists());
    drop(server);
}

#[test]
fn profile_id_operations_use_profile_validation_and_truthful_messages() {
    let rule = "must be 1-32 characters of a-z, 0-9, '-' or '_', starting with a letter or digit";
    let cases = [
        json!({"op": "add_profile", "id": "Mi Perfil", "name": "Mi", "home": "/tmp/x"}),
        json!({"op": "add_profile", "id": "../x", "name": "Mal", "home": "/tmp/x"}),
        json!({"op": "profile_saves", "profile": "Mi Perfil"}),
        json!({"op": "import_saves", "profile": "Mi Perfil", "source": "steam", "id": "332310"}),
        json!({"op": "pick_profile", "console": 1, "profile": "Mi Perfil"}),
    ];
    for op in cases {
        let err = parse_operation(&op).expect_err(&format!("{op} must be refused"));
        assert_eq!(err.code(), "invalid_operation", "{op}");
        let rendered = format!("{err}");
        assert!(
            rendered.starts_with("invalid profile id "),
            "{op}: {rendered}"
        );
        assert!(rendered.contains(rule), "{op}: {rendered}");
        assert!(!rendered.contains("game id"), "{op}: {rendered}");
    }

    let valid = [
        json!({"op": "add_profile", "id": "c", "name": "Profile C", "home": "/home/example/profiles/c"}),
        json!({"op": "add_profile", "id": "a-1_b", "name": "Amigos", "home": "/home/example/profiles/a"}),
    ];
    for op in valid {
        parse_operation(&op).unwrap_or_else(|err| panic!("{op}: {err}"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn confirm_game_edit_flag_is_validated_and_sent_only_when_true() {
    let edited = parse_operation(&json!({
        "op": "confirm_game",
        "id": "my-game",
        "name": "My Game",
        "dir": "/home/example/Juegos/My Game",
        "exe": "My.exe",
        "args": [],
        "proton": null,
        "no_conhost": true,
        "edit": true
    }))
    .expect("edit is an allowed boolean field");
    let spec = edited.spec();
    assert_eq!(spec.method, "POST");
    assert_eq!(spec.path, "/config/games/confirm");
    let body = spec.body.expect("confirm has a body");
    assert_eq!(body["edit"], json!(true));
    assert_eq!(body["no_conhost"], json!(true));

    let plain = parse_operation(&json!({
        "op": "confirm_game",
        "id": "my-game",
        "name": "My Game",
        "dir": "/home/example/Juegos/My Game",
        "exe": "My.exe"
    }))
    .expect("confirm without edit still works");
    let body = plain.spec().body.expect("confirm has a body");
    assert!(body.get("edit").is_none(), "edit is only sent for edits");

    for bad in [
        json!({
            "op": "confirm_game",
            "id": "my-game",
            "name": "My Game",
            "dir": "/home/example/Juegos/My Game",
            "exe": "My.exe",
            "edit": "yes"
        }),
        json!({
            "op": "confirm_game",
            "id": "my-game",
            "name": "My Game",
            "dir": "/home/example/Juegos/My Game",
            "exe": "My.exe",
            "edit": 1
        }),
    ] {
        let err = parse_operation(&bad).expect_err("edit must be a boolean");
        assert_eq!(err.code(), "invalid_operation", "{bad}");
    }
}

#[test]
fn game_fields_absent_stay_absent_and_empty_proton_is_explicit() {
    let confirm_missing = parse_operation(&json!({
        "op": "confirm_game",
        "id": "g1",
        "name": "G",
        "dir": "/g/x",
        "exe": "a.exe",
        "edit": true,
        "from": "s-1"
    }))
    .expect("confirm without optional fields");
    let body = confirm_missing.spec().body.expect("confirm body");
    assert_eq!(body["id"], json!("g1"));
    assert_eq!(body["edit"], json!(true));
    assert_eq!(body["from"], json!("s-1"));
    assert!(body.get("args").is_none(), "absent args must stay absent");
    assert!(
        body.get("no_conhost").is_none(),
        "absent no_conhost must stay absent"
    );
    assert!(body.get("proton").is_none());

    let confirm_explicit = parse_operation(&json!({
        "op": "confirm_game",
        "id": "g1",
        "name": "G",
        "dir": "/g/x",
        "exe": "a.exe",
        "edit": true,
        "args": ["a b", "", "line 1\nline 2"],
        "proton": "",
        "no_conhost": false
    }))
    .expect("confirm with explicit empty proton and args");
    let body = confirm_explicit.spec().body.expect("confirm body");
    assert_eq!(body["args"], json!(["a b", "", "line 1\nline 2"]));
    assert_eq!(body["proton"], json!(""));
    assert_eq!(body["no_conhost"], json!(false));

    let add_empty_proton = parse_operation(&json!({
        "op": "add_game",
        "id": "g2",
        "name": "G2",
        "dir": "/g/y",
        "exe": "b.exe",
        "proton": ""
    }))
    .expect("add_game with explicit empty proton");
    let body = add_empty_proton.spec().body.expect("add_game body");
    assert_eq!(body["proton"], json!(""));
    assert!(body.get("args").is_none());
    assert!(body.get("no_conhost").is_none());

    let confirm_absent = parse_operation(&json!({
        "op": "confirm_game",
        "id": "g1",
        "name": "G",
        "dir": "/g/x",
        "exe": "a.exe"
    }))
    .expect("confirm without optional fields");
    let body = confirm_absent.spec().body.expect("confirm body");
    assert!(body.get("args").is_none());
    assert!(body.get("no_conhost").is_none());
    assert!(body.get("proton").is_none());
}
