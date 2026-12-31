mod common;

use common::TempDir;
use oc_admin::{
    execute_doctor_action_with, execute_doctor_action_with_kill, ActionError, ActionPrograms,
    ActionResult, CONSOLE_FIREWALL_HELPER_PATH, CONSOLE_FIREWALL_PKEXEC_PATH, MODPROBE_PATH,
    NVIDIA_CTK_PATH, SYSTEMCTL_PATH,
};
use serde_json::json;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

fn serial() -> MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|err| err.into_inner())
}

fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write fake script");
    let mut perms = fs::metadata(&path).expect("metadata").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&path, perms).expect("chmod");
    path
}

fn logging_lines(log: &Path) -> String {
    let escaped = log.display().to_string();
    format!(
        "{{\n  printf 'BEGIN\\n'\n  for a in \"$@\"; do printf '%s\\n' \"$a\"; done\n  printf 'END\\n'\n}} >> '{escaped}'\n"
    )
}

fn calls(log: &Path) -> Vec<Vec<String>> {
    let text = match fs::read_to_string(log) {
        Ok(text) => text,
        Err(_) => return Vec::new(),
    };
    let mut calls = Vec::new();
    let mut current: Option<Vec<String>> = None;
    for line in text.lines() {
        match line {
            "BEGIN" => current = Some(Vec::new()),
            "END" => {
                if let Some(call) = current.take() {
                    calls.push(call);
                }
            }
            arg => {
                if let Some(call) = current.as_mut() {
                    call.push(arg.to_string());
                }
            }
        }
    }
    calls
}

fn executable(dir: &Path, name: &str) -> PathBuf {
    script(dir, name, "exit 0")
}

fn programs(temp: &TempDir, pkexec: &Path, systemctl: &Path) -> ActionPrograms {
    let helper = executable(temp.path(), "oc-firewall");
    let modprobe = executable(temp.path(), "modprobe");
    let nvidia_ctk = executable(temp.path(), "nvidia-ctk");
    ActionPrograms {
        pkexec: pkexec.to_path_buf(),
        firewall_helper: helper,
        systemctl: systemctl.to_path_buf(),
        modprobe,
        nvidia_ctk,
        timeout: Duration::from_secs(2),
    }
}

fn busy_error(err: &ActionError) -> bool {
    err.code == "action_not_started"
        && (err.message.contains("Text file busy") || err.message.contains("os error 26"))
}

fn execute_retry(
    action: &serde_json::Value,
    programs: &ActionPrograms,
) -> Result<ActionResult, ActionError> {
    for attempt in 0..40 {
        match execute_doctor_action_with(action, programs) {
            Err(err) if busy_error(&err) && attempt < 39 => {
                std::thread::sleep(Duration::from_millis(5));
            }
            other => return other,
        }
    }
    unreachable!("retry loop returns on last attempt")
}

fn pkexec_script(dir: &Path, log: &Path, body: &str) -> PathBuf {
    script(dir, "pkexec", &format!("{}{body}", logging_lines(log)))
}

fn systemctl_script(dir: &Path, log: &Path, body: &str) -> PathBuf {
    script(dir, "systemctl", &format!("{}{body}", logging_lines(log)))
}

#[test]
fn production_programs_are_fixed_absolute_paths() {
    assert_eq!(CONSOLE_FIREWALL_PKEXEC_PATH, "/usr/bin/pkexec");
    assert_eq!(
        CONSOLE_FIREWALL_HELPER_PATH,
        "/usr/lib/open-console/oc-firewall"
    );
    assert_eq!(SYSTEMCTL_PATH, "/usr/bin/systemctl");
    assert_eq!(MODPROBE_PATH, "/usr/bin/modprobe");
    assert_eq!(NVIDIA_CTK_PATH, "/usr/bin/nvidia-ctk");
    let production = ActionPrograms::production();
    assert_eq!(production.pkexec, PathBuf::from("/usr/bin/pkexec"));
    assert_eq!(
        production.firewall_helper,
        PathBuf::from("/usr/lib/open-console/oc-firewall")
    );
    assert_eq!(production.systemctl, PathBuf::from("/usr/bin/systemctl"));
    assert_eq!(production.modprobe, PathBuf::from("/usr/bin/modprobe"));
    assert_eq!(production.nvidia_ctk, PathBuf::from("/usr/bin/nvidia-ctk"));
    assert_eq!(production.timeout, oc_admin::ACTION_TIMEOUT);
}

