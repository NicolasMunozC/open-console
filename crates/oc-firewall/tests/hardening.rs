mod common;

use common::{stderr, stdout, TestEnv};
use std::time::{Duration, Instant};

#[test]
fn child_tools_get_cleared_env_fixed_cwd_and_umask() {
    let env = TestEnv::new();
    let log = env.path("hardening.log");
    env.install_script(
        "fake-ufw",
        &format!(
            r#"#!/usr/bin/python3
import os, sys
with open({log:?}, "a") as f:
    f.write("ARGV " + repr(sys.argv[1:]) + "\n")
    f.write("CWD " + os.getcwd() + "\n")
    old = os.umask(0o022)
    f.write("UMASK %03o\n" % old)
    for key in ["PATH", "LC_ALL", "LANG", "HOME", "LD_PRELOAD", "OCF_TEST_SUBNETS", "OCF_TEST_UFW"]:
        f.write("%s=%r\n" % (key, os.environ.get(key)))
if sys.argv[1:] == ["status"]:
    print("Status: active")
"#,
            log = log
        ),
    );
    env.write_state("ufw", "active\n");
    let mut cmd = env.command(&["status", "1"]);
    cmd.env("LD_PRELOAD", "/evil/lib.so")
        .env("HOME", "/evil/home")
        .env("LANG", "es_ES.UTF-8")
        .env("LC_ALL", "C.UTF-8");
    let out = cmd.output().expect("run helper");
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = std::fs::read_to_string(&log).expect("read hardening log");
    assert!(text.contains("CWD /\n"), "{text}");
    assert!(text.contains("UMASK 077\n"), "{text}");
    assert!(
        text.contains("PATH='/usr/sbin:/usr/bin:/sbin:/bin'\n"),
        "{text}"
    );
    assert!(text.contains("LC_ALL='C'\n"), "{text}");
    assert!(text.contains("LANG='C'\n"), "{text}");
    assert!(text.contains("HOME=None\n"), "{text}");
    assert!(text.contains("LD_PRELOAD=None\n"), "{text}");
    assert!(text.contains("OCF_TEST_SUBNETS=None\n"), "{text}");
    assert!(text.contains("OCF_TEST_UFW=None\n"), "{text}");
}

#[test]
fn child_tool_timeout_is_enforced_and_kills_tool() {
    let env = TestEnv::new();
    env.install_script(
        "fake-ufw",
        "#!/bin/sh\nsleep 30\nprintf 'Status: active\\n'\n",
    );
    let started = Instant::now();
    let out = env.run_with(&["status", "1"], &[("OCF_TEST_TIMEOUT_MS", "150")]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    let err = stderr(&out);
    assert!(
        err.contains("timed out") || err.contains("timeout"),
        "{err}"
    );
    assert!(stdout(&out).is_empty());
}

#[test]
fn child_tool_output_is_bounded() {
    let env = TestEnv::new();
    env.install_script(
        "fake-ufw",
        "#!/usr/bin/python3\nimport sys\nsys.stdout.write('A' * (2 * 1024 * 1024))\n",
    );
    let out = env.run(&["status", "1"]);
    assert_eq!(out.status.code(), Some(1));
    let err = stderr(&out);
    assert!(
        err.contains("too much output") || err.contains("output limit"),
        "{err}"
    );
}

#[test]
fn lock_holder_blocks_concurrent_run() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    env.write_state("ufw", "active\n");
    let lock = env.lock_path();
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock)
        .expect("open lock");
    use std::os::unix::io::AsRawFd;
    let rc = unsafe { libc_flock(file.as_raw_fd(), 2 | 4) }; // LOCK_EX | LOCK_NB
    assert_eq!(rc, 0, "test could not lock");
    let started = Instant::now();
    let out = env.run_with(&["open", "1"], &[("OCF_TEST_LOCK_TIMEOUT_MS", "150")]);
    assert_eq!(out.status.code(), Some(1));
    assert!(started.elapsed() < Duration::from_secs(3));
    let err = stderr(&out);
    assert!(err.contains("lock"), "{err}");
    assert_eq!(env.read_state("ufw"), "active\n");
    // release lock and retry succeeds
    unsafe { libc_flock(file.as_raw_fd(), 8) };
    let out = env.run(&["open", "1"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
}

extern "C" {
    fn flock(fd: i32, operation: i32) -> i32;
}

unsafe fn libc_flock(fd: i32, op: i32) -> i32 {
    flock(fd, op)
}
