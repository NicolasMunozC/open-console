mod common;

use common::{assert_empty_log, stderr, stdout, TestEnv};
use std::fs;

#[test]
fn version_and_help() {
    let env = TestEnv::new();
    let out = env.run(&["--version"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        stdout(&out),
        format!("oc-firewall {}\n", env!("CARGO_PKG_VERSION"))
    );
    assert!(stderr(&out).is_empty());

    for args in [&["help"][..], &["--help"][..], &["-h"][..], &[][..]] {
        let out = env.run(args);
        assert_eq!(out.status.code(), Some(0), "args {args:?}");
        let text = stdout(&out);
        assert!(text.starts_with("usage: oc-firewall <command>\n"), "{text}");
        assert!(text.contains("open <n> [<n>...]"), "{text}");
        assert!(text.contains("close <n> [<n>...]"), "{text}");
        assert!(text.contains("status <n>"), "{text}");
        assert!(stderr(&out).is_empty());
    }
}

#[test]
fn invalid_invocations_exit_2_and_change_nothing() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    let initial = "active\n28989\ttcp\t192.168.1.0/24\tuser rule\n";
    env.write_state("ufw", initial);

    let cases: &[&[&str]] = &[
        &["bogus"],
        &["open"],
        &["close"],
        &["status"],
        &["open", "1", "extra-bad"],
        &["close", "1", "9"],
        &["status", "1", "2"],
        &["status", "1", "--json"],
        &["open", "0"],
        &["open", "9"],
        &["close", "10"],
        &["status", "11"],
        &["open", "+1"],
        &["open", "-1"],
        &["open", "01"],
        &["open", "1.0"],
        &["open", "0x1"],
        &["open", "abc"],
        &["open", "/tmp/1"],
        &["open", "1", "--port", "28990"],
        &["open", "28989"],
        &["open", "1,2"],
        &["open", " 1"],
        &["open", "1 "],
        &["--version", "extra"],
        &["help", "extra"],
    ];
    for args in cases {
        let out = env.run(args);
        assert_eq!(
            out.status.code(),
            Some(2),
            "args {args:?}\nstdout: {}\nstderr: {}",
            stdout(&out),
            stderr(&out)
        );
        assert!(stdout(&out).is_empty(), "args {args:?}: {}", stdout(&out));
        let err = stderr(&out);
        assert!(err.starts_with("oc-firewall: "), "args {args:?}: {err}");
        assert!(err.contains("usage: oc-firewall"), "args {args:?}: {err}");
        assert_eq!(
            env.read_state("ufw"),
            initial,
            "args {args:?} changed state"
        );
        assert!(!env.lock_path().exists(), "args {args:?} created lock");
        assert_empty_log(&env, "ufw");
        assert_empty_log(&env, "firewalld");
        assert_empty_log(&env, "nft");
        assert_empty_log(&env, "iptables");
    }
}

#[test]
fn status_without_root_exits_6_so_ocd_prompts_only_for_root() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    env.write_state("ufw", "active\n");
    let mut cmd = env.command(&["status", "1"]);
    cmd.env_remove("OCF_TEST_ALLOW_NONROOT");
    let out = cmd.output().expect("run helper");
    assert_eq!(out.status.code(), Some(6), "{}", stderr(&out));
    assert!(stdout(&out).is_empty());
    let err = stderr(&out);
    assert!(err.contains("status requires root"), "{err}");
    assert!(err.contains("pkexec"), "{err}");
    assert_empty_log(&env, "ufw");
    assert!(!env.lock_path().exists());
}

#[test]
fn open_and_close_require_root_without_debug_override() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    env.write_state("ufw", "active\n");
    for args in [&["open", "1"][..], &["close", "1"][..]] {
        let mut cmd = env.command(args);
        cmd.env_remove("OCF_TEST_ALLOW_NONROOT");
        let out = cmd.output().expect("run helper");
        assert_eq!(out.status.code(), Some(1), "args {args:?}");
        let err = stderr(&out);
        assert!(err.contains("requires root"), "{err}");
        assert!(err.contains("pkexec"), "{err}");
        assert!(stdout(&out).is_empty());
        assert_eq!(env.read_state("ufw"), "active\n");
        assert!(!env.lock_path().exists());
        assert_empty_log(&env, "ufw");
    }
}

