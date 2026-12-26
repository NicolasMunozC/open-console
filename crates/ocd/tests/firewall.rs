mod common;

use common::{stderr, stdout, TestEnv};
use std::fs;
use std::process::Output;

const INSTALL: &str = "cargo build --release -p oc-firewall && sudo install -Dm755 target/release/oc-firewall /usr/lib/open-console/oc-firewall && sudo install -Dm644 packaging/polkit/io.github.nicolasmunozc.open-console.firewall.policy /usr/share/polkit-1/actions/io.github.nicolasmunozc.open-console.firewall.policy";

fn write_config(env: &TestEnv, text: &str) {
    fs::create_dir_all(env.config_dir()).expect("create config dir");
    fs::write(env.config_path(), text).expect("write config");
}

fn console_config(index: u32) -> String {
    let port = 28989 + 100 * (index - 1);
    format!("[[consoles]]\nindex = {index}\nname = \"Open Console {index}\"\nport = {port}\n")
}

fn helper_path(env: &TestEnv) -> String {
    env.fake_firewall_helper
        .script
        .to_str()
        .expect("utf-8 helper path")
        .to_string()
}

fn parse_added_console(out: &Output) -> (u32, String) {
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(out));
    let text = stdout(out);
    let line = text.strip_suffix('\n').expect("newline");
    let rest = line
        .strip_prefix("added console ")
        .unwrap_or_else(|| panic!("bad stdout: {line:?}"));
    let (index, rest) = rest.split_once(" (port ").expect("port");
    let (_port, rest) = rest.split_once("): ").expect("name");
    let index: u32 = index.parse().expect("index");
    (index, rest.to_string())
}

fn single_stderr_line(out: &Output) -> String {
    let err = stderr(out);
    assert!(
        err.starts_with("ocd: "),
        "expected ocd-prefixed stderr: {err:?}"
    );
    assert_eq!(
        err.lines().count(),
        1,
        "expected exactly one stderr line: {err:?}"
    );
    assert!(err.ends_with('\n'), "stderr must end with newline: {err:?}");
    err.trim_end_matches('\n').to_string()
}

