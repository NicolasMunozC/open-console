mod common;

use common::{log_contains, stderr, stdout, TestEnv};
use std::os::unix::process::CommandExt;

const TAG1: &str = "open-console console 1";
const NET: &str = "192.168.1.0/24";
const OLD_NET: &str = "192.168.0.0/24";

fn rule(port: u16, proto: &str, net: &str, tag: &str) -> String {
    format!("{port}\t{proto}\t{net}\t{tag}\n")
}

fn action_rule(
    port: u16,
    proto: &str,
    source: &str,
    tag: &str,
    action: &str,
    iface: &str,
) -> String {
    format!("{port}\t{proto}\t{source}\t{tag}\t{action}\t{iface}\n")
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
        .filter(|line| line.split('\t').count() == 4)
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

fn assert_no_numeric_delete(log: &str) {
    for line in log.lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        if fields.len() >= 3 && fields[0] == "--force" && fields[1] == "delete" {
            assert!(fields[2] == "allow", "delete by rule number used: {line}");
        }
    }
}

#[test]
fn ufw_open_is_idempotent_and_compatible_with_manual_rules() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    let initial = format!(
        "{}{}{}{}",
        rule(28989, "tcp", NET, TAG1),
        rule(30000, "tcp", NET, ""),
        rule(29889, "tcp", NET, "open-console console 10"),
        rule(29989, "tcp", NET, "open-console console 11"),
    );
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
    assert!(rules.iter().any(|r| r.0 == 30000 && r.3.is_empty()));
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
fn ufw_manual_seven_rules_are_ours_and_left_unchanged() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    env.write_state("ufw", &state(&all_rules(1, NET, TAG1)));
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(stdout(&out), "console\t1\nbackend\tufw\nstate\topen\n");
    let out = env.run_ok(&["open", "1"]);
    assert_eq!(stdout(&out), "console 1: open (ufw, unchanged)\n");
    assert_eq!(env.read_state("ufw"), state(&all_rules(1, NET, TAG1)));
    let out = env.run_ok(&["close", "1"]);
    assert_eq!(stdout(&out), "console 1: closed (ufw, removed 7)\n");
    assert!(parsed_rules(&env.read_state("ufw")).is_empty());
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
    initial.push_str(&rule(30000, "tcp", NET, "")); // untagged user rule on another port
    initial.push_str(&rule(28985, "tcp", NET, "open-console console 1 extra"));
    initial.push_str(&rule(28986, "tcp", NET, "open-console console 1 extra"));
    env.write_state("ufw", &state(&initial));

    let out = env.run_ok(&["close", "1"]);
    assert_eq!(stdout(&out), "console 1: closed (ufw, removed 14)\n");
    assert_no_numeric_delete(&env.read_log("ufw"));
    let remaining = sorted_rules(&env.read_state("ufw"));
    assert!(!remaining.iter().any(|r| r.3 == TAG1), "{remaining:?}");
    assert!(remaining.iter().any(|r| r.3 == "open-console console 10"));
    assert!(remaining.iter().any(|r| r.3 == "open-console console 11"));
    assert!(remaining
        .iter()
        .any(|r| r.3 == "open-console console 1 extra"));
    assert!(remaining.iter().any(|r| r.3.is_empty()));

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
    assert!(err.contains(TAG1), "{err}");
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
fn ufw_status_reports_closed_partial_blocked_and_open() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    env.write_state("ufw", "active\n");
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(stdout(&out), "console\t1\nbackend\tufw\nstate\tclosed\n");

    // An untagged user allow satisfies one published port.
    env.write_state("ufw", &state(&rule(28989, "tcp", NET, "")));
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(stdout(&out), "console\t1\nbackend\tufw\nstate\tpartial\n");

    // subset => partial
    let mut subset = String::new();
    subset.push_str(&rule(28984, "tcp", NET, TAG1));
    subset.push_str(&rule(28990, "tcp", NET, TAG1)); // foreign port, never ours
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

    // an earlier deny from Anywhere blocks a published port
    let mut blocked = action_rule(28984, "tcp", "any", "user deny", "deny", "");
    blocked.push_str(&all_rules(1, NET, TAG1));
    env.write_state("ufw", &state(&blocked));
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(stdout(&out), "console\t1\nbackend\tufw\nstate\tblocked\n");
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

