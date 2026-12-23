mod common;

use common::{stderr, stdout, TestEnv};

#[test]
fn port_set_is_pinned_to_ocd_publish_ports() {
    // The helper must not depend on the whole ocd crate, but its port table
    // must stay identical to what ocd publishes. Read the ocd source as the
    // contract and check every constant/offset it uses.
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("repo root")
        .to_path_buf();
    let console_src = std::fs::read_to_string(root.join("crates/ocd/src/console.rs"))
        .expect("read ocd console.rs");
    let runtime_src = std::fs::read_to_string(root.join("crates/ocd/src/runtime.rs"))
        .expect("read ocd runtime.rs");
    assert!(console_src.contains("pub const FIRST_BASE_PORT: u32 = 28989;"));
    assert!(console_src.contains("pub const PORT_STEP: u32 = 100;"));
    assert!(console_src.contains("pub const MAX_CONSOLES: u32 = 8;"));
    assert!(console_src.contains("pub const MAX_CONSOLE_INDEX: u32 = MAX_CONSOLES;"));
    assert!(console_src.contains("pub const BLOCK_LOW_OFFSET: u32 = 5;"));
    assert!(console_src.contains("pub const BLOCK_HIGH_OFFSET: u32 = 21;"));
    let publish = runtime_src
        .split("fn publish_ports(")
        .nth(1)
        .expect("publish_ports function");
    let publish = publish.split("\n}\n").next().unwrap_or(publish);
    assert!(publish.contains("for offset in [-5i32, 0]"), "{publish}");
    assert!(
        publish.contains("for offset in [9i32, 10, 11, 13]"),
        "{publish}"
    );
    assert!(publish.contains("base) + 21"), "{publish}");
    assert!(publish.contains("base) + 1"), "{publish}");
    assert!(publish.contains("127.0.0.1:"), "{publish}");

    // Every console 1..=8 publishes exactly these seven ports, never base+1.
    let env = TestEnv::new();
    env.install_fake("ufw");
    env.write_state("ufw", "active\n");
    for n in 1..=8u32 {
        env.clear_control("ufw");
        let _ = std::fs::remove_file(env.log("ufw"));
        env.write_state("ufw", "active\n");
        let out = env.run_ok(&["open", &n.to_string()]);
        assert_eq!(out.status.code(), Some(0));
        let base = 28989 + 100 * (n - 1);
        let mut expected: Vec<(u16, &str)> = vec![
            ((base - 5) as u16, "tcp"),
            (base as u16, "tcp"),
            ((base + 21) as u16, "tcp"),
            ((base + 9) as u16, "udp"),
            ((base + 10) as u16, "udp"),
            ((base + 11) as u16, "udp"),
            ((base + 13) as u16, "udp"),
        ];
        expected.sort();
        let state = env.read_state("ufw");
        let mut got: Vec<(u16, String)> = Vec::new();
        for line in state.lines().skip(1) {
            let fields: Vec<&str> = line.split('\t').collect();
            assert_eq!(fields.len(), 4, "{line}");
            assert_eq!(fields[3], format!("open-console console {n}"));
            assert_eq!(fields[2], "192.168.1.0/24");
            got.push((fields[0].parse().unwrap(), fields[1].to_string()));
        }
        got.sort();
        let expected_owned: Vec<(u16, String)> =
            expected.iter().map(|(p, t)| (*p, t.to_string())).collect();
        assert_eq!(got, expected_owned, "console {n}");
        assert!(
            !got.iter().any(|(p, _)| *p == (base + 1) as u16),
            "console {n} opened its web UI port"
        );
    }
}

#[test]
fn status_never_opens_web_ui_port_for_console_one() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    env.write_state("ufw", "active\n");
    env.run_ok(&["open", "1"]);
    let state = env.read_state("ufw");
    assert!(!state.contains("28990"), "{state}");
    assert_eq!(state.matches("open-console console 1").count(), 7);
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(stdout(&out), "console\t1\nbackend\tufw\nstate\topen\n");
    assert!(stderr(&out).is_empty());
}
