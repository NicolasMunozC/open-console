mod common;

use common::{log_contains, stderr, stdout, TestEnv};

const TAG1: &str = "open-console console 1";
const NET: &str = "192.168.1.0/24";
const OLD_NET: &str = "192.168.0.0/24";

fn rule(port: u16, proto: &str, net: &str, tag: &str) -> String {
    format!("{port}\t{proto}\t{net}\t{tag}\n")
}

fn all_rules(n: u32, net: &str, tag: &str) -> String {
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
        s.push_str(&rule((base as i32 + off) as u16, proto, net, tag));
    }
    s
}

fn state(lines: &str) -> String {
    format!("active\n{lines}")
}

fn parsed_rules(text: &str) -> Vec<(u16, String, String, String)> {
    text.lines()
        .skip(1)
        .filter(|line| !line.is_empty())
        .map(|line| {
            let fields: Vec<&str> = line.split('\t').collect();
            assert_eq!(fields.len(), 4, "rule line: {line:?}");
            (
                fields[0].parse().expect("port"),
                fields[1].to_string(),
                fields[2].to_string(),
                fields[3].to_string(),
            )
        })
        .collect()
}

fn sorted_rules(text: &str) -> Vec<(u16, String, String, String)> {
    let mut rules = parsed_rules(text);
    rules.sort();
    rules
}

#[test]
fn ufw_open_is_idempotent_and_compatible_with_manual_rules() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    let mut initial = all_rules(1, NET, TAG1); // reuse as a base then keep only one manual rule
    initial.clear();
    initial.push_str(&rule(28989, "tcp", NET, TAG1));
    initial.push_str(&rule(28989, "tcp", NET, "")); // user rule, no tag
    initial.push_str(&rule(29889, "tcp", NET, "open-console console 10"));
    initial.push_str(&rule(29989, "tcp", NET, "open-console console 11"));
    env.write_state("ufw", &state(&initial));

    let out = env.run_ok(&["open", "1"]);
    assert_eq!(stdout(&out), "console 1: open (ufw, added 6, removed 0)\n");
    assert!(stderr(&out).is_empty());
    let after = env.read_state("ufw");
    let rules = parsed_rules(&after);
    let tagged: Vec<_> = rules.iter().filter(|r| r.3 == TAG1).collect();
    assert_eq!(tagged.len(), 7, "{after}");
    let mut ports: Vec<(u16, String)> = tagged.iter().map(|r| (r.0, r.1.clone())).collect();
    ports.sort();
    assert_eq!(
        ports,
        vec![
            (28984, "tcp".into()),
            (28989, "tcp".into()),
            (28998, "udp".into()),
            (28999, "udp".into()),
            (29000, "udp".into()),
            (29002, "udp".into()),
            (29010, "tcp".into()),
        ]
    );
    assert!(tagged.iter().all(|r| r.2 == NET));
    assert_eq!(rules.iter().filter(|r| r.3.is_empty()).count(), 1);
    assert_eq!(
        rules
            .iter()
            .filter(|r| r.3 == "open-console console 10")
            .count(),
        1
    );
    assert_eq!(
        rules
            .iter()
            .filter(|r| r.3 == "open-console console 11")
            .count(),
        1
    );
    assert!(tagged.iter().all(|r| r.0 != 28990));

    // A second open must not duplicate anything and makes no mutating calls.
    let before_second = env.read_state("ufw");
    env.clear_log("ufw");
    let out = env.run_ok(&["open", "1"]);
    assert_eq!(stdout(&out), "console 1: open (ufw, unchanged)\n");
    assert_eq!(env.read_state("ufw"), before_second);
    let log = env.read_log("ufw");
    assert!(!log_contains(&log, "allow"), "{log}");
    assert!(!log_contains(&log, "delete"), "{log}");

    let out = env.run_ok(&["status", "1"]);
    assert_eq!(stdout(&out), "console\t1\nbackend\tufw\nstate\topen\n");
}

