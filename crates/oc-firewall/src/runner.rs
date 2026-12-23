use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use crate::test_overrides;

pub const MAX_OUTPUT_BYTES: usize = 256 * 1024;
const FIXED_PATH: &str = "/usr/sbin:/usr/bin:/sbin:/bin";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

pub struct Output {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug)]
pub enum RunError {
    NotFound,
    Io(String),
    Timeout(Duration),
    OutputTooLarge,
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RunError::NotFound => write!(f, "tool not found"),
            RunError::Io(msg) => write!(f, "{msg}"),
            RunError::Timeout(after) => write!(
                f,
                "tool timed out after {} ms and was killed",
                after.as_millis()
            ),
            RunError::OutputTooLarge => write!(
                f,
                "tool produced too much output (limit {MAX_OUTPUT_BYTES} bytes)"
            ),
        }
    }
}

pub fn command_timeout() -> Duration {
    if let Some(ms) = test_overrides::var("OCF_TEST_TIMEOUT_MS") {
        if let Ok(ms) = ms.parse::<u64>() {
            if ms > 0 {
                return Duration::from_millis(ms);
            }
        }
    }
    DEFAULT_TIMEOUT
}

fn read_bounded<R: Read + Send + 'static>(
    mut stream: R,
    over_tx: mpsc::Sender<()>,
) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut kept = Vec::new();
        let mut chunk = [0u8; 4096];
        let mut reported = false;
        loop {
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    if kept.len() < MAX_OUTPUT_BYTES {
                        let room = MAX_OUTPUT_BYTES - kept.len();
                        let take = room.min(n);
                        kept.extend_from_slice(&chunk[..take]);
                        if take < n && !reported {
                            reported = true;
                            let _ = over_tx.send(());
                        }
                    } else if !reported {
                        reported = true;
                        let _ = over_tx.send(());
                    }
                }
                Err(_) => break,
            }
        }
        kept
    })
}

pub fn run_tool(program: &Path, args: &[&str], timeout: Duration) -> Result<Output, RunError> {
    let mut cmd = Command::new(program);
    cmd.args(args);
    cmd.env_clear();
    cmd.env("PATH", FIXED_PATH);
    cmd.env("LC_ALL", "C");
    cmd.env("LANG", "C");
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    unsafe {
        cmd.pre_exec(|| {
            if libc::setpgid(0, 0) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            let mut empty: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut empty);
            libc::sigprocmask(libc::SIG_SETMASK, &empty, std::ptr::null_mut());
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
            Ok(())
        });
    }
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Err(RunError::NotFound),
        Err(err) => {
            return Err(RunError::Io(format!(
                "cannot run '{}': {err}",
                program.display()
            )))
        }
    };
    let pid = child.id() as i32;
    let stdout_pipe = child.stdout.take().expect("piped stdout");
    let stderr_pipe = child.stderr.take().expect("piped stderr");
    let (over_tx, over_rx) = mpsc::channel::<()>();
    let out_thread = read_bounded(stdout_pipe, over_tx.clone());
    let err_thread = read_bounded(stderr_pipe, over_tx);
    let deadline = Instant::now() + timeout;
    let status = loop {
        if over_rx.try_recv().is_ok() {
            kill_group(pid);
            let _ = child.wait();
            let _ = out_thread.join();
            let _ = err_thread.join();
            return Err(RunError::OutputTooLarge);
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(err) => {
                kill_group(pid);
                let _ = child.wait();
                let _ = out_thread.join();
                let _ = err_thread.join();
                return Err(RunError::Io(format!(
                    "waiting for '{}' failed: {err}",
                    program.display()
                )));
            }
        }
        if Instant::now() >= deadline {
            kill_group(pid);
            let _ = child.wait();
            let _ = out_thread.join();
            let _ = err_thread.join();
            return Err(RunError::Timeout(timeout));
        }
        thread::sleep(Duration::from_millis(2));
    };
    let stdout = out_thread.join().unwrap_or_default();
    let stderr = err_thread.join().unwrap_or_default();
    if over_rx.try_recv().is_ok() {
        return Err(RunError::OutputTooLarge);
    }
    Ok(Output {
        code: status.code(),
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    })
}

fn kill_group(pid: i32) {
    unsafe {
        libc::kill(-pid, libc::SIGKILL);
        libc::kill(pid, libc::SIGKILL);
    }
}
