mod common;

use common::{log_contains, stderr, stdout, TestEnv};

const NET: &str = "192.168.1.0/24";
const OLD_NET: &str = "192.168.0.0/24";
const TAG1: &str = "open-console console 1";

fn rich(net: &str, port: u16, proto: &str, action: &str) -> String {
    format!(
        "rule family=\"ipv4\" source address=\"{net}\" port port=\"{port}\" protocol=\"{proto}\" {action}"
    )
}

fn direct_line(mode: &str, net: &str, port: u16, proto: &str, tag: &str) -> String {
    format!(
        "direct\t{mode}\tipv4\tfilter\tINPUT\t0\t-s\t{net}\t-p\t{proto}\t--dport\t{port}\t-m\tcomment\t--comment\t{tag}\t-j\tACCEPT\n"
    )
}

fn all_direct(n: u32, net: &str, tag: &str) -> String {
    let base = 28989 + 100 * (n - 1);
    let mut s = String::new();
    for (off, proto) in [
        (-5i32, "tcp"),
        (0, "tcp"),
        (21, "tcp"),
        (9, "udp"),
        (10, "udp"),
        (11, "udp"),
        (13, "udp"),
    ] {
        let port = (base as i32 + off) as u16;
        for mode in ["runtime", "permanent"] {
            s.push_str(&direct_line(mode, net, port, proto, tag));
        }
    }
    s
}

fn base_state(extra: &str) -> String {
    format!("active\ndefault\tpublic\nzones\tpublic\n{extra}")
}

fn direct_rules(state: &str) -> Vec<Vec<String>> {
    state
        .lines()
        .filter_map(|line| {
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.first() == Some(&"direct") && parts.len() > 2 {
                Some(parts[1..].iter().map(|p| p.to_string()).collect())
            } else {
                None
            }
        })
        .collect()
}

fn has_direct(state: &str, mode: &str, net: &str, port: u16, proto: &str, tag: &str) -> bool {
    let mut tokens: Vec<String> = vec!["ipv4".into(), "filter".into(), "INPUT".into(), "0".into()];
    tokens.extend([
        "-s".into(),
        net.into(),
        "-p".into(),
        proto.into(),
        "--dport".into(),
        port.to_string(),
        "-m".into(),
        "comment".into(),
        "--comment".into(),
        tag.into(),
        "-j".into(),
        "ACCEPT".into(),
    ]);
    direct_rules(state).iter().any(|parts| {
        parts.len() == tokens.len() + 1 && parts[0] == mode && parts[1..] == tokens[..]
    })
}

fn rich_rules(state: &str) -> Vec<(String, String, String)> {
    state
        .lines()
        .filter_map(|line| {
            let parts: Vec<&str> = line.splitn(4, '\t').collect();
            if parts.len() == 4 && parts[0] == "rule" {
                Some((
                    parts[1].to_string(),
                    parts[2].to_string(),
                    parts[3].to_string(),
                ))
            } else {
                None
            }
        })
        .collect()
}

#[test]
fn firewalld_open_is_idempotent_and_preserves_user_rules() {
    let env = TestEnv::new();
    env.install_fake("firewalld");
    let mut initial = String::new();
    for mode in ["runtime", "permanent"] {
        initial.push_str(&direct_line(mode, NET, 30000, "tcp", "user rule"));
    }
    initial.push_str(&format!(
        "rule\tpublic\truntime\t{}\n",
        rich(NET, 30000, "tcp", "accept")
    ));
    initial.push_str(&format!(
        "rule\tpublic\tpermanent\t{}\n",
        rich(OLD_NET, 28984, "tcp", "accept")
    ));
    initial.push_str(&direct_line("runtime", NET, 28989, "tcp", TAG1));
    initial.push_str(&direct_line("permanent", NET, 28989, "tcp", TAG1));
    env.write_state("firewalld", &base_state(&initial));

    let out = env.run_ok(&["open", "1"]);
    assert_eq!(
        stdout(&out),
        "console 1: open (firewalld, added 6, removed 0)\n",
        "stderr: {}",
        stderr(&out)
    );
    let state = env.read_state("firewalld");
    for (port, proto) in [
        (28984u16, "tcp"),
        (28989, "tcp"),
        (29010, "tcp"),
        (28998, "udp"),
        (28999, "udp"),
        (29000, "udp"),
        (29002, "udp"),
    ] {
        for mode in ["runtime", "permanent"] {
            assert!(
                has_direct(&state, mode, NET, port, proto, TAG1),
                "{port}/{proto} {mode}\n{state}"
            );
        }
    }
    assert!(has_direct(
        &state,
        "runtime",
        NET,
        30000,
        "tcp",
        "user rule"
    ));
    assert_eq!(rich_rules(&state).len(), 2, "{state}");

    let before = env.read_state("firewalld");
    env.clear_log("firewalld");
    let out = env.run_ok(&["open", "1"]);
    assert_eq!(stdout(&out), "console 1: open (firewalld, unchanged)\n");
    assert_eq!(env.read_state("firewalld"), before);
    let log = env.read_log("firewalld");
    assert!(!log_contains(&log, "--add-rule"), "{log}");
    assert!(!log_contains(&log, "--remove-rule"), "{log}");

    let out = env.run_ok(&["status", "1"]);
    assert_eq!(
        stdout(&out),
        "console\t1\nbackend\tfirewalld\nstate\topen\n"
    );
}

