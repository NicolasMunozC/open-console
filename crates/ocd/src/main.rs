//! `ocd`: the Open Console daemon.
//!
//! Phase 1 scaffold: only `--version` and `help`. Slots, profiles, the
//! library and the local API land in later tasks (see
//! `odd/tasks/phase-1-remote-session.md`).

use std::process::ExitCode;

const USAGE: &str = "usage: ocd <command>\n\
\n\
commands:\n\
\x20 help        show this help\n\
\x20 --version   print the version\n";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--version") | Some("-V") => {
            println!("ocd {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        None | Some("help") | Some("--help") | Some("-h") => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprint!("ocd: unknown command '{other}'\n{USAGE}");
            ExitCode::from(2)
        }
    }
}
