//! Read-only detection of non-Steam games installed on the PC, starting with
//! Steam's non-Steam shortcuts.

use crate::config::{resolved_home, Config, LocalGame, LocalGameState};
use crate::local_game::{
    local_game_unavailable_reason, resolve_compat_mapping_tool, resolve_default_proton,
    steam_root_from_steamapps,
};
use crate::providers::GameSummary;
use crate::text::{shell_quote, shell_quote_if_needed};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

/// Steam files whose metadata invalidates the cached games listing.
pub fn steam_watch_paths(config: &Config) -> Vec<PathBuf> {
    let Ok(steamapps) = config.steamapps_path() else {
        return Vec::new();
    };
    let root = steam_root_from_steamapps(&steamapps);
    oc_steam::shortcut_watch_paths(&root)
}

fn normalize_shortcut_path(raw: &str) -> Option<PathBuf> {
    let mut current = raw.trim();
    loop {
        if current.len() >= 2 && current.starts_with('"') && current.ends_with('"') {
            current = current[1..current.len() - 1].trim();
        } else {
            break;
        }
    }
    if current.is_empty() || current.chars().any(char::is_control) {
        return None;
    }
    let lower_prefix = current.get(..3).map(str::to_ascii_lowercase);
    let unix = if matches!(lower_prefix.as_deref(), Some("z:\\") | Some("z:/")) {
        format!("/{}", current[3..].replace('\\', "/"))
    } else if current.starts_with('/') {
        current.to_string()
    } else {
        return None;
    };
    let path = PathBuf::from(unix);
    let has_normal = path
        .components()
        .any(|component| matches!(component, Component::Normal(_)));
    if has_normal {
        Some(path)
    } else {
        None
    }
}

fn sanitize_name(raw: &str) -> Option<String> {
    let joined: String = raw
        .chars()
        .filter(|ch| !crate::text::is_invisible_format(*ch))
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let trimmed = joined.trim();
    if trimmed.is_empty() {
        return None;
    }
    let bounded: String = if trimmed.chars().count() > 200 {
        trimmed.chars().take(200).collect::<String>()
    } else {
        trimmed.to_string()
    };
    let bounded = bounded.trim_end().to_string();
    if bounded.is_empty() {
        None
    } else {
        Some(bounded)
    }
}

fn relative_exe_string(path: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(value) => parts.push(value.to_string_lossy().into_owned()),
            Component::CurDir => {}
            Component::ParentDir => parts.push("..".to_string()),
            Component::RootDir | Component::Prefix(_) => {}
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

fn slugify(name: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !out.is_empty() && !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        out.push_str("game");
    }
    if out.len() > 22 {
        out.truncate(22);
        while out.ends_with('-') {
            out.pop();
        }
    }
    if out.is_empty() {
        out.push_str("game");
    }
    out
}

