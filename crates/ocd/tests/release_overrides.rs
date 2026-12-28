//! Run explicitly against a release binary:
//!   cargo build --release -p ocd
//!   cargo test -p ocd --test release_overrides -- --ignored --nocapture

mod common;

use common::{FakePodman, TestEnv};
use std::fs;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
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
    let env = TestEnv::new();
    let socket = env.admin_socket();
    let mut cmd = env.command(&binary);
    cmd.arg("serve")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd.env("OCD_RECHECK_INTERVAL_MS", "9999")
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
}

#[test]
#[ignore = "needs target/release/ocd from cargo build --release -p ocd"]
fn release_binary_ignores_firewall_overrides() {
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
    // The shared TestEnv points OCD_PKEXEC/OCD_FIREWALL_HELPER at fake scripts
    // that record argv. Release builds must ignore them; to guarantee this
    // never runs the real helper or pkexec, only assert when the real helper is
    // not installed on this machine.
    if Path::new("/usr/lib/open-console/oc-firewall").exists() {
        eprintln!(
            "skipping release firewall override check: /usr/lib/open-console/oc-firewall is installed"
        );
        return;
    }
    let env = TestEnv::new();
    fs::create_dir_all(env.config_dir()).expect("create config dir");
    fs::write(
        env.config_path(),
        "[[consoles]]\nindex = 1\nname = \"Open Console 1\"\nport = 28989\n",
    )
    .expect("write config");
    let mut cmd = env.command(&binary);
    cmd.args(["console", "firewall", "1", "open"]);
    let out = cmd.output().expect("run release ocd");
    assert_eq!(out.status.code(), Some(1));
    assert!(
        out.stdout.is_empty(),
        "stdout: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("firewall helper is not installed"),
        "release binary honored OCD_FIREWALL_HELPER: {err}"
    );
    assert!(err.contains("retry: ocd console firewall 1 open"), "{err}");
    assert!(
        env.fake_pkexec.invocations().is_empty(),
        "release binary honored OCD_PKEXEC"
    );
    assert!(
        env.fake_firewall_helper.invocations().is_empty(),
        "release binary honored OCD_FIREWALL_HELPER"
    );
}

#[test]
#[ignore = "needs target/release/ocd from cargo build --release -p ocd"]
fn release_binary_ignores_doctor_overrides() {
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
    let env = TestEnv::new();
    let fake = FakePodman::new(env.temp.path());
    let missing = env.temp.path().join("release-doctor-missing");
    let missing_text = missing.to_str().expect("utf-8 missing path");
    let mut cmd = env.command(&binary);
    cmd.args(["doctor"])
        .env("OCD_PODMAN", &fake.script)
        .env("OCD_TEST_SYSTEMCTL", &env.fake_firewall_helper.script)
        .env("OCD_TEST_NVIDIA_VERSION_FILE", missing_text)
        .env("OCD_TEST_CDI_ETC_DIR", missing_text)
        .env("OCD_TEST_CDI_RUN_DIR", missing_text)
        .env("OCD_TEST_UDEV_RULE_PATH", missing_text)
        .env("OCD_TEST_POLKIT_POLICY_PATH", missing_text)
        .env("OCD_TEST_SYSTEMD_UNIT_PATH", missing_text)
        .env("OCD_TEST_AVAHI_BUS_ADDRESS", env.dead_bus_address());
    let out = cmd.output().expect("run release doctor");
    assert!(
        out.status.code().is_some(),
        "release doctor did not exit normally"
    );
    assert!(
        fake.invocations().is_empty(),
        "release binary honored OCD_PODMAN"
    );
    assert!(
        env.fake_pkexec.invocations().is_empty(),
        "release binary honored OCD_PKEXEC"
    );
    assert!(
        env.fake_firewall_helper.invocations().is_empty(),
        "release binary honored OCD_TEST_SYSTEMCTL or OCD_FIREWALL_HELPER"
    );
}
