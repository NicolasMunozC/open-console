mod common;

use common::TempDir;
use oc_admin::{
    doctor_binary_path_for_home, run_doctor_with, validate_doctor_binary, DoctorError,
    DOCTOR_BINARY_RELATIVE, DOCTOR_MAX_OUTPUT_BYTES, DOCTOR_MAX_STDERR_BYTES,
};
use std::fs;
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

fn script(dir: &Path, name: &str, mode: u32, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write fake doctor");
    let mut perms = fs::metadata(&path).expect("metadata").permissions();
    perms.set_mode(mode);
    fs::set_permissions(&path, perms).expect("chmod");
    path
}

#[test]
fn production_path_follows_the_installed_unit_home() {
    let path = doctor_binary_path_for_home(Path::new("/home/example"));
    assert_eq!(path, PathBuf::from("/home/example/.local/bin/ocd"));
    assert_eq!(DOCTOR_BINARY_RELATIVE, ".local/bin/ocd");
}

#[test]
fn runs_the_binary_with_the_fixed_doctor_argument_only() {
    let _guard = serial();
    let temp = TempDir::new();
    let log = temp.path().join("args.log");
    let bin = script(
        temp.path(),
        "ocd",
        0o755,
        &format!(
            "printf '%s\\n' \"$#\" > \"{log}\"\nprintf '%s\\n' \"$@\" >> \"{log}\"\nprintf 'ok\\tconfig\\tvalid\\nwarn\\tdaemon\\tstopped\\tstart it\\nfail\\tcdi\\tstale\\tsudo fix\\nskip\\tfirewall_ports\\tnot checked\\tocd check\\n'",
            log = log.display()
        ),
    );

    let run = run_doctor_with(&bin, Duration::from_secs(2)).expect("doctor runs");
    assert_eq!(run.exit_code, Some(0));
    assert_eq!(run.signal, None);
    assert_eq!(
        run.stdout,
        "ok\tconfig\tvalid\nwarn\tdaemon\tstopped\tstart it\nfail\tcdi\tstale\tsudo fix\nskip\tfirewall_ports\tnot checked\tocd check\n"
    );
    assert_eq!(run.stderr, "");
    assert!(!run.stdout_truncated);
    assert!(!run.stderr_truncated);
    let logged = fs::read_to_string(&log).expect("args log");
    let lines: Vec<&str> = logged.lines().collect();
    assert_eq!(lines, vec!["2", "doctor", "--json"]);
}

#[test]
fn exit_one_with_check_lines_and_stderr_is_returned_as_a_run() {
    let _guard = serial();
    let temp = TempDir::new();
    let bin = script(
        temp.path(),
        "ocd",
        0o755,
        "printf 'fail\\tcdi\\tstale\\tsudo fix\\n'\nprintf 'ocd: doctor found 1 failing check\\n' >&2\nexit 1",
    );
    let run = run_doctor_with(&bin, Duration::from_secs(2)).expect("exit 1 is a completed run");
    assert_eq!(run.exit_code, Some(1));
    assert_eq!(run.signal, None);
    assert_eq!(run.stdout, "fail\tcdi\tstale\tsudo fix\n");
    assert_eq!(run.stderr, "ocd: doctor found 1 failing check\n");
}

#[test]
fn a_process_killed_by_a_signal_reports_the_signal() {
    let _guard = serial();
    let temp = TempDir::new();
    let bin = script(temp.path(), "ocd", 0o755, "kill -9 $$");
    let run = run_doctor_with(&bin, Duration::from_secs(2)).expect("signal is a completed run");
    assert_eq!(run.exit_code, None);
    assert_eq!(run.signal, Some(9));
    assert_eq!(run.stdout, "");
}

