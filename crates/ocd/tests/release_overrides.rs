//! Run explicitly against a release binary:
//!   cargo build --release -p ocd
//!   cargo test -p ocd --test release_overrides -- --ignored --nocapture

use std::fs;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct ChildGuard(Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
#[ignore = "needs target/release/ocd from cargo build --release -p ocd"]
fn release_binary_ignores_test_overrides() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates")
        .parent()
        .expect("repo root")
        .to_path_buf();
    let binary = root.join("target/release/ocd");
    assert!(
        binary.is_file(),
        "missing {}; build with cargo build --release -p ocd",
        binary.display()
    );
    let temp = PathBuf::from("/tmp").join(format!("ocd-release-check-{}", std::process::id()));
    let _ = fs::remove_dir_all(&temp);
    let config = temp.join("config");
    let runtime = temp.join("runtime");
    let data = temp.join("data");
    let home = temp.join("home");
    for dir in [&config, &runtime, &data, &home] {
        fs::create_dir_all(dir).expect("create dir");
    }
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
    let socket = runtime.join("open-console/ocd.sock");
    let mut cmd = Command::new(&binary);
    cmd.arg("serve")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd.env("HOME", &home)
        .env("XDG_CONFIG_HOME", &config)
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("XDG_DATA_HOME", &data)
        .env("OCD_RECHECK_INTERVAL_MS", "9999")
        .env("OCD_READ_TIMEOUT_MS", "77")
        .env("OCD_MAX_CONNECTIONS", "1")
        .env("OCD_EVENT_QUEUE_CAPACITY", "1")
        .env("OCD_PORT_PROBE", "free")
        .env("OCD_PODMAN", "/nonexistent/ocd-test-podman");
    let child = ChildGuard(cmd.spawn().expect("spawn release serve"));
    let deadline = Instant::now() + Duration::from_secs(10);
    while !socket.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(socket.exists(), "release daemon did not create socket");
    let mut stream = UnixStream::connect(&socket).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    stream
        .write_all(b"GET /status HTTP/1.1\r\nHost: ocd\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).unwrap();
    let text = String::from_utf8_lossy(&raw);
    assert!(text.contains("\"recheck_interval_ms\":30000"), "{text}");
    assert!(!text.contains("9999"), "{text}");
    drop(child);
    let _ = fs::remove_dir_all(&temp);
}
