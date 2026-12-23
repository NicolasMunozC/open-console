use std::path::PathBuf;
use std::process::Command;

#[test]
#[ignore = "needs rootless Podman, network for build, and localhost/open-console:dev"]
fn real_ufw_and_firewalld_in_rootless_container() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("repo root")
        .to_path_buf();
    let script = root.join("crates/oc-firewall/tests/container/run.sh");
    let status = Command::new(&script)
        .env("OCF_TEST_BIN", env!("CARGO_BIN_EXE_oc-firewall"))
        .status()
        .expect("run container firewall test script");
    assert!(
        status.success(),
        "container firewall test failed with {status}; script {}",
        script.display()
    );
}
