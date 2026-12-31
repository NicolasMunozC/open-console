use crate::client::{
    admin_call, admin_call_if_running, admin_call_unbounded, admin_response, error_message,
    is_success, parse_admin_body,
};
use crate::config::{config_path_from_env, data_dir_from_env, load_config};
use crate::console::{
    add_console, base_port, block_for_base, ephemeral_range_note_for_block, remove_console,
    SystemPortProbe, MAX_CONSOLE_INDEX,
};
use crate::daemon::run_serve;
use crate::error::OcdError;
use crate::firewall::{self, FirewallVerb};
use crate::local_game::{
    add_local_game, confirm_local_game, record_local_game_test_result, remove_local_game,
    validate_game_id, LocalGameInput,
};
use crate::profile::add_profile;
use serde_json::{json, Value};
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;

pub const USAGE: &str = "usage: ocd <command>\n\
\n\
commands:\n\
\x20 help        show this help\n\
\x20 --version   print the version\n\
\x20 serve       run the daemon\n\
\x20 status      show daemon status\n\
\x20 doctor [--json]\n\
\x20             check this PC is ready for Open Console\n\
\x20 profile add <id> --name <name> [--home <dir>]\n\
\x20             register a profile; without --home create its private folder\n\
\x20 profile list\n\
\x20 profile import-saves <profile> <source> <game> [--replace] [--from <dir>]\n\
\x20             copy the PC's Proton prefix into the profile's lib-upper layer\n\
\x20             (local games resolve their PC prefix automatically; --from overrides it;\n\
\x20             games inside a Steam prefix skip the game folder and link it)\n\
\x20 profile saves <profile>\n\
\x20             list profile lib-upper save data and PC import availability\n\
\x20 game add <id> --name <name> --dir <dir> --exe <relative path>\n\
\x20             [--proton <tool>] [--arg <a>]... [--no-args] [--no-conhost|--conhost]\n\
\x20             add a non-Steam game from a folder on the PC (ready now);\n\
\x20             --proton \"\" explicitly selects the PC default\n\
\x20 game confirm <id> --name <name> --dir <dir> --exe <relative path>\n\
\x20             [--proton <tool>] [--arg <a>]... [--no-args] [--no-conhost|--conhost]\n\
\x20             [--from <detected-id>] [--edit]\n\
\x20             confirm a detected game as pending until a test works;\n\
\x20             with --edit update a configured game (--conhost turns\n\
\x20             off --no-conhost); --proton \"\" explicitly selects the PC default\n\
\x20 game list\n\
\x20 game rescan\n\
\x20             rescan Steam non-Steam shortcuts (read-only); detected\n\
\x20             entries also print their launch options and --arg values\n\
\x20 game test <id> --console <n> --profile <profile>\n\
\x20             test launch a pending game on a running console\n\
\x20 game test-ok <id>\n\
\x20             approve a launched test (requires the running daemon)\n\
\x20 game test-fail <id> [--reason <text>]\n\
\x20             report the test launch result\n\
\x20 game remove <id>\n\
\x20 console add [--name <name>] [--no-firewall]\n\
\x20 console list\n\
\x20 console remove <n> [--no-firewall]\n\
\x20 console firewall <n> open|close|status\n\
\x20 console start <n>\n\
\x20 console stop <n>\n\
\x20 console recheck <n>\n\
\x20 console pair <n> <pin> [--name <name>] [--request <id>] [--replace]\n\
\x20             approve a waiting Moonlight pairing request\n\
\x20 console pair <n> --list\n\
\x20             list Moonlight pairing requests waiting for a PIN\n\
\x20 console devices <n>\n\
\x20             list devices paired to a console\n\
\x20 console unpair <n> <device id>\n\
\x20 console unpair <n> --all\n\
\x20             unpair one device or all devices from a console\n\
\x20 session pick <n> <profile>\n\
\x20 session release <n>\n\
\x20 session launch <n> <source> <id>\n\
\x20 session close-game <n>\n\
\x20 games       list installed games\n";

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
        Some("serve") => {
            if args.len() != 1 {
                return Err(OcdError::usage("serve takes no arguments"));
            }
            run_serve()
        }
        Some("status") => {
            if args.len() != 1 {
                return Err(OcdError::usage("status takes no arguments"));
            }
            cli_status()
        }
        Some("doctor") => {
            // crates/ocd/src/doctor.rs: `pub fn run_doctor(json: bool)`.
            const HUMAN_OUTPUT: bool = false;
            const JSON_OUTPUT: bool = true;
            match args.len() {
                1 => crate::doctor::run_doctor(HUMAN_OUTPUT),
                2 if args[1] == "--json" => crate::doctor::run_doctor(JSON_OUTPUT),
                _ => Err(OcdError::usage("doctor takes no arguments")),
            }
        }
        Some("games") => {
            if args.len() != 1 {
                return Err(OcdError::usage("games takes no arguments"));
            }
            cli_games()
        }
        Some("game") => run_game(&args[1..]),
        Some("profile") => run_profile(&args[1..]),
        Some("console") => run_console(&args[1..]),
        Some("session") => run_session(&args[1..]),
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
                println!(
                    "{}\t{}\t{}",
                    profile.id,
                    profile.name,
                    profile.home.display()
                );
            }
            Ok(())
        }
        Some("import-saves") => profile_import_saves(&args[1..]),
        Some("saves") => profile_saves(&args[1..]),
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
    let body = match &home {
        Some(home) => json!({"id": id, "name": name, "home": home}).to_string(),
        None => json!({"id": id, "name": name}).to_string(),
    };
    if admin_call_if_running("POST", "/config/profiles", Some(&body))?.is_some() {
        println!("added profile '{id}'");
        return Ok(());
    }
    let config_path = config_path_from_env()?;
    let added = add_profile(&config_path, &id, &name, home.as_deref().map(Path::new))?;
    println!("added profile '{}'", added.profile.id);
    Ok(())
}

