//! `oc-firewall`: minimal privileged helper that opens or closes one
//! console's LAN ports. Its caller and all arguments are untrusted.

mod backend;
mod firewalld;
mod lock;
mod net;
mod ports;
mod raw;
mod runner;
mod sanitize;
mod test_overrides;
mod ufw;

use std::collections::HashSet;

use backend::{detect_backend, detect_close_backend, Backend, OpFailure, OpOutcome};
use ports::parse_console;

pub fn init_process() -> bool {
    sanitize::init_or_report()
}

pub const USAGE: &str = "usage: oc-firewall <command>\n\
\n\
commands:\n\
\x20 help                 show this help\n\
\x20 --version            print the version\n\
\x20 open <n> [<n>...]    allow one console's seven published ports from the LAN subnet\n\
\x20 close <n> [<n>...]   remove this helper's rules for one console\n\
\x20 status <n>           print the console's firewall state as tab-separated fields\n";

enum Parsed {
    Help,
    Version,
    Open(Vec<u32>),
    Close(Vec<u32>),
    Status(u32),
}

pub fn write_stdout(text: &str) {
    write_all_fd(1, text.as_bytes());
}

pub fn write_stderr(text: &str) {
    write_all_fd(2, text.as_bytes());
}

fn write_all_fd(fd: i32, mut bytes: &[u8]) {
    while !bytes.is_empty() {
        let n = unsafe { libc::write(fd, bytes.as_ptr().cast(), bytes.len()) };
        if n > 0 {
            bytes = &bytes[n as usize..];
            continue;
        }
        if n < 0 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
        }
        break;
    }
}

fn parse_args(args: &[String]) -> Result<Parsed, String> {
    let Some(command) = args.first().map(String::as_str) else {
        return Ok(Parsed::Help);
    };
    match command {
        "help" | "--help" | "-h" => {
            if args.len() != 1 {
                return Err(format!("unexpected argument '{}'", args[1]));
            }
            Ok(Parsed::Help)
        }
        "--version" | "-V" => {
            if args.len() != 1 {
                return Err(format!("unexpected argument '{}'", args[1]));
            }
            Ok(Parsed::Version)
        }
        "open" | "close" => parse_console_list(command, &args[1..]),
        "status" => {
            if args.len() != 2 {
                return Err(if args.len() < 2 {
                    "status requires one console number".to_string()
                } else {
                    format!("status takes one console number, got '{}'", args[2])
                });
            }
            Ok(Parsed::Status(parse_console(&args[1])?))
        }
        other => Err(format!("unknown command '{other}'")),
    }
}

fn parse_console_list(command: &str, raw: &[String]) -> Result<Parsed, String> {
    if raw.is_empty() {
        return Err(format!("{command} requires at least one console number"));
    }
    let mut seen = HashSet::new();
    let mut consoles = Vec::new();
    for value in raw {
        let number = parse_console(value)?;
        if seen.insert(number) {
            consoles.push(number);
        }
    }
    if command == "open" {
        Ok(Parsed::Open(consoles))
    } else {
        Ok(Parsed::Close(consoles))
    }
}

fn is_root() -> bool {
    unsafe { libc::geteuid() == 0 }
}

fn allow_nonroot_debug() -> bool {
    #[cfg(debug_assertions)]
    {
        test_overrides::var("OCF_TEST_ALLOW_NONROOT").as_deref() == Some("1")
    }
    #[cfg(not(debug_assertions))]
    {
        false
    }
}

fn usage_error(message: &str) -> i32 {
    write_stderr(&format!("oc-firewall: {message}\n{USAGE}"));
    2
}

fn runtime_error(message: &str) -> i32 {
    write_stderr(&format!("oc-firewall: {message}\n"));
    1
}

pub fn run_args(args: &[String]) -> i32 {
    let parsed = match parse_args(args) {
        Ok(parsed) => parsed,
        Err(message) => return usage_error(&message),
    };
    match parsed {
        Parsed::Help => {
            write_stdout(USAGE);
            0
        }
        Parsed::Version => {
            write_stdout(&format!("oc-firewall {}\n", env!("CARGO_PKG_VERSION")));
            0
        }
        Parsed::Status(console) => run_status(console),
        Parsed::Open(consoles) => run_change(true, &consoles),
        Parsed::Close(consoles) => run_change(false, &consoles),
    }
}

fn run_status(console: u32) -> i32 {
    if !is_root() && !allow_nonroot_debug() {
        return runtime_error_code(
            "status requires root; run through pkexec (pkexec /usr/lib/open-console/oc-firewall status ...)",
            6,
        );
    }
    let subnets = match net::discover_lan_subnets() {
        Ok(subnets) => subnets,
        Err(message) => return runtime_error(&message),
    };
    let backend = match detect_backend() {
        Ok(backend) => backend,
        Err(message) => return runtime_error(&message),
    };
    let (kind, state) = match &backend {
        Backend::None => ("none", "open"),
        Backend::Unmanaged(raw) => (raw.name(), "unmanaged"),
        Backend::Ufw(ufw) => (
            "ufw",
            match ufw.status(console, &subnets) {
                Ok(state) => state,
                Err(message) => return runtime_error(&message),
            },
        ),
        Backend::Firewalld(firewalld) => (
            "firewalld",
            match firewalld.status(console, &subnets) {
                Ok(state) => state,
                Err(message) => return runtime_error(&message),
            },
        ),
        Backend::UfwInactive(_) | Backend::FirewalldAndUfw { .. } | Backend::FirewalldStopped => {
            return runtime_error("inactive firewall backend returned for status")
        }
    };
    write_stdout(&format!(
        "console\t{console}\nbackend\t{kind}\nstate\t{state}\n"
    ));
    0
}