#[test]
fn ufw_open_refuses_conflicting_user_rule_exit5_and_close_leaves_it() {
    for action in ["deny", "reject", "limit"] {
        let env = TestEnv::new();
        env.install_fake("ufw");
        let initial = state(&action_rule(28989, "tcp", NET, "user rule", action, ""));
        env.write_state("ufw", &initial);
        let out = env.run(&["open", "1"]);
        assert_eq!(out.status.code(), Some(5), "{}", stderr(&out));
        assert!(stdout(&out).is_empty());
        let err = stderr(&out);
        assert!(err.contains("conflict with a user rule"), "{err}");
        assert!(
            err.to_uppercase().contains(action.to_uppercase().as_str()),
            "{err}"
        );
        assert!(err.contains("28989"), "{err}");
        assert_eq!(env.read_state("ufw"), initial, "{action}");
        let log = env.read_log("ufw");
        assert!(!log_contains(&log, "allow"), "{log}");

        let out = env.run_ok(&["status", "1"]);
        assert_eq!(stdout(&out), "console\t1\nbackend\tufw\nstate\tblocked\n");

        let out = env.run_ok(&["close", "1"]);
        assert_eq!(stdout(&out), "console 1: closed (ufw, unchanged)\n");
        assert_eq!(env.read_state("ufw"), initial);
    }
}

#[test]
fn ufw_open_leaves_equivalent_user_allow_and_close_keeps_it() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    let initial = format!(
        "{}{}",
        rule(28989, "tcp", NET, ""),
        rule(28984, "tcp", NET, "my allow"),
    );
    env.write_state("ufw", &state(&initial));

    let out = env.run_ok(&["open", "1"]);
    assert_eq!(
        stdout(&out),
        "console 1: open (ufw, added 5, removed 0, 2 already allowed by a user rule)\n"
    );
    assert!(stderr(&out).is_empty());
    let after = env.read_state("ufw");
    assert!(!after.contains("28989\ttcp\t192.168.1.0/24\topen-console console 1"));
    assert!(!after.contains("28984\ttcp\t192.168.1.0/24\topen-console console 1"));
    assert!(after.contains("28989\ttcp\t192.168.1.0/24\t\n"));
    assert!(after.contains("28984\ttcp\t192.168.1.0/24\tmy allow"));
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(stdout(&out), "console\t1\nbackend\tufw\nstate\topen\n");

    let out = env.run_ok(&["close", "1"]);
    assert_eq!(stdout(&out), "console 1: closed (ufw, removed 5)\n");
    let remaining = env.read_state("ufw");
    assert!(remaining.contains("28989\ttcp\t192.168.1.0/24\t\n"));
    assert!(remaining.contains("28984\ttcp\t192.168.1.0/24\tmy allow"));
    let out = env.run_ok(&["close", "1"]);
    assert_eq!(stdout(&out), "console 1: closed (ufw, unchanged)\n");
    assert_eq!(env.read_state("ufw"), remaining);
}

#[test]
fn ufw_all_seven_user_allows_mean_open_is_already_satisfied() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    env.write_state("ufw", &state(&all_rules(1, NET, "")));
    let out = env.run_ok(&["open", "1"]);
    assert_eq!(
        stdout(&out),
        "console 1: open (ufw, unchanged, 7 already allowed by a user rule)\n"
    );
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(stdout(&out), "console\t1\nbackend\tufw\nstate\topen\n");
    let out = env.run_ok(&["close", "1"]);
    assert_eq!(stdout(&out), "console 1: closed (ufw, unchanged)\n");
    assert_eq!(env.read_state("ufw"), state(&all_rules(1, NET, "")));
}