fn profile_import_saves(args: &[String]) -> Result<(), OcdError> {
    let mut replace = false;
    let mut from: Option<String> = None;
    let mut positional = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        match arg.as_str() {
            "--replace" => {
                if replace {
                    return Err(OcdError::usage("option '--replace' given twice"));
                }
                replace = true;
                i += 1;
            }
            "--from" => {
                let value = args
                    .get(i + 1)
                    .ok_or_else(|| OcdError::usage("option '--from' requires a value"))?;
                if from.replace(value.clone()).is_some() {
                    return Err(OcdError::usage("option '--from' given twice"));
                }
                i += 2;
            }
            other if other.starts_with("--") => {
                return Err(OcdError::usage(format!("unknown option '{other}'")));
            }
            other => {
                positional.push(other.to_string());
                i += 1;
            }
        }
    }
    if positional.len() != 3 {
        return Err(OcdError::usage(
            "usage: ocd profile import-saves <profile> <source> <game> [--replace] [--from <dir>]",
        ));
    }
    let profile = &positional[0];
    let source = &positional[1];
    let game = &positional[2];
    if source != "local" && from.is_some() {
        return Err(OcdError::usage(
            "option '--from' is only valid for a local game",
        ));
    }
    let body = json!({
        "source": source,
        "id": game,
        "replace": replace,
        "from": from,
        "client_pid": std::process::id(),
    })
    .to_string();
    println!("importing saves for profile '{profile}' from {source}:{game}...");
    let _ = std::io::stdout().flush();
    let value = admin_call_unbounded(
        "POST",
        &format!("/profiles/{profile}/import-saves"),
        Some(&body),
    )?;
    let imported = value.get("imported").cloned().unwrap_or(Value::Null);
    let id = imported.get("id").and_then(Value::as_str).unwrap_or(game);
    let imported_source = imported
        .get("source")
        .and_then(Value::as_str)
        .unwrap_or(source);
    let files = imported.get("files").and_then(Value::as_u64).unwrap_or(0);
    let symlinks = imported
        .get("symlinks")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let bytes = imported.get("bytes").and_then(Value::as_u64).unwrap_or(0);
    println!(
        "imported {imported_source}:{id} into profile '{profile}' ({files} files, {symlinks} symlinks, {bytes} bytes)"
    );
    if let Some(backup) = imported.get("backup").and_then(Value::as_str) {
        println!("previous data moved aside to {backup}");
    }
    if let Some(skipped) = imported.get("skipped").and_then(Value::as_array) {
        for entry in skipped {
            let kind = entry
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("special");
            let path = entry.get("path").and_then(Value::as_str).unwrap_or("");
            eprintln!("ocd: warning: skipped {kind} '{path}'");
        }
    }
    Ok(())
}

fn profile_saves(args: &[String]) -> Result<(), OcdError> {
    if args.len() != 1 {
        return Err(OcdError::usage("usage: ocd profile saves <profile>"));
    }
    let profile = &args[0];
    let value = match admin_call_if_running("GET", &format!("/profiles/{profile}/saves"), None)? {
        Some(value) => value,
        None => local_profile_saves(profile)?,
    };
    if let Some(games) = value.get("games").and_then(Value::as_array) {
        for game in games {
            let name = game.get("name").and_then(Value::as_str).unwrap_or("");
            let source = game.get("source").and_then(Value::as_str).unwrap_or("");
            let id = game.get("id").and_then(Value::as_str).unwrap_or("");
            let size = game.get("size").and_then(Value::as_u64).unwrap_or(0);
            let pc = if game
                .get("pc_has_data")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                "yes"
            } else {
                "no"
            };
            println!("{name}\t{source}\t{id}\t{size}\t{pc}");
        }
    }
    Ok(())
}

fn local_profile_saves(profile: &str) -> Result<Value, OcdError> {
    let path = config_path_from_env()?;
    let config = load_config(&path)?;
    if !config.profiles.iter().any(|entry| entry.id == profile) {
        return Err(OcdError::failure(format!(
            "profile '{profile}' does not exist"
        )));
    }
    let data_dir = data_dir_from_env()?;
    let library = config.steamapps_path()?;
    let listing = crate::saves::list_profile_saves(&data_dir, &library, profile, &config.games)
        .map_err(|err| OcdError::failure(err.to_string()))?;
    Ok(json!({
        "profile": listing.profile,
        "games": listing.games.iter().map(|game| {
            let mut object = json!({
                "name": game.name,
                "source": game.source,
                "id": game.id,
                "size": game.size,
                "in_profile": game.in_profile,
                "pc_has_data": game.pc_has_data,
            });
            if let Some(status) = game.pc_status {
                object["pc_status"] = json!(status.as_str());
                object["pc_candidates"] = json!(game
                    .pc_candidates
                    .iter()
                    .map(|candidate| candidate.to_json())
                    .collect::<Vec<_>>());
            }
            object
        }).collect::<Vec<_>>(),
    }))
}

fn run_game(args: &[String]) -> Result<(), OcdError> {
    match args.first().map(String::as_str) {
        Some("add") => game_add(&args[1..]),
        Some("confirm") => game_confirm(&args[1..]),
        Some("list") => {
            if args.len() != 1 {
                return Err(OcdError::usage("game list takes no arguments"));
            }
            let path = config_path_from_env()?;
            let config = load_config(&path)?;
            for game in crate::local_provider::local_game_summaries(&config) {
                print_local_summary(&game);
            }
            Ok(())
        }
        Some("rescan") => {
            if args.len() != 1 {
                return Err(OcdError::usage("game rescan takes no arguments"));
            }
            if let Some(value) = admin_call_if_running("POST", "/games/rescan", None)? {
                if let Some(games) = value.get("games").and_then(Value::as_array) {
                    for game in games {
                        if game.get("source").and_then(Value::as_str) == Some("local") {
                            print_local_value(game);
                        }
                    }
                }
                return Ok(());
            }
            let path = config_path_from_env()?;
            let config = load_config(&path)?;
            for game in crate::local_provider::local_game_summaries(&config) {
                print_local_summary(&game);
            }
            Ok(())
        }
        Some("test") => game_test(&args[1..]),
        Some("test-ok") => game_test_result(&args[1..], true),
        Some("test-fail") => game_test_result(&args[1..], false),
        Some("remove") => {
            if args.len() != 2 {
                return Err(OcdError::usage("usage: ocd game remove <id>"));
            }
            let id = &args[1];
            validate_game_id(id).map_err(OcdError::Failure)?;
            if admin_call_if_running("DELETE", &format!("/config/games/{id}"), None)?.is_some() {
                println!("removed game '{id}'");
                return Ok(());
            }
            let path = config_path_from_env()?;
            let removed = remove_local_game(&path, id)?;
            println!("removed game '{}'", removed);
            Ok(())
        }
        None => Err(OcdError::usage("missing game subcommand")),
        Some(other) => Err(OcdError::usage(format!(
            "unknown game subcommand '{other}'"
        ))),
    }
}

