mod common;

use common::{stderr, stdout, TestEnv};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

#[test]
#[ignore = "needs target/release/oc-firewall from cargo build --release -p oc-firewall"]
fn release_binary_ignores_test_overrides() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates")
        .parent()
        .expect("repo root")
        .to_path_buf();
    let binary = root.join("target/release/oc-firewall");
    assert!(
        binary.is_file(),
        "missing {}; build with cargo build --release -p oc-firewall",
        binary.display()
    );
    let env = TestEnv::new();
    env.install_fake("ufw");
    // Any of these overrides would make a debug build proceed as root and call
    // the fake ufw; the release binary must ignore all of them and refuse to
    // run open as a non-root user before touching the host firewall.
    let mut cmd = std::process::Command::new(&binary);
    cmd.env_clear();
    cmd.env("PATH", "/usr/bin:/bin");
    cmd.env("OCF_TEST_ALLOW_NONROOT", "1");
    cmd.env("OCF_TEST_SUBNETS", "192.168.1.0/24");
    cmd.env("OCF_TEST_LOCK_FILE", env.lock_path());
    cmd.env("OCF_TEST_UFW", env.fake("ufw"));
    cmd.env("OCF_TEST_FIREWALLD", env.fake("firewalld"));
    cmd.env("OCF_TEST_NFT", env.fake("nft"));
    cmd.env("OCF_TEST_IPTABLES", env.fake("iptables"));
    cmd.args(["open", "1"]);
    let out = cmd.output().expect("run release binary");
    assert_eq!(out.status.code(), Some(1), "stdout: {}", stdout(&out));
    let err = stderr(&out);
    assert!(err.contains("requires root"), "{err}");
    assert!(stderr(&out).contains("pkexec"), "{err}");
    assert!(stdout(&out).is_empty());
    assert!(!env.lock_path().exists(), "release created test lock");
    assert!(!env.state("ufw").exists(), "release called test ufw");
    let metadata = fs::metadata(&binary).expect("binary metadata");
    assert!(metadata.permissions().mode() & 0o111 != 0);
}
