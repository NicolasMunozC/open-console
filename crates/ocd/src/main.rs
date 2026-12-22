//! `ocd`: the Open Console daemon. The implementation lives in the library
//! crate; `main` only hands over the command line.

use std::process::ExitCode;

fn main() -> ExitCode {
    ocd::run_cli(std::env::args().skip(1))
}