#[test]
fn missing_non_executable_directory_and_untrusted_binaries_are_refused() {
    let _guard = serial();
    let temp = TempDir::new();

    let missing = temp.path().join("missing-ocd");
    let err = validate_doctor_binary(&missing).expect_err("missing binary");
    assert_eq!(err.code, "doctor_binary_missing");
    assert!(err.message.contains("missing-ocd"));

    let plain = temp.path().join("plain");
    fs::write(&plain, "not executable").expect("write plain");
    let mut perms = fs::metadata(&plain).expect("metadata").permissions();
    perms.set_mode(0o644);
    fs::set_permissions(&plain, perms).expect("chmod plain");
    let err = validate_doctor_binary(&plain).expect_err("not executable");
    assert_eq!(err.code, "doctor_binary_untrusted");
    assert!(err.message.contains("not executable"), "{}", err.message);

    let dir = temp.path().join("dir-ocd");
    fs::create_dir(&dir).expect("mkdir");
    let mut perms = fs::metadata(&dir).expect("metadata").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&dir, perms).expect("chmod dir");
    let err = validate_doctor_binary(&dir).expect_err("directory");
    assert_eq!(err.code, "doctor_binary_untrusted");
    assert!(err.message.contains("regular file"), "{}", err.message);

    let writable = script(temp.path(), "writable-ocd", 0o757, "exit 0");
    let err = validate_doctor_binary(&writable).expect_err("world writable");
    assert_eq!(err.code, "doctor_binary_untrusted");
    assert!(
        err.message.contains("writable by others"),
        "{}",
        err.message
    );

    let err = run_doctor_with(&writable, Duration::from_secs(1)).expect_err("refused before run");
    assert_eq!(err.code, "doctor_binary_untrusted");
    let group = script(temp.path(), "group-writable-ocd", 0o775, "exit 0");
    let err = validate_doctor_binary(&group).expect_err("group writable");
    assert_eq!(err.code, "doctor_binary_untrusted");
    assert!(err.message.contains("group"), "{}", err.message);
    let normal = script(temp.path(), "normal-ocd", 0o755, "exit 0");
    validate_doctor_binary(&normal).expect("755 passes");
}

#[test]
fn an_older_ocd_without_doctor_gets_a_clear_answer() {
    let _guard = serial();
    let temp = TempDir::new();
    let bin = script(
        temp.path(),
        "ocd",
        0o755,
        "echo \"ocd: unknown command 'doctor'\" >&2\necho 'usage: ocd <command>' >&2\nexit 2",
    );
    let err = run_doctor_with(&bin, Duration::from_secs(2)).expect_err("old ocd");
    assert_eq!(err.code, "doctor_unsupported");
    assert!(err.message.contains("doctor"), "{}", err.message);
    assert!(
        err.message.contains("older") || err.message.contains("update"),
        "{}",
        err.message
    );
}

#[test]
fn an_older_ocd_without_json_is_told_it_is_too_old_for_the_button() {
    let _guard = serial();
    let temp = TempDir::new();
    let bin = script(
        temp.path(),
        "ocd",
        0o755,
        "echo 'ocd: doctor takes no arguments' >&2\necho 'usage: ocd <command>' >&2\necho '  doctor      check this PC is ready for Open Console' >&2\nexit 2",
    );
    let err = run_doctor_with(&bin, Duration::from_secs(2)).expect_err("old ocd without --json");
    assert_eq!(err.code, "doctor_unsupported");
    assert!(err.message.contains("--json"), "{}", err.message);
    assert!(err.message.contains("ocd doctor"), "{}", err.message);
    assert!(
        err.message.contains("older") || err.message.contains("update"),
        "{}",
        err.message
    );
}

#[test]
fn other_exits_and_huge_stderr_are_bounded() {
    let _guard = serial();
    let temp = TempDir::new();
    let bin = script(
        temp.path(),
        "ocd",
        0o755,
        "i=0; while [ $i -lt 2000 ]; do printf 'error line %s\\n' \"$i\" >&2; i=$((i+1)); done; exit 3",
    );
    let run = run_doctor_with(&bin, Duration::from_secs(5)).expect("exit 3 is a run");
    assert_eq!(run.exit_code, Some(3));
    assert!(run.stderr_truncated);
    assert!(run.stderr.len() <= DOCTOR_MAX_STDERR_BYTES);
}