#[test]
fn ufw_open_replaces_rules_for_a_previous_subnet() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    env.write_state("ufw", &state(&all_rules(1, OLD_NET, TAG1)));
    let out = env.run_ok(&["open", "1"]);
    assert_eq!(stdout(&out), "console 1: open (ufw, added 7, removed 7)\n");
    let rules = parsed_rules(&env.read_state("ufw"));
    assert_eq!(rules.len(), 7);
    assert!(rules.iter().all(|r| r.2 == NET && r.3 == TAG1), "{rules:?}");
    assert!(!env.read_state("ufw").contains(OLD_NET));
}

#[test]
fn ufw_close_removes_only_exact_tagged_rules_across_subnets() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    let mut initial = all_rules(1, NET, TAG1);
    initial.push_str(&all_rules(1, OLD_NET, TAG1));
    initial.push_str(&rule(29889, "tcp", NET, "open-console console 10"));
    initial.push_str(&rule(29989, "tcp", NET, "open-console console 11"));
    initial.push_str(&rule(28989, "tcp", NET, "")); // untagged user rule
    initial.push_str(&rule(28984, "tcp", NET, "open-console console 1 extra"));
    initial.push_str(&rule(28989, "tcp", NET, "open-console console 1 extra"));
    env.write_state("ufw", &state(&initial));

    let out = env.run_ok(&["close", "1"]);
    assert_eq!(stdout(&out), "console 1: closed (ufw, removed 14)\n");
    let remaining = sorted_rules(&env.read_state("ufw"));
    assert!(!remaining.iter().any(|r| r.3 == TAG1), "{remaining:?}");
    assert!(remaining.iter().any(|r| r.3 == "open-console console 10"));
    assert!(remaining.iter().any(|r| r.3 == "open-console console 11"));
    assert!(remaining.iter().any(|r| r.3.is_empty()));
    assert_eq!(
        remaining
            .iter()
            .filter(|r| r.3 == "open-console console 1 extra")
            .count(),
        2
    );

    let out = env.run_ok(&["status", "1"]);
    assert_eq!(stdout(&out), "console\t1\nbackend\tufw\nstate\tclosed\n");
    let out = env.run_ok(&["close", "1"]);
    assert_eq!(stdout(&out), "console 1: closed (ufw, unchanged)\n");
}

#[test]
fn ufw_open_failure_rolls_back_added_rules_and_retry_converges() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    let initial = state(&rule(28989, "tcp", NET, TAG1));
    env.write_state("ufw", &initial);
    env.set_control("ufw", "fail_add\t29010\n");

    let out = env.run(&["open", "1"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("failed to open console 1"), "{err}");
    assert!(err.contains("29010"), "{err}");
    assert!(err.contains("rolled back"), "{err}");
    assert!(stdout(&out).is_empty());
    assert_eq!(env.read_state("ufw"), initial);

    env.clear_control("ufw");
    let out = env.run_ok(&["open", "1"]);
    assert_eq!(stdout(&out), "console 1: open (ufw, added 6, removed 0)\n");
    assert_eq!(parsed_rules(&env.read_state("ufw")).len(), 7);
}

