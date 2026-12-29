//! Read-only detection of non-Steam games installed on the PC, starting with
//! Steam's non-Steam shortcuts.

use crate::config::{resolved_home, Config, LocalGame, LocalGameState};
use crate::local_game::{
    local_game_unavailable_reason, resolve_compat_mapping_tool, resolve_default_proton,
    steam_root_from_steamapps,
};
use crate::providers::GameSummary;
use std::collections::BTreeSet;
use std::fs;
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

fn unique_candidate_id(name: &str, exe_identity: &Path, used: &mut BTreeSet<String>) -> String {
    let slug = slugify(name);
    let hash = fnv1a_32(exe_identity.to_string_lossy().as_bytes());
    let base = format!("{slug}-{hash:08x}");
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
) -> (Option<String>, Vec<String>) {
    let default = resolve_default_proton(config);
    let mut notes = Vec::new();
    let proton = match shortcut.compat_tool.as_deref().map(str::trim) {
        Some(raw) if !raw.is_empty() => match resolve_compat_mapping_tool(library, raw) {
            Some(resolved) => Some(resolved),
            None => {
                match &default {
                    Some(default_name) => notes.push(format!(
                        "Steam compatibility tool '{raw}' could not be resolved; using the PC default Proton '{default_name}'"
                    )),
                    None => notes.push(format!(
                        "Steam compatibility tool '{raw}' could not be resolved and no PC default Proton is installed"
                    )),
                }
                default
            }
        },
        _ => default,
    };
    if !shortcut.launch_options.trim().is_empty() {
        notes.push(
            "Steam launch options exist and are not imported as arguments; review them before playing"
                .to_string(),
        );
    }
    (proton, notes)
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

/// Read-only scan of Steam shortcuts not already present in the config.
pub fn detected_local_games(config: &Config) -> Vec<GameSummary> {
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
    });
    let mut used_ids: BTreeSet<String> = config
        .games
        .iter()
        .map(|game| game.id.clone())
        .chain(config.invalid_games.iter().map(|game| game.id.clone()))
        .collect();
    let mut seen_exes: BTreeSet<PathBuf> = config
        .games
        .iter()
        .map(|game| executable_identity(&game.dir.join(&game.exe)))
        .collect();
    let linked_shortcut_exes: BTreeSet<PathBuf> = config
        .games
        .iter()
        .filter_map(|game| game.detected_shortcut.as_deref())
        .map(PathBuf::from)
        .collect();
    let mut detected = Vec::new();
    for shortcut in shortcuts {
        let Some(name) = sanitize_name(&shortcut.app_name) else {
            continue;
        };
        let Some(exe_path) = normalize_shortcut_path(&shortcut.exe) else {
            continue;
        };
        if !is_windows_exe_path(&exe_path) {
            continue;
        }
        let exe_identity = executable_identity(&exe_path);
        if linked_shortcut_exes.contains(&exe_identity) || !seen_exes.insert(exe_identity.clone()) {
            continue;
        }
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
            .or_else(|| exe_path.file_name().map(PathBuf::from));
        let Some(relative) = relative else {
            continue;
        };
        let Some(exe) = relative_exe_string(&relative) else {
            continue;
        };
        let (proton, notes) = shortcut_proton_and_notes(config, &library, &shortcut);
        let id = unique_candidate_id(&name, &exe_identity, &mut used_ids);
        let candidate = LocalGame {
            id: id.clone(),
            name: name.clone(),
            dir: canonical_dir.clone(),
            exe: exe.clone(),
            args: Vec::new(),
            proton: proton.clone(),
            runner: "proton".to_string(),
            no_conhost: false,
            state: LocalGameState::Pending,
            reason: None,
            test_launched: false,
            test_definition: None,
            detected_shortcut: None,
        };
        let availability = local_game_unavailable_reason(config, &candidate);
        let (state, reason) = match availability {
            Some(availability) => {
                let mut reason_parts = vec![availability];
                reason_parts.extend(notes);
                ("unavailable", bounded_notes_reason(&reason_parts))
            }
            None => ("pending", bounded_notes_reason(&notes)),
        };
        detected.push(GameSummary {
            source: "local".to_string(),
            id,
            name,
            fully_installed: true,
            state: state.to_string(),
            reason,
            dir: Some(canonical_dir),
            exe: Some(exe),
            proton,
            detected: true,
        });
    }
    detected
}