#[test]
fn invalid_or_unknown_actions_are_refused_without_running_anything() {
    let _guard = serial();
    let temp = TempDir::new();
    let pkexec_log = temp.path().join("pkexec.log");
    let systemctl_log = temp.path().join("systemctl.log");
    let pkexec = pkexec_script(temp.path(), &pkexec_log, "exit 0");
    let systemctl = systemctl_script(temp.path(), &systemctl_log, "exit 0");
    let programs = programs(&temp, &pkexec, &systemctl);

    let bad = [
        json!(null),
        json!("service_start"),
        json!({}),
        json!({"id": 7}),
        json!({"id": "shell", "command": "rm -rf /"}),
        json!({"id": "firewall_check"}),
        json!({"id": "firewall_check", "consoles": []}),
        json!({"id": "firewall_check", "consoles": [0]}),
        json!({"id": "firewall_check", "consoles": [9]}),
        json!({"id": "firewall_check", "consoles": [1, 1]}),
        json!({"id": "firewall_check", "consoles": [1, "2"]}),
        json!({"id": "firewall_check", "consoles": [1.5]}),
        json!({"id": "firewall_check", "consoles": [1, 2, 3, 4, 5, 6, 7, 8, 1]}),
        json!({"id": "firewall_check", "consoles": [1], "extra": true}),
        json!({"id": "firewall_check", "consoles": [1], "output": "/etc/cdi/nvidia.yaml"}),
        json!({"id": "firewall_open", "consoles": [1], "program": "/bin/sh"}),
        json!({"id": "service_start", "consoles": [1]}),
        json!({"id": "modprobe_nvidia", "program": "/bin/sh"}),
        json!({"id": "modprobe_uhid", "env": "X=1"}),
        json!({"id": "avahi_start", "args": ["--now"]}),
        json!({"id": "cdi_generate"}),
        json!({"id": "cdi_generate_other"}),
        json!({"id": "cdi_generate_etc_yaml", "output": "/etc/cdi/nvidia.yaml"}),
        json!({"id": "cdi_generate_run_yaml", "output": "/var/run/cdi/nvidia.yaml"}),
        json!({"id": "cdi_generate_etc_yaml", "consoles": [1]}),
        json!({"id": "cdi_generate_etc_yaml", "extra": 1}),
        json!({"id": "service_start", "enable": true}),
        json!({"id": "service_enable", "now": true}),
    ];
    for action in bad {
        let err = execute_retry(&action, &programs)
            .expect_err(&format!("action {action} must be refused"));
        assert_eq!(err.code, "invalid_action", "{action}: {err:?}");
        assert!(!err.message.is_empty(), "{action}");
    }
    assert!(calls(&pkexec_log).is_empty());
    assert!(calls(&systemctl_log).is_empty());
}

#[test]
fn firewall_check_uses_pkexec_status_per_console_and_reports_states() {
    let _guard = serial();
    let temp = TempDir::new();
    let log = temp.path().join("pkexec.log");
    let pkexec = pkexec_script(
        temp.path(),
        &log,
        r#"case "$3:$4" in
  status:1) printf 'console\t1\nbackend\tufw\nstate\topen\n' ;;
  status:2) printf 'console\t2\nbackend\tufw\nstate\tclosed\n' ;;
  *) printf 'unexpected args\n' >&2; exit 9 ;;
esac"#,
    );
    let systemctl = executable(temp.path(), "systemctl");
    let programs = programs(&temp, &pkexec, &systemctl);
    let result = execute_retry(
        &json!({"id": "firewall_check", "consoles": [2, 1]}),
        &programs,
    )
    .expect("check succeeds");
    assert_eq!(
        serde_json::to_value(&result).expect("serialize"),
        json!({
            "kind": "firewall_status",
            "consoles": [
                {"console": 1, "state": "open"},
                {"console": 2, "state": "closed"}
            ]
        })
    );
    assert_eq!(
        calls(&log),
        vec![
            vec![
                "--disable-internal-agent".to_string(),
                programs.firewall_helper.display().to_string(),
                "status".to_string(),
                "1".to_string()
            ],
            vec![
                "--disable-internal-agent".to_string(),
                programs.firewall_helper.display().to_string(),
                "status".to_string(),
                "2".to_string()
            ],
        ]
    );
}

