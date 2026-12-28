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
    let temp = env.temp.path();
    let fake_a = FakePodman::new(&temp.join("fake-a"));
    fake_a.set("image.contract", "2");
    let fake_b = FakePodman::new(&temp.join("fake-b"));
    fake_b.set("image.rc", "1");

    let missing = temp.join("release-doctor-missing");
    let missing_text = missing.to_str().expect("utf-8 missing path");

    let version_file = temp.join("nvidia-version-550");
    fs::write(
        &version_file,
        "NVRM version: NVIDIA UNIX Open Kernel Module for x86_64  550.78  Release Build\n",
    )
    .expect("write fake driver version");
    let version_text = version_file.to_str().expect("utf-8 version path");

    let cdi_etc_b = temp.join("cdi-etc-b");
    fs::create_dir_all(&cdi_etc_b).expect("create fake cdi dir");
    fs::write(
        cdi_etc_b.join("nvidia.yaml"),
        "kind: nvidia.com/gpu\ndevices:\n  - name: all\ncontainerEdits:\n  mounts:\n    - hostPath: /fake/libcuda.so.550.78\n",
    )
    .expect("write fake cdi spec");
    let cdi_etc_b_text = cdi_etc_b.to_str().expect("utf-8 cdi path");

    let udev_b = temp.join("fake.rules");
    fs::write(&udev_b, "different rule\n").expect("write fake udev rule");
    let udev_b_text = udev_b.to_str().expect("utf-8 udev path");

    let policy_b = temp.join("fake.policy");
    fs::write(&policy_b, "<policyconfig/>\n").expect("write fake policy");
    let policy_b_text = policy_b.to_str().expect("utf-8 policy path");

    let unit_b = temp.join("ocd.service");
    fs::write(&unit_b, "[Unit]\nDescription=ocd\n").expect("write fake unit");
    let unit_b_text = unit_b.to_str().expect("utf-8 unit path");

    let uhid_b = temp.join("fake-uhid");
    fs::write(&uhid_b, "").expect("write fake uhid");
    let uhid_b_text = uhid_b.to_str().expect("utf-8 uhid path");

    fs::write(env.fake_firewall_helper.control.join("stdout"), "active\n")
        .expect("fake systemctl stdout");
    let fake_systemctl = env
        .fake_firewall_helper
        .script
        .to_str()
        .expect("utf-8 fake systemctl path");

    let dead_a = temp.join("dead-bus-a");
    let dead_b = temp.join("dead-bus-b");
    let dead_a_text = format!("unix:path={}", dead_a.display());
    let dead_b_text = format!("unix:path={}", dead_b.display());

    let run_with = |overrides: &[(&str, &str)]| {
        let mut cmd = env.command(&binary);
        cmd.arg("doctor");
        for (key, value) in overrides {
            cmd.env(key, value);
        }
        cmd.output().expect("run release doctor")
    };

    let out_a = run_with(&[
        ("OCD_PODMAN", &fake_a.script.display().to_string()),
        ("OCD_TEST_NVIDIA_VERSION_FILE", missing_text),
        ("OCD_TEST_CDI_ETC_DIR", missing_text),
        ("OCD_TEST_CDI_RUN_DIR", missing_text),
        ("OCD_TEST_UDEV_RULE_PATH", missing_text),
        ("OCD_TEST_POLKIT_POLICY_PATH", missing_text),
        ("OCD_TEST_SYSTEMD_UNIT_PATH", missing_text),
        ("OCD_TEST_SYSTEMCTL", missing_text),
        ("OCD_TEST_AVAHI_BUS_ADDRESS", &dead_a_text),
        ("OCD_UHID", missing_text),
        ("OCD_TEST_DOCTOR_TIMEOUT_MS", "150"),
    ]);
    let out_b = run_with(&[
        ("OCD_PODMAN", &fake_b.script.display().to_string()),
        ("OCD_TEST_NVIDIA_VERSION_FILE", version_text),
        ("OCD_TEST_CDI_ETC_DIR", cdi_etc_b_text),
        ("OCD_TEST_CDI_RUN_DIR", missing_text),
        ("OCD_TEST_UDEV_RULE_PATH", udev_b_text),
        ("OCD_TEST_POLKIT_POLICY_PATH", policy_b_text),
        ("OCD_TEST_SYSTEMD_UNIT_PATH", unit_b_text),
        ("OCD_TEST_SYSTEMCTL", fake_systemctl),
        ("OCD_TEST_AVAHI_BUS_ADDRESS", &dead_b_text),
        ("OCD_UHID", uhid_b_text),
    ]);

    assert_eq!(out_a.status.code(), out_b.status.code());
    assert_eq!(
        String::from_utf8_lossy(&out_a.stdout),
        String::from_utf8_lossy(&out_b.stdout),
        "release binary honored doctor path overrides"
    );
    assert_eq!(
        String::from_utf8_lossy(&out_a.stderr),
        String::from_utf8_lossy(&out_b.stderr)
    );
    for line in String::from_utf8_lossy(&out_a.stdout).lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        let expected = if fields.first() == Some(&"ok") { 3 } else { 4 };
        assert_eq!(fields.len(), expected, "bad release line: {line:?}");
    }
    assert!(
        fake_a.invocations().is_empty() && fake_b.invocations().is_empty(),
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