fn sanitize_reason(reason: &str) -> String {
    reason.replace(['\n', '\r'], " ")
}

struct LocalGameRow<'a> {
    id: &'a str,
    name: &'a str,
    dir: &'a str,
    exe: &'a str,
    proton: &'a str,
    state: &'a str,
    reason: Option<&'a str>,
    detected: bool,
    launch_options: Option<&'a str>,
    args: Option<&'a [String]>,
}

fn print_local_row(row: LocalGameRow<'_>) {
    let mut line = format!(
        "{}\t{}\t{}\t{}\t{}",
        row.id, row.name, row.dir, row.exe, row.proton
    );
    if row.state != "ready" {
        line.push('\t');
        line.push_str(row.state);
        if let Some(reason) = row.reason {
            line.push('\t');
            line.push_str(&sanitize_reason(reason));
        }
    }
    if row.detected {
        line.push_str("\tdetected");
    }
    println!("{line}");
    if let Some(options) = row.launch_options {
        if !options.is_empty() {
            let (shown, escaped) = crate::text::escape_terminal_controls(options);
            if escaped {
                println!(
                    "  launch_options: {shown}  (control characters escaped; this text is not the exact value)"
                );
            } else {
                println!("  launch_options: {shown}");
            }
        }
    }
    if let Some(args) = row.args {
        if !args.is_empty() {
            if args.iter().any(|arg| arg.chars().any(char::is_control)) {
                println!(
                    "  args: arguments contain control characters; values are not offered for copying, fill them in by hand"
                );
            } else {
                let rendered = args
                    .iter()
                    .map(|arg| format!("--arg {}", crate::text::shell_quote(arg)))
                    .collect::<Vec<_>>()
                    .join(" ");
                println!("  args: {rendered}");
            }
        }
    }
}

fn print_local_summary(game: &crate::providers::GameSummary) {
    let dir = game
        .dir
        .as_ref()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| "-".to_string());
    let exe = game.exe.as_deref().unwrap_or("-");
    let proton = game.proton.as_deref().unwrap_or("-");
    print_local_row(LocalGameRow {
        id: &game.id,
        name: &game.name,
        dir: &dir,
        exe,
        proton,
        state: &game.state,
        reason: game.reason.as_deref(),
        detected: game.detected,
        launch_options: game.launch_options.as_deref(),
        args: game.detected.then_some(game.args.as_deref()).flatten(),
    });
}

fn print_local_value(game: &Value) {
    let id = game.get("id").and_then(Value::as_str).unwrap_or("");
    let name = game.get("name").and_then(Value::as_str).unwrap_or("");
    let dir = game.get("dir").and_then(Value::as_str).unwrap_or("-");
    let exe = game.get("exe").and_then(Value::as_str).unwrap_or("-");
    let proton = game.get("proton").and_then(Value::as_str).unwrap_or("-");
    let state = game.get("state").and_then(Value::as_str).unwrap_or("ready");
    let reason = game.get("reason").and_then(Value::as_str);
    let detected = game
        .get("detected")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let launch_options = game.get("launch_options").and_then(Value::as_str);
    let args: Option<Vec<String>> = game.get("args").and_then(Value::as_array).map(|values| {
        values
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect()
    });
    print_local_row(LocalGameRow {
        id,
        name,
        dir,
        exe,
        proton,
        state,
        reason,
        detected,
        launch_options,
        args: detected.then_some(args.as_deref()).flatten(),
    });
}

