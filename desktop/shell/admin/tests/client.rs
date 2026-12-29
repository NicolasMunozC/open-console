mod common;

use common::*;
use oc_admin::*;
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn fast_timeouts(request_ms: u64) -> ClientTimeouts {
    ClientTimeouts {
        request_ms,
        long_ms: request_ms.max(500),
        ws_connect_ms: 500,
        ws_keepalive_ms: 5_000,
        ws_pong_ms: 500,
        backoff_base_ms: 20,
        backoff_max_ms: 40,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn error_shape_preserves_code_message_and_status() {
    let temp = TempDir::new();
    let socket = temp.path().join("ocd.sock");
    let server = FakeAdmin::start(
        &socket,
        Arc::new(|req| match req.path.as_str() {
            "/consoles" => Reply::json(
                409,
                r#"{"error":{"code":"console_busy","message":"console 1 is busy"}}"#,
            ),
            _ => Reply::json(200, r#"{"ready":true,"rebuild_error":null}"#),
        }),
    );
    let client = AdminClient::with_timeouts(socket, fast_timeouts(500));
    let err = client
        .execute(AdminOperation::Consoles)
        .await
        .expect_err("must fail");
    assert!(matches!(
        err,
        AdminError::Api {
            status: 409,
            ref code,
            ref message
        } if code == "console_busy" && message == "console 1 is busy"
    ));
    assert_eq!(err.code(), "console_busy");
    assert_eq!(err.message(), "console 1 is busy");
    assert_eq!(err.status(), Some(409));
    let serialized = serde_json::to_value(&err).unwrap();
    assert_eq!(serialized["code"], "console_busy");
    assert_eq!(serialized["message"], "console 1 is busy");
    assert_eq!(serialized["status"], 409);
    drop(server);
}

#[tokio::test(flavor = "multi_thread")]
async fn slow_answer_times_out_within_the_bound() {
    let temp = TempDir::new();
    let socket = temp.path().join("ocd.sock");
    let server = FakeAdmin::start(
        &socket,
        Arc::new(|_| Reply::delayed_json(200, r#"{"ready":true}"#, 400)),
    );
    let client = AdminClient::with_timeouts(socket, fast_timeouts(70));
    let started = Instant::now();
    let err = client.fetch_status().await.expect_err("must time out");
    assert!(matches!(err, AdminError::Timeout { .. }), "{err:?}");
    assert!(started.elapsed() < Duration::from_millis(300));
    drop(server);
}

#[tokio::test(flavor = "multi_thread")]
async fn malformed_and_truncated_answers_are_typed_errors() {
    let cases: Vec<Vec<u8>> = vec![
        b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n{bad}".to_vec(),
        b"NOT HTTP\r\n\r\n{}".to_vec(),
        b"HTTP/1.1 200 OK\r\nContent-Length: 20\r\n\r\n{}".to_vec(),
    ];
    for raw in cases {
        let temp = TempDir::new();
        let socket = temp.path().join("ocd.sock");
        let server = FakeAdmin::start(&socket, Arc::new(move |_| Reply::raw(&raw)));
        let client = AdminClient::with_timeouts(socket, fast_timeouts(500));
        let err = client
            .execute(AdminOperation::Consoles)
            .await
            .expect_err("must fail");
        assert!(matches!(err, AdminError::Malformed { .. }), "{err:?}");
        drop(server);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn missing_daemon_is_not_running() {
    let temp = TempDir::new();
    let socket = temp.path().join("missing.sock");
    let client = AdminClient::with_timeouts(socket, fast_timeouts(500));
    let err = client.fetch_status().await.expect_err("no daemon");
    assert!(matches!(err, AdminError::NotRunning { .. }), "{err:?}");
    assert_eq!(err.code(), "daemon_stopped");
}

#[tokio::test(flavor = "multi_thread")]
async fn successful_operation_parses_json_and_empty_body_is_null() {
    let temp = TempDir::new();
    let socket = temp.path().join("ocd.sock");
    let server = FakeAdmin::start(
        &socket,
        Arc::new(|req| match req.path.as_str() {
            "/consoles/1/start" => {
                Reply::json(200, r#"{"console":1,"running":true,"warnings":[]}"#)
            }
            "/consoles/1/profile" => {
                Reply::raw(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n")
            }
            _ => Reply::json(200, "{}"),
        }),
    );
    let client = AdminClient::with_timeouts(socket, fast_timeouts(500));
    let started = client
        .execute(AdminOperation::StartConsole { console: 1 })
        .await
        .unwrap();
    assert_eq!(started["running"], json!(true));
    let released = client
        .execute(AdminOperation::ReleaseProfile { console: 1 })
        .await
        .unwrap();
    assert_eq!(released, serde_json::Value::Null);
    drop(server);
}

fn chunked_response(chunks: &[&str], trailer: Option<&str>) -> Vec<u8> {
    let mut raw = Vec::new();
    raw.extend_from_slice(
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
    );
    for chunk in chunks {
        raw.extend_from_slice(format!("{:x}\r\n{}\r\n", chunk.len(), chunk).as_bytes());
    }
    raw.extend_from_slice(b"0\r\n");
    if let Some(trailer) = trailer {
        raw.extend_from_slice(trailer.as_bytes());
    }
    raw.extend_from_slice(b"\r\n");
    raw
}

#[tokio::test(flavor = "multi_thread")]
async fn chunked_decoding_handles_success_trailers_incomplete_and_too_large() {
    for (raw, expected) in [
        (
            chunked_response(&[r#"{"consoles":[{"#, r#""index":1}]}"#], None),
            Some(serde_json::json!({"consoles": [{"index": 1}]})),
        ),
        (
            chunked_response(
                &[r#"{"consoles":["#, r#"{"index":2}]}"#],
                Some("X-Trailer: ignored\r\n"),
            ),
            Some(serde_json::json!({"consoles": [{"index": 2}]})),
        ),
        (
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\n{\"a\":".to_vec(),
            None,
        ),
    ] {
        let temp = TempDir::new();
        let socket = temp.path().join("ocd.sock");
        let server = FakeAdmin::start(&socket, Arc::new(move |_| Reply::raw(&raw)));
        let client = AdminClient::with_timeouts(socket, fast_timeouts(500));
        let result = client.execute(AdminOperation::Consoles).await;
        match expected {
            Some(value) => assert_eq!(result.unwrap(), value),
            None => {
                let err = result.expect_err("incomplete chunked body must fail");
                assert!(matches!(err, AdminError::Malformed { .. }), "{err:?}");
            }
        }
        drop(server);
    }
}

async fn pairing_error_from_body(body: String) -> AdminError {
    let temp = TempDir::new();
    let socket = temp.path().join("ocd.sock");
    let server = FakeAdmin::start(
        &socket,
        Arc::new(move |req| match (req.method.as_str(), req.path.as_str()) {
            ("POST", "/consoles/1/pairing/pin") => Reply::json(502, &body),
            _ => Reply::json(
                500,
                r#"{"error":{"code":"unexpected","message":"unexpected request"}}"#,
            ),
        }),
    );
    let client = AdminClient::with_timeouts(socket, fast_timeouts(500));
    let err = client
        .execute(AdminOperation::PairingPin {
            console: 1,
            pin: "1234".to_string(),
            name: Some("tablet".to_string()),
            request: None,
        })
        .await
        .expect_err("pairing failure must be an error");
    drop(server);
    err
}

#[tokio::test(flavor = "multi_thread")]
async fn pairing_error_carries_valid_outcome_fields_at_top_level() {
    let body = json!({
        "error": {
            "code": "pairing_duplicate_cleanup_failed",
            "message": "device tablet was paired; check ocd console devices 1"
        },
        "confirmed": true,
        "paired": {"name": "tablet", "uuid": "new-uuid", "enabled": true},
        "previously_paired": true,
        "replaced": [{"name": "old", "uuid": "old-uuid"}],
        "remaining": [],
        "unverified": [{"name": "phone", "uuid": "old-uuid", "cert": "secret-cert"}]
    })
    .to_string();
    let err = pairing_error_from_body(body).await;
    assert_eq!(err.status(), Some(502));
    assert_eq!(err.code(), "pairing_duplicate_cleanup_failed");
    assert!(err.message().contains("ocd console devices 1"));
    let value = serde_json::to_value(&err).unwrap();
    assert_eq!(value["code"], json!("pairing_duplicate_cleanup_failed"));
    assert_eq!(
        value["message"],
        json!("device tablet was paired; check ocd console devices 1")
    );
    assert_eq!(value["status"], json!(502));
    assert_eq!(value["confirmed"], json!(true));
    assert_eq!(
        value["paired"],
        json!({"name": "tablet", "uuid": "new-uuid"})
    );
    assert_eq!(value["previously_paired"], json!(true));
    assert_eq!(
        value["replaced"],
        json!([{"name": "old", "uuid": "old-uuid"}])
    );
    assert_eq!(value["remaining"], json!([]));
    assert_eq!(
        value["unverified"],
        json!([{"name": "phone", "uuid": "old-uuid"}])
    );
    let text = value.to_string();
    assert!(!text.contains("enabled"), "{text}");
    assert!(!text.contains("secret-cert"), "{text}");
    assert!(!text.contains("1234"), "{text}");
    let debug = format!("{err:?}");
    assert!(!debug.contains("1234"), "{debug}");
}

#[tokio::test(flavor = "multi_thread")]
async fn pairing_error_without_outcome_keeps_only_code_message_and_status() {
    let body = json!({
        "error": {"code": "pin_rejected", "message": "PIN was rejected"}
    })
    .to_string();
    let err = pairing_error_from_body(body).await;
    assert_eq!(err.status(), Some(502));
    assert_eq!(
        serde_json::to_value(&err).unwrap(),
        json!({"code": "pin_rejected", "message": "PIN was rejected", "status": 502})
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn malformed_outcome_fields_are_ignored_without_losing_the_error() {
    let body = json!({
        "error": {
            "code": "sunshine_state_unavailable",
            "message": "device list unreadable; check ocd console devices 1"
        },
        "confirmed": "yes",
        "paired": {"name": "tablet", "uuid": "new-uuid", "enabled": true},
        "previously_paired": 1,
        "replaced": "none",
        "remaining": [{"name": "ok", "uuid": "u-1"}, {"name": 7, "uuid": "u-2"}],
        "unverified": [{"name": "no-uuid"}]
    })
    .to_string();
    let err = pairing_error_from_body(body).await;
    assert_eq!(err.code(), "sunshine_state_unavailable");
    assert_eq!(err.status(), Some(502));
    assert!(err.message().contains("ocd console devices 1"));
    let value = serde_json::to_value(&err).unwrap();
    assert_eq!(
        value["paired"],
        json!({"name": "tablet", "uuid": "new-uuid"})
    );
    for key in [
        "confirmed",
        "previously_paired",
        "replaced",
        "remaining",
        "unverified",
    ] {
        assert!(value.get(key).is_none(), "{key} must be ignored: {value}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn too_many_outcome_devices_are_ignored_and_the_error_remains() {
    let too_many: Vec<serde_json::Value> = (0..17)
        .map(|index| json!({"name": format!("dev{index}"), "uuid": format!("uuid-{index}")}))
        .collect();
    let allowed: Vec<serde_json::Value> = (0..16)
        .map(|index| json!({"name": format!("old{index}"), "uuid": format!("old-{index}")}))
        .collect();
    let body = json!({
        "error": {
            "code": "pairing_duplicate_cleanup_failed",
            "message": "device tablet was paired"
        },
        "confirmed": true,
        "paired": {"name": "tablet", "uuid": "new-uuid"},
        "remaining": too_many,
        "unverified": allowed
    })
    .to_string();
    let err = pairing_error_from_body(body).await;
    assert_eq!(err.code(), "pairing_duplicate_cleanup_failed");
    assert_eq!(err.status(), Some(502));
    let value = serde_json::to_value(&err).unwrap();
    assert_eq!(value["confirmed"], json!(true));
    assert_eq!(
        value["paired"],
        json!({"name": "tablet", "uuid": "new-uuid"})
    );
    assert!(
        value.get("remaining").is_none(),
        "too many entries must be ignored: {value}"
    );
    assert_eq!(value["unverified"].as_array().unwrap().len(), 16);
}

#[tokio::test(flavor = "multi_thread")]
async fn huge_chunk_size_is_an_error_not_a_panic() {
    let temp = TempDir::new();
    let socket = temp.path().join("ocd.sock");
    let raw =
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n1\r\na\r\nffffffffffffffff\r\n"
            .to_vec();
    let server = FakeAdmin::start(&socket, Arc::new(move |_| Reply::raw(&raw)));
    let client = AdminClient::with_timeouts(socket, fast_timeouts(500));
    let err = client
        .execute(AdminOperation::Consoles)
        .await
        .expect_err("huge chunk size must fail");
    assert!(matches!(err, AdminError::TooLarge { .. }), "{err:?}");
    assert_eq!(err.code(), "too_large");
    drop(server);
}
