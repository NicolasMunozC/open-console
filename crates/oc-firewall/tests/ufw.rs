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
    assert_eq!(stdout(&out), "console\t1\nbackend\tufw\nstate\tpartial\n");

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
fn ufw_tagged_loopback_only_rule_is_not_ours_and_blocks_open() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    let initial = state(&action_rule(28989, "tcp", NET, TAG1, "allow", "lo"));
    env.write_state("ufw", &initial);
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(stdout(&out), "console\t1\nbackend\tufw\nstate\tblocked\n");
    let out = env.run(&["open", "1"]);
    assert_eq!(out.status.code(), Some(5), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("only applies to interface 'lo'"),
        "{}",
        stderr(&out)
    );
    assert_eq!(env.read_state("ufw"), initial);
    let out = env.run_ok(&["close", "1"]);
    assert_eq!(stdout(&out), "console 1: closed (ufw, unchanged)\n");
    assert_eq!(env.read_state("ufw"), initial);
}

#[test]
fn ufw_live_and_stored_divergence_is_detected() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    env.write_state("ufw", "active\n");
    env.set_control("ufw", "fail_save\n");
    let out = env.run(&["open", "1"]);
    assert_ne!(out.status.code(), Some(0), "{}", stdout(&out));
    let err = stderr(&out);
    assert!(err.contains("live rules differ from stored rules"), "{err}");
    assert!(parsed_rules(&env.read_state("ufw")).is_empty());

    let env = TestEnv::new();
    env.install_fake("ufw");
    env.write_state("ufw", "active\n");
    env.set_control("ufw", "fail_live\n");
    let out = env.run(&["open", "1"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(stderr(&out).contains("rolled back"), "{}", stderr(&out));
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
    assert!(raw.contains("show\traw"), "{raw}");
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