#[test]
fn firewall_check_without_a_state_is_an_error() {
    let _guard = serial();
    let temp = TempDir::new();
    let log = temp.path().join("pkexec.log");
    let pkexec = pkexec_script(temp.path(), &log, "printf 'console\\t1\\n'");
    let systemctl = executable(temp.path(), "systemctl");
    let programs = programs(&temp, &pkexec, &systemctl);
    let err = execute_retry(&json!({"id": "firewall_check", "consoles": [1]}), &programs)
        .expect_err("missing state must fail");
    assert_eq!(err.code, "action_failed", "{err:?}");
    assert!(err.message.contains("console 1"), "{}", err.message);
}

#[test]
fn firewall_check_cancelled_midway_keeps_partial_results() {
    let _guard = serial();
    let temp = TempDir::new();
    let log = temp.path().join("pkexec.log");
    let pkexec = pkexec_script(
        temp.path(),
        &log,
        r#"case "$4" in
  1) printf 'console\t1\nbackend\tufw\nstate\topen\n' ;;
  2) printf 'authorization cancelled' >&2; exit 126 ;;
  *) printf 'should not run console %s\n' "$4" >&2; exit 9 ;;
esac"#,
    );
    let systemctl = executable(temp.path(), "systemctl");
    let programs = programs(&temp, &pkexec, &systemctl);
    let err = execute_retry(
        &json!({"id": "firewall_check", "consoles": [1, 2, 3]}),
        &programs,
    )
    .expect_err("cancelled midway");
    assert_eq!(err.code, "action_cancelled", "{err:?}");
    let value = serde_json::to_value(&err).expect("serialize");
    assert_eq!(value["code"], "action_cancelled");
    assert_eq!(
        value["partial"],
        json!({
            "kind": "firewall_status",
            "consoles": [{"console": 1, "state": "open"}],
            "not_checked": [2, 3]
        })
    );
    assert_eq!(calls(&log).len(), 2);
}

#[test]
fn firewall_open_multiple_consoles_uses_one_pkexec_call() {
    let _guard = serial();
    let temp = TempDir::new();
    let log = temp.path().join("pkexec.log");
    let pkexec = pkexec_script(temp.path(), &log, "printf 'opened\\n'");
    let systemctl = executable(temp.path(), "systemctl");
    let programs = programs(&temp, &pkexec, &systemctl);
    let result = execute_retry(
        &json!({"id": "firewall_open", "consoles": [3, 1, 2]}),
        &programs,
    )
    .expect("open succeeds");
    assert_eq!(
        serde_json::to_value(&result).expect("serialize"),
        json!({"kind": "firewall_opened", "consoles": [1, 2, 3]})
    );
    assert_eq!(
        calls(&log),
        vec![vec![
            "--disable-internal-agent".to_string(),
            programs.firewall_helper.display().to_string(),
            "open".to_string(),
            "1".to_string(),
            "2".to_string(),
            "3".to_string(),
        ]]
    );
}

#[test]
fn firewall_helper_missing_never_runs_pkexec() {
    let _guard = serial();
    let temp = TempDir::new();
    let log = temp.path().join("pkexec.log");
    let pkexec = pkexec_script(temp.path(), &log, "exit 0");
    let systemctl = executable(temp.path(), "systemctl");
    let mut programs = programs(&temp, &pkexec, &systemctl);
    programs.firewall_helper = temp.path().join("missing-helper");
    for action in [
        json!({"id": "firewall_check", "consoles": [1]}),
        json!({"id": "firewall_open", "consoles": [1]}),
    ] {
        let err = execute_retry(&action, &programs).expect_err("missing helper");
        assert_eq!(err.code, "action_helper_missing", "{action}: {err:?}");
        assert!(err.message.contains("/usr/lib/open-console/oc-firewall"));
    }
    assert!(calls(&log).is_empty());
}

#[test]
fn pkexec_exit_codes_map_to_distinct_clear_errors() {
    let _guard = serial();
    let cases = [
        (126, "prompt-dismissed-detail", "action_cancelled"),
        (
            127,
            "Error executing command as another user: No authentication agent found.",
            "action_no_agent",
        ),
        (
            127,
            "Error executing command as another user: Not authorized",
            "action_not_authorized",
        ),
        (1, "boom-detail", "action_failed"),
    ];
    for (code, stderr, expected) in cases {
        let temp = TempDir::new();
        let log = temp.path().join("pkexec.log");
        let escaped = stderr.replace('\'', "'\\''");
        let pkexec = pkexec_script(
            temp.path(),
            &log,
            &format!("printf '%s' '{escaped}' >&2\nexit {code}"),
        );
        let systemctl = executable(temp.path(), "systemctl");
        let programs = programs(&temp, &pkexec, &systemctl);
        let err =
            execute_retry(&json!({"id": "modprobe_nvidia"}), &programs).expect_err("must fail");
        assert_eq!(err.code, expected, "exit {code}: {err:?}");
        if expected == "action_failed" {
            assert!(err.message.contains("boom-detail"), "{}", err.message);
        } else if expected == "action_cancelled" {
            assert!(!err.message.contains("prompt-dismissed-detail"));
        }
    }
}

