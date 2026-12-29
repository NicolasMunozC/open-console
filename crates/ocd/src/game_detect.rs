//! Read-only detection of non-Steam games installed on the PC, starting with
//! Steam's non-Steam shortcuts.

use crate::config::{resolved_home, Config, LocalGame, LocalGameState};
use crate::local_game::{
    local_game_unavailable_reason, resolve_compat_mapping_tool, resolve_default_proton,
    steam_root_from_steamapps,
};
use crate::providers::GameSummary;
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

fn normalize_launch_options(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn shortcut_identity_key(exe: &Path, folder: &Path, options: &str) -> String {
    use sha1::{Digest, Sha1};
    let mut hasher = Sha1::new();
    hasher.update(b"steam-shortcut-identity-v2\0");
    for part in [
        exe.as_os_str().as_bytes(),
        folder.as_os_str().as_bytes(),
        options.as_bytes(),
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

fn id_matches_candidate(id: &str, base_id: &str) -> bool {
    id == base_id
        || id.strip_prefix(base_id).is_some_and(|suffix| {
            suffix.strip_prefix('-').is_some_and(|number| {
                !number.is_empty() && number.chars().all(|ch| ch.is_ascii_digit())
            })
        })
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
        let options = crate::text::plain_text(shortcut.launch_options.trim(), 120);
        notes.push(format!(
            "Steam launch options '{options}' were not imported as arguments; fill them in before testing or playing"
        ));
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

struct ResolvedShortcut {
    name: String,
    exe_identity: PathBuf,
    canonical_dir: PathBuf,
    rel_exe: String,
    normalized_options: String,
    identity_key: String,
    proton: Option<String>,
    notes: Vec<String>,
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
    let normalized_options = normalize_launch_options(&shortcut.launch_options);
    let identity_key = shortcut_identity_key(&exe_identity, &canonical_dir, &normalized_options);
    let (proton, notes) = shortcut_proton_and_notes(config, library, shortcut);
    Some(ResolvedShortcut {
        name,
        exe_identity,
        canonical_dir,
        rel_exe,
        normalized_options,
        identity_key,
        proton,
        notes,
    })
}

fn configured_game_identity(game: &LocalGame) -> String {
    let dir = fs::canonicalize(&game.dir).unwrap_or_else(|_| resolved_home(&game.dir));
    let exe_identity = executable_identity(&dir.join(&game.exe));
    let options = normalize_launch_options(&game.args.join(" "));
    shortcut_identity_key(&exe_identity, &dir, &options)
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
            .then_with(|| a.launch_options.cmp(&b.launch_options))
    });
    let mut used_ids: BTreeSet<String> = config
        .games
        .iter()
        .map(|game| game.id.clone())
        .chain(config.invalid_games.iter().map(|game| game.id.clone()))
        .collect();
    let mut hidden_identities: BTreeSet<String> = config
        .games
        .iter()
        .filter_map(|game| game.detected_shortcut.clone())
        .collect();
    for game in &config.games {
        hidden_identities.insert(configured_game_identity(game));
    }
    let mut seen_identities: BTreeSet<String> = BTreeSet::new();
    let mut detected = Vec::new();
    for shortcut in shortcuts {
        let Some(resolved) = resolve_shortcut(config, &library, &shortcut) else {
            continue;
        };
        if hidden_identities.contains(&resolved.identity_key)
            || !seen_identities.insert(resolved.identity_key.clone())
        {
            continue;
        }
        let id = unique_candidate_id(&resolved.name, &resolved.identity_key, &mut used_ids);
        let candidate = LocalGame {
            id: id.clone(),
            name: resolved.name.clone(),
            dir: resolved.canonical_dir.clone(),
            exe: resolved.rel_exe.clone(),
            args: Vec::new(),
            proton: resolved.proton.clone(),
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
                reason_parts.extend(resolved.notes);
                ("unavailable", bounded_notes_reason(&reason_parts))
            }
            None => ("pending", bounded_notes_reason(&resolved.notes)),
        };
        detected.push(GameSummary {
            source: "local".to_string(),
            id,
            name: resolved.name,
            fully_installed: true,
            state: state.to_string(),
            reason,
            dir: Some(resolved.canonical_dir),
            exe: Some(resolved.rel_exe),
            proton: resolved.proton,
            detected: true,
        });
    }
    detected
}

fn unique_unlinked<'a>(
    matches: &[&'a ResolvedShortcut],
    linked_elsewhere: &BTreeSet<String>,
) -> Option<&'a ResolvedShortcut> {
    let mut unique: BTreeMap<&str, &'a ResolvedShortcut> = BTreeMap::new();
    for candidate in matches {
        if !linked_elsewhere.contains(&candidate.identity_key) {
            unique.insert(candidate.identity_key.as_str(), *candidate);
        }
    }
    if unique.len() == 1 {
        unique.into_values().next()
    } else {
        None
    }
}