#[test]
fn firewall_open_requires_existing_console_and_runs_exact_argv() {
    let env = TestEnv::new();
    let out = env.ocd(&["console", "firewall", "1", "open"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stdout(&out).is_empty());
    assert_eq!(stderr(&out), "ocd: console 1 does not exist\n");
    assert!(env.fake_pkexec.invocations().is_empty());
    assert!(env.fake_firewall_helper.invocations().is_empty());
    assert!(!env.config_dir().exists());

    write_config(&env, &console_config(1));
    env.fake_pkexec
        .set_stdout("console 1: open (ufw, added 7)\n");
    let out = env.ocd(&["console", "firewall", "1", "open"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out), "console 1: open (ufw, added 7)\n");
    assert!(stderr(&out).is_empty());
    assert_eq!(
        env.fake_pkexec.invocations(),
        vec![vec![helper_path(&env), "open".to_string(), "1".to_string()]]
    );
    assert!(env.fake_firewall_helper.invocations().is_empty());
}

#[test]
fn close_and_status_accept_a_removed_console_and_status_falls_back_to_pkexec() {
    let env = TestEnv::new();
    let out = env.ocd(&["console", "firewall", "3", "close"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert!(stdout(&out).is_empty());
    assert!(stderr(&out).is_empty());
    assert_eq!(
        env.fake_pkexec.invocations(),
        vec![vec![
            helper_path(&env),
            "close".to_string(),
            "3".to_string()
        ]]
    );
    assert!(!env.config_dir().exists());

    env.fake_pkexec.clear_log();
    env.fake_firewall_helper
        .set_stdout("console\t3\nbackend\tufw\nstate\tclosed\n");
    let out = env.ocd(&["console", "firewall", "3", "status"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out), "console\t3\nbackend\tufw\nstate\tclosed\n");
    assert!(stderr(&out).is_empty());
    assert_eq!(
        env.fake_firewall_helper.invocations(),
        vec![vec!["status".to_string(), "3".to_string()]]
    );
    assert!(env.fake_pkexec.invocations().is_empty());
    assert!(!env.config_dir().exists());

    env.fake_firewall_helper.clear_output();
    env.fake_firewall_helper.clear_log();
    env.fake_firewall_helper.set_exit(6);
    env.fake_firewall_helper
        .set_stderr("oc-firewall: status requires root; run through pkexec\n");
    env.fake_pkexec.clear_log();
    env.fake_pkexec
        .set_stdout("console\t3\nbackend\tufw\nstate\topen\n");
    let out = env.ocd(&["console", "firewall", "3", "status"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out), "console\t3\nbackend\tufw\nstate\topen\n");
    assert!(stderr(&out).is_empty());
    assert_eq!(
        env.fake_firewall_helper.invocations(),
        vec![vec!["status".to_string(), "3".to_string()]]
    );
    assert_eq!(
        env.fake_pkexec.invocations(),
        vec![vec![
            helper_path(&env),
            "status".to_string(),
            "3".to_string()
        ]]
    );

    // Only exit 6 means root is what is missing and triggers pkexec; a real
    // helper failure (exit 1) is reported without prompting for a password.
    env.fake_pkexec.clear_log();
    env.fake_firewall_helper.clear_output();
    env.fake_firewall_helper.clear_log();
    env.fake_firewall_helper.set_exit(1);
    env.fake_firewall_helper
        .set_stderr("oc-firewall: ufw status failed (exit 1): permission denied\n");
    let out = env.ocd(&["console", "firewall", "3", "status"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stdout(&out).is_empty());
    let err = stderr(&out);
    assert!(err.contains("helper failed (helper exit 1)"), "{err}");
    assert!(err.contains("permission denied"), "{err}");
    assert!(env.fake_pkexec.invocations().is_empty());

    env.fake_pkexec.clear_log();
    env.fake_firewall_helper.clear_output();
    env.fake_firewall_helper.clear_log();
    env.fake_firewall_helper.set_exit(2);
    env.fake_firewall_helper
        .set_stderr("oc-firewall: invalid status call\n");
    let out = env.ocd(&["console", "firewall", "3", "status"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stdout(&out).is_empty());
    let err = stderr(&out);
    assert!(
        err.contains("helper rejected the request (helper exit 2)"),
        "{err}"
    );
    assert!(err.contains("ocd console firewall 3 status"), "{err}");
    assert!(env.fake_pkexec.invocations().is_empty());
}

#[test]
fn status_maps_blocked_state_to_a_clear_message() {
    let env = TestEnv::new();
    env.fake_firewall_helper
        .set_stdout("console\t3\nbackend\tufw\nstate\tblocked\n");
    let out = env.ocd(&["console", "firewall", "3", "status"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out), "console\t3\nbackend\tufw\nstate\tblocked\n");
    let err = stderr(&out);
    assert!(err.contains("console 3 firewall is blocked"), "{err}");
    assert_eq!(env.fake_pkexec.invocations().len(), 0);
}

#[test]
fn firewall_usage_errors_exit_2_without_running_anything() {
    let env = TestEnv::new();
    let cases: &[(&[&str], &str)] = &[
        (
            &["console", "firewall"],
            "usage: ocd console firewall <n> open|close|status",
        ),
        (
            &["console", "firewall", "1"],
            "usage: ocd console firewall <n> open|close|status",
        ),
        (
            &["console", "firewall", "1", "open", "extra"],
            "usage: ocd console firewall <n> open|close|status",
        ),
        (
            &["console", "firewall", "abc", "open"],
            "invalid console number 'abc'",
        ),
        (
            &["console", "firewall", "0", "open"],
            "console number must be 1 or greater",
        ),
        (
            &["console", "firewall", "9", "open"],
            "console number must be between 1 and 8",
        ),
        (
            &["console", "firewall", "1", "bogus"],
            "unknown firewall action 'bogus'",
        ),
        (
            &["console", "add", "--no-firewall", "--no-firewall"],
            "option '--no-firewall' given twice",
        ),
        (
            &["console", "remove", "1", "--no-firewall", "--no-firewall"],
            "option '--no-firewall' given twice",
        ),
    ];
    for (args, expected) in cases {
        let out = env.ocd(args);
        assert_eq!(out.status.code(), Some(2), "args: {args:?}");
        assert!(stdout(&out).is_empty(), "args: {args:?}");
        let err = stderr(&out);
        assert!(
            err.starts_with(&format!("ocd: {expected}\n")),
            "args: {args:?} stderr: {err:?}"
        );
        assert!(err.contains("usage: ocd"), "args: {args:?} stderr: {err:?}");
    }
    assert!(env.fake_pkexec.invocations().is_empty());
    assert!(env.fake_firewall_helper.invocations().is_empty());
    assert!(!env.config_dir().exists());
}

#[test]
fn console_add_opens_firewall_and_no_firewall_skips_it() {
    let env = TestEnv::new();
    let out = env.ocd_netns(&["console", "add"]);
    let (index, name) = parse_added_console(&out);
    assert_eq!(name, format!("Open Console {index}"));
    assert!(stderr(&out).is_empty(), "stderr: {}", stderr(&out));
    assert_eq!(
        env.fake_pkexec.invocations(),
        vec![vec![
            helper_path(&env),
            "open".to_string(),
            index.to_string()
        ]]
    );

    env.fake_pkexec.clear_log();
    let out = env.ocd_netns(&["console", "add", "--name", "Sala", "--no-firewall"]);
    let (index2, name2) = parse_added_console(&out);
    assert_eq!(name2, "Sala");
    assert_ne!(index2, index);
    assert!(stderr(&out).is_empty(), "stderr: {}", stderr(&out));
    assert!(env.fake_pkexec.invocations().is_empty());
}

struct FailureCase {
    code: i32,
    detail: Option<&'static str>,
    reason: &'static str,
}

fn failure_cases() -> Vec<FailureCase> {
    vec![
        FailureCase {
            code: 126,
            detail: Some("pkexec: authentication cancelled\n"),
            reason: "authorization cancelled (pkexec exit 126)",
        },
        FailureCase {
            code: 127,
            detail: Some("pkexec: not authorized\n"),
            reason: "not authorized or no authentication agent (pkexec exit 127)",
        },
        FailureCase {
            code: 1,
            detail: Some("oc-firewall: no usable LAN subnet\n"),
            reason: "helper failed (helper exit 1): oc-firewall: no usable LAN subnet",
        },
        FailureCase {
            code: 2,
            detail: Some("oc-firewall: invalid command\n"),
            reason: "helper rejected the request (helper exit 2): oc-firewall: invalid command",
        },
        FailureCase {
            code: 3,
            detail: Some("oc-firewall: raw nftables\nadd these rules\n"),
            reason:
                "unmanaged firewall (helper exit 3): oc-firewall: raw nftables; add these rules",
        },
        FailureCase {
            code: 4,
            detail: Some("oc-firewall: partial: one rule remains\n"),
            reason:
                "partial firewall change (helper exit 4): oc-firewall: partial: one rule remains",
        },
        FailureCase {
            code: 5,
            detail: Some("oc-firewall: conflict with a user rule: DENY IN 28989\n"),
            reason:
                "conflict with a user firewall rule (helper exit 5): oc-firewall: conflict with a user rule: DENY IN 28989",
        },
    ]
}

#[test]
fn console_add_firewall_failures_keep_stdout_exit_code_and_config() {
    for case in failure_cases() {
        let env = TestEnv::new();
        env.fake_pkexec.set_exit(case.code);
        if let Some(detail) = case.detail {
            env.fake_pkexec.set_stderr(detail);
        }
        let out = env.ocd_netns(&["console", "add"]);
        let (index, _name) = parse_added_console(&out);
        let err = single_stderr_line(&out);
        assert_eq!(
            err,
            format!(
                "ocd: console {index} was created, but its firewall ports could not be opened: {}; retry: ocd console firewall {index} open",
                case.reason
            )
        );
        assert_eq!(
            env.fake_pkexec.invocations(),
            vec![vec![
                helper_path(&env),
                "open".to_string(),
                index.to_string()
            ]]
        );
        let list = env.ocd(&["console", "list"]);
        assert_eq!(list.status.code(), Some(0));
        assert!(
            stdout(&list).starts_with(&format!("{index}\t")),
            "case: {}",
            case.reason
        );
    }
}

#[test]
fn console_add_without_helper_reports_install_and_never_prompts() {
    let env = TestEnv::new();
    let missing = env.temp.path().join("missing-oc-firewall");
    let missing_text = missing.to_str().expect("utf-8 path");
    let out = env.ocd_netns_with_env(
        &["console", "add"],
        &[("OCD_FIREWALL_HELPER", missing_text)],
    );
    let (index, _name) = parse_added_console(&out);
    let err = single_stderr_line(&out);
    assert_eq!(
        err,
        format!(
            "ocd: console {index} was created, but its firewall ports could not be opened: firewall helper is not installed (install with: {INSTALL}); retry: ocd console firewall {index} open"
        )
    );
    assert!(env.fake_pkexec.invocations().is_empty());
    assert!(env.fake_firewall_helper.invocations().is_empty());

    for verb in ["open", "close", "status"] {
        let out = env.ocd_with_env(
            &["console", "firewall", "1", verb],
            &[("OCD_FIREWALL_HELPER", missing_text)],
        );
        assert_eq!(out.status.code(), Some(1), "verb: {verb}");
        assert!(stdout(&out).is_empty());
        assert_eq!(
            stderr(&out),
            format!(
                "ocd: console 1 firewall {verb} failed: firewall helper is not installed (install with: {INSTALL}); retry: ocd console firewall 1 {verb}\n"
            )
        );
    }
    assert!(env.fake_pkexec.invocations().is_empty());
    assert!(env.fake_firewall_helper.invocations().is_empty());
}

#[test]
fn console_add_without_pkexec_still_succeeds_with_one_clear_message() {
    let env = TestEnv::new();
    let missing = env.temp.path().join("missing-pkexec");
    let missing_text = missing.to_str().expect("utf-8 path");
    let out = env.ocd_netns_with_env(&["console", "add"], &[("OCD_PKEXEC", missing_text)]);
    let (index, _name) = parse_added_console(&out);
    let err = single_stderr_line(&out);
    assert!(
        err.starts_with(&format!(
            "ocd: console {index} was created, but its firewall ports could not be opened: cannot run pkexec: "
        )),
        "{err}"
    );
    assert!(
        err.ends_with(&format!("; retry: ocd console firewall {index} open")),
        "{err}"
    );
    assert!(env.fake_pkexec.invocations().is_empty());
    assert!(env.fake_firewall_helper.invocations().is_empty());
}

#[test]
fn console_remove_closes_firewall_and_supports_no_firewall() {
    let env = TestEnv::new();
    write_config(&env, &console_config(1));
    let out = env.ocd(&["console", "remove", "1"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out), "removed console 1\n");
    assert!(stderr(&out).is_empty());
    assert_eq!(
        env.fake_pkexec.invocations(),
        vec![vec![
            helper_path(&env),
            "close".to_string(),
            "1".to_string()
        ]]
    );
    let list = env.ocd(&["console", "list"]);
    assert!(stdout(&list).is_empty());

    write_config(&env, &console_config(2));
    env.fake_pkexec.clear_log();
    let out = env.ocd(&["console", "remove", "2", "--no-firewall"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out), "removed console 2\n");
    assert!(stderr(&out).is_empty());
    assert!(env.fake_pkexec.invocations().is_empty());

    write_config(&env, &console_config(3));
    env.fake_pkexec.clear_log();
    let out = env.ocd(&["console", "remove", "--no-firewall", "3"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out), "removed console 3\n");
    assert!(stderr(&out).is_empty());
    assert!(env.fake_pkexec.invocations().is_empty());
}

#[test]
fn console_remove_firewall_failures_keep_stdout_exit_code_and_remove_console() {
    for case in failure_cases() {
        let env = TestEnv::new();
        write_config(&env, &console_config(1));
        env.fake_pkexec.set_exit(case.code);
        if let Some(detail) = case.detail {
            env.fake_pkexec.set_stderr(detail);
        }
        let out = env.ocd(&["console", "remove", "1"]);
        assert_eq!(out.status.code(), Some(0));
        assert_eq!(stdout(&out), "removed console 1\n");
        let err = single_stderr_line(&out);
        assert_eq!(
            err,
            format!(
                "ocd: console 1 was removed, but its firewall rules could not be closed: {}; retry: ocd console firewall 1 close",
                case.reason
            )
        );
        assert_eq!(
            env.fake_pkexec.invocations(),
            vec![vec![
                helper_path(&env),
                "close".to_string(),
                "1".to_string()
            ]]
        );
        let list = env.ocd(&["console", "list"]);
        assert_eq!(list.status.code(), Some(0));
        assert!(stdout(&list).is_empty());
    }

    let env = TestEnv::new();
    write_config(&env, &console_config(1));
    let missing = env.temp.path().join("missing-oc-firewall");
    let missing_text = missing.to_str().expect("utf-8 path");
    let out = env.ocd_with_env(
        &["console", "remove", "1"],
        &[("OCD_FIREWALL_HELPER", missing_text)],
    );
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(stdout(&out), "removed console 1\n");
    assert_eq!(
        single_stderr_line(&out),
        format!(
            "ocd: console 1 was removed, but its firewall rules could not be closed: firewall helper is not installed (install with: {INSTALL}); retry: ocd console firewall 1 close"
        )
    );
    assert!(env.fake_pkexec.invocations().is_empty());
}

#[test]
fn explicit_firewall_failures_exit_1_with_clear_reason_and_retry_command() {
    for case in failure_cases() {
        if case.code == 2 {
            continue;
        }
        let env = TestEnv::new();
        write_config(&env, &console_config(1));
        env.fake_pkexec.set_exit(case.code);
        if let Some(detail) = case.detail {
            env.fake_pkexec.set_stderr(detail);
        }
        let out = env.ocd(&["console", "firewall", "1", "open"]);
        assert_eq!(out.status.code(), Some(1), "case exit {}", case.code);
        assert!(stdout(&out).is_empty());
        let err = stderr(&out);
        let base_reason = case
            .reason
            .split_once(": oc-firewall")
            .map(|(base, _)| base)
            .unwrap_or(case.reason);
        assert!(
            err.contains(&format!(
                "ocd: console 1 firewall open failed: {base_reason}"
            )),
            "stderr: {err:?}"
        );
        assert!(
            err.contains("retry: ocd console firewall 1 open"),
            "stderr: {err:?}"
        );
        assert_eq!(
            env.fake_pkexec.invocations(),
            vec![vec![helper_path(&env), "open".to_string(), "1".to_string()]]
        );
    }

    let env = TestEnv::new();
    env.fake_firewall_helper.set_exit(6);
    env.fake_firewall_helper
        .set_stderr("oc-firewall: status requires root\n");
    env.fake_pkexec.set_exit(126);
    let out = env.ocd(&["console", "firewall", "2", "status"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stdout(&out).is_empty());
    let err = stderr(&out);
    assert!(
        err.contains("authorization cancelled (pkexec exit 126)"),
        "{err}"
    );
    assert!(
        err.contains("retry: ocd console firewall 2 status"),
        "{err}"
    );
    assert_eq!(
        env.fake_pkexec.invocations(),
        vec![vec![
            helper_path(&env),
            "status".to_string(),
            "2".to_string()
        ]]
    );
}
