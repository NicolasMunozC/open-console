//! Manual read-only listing of a Steam root or single library directory.
//!
//! Usage: `cargo run -p oc-steam --example list -- <path>`

use std::process::ExitCode;

use oc_steam::{scan, InstalledApp};

const USAGE: &str = "usage: list <steam-root-or-library>\n";

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let Some(path) = args.next() else {
        eprint!("{USAGE}");
        return ExitCode::from(2);
    };
    if args.next().is_some() {
        eprint!("{USAGE}");
        return ExitCode::from(2);
    }

    let listing = match scan(&path) {
        Ok(listing) => listing,
        Err(err) => {
            eprintln!("list: {err}");
            return ExitCode::from(1);
        }
    };

    for app in &listing.games {
        print_app("game", app);
    }
    for app in &listing.tools {
        print_app("tool", app);
    }
    for warning in &listing.warnings {
        eprintln!("warning: {warning}");
    }
    println!(
        "total: games={} tools={} warnings={}",
        listing.games.len(),
        listing.tools.len(),
        listing.warnings.len()
    );
    ExitCode::SUCCESS
}

fn print_app(kind: &str, app: &InstalledApp) {
    println!(
        "{kind}\t{}\t{}\tinstalldir={}\tbuild={}\tsize={}\tfully_installed={}",
        app.appid, app.name, app.installdir, app.build_id, app.size_on_disk, app.fully_installed
    );
}