/// Match configured confirm/edit input to a detected Steam shortcut and
/// return its resolved Proton (if any) plus its identity key (resolved exe +
/// folder + normalized launch options). The key never contains an account id.
pub fn detected_shortcut_for_input(
    config: &Config,
    id: &str,
    name: &str,
    dir: &Path,
    exe: &str,
    args: &[String],
) -> Option<(Option<String>, String)> {
    let library = config.steamapps_path().ok()?;
    let steam_root = steam_root_from_steamapps(&library);
    let input_dir = fs::canonicalize(dir).unwrap_or_else(|_| resolved_home(dir));
    let input_exe_identity = executable_identity(&input_dir.join(exe));
    let input_name = sanitize_name(name);
    let input_options = normalize_launch_options(&args.join(" "));
    let input_identity_key = shortcut_identity_key(&input_exe_identity, &input_dir, &input_options);
    let linked_elsewhere: BTreeSet<String> = config
        .games
        .iter()
        .filter(|game| game.id != id)
        .filter_map(|game| game.detected_shortcut.clone())
        .collect();
    let mut resolved = Vec::new();
    for shortcut in oc_steam::scan_shortcuts(&steam_root) {
        if let Some(resolved_shortcut) = resolve_shortcut(config, &library, &shortcut) {
            resolved.push(resolved_shortcut);
        }
    }
    resolved.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| a.identity_key.cmp(&b.identity_key))
    });
    if let Some(exact) = resolved
        .iter()
        .find(|candidate| candidate.identity_key == input_identity_key)
    {
        if linked_elsewhere.contains(&input_identity_key) {
            return None;
        }
        return Some((exact.proton.clone(), exact.identity_key.clone()));
    }
    let id_matches: Vec<&ResolvedShortcut> = resolved
        .iter()
        .filter(|candidate| {
            id_matches_candidate(
                id,
                &candidate_base_id(&candidate.name, &candidate.identity_key),
            )
        })
        .collect();
    if !id_matches.is_empty() {
        return unique_unlinked(&id_matches, &linked_elsewhere)
            .map(|candidate| (candidate.proton.clone(), candidate.identity_key.clone()));
    }
    let mut strong: BTreeMap<&str, &ResolvedShortcut> = BTreeMap::new();
    let mut folder_candidates: BTreeMap<&str, &ResolvedShortcut> = BTreeMap::new();
    for candidate in &resolved {
        if linked_elsewhere.contains(&candidate.identity_key) {
            continue;
        }
        let same_exe = candidate.exe_identity == input_exe_identity;
        let same_folder = candidate.canonical_dir == input_dir;
        let same_name = input_name.as_deref() == Some(candidate.name.as_str());
        let same_rel_exe = candidate.rel_exe == exe;
        let same_options = candidate.normalized_options == input_options;
        if (same_exe && same_folder)
            || (same_folder && same_name)
            || (same_name && same_rel_exe && same_options)
        {
            strong.insert(candidate.identity_key.as_str(), candidate);
        }
        if same_folder {
            folder_candidates.insert(candidate.identity_key.as_str(), candidate);
        }
    }
    if strong.len() == 1 {
        let candidate = strong.values().next().expect("one strong candidate");
        return Some((candidate.proton.clone(), candidate.identity_key.clone()));
    }
    if !strong.is_empty() {
        return None;
    }
    if folder_candidates.len() == 1 {
        let candidate = folder_candidates
            .values()
            .next()
            .expect("one folder candidate");
        return Some((candidate.proton.clone(), candidate.identity_key.clone()));
    }
    None
}
