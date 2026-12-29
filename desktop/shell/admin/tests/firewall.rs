mod common;

use common::TempDir;
use oc_admin::{
    open_console_firewall, open_console_firewall_with, FirewallError, CONSOLE_FIREWALL_HELPER_PATH,
    CONSOLE_FIREWALL_PKEXEC_PATH,
};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write fake script");
    let mut perms = fs::metadata(&path).expect("metadata").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&path, perms).expect("chmod");
    path
}

fn fake_helper(dir: &Path) -> PathBuf {
    script(dir, "oc-firewall", "exit 0")
}

fn fake_pkexec(dir: &Path, log: &Path, code: i32, stderr: &str) -> PathBuf {
    let log = log.display();
    let stderr = stderr.replace('"', "\\\"");
    script(
        dir,
        "fake-pkexec",
        &format!("printf '%s\\n' \"$@\" >> \"{log}\"\nprintf '{stderr}' >&2\nexit {code}"),
    )
}

fn logged(log: &Path) -> Vec<String> {
    match fs::read_to_string(log) {
        Ok(text) => text.lines().map(str::to_string).collect(),
        Err(_) => Vec::new(),
    }
}

fn open_with_retry(console: u32, pkexec: &Path, helper: &Path) -> Result<(), FirewallError> {
    for attempt in 0..40 {
        match open_console_firewall_with(console, pkexec, helper) {
            Err(err)
                if attempt < 39
                    && (err.code == "firewall_pending"
                        || (err.code == "firewall_not_started"
                            && (err.message.contains("Text file busy")
                                || err.message.contains("os error 26")))) =>
            {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            other => return other,
        }
    }
    unreachable!("retry loop returns on last attempt")
}

#[test]
fn production_constants_are_the_fixed_absolute_paths() {
    assert_eq!(CONSOLE_FIREWALL_PKEXEC_PATH, "/usr/bin/pkexec");
    assert_eq!(
        CONSOLE_FIREWALL_HELPER_PATH,
        "/usr/lib/open-console/oc-firewall"
    );
}

#[test]
fn console_number_is_validated_before_running_anything() {
    let temp = TempDir::new();
    let log = temp.path().join("args.log");
    let pkexec = fake_pkexec(temp.path(), &log, 0, "");
    let helper = fake_helper(temp.path());

    for bad in [0u32, 9, u32::MAX] {
        let err = open_with_retry(bad, &pkexec, &helper)
            .expect_err("invalid console number must be refused");
        assert_eq!(err.code, "invalid_console", "console {bad}");
        assert!(!logged(&log)
            .iter()
            .any(|line| line.contains(&bad.to_string())));
    }
    assert!(logged(&log).is_empty());
    assert_eq!(
        open_console_firewall(0)
            .expect_err("public entry validates")
            .code,
        "invalid_console"
    );
    assert_eq!(
        open_console_firewall(9)
            .expect_err("public entry validates")
            .code,
        "invalid_console"
    );
}

#[test]
fn opens_through_pkexec_with_fixed_helper_verb_and_console_number_only() {
    let temp = TempDir::new();
    let log = temp.path().join("args.log");
    let pkexec = fake_pkexec(temp.path(), &log, 0, "");
    let helper = fake_helper(temp.path());

    open_with_retry(3, &pkexec, &helper).expect("success must pass");
    assert_eq!(
        logged(&log),
        vec![
            "--disable-internal-agent".to_string(),
            helper.display().to_string(),
            "open".to_string(),
            "3".to_string(),
        ]
    );
}

#[test]
fn missing_or_non_executable_helper_never_starts_pkexec() {
    let temp = TempDir::new();
    let log = temp.path().join("args.log");
    let pkexec = fake_pkexec(temp.path(), &log, 0, "");
    let missing = temp.path().join("missing-helper");

    let err = open_with_retry(1, &pkexec, &missing).expect_err("missing helper");
    assert_eq!(err.code, "firewall_helper_missing");
    assert!(err.message.contains("/usr/lib/open-console/oc-firewall"));
    assert!(logged(&log).is_empty());

    let plain = temp.path().join("plain-helper");
    fs::write(&plain, "not executable").expect("write");
    let err = open_with_retry(1, &pkexec, &plain).expect_err("non executable");
    assert_eq!(err.code, "firewall_helper_missing");
    assert!(logged(&log).is_empty());
}

#[test]
fn maps_pkexec_and_helper_exit_codes_to_distinct_errors() {
    let cases = [
        (126, "firewall_cancelled"),
        (127, "firewall_not_authorized"),
        (3, "firewall_unknown_firewall"),
        (4, "firewall_partial"),
        (5, "firewall_conflict"),
        (6, "firewall_root_required"),
        (1, "firewall_failed"),
        (2, "firewall_failed"),
        (77, "firewall_failed"),
    ];
    for (code, expected) in cases {
        let temp = TempDir::new();
        let log = temp.path().join("args.log");
        let pkexec = fake_pkexec(temp.path(), &log, code, "");
        let helper = fake_helper(temp.path());
        let err = open_with_retry(2, &pkexec, &helper).expect_err("must fail");
        assert_eq!(err.code, expected, "exit {code}");
        assert!(!err.message.is_empty(), "exit {code} has a message");
        assert!(!err.message.contains("1111"), "no unrelated detail");
        assert_eq!(
            logged(&log),
            vec![
                "--disable-internal-agent".to_string(),
                helper.display().to_string(),
                "open".to_string(),
                "2".to_string(),
            ]
        );
    }
}

#[test]
fn helper_stderr_detail_is_bounded_and_cancelled_does_not_include_detail() {
    let temp = TempDir::new();
    let log = temp.path().join("args.log");
    let pkexec = fake_pkexec(temp.path(), &log, 5, "conflict with user rule 28989/tcp");
    let helper = fake_helper(temp.path());
    let err = open_with_retry(1, &pkexec, &helper).expect_err("conflict");
    assert_eq!(err.code, "firewall_conflict");
    assert!(err.message.contains("conflict with user rule 28989/tcp"));

    let long_stderr = "x".repeat(9000);
    let pkexec = fake_pkexec(temp.path(), &log, 1, &long_stderr);
    let err = open_with_retry(1, &pkexec, &helper).expect_err("failure");
    assert_eq!(err.code, "firewall_failed");
    assert!(err.message.chars().count() <= 4200);

    let pkexec = fake_pkexec(temp.path(), &log, 126, "prompt-cancelled-detail");
    let err = open_with_retry(1, &pkexec, &helper).expect_err("cancelled");
    assert_eq!(err.code, "firewall_cancelled");
    assert!(!err.message.contains("prompt-cancelled-detail"));
}

#[test]
fn exit_127_tells_a_missing_agent_from_a_refusal() {
    let temp = TempDir::new();
    let log = temp.path().join("args.log");
    let helper = fake_helper(temp.path());
    for (stderr, code) in [
        (
            "Error executing command as another user: No authentication agent found.",
            "firewall_no_agent",
        ),
        (
            "Error executing command as another user: Not authorized",
            "firewall_not_authorized",
        ),
    ] {
        let pkexec = fake_pkexec(temp.path(), &log, 127, stderr);
        let err = open_with_retry(1, &pkexec, &helper).expect_err("must fail");
        assert_eq!(err.code, code, "{stderr}");
    }
}

#[test]
fn missing_pkexec_returns_a_distinct_typed_failure() {
    let temp = TempDir::new();
    let helper = fake_helper(temp.path());
    let missing = temp.path().join("no-pkexec");
    let err = open_with_retry(1, &missing, &helper).expect_err("cannot run");
    assert_eq!(err.code, "firewall_not_started");
    assert!(err.message.contains("pkexec"));
    assert_ne!(err.code, "firewall_timeout");
}

#[test]
fn unmanaged_firewall_keeps_the_helpers_rule_suggestions_as_text() {
    let temp = TempDir::new();
    let log = temp.path().join("args.log");
    let stderr = "oc-firewall: unmanaged nftables firewall\nadd equivalent rules yourself, for example:\n  nft add rule inet filter input ip saddr 192.168.1.0/24 tcp dport { 47989, 47984 } accept\n  nft add rule inet filter input ip saddr 192.168.1.0/24 udp dport { 47998 } accept";
    let pkexec = fake_pkexec(temp.path(), &log, 3, stderr);
    let helper = fake_helper(temp.path());
    let err = open_with_retry(2, &pkexec, &helper).expect_err("unmanaged");
    assert_eq!(err.code, "firewall_unknown_firewall");
    assert!(err.message.contains("add equivalent rules yourself"));
    assert!(err.message.contains("nft add rule inet filter input"));
}

#[test]
fn pkexec_runs_with_disabled_internal_agent_and_closed_stdin() {
    let temp = TempDir::new();
    let log = temp.path().join("args.log");
    let log_display = log.display();
    let pkexec = script(
        temp.path(),
        "fake-pkexec",
        &format!(
            "printf '%s\\n' \"$@\" >> \"{log_display}\"\nif [ -t 0 ]; then echo stdin-tty >> \"{log_display}\"; else echo stdin-closed >> \"{log_display}\"; fi\nprintf 'lc_all=%s\\n' \"$LC_ALL\" >> \"{log_display}\"\nexit 0"
        ),
    );
    let helper = fake_helper(temp.path());
    open_with_retry(1, &pkexec, &helper).expect("success must pass");
    let lines = logged(&log);
    assert_eq!(lines[0], "--disable-internal-agent");
    assert!(lines.iter().any(|line| line == "stdin-closed"));
    assert!(!lines.iter().any(|line| line == "stdin-tty"));
    assert!(lines.iter().any(|line| line == "lc_all=C"));
}

#[test]
fn firewall_error_serializes_code_and_message_without_extra_fields() {
    let err = FirewallError::cancelled();
    assert_eq!(err.code, "firewall_cancelled");
    let value = serde_json::to_value(&err).expect("serialize");
    assert_eq!(value["code"], "firewall_cancelled");
    assert!(value["message"].is_string());
    assert_eq!(value.as_object().expect("object").len(), 2);
    assert!(!format!("{err:?}").contains("pin"));
}