#[test]
fn firewalld_open_replaces_previous_subnet_and_close_only_removes_our_tag() {
    let env = TestEnv::new();
    env.install_fake("firewalld");
    let mut initial = all_direct(1, OLD_NET, TAG1);
    initial.push_str(&all_direct(10, OLD_NET, "open-console console 10"));
    initial.push_str(&direct_line("runtime", NET, 28984, "tcp", "other tag"));
    // User rich rule for another subnet on a console-1 port must survive untouched.
    initial.push_str(&format!(
        "rule\tpublic\truntime\t{}\n",
        rich("192.168.70.0/24", 28984, "tcp", "accept")
    ));
    initial.push_str(&format!(
        "rule\tpublic\tpermanent\t{}\n",
        rich("192.168.70.0/24", 28984, "tcp", "accept")
    ));
    env.write_state("firewalld", &base_state(&initial));

    let out = env.run_ok(&["open", "1"]);
    assert_eq!(
        stdout(&out),
        "console 1: open (firewalld, added 7, removed 7)\n"
    );
    let state = env.read_state("firewalld");
    assert!(!state.contains(OLD_NET) || state.contains("open-console console 10"));
    for mode in ["runtime", "permanent"] {
        assert!(
            !has_direct(&state, mode, OLD_NET, 28984, "tcp", TAG1),
            "{state}"
        );
        assert!(has_direct(&state, mode, NET, 28984, "tcp", TAG1), "{state}");
        assert!(has_direct(
            &state,
            mode,
            OLD_NET,
            29889,
            "tcp",
            "open-console console 10"
        ));
    }
    assert_eq!(rich_rules(&state).len(), 2, "{state}");
    assert!(rich_rules(&state)
        .iter()
        .any(|(_, _, r)| r == &rich("192.168.70.0/24", 28984, "tcp", "accept")));

    let out = env.run_ok(&["close", "1"]);
    assert_eq!(stdout(&out), "console 1: closed (firewalld, removed 7)\n");
    let state = env.read_state("firewalld");
    for (port, proto) in [
        (28984u16, "tcp"),
        (28989, "tcp"),
        (29010, "tcp"),
        (28998, "udp"),
        (28999, "udp"),
        (29000, "udp"),
        (29002, "udp"),
    ] {
        for mode in ["runtime", "permanent"] {
            assert!(!has_direct(&state, mode, NET, port, proto, TAG1), "{state}");
        }
    }
    assert!(has_direct(
        &state,
        "runtime",
        OLD_NET,
        29889,
        "tcp",
        "open-console console 10"
    ));
    assert!(has_direct(
        &state,
        "permanent",
        OLD_NET,
        29889,
        "tcp",
        "open-console console 10"
    ));
    assert!(has_direct(
        &state,
        "runtime",
        NET,
        28984,
        "tcp",
        "other tag"
    ));
    assert_eq!(rich_rules(&state).len(), 2, "{state}");
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(
        stdout(&out),
        "console\t1\nbackend\tfirewalld\nstate\tclosed\n"
    );
}