#[test]
fn ufw_rollback_preserves_user_rules() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    let initial = format!(
        "{}{}{}",
        rule(28984, "tcp", NET, ""),
        action_rule(30000, "tcp", NET, "user deny", "deny", ""),
        action_rule(30001, "udp", NET, "user limit", "limit", ""),
    );
    env.write_state("ufw", &state(&initial));
    env.set_control("ufw", "fail_add\t29010\n");
    let out = env.run(&["open", "1"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(stderr(&out).contains("rolled back"), "{}", stderr(&out));
    assert_eq!(env.read_state("ufw"), state(&initial));
}

#[test]
fn ufw_close_works_without_lan() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    env.write_state("ufw", &state(&all_rules(1, NET, TAG1)));
    let out = env.run_with(&["close", "1"], &[("OCF_TEST_SUBNETS", "")]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(stdout(&out), "console 1: closed (ufw, removed 7)\n");
    assert!(parsed_rules(&env.read_state("ufw")).is_empty());

    let out = env.run_with(&["open", "1"], &[("OCF_TEST_SUBNETS", "")]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr(&out).contains("no private LAN IPv4 subnet"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn ufw_foreign_tagged_lines_are_tolerated_and_reported() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    let initial = format!(
        "{}{}",
        action_rule(28989, "tcp", "any", TAG1, "allow", ""),
        action_rule(29020, "tcp", NET, TAG1, "limit", ""),
    );
    env.write_state("ufw", &state(&initial));

    let out = env.run_ok(&["status", "1"]);
    assert_eq!(stdout(&out), "console\t1\nbackend\tufw\nstate\tclosed\n");

    let out = env.run_ok(&["open", "1"]);
    assert_eq!(stdout(&out), "console 1: open (ufw, added 7, removed 0)\n");
    let after = env.read_state("ufw");
    assert!(after.contains("28989\ttcp\tany\topen-console console 1"));
    assert!(after.contains("29020\ttcp\t192.168.1.0/24\topen-console console 1\tlimit"));

    let out = env.run_ok(&["close", "1"]);
    assert_eq!(stdout(&out), "console 1: closed (ufw, removed 7)\n");
    let remaining = env.read_state("ufw");
    assert!(remaining.contains("28989\ttcp\tany\topen-console console 1"));
    assert!(remaining.contains("29020\ttcp\t192.168.1.0/24\topen-console console 1\tlimit"));

    // A tagged LIMIT on a published tuple is refused as a conflict, not a parse error.
    env.write_state(
        "ufw",
        &state(&action_rule(28984, "tcp", NET, TAG1, "limit", "")),
    );
    let out = env.run(&["open", "1"]);
    assert_eq!(out.status.code(), Some(5), "{}", stderr(&out));
    assert!(stderr(&out).contains("conflict with a user rule"));
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(stdout(&out), "console\t1\nbackend\tufw\nstate\tblocked\n");
    let out = env.run_ok(&["close", "1"]);
    assert_eq!(stdout(&out), "console 1: closed (ufw, unchanged)\n");
}

#[test]
fn ufw_tagged_loopback_only_rule_is_not_ours_and_is_left_alone() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    let initial = state(&action_rule(28989, "tcp", NET, TAG1, "allow", "lo"));
    env.write_state("ufw", &initial);
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(stdout(&out), "console\t1\nbackend\tufw\nstate\tclosed\n");
    let out = env.run_ok(&["open", "1"]);
    assert_eq!(stdout(&out), "console 1: open (ufw, added 7, removed 0)\n");
    assert!(env
        .read_state("ufw")
        .contains("28989\ttcp\t192.168.1.0/24\topen-console console 1\tallow\tlo"));
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(stdout(&out), "console\t1\nbackend\tufw\nstate\topen\n");
    let out = env.run_ok(&["close", "1"]);
    assert_eq!(stdout(&out), "console 1: closed (ufw, removed 7)\n");
    assert_eq!(env.read_state("ufw"), initial);
}

#[test]
fn ufw_unobserved_add_fails_and_rolls_back() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    env.write_state("ufw", "active\n");
    env.set_control("ufw", "fail_save\n");
    let out = env.run(&["open", "1"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("mutation was not observed"), "{err}");
    assert!(err.contains("rolled back"), "{err}");
    assert!(parsed_rules(&env.read_state("ufw")).is_empty());
}

#[test]
fn ufw_inherited_file_size_limit_is_reset() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    env.write_state("ufw", "active\n");
    let mut cmd = env.command(&["open", "1"]);
    unsafe {
        cmd.pre_exec(|| {
            let limit = extern_rlimit {
                rlim_cur: 0,
                rlim_max: u64::MAX,
            };
            if extern_setrlimit(1, &limit) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let out = cmd.output().expect("run helper with low fsize");
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(parsed_rules(&env.read_state("ufw")).len(), 7);
    let raw = env.read_log("ufw");
    assert!(raw.contains("show\tadded"), "{raw}");
    assert!(!raw.contains("show\traw"), "{raw}");
}

#[repr(C)]
struct extern_rlimit {
    rlim_cur: u64,
    rlim_max: u64,
}

extern "C" {
    #[link_name = "setrlimit"]
    fn extern_setrlimit(resource: i32, limit: *const extern_rlimit) -> i32;
}

#[test]
fn ufw_tool_timeout_rolls_back_from_observed_state() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    env.write_state("ufw", "active\n");
    env.set_control("ufw", "slow_add\t29010\n");
    let out = env.run_with(&["open", "1"], &[("OCF_TEST_TIMEOUT_MS", "200")]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("timed out"), "{err}");
    assert!(err.contains("rolled back"), "{err}");
    assert!(parsed_rules(&env.read_state("ufw")).is_empty());
}

fn custom_rule(
    port: &str,
    proto: &str,
    source: &str,
    tag: &str,
    action: &str,
    iface: &str,
    show: &str,
) -> String {
    format!("{port}\t{proto}\t{source}\t{tag}\t{action}\t{iface}\t{show}\n")
}

fn with_sport(rule: String, sport: &str) -> String {
    format!("{}\t{sport}\n", rule.trim_end_matches('\n'))
}

#[test]
fn ufw_lead1_deny_forms_block_status_and_refuse_open_before_changing() {
    let cases: Vec<(String, &str, String, String)> = vec![
        (
            "deny".to_string(),
            "bare port without protocol",
            custom_rule("28989", "", "any", "", "deny", "", "ufw deny 28989"),
            "ufw deny 28989".to_string(),
        ),
        (
            "deny".to_string(),
            "port range",
            custom_rule(
                "28980:29010",
                "tcp",
                NET,
                "",
                "deny",
                "",
                &format!("ufw deny from {NET} to any port 28980:29010 proto tcp"),
            ),
            format!("ufw deny from {NET} to any port 28980:29010 proto tcp"),
        ),
        (
            "deny".to_string(),
            "port list",
            custom_rule(
                "28984,28989",
                "tcp",
                NET,
                "",
                "deny",
                "",
                &format!("ufw deny from {NET} to any port 28984,28989 proto tcp"),
            ),
            format!("ufw deny from {NET} to any port 28984,28989 proto tcp"),
        ),
        (
            "limit".to_string(),
            "application profile",
            custom_rule(
                "oc-console-test",
                "",
                "any",
                "",
                "limit",
                "",
                "ufw limit oc-console-test",
            ),
            "ufw limit oc-console-test".to_string(),
        ),
        (
            "deny".to_string(),
            "destination address",
            custom_rule(
                "192.168.50.5 28989",
                "tcp",
                NET,
                "",
                "deny",
                "",
                &format!("ufw deny from {NET} to 192.168.50.5 port 28989 proto tcp"),
            ),
            format!("ufw deny from {NET} to 192.168.50.5 port 28989 proto tcp"),
        ),
        (
            "deny".to_string(),
            "interface",
            custom_rule(
                "28989",
                "tcp",
                NET,
                "",
                "deny",
                "eth0",
                &format!("ufw deny in on eth0 from {NET} to any port 28989 proto tcp"),
            ),
            format!("ufw deny in on eth0 from {NET} to any port 28989 proto tcp"),
        ),
        (
            "reject".to_string(),
            "range with no protocol",
            custom_rule(
                "28980:29010",
                "",
                NET,
                "",
                "reject",
                "",
                &format!("ufw reject from {NET} to any port 28980:29010"),
            ),
            format!("ufw reject from {NET} to any port 28980:29010"),
        ),
    ];
    for (action, label, rule_line, show) in cases {
        let env = TestEnv::new();
        env.install_fake("ufw");
        let initial = state(&rule_line);
        env.write_state("ufw", &initial);

        let status = env.run_ok(&["status", "1"]);
        assert_eq!(
            stdout(&status),
            "console\t1\nbackend\tufw\nstate\tblocked\n",
            "{label}: stderr {}",
            stderr(&status)
        );
        assert!(stderr(&status).is_empty(), "{label}");

        let out = env.run(&["open", "1"]);
        assert_eq!(out.status.code(), Some(5), "{label}: {}", stderr(&out));
        assert!(stdout(&out).is_empty(), "{label}");
        assert_eq!(
            stderr(&out),
            format!(
                "oc-firewall: failed to open console 1: conflict with a user rule ({}): {show}\n",
                action.to_uppercase()
            ),
            "{label}"
        );
        assert_eq!(env.read_state("ufw"), initial, "{label}");

        let close = env.run_ok(&["close", "1"]);
        assert_eq!(
            stdout(&close),
            "console 1: closed (ufw, unchanged)\n",
            "{label}"
        );
        assert_eq!(env.read_state("ufw"), initial, "{label}");
    }
}

#[test]
fn ufw_lead2_lan_wide_allow_is_open_and_unrelated_rules_do_not_cause_partial() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    let broad = custom_rule(
        "",
        "",
        NET,
        "",
        "allow",
        "",
        &format!("ufw allow from {NET}"),
    );
    let initial = state(&broad);
    env.write_state("ufw", &initial);
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(stdout(&out), "console\t1\nbackend\tufw\nstate\topen\n");
    assert!(stderr(&out).is_empty());
    let out = env.run_ok(&["open", "1"]);
    assert_eq!(
        stdout(&out),
        "console 1: open (ufw, unchanged, 7 already allowed by a user rule)\n"
    );
    assert!(stderr(&out).is_empty());
    assert_eq!(env.read_state("ufw"), initial);
    let out = env.run_ok(&["close", "1"]);
    assert_eq!(stdout(&out), "console 1: closed (ufw, unchanged)\n");
    assert!(stderr(&out).is_empty());
    assert_eq!(env.read_state("ufw"), initial);

    let env = TestEnv::new();
    env.install_fake("ufw");
    let other_net = custom_rule(
        "28984",
        "tcp",
        "10.0.0.0/24",
        "other",
        "allow",
        "",
        "ufw allow from 10.0.0.0/24 to any port 28984 proto tcp comment 'other'",
    );
    env.write_state("ufw", &state(&other_net));
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(stdout(&out), "console\t1\nbackend\tufw\nstate\tclosed\n");
    let out = env.run_ok(&["open", "1"]);
    assert_eq!(stdout(&out), "console 1: open (ufw, added 7, removed 0)\n");
    let after = env.read_state("ufw");
    assert!(after.contains("10.0.0.0/24"), "{after}");
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(stdout(&out), "console\t1\nbackend\tufw\nstate\topen\n");
}

#[test]
fn ufw_lead3_same_tuple_user_rule_survives_open_and_close() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    let user = rule(28989, "tcp", NET, "user comment");
    let initial = state(&user);
    env.write_state("ufw", &initial);
    let out = env.run_ok(&["open", "1"]);
    assert_eq!(
        stdout(&out),
        "console 1: open (ufw, added 6, removed 0, 1 already allowed by a user rule)\n"
    );
    let after_open = env.read_state("ufw");
    assert!(
        after_open.contains("28989\ttcp\t192.168.1.0/24\tuser comment"),
        "{after_open}"
    );
    assert!(
        !after_open.contains(&format!("28989\ttcp\t192.168.1.0/24\t{TAG1}")),
        "{after_open}"
    );
    let out = env.run_ok(&["close", "1"]);
    assert_eq!(stdout(&out), "console 1: closed (ufw, removed 6)\n");
    assert!(env
        .read_state("ufw")
        .contains("28989\ttcp\t192.168.1.0/24\tuser comment"));
    assert!(!env.read_state("ufw").contains(TAG1));
}

#[test]
fn ufw_lead4_disabled_ufw_close_removes_stored_tagged_rules_without_enabling() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    let initial = format!("inactive\n{}", all_rules(1, NET, TAG1));
    env.write_state("ufw", &initial);
    let out = env.run_ok(&["close", "1"]);
    assert_eq!(stdout(&out), "console 1: closed (ufw, removed 7)\n");
    assert!(stderr(&out).is_empty());
    assert_eq!(env.read_state("ufw"), "inactive\n");
    let log = env.read_log("ufw");
    assert!(!log_contains(&log, "enable"), "{log}");
    assert!(
        !log.lines().any(|line| line.starts_with("allow\t")),
        "{log}"
    );
    let out = env.run_ok(&["close", "1"]);
    assert_eq!(stdout(&out), "console 1: closed (ufw, unchanged)\n");
    assert!(stderr(&out).is_empty());
    assert_eq!(env.read_state("ufw"), "inactive\n");
}