#[test]
fn missing_pkexec_reports_not_started() {
    let _guard = serial();
    let temp = TempDir::new();
    let systemctl = executable(temp.path(), "systemctl");
    let missing = temp.path().join("missing-pkexec");
    let programs = programs(&temp, &missing, &systemctl);
    let err =
        execute_retry(&json!({"id": "modprobe_uhid"}), &programs).expect_err("missing pkexec");
    assert_eq!(err.code, "action_not_started");
    assert!(err.message.contains("pkexec"), "{}", err.message);
}

#[test]
fn timeout_reports_unknown_outcome_and_stops_quickly() {
    let _guard = serial();
    let temp = TempDir::new();
    let log = temp.path().join("pkexec.log");
    let pkexec = pkexec_script(temp.path(), &log, "sleep 30");
    let systemctl = executable(temp.path(), "systemctl");
    let mut programs = programs(&temp, &pkexec, &systemctl);
    programs.timeout = Duration::from_millis(150);
    let started = Instant::now();
    let err = execute_retry(&json!({"id": "firewall_open", "consoles": [1]}), &programs)
        .expect_err("must time out");
    assert_eq!(err.code, "action_timeout", "{err:?}");
    assert!(err.message.contains("unknown"), "{}", err.message);
    assert!(started.elapsed() < Duration::from_secs(3));

    // A timeout must still release the guard for the next action once stopped.
    let quick = executable(temp.path(), "quick-pkexec");
    let mut quick_programs = programs.clone();
    quick_programs.pkexec = quick;
    let mut ok = false;
    for _ in 0..100 {
        match execute_retry(&json!({"id": "modprobe_nvidia"}), &quick_programs) {
            Ok(_) => {
                ok = true;
                break;
            }
            Err(err) if err.code == "action_busy" => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(err) => panic!("unexpected error after timeout: {err:?}"),
        }
    }
    assert!(ok, "guard must be released after a timeout");
}

