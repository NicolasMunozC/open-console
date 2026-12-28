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
        json!({"op": "unpair_device", "console": 1, "uuid": "../x"}),
        json!({"op": "games", "extra": true}),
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
