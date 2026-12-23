mod common;

use common::{log_contains, stderr, stdout, TestEnv};

const NET: &str = "192.168.1.0/24";
const OLD_NET: &str = "192.168.0.0/24";

fn rich(net: &str, port: u16, proto: &str) -> String {
    format!(
        "rule family=\"ipv4\" source address=\"{net}\" port port=\"{port}\" protocol=\"{proto}\" accept"
    )
}

fn all_rich(n: u32, net: &str) -> Vec<(u16, String, String)> {
    let base = 28989 + 100 * (n - 1);
    [
        (-5i32, "tcp"),
        (0, "tcp"),
        (21, "tcp"),
        (9, "udp"),
        (10, "udp"),
        (11, "udp"),
        (13, "udp"),
    ]
    .into_iter()
    .map(|(off, proto)| {
        let port = (base as i32 + off) as u16;
        (port, proto.to_string(), rich(net, port, proto))
    })
    .collect()
}

fn base_state(rules: &[(&str, &str, String)]) -> String {
    let mut s = String::from("active\ndefault\tpublic\nzones\tpublic\n");
    for (zone, perm, rule) in rules {
        s.push_str(&format!("rule\t{zone}\t{perm}\t{rule}\n"));
    }
    s
}

fn rules_in(state: &str) -> Vec<(String, String, String)> {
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
    let manual = rich(NET, 28989, "tcp");
    let user = rich(NET, 30000, "tcp");
    env.write_state(
        "firewalld",
        &base_state(&[
            ("public", "runtime", manual.clone()),
            ("public", "permanent", manual.clone()),
            ("public", "runtime", user.clone()),
            ("public", "permanent", user.clone()),
        ]),
    );

    let out = env.run_ok(&["open", "1"]);
    assert_eq!(
        stdout(&out),
        "console 1: open (firewalld, added 6, removed 0)\n",
        "stderr: {}",
        stderr(&out)
    );
    let state = env.read_state("firewalld");
    let rules = rules_in(&state);
    let console_rules: Vec<_> = rules
        .iter()
        .filter(|(_, _, r)| r.contains("28989") || r.contains("28984") || r.contains("290"))
        .collect();
    assert!(!console_rules.is_empty());
    for (port, proto, rule) in all_rich(1, NET) {
        let count = rules
            .iter()
            .filter(|(z, _, r)| z == "public" && r == &rule)
            .count();
        assert_eq!(count, 2, "port {port}/{proto}: {state}");
    }
    assert_eq!(
        rules.iter().filter(|(_, _, r)| r == &user).count(),
        2,
        "{state}"
    );

    let before = env.read_state("firewalld");
    env.clear_log("firewalld");
    let out = env.run_ok(&["open", "1"]);
    assert_eq!(stdout(&out), "console 1: open (firewalld, unchanged)\n");
    assert_eq!(env.read_state("firewalld"), before);
    let log = env.read_log("firewalld");
    assert!(!log_contains(&log, "add-rich-rule"), "{log}");
    assert!(!log_contains(&log, "remove-rich-rule"), "{log}");

    let out = env.run_ok(&["status", "1"]);
    assert_eq!(
        stdout(&out),
        "console\t1\nbackend\tfirewalld\nstate\topen\n"
    );
}

#[test]
fn firewalld_open_replaces_previous_subnet_and_close_only_removes_console_rules() {
    let env = TestEnv::new();
    env.install_fake("firewalld");
    let mut initial: Vec<(&str, &str, String)> = Vec::new();
    for (_, _, rule) in all_rich(1, OLD_NET) {
        initial.push(("public", "runtime", rule.clone()));
        initial.push(("public", "permanent", rule));
    }
    // Console 10 neighbour rules must survive close of console 1.
    let (_, _, neighbor_rule) = all_rich(10, OLD_NET).remove(0);
    initial.push(("public", "runtime", neighbor_rule.clone()));
    initial.push(("public", "permanent", neighbor_rule.clone()));
    // User rich rule on a console-1 port but not our canonical accept shape.
    let user_reject = format!(
        "rule family=\"ipv4\" source address=\"{NET}\" port port=\"28989\" protocol=\"tcp\" reject"
    );
    initial.push(("public", "runtime", user_reject.clone()));
    // Canonical-looking but public source must not be treated as ours.
    let public_rule = rich("203.0.113.0/24", 28984, "tcp");
    initial.push(("public", "permanent", public_rule.clone()));
    env.write_state("firewalld", &base_state(&initial));

    let out = env.run_ok(&["open", "1"]);
    assert_eq!(
        stdout(&out),
        "console 1: open (firewalld, added 7, removed 7)\n"
    );
    let state = env.read_state("firewalld");
    let rules = rules_in(&state);
    assert!(!rules
        .iter()
        .any(|(_, _, r)| *r == rich(OLD_NET, 28984, "tcp")));
    for (_, _, rule) in all_rich(1, NET) {
        assert_eq!(
            rules
                .iter()
                .filter(|(z, _, r)| z == "public" && r == &rule)
                .count(),
            2,
            "{state}"
        );
    }
    assert!(rules.iter().any(|(_, _, r)| r == &neighbor_rule));
    assert!(rules.iter().any(|(_, _, r)| r == &user_reject));
    assert!(rules.iter().any(|(_, _, r)| r == &public_rule));

    let out = env.run_ok(&["close", "1"]);
    assert_eq!(stdout(&out), "console 1: closed (firewalld, removed 7)\n");
    let state = env.read_state("firewalld");
    let rules = rules_in(&state);
    for (_, _, rule) in all_rich(1, NET) {
        assert!(
            !rules.iter().any(|(_, _, r)| r == &rule),
            "{rule} survived\n{state}"
        );
    }
    assert!(rules.iter().any(|(_, _, r)| r == &neighbor_rule));
    assert!(rules.iter().any(|(_, _, r)| r == &user_reject));
    assert!(rules.iter().any(|(_, _, r)| r == &public_rule));
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(
        stdout(&out),
        "console\t1\nbackend\tfirewalld\nstate\tclosed\n"
    );
}