fn fnv1a_32(bytes: &[u8]) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in bytes {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

pub const MAX_DETECTED_LAUNCH_OPTIONS_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkHint {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct LinkedShortcut {
    pub detected_id: Option<String>,
    pub identity_key: String,
    pub proton: Option<String>,
    /// True when the shortcut has no Proton of its own that resolves to an
    /// installed tool, so `proton` only shows the PC default.
    pub proton_default: bool,
}

#[derive(Debug, Clone)]
pub struct DetectedTarget {
    pub args: Option<Vec<String>>,
    pub args_error: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct LinkResolution {
    pub linked: Option<LinkedShortcut>,
    pub hints: Vec<LinkHint>,
    /// The detected entry named by `from` or by the confirmed id, when any.
    pub detected_target: Option<DetectedTarget>,
}

#[derive(Debug, Clone)]
struct DetectedShortcut {
    id: String,
    name: String,
    identity_key: String,
    proton: Option<String>,
    proton_default: bool,
    canonical_dir: PathBuf,
    exe_identity: PathBuf,
    rel_exe: String,
    launch_options: Option<String>,
    args: Option<Vec<String>>,
    args_error: Option<String>,
    notes: Vec<String>,
    unavailable: Option<String>,
    hidden: bool,
}

fn parse_windows_command_line(raw: &str) -> Option<Vec<String>> {
    let chars: Vec<char> = raw.chars().collect();
    let mut args = Vec::new();
    let mut i = 0;
    let n = chars.len();
    while i < n {
        while i < n && chars[i].is_whitespace() {
            i += 1;
        }
        if i >= n {
            break;
        }
        let mut arg = String::new();
        let mut in_quotes = false;
        let mut started = false;
        while i < n {
            let ch = chars[i];
            if ch == '\\' {
                let start = i;
                while i < n && chars[i] == '\\' {
                    i += 1;
                }
                let count = i - start;
                if i < n && chars[i] == '"' {
                    for _ in 0..count / 2 {
                        arg.push('\\');
                    }
                    if count % 2 == 0 {
                        in_quotes = !in_quotes;
                    } else {
                        arg.push('"');
                    }
                    i += 1;
                    started = true;
                } else {
                    for _ in 0..count {
                        arg.push('\\');
                    }
                    started = true;
                }
            } else if ch == '"' {
                in_quotes = !in_quotes;
                started = true;
                i += 1;
            } else if ch.is_whitespace() && !in_quotes {
                break;
            } else {
                arg.push(ch);
                started = true;
                i += 1;
            }
        }
        if in_quotes {
            return None;
        }
        if started {
            args.push(arg);
        }
        while i < n && chars[i].is_whitespace() {
            i += 1;
        }
    }
    Some(args)
}

fn parse_launch_options(raw: &str) -> Result<Vec<String>, String> {
    let trimmed = raw.trim();
    if trimmed.to_ascii_lowercase().contains("%command%") {
        return Err(
            "Steam launch options use %command% and cannot be imported as plain arguments; confirming without --arg will not carry them; fill them in by hand"
                .to_string(),
        );
    }
    let Some(args) = parse_windows_command_line(trimmed) else {
        return Err(
            "Steam launch options have unbalanced quotes and cannot be imported as plain arguments; confirming without --arg will not carry them; fill them in by hand"
                .to_string(),
        );
    };
    // Without %command% the whole string is appended after the game program,
    // so tokens such as +set k=v, -ResX=1920 or ResX=1920 are plain arguments.
    if args.len() > 64 {
        return Err(
            "Steam launch options have more than 64 arguments and cannot be imported; confirming without --arg will not carry them; fill them in by hand"
                .to_string(),
        );
    }
    if args
        .iter()
        .any(|arg| arg.len() > 4096 || arg.contains('\0'))
    {
        return Err(
            "Steam launch options contain an argument that is too long or contains NUL and cannot be imported; confirming without --arg will not carry them; fill them in by hand"
                .to_string(),
        );
    }
    Ok(args)
}

fn shortcut_identity_key(exe: &Path, folder: &Path, options: &str) -> String {
    use sha1::{Digest, Sha1};
    let mut hasher = Sha1::new();
    hasher.update(b"steam-shortcut-identity-v2\0");
    let trimmed = options.trim();
    for part in [
        exe.as_os_str().as_bytes(),
        folder.as_os_str().as_bytes(),
        trimmed.as_bytes(),
    ] {
        hasher.update((part.len() as u64).to_be_bytes());
        hasher.update(part);
    }
    format!("{:x}", hasher.finalize())
}

fn candidate_base_id(name: &str, identity_key: &str) -> String {
    let slug = slugify(name);
    let hash = fnv1a_32(identity_key.as_bytes());
    format!("{slug}-{hash:08x}")
}

fn unique_candidate_id(name: &str, identity_key: &str, used: &mut BTreeSet<String>) -> String {
    let base = candidate_base_id(name, identity_key);
    if used.insert(base.clone()) {
        return base;
    }
    let mut suffix = 2u32;
    loop {
        let tail = format!("-{suffix}");
        let max_base = 32usize.saturating_sub(tail.len());
        let trimmed = if base.len() > max_base {
            base[..max_base].trim_end_matches('-')
        } else {
            base.as_str()
        };
        let candidate = format!("{trimmed}{tail}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        suffix += 1;
    }
}

fn executable_identity(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| resolved_home(path))
}

fn is_windows_exe_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"))
}

fn shortcut_chosen_dir(start_dir: Option<PathBuf>, exe_path: &Path) -> PathBuf {
    let parent = exe_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("/"));
    match start_dir {
        Some(dir) if exe_path.starts_with(&dir) => dir,
        _ => parent,
    }
}

fn shortcut_proton_and_notes(
    config: &Config,
    library: &Path,
    shortcut: &oc_steam::Shortcut,
) -> (Option<String>, bool, Vec<String>) {
    let default = resolve_default_proton(config);
    let mut notes = Vec::new();
    match shortcut.compat_tool.as_deref().map(str::trim) {
        Some(raw) if !raw.is_empty() => match resolve_compat_mapping_tool(library, raw) {
            Some(resolved) => (Some(resolved), false, notes),
            None => {
                match &default {
                    Some(default_name) => notes.push(format!(
                        "Steam compatibility tool '{raw}' could not be resolved; using the PC default Proton '{default_name}'"
                    )),
                    None => notes.push(format!(
                        "Steam compatibility tool '{raw}' could not be resolved and no PC default Proton is installed"
                    )),
                }
                (default, true, notes)
            }
        },
        _ => (default, true, notes),
    }
}

fn bounded_notes_reason(notes: &[String]) -> Option<String> {
    if notes.is_empty() {
        return None;
    }
    let mut reason = notes.join("; ");
    if reason.chars().count() > 500 {
        reason = reason.chars().take(500).collect();
    }
    Some(reason)
}

struct ResolvedShortcut {
    name: String,
    exe_identity: PathBuf,
    canonical_dir: PathBuf,
    rel_exe: String,
    raw_options: String,
    identity_key: String,
    proton: Option<String>,
    proton_default: bool,
    args: Option<Vec<String>>,
    args_error: Option<String>,
    notes: Vec<String>,
    unavailable: Option<String>,
}

fn resolve_shortcut(
    config: &Config,
    library: &Path,
    shortcut: &oc_steam::Shortcut,
) -> Option<ResolvedShortcut> {
    let name = sanitize_name(&shortcut.app_name)?;
    let exe_path = normalize_shortcut_path(&shortcut.exe)?;
    if !is_windows_exe_path(&exe_path) {
        return None;
    }
    let exe_identity = executable_identity(&exe_path);
    let start_dir = normalize_shortcut_path(&shortcut.start_dir);
    let chosen_dir = shortcut_chosen_dir(start_dir, &exe_path);
    let canonical_dir = fs::canonicalize(&chosen_dir).unwrap_or(chosen_dir.clone());
    let canonical_exe = fs::canonicalize(&exe_path).ok();
    let relative = canonical_exe
        .as_deref()
        .and_then(|exe| exe.strip_prefix(&canonical_dir).ok())
        .map(Path::to_path_buf)
        .or_else(|| {
            exe_path
                .strip_prefix(&chosen_dir)
                .ok()
                .map(Path::to_path_buf)
        })
        .or_else(|| exe_path.file_name().map(PathBuf::from))?;
    let rel_exe = relative_exe_string(&relative)?;
    let raw_options = shortcut.launch_options.clone();
    let identity_key = shortcut_identity_key(&exe_identity, &canonical_dir, &raw_options);
    let (proton, proton_default, mut notes) = shortcut_proton_and_notes(config, library, shortcut);
    let mut unavailable = None;
    let mut args_error = None;
    let args = if raw_options.len() > MAX_DETECTED_LAUNCH_OPTIONS_BYTES {
        let reason = format!(
            "Steam launch options are too long ({} bytes; maximum {}); refusing to import them",
            raw_options.len(),
            MAX_DETECTED_LAUNCH_OPTIONS_BYTES
        );
        args_error = Some(reason.clone());
        unavailable = Some(reason);
        None
    } else if raw_options.trim().is_empty() {
        Some(Vec::new())
    } else {
        match parse_launch_options(&raw_options) {
            Ok(parsed) => {
                notes.push(
                    "Steam launch options are imported as game arguments when confirming without --arg; use --no-args to keep none; review them before playing"
                        .to_string(),
                );
                Some(parsed)
            }
            Err(reason) => {
                notes.push(reason.clone());
                args_error = Some(reason);
                None
            }
        }
    };
    let launch_options = if unavailable.is_some() {
        None
    } else {
        Some(raw_options)
    };
    Some(ResolvedShortcut {
        name,
        exe_identity,
        canonical_dir,
        rel_exe,
        raw_options: launch_options.unwrap_or_default(),
        identity_key,
        proton,
        proton_default,
        args,
        args_error,
        notes,
        unavailable,
    })
}

fn configured_game_matches_shortcut(game: &LocalGame, resolved: &ResolvedShortcut) -> bool {
    let dir = fs::canonicalize(&game.dir).unwrap_or_else(|_| resolved_home(&game.dir));
    if dir != resolved.canonical_dir {
        return false;
    }
    let exe_identity = executable_identity(&dir.join(&game.exe));
    if exe_identity != resolved.exe_identity {
        return false;
    }
    resolved.args.as_deref() == Some(game.args.as_slice())
}

fn detected_entries(config: &Config) -> Vec<DetectedShortcut> {
    let Ok(library) = config.steamapps_path() else {
        return Vec::new();
    };
    let steam_root = steam_root_from_steamapps(&library);
    let mut shortcuts = oc_steam::scan_shortcuts(&steam_root);
    shortcuts.sort_by(|a, b| {
        a.app_name
            .to_ascii_lowercase()
            .cmp(&b.app_name.to_ascii_lowercase())
            .then_with(|| a.exe.cmp(&b.exe))
            .then_with(|| a.launch_options.cmp(&b.launch_options))
    });
    let mut seen = BTreeSet::new();
    let mut resolved_list = Vec::new();
    for shortcut in shortcuts {
        if let Some(resolved) = resolve_shortcut(config, &library, &shortcut) {
            if seen.insert(resolved.identity_key.clone()) {
                resolved_list.push(resolved);
            }
        }
    }
    let mut used_ids: BTreeSet<String> = config
        .games
        .iter()
        .map(|game| game.id.clone())
        .chain(config.invalid_games.iter().map(|game| game.id.clone()))
        .collect();
    let mut entries = Vec::new();
    for resolved in resolved_list {
        let id = unique_candidate_id(&resolved.name, &resolved.identity_key, &mut used_ids);
        let link_owner = config
            .games
            .iter()
            .find(|game| game.detected_shortcut.as_deref() == Some(resolved.identity_key.as_str()))
            .map(|game| game.id.clone());
        let configured_duplicate = config
            .games
            .iter()
            .any(|game| configured_game_matches_shortcut(game, &resolved));
        entries.push(DetectedShortcut {
            id,
            name: resolved.name,
            identity_key: resolved.identity_key,
            proton: resolved.proton,
            proton_default: resolved.proton_default,
            canonical_dir: resolved.canonical_dir,
            exe_identity: resolved.exe_identity,
            rel_exe: resolved.rel_exe,
            launch_options: if resolved.unavailable.is_some() {
                None
            } else {
                Some(resolved.raw_options)
            },
            args: resolved.args,
            args_error: resolved.args_error,
            notes: resolved.notes,
            unavailable: resolved.unavailable,
            hidden: link_owner.is_some() || configured_duplicate,
        });
    }
    entries
}

/// Read-only scan of Steam shortcuts not already present in the config.
pub fn detected_local_games(config: &Config) -> Vec<GameSummary> {
    let mut detected = Vec::new();
    for entry in detected_entries(config) {
        if entry.hidden {
            continue;
        }
        let candidate = LocalGame {
            id: entry.id.clone(),
            name: entry.name.clone(),
            dir: entry.canonical_dir.clone(),
            exe: entry.rel_exe.clone(),
            args: entry.args.clone().unwrap_or_default(),
            proton: entry.proton.clone(),
            runner: "proton".to_string(),
            no_conhost: false,
            state: LocalGameState::Pending,
            reason: None,
            test_launched: false,
            test_definition: None,
            detected_shortcut: None,
        };
        let availability = entry
            .unavailable
            .clone()
            .or_else(|| local_game_unavailable_reason(config, &candidate));
        let (state, reason) = match availability {
            Some(availability) => {
                let mut reason_parts = vec![availability];
                reason_parts.extend(entry.notes);
                ("unavailable", bounded_notes_reason(&reason_parts))
            }
            None => ("pending", bounded_notes_reason(&entry.notes)),
        };
        detected.push(GameSummary {
            source: "local".to_string(),
            id: entry.id,
            name: entry.name,
            fully_installed: true,
            state: state.to_string(),
            reason,
            dir: Some(entry.canonical_dir),
            exe: Some(entry.rel_exe),
            proton: entry.proton,
            detected: true,
            launch_options: entry.launch_options,
            args: entry.args,
            no_conhost: None,
            proton_default: Some(entry.proton_default),
            prefix_installed: Some(config.steamapps_path().ok().is_some_and(|library| {
                crate::local_game::prefix_installed_game_info_for(&library, &candidate.dir)
                    .ok()
                    .flatten()
                    .is_some()
            })),
        });
    }
    detected
}

fn link_owner_excluding(
    config: &Config,
    identity_key: &str,
    exclude_game_id: &str,
) -> Option<String> {
    config
        .games
        .iter()
        .find(|game| {
            game.id != exclude_game_id && game.detected_shortcut.as_deref() == Some(identity_key)
        })
        .map(|game| game.id.clone())
}

/// Resolve the explicit link for a confirm/edit. No guessing: explicit
/// `from`, detected id, retained existing link, or one exact identity match
/// (same exe + folder + parsed launch options equal to the args).
pub fn resolve_confirm_link(
    config: &Config,
    id: &str,
    dir: &Path,
    exe: &str,
    args: &[String],
    from: Option<&str>,
) -> Result<LinkResolution, String> {
    let existing_link = config
        .games
        .iter()
        .find(|game| game.id == id)
        .and_then(|game| game.detected_shortcut.clone());
    resolve_link_with(config, id, existing_link, dir, exe, args, from, true)
}

/// Link resolution for an edit: only an explicit `from` or the link already
/// stored (including one read from a raw invalid entry) applies. Editing never
/// links by detected id or exact identity by itself.
pub fn resolve_edit_link(
    config: &Config,
    id: &str,
    existing_link: Option<&str>,
    dir: &Path,
    exe: &str,
    args: &[String],
    from: Option<&str>,
) -> Result<LinkResolution, String> {
    resolve_link_with(
        config,
        id,
        existing_link.map(str::to_string),
        dir,
        exe,
        args,
        from,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
fn resolve_link_with(
    config: &Config,
    id: &str,
    existing_link: Option<String>,
    dir: &Path,
    exe: &str,
    args: &[String],
    from: Option<&str>,
    allow_convenience: bool,
) -> Result<LinkResolution, String> {
    let entries = detected_entries(config);
    let target = |entry: &DetectedShortcut| DetectedTarget {
        args: entry.args.clone(),
        args_error: entry.args_error.clone(),
    };
    if let Some(from) = from {
        let from = from.trim();
        let found = entries.iter().find(|entry| entry.id == from).or_else(|| {
            config
                .games
                .iter()
                .find(|game| game.id == from)
                .and_then(|game| game.detected_shortcut.as_deref())
                .and_then(|identity| entries.iter().find(|entry| entry.identity_key == identity))
        });
        let Some(entry) = found else {
            return Err(format!(
                "detected shortcut '{from}' was not found; use an id from the detected list"
            ));
        };
        if let Some(owner) = link_owner_excluding(config, &entry.identity_key, id) {
            return Err(format!(
                "detected shortcut '{from}' is already linked to game '{owner}'"
            ));
        }
        return Ok(LinkResolution {
            linked: Some(LinkedShortcut {
                detected_id: Some(entry.id.clone()),
                identity_key: entry.identity_key.clone(),
                proton: entry.proton.clone(),
                proton_default: entry.proton_default,
            }),
            hints: Vec::new(),
            detected_target: Some(target(entry)),
        });
    }
    if let Some(link) = existing_link {
        let entry = entries.iter().find(|entry| entry.identity_key == link);
        return Ok(LinkResolution {
            linked: Some(LinkedShortcut {
                detected_id: entry.map(|entry| entry.id.clone()),
                identity_key: link,
                proton: entry.and_then(|entry| entry.proton.clone()),
                proton_default: entry.is_some_and(|entry| entry.proton_default),
            }),
            hints: Vec::new(),
            detected_target: None,
        });
    }
    if allow_convenience {
        if let Some(entry) = entries.iter().find(|entry| entry.id == id) {
            if link_owner_excluding(config, &entry.identity_key, id).is_none() {
                return Ok(LinkResolution {
                    linked: Some(LinkedShortcut {
                        detected_id: Some(entry.id.clone()),
                        identity_key: entry.identity_key.clone(),
                        proton: entry.proton.clone(),
                        proton_default: entry.proton_default,
                    }),
                    hints: Vec::new(),
                    detected_target: Some(target(entry)),
                });
            }
        }
        let input_dir = fs::canonicalize(dir).unwrap_or_else(|_| resolved_home(dir));
        let input_exe_identity = executable_identity(&input_dir.join(exe));
        let mut exact: BTreeMap<&str, &DetectedShortcut> = BTreeMap::new();
        for entry in &entries {
            if link_owner_excluding(config, &entry.identity_key, id).is_some() {
                continue;
            }
            if entry.canonical_dir == input_dir
                && entry.exe_identity == input_exe_identity
                && entry.args.as_deref() == Some(args)
            {
                exact.insert(entry.identity_key.as_str(), entry);
            }
        }
        if exact.len() == 1 {
            let entry = exact.values().next().expect("one exact shortcut");
            return Ok(LinkResolution {
                linked: Some(LinkedShortcut {
                    detected_id: Some(entry.id.clone()),
                    identity_key: entry.identity_key.clone(),
                    proton: entry.proton.clone(),
                    proton_default: entry.proton_default,
                }),
                hints: Vec::new(),
                detected_target: None,
            });
        }
    }
    let input_dir = fs::canonicalize(dir).unwrap_or_else(|_| resolved_home(dir));
    let hints = entries
        .iter()
        .filter(|entry| !entry.hidden && entry.canonical_dir == input_dir)
        .map(|entry| LinkHint {
            id: entry.id.clone(),
            name: entry.name.clone(),
        })
        .collect();
    Ok(LinkResolution {
        linked: None,
        hints,
        detected_target: None,
    })
}

/// Hint for a confirmation that did not link: names detected shortcuts in the
/// same folder and gives complete confirm commands that work with --from.
/// A first confirmation includes the person's args/proton/workaround so they
/// are not lost; an edit uses --edit so omitted fields keep the stored values.
pub fn link_hint_message(game: &LocalGame, hints: &[LinkHint], edit: bool) -> Option<String> {
    if hints.is_empty() {
        return None;
    }
    let list = hints
        .iter()
        .map(|hint| format!("'{}' ('{}')", hint.id, hint.name))
        .collect::<Vec<_>>()
        .join(", ");
    let label = if hints.len() == 1 {
        "detected shortcut"
    } else {
        "detected shortcuts"
    };
    let mut prefix = format!(
        "ocd game confirm {} --name {} --dir {} --exe {}",
        shell_quote_if_needed(&game.id),
        shell_quote_if_needed(&game.name),
        shell_quote_if_needed(&game.dir.display().to_string()),
        shell_quote_if_needed(&game.exe),
    );
    let control_args = game
        .args
        .iter()
        .any(|arg| arg.chars().any(char::is_control));
    if edit {
        prefix.push_str(" --edit");
    }
    match &game.proton {
        Some(proton) => {
            prefix.push_str(" --proton ");
            prefix.push_str(&shell_quote_if_needed(proton));
        }
        None => prefix.push_str(" --proton ''"),
    }
    if !control_args {
        if game.args.is_empty() {
            prefix.push_str(" --no-args");
        } else {
            for arg in &game.args {
                prefix.push_str(" --arg ");
                prefix.push_str(&shell_quote(arg));
            }
        }
    }
    if game.no_conhost {
        prefix.push_str(" --no-conhost");
    }
    let commands = hints
        .iter()
        .map(|hint| format!("{prefix} --from {}", shell_quote_if_needed(&hint.id)))
        .collect::<Vec<_>>()
        .join(" or ");
    let note = if !edit && control_args {
        " (arguments containing control characters are not included here; add them by hand)"
    } else {
        ""
    };
    Some(format!(
        "{label} {list} in the same folder; link one with: {commands}{note}"
    ))
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xedb8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

fn strip_quotes(value: &str) -> &str {
    let mut current = value.trim();
    loop {
        if current.len() >= 2 && current.starts_with('"') && current.ends_with('"') {
            current = current[1..current.len() - 1].trim();
        } else {
            return current;
        }
    }
}

/// Steam's stable unsigned appid variants for a non-Steam shortcut, matching
/// `oc-steam`'s compat mapping lookup. All are tried read-only when looking
/// for the shortcut's Proton prefix.
fn shortcut_app_id_candidates(raw_exe: &str, app_name: &str) -> Vec<u32> {
    let unquoted = strip_quotes(raw_exe);
    let quoted = format!("\"{unquoted}\"");
    let mut combined = Vec::new();
    for exe in [raw_exe, quoted.as_str(), unquoted] {
        for name in [app_name, &app_name.to_ascii_lowercase()] {
            combined.push(format!("{exe}{name}"));
            combined.push(format!("{name}{exe}"));
        }
    }
    let mut ids = Vec::new();
    let mut seen = BTreeSet::new();
    for text in combined {
        let id = crc32(text.as_bytes()) | 0x8000_0000;
        if seen.insert(id) {
            ids.push(id);
        }
    }
    ids
}

/// Read-only candidate PC prefix directories for a configured local game from
/// Steam's non-Steam shortcuts: the shortcut explicitly linked to the game
/// (stored identity) or an exact resolved exe + folder match. Never guesses by
/// name or folder alone, and returns every possible shortcut appid prefix so
/// the caller can refuse to choose silently when more than one has data.
pub fn shortcut_prefix_candidates_for_game(library: &Path, game: &LocalGame) -> Vec<PathBuf> {
    let library = resolved_home(library);
    let steam_root = steam_root_from_steamapps(&library);
    let game_dir = fs::canonicalize(&game.dir).unwrap_or_else(|_| resolved_home(&game.dir));
    let game_exe_identity = executable_identity(&game_dir.join(&game.exe));
    let mut seen_identities = BTreeSet::new();
    let mut prefixes = BTreeSet::new();
    for shortcut in oc_steam::scan_shortcuts(&steam_root) {
        if sanitize_name(&shortcut.app_name).is_none() {
            continue;
        }
        let Some(exe_path) = normalize_shortcut_path(&shortcut.exe) else {
            continue;
        };
        if !is_windows_exe_path(&exe_path) {
            continue;
        }
        let exe_identity = executable_identity(&exe_path);
        let start_dir = normalize_shortcut_path(&shortcut.start_dir);
        let chosen_dir = shortcut_chosen_dir(start_dir, &exe_path);
        let canonical_dir = fs::canonicalize(&chosen_dir).unwrap_or(chosen_dir);
        let identity_key =
            shortcut_identity_key(&exe_identity, &canonical_dir, &shortcut.launch_options);
        if !seen_identities.insert(identity_key.clone()) {
            continue;
        }
        let linked = game.detected_shortcut.as_deref() == Some(identity_key.as_str());
        let exact = canonical_dir == game_dir && exe_identity == game_exe_identity;
        if !linked && !exact {
            continue;
        }
        for appid in shortcut_app_id_candidates(&shortcut.exe, &shortcut.app_name) {
            prefixes.insert(library.join("compatdata").join(appid.to_string()));
        }
    }
    prefixes.into_iter().collect()
}