fn runtime_error_code(message: &str, code: i32) -> i32 {
    write_stderr(&format!("oc-firewall: {message}\n"));
    code
}

enum Output {
    Stdout(String),
    Stderr(String),
}

fn write_outputs(outputs: Vec<Output>) {
    for output in outputs {
        match output {
            Output::Stdout(text) => write_stdout(&text),
            Output::Stderr(text) => write_stderr(&text),
        }
    }
}

fn run_change(open: bool, consoles: &[u32]) -> i32 {
    let action = if open { "open" } else { "close" };
    if !is_root() && !allow_nonroot_debug() {
        return runtime_error(&format!(
            "{action} requires root; run through pkexec (pkexec /usr/lib/open-console/oc-firewall {action} ...)"
        ));
    }
    sanitize::block_during_change();
    let subnets = if open {
        match net::discover_lan_subnets() {
            Ok(subnets) => Some(subnets),
            Err(message) => return runtime_error(&message),
        }
    } else {
        // `close` must work with no LAN configured.
        net::discover_lan_subnets().ok()
    };
    let lock = match lock::acquire() {
        Ok(lock) => lock,
        Err(message) => return runtime_error(&message),
    };
    let detected = if open {
        detect_backend()
    } else {
        detect_close_backend()
    };
    let backend = match detected {
        Ok(backend) => backend,
        Err(message) => {
            drop(lock);
            return runtime_error(&message);
        }
    };
    let (code, outputs) = match backend {
        Backend::None => {
            let mut outputs = Vec::new();
            for console in consoles {
                outputs.push(Output::Stdout(format!(
                    "console {console}: no firewall, nothing to do\n"
                )));
            }
            (0, outputs)
        }
        Backend::Unmanaged(raw) => {
            let mut combined = String::new();
            let subnets_slice: &[net::LanSubnet] = subnets.as_deref().unwrap_or(&[]);
            for (i, console) in consoles.iter().enumerate() {
                if i > 0 {
                    combined.push('\n');
                }
                combined.push_str(&raw::unmanaged_message(raw, *console, subnets_slice));
            }
            (
                3,
                vec![Output::Stderr(format!("oc-firewall: {combined}\n"))],
            )
        }
        Backend::Ufw(ufw) | Backend::UfwInactive(ufw) => {
            let kind = "ufw";
            run_console_loop(kind, consoles, |console| {
                if open {
                    let subnets = subnets.as_deref().unwrap_or(&[]);
                    ufw.open(console, subnets).map(|outcome| (outcome, true))
                } else {
                    ufw.close(console).map(|outcome| (outcome, false))
                }
            })
        }
        Backend::Firewalld(firewalld) => {
            let kind = "firewalld";
            let subnets_slice: &[net::LanSubnet] = subnets.as_deref().unwrap_or(&[]);
            run_console_loop(kind, consoles, |console| {
                if open {
                    firewalld
                        .open(console, subnets_slice)
                        .map(|outcome| (outcome, true))
                } else {
                    firewalld.close(console).map(|outcome| (outcome, false))
                }
            })
        }
        Backend::FirewalldAndUfw { ufw, firewalld } => {
            run_console_loop("firewalld", consoles, |console| {
                ufw.close(console)?;
                firewalld.close(console).map(|outcome| (outcome, false))
            })
        }
        Backend::FirewalldStopped => run_console_loop("firewalld", consoles, |console| {
            Err(OpFailure {
                code: 1,
                message: format!(
                    "failed to close console {console}: firewalld is installed but not running; stored permanent tagged rules were not removed or verified"
                ),
            })
        }),
    };
    // Release the lock before writing output, so a caller holding a full
    // stdout pipe cannot block another oc-firewall run.
    drop(lock);
    write_outputs(outputs);
    code
}

fn run_console_loop<F>(kind: &str, consoles: &[u32], mut apply: F) -> (i32, Vec<Output>)
where
    F: FnMut(u32) -> Result<(OpOutcome, bool), OpFailure>,
{
    let mut exit_code = 0;
    let mut any_changed = false;
    let mut outputs = Vec::new();
    for console in consoles {
        match apply(*console) {
            Ok((outcome, is_open)) => {
                if outcome.added > 0 || outcome.removed > 0 {
                    any_changed = true;
                }
                if is_open {
                    let mut detail = if outcome.added == 0 && outcome.removed == 0 {
                        "unchanged".to_string()
                    } else {
                        format!("added {}, removed {}", outcome.added, outcome.removed)
                    };
                    if outcome.satisfied > 0 {
                        detail.push_str(&format!(
                            ", {} already allowed by a user rule",
                            outcome.satisfied
                        ));
                    }
                    outputs.push(Output::Stdout(format!(
                        "console {console}: open ({kind}, {detail})\n"
                    )));
                } else if outcome.removed == 0 {
                    outputs.push(Output::Stdout(format!(
                        "console {console}: closed ({kind}, unchanged)\n"
                    )));
                } else {
                    outputs.push(Output::Stdout(format!(
                        "console {console}: closed ({kind}, removed {})\n",
                        outcome.removed
                    )));
                }
            }
            Err(failure) => {
                outputs.push(Output::Stderr(format!(
                    "oc-firewall: {}\n",
                    failure.message
                )));
                let code = if failure.code == 4 || (any_changed && !matches!(failure.code, 2 | 5)) {
                    4
                } else {
                    failure.code
                };
                if code > exit_code {
                    exit_code = code;
                }
            }
        }
    }
    (exit_code, outputs)
}