#[test]
fn ufw_open_failure_after_stale_removal_restores_previous_rules() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    env.write_state("ufw", &state(&all_rules(1, OLD_NET, TAG1)));
    env.set_control("ufw", "fail_add\t29010\t192.168.1.0/24\n");
    let before = sorted_rules(&env.read_state("ufw"));
    let out = env.run(&["open", "1"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(stderr(&out).contains("rolled back"), "{}", stderr(&out));
    assert_eq!(sorted_rules(&env.read_state("ufw")), before);
}

#[test]
fn ufw_open_rollback_failure_reports_partial_exit4_and_retry_converges() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    env.write_state("ufw", "active\n");
    env.set_control("ufw", "fail_add\t29010\nfail_delete\t28989\n");

    let out = env.run(&["open", "1"]);
    assert_eq!(out.status.code(), Some(4), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("partially applied"), "{err}");
    assert!(err.contains("open-console console 1"), "{err}");
    assert!(err.contains("28989"), "{err}");
    assert!(stdout(&out).is_empty());
    let left = parsed_rules(&env.read_state("ufw"));
    assert_eq!(left.len(), 1, "{left:?}");
    assert_eq!(left[0].0, 28989);
    assert_eq!(left[0].3, TAG1);

    env.clear_control("ufw");
    let out = env.run_ok(&["open", "1"]);
    assert_eq!(stdout(&out), "console 1: open (ufw, added 6, removed 0)\n");
    assert_eq!(parsed_rules(&env.read_state("ufw")).len(), 7);
}

#[test]
fn ufw_close_partial_failure_reports_changes_exit4_and_retry_converges() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    env.write_state("ufw", &state(&all_rules(1, NET, TAG1)));
    env.set_control("ufw", "fail_delete\t28999\nfail_delete\t29000\n");

    let out = env.run(&["close", "1"]);
    assert_eq!(out.status.code(), Some(4), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("partially closed console 1"), "{err}");
    assert!(err.contains("removed 5"), "{err}");
    assert!(err.contains("28999"), "{err}");
    assert!(err.contains("29000"), "{err}");
    let left = parsed_rules(&env.read_state("ufw"));
    let mut ports: Vec<u16> = left.iter().map(|r| r.0).collect();
    ports.sort();
    assert_eq!(ports, vec![28999, 29000]);

    env.clear_control("ufw");
    let out = env.run_ok(&["close", "1"]);
    assert_eq!(stdout(&out), "console 1: closed (ufw, removed 2)\n");
    assert!(parsed_rules(&env.read_state("ufw")).is_empty());
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(stdout(&out), "console\t1\nbackend\tufw\nstate\tclosed\n");
}

#[test]
fn ufw_status_reports_closed_partial_and_open() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    // only ungated user rules => closed for console 1
    env.write_state("ufw", &state(&format!("{}\n", rule(28989, "tcp", NET, ""))));
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(stdout(&out), "console\t1\nbackend\tufw\nstate\tclosed\n");

    // subset => partial
    let mut subset = String::new();
    subset.push_str(&rule(28984, "tcp", NET, TAG1));
    subset.push_str(&rule(28989, "tcp", NET, TAG1));
    env.write_state("ufw", &state(&subset));
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(stdout(&out), "console\t1\nbackend\tufw\nstate\tpartial\n");

    // stale subnet only => partial
    env.write_state("ufw", &state(&all_rules(1, OLD_NET, TAG1)));
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(stdout(&out), "console\t1\nbackend\tufw\nstate\tpartial\n");

    // full current plus one stale => partial
    let mut with_stale = all_rules(1, NET, TAG1);
    with_stale.push_str(&rule(28984, "tcp", OLD_NET, TAG1));
    env.write_state("ufw", &state(&with_stale));
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(stdout(&out), "console\t1\nbackend\tufw\nstate\tpartial\n");

    // exact full current => open
    env.write_state("ufw", &state(&all_rules(1, NET, TAG1)));
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(stdout(&out), "console\t1\nbackend\tufw\nstate\topen\n");
}

#[test]
fn ufw_status_failure_is_reported_not_guessed() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    env.write_state("ufw", "active\n");
    env.set_control("ufw", "fail_status\n");
    let out = env.run(&["status", "1"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stdout(&out).is_empty());
    let err = stderr(&out);
    assert!(err.contains("ufw"), "{err}");
    assert!(err.contains("simulated status failure"), "{err}");
    let out = env.run(&["open", "1"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stdout(&out).is_empty());
    assert_eq!(env.read_state("ufw"), "active\n");
}