#[test]
fn ufw_lead5_abbreviated_raw_counters_do_not_hide_rules_and_raw_is_not_read() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    env.write_state("ufw", &state(&all_rules(1, NET, TAG1)));
    env.set_control("ufw", "abbrev_raw\n");
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(stdout(&out), "console\t1\nbackend\tufw\nstate\topen\n");
    assert!(stderr(&out).is_empty());
    let out = env.run_ok(&["open", "1"]);
    assert_eq!(stdout(&out), "console 1: open (ufw, unchanged)\n");
    let log = env.read_log("ufw");
    assert!(!log_contains(&log, "show\traw"), "{log}");
}

#[test]
fn ufw_source_ports_and_apps_restrict_allows_and_deny_matches_destination_ports() {
    let allow_cases = [
        (
            "source port equals a published port",
            with_sport(
                custom_rule(
                    "28989",
                    "tcp",
                    NET,
                    "",
                    "allow",
                    "",
                    &format!("ufw allow from {NET} port 28989"),
                ),
                "28989",
            ),
        ),
        (
            "source and destination port",
            with_sport(
                custom_rule(
                    "28989",
                    "tcp",
                    NET,
                    "",
                    "allow",
                    "",
                    &format!("ufw allow from {NET} port 49284 to any port 28989 proto tcp"),
                ),
                "49284",
            ),
        ),
        (
            "source app profile",
            with_sport(
                custom_rule(
                    "28989",
                    "tcp",
                    NET,
                    "",
                    "allow",
                    "",
                    &format!("ufw allow from {NET} app oc-source-test"),
                ),
                "app",
            ),
        ),
        (
            "destination app profile",
            with_sport(
                custom_rule(
                    "28989",
                    "tcp",
                    NET,
                    "",
                    "allow",
                    "",
                    &format!("ufw allow from {NET} to any app oc-console-test"),
                ),
                "app",
            ),
        ),
    ];
    for (label, rule_line) in allow_cases {
        let env = TestEnv::new();
        env.install_fake("ufw");
        let initial = state(&rule_line);
        env.write_state("ufw", &initial);
        let out = env.run_ok(&["status", "1"]);
        assert_eq!(
            stdout(&out),
            "console\t1\nbackend\tufw\nstate\tclosed\n",
            "{label}: stderr {}",
            stderr(&out)
        );
        assert!(stderr(&out).is_empty(), "{label}");
        let out = env.run_ok(&["open", "1"]);
        assert_eq!(
            stdout(&out),
            "console 1: open (ufw, added 7, removed 0)\n",
            "{label}: stderr {}",
            stderr(&out)
        );
        assert!(stderr(&out).is_empty(), "{label}");
        let after_open = env.read_state("ufw");
        assert!(after_open.contains(&rule_line), "{label}: {after_open}");
        assert_eq!(after_open.matches(TAG1).count(), 7, "{label}: {after_open}");
        let out = env.run_ok(&["close", "1"]);
        assert_eq!(
            stdout(&out),
            "console 1: closed (ufw, removed 7)\n",
            "{label}"
        );
        assert_eq!(env.read_state("ufw"), initial, "{label}");
    }

    let deny_conflicts = [
        (
            "source port only, destination any",
            custom_rule("53", "", "any", "", "deny", "", "ufw deny from any port 53"),
            "ufw deny from any port 53",
        ),
        (
            "source port with our destination port",
            custom_rule(
                "30000",
                "tcp",
                NET,
                "",
                "deny",
                "",
                &format!("ufw deny from {NET} port 53 to any port 28989 proto tcp"),
            ),
            &format!("ufw deny from {NET} port 53 to any port 28989 proto tcp"),
        ),
        (
            "source app, destination any",
            custom_rule(
                "30000",
                "tcp",
                NET,
                "",
                "deny",
                "",
                &format!("ufw deny from {NET} app oc-source-test"),
            ),
            &format!("ufw deny from {NET} app oc-source-test"),
        ),
        (
            "destination app",
            custom_rule(
                "30000",
                "tcp",
                NET,
                "",
                "deny",
                "",
                &format!("ufw deny from {NET} to any app oc-console-test"),
            ),
            &format!("ufw deny from {NET} to any app oc-console-test"),
        ),
    ];
    for (label, rule_line, show) in deny_conflicts {
        let env = TestEnv::new();
        env.install_fake("ufw");
        let initial = state(&rule_line);
        env.write_state("ufw", &initial);
        let out = env.run_ok(&["status", "1"]);
        assert_eq!(
            stdout(&out),
            "console\t1\nbackend\tufw\nstate\tblocked\n",
            "{label}: stderr {}",
            stderr(&out)
        );
        assert!(stderr(&out).is_empty(), "{label}");
        let out = env.run(&["open", "1"]);
        assert_eq!(out.status.code(), Some(5), "{label}: {}", stderr(&out));
        assert!(stdout(&out).is_empty(), "{label}");
        assert_eq!(
            stderr(&out),
            format!(
                "oc-firewall: failed to open console 1: conflict with a user rule (DENY): {show}\n"
            ),
            "{label}"
        );
        assert_eq!(env.read_state("ufw"), initial, "{label}");
        let out = env.run_ok(&["close", "1"]);
        assert_eq!(
            stdout(&out),
            "console 1: closed (ufw, unchanged)\n",
            "{label}"
        );
        assert_eq!(env.read_state("ufw"), initial, "{label}");
    }

    let deny_unrelated = [
        (
            "source port with another destination port",
            custom_rule(
                "30000",
                "tcp",
                NET,
                "",
                "deny",
                "",
                &format!("ufw deny from {NET} port 53 to any port 30000 proto tcp"),
            ),
        ),
        (
            "source app with another destination port",
            custom_rule(
                "30000",
                "tcp",
                NET,
                "",
                "deny",
                "",
                &format!("ufw deny from {NET} app oc-source-test to any port 30000 proto tcp"),
            ),
        ),
    ];
    for (label, rule_line) in deny_unrelated {
        let env = TestEnv::new();
        env.install_fake("ufw");
        let initial = state(&rule_line);
        env.write_state("ufw", &initial);
        let out = env.run_ok(&["status", "1"]);
        assert_eq!(
            stdout(&out),
            "console\t1\nbackend\tufw\nstate\tclosed\n",
            "{label}: stderr {}",
            stderr(&out)
        );
        let out = env.run_ok(&["open", "1"]);
        assert_eq!(
            stdout(&out),
            "console 1: open (ufw, added 7, removed 0)\n",
            "{label}: stderr {}",
            stderr(&out)
        );
        let out = env.run_ok(&["close", "1"]);
        assert_eq!(
            stdout(&out),
            "console 1: closed (ufw, removed 7)\n",
            "{label}"
        );
        assert_eq!(env.read_state("ufw"), initial, "{label}");
    }
}