#[test]
fn firewalld_drop_or_reject_rich_rule_blocks_status_and_open() {
    for action in ["drop", "reject"] {
        let env = TestEnv::new();
        env.install_fake("firewalld");
        let initial = format!(
            "rule\tpublic\tpermanent\t{}\n",
            rich(NET, 28984, "tcp", action)
        );
        env.write_state("firewalld", &base_state(&initial));
        let out = env.run_ok(&["status", "1"]);
        assert_eq!(
            stdout(&out),
            "console\t1\nbackend\tfirewalld\nstate\tblocked\n"
        );
        let before = env.read_state("firewalld");
        let out = env.run(&["open", "1"]);
        assert_eq!(out.status.code(), Some(5), "{}", stderr(&out));
        let err = stderr(&out);
        assert!(err.contains("conflict with a user rule"), "{err}");
        assert!(err.contains(action), "{err}");
        assert!(err.contains("28984"), "{err}");
        assert_eq!(env.read_state("firewalld"), before);
        assert!(!env.read_log("firewalld").contains("--add-rule"));
    }
}

#[test]
fn firewalld_open_partial_failure_rolls_back_both_modes_and_retry_converges() {
    let env = TestEnv::new();
    env.install_fake("firewalld");
    env.write_state("firewalld", &base_state(""));
    env.set_control("firewalld", "fail_add\t29010\truntime\n");

    let out = env.run(&["open", "1"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("failed to open console 1"), "{err}");
    assert!(err.contains("29010"), "{err}");
    assert!(err.contains("rolled back"), "{err}");
    assert!(direct_rules(&env.read_state("firewalld")).is_empty());

    env.clear_control("firewalld");
    let out = env.run_ok(&["open", "1"]);
    assert_eq!(
        stdout(&out),
        "console 1: open (firewalld, added 7, removed 0)\n"
    );
    assert_eq!(direct_rules(&env.read_state("firewalld")).len(), 14);
}

#[test]
fn firewalld_open_rollback_failure_reports_partial_exit4_and_retry_converges() {
    let env = TestEnv::new();
    env.install_fake("firewalld");
    env.write_state("firewalld", &base_state(""));
    env.set_control(
        "firewalld",
        "fail_add\t29010\truntime\nfail_remove\t28989\truntime\n",
    );
    let out = env.run(&["open", "1"]);
    assert_eq!(out.status.code(), Some(4), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("partially applied"), "{err}");
    assert!(err.contains("28989"), "{err}");
    let state = env.read_state("firewalld");
    assert!(
        has_direct(&state, "runtime", NET, 28989, "tcp", TAG1),
        "{state}"
    );

    env.clear_control("firewalld");
    let out = env.run_ok(&["open", "1"]);
    assert!(
        stdout(&out).starts_with("console 1: open (firewalld, added "),
        "{}",
        stdout(&out)
    );
    assert_eq!(direct_rules(&env.read_state("firewalld")).len(), 14);
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(
        stdout(&out),
        "console\t1\nbackend\tfirewalld\nstate\topen\n"
    );
}

#[test]
fn firewalld_close_partial_failure_reports_changes_exit4_and_retry_converges() {
    let env = TestEnv::new();
    env.install_fake("firewalld");
    env.write_state("firewalld", &base_state(&all_direct(1, NET, TAG1)));
    env.set_control("firewalld", "fail_remove\t28999\tboth\n");

    let out = env.run(&["close", "1"]);
    assert_eq!(out.status.code(), Some(4), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("partially closed console 1"), "{err}");
    assert!(err.contains("removed 6"), "{err}");
    assert!(err.contains("28999"), "{err}");
    let state = env.read_state("firewalld");
    assert!(has_direct(&state, "runtime", NET, 28999, "udp", TAG1));
    assert!(has_direct(&state, "permanent", NET, 28999, "udp", TAG1));

    env.clear_control("firewalld");
    let out = env.run_ok(&["close", "1"]);
    assert_eq!(stdout(&out), "console 1: closed (firewalld, removed 1)\n");
    assert!(direct_rules(&env.read_state("firewalld")).is_empty());
}

#[test]
fn firewalld_status_detects_partial_runtime_or_permanent_and_stale_rules() {
    let env = TestEnv::new();
    env.install_fake("firewalld");
    env.write_state("firewalld", &base_state(""));
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(
        stdout(&out),
        "console\t1\nbackend\tfirewalld\nstate\tclosed\n"
    );

    let mut runtime_only = String::new();
    for (off, proto) in [
        (-5i32, "tcp"),
        (0, "tcp"),
        (21, "tcp"),
        (9, "udp"),
        (10, "udp"),
        (11, "udp"),
        (13, "udp"),
    ] {
        runtime_only.push_str(&direct_line(
            "runtime",
            NET,
            (28989 + off) as u16,
            proto,
            TAG1,
        ));
    }
    env.write_state("firewalld", &base_state(&runtime_only));
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(
        stdout(&out),
        "console\t1\nbackend\tfirewalld\nstate\tpartial\n"
    );

    let mut missing_one = all_direct(1, NET, TAG1);
    missing_one = missing_one
        .lines()
        .filter(|line| !line.contains("--dport\t28984"))
        .collect::<Vec<_>>()
        .join("\n");
    env.write_state("firewalld", &base_state(&(missing_one + "\n")));
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(
        stdout(&out),
        "console\t1\nbackend\tfirewalld\nstate\tpartial\n"
    );

    let mut stale = all_direct(1, NET, TAG1);
    stale.push_str(&direct_line("runtime", OLD_NET, 28984, "tcp", TAG1));
    env.write_state("firewalld", &base_state(&stale));
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(
        stdout(&out),
        "console\t1\nbackend\tfirewalld\nstate\tpartial\n"
    );

    let out = env.run_ok(&["open", "1"]);
    assert_eq!(
        stdout(&out),
        "console 1: open (firewalld, added 0, removed 1)\n"
    );
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(
        stdout(&out),
        "console\t1\nbackend\tfirewalld\nstate\topen\n"
    );
}

#[test]
fn firewalld_close_works_without_lan() {
    let env = TestEnv::new();
    env.install_fake("firewalld");
    env.write_state("firewalld", &base_state(&all_direct(1, NET, TAG1)));
    let out = env.run_with(&["close", "1"], &[("OCF_TEST_SUBNETS", "")]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(stdout(&out), "console 1: closed (firewalld, removed 7)\n");
    assert!(direct_rules(&env.read_state("firewalld")).is_empty());
}

#[test]
fn firewalld_stopped_close_reports_honest_nonzero_without_changing_state() {
    let env = TestEnv::new();
    env.install_fake("firewalld");
    let initial = "inactive\ndefault\tpublic\nzones\tpublic\n";
    env.write_state("firewalld", initial);
    let out = env.run(&["close", "1"]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    assert!(stdout(&out).is_empty());
    let err = stderr(&out);
    assert!(
        err.contains("firewalld is installed but not running"),
        "{err}"
    );
    assert!(err.contains("not removed or verified"), "{err}");
    assert_eq!(env.read_state("firewalld"), initial);
    let log = env.read_log("firewalld");
    assert!(log.lines().all(|line| line == "--state"), "{log}");
}

#[test]
fn firewalld_active_close_also_removes_stored_ufw_tagged_rules() {
    let ufw_rules = {
        let base = 28989u16;
        let mut s = String::new();
        for (off, proto) in [
            (-5i32, "tcp"),
            (0, "tcp"),
            (21, "tcp"),
            (9, "udp"),
            (10, "udp"),
            (11, "udp"),
            (13, "udp"),
        ] {
            s.push_str(&format!(
                "{}\t{}\t{}\t{}\n",
                (base as i32 + off) as u16,
                proto,
                NET,
                TAG1
            ));
        }
        s
    };
    let env = TestEnv::new();
    env.install_fake("firewalld");
    env.install_fake("ufw");
    env.write_state("firewalld", &base_state(&all_direct(1, NET, TAG1)));
    env.write_state("ufw", &format!("inactive\n{ufw_rules}"));
    let out = env.run_ok(&["close", "1"]);
    assert_eq!(stdout(&out), "console 1: closed (firewalld, removed 7)\n");
    assert!(stderr(&out).is_empty());
    assert_eq!(env.read_state("ufw"), "inactive\n");
    let state = env.read_state("firewalld");
    assert!(!state.contains(TAG1), "{state}");
}