#[test]
fn firewalld_open_partial_failure_rolls_back_both_modes_and_retry_converges() {
    let env = TestEnv::new();
    env.install_fake("firewalld");
    let initial = base_state(&[]);
    env.write_state("firewalld", &initial);
    env.set_control("firewalld", "fail_add\t29010\truntime\n");

    let out = env.run(&["open", "1"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("failed to open console 1"), "{err}");
    assert!(err.contains("29010"), "{err}");
    assert!(err.contains("rolled back"), "{err}");
    assert!(rules_in(&env.read_state("firewalld")).is_empty());

    env.clear_control("firewalld");
    let out = env.run_ok(&["open", "1"]);
    assert_eq!(
        stdout(&out),
        "console 1: open (firewalld, added 7, removed 0)\n"
    );
    assert_eq!(rules_in(&env.read_state("firewalld")).len(), 14);
}

#[test]
fn firewalld_open_rollback_failure_reports_partial_exit4_and_retry_converges() {
    let env = TestEnv::new();
    env.install_fake("firewalld");
    env.write_state("firewalld", &base_state(&[]));
    env.set_control(
        "firewalld",
        "fail_add\t29010\truntime\nfail_remove\t28989\truntime\n",
    );
    let out = env.run(&["open", "1"]);
    assert_eq!(out.status.code(), Some(4), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("partially applied"), "{err}");
    assert!(err.contains("28989"), "{err}");
    let rules = rules_in(&env.read_state("firewalld"));
    assert!(rules
        .iter()
        .any(|(_, perm, r)| perm == "runtime" && r.contains("port=\"28989\"")));

    env.clear_control("firewalld");
    let out = env.run_ok(&["open", "1"]);
    assert!(
        stdout(&out).starts_with("console 1: open (firewalld, added "),
        "{}",
        stdout(&out)
    );
    assert_eq!(rules_in(&env.read_state("firewalld")).len(), 14);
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
    let mut initial: Vec<(&str, &str, String)> = Vec::new();
    for (_, _, rule) in all_rich(1, NET) {
        initial.push(("public", "runtime", rule.clone()));
        initial.push(("public", "permanent", rule));
    }
    env.write_state("firewalld", &base_state(&initial));
    env.set_control("firewalld", "fail_remove\t28999\tboth\n");

    let out = env.run(&["close", "1"]);
    assert_eq!(out.status.code(), Some(4), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("partially closed console 1"), "{err}");
    assert!(err.contains("removed 6"), "{err}");
    assert!(err.contains("28999"), "{err}");
    let rules = rules_in(&env.read_state("firewalld"));
    assert_eq!(rules.len(), 2, "{rules:?}");
    assert!(rules.iter().all(|(_, _, r)| r.contains("port=\"28999\"")));

    env.clear_control("firewalld");
    let out = env.run_ok(&["close", "1"]);
    assert_eq!(stdout(&out), "console 1: closed (firewalld, removed 1)\n");
    assert!(rules_in(&env.read_state("firewalld")).is_empty());
}

#[test]
fn firewalld_status_detects_partial_runtime_or_permanent_and_stale_rules() {
    let env = TestEnv::new();
    env.install_fake("firewalld");
    env.write_state("firewalld", &base_state(&[]));
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(
        stdout(&out),
        "console\t1\nbackend\tfirewalld\nstate\tclosed\n"
    );

    // Runtime only => partial.
    let mut runtime_only: Vec<(&str, &str, String)> = Vec::new();
    for (_, _, rule) in all_rich(1, NET) {
        runtime_only.push(("public", "runtime", rule));
    }
    env.write_state("firewalld", &base_state(&runtime_only));
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(
        stdout(&out),
        "console\t1\nbackend\tfirewalld\nstate\tpartial\n"
    );

    // One permanent rule missing => partial.
    let mut one_missing: Vec<(&str, &str, String)> = Vec::new();
    for (i, (_, _, rule)) in all_rich(1, NET).into_iter().enumerate() {
        one_missing.push(("public", "runtime", rule.clone()));
        if i != 0 {
            one_missing.push(("public", "permanent", rule));
        }
    }
    env.write_state("firewalld", &base_state(&one_missing));
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(
        stdout(&out),
        "console\t1\nbackend\tfirewalld\nstate\tpartial\n"
    );

    // Extra stale subnet rule => partial.
    let mut stale: Vec<(&str, &str, String)> = Vec::new();
    for (_, _, rule) in all_rich(1, NET) {
        stale.push(("public", "runtime", rule.clone()));
        stale.push(("public", "permanent", rule));
    }
    let old = rich(OLD_NET, 28984, "tcp");
    stale.push(("public", "runtime", old.clone()));
    stale.push(("public", "permanent", old));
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