fn parse_local_game_input(args: &[String]) -> Result<LocalGameInput, OcdError> {
    let mut id: Option<String> = None;
    let mut name: Option<String> = None;
    let mut dir: Option<String> = None;
    let mut exe: Option<String> = None;
    let mut proton: Option<String> = None;
    let mut game_args: Option<Vec<String>> = None;
    let mut no_args = false;
    let mut no_conhost = false;
    let mut conhost = false;
    let mut no_conhost_value: Option<bool> = None;
    let mut from: Option<String> = None;
    let mut edit = false;
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        let take_value = |option: &str| -> Result<String, OcdError> {
            let value = args
                .get(i + 1)
                .ok_or_else(|| OcdError::usage(format!("option '{option}' requires a value")))?;
            Ok(value.clone())
        };
        match arg.as_str() {
            "--name" => {
                let value = take_value("--name")?;
                if name.replace(value).is_some() {
                    return Err(OcdError::usage("option '--name' given twice"));
                }
                i += 2;
            }
            "--dir" => {
                let value = take_value("--dir")?;
                if dir.replace(value).is_some() {
                    return Err(OcdError::usage("option '--dir' given twice"));
                }
                i += 2;
            }
            "--exe" => {
                let value = take_value("--exe")?;
                if exe.replace(value).is_some() {
                    return Err(OcdError::usage("option '--exe' given twice"));
                }
                i += 2;
            }
            "--proton" => {
                let value = take_value("--proton")?;
                if proton.replace(value).is_some() {
                    return Err(OcdError::usage("option '--proton' given twice"));
                }
                i += 2;
            }
            "--arg" => {
                if no_args {
                    return Err(OcdError::usage(
                        "option '--arg' cannot be combined with '--no-args'",
                    ));
                }
                let value = take_value("--arg")?;
                game_args.get_or_insert_with(Vec::new).push(value);
                i += 2;
            }
            "--no-args" => {
                if no_args {
                    return Err(OcdError::usage("option '--no-args' given twice"));
                }
                if game_args.is_some() {
                    return Err(OcdError::usage(
                        "option '--no-args' cannot be combined with '--arg'",
                    ));
                }
                no_args = true;
                game_args = Some(Vec::new());
                i += 1;
            }
            "--from" => {
                let value = take_value("--from")?;
                if value.trim().is_empty() {
                    return Err(OcdError::usage(
                        "option '--from' requires a non-empty detected shortcut id",
                    ));
                }
                if from.replace(value).is_some() {
                    return Err(OcdError::usage("option '--from' given twice"));
                }
                i += 2;
            }
            "--no-conhost" => {
                if no_conhost {
                    return Err(OcdError::usage("option '--no-conhost' given twice"));
                }
                if conhost {
                    return Err(OcdError::usage(
                        "option '--no-conhost' cannot be combined with '--conhost'",
                    ));
                }
                no_conhost = true;
                no_conhost_value = Some(true);
                i += 1;
            }
            "--conhost" => {
                if conhost {
                    return Err(OcdError::usage("option '--conhost' given twice"));
                }
                if no_conhost {
                    return Err(OcdError::usage(
                        "option '--conhost' cannot be combined with '--no-conhost'",
                    ));
                }
                conhost = true;
                no_conhost_value = Some(false);
                i += 1;
            }
            "--edit" => {
                if edit {
                    return Err(OcdError::usage("option '--edit' given twice"));
                }
                edit = true;
                i += 1;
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
    let id = id.ok_or_else(|| OcdError::usage("missing game id"))?;
    let name = name.ok_or_else(|| OcdError::usage("missing required option '--name'"))?;
    let dir = dir.ok_or_else(|| OcdError::usage("missing required option '--dir'"))?;
    let exe = exe.ok_or_else(|| OcdError::usage("missing required option '--exe'"))?;
    Ok(LocalGameInput {
        id,
        name,
        dir,
        exe,
        args: game_args,
        proton,
        no_conhost: no_conhost_value,
        from,
        edit,
    })
}

fn game_add(args: &[String]) -> Result<(), OcdError> {
    let input = parse_local_game_input(args)?;
    if input.from.is_some() {
        return Err(OcdError::usage(
            "option '--from' is only valid for game confirm",
        ));
    }
    if input.edit {
        return Err(OcdError::usage(
            "option '--edit' is only valid for game confirm",
        ));
    }
    let id = input.id.clone();
    let mut body = json!({
        "id": input.id,
        "name": input.name,
        "dir": input.dir,
        "exe": input.exe,
        "proton": input.proton,
        "no_conhost": input.no_conhost.unwrap_or(false),
    });
    if let Some(args) = &input.args {
        body["args"] = json!(args);
    }
    let body = body.to_string();
    if admin_call_if_running("POST", "/config/games", Some(&body))?.is_some() {
        println!("added game '{id}'");
        return Ok(());
    }
    let path = config_path_from_env()?;
    let added = add_local_game(&path, input)?;
    println!("added game '{}'", added.id);
    Ok(())
}

fn game_confirm(args: &[String]) -> Result<(), OcdError> {
    let input = parse_local_game_input(args)?;
    let id = input.id.clone();
    let mut body = json!({
        "id": input.id,
        "name": input.name,
        "dir": input.dir,
        "exe": input.exe,
        "proton": input.proton,
        "from": input.from,
    });
    if let Some(no_conhost) = input.no_conhost {
        body["no_conhost"] = json!(no_conhost);
    }
    if input.edit {
        body["edit"] = json!(true);
    }
    if let Some(args) = &input.args {
        body["args"] = json!(args);
    }
    let body = body.to_string();
    if let Some(value) = admin_call_if_running("POST", "/config/games/confirm", Some(&body))? {
        if value.get("unchanged").and_then(Value::as_bool) == Some(true) {
            println!("game '{id}' is unchanged");
        } else if value.pointer("/game/state").and_then(Value::as_str) == Some("ready") {
            println!("updated game '{id}' (ready)");
        } else {
            println!("confirmed game '{id}' (pending test)");
        }
        if let Some(warning) = value.get("warning").and_then(Value::as_str) {
            println!("warning: {warning}");
        }
        if let Some(hint) = value.get("hint").and_then(Value::as_str) {
            println!("hint: {hint}");
        }
        return Ok(());
    }
    let path = config_path_from_env()?;
    let outcome = confirm_local_game(&path, input)?;
    if outcome.unchanged {
        println!("game '{}' is unchanged", outcome.game.id);
    } else if outcome.game.state.as_str() == "ready" {
        println!("updated game '{}' (ready)", outcome.game.id);
    } else {
        println!("confirmed game '{}' (pending test)", outcome.game.id);
    }
    if let Some(warning) = &outcome.warning {
        println!("warning: {warning}");
    }
    if let Some(hint) = outcome.hint_message() {
        println!("hint: {hint}");
    }
    Ok(())
}

fn game_test(args: &[String]) -> Result<(), OcdError> {
    let mut id: Option<String> = None;
    let mut console: Option<String> = None;
    let mut profile: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        let take_value = |option: &str| -> Result<String, OcdError> {
            let value = args
                .get(i + 1)
                .ok_or_else(|| OcdError::usage(format!("option '{option}' requires a value")))?;
            Ok(value.clone())
        };
        match arg.as_str() {
            "--console" => {
                let value = take_value("--console")?;
                if console.replace(value).is_some() {
                    return Err(OcdError::usage("option '--console' given twice"));
                }
                i += 2;
            }
            "--profile" => {
                let value = take_value("--profile")?;
                if profile.replace(value).is_some() {
                    return Err(OcdError::usage("option '--profile' given twice"));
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
    let id = id.ok_or_else(|| OcdError::usage("missing game id"))?;
    let console_raw =
        console.ok_or_else(|| OcdError::usage("missing required option '--console'"))?;
    let console: u32 = console_raw
        .parse()
        .map_err(|_| OcdError::usage(format!("invalid console number '{console_raw}'")))?;
    if console == 0 {
        return Err(OcdError::usage("console number must be 1 or greater"));
    }
    let profile = profile.ok_or_else(|| OcdError::usage("missing required option '--profile'"))?;
    validate_game_id(&id).map_err(OcdError::Failure)?;
    let body = json!({ "profile": profile }).to_string();
    let value = admin_call(
        "POST",
        &format!("/consoles/{console}/games/{id}/test"),
        Some(&body),
    )?;
    let profile = value
        .pointer("/test_launch/profile")
        .and_then(Value::as_str)
        .unwrap_or(&profile);
    println!("started test launch for game '{id}' on console {console} with profile '{profile}'");
    Ok(())
}

fn game_test_result(args: &[String], worked: bool) -> Result<(), OcdError> {
    let mut id: Option<String> = None;
    let mut reason: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        match arg.as_str() {
            "--reason" if !worked => {
                let value = args
                    .get(i + 1)
                    .ok_or_else(|| OcdError::usage("option '--reason' requires a value"))?;
                if reason.replace(value.clone()).is_some() {
                    return Err(OcdError::usage("option '--reason' given twice"));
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
    let id = id.ok_or_else(|| OcdError::usage("missing game id"))?;
    validate_game_id(&id).map_err(OcdError::Failure)?;
    let body = if worked {
        json!({ "worked": true })
    } else if let Some(reason) = &reason {
        json!({ "worked": false, "reason": reason })
    } else {
        json!({ "worked": false })
    }
    .to_string();
    if worked {
        admin_call(
            "POST",
            &format!("/games/local/{id}/test-result"),
            Some(&body),
        )
        .map_err(|err| match err {
            OcdError::Failure(message) if message.starts_with("no daemon is running") => {
                OcdError::failure(format!(
                    "{message}; start it with 'systemctl --user start ocd.service' and run the test again if needed"
                ))
            }
            other => other,
        })?;
        println!("game '{id}' is ready");
        return Ok(());
    }
    if let Some(value) = admin_call_if_running(
        "POST",
        &format!("/games/local/{id}/test-result"),
        Some(&body),
    )? {
        let stored = value
            .pointer("/game/reason")
            .and_then(Value::as_str)
            .unwrap_or("the test launch did not work");
        println!("game '{id}' stays pending: {stored}");
        return Ok(());
    }
    let path = config_path_from_env()?;
    let game = record_local_game_test_result(&path, &id, worked, reason)?;
    println!(
        "game '{id}' stays pending: {}",
        game.reason
            .as_deref()
            .unwrap_or("the test launch did not work")
    );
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
            let mut config = load_config(&path)?;
            config.consoles.sort_by_key(|console| console.index);
            for console in &config.consoles {
                println!("{}\t{}\t{}", console.index, console.name, console.port);
            }
            Ok(())
        }
        Some("remove") => console_remove(&args[1..]),
        Some("firewall") => console_firewall(&args[1..]),
        Some("start") => console_lifecycle(&args[1..], "start"),
        Some("stop") => console_lifecycle(&args[1..], "stop"),
        Some("recheck") => console_lifecycle(&args[1..], "recheck"),
        Some("pair") => console_pair(&args[1..]),
        Some("devices") => console_devices(&args[1..]),
        Some("unpair") => console_unpair(&args[1..]),
        None => Err(OcdError::usage("missing console subcommand")),
        Some(other) => Err(OcdError::usage(format!(
            "unknown console subcommand '{other}'"
        ))),
    }
}

fn parse_console_number(arguments: &[String], command: &str) -> Result<u32, OcdError> {
    if arguments.is_empty() {
        return Err(OcdError::usage(format!(
            "console {command} requires a console number"
        )));
    }
    if arguments.len() > 1 {
        return Err(OcdError::usage(format!(
            "console {command} takes one console number"
        )));
    }
    let raw = &arguments[0];
    let index: u32 = raw
        .parse()
        .map_err(|_| OcdError::usage(format!("invalid console number '{raw}'")))?;
    if index == 0 {
        return Err(OcdError::usage("console number must be 1 or greater"));
    }
    Ok(index)
}

fn console_lifecycle(args: &[String], action: &str) -> Result<(), OcdError> {
    let index = parse_console_number(args, action)?;
    let value = admin_call("POST", &format!("/consoles/{index}/{action}"), Some(""))?;
    if action == "start" {
        if let Some(warnings) = value.get("warnings").and_then(Value::as_array) {
            for warning in warnings {
                if let Some(warning) = warning.as_str() {
                    eprintln!("ocd: warning: {warning}");
                }
            }
        }
    }
    match action {
        "start" => println!("started console {index}"),
        "stop" => println!("stopped console {index}"),
        "recheck" => {
            let outcome = value
                .get("outcome")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            match value.get("profile").and_then(Value::as_str) {
                Some(profile) => println!("rechecked console {index}: {outcome} ({profile})"),
                None => println!("rechecked console {index}: {outcome}"),
            }
        }
        _ => {}
    }
    Ok(())
}

fn console_pair(args: &[String]) -> Result<(), OcdError> {
    let mut name: Option<String> = None;
    let mut request: Option<String> = None;
    let mut list = false;
    let mut replace = false;
    let mut positional: Vec<String> = Vec::new();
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
            "--request" => {
                let value = args
                    .get(i + 1)
                    .ok_or_else(|| OcdError::usage("option '--request' requires a value"))?;
                if request.replace(value.clone()).is_some() {
                    return Err(OcdError::usage("option '--request' given twice"));
                }
                i += 2;
            }
            "--replace" => {
                if replace {
                    return Err(OcdError::usage("option '--replace' given twice"));
                }
                replace = true;
                i += 1;
            }
            "--list" => {
                if list {
                    return Err(OcdError::usage("option '--list' given twice"));
                }
                list = true;
                i += 1;
            }
            other if other.starts_with("--") => {
                return Err(OcdError::usage(format!("unknown option '{other}'")));
            }
            _ => {
                positional.push(arg.clone());
                i += 1;
            }
        }
    }
    if list {
        if positional.len() != 1 || name.is_some() || request.is_some() || replace {
            return Err(OcdError::usage("usage: ocd console pair <n> --list"));
        }
        let index = parse_console_number(&positional, "pair")?;
        let value = admin_call("GET", &format!("/consoles/{index}/pairing/requests"), None)?;
        let requests = value
            .get("requests")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if requests.is_empty() {
            println!(
                "no pairing requests waiting for console {index}; ask Moonlight for a PIN first"
            );
            return Ok(());
        }
        for request in requests {
            let id = request.get("id").and_then(Value::as_str).unwrap_or("");
            let name = request.get("name").and_then(Value::as_str).unwrap_or("");
            let address = request.get("address").and_then(Value::as_str).unwrap_or("");
            println!("{id}\t{name}\t{address}");
        }
        return Ok(());
    }
    if positional.len() != 2 {
        return Err(OcdError::usage(
            "usage: ocd console pair <n> <pin> [--name <name>] [--request <id>] [--replace]",
        ));
    }
    let index = parse_console_number(&positional[..1], "pair")?;
    let pin = &positional[1];
    if !crate::pairing::valid_pin(pin) {
        return Err(OcdError::usage("PIN must contain exactly 4 numeric digits"));
    }
    if let Some(name) = &name {
        if !crate::pairing::valid_client_name(name) {
            return Err(OcdError::usage(
                "client name must contain between 1 and 128 bytes",
            ));
        }
    }
    if let Some(request) = &request {
        if !crate::pairing::valid_pairing_id(request) {
            return Err(OcdError::usage(
                "pairing request id must contain exactly 32 hexadecimal characters",
            ));
        }
    }
    let mut body = json!({"pin": pin});
    if let Some(name) = name {
        body["name"] = json!(name);
    }
    if let Some(request) = request {
        body["request"] = json!(request);
    }
    if replace {
        body["replace"] = json!(true);
    }
    let response = admin_response(
        "POST",
        &format!("/consoles/{index}/pairing/pin"),
        Some(&body.to_string()),
    )?;
    let success = is_success(&response);
    let original_error = if success {
        None
    } else {
        Some(error_message(&response))
    };
    let value = match parse_admin_body(&response) {
        Ok(value) => value,
        Err(err) => {
            return Err(match original_error {
                Some(message) => OcdError::failure(message),
                None => err,
            });
        }
    };
    let confirmed = value.get("confirmed").and_then(Value::as_bool);
    let paired = value.get("paired");
    let paired_name = paired
        .and_then(|device| device.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let paired_uuid = paired
        .and_then(|device| device.get("uuid"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let device = PairingDevice {
        present: paired.is_some(),
        named: paired.map(Value::is_object).unwrap_or(false)
            && (!paired_name.is_empty() || !paired_uuid.is_empty()),
        label: if paired_name.is_empty() {
            paired_uuid
        } else {
            paired_name
        },
    };
    let replaced = pairing_device_summaries(value.get("replaced"));
    let remaining = pairing_device_summaries(value.get("remaining"));
    let unverified = pairing_device_summaries(value.get("unverified"));
    if let Some(original) = original_error {
        let message = match pairing_outcome_details(
            index,
            confirmed,
            &device,
            &replaced,
            &remaining,
            &unverified,
        ) {
            Some(details) => format!("{original}; {details}"),
            None => original,
        };
        return Err(OcdError::failure(message));
    }
    if confirmed != Some(false) && device.named && remaining.is_empty() && unverified.is_empty() {
        println!("paired device '{}' with console {index}", device.label);
        if !replaced.is_empty() {
            println!("replaced {}", describe_pairing_devices(&replaced));
        }
        return Ok(());
    }
    let mut message = if confirmed == Some(false) {
        format!("pairing for console {index} was not confirmed")
    } else if !device.named {
        format!(
            "the answer didn't say which device was paired; check with: ocd console devices {index}"
        )
    } else {
        format!("paired device '{}' with console {index}", device.label)
    };
    if !replaced.is_empty() {
        message.push_str(&format!(
            "; replaced {}",
            describe_pairing_devices(&replaced)
        ));
    }
    if !remaining.is_empty() {
        message.push_str(&format!(
            ", but could not remove {}; retry with: ",
            describe_pairing_devices(&remaining)
        ));
        let retries: Vec<String> = remaining
            .iter()
            .map(|(_, uuid)| format!("ocd console unpair {index} {uuid}"))
            .collect();
        message.push_str(&retries.join(", "));
    }
    if !unverified.is_empty() {
        message.push_str(&format!(
            "; unverified whether removed {}; check with ocd console devices {index}",
            describe_pairing_devices(&unverified)
        ));
    }
    Err(OcdError::failure(message))
}

struct PairingDevice<'a> {
    present: bool,
    named: bool,
    label: &'a str,
}

fn pairing_outcome_details(
    index: u32,
    confirmed: Option<bool>,
    device: &PairingDevice<'_>,
    replaced: &[(String, String)],
    remaining: &[(String, String)],
    unverified: &[(String, String)],
) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    match confirmed {
        Some(true) if device.named => {
            parts.push(format!(
                "paired device '{}' with console {index}",
                device.label
            ));
        }
        Some(true) => parts.push(format!(
            "the answer didn't say which device was paired; check with: ocd console devices {index}"
        )),
        Some(false) => parts.push(format!("pairing for console {index} was not confirmed")),
        None => {
            if device.present && device.named {
                parts.push(format!("the answer named device '{}'", device.label));
            }
        }
    }
    if !replaced.is_empty() {
        parts.push(format!("replaced {}", describe_pairing_devices(replaced)));
    }
    if !remaining.is_empty() {
        let label = if confirmed == Some(true) && device.named {
            "still paired"
        } else {
            "previous devices remain paired"
        };
        parts.push(format!("{label} {}", describe_pairing_devices(remaining)));
    }
    if !unverified.is_empty() {
        parts.push(format!(
            "unverified whether removed {}; check with ocd console devices {index}",
            describe_pairing_devices(unverified)
        ));
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("; "))
    }
}

fn pairing_device_summaries(value: Option<&Value>) -> Vec<(String, String)> {
    value
        .and_then(Value::as_array)
        .map(|devices| {
            devices
                .iter()
                .map(|device| {
                    let name = device
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let uuid = device
                        .get("uuid")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    (name, uuid)
                })
                .collect()
        })
        .unwrap_or_default()
}

fn describe_pairing_devices(devices: &[(String, String)]) -> String {
    let noun = if devices.len() == 1 {
        "old device"
    } else {
        "old devices"
    };
    let labels = devices
        .iter()
        .map(|(name, uuid)| {
            if name.is_empty() {
                format!("'<unnamed>' ({uuid})")
            } else {
                format!("'{name}' ({uuid})")
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!("{} {noun}: {labels}", devices.len())
}

fn console_devices(args: &[String]) -> Result<(), OcdError> {
    let index = parse_console_number(args, "devices")?;
    let value = admin_call("GET", &format!("/consoles/{index}/devices"), None)?;
    let devices = value
        .get("devices")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if devices.is_empty() {
        println!("no paired devices on console {index}");
        return Ok(());
    }
    for device in devices {
        let uuid = device.get("uuid").and_then(Value::as_str).unwrap_or("");
        let name = device.get("name").and_then(Value::as_str).unwrap_or("");
        let enabled = device
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        println!(
            "{uuid}\t{name}\t{}",
            if enabled { "enabled" } else { "disabled" }
        );
    }
    Ok(())
}

fn console_unpair(args: &[String]) -> Result<(), OcdError> {
    let mut all = false;
    let mut positional: Vec<String> = Vec::new();
    for arg in args {
        match arg.as_str() {
            "--all" => {
                if all {
                    return Err(OcdError::usage("option '--all' given twice"));
                }
                all = true;
            }
            other if other.starts_with("--") => {
                return Err(OcdError::usage(format!("unknown option '{other}'")));
            }
            _ => positional.push(arg.clone()),
        }
    }
    if all {
        if positional.len() != 1 {
            return Err(OcdError::usage("usage: ocd console unpair <n> --all"));
        }
        let index = parse_console_number(&positional, "unpair")?;
        admin_call("DELETE", &format!("/consoles/{index}/devices"), None)?;
        println!("unpaired all devices from console {index}");
        return Ok(());
    }
    if positional.len() != 2 {
        return Err(OcdError::usage("usage: ocd console unpair <n> <device id>"));
    }
    let index = parse_console_number(&positional[..1], "unpair")?;
    let device = &positional[1];
    if !crate::pairing::valid_device_id(device) {
        return Err(OcdError::usage(
            "device id must contain 1 to 64 ASCII letters, digits, '-' or '_'",
        ));
    }
    admin_call(
        "DELETE",
        &format!("/consoles/{index}/devices/{device}"),
        None,
    )?;
    println!("unpaired device '{device}' from console {index}");
    Ok(())
}

fn console_add(args: &[String]) -> Result<(), OcdError> {
    let mut name: Option<String> = None;
    let mut no_firewall = false;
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
            "--no-firewall" => {
                if no_firewall {
                    return Err(OcdError::usage("option '--no-firewall' given twice"));
                }
                no_firewall = true;
                i += 1;
            }
            _ if arg.starts_with("--") => {
                return Err(OcdError::usage(format!("unknown option '{arg}'")));
            }
            _ => return Err(OcdError::usage(format!("unexpected argument '{arg}'"))),
        }
    }
    let body = json!({"name": name}).to_string();
    if let Some(value) = admin_call_if_running("POST", "/config/consoles", Some(&body))? {
        if let Some(skipped) = value.get("skipped").and_then(Value::as_array) {
            for skip in skipped {
                let index = skip.get("index").and_then(Value::as_u64).unwrap_or(0);
                let port = skip.get("port").and_then(Value::as_u64).unwrap_or(0);
                let note = skip.get("note").and_then(Value::as_str).unwrap_or("");
                eprintln!("ocd: console {index} skipped: port {port} is busy{note}");
            }
        }
        let console = value.get("console").cloned().unwrap_or(Value::Null);
        let index = console.get("index").and_then(Value::as_u64).unwrap_or(0);
        let port = console.get("port").and_then(Value::as_u64).unwrap_or(0);
        let name = console.get("name").and_then(Value::as_str).unwrap_or("");
        println!("added console {index} (port {port}): {name}");
        if !no_firewall {
            if let Some(message) = firewall::automatic_failure(FirewallVerb::Open, index as u32) {
                eprintln!("ocd: {message}");
            }
        }
        return Ok(());
    }
    let path = config_path_from_env()?;
    let probe = SystemPortProbe;
    let console = add_console(&path, name.as_deref(), &probe, |skip| {
        let note = base_port(skip.index)
            .and_then(block_for_base)
            .and_then(|(low, high)| ephemeral_range_note_for_block(low, high))
            .unwrap_or_default();
        eprintln!(
            "ocd: console {} skipped: port {} is busy{}",
            skip.index, skip.port, note
        );
    })?;
    println!(
        "added console {} (port {}): {}",
        console.index, console.port, console.name
    );
    if !no_firewall {
        if let Some(message) = firewall::automatic_failure(FirewallVerb::Open, console.index) {
            eprintln!("ocd: {message}");
        }
    }
    Ok(())
}

fn console_remove(args: &[String]) -> Result<(), OcdError> {
    let mut no_firewall = false;
    let mut positional: Vec<String> = Vec::new();
    for arg in args {
        match arg.as_str() {
            "--no-firewall" => {
                if no_firewall {
                    return Err(OcdError::usage("option '--no-firewall' given twice"));
                }
                no_firewall = true;
            }
            other if other.starts_with("--") => {
                return Err(OcdError::usage(format!("unknown option '{other}'")));
            }
            _ => positional.push(arg.clone()),
        }
    }
    let index = parse_console_number(&positional, "remove")?;
    if admin_call_if_running("DELETE", &format!("/config/consoles/{index}"), None)?.is_some() {
        println!("removed console {index}");
        if !no_firewall {
            if let Some(message) = firewall::automatic_failure(FirewallVerb::Close, index) {
                eprintln!("ocd: {message}");
            }
        }
        return Ok(());
    }
    let path = config_path_from_env()?;
    let removed = remove_console(&path, index)?;
    println!("removed console {}", removed.index);
    if !no_firewall {
        if let Some(message) = firewall::automatic_failure(FirewallVerb::Close, removed.index) {
            eprintln!("ocd: {message}");
        }
    }
    Ok(())
}

fn console_firewall(args: &[String]) -> Result<(), OcdError> {
    if args.len() != 2 {
        return Err(OcdError::usage(
            "usage: ocd console firewall <n> open|close|status",
        ));
    }
    let index = parse_console_number(&args[0..1], "firewall")?;
    if index > MAX_CONSOLE_INDEX {
        return Err(OcdError::usage(format!(
            "console number must be between 1 and {MAX_CONSOLE_INDEX}"
        )));
    }
    let verb = match args[1].as_str() {
        "open" => FirewallVerb::Open,
        "close" => FirewallVerb::Close,
        "status" => FirewallVerb::Status,
        other => {
            return Err(OcdError::usage(format!(
                "unknown firewall action '{other}'"
            )))
        }
    };
    firewall::run_firewall_command(index, verb)
}

fn run_session(args: &[String]) -> Result<(), OcdError> {
    match args.first().map(String::as_str) {
        Some("pick") => {
            if args.len() != 3 {
                return Err(OcdError::usage("usage: ocd session pick <n> <profile>"));
            }
            let index = parse_console_number(&args[1..2], "pick")?;
            let profile = &args[2];
            let body = json!({"profile": profile}).to_string();
            admin_call("POST", &format!("/consoles/{index}/profile"), Some(&body))?;
            println!("picked profile '{profile}' for console {index}");
            Ok(())
        }
        Some("release") => {
            if args.len() != 2 {
                return Err(OcdError::usage("usage: ocd session release <n>"));
            }
            let index = parse_console_number(&args[1..2], "release")?;
            admin_call("DELETE", &format!("/consoles/{index}/profile"), None)?;
            println!("released console {index}");
            Ok(())
        }
        Some("launch") => {
            if args.len() != 4 {
                return Err(OcdError::usage(
                    "usage: ocd session launch <n> <source> <id>",
                ));
            }
            let index = parse_console_number(&args[1..2], "launch")?;
            let source = &args[2];
            let id = &args[3];
            let body = json!({"source": source, "id": id}).to_string();
            admin_call("POST", &format!("/consoles/{index}/launch"), Some(&body))?;
            println!("launched {source}:{id} in console {index}");
            Ok(())
        }
        Some("close-game") => {
            if args.len() != 2 {
                return Err(OcdError::usage("usage: ocd session close-game <n>"));
            }
            let index = parse_console_number(&args[1..2], "close-game")?;
            let response = admin_call("POST", &format!("/consoles/{index}/close-game"), None)?;
            let source = response.get("source").and_then(Value::as_str).unwrap_or("");
            let id = response.get("id").and_then(Value::as_str).unwrap_or("");
            let outcome = response
                .get("outcome")
                .and_then(Value::as_str)
                .unwrap_or("closed");
            let message = response
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("");
            if outcome == "cancel_requested" {
                println!("close requested for {source}:{id} in console {index}: {message}");
            } else if outcome == "cancelled" {
                println!("cancelled {source}:{id} in console {index}");
            } else {
                println!("closed {source}:{id} in console {index}");
            }
            Ok(())
        }
        None => Err(OcdError::usage("missing session subcommand")),
        Some(other) => Err(OcdError::usage(format!(
            "unknown session subcommand '{other}'"
        ))),
    }
}

fn cli_status() -> Result<(), OcdError> {
    let status = admin_call("GET", "/status", None)?;
    let ready = status
        .get("ready")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    println!("ready\t{}", if ready { "yes" } else { "no" });
    if let Some(error) = status.get("rebuild_error").and_then(Value::as_str) {
        println!("rebuild_error\t{error}");
    }
    if let Some(version) = status.get("version").and_then(Value::as_str) {
        println!("version\t{version}");
    }
    if let Some(discovery) = status.get("discovery") {
        let state = discovery
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        match discovery.get("reason").and_then(Value::as_str) {
            Some(reason) if !reason.is_empty() => println!("discovery\t{state}\t{reason}"),
            _ => println!("discovery\t{state}"),
        }
        if let Some(consoles) = discovery.get("consoles").and_then(Value::as_array) {
            for entry in consoles {
                let index = entry.get("console").and_then(Value::as_u64).unwrap_or(0);
                let name = entry.get("name").and_then(Value::as_str).unwrap_or("");
                let state = entry
                    .get("state")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                let announced = entry
                    .get("announced_name")
                    .and_then(Value::as_str)
                    .unwrap_or("-");
                match entry.get("reason").and_then(Value::as_str) {
                    Some(reason) if !reason.is_empty() => println!(
                        "discovery_console\t{index}\t{name}\t{state}\t{announced}\t{reason}"
                    ),
                    _ => println!("discovery_console\t{index}\t{name}\t{state}\t{announced}"),
                }
            }
        }
    }
    if ready {
        let profiles = admin_call("GET", "/profiles", None)?;
        if let Some(entries) = profiles.get("profiles").and_then(Value::as_array) {
            for entry in entries {
                let id = entry.get("id").and_then(Value::as_str).unwrap_or("");
                let name = entry.get("name").and_then(Value::as_str).unwrap_or("");
                let state = entry.get("state").and_then(Value::as_str).unwrap_or("");
                let message = entry.get("message").and_then(Value::as_str);
                match message {
                    Some(message) => println!("profile\t{id}\t{name}\t{state}\t{message}"),
                    None => println!("profile\t{id}\t{name}\t{state}"),
                }
            }
        }
        let consoles = admin_call("GET", "/consoles", None)?;
        if let Some(entries) = consoles.get("consoles").and_then(Value::as_array) {
            for entry in entries {
                let index = entry.get("index").and_then(Value::as_u64).unwrap_or(0);
                let name = entry.get("name").and_then(Value::as_str).unwrap_or("");
                let port = entry.get("port").and_then(Value::as_u64).unwrap_or(0);
                let running = entry
                    .get("running")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let session = entry
                    .get("session")
                    .and_then(|session| session.get("state"))
                    .and_then(Value::as_str)
                    .unwrap_or("idle");
                println!(
                    "console\t{index}\t{name}\t{port}\t{}\t{session}",
                    if running { "running" } else { "stopped" }
                );
                if let Some(game) = entry.get("session").and_then(|session| session.get("game")) {
                    let source = game.get("source").and_then(Value::as_str).unwrap_or("");
                    let id = game.get("id").and_then(Value::as_str).unwrap_or("");
                    let state = game.get("state").and_then(Value::as_str).unwrap_or("");
                    let mut line = format!("game\t{index}\t{source}\t{id}\t{state}");
                    if let Some(stage) = game.get("stage").and_then(Value::as_str) {
                        line.push('\t');
                        line.push_str(stage);
                        if let Some(progress) = game.get("progress").and_then(Value::as_u64) {
                            line.push('\t');
                            line.push_str(&progress.to_string());
                        }
                    }
                    println!("{line}");
                }
            }
        }
    }
    Ok(())
}

fn cli_games() -> Result<(), OcdError> {
    let value = admin_call("GET", "/games", None)?;
    if let Some(games) = value.get("games").and_then(Value::as_array) {
        for game in games {
            let source = game.get("source").and_then(Value::as_str).unwrap_or("");
            let id = game.get("id").and_then(Value::as_str).unwrap_or("");
            let name = game.get("name").and_then(Value::as_str).unwrap_or("");
            println!("{source}\t{id}\t{name}");
        }
    }
    Ok(())
}