#[test]
fn guard_is_released_when_the_caller_goes_away_while_an_action_waits() {
    let _guard = serial();
    let temp = TempDir::new();
    let log = temp.path().join("pkexec.log");
    let started = temp.path().join("started");
    let done = temp.path().join("done");
    let pkexec = pkexec_script(
        temp.path(),
        &log,
        &format!(
            "printf 'started\\n' > '{}'\nsleep 0.2\nprintf 'done\\n' > '{}'\nexit 0",
            started.display(),
            done.display()
        ),
    );
    let systemctl = executable(temp.path(), "systemctl");
    let programs = programs(&temp, &pkexec, &systemctl);
    let first = programs.clone();
    let handle =
        std::thread::spawn(move || execute_retry(&json!({"id": "modprobe_nvidia"}), &first));
    for _ in 0..200 {
        if started.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(started.exists(), "first action must be running");
    drop(handle);
    for _ in 0..200 {
        if done.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(done.exists(), "first action completed without its caller");
    let mut ok = false;
    for _ in 0..100 {
        match execute_retry(&json!({"id": "service_start"}), &programs) {
            Ok(_) => {
                ok = true;
                break;
            }
            Err(err) if err.code == "action_busy" => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(err) => panic!("unexpected error after dropped caller: {err:?}"),
        }
    }
    assert!(ok, "next run must not see a stuck guard");
}

#[test]
fn second_click_while_an_action_is_running_is_refused_as_busy() {
    let _guard = serial();
    let temp = TempDir::new();
    let log = temp.path().join("pkexec.log");
    let marker = temp.path().join("started");
    let pkexec = pkexec_script(
        temp.path(),
        &log,
        &format!(
            "printf 'started\\n' > '{}'\nsleep 0.4\nexit 0",
            marker.display()
        ),
    );
    let systemctl = executable(temp.path(), "systemctl");
    let programs = programs(&temp, &pkexec, &systemctl);
    let first = programs.clone();
    let handle =
        std::thread::spawn(move || execute_retry(&json!({"id": "modprobe_nvidia"}), &first));
    for _ in 0..200 {
        if marker.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(marker.exists(), "first action must be running");
    let second = execute_retry(&json!({"id": "service_start"}), &programs)
        .expect_err("second action must be refused while busy");
    assert_eq!(second.code, "action_busy", "{second:?}");
    let first_result = handle.join().expect("join").expect("first action works");
    assert_eq!(
        serde_json::to_value(first_result).expect("serialize"),
        json!({"kind": "done"})
    );
    assert_eq!(calls(&log).len(), 1);
    // After the first action finishes the guard is free for the next run.
    let next = execute_retry(&json!({"id": "service_start"}), &programs)
        .expect("next action after busy one works");
    assert_eq!(
        serde_json::to_value(next).expect("serialize"),
        json!({"kind": "done"})
    );
}

#[test]
fn non_firewall_pkexec_actions_use_fixed_programs_and_arguments() {
    let _guard = serial();
    let temp = TempDir::new();
    let log = temp.path().join("pkexec.log");
    let pkexec = pkexec_script(temp.path(), &log, "printf 'ok\\n'");
    let systemctl = executable(temp.path(), "systemctl");
    let programs = programs(&temp, &pkexec, &systemctl);
    let cdi_case = |id: &str, output: &str| {
        (
            json!({"id": id}),
            vec![
                "--disable-internal-agent".to_string(),
                programs.nvidia_ctk.display().to_string(),
                "cdi".to_string(),
                "generate".to_string(),
                format!("--output={output}"),
            ],
        )
    };
    let cases: Vec<(serde_json::Value, Vec<String>)> = vec![
        (
            json!({"id": "modprobe_nvidia"}),
            vec![
                "--disable-internal-agent".to_string(),
                programs.modprobe.display().to_string(),
                "nvidia".to_string(),
            ],
        ),
        (
            json!({"id": "modprobe_uhid"}),
            vec![
                "--disable-internal-agent".to_string(),
                programs.modprobe.display().to_string(),
                "uhid".to_string(),
            ],
        ),
        (
            json!({"id": "avahi_start"}),
            vec![
                "--disable-internal-agent".to_string(),
                programs.systemctl.display().to_string(),
                "enable".to_string(),
                "--now".to_string(),
                "avahi-daemon".to_string(),
            ],
        ),
        cdi_case("cdi_generate_etc_yaml", "/etc/cdi/nvidia.yaml"),
        cdi_case("cdi_generate_run_yaml", "/var/run/cdi/nvidia.yaml"),
        cdi_case("cdi_generate_etc_json", "/etc/cdi/nvidia.json"),
        cdi_case("cdi_generate_run_json", "/var/run/cdi/nvidia.json"),
    ];
    for (action, expected_args) in cases {
        let _ = fs::remove_file(&log);
        let result = execute_retry(&action, &programs).expect("action succeeds");
        assert_eq!(
            serde_json::to_value(result).expect("serialize"),
            json!({"kind": "done"})
        );
        assert_eq!(calls(&log), vec![expected_args], "{action}");
    }
}

#[test]
fn service_start_runs_user_systemctl_without_pkexec() {
    let _guard = serial();
    let temp = TempDir::new();
    let pkexec_log = temp.path().join("pkexec.log");
    let systemctl_log = temp.path().join("systemctl.log");
    let pkexec = pkexec_script(temp.path(), &pkexec_log, "exit 0");
    let systemctl = systemctl_script(temp.path(), &systemctl_log, "printf 'ok\\n'");
    let programs_ok = programs(&temp, &pkexec, &systemctl);
    let result = execute_retry(&json!({"id": "service_start"}), &programs_ok)
        .expect("service start succeeds");
    assert_eq!(
        serde_json::to_value(result).expect("serialize"),
        json!({"kind": "done"})
    );
    assert_eq!(
        calls(&systemctl_log),
        vec![vec![
            "--user".to_string(),
            "start".to_string(),
            "ocd.service".to_string(),
        ]]
    );
    let _ = fs::remove_file(&systemctl_log);
    let enabled = execute_retry(&json!({"id": "service_enable"}), &programs_ok)
        .expect("service enable succeeds");
    assert_eq!(
        serde_json::to_value(enabled).expect("serialize"),
        json!({"kind": "done"})
    );
    assert_eq!(
        calls(&systemctl_log),
        vec![vec![
            "--user".to_string(),
            "enable".to_string(),
            "--now".to_string(),
            "ocd.service".to_string(),
        ]]
    );
    assert!(calls(&pkexec_log).is_empty());

    let failing = systemctl_script(
        temp.path(),
        &systemctl_log,
        "printf 'user bus unavailable\\n' >&2\nexit 1",
    );
    let programs_fail = programs(&temp, &pkexec, &failing);
    let err = execute_retry(&json!({"id": "service_enable"}), &programs_fail)
        .expect_err("systemctl failure");
    assert_eq!(err.code, "action_failed", "{err:?}");
    assert!(
        err.message.contains("user bus unavailable"),
        "{}",
        err.message
    );

    let missing = temp.path().join("missing-systemctl");
    let programs_missing = programs(&temp, &pkexec, &missing);
    let err = execute_retry(&json!({"id": "service_enable"}), &programs_missing)
        .expect_err("missing systemctl");
    assert_eq!(err.code, "action_not_started", "{err:?}");
    assert!(err.message.contains("systemctl"), "{}", err.message);
}

#[test]
fn direct_systemctl_timeout_is_bounded_and_reported() {
    let _guard = serial();
    let temp = TempDir::new();
    let pkexec = executable(temp.path(), "pkexec");
    let systemctl_log = temp.path().join("systemctl.log");
    let systemctl = systemctl_script(temp.path(), &systemctl_log, "sleep 30");
    let mut programs = programs(&temp, &pkexec, &systemctl);
    programs.timeout = Duration::from_millis(150);
    let started = Instant::now();
    let err = execute_retry(&json!({"id": "service_start"}), &programs).expect_err("must time out");
    assert_eq!(err.code, "action_timeout", "{err:?}");
    assert!(err.message.contains("systemctl"), "{}", err.message);
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[test]
fn action_error_serializes_code_and_message_only() {
    let err = oc_admin::parse_doctor_action(&json!({})).expect_err("missing id");
    assert_eq!(err.code, "invalid_action");
    let value = serde_json::to_value(&err).expect("serialize");
    assert_eq!(value["code"], "invalid_action");
    assert!(value["message"].is_string());
    assert_eq!(value.as_object().expect("object").len(), 2);
}

#[test]
fn timed_out_process_group_keeps_the_global_slot_until_the_group_ends() {
    let _guard = serial();
    let temp = TempDir::new();
    let systemctl = executable(temp.path(), "systemctl");
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    let kill_child = |pid: u32| {
        // SAFETY: signals only the fake pkexec process started by this test.
        if unsafe { kill(pid as i32, 9) } == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    };
    let branches = [
        ("direct", json!({"id": "modprobe_nvidia"})),
        (
            "firewall_check",
            json!({"id": "firewall_check", "consoles": [1]}),
        ),
        (
            "firewall_open",
            json!({"id": "firewall_open", "consoles": [1]}),
        ),
    ];
    for (name, first) in branches {
        let slow_pkexec = script(temp.path(), &format!("pkexec-{name}"), "sleep 1 &\nwait");
        let quick_pkexec = script(temp.path(), &format!("quick-{name}"), "exit 0");
        let mut slow = programs(&temp, &slow_pkexec, &systemctl);
        slow.timeout = Duration::from_millis(100);
        let mut quick = slow.clone();
        quick.pkexec = quick_pkexec;
        quick.timeout = Duration::from_secs(2);
        let err =
            execute_doctor_action_with_kill(&first, &slow, &kill_child).expect_err("must time out");
        assert_eq!(err.code, "action_timeout", "{name}: {err:?}");
        let next = [
            json!({"id": "firewall_open", "consoles": [2]}),
            json!({"id": "modprobe_nvidia"}),
        ];
        for second in &next {
            let refused = execute_retry(second, &quick)
                .expect_err("second action must be refused until the group ends");
            assert_eq!(refused.code, "action_busy", "{name} {second}: {refused:?}");
        }
        for second in &next {
            let mut allowed = false;
            for _ in 0..100 {
                match execute_retry(second, &quick) {
                    Ok(_) => {
                        allowed = true;
                        break;
                    }
                    Err(err) if err.code == "action_busy" => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    Err(err) => panic!("{name} {second}: unexpected error: {err:?}"),
                }
            }
            assert!(
                allowed,
                "{name} {second}: slot must release after the group ends"
            );
        }
    }
}