#[test]
fn ufw_f1_source_less_allows_never_satisfy_and_source_less_denies_conflict() {
    for show in [
        "ufw allow 28989/tcp",
        "ufw allow from any to any port 28989 proto tcp",
    ] {
        let env = TestEnv::new();
        env.install_fake("ufw");
        let rule_line = custom_rule("28989", "tcp", "any", "", "allow", "", show);
        let initial = state(&rule_line);
        env.write_state("ufw", &initial);
        let out = env.run_ok(&["status", "1"]);
        assert_eq!(
            stdout(&out),
            "console\t1\nbackend\tufw\nstate\tclosed\n",
            "{show}"
        );
        assert!(stderr(&out).is_empty(), "{show}");
        let out = env.run_ok(&["open", "1"]);
        assert_eq!(
            stdout(&out),
            "console 1: open (ufw, added 7, removed 0)\n",
            "{show}: {}",
            stderr(&out)
        );
        assert!(stderr(&out).is_empty(), "{show}");
        let after = env.read_state("ufw");
        assert!(after.contains(show), "{show}: {after}");
        assert_eq!(after.matches(TAG1).count(), 7, "{show}: {after}");
        let out = env.run_ok(&["close", "1"]);
        assert_eq!(stdout(&out), "console 1: closed (ufw, removed 7)\n");
        assert_eq!(env.read_state("ufw"), initial, "{show}");
    }

    let env = TestEnv::new();
    env.install_fake("ufw");
    let rule_line = custom_rule("28984", "tcp", "any", "", "deny", "", "ufw deny 28984/tcp");
    let initial = state(&rule_line);
    env.write_state("ufw", &initial);
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(stdout(&out), "console\t1\nbackend\tufw\nstate\tblocked\n");
    let out = env.run(&["open", "1"]);
    assert_eq!(out.status.code(), Some(5), "{}", stderr(&out));
    assert!(stdout(&out).is_empty());
    assert_eq!(
        stderr(&out),
        "oc-firewall: failed to open console 1: conflict with a user rule (DENY): ufw deny 28984/tcp\n"
    );
    assert_eq!(env.read_state("ufw"), initial);
}

