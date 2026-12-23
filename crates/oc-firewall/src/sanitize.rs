//! Reset inherited process state before doing any privileged work.
//!
//! A caller (pkexec wraps the helper, but the invoking session controls the
//! limits, signal mask, ignored dispositions and terminal job control) can
//! otherwise make firewall tools silently skip persistence or make the helper
//! die halfway through a transaction.

use crate::write_stderr;

const FSIZE: u64 = 64 * 1024 * 1024;
const FSIZE_MIN: u64 = 1024 * 1024;
const CPU: u64 = 120;
const CPU_MIN: u64 = 10;
const AS: u64 = 1024 * 1024 * 1024;
const AS_MIN: u64 = 64 * 1024 * 1024;
const NOFILE: u64 = 1024;
const NOFILE_MIN: u64 = 64;
const NPROC: u64 = 16384;
const NPROC_MIN: u64 = 16;

fn set_limit(
    resource: libc::__rlimit_resource_t,
    desired: u64,
    minimum: u64,
    name: &str,
) -> Result<(), String> {
    let mut current = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    let rc = unsafe { libc::getrlimit(resource, &mut current) };
    if rc != 0 {
        return Err(format!(
            "cannot read {name} limit: {}",
            std::io::Error::last_os_error()
        ));
    }
    let desired = desired as libc::rlim_t;
    let minimum = minimum as libc::rlim_t;
    let target = libc::rlimit {
        rlim_cur: desired,
        rlim_max: desired,
    };
    let rc = unsafe { libc::setrlimit(resource, &target) };
    if rc == 0 {
        return Ok(());
    }
    let err = std::io::Error::last_os_error();
    // The hard limit may have been lowered by an unprivileged caller and we
    // may not hold CAP_SYS_RESOURCE to raise it. Use the largest usable value
    // if it is still sane, otherwise refuse to continue rather than change the
    // firewall with a limit that can silently truncate persistence files.
    if current.rlim_max >= minimum {
        let clamped_soft = desired.min(current.rlim_max);
        let fallback = libc::rlimit {
            rlim_cur: clamped_soft,
            rlim_max: current.rlim_max,
        };
        if unsafe { libc::setrlimit(resource, &fallback) } == 0 {
            return Ok(());
        }
    }
    Err(format!("cannot reset inherited {name} limit: {err}"))
}

fn reset_limits() -> Result<(), String> {
    set_limit(libc::RLIMIT_FSIZE, FSIZE, FSIZE_MIN, "file size")?;
    set_limit(libc::RLIMIT_CPU, CPU, CPU_MIN, "CPU time")?;
    set_limit(libc::RLIMIT_AS, AS, AS_MIN, "address space")?;
    set_limit(libc::RLIMIT_NOFILE, NOFILE, NOFILE_MIN, "open files")?;
    set_limit(libc::RLIMIT_NPROC, NPROC, NPROC_MIN, "process count")?;
    let core = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    let rc = unsafe { libc::setrlimit(libc::RLIMIT_CORE, &core) };
    if rc != 0 && std::io::Error::last_os_error().raw_os_error() != Some(libc::EPERM) {
        return Err(format!(
            "cannot reset inherited core limit: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

fn reset_signals() {
    let mut empty: libc::sigset_t = unsafe { std::mem::zeroed() };
    unsafe {
        libc::sigemptyset(&mut empty);
        libc::sigprocmask(libc::SIG_SETMASK, &empty, std::ptr::null_mut());
    }
    for sig in 1..=64 {
        if sig == libc::SIGKILL || sig == libc::SIGSTOP {
            continue;
        }
        let mut old: libc::sigaction = unsafe { std::mem::zeroed() };
        let mut new: libc::sigaction = unsafe { std::mem::zeroed() };
        if unsafe { libc::sigaction(sig, std::ptr::null(), &mut old) } != 0 {
            continue;
        }
        if old.sa_sigaction != libc::SIG_IGN {
            continue;
        }
        new.sa_sigaction = libc::SIG_DFL;
        unsafe {
            libc::sigemptyset(&mut new.sa_mask);
            libc::sigaction(sig, &new, std::ptr::null_mut());
        }
    }
}

/// Move out of the terminal's foreground process group/session when possible
/// so job-control stops (Ctrl-Z, SIGTTIN/SIGTTOU) do not interrupt a mutation.
fn detach_terminal() {
    let rc = unsafe { libc::setsid() };
    if rc < 0 {
        unsafe {
            libc::setpgid(0, 0);
        }
    }
}

pub fn init_process() -> Result<(), String> {
    reset_limits()?;
    reset_signals();
    detach_terminal();
    Ok(())
}

/// Block termination and job-control signals while a change is in progress.
/// Pending signals are never consumed: the helper finishes the run (including
/// rollback on failure) and exits with its own status.
pub fn block_during_change() {
    let mut set: libc::sigset_t = unsafe { std::mem::zeroed() };
    unsafe {
        libc::sigemptyset(&mut set);
        for sig in [
            libc::SIGINT,
            libc::SIGTERM,
            libc::SIGHUP,
            libc::SIGQUIT,
            libc::SIGTSTP,
            libc::SIGTTIN,
            libc::SIGTTOU,
        ] {
            libc::sigaddset(&mut set, sig);
        }
        libc::sigprocmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
    }
}

pub fn init_or_report() -> bool {
    match init_process() {
        Ok(()) => true,
        Err(message) => {
            write_stderr(&format!("oc-firewall: {message}\n"));
            false
        }
    }
}