#[test]
fn huge_output_is_drained_and_bounded() {
    let _guard = serial();
    let temp = TempDir::new();
    let bin = script(
        temp.path(),
        "ocd",
        0o755,
        "i=0; while [ $i -lt 4000 ]; do printf 'ok\\tconfig\\tline %0600d\\n' \"$i\"; i=$((i+1)); done",
    );
    let started = Instant::now();
    let run = run_doctor_with(&bin, Duration::from_secs(10)).expect("huge output completes");
    assert_eq!(run.exit_code, Some(0));
    assert!(run.stdout_truncated);
    assert!(run.stdout.len() <= DOCTOR_MAX_OUTPUT_BYTES);
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn timeout_kills_and_reaps_a_child_that_ignores_sigterm() {
    let _guard = serial();
    let temp = TempDir::new();
    let pidfile = temp.path().join("doctor.pid");
    let bin = script(
        temp.path(),
        "ocd",
        0o755,
        &format!(
            "trap '' TERM\necho $$ > \"{}\"\nwhile :; do sleep 1; done",
            pidfile.display()
        ),
    );
    let started = Instant::now();
    let err = run_doctor_with(&bin, Duration::from_millis(200)).expect_err("must time out");
    assert_eq!(err.code, "doctor_timeout");
    assert!(err.message.contains("timed out"), "{}", err.message);
    assert!(started.elapsed() < Duration::from_secs(2));
    let pid = fs::read_to_string(&pidfile).expect("pid file");
    let pid = pid.trim();
    let mut gone = false;
    for _ in 0..50 {
        if !Path::new("/proc").join(pid).exists() {
            gone = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(gone, "timed out child {pid} must be killed and reaped");
}

#[test]
fn a_reaped_child_with_a_lingering_descendant_keeps_complete_output() {
    let _guard = serial();
    let temp = TempDir::new();
    let body = "printf '{\"version\":1,\"checks\":[]}'\nsleep 1 &\nexit 0";
    let bin = script(temp.path(), "ocd", 0o755, body);
    let started = Instant::now();
    let run = run_doctor_with(&bin, Duration::from_millis(200)).expect("complete output used");
    assert_eq!(run.stdout, "{\"version\":1,\"checks\":[]}");
    assert!(started.elapsed() < Duration::from_millis(900));
}

#[test]
fn a_reaped_child_with_a_lingering_descendant_says_output_may_be_incomplete() {
    let _guard = serial();
    let temp = TempDir::new();
    let bin = script(
        temp.path(),
        "ocd",
        0o755,
        "printf 'ok\\tconfig\\tvalid\\n'\nsleep 1 &\nexit 0",
    );
    let started = Instant::now();
    let err = run_doctor_with(&bin, Duration::from_millis(200)).expect_err("pipe kept open");
    assert_eq!(err.code, "doctor_timeout_output");
    assert!(err.message.contains("may be incomplete"), "{}", err.message);
    assert!(!err.message.contains("still be running"), "{}", err.message);
    assert!(started.elapsed() < Duration::from_millis(900));
}

#[test]
fn only_one_run_is_allowed_at_a_time() {
    let _guard = serial();
    let temp = TempDir::new();
    let marker = temp.path().join("started");
    let bin = script(
        temp.path(),
        "ocd",
        0o755,
        &format!(
            "echo started > \"{}\"\nsleep 0.3\nprintf 'ok\\tconfig\\tvalid\\n'",
            marker.display()
        ),
    );
    let bin_clone = bin.clone();
    let first = std::thread::spawn(move || run_doctor_with(&bin_clone, Duration::from_secs(2)));
    for _ in 0..100 {
        if marker.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(marker.exists(), "first run should have started");
    let err = run_doctor_with(&bin, Duration::from_secs(2)).expect_err("second run is refused");
    assert_eq!(err.code, "doctor_busy");
    let run = first.join().expect("thread").expect("first run works");
    assert_eq!(run.exit_code, Some(0));
}

#[test]
fn doctor_error_serializes_code_and_message_only() {
    let err = DoctorError::failed("cannot run doctor");
    let value = serde_json::to_value(&err).expect("serialize");
    assert_eq!(value["code"], "doctor_failed");
    assert!(value["message"].is_string());
    assert_eq!(value.as_object().expect("object").len(), 2);
}