#[test]
fn ufw_f2_close_clears_stored_ufw_rules_despite_unmanaged_raw_firewall() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    env.install_fake("iptables");
    let ufw_initial = format!("inactive\n{}", all_rules(1, NET, TAG1));
    env.write_state("ufw", &ufw_initial);
    env.write_state("iptables", "-P INPUT DROP\n");
    let out = env.run_ok(&["close", "1"]);
    assert_eq!(stdout(&out), "console 1: closed (ufw, removed 7)\n");
    assert!(stderr(&out).is_empty());
    assert_eq!(env.read_state("ufw"), "inactive\n");
    assert_eq!(env.read_state("iptables"), "-P INPUT DROP\n");

    let env = TestEnv::new();
    env.install_fake("ufw");
    env.install_fake("iptables");
    env.write_state("ufw", "inactive\n");
    env.write_state("iptables", "-P INPUT DROP\n");
    let out = env.run_ok(&["close", "1"]);
    assert_eq!(stdout(&out), "console 1: closed (ufw, unchanged)\n");
    assert!(stderr(&out).is_empty());
    assert_eq!(env.read_state("ufw"), "inactive\n");
    assert_eq!(env.read_state("iptables"), "-P INPUT DROP\n");
}

#[test]
fn ufw_f3_foreign_tagged_shape_never_makes_partial_and_is_not_deleted() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    let foreign = custom_rule(
        "30000",
        "tcp",
        "any",
        TAG1,
        "allow",
        "",
        &format!("ufw allow 30000/tcp comment '{TAG1}'"),
    );
    let initial = format!("{}{}", all_rules(1, NET, TAG1), foreign);
    env.write_state("ufw", &state(&initial));
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(stdout(&out), "console\t1\nbackend\tufw\nstate\topen\n");
    let out = env.run_ok(&["open", "1"]);
    assert_eq!(stdout(&out), "console 1: open (ufw, unchanged)\n");
    let out = env.run_ok(&["close", "1"]);
    assert_eq!(stdout(&out), "console 1: closed (ufw, removed 7)\n");
    let after = env.read_state("ufw");
    assert!(
        after.contains(&format!("ufw allow 30000/tcp comment '{TAG1}'")),
        "{after}"
    );
    assert_eq!(
        after.lines().filter(|line| line.contains(TAG1)).count(),
        1,
        "{after}"
    );
}

#[test]
fn ufw_rollback_removes_saved_rule_after_add_failure_and_timeout() {
    let cases = [
        ("save_then_fail_add\t29010\n", None),
        (
            "save_then_slow_add\t29010\n",
            Some(("OCF_TEST_TIMEOUT_MS", "200")),
        ),
    ];
    for (control, timeout) in cases {
        let env = TestEnv::new();
        env.install_fake("ufw");
        env.write_state("ufw", "active\n");
        env.set_control("ufw", control);
        let out = match timeout {
            Some((key, value)) => env.run_with(&["open", "1"], &[(key, value)]),
            None => env.run(&["open", "1"]),
        };
        assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
        assert!(stdout(&out).is_empty());
        let err = stderr(&out);
        assert!(err.contains("failed to open console 1"), "{control}: {err}");
        assert!(err.contains("rolled back"), "{control}: {err}");
        assert_eq!(env.read_state("ufw"), "active\n", "{control}");
    }
}