#[test]
fn subnet_is_required_and_public_or_wide_subnets_are_refused() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    env.write_state("ufw", "active\n");

    let out = env.run_with(&["open", "1"], &[("OCF_TEST_SUBNETS", "")]);
    assert_eq!(out.status.code(), Some(1));
    let err = stderr(&out);
    assert!(err.contains("no private LAN IPv4 subnet found"), "{err}");
    assert_empty_log(&env, "ufw");

    let out = env.run_with(&["status", "1"], &[("OCF_TEST_SUBNETS", "203.0.113.0/24")]);
    assert_eq!(out.status.code(), Some(1));
    let err = stderr(&out);
    assert!(err.contains("not a private LAN subnet"), "{err}");
    assert_empty_log(&env, "ufw");

    for bad in [
        "100.64.0.0/16",
        "169.254.1.0/24",
        "127.0.0.0/24",
        "8.8.8.0/24",
    ] {
        let out = env.run_with(&["open", "1"], &[("OCF_TEST_SUBNETS", bad)]);
        assert_eq!(out.status.code(), Some(1), "{bad}");
        let err = stderr(&out);
        assert!(err.contains("not a private LAN subnet"), "{bad}: {err}");
    }

    let out = env.run_with(&["open", "1"], &[("OCF_TEST_SUBNETS", "10.0.0.0/8")]);
    assert_eq!(out.status.code(), Some(1));
    let err = stderr(&out);
    assert!(err.contains("too broad") && err.contains("/16"), "{err}");

    let out = env.run_with(&["open", "1"], &[("OCF_TEST_SUBNETS", "192.168.1.1/31")]);
    assert_eq!(out.status.code(), Some(1));
    let err = stderr(&out);
    assert!(err.contains("too narrow"), "{err}");

    let out = env.run_with(&["open", "1"], &[("OCF_TEST_SUBNETS", "not-a-subnet")]);
    assert_eq!(out.status.code(), Some(1));
    let err = stderr(&out);
    assert!(err.contains("invalid LAN subnet"), "{err}");
    assert_empty_log(&env, "ufw");
}

#[test]
fn multiple_console_numbers_are_deduplicated_and_ordered() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    env.write_state("ufw", "active\n");
    let out = env.run_ok(&["open", "2", "1", "2"]);
    let text = stdout(&out);
    assert_eq!(
        text,
        "console 2: open (ufw, added 7, removed 0)\nconsole 1: open (ufw, added 7, removed 0)\n"
    );
    let state = env.read_state("ufw");
    assert!(state.contains("28989\ttcp\t192.168.1.0/24\topen-console console 1"));
    assert!(state.contains("29089\ttcp\t192.168.1.0/24\topen-console console 2"));
}

#[test]
fn works_with_closed_stdin_stdout_stderr() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    env.write_state("ufw", "active\n");
    let bin = std::path::Path::new(env!("CARGO_BIN_EXE_oc-firewall"));
    let mut envs: Vec<(String, String)> = vec![
        ("PATH".into(), "/usr/bin:/bin".into()),
        ("OCF_TEST_ALLOW_NONROOT".into(), "1".into()),
        ("OCF_TEST_SUBNETS".into(), "192.168.1.0/24".into()),
        (
            "OCF_TEST_LOCK_FILE".into(),
            env.lock_path().display().to_string(),
        ),
        ("OCF_TEST_UFW".into(), env.fake("ufw").display().to_string()),
        (
            "OCF_TEST_FIREWALLD".into(),
            env.fake("firewalld").display().to_string(),
        ),
        ("OCF_TEST_NFT".into(), env.fake("nft").display().to_string()),
        (
            "OCF_TEST_IPTABLES".into(),
            env.fake("iptables").display().to_string(),
        ),
    ];
    let refs: Vec<(&str, &str)> = envs
        .iter_mut()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let code = common::works_with_closed_stdio(bin, &["open", "1"], &refs);
    assert_eq!(code, 0);
    let state = env.read_state("ufw");
    assert_eq!(
        state.matches("open-console console 1").count(),
        7,
        "{state}"
    );

    // status with closed stdio also exits cleanly without panicking on writes
    let code = common::works_with_closed_stdio(bin, &["status", "1"], &refs);
    assert_eq!(code, 0);
    assert!(fs::metadata(env.lock_path()).is_ok());
}