/// Match configured confirm/edit input to a detected Steam shortcut and
/// return its resolved Proton (if any) plus the shortcut's canonical
/// executable identity (used only to avoid listing it twice; no account id).
pub fn detected_shortcut_for_input(
    config: &Config,
    id: &str,
    name: &str,
    dir: &Path,
    exe: &str,
) -> Option<(Option<String>, String)> {
    struct ShortcutMatch {
        identity: String,
        proton: Option<String>,
        exe_matches: bool,
        id_matches: bool,
        folder_name_matches: bool,
        folder_matches: bool,
    }
    let library = config.steamapps_path().ok()?;
    let steam_root = steam_root_from_steamapps(&library);
    let input_dir = fs::canonicalize(dir).unwrap_or_else(|_| resolved_home(dir));
    let input_exe_identity = executable_identity(&input_dir.join(exe));
    let input_name = sanitize_name(name);
    let mut matches = Vec::new();
    for shortcut in oc_steam::scan_shortcuts(&steam_root) {
        let Some(shortcut_name) = sanitize_name(&shortcut.app_name) else {
            continue;
        };
        let Some(exe_path) = normalize_shortcut_path(&shortcut.exe) else {
            continue;
        };
        if !is_windows_exe_path(&exe_path) {
            continue;
        }
        let shortcut_exe_identity = executable_identity(&exe_path);
        let identity_text = shortcut_exe_identity.to_string_lossy().into_owned();
        let base_id = format!(
            "{}-{:08x}",
            slugify(&shortcut_name),
            fnv1a_32(identity_text.as_bytes())
        );
        let id_matches = id == base_id
            || id.strip_prefix(&base_id).is_some_and(|suffix| {
                suffix.strip_prefix('-').is_some_and(|number| {
                    !number.is_empty() && number.chars().all(|ch| ch.is_ascii_digit())
                })
            });
        let exe_matches = shortcut_exe_identity == input_exe_identity;
        let start_dir = normalize_shortcut_path(&shortcut.start_dir);
        let chosen_dir = shortcut_chosen_dir(start_dir, &exe_path);
        let canonical_dir = fs::canonicalize(&chosen_dir).unwrap_or(chosen_dir);
        let folder_matches = canonical_dir == input_dir;
        let folder_name_matches =
            folder_matches && input_name.as_deref() == Some(shortcut_name.as_str());
        if !(exe_matches || id_matches || folder_matches) {
            continue;
        }
        let (proton, _) = shortcut_proton_and_notes(config, &library, &shortcut);
        matches.push(ShortcutMatch {
            identity: identity_text,
            proton,
            exe_matches,
            id_matches,
            folder_name_matches,
            folder_matches,
        });
    }
    let mut by_exe = None;
    let mut by_id = None;
    let mut by_folder_name = None;
    for found in &matches {
        let candidate = (found.proton.clone(), found.identity.clone());
        if found.exe_matches {
            by_exe.get_or_insert(candidate.clone());
        }
        if found.id_matches {
            by_id.get_or_insert(candidate.clone());
        }
        if found.folder_name_matches {
            by_folder_name.get_or_insert(candidate);
        }
    }
    let folder_matches: Vec<&ShortcutMatch> = matches
        .iter()
        .filter(|found| found.folder_matches)
        .collect();
    // A shortcut's identity is its resolved executable plus the folder.
    // Display names are not part of it: the same shortcut copied into several
    // Steam accounts (or renamed) is still one physical game, while two
    // different executables in the folder remain two distinct games.
    let folder_identities: BTreeSet<&str> = folder_matches
        .iter()
        .map(|found| found.identity.as_str())
        .collect();
    let by_folder = if folder_identities.len() == 1 {
        let only = folder_matches[0];
        let linked_elsewhere = config.games.iter().any(|game| {
            game.id != id && game.detected_shortcut.as_deref() == Some(only.identity.as_str())
        });
        if linked_elsewhere {
            None
        } else {
            Some((only.proton.clone(), only.identity.clone()))
        }
    } else {
        None
    };
    by_exe.or(by_id).or(by_folder_name).or(by_folder)
}
