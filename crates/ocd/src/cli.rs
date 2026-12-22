use crate::config::{config_path_from_env, load_config};
use crate::console::{add_console, remove_console, SystemPortProbe};
use crate::error::OcdError;
use crate::profile::add_profile;
use std::path::Path;
use std::process::ExitCode;

pub const USAGE: &str = "usage: ocd <command>\n\
\n\
commands:\n\
\x20 help        show this help\n\
\x20 --version   print the version\n\
\x20 profile add <id> --name <name> --home <dir>\n\
\x20             register an existing directory as a profile\n\
\x20 profile list\n\
\x20 console add [--name <name>]\n\
\x20 console list\n\
\x20 console remove <n>\n";

pub fn run_cli<I>(args: I) -> ExitCode
where
    I: IntoIterator<Item = String>,
{
    let args: Vec<String> = args.into_iter().collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            match &err {
                OcdError::Usage(message) => eprint!("ocd: {message}\n{USAGE}"),
                OcdError::Failure(message) => eprintln!("ocd: {message}"),
            }
            ExitCode::from(err.exit_code())
        }
    }
}

fn run(args: &[String]) -> Result<(), OcdError> {
    match args.first().map(String::as_str) {
        Some("--version") | Some("-V") => {
            println!("ocd {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        None | Some("help") | Some("--help") | Some("-h") => {
            print!("{USAGE}");
            Ok(())
        }
        Some("profile") => run_profile(&args[1..]),
        Some("console") => run_console(&args[1..]),
        Some(other) => Err(OcdError::usage(format!("unknown command '{other}'"))),
    }
}

fn run_profile(args: &[String]) -> Result<(), OcdError> {
    match args.first().map(String::as_str) {
        Some("add") => profile_add(&args[1..]),
        Some("list") => {
            if args.len() != 1 {
                return Err(OcdError::usage("profile list takes no arguments"));
            }
            let path = config_path_from_env()?;
            let config = load_config(&path)?;
            for profile in &config.profiles {
                let mark = if config.owner.as_deref() == Some(profile.id.as_str()) {
                    "*"
                } else {
                    "-"
                };
                println!(
                    "{}\t{}\t{}\t{}",
                    profile.id,
                    profile.name,
                    mark,
                    profile.home.display()
                );
            }
            Ok(())
        }
        None => Err(OcdError::usage("missing profile subcommand")),
        Some(other) => Err(OcdError::usage(format!(
            "unknown profile subcommand '{other}'"
        ))),
    }
}

fn profile_add(args: &[String]) -> Result<(), OcdError> {
    let mut id: Option<String> = None;
    let mut name: Option<String> = None;
    let mut home: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        match arg.as_str() {
            "--name" => {
                let value = args
                    .get(i + 1)
                    .ok_or_else(|| OcdError::usage("option '--name' requires a value"))?;
                if name.replace(value.clone()).is_some() {
                    return Err(OcdError::usage("option '--name' given twice"));
                }
                i += 2;
            }
            "--home" => {
                let value = args
                    .get(i + 1)
                    .ok_or_else(|| OcdError::usage("option '--home' requires a value"))?;
                if home.replace(value.clone()).is_some() {
                    return Err(OcdError::usage("option '--home' given twice"));
                }
                i += 2;
            }
            _ if arg.starts_with("--") => {
                return Err(OcdError::usage(format!("unknown option '{arg}'")));
            }
            _ => {
                if id.replace(arg.clone()).is_some() {
                    return Err(OcdError::usage(format!("unexpected argument '{arg}'")));
                }
                i += 1;
            }
        }
    }
    let id = id.ok_or_else(|| OcdError::usage("missing profile id"))?;
    let name = name.ok_or_else(|| OcdError::usage("missing required option '--name'"))?;
    let home = home.ok_or_else(|| OcdError::usage("missing required option '--home'"))?;
    let config_path = config_path_from_env()?;
    let added = add_profile(&config_path, &id, &name, Path::new(&home))?;
    if added.became_owner {
        println!("added profile '{}' (library owner)", added.profile.id);
    } else {
        println!("added profile '{}'", added.profile.id);
    }
    Ok(())
}

fn run_console(args: &[String]) -> Result<(), OcdError> {
    match args.first().map(String::as_str) {
        Some("add") => console_add(&args[1..]),
        Some("list") => {
            if args.len() != 1 {
                return Err(OcdError::usage("console list takes no arguments"));
            }
            let path = config_path_from_env()?;
            let config = load_config(&path)?;
            for console in &config.consoles {
                println!("{}\t{}\t{}", console.index, console.name, console.port);
            }
            Ok(())
        }
        Some("remove") => console_remove(&args[1..]),
        None => Err(OcdError::usage("missing console subcommand")),
        Some(other) => Err(OcdError::usage(format!(
            "unknown console subcommand '{other}'"
        ))),
    }
}

fn console_add(args: &[String]) -> Result<(), OcdError> {
    let mut name: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        match arg.as_str() {
            "--name" => {
                let value = args
                    .get(i + 1)
                    .ok_or_else(|| OcdError::usage("option '--name' requires a value"))?;
                if name.replace(value.clone()).is_some() {
                    return Err(OcdError::usage("option '--name' given twice"));
                }
                i += 2;
            }
            _ if arg.starts_with("--") => {
                return Err(OcdError::usage(format!("unknown option '{arg}'")));
            }
            _ => return Err(OcdError::usage(format!("unexpected argument '{arg}'"))),
        }
    }
    let path = config_path_from_env()?;
    let probe = SystemPortProbe;
    let console = add_console(&path, name.as_deref(), &probe, |skip| {
        eprintln!(
            "ocd: console {} skipped: port {} is busy",
            skip.index, skip.port
        );
    })?;
    println!(
        "added console {} (port {}): {}",
        console.index, console.port, console.name
    );
    Ok(())
}

fn console_remove(args: &[String]) -> Result<(), OcdError> {
    if args.is_empty() {
        return Err(OcdError::usage("console remove requires a console number"));
    }
    if args.len() > 1 {
        return Err(OcdError::usage("console remove takes one console number"));
    }
    let raw = &args[0];
    let index: u32 = raw
        .parse()
        .map_err(|_| OcdError::usage(format!("invalid console number '{raw}'")))?;
    if index == 0 {
        return Err(OcdError::usage("console number must be 1 or greater"));
    }
    let path = config_path_from_env()?;
    let removed = remove_console(&path, index)?;
    println!("removed console {}", removed.index);
    Ok(())
}
