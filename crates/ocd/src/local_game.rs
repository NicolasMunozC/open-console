//! Hand-added local games: strict validation, default Proton resolution and
//! config mutations shared by the CLI and the daemon.

use crate::config::{
    data_dir_from_env, paths_overlap, resolved_home, user_home_from_env, validate_named, Config,
    LocalGame, Profile,
};
use crate::error::OcdError;
use crate::store::update_config;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone)]
pub struct LocalGameInput {
    pub id: String,
    pub name: String,
    pub dir: String,
    pub exe: String,
    pub args: Vec<String>,
    pub proton: Option<String>,
    pub no_conhost: bool,
}

pub fn validate_game_id(id: &str) -> Result<(), String> {
    let mut chars = id.chars();
    let valid = match chars.next() {
        Some(first) if first.is_ascii_lowercase() || first.is_ascii_digit() => {
            id.len() <= 32
                && chars
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
        }
        _ => false,
    };
    if valid {
        Ok(())
    } else {
        Err(format!(
            "invalid game id '{id}': must be 1-32 characters of a-z, 0-9, '-' or '_', starting with a letter or digit"
        ))
    }
}

pub fn validate_game_name(id: &str, name: &str) -> Result<(), String> {
    validate_named("game", id, name)
}

fn path_has_parent_dir(path: &Path) -> bool {
    path.components()
        .any(|component| matches!(component, Component::ParentDir))
}

fn path_has_nul(path: &Path) -> bool {
    path.as_os_str().as_bytes().contains(&0)
}

fn path_has_control(path: &Path) -> bool {
    path.as_os_str()
        .as_bytes()
        .iter()
        .any(|byte| *byte < 0x20 || *byte == 0x7f)
}

pub fn validate_proton_name(raw: &str) -> Result<(), String> {
    let echoed = crate::text::bounded_echo(raw, 64);
    let valid = !raw.is_empty()
        && raw.len() <= 128
        && raw != "."
        && raw != ".."
        && !raw.chars().any(char::is_control)
        && !raw.contains('/')
        && !raw.contains('\\')
        && !raw.contains(':')
        && !raw.contains(',')
        && !raw.contains('\0');
    if valid {
        Ok(())
    } else {
        Err(format!("invalid Proton tool name '{echoed}'"))
    }
}

fn validate_exe_syntax(id: &str, exe: &str) -> Result<(), String> {
    if exe.is_empty() {
        return Err(format!("game '{id}' exe must not be empty"));
    }
    if exe.contains('\0') {
        return Err(format!("game '{id}' exe must not contain NUL"));
    }
    if exe.chars().any(char::is_control) {
        return Err(format!(
            "game '{id}' exe must not contain control characters"
        ));
    }
    if exe.contains('\\') {
        return Err(format!(
            "game '{id}' exe must use '/' as path separator (no '\\'): '{exe}'"
        ));
    }
    let path = Path::new(exe);
    if path.is_absolute() {
        return Err(format!("game exe must be a relative path: '{exe}'"));
    }
    if path_has_parent_dir(path) {
        return Err(format!("game exe must not contain '..': '{exe}'"));
    }
    let has_normal = path
        .components()
        .any(|component| matches!(component, Component::Normal(_)));
    if !has_normal {
        return Err(format!("game '{id}' exe must name a file"));
    }
    Ok(())
}

fn validate_args(id: &str, args: &[String]) -> Result<(), String> {
    if args.len() > 64 {
        return Err(format!("game '{id}' has too many arguments (max 64)"));
    }
    for arg in args {
        if arg.len() > 4096 || arg.contains('\0') {
            return Err(format!(
                "game '{id}' argument must be at most 4096 bytes without NUL"
            ));
        }
    }
    Ok(())
}

/// Static rules checked on load as well as on `game add`.
pub fn validate_local_game_static(game: &LocalGame) -> Result<(), String> {
    validate_game_id(&game.id)?;
    validate_game_name(&game.id, &game.name)?;
    if game.dir.as_os_str().is_empty() {
        return Err(format!("game '{}' dir must not be empty", game.id));
    }
    if path_has_nul(&game.dir) {
        return Err(format!("game '{}' dir must not contain NUL", game.id));
    }
    if path_has_control(&game.dir) {
        return Err(format!(
            "game '{}' dir must not contain control characters",
            game.id
        ));
    }
    if !game.dir.is_absolute() {
        return Err(format!(
            "game '{}' dir must be absolute: '{}'",
            game.id,
            game.dir.display()
        ));
    }
    if path_has_parent_dir(&game.dir) {
        return Err(format!(
            "game '{}' dir must not contain '..': '{}'",
            game.id,
            game.dir.display()
        ));
    }
    validate_exe_syntax(&game.id, &game.exe)?;
    validate_args(&game.id, &game.args)?;
    if let Some(proton) = &game.proton {
        validate_proton_name(proton)?;
    }
    if game.runner != "proton" {
        let runner = crate::text::bounded_echo(&game.runner, 32);
        return Err(format!(
            "game '{}' runner '{runner}' is not supported (supported: proton)",
            game.id
        ));
    }
    if let Some(reason) = &game.reason {
        let trimmed = reason.trim();
        if trimmed.is_empty()
            || reason.chars().count() > 512
            || reason.chars().any(char::is_control)
        {
            return Err(format!(
                "game '{}' has an invalid pending reason (1-512 characters, no control characters)",
                game.id
            ));
        }
    }
    if game.state == crate::config::LocalGameState::Ready
        && (game.reason.is_some() || game.test_launched)
    {
        return Err(format!(
            "game '{}' is ready and must not have a pending reason or test_launched flag",
            game.id
        ));
    }
    Ok(())
}

/// Host/profile/data/config/library path overlap rules for one game folder.
#[allow(clippy::too_many_arguments)]
pub fn validate_local_game_against_host(
    config: &Config,
    id: &str,
    dir: &Path,
    user_home: Option<&Path>,
    data_dir: Option<&Path>,
    library: Option<&Path>,
    config_dir: Option<&Path>,
) -> Result<(), String> {
    let runtime_dir = crate::config::runtime_dir_from_env().ok();
    validate_local_game_host_checks(
        &config.profiles,
        &config.games,
        id,
        dir,
        user_home,
        data_dir,
        library,
        config_dir,
        runtime_dir.as_deref(),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn validate_local_game_host_checks(
    profiles: &[Profile],
    games: &[LocalGame],
    id: &str,
    dir: &Path,
    user_home: Option<&Path>,
    data_dir: Option<&Path>,
    library: Option<&Path>,
    config_dir: Option<&Path>,
    runtime_dir: Option<&Path>,
) -> Result<(), String> {
    let resolved = resolved_home(dir);
    for root in [
        "/etc", "/usr", "/bin", "/sbin", "/lib", "/lib64", "/boot", "/proc", "/sys", "/dev",
    ] {
        let system_root = Path::new(root);
        if resolved == system_root || resolved.starts_with(system_root) {
            return Err(format!(
                "game '{id}' dir '{}' is inside the system directory '{root}'",
                resolved.display()
            ));
        }
    }
    // /run is a tmpfs with runtime state and services, but removable drives
    // are mounted under /run/media/<user>/... and are normal game locations.
    if (resolved == Path::new("/run") || resolved.starts_with("/run"))
        && !resolved.starts_with("/run/media/")
    {
        return Err(format!(
            "game '{id}' dir '{}' is inside the runtime or system part of /run",
            resolved.display()
        ));
    }
    if let Some(runtime) = runtime_dir {
        let runtime = resolved_home(runtime);
        if paths_overlap(&resolved, &runtime) {
            return Err(format!(
                "game '{id}' dir '{}' overlaps the runtime directory '{}'",
                resolved.display(),
                runtime.display()
            ));
        }
    }
    if let Ok(xdg) = std::env::var("XDG_RUNTIME_DIR") {
        let xdg = PathBuf::from(xdg);
        if xdg.is_absolute() && paths_overlap(&resolved, &resolved_home(&xdg)) {
            return Err(format!(
                "game '{id}' dir '{}' overlaps the runtime directory '{}'",
                resolved.display(),
                xdg.display()
            ));
        }
    }
    if let Some(home) = user_home {
        let home = resolved_home(home);
        if resolved == home || home.starts_with(&resolved) {
            return Err(format!(
                "game '{id}' dir '{}' must not be the user HOME '{}' or contain it",
                resolved.display(),
                home.display()
            ));
        }
    }
    for profile in profiles {
        let profile_home = resolved_home(&profile.home);
        if paths_overlap(&resolved, &profile_home) {
            return Err(format!(
                "game '{id}' dir '{}' overlaps profile '{}' home '{}'",
                resolved.display(),
                profile.id,
                profile_home.display()
            ));
        }
    }
    if let Some(data) = data_dir {
        let data = resolved_home(data);
        if paths_overlap(&resolved, &data) {
            return Err(format!(
                "game '{id}' dir '{}' overlaps the ocd data directory '{}'",
                resolved.display(),
                data.display()
            ));
        }
    }
    if let Some(config) = config_dir {
        let config = resolved_home(config);
        if paths_overlap(&resolved, &config) {
            return Err(format!(
                "game '{id}' dir '{}' overlaps the ocd config directory '{}'",
                resolved.display(),
                config.display()
            ));
        }
    }
    if let Some(library) = library {
        let library = resolved_home(library);
        if paths_overlap(&resolved, &library) {
            return Err(format!(
                "game '{id}' dir '{}' overlaps the Steam library '{}'",
                resolved.display(),
                library.display()
            ));
        }
    }
    for other in games {
        if other.id == id {
            continue;
        }
        let other_dir = resolved_home(&other.dir);
        if resolved != other_dir
            && (resolved.starts_with(&other_dir) || other_dir.starts_with(&resolved))
        {
            return Err(format!(
                "game '{id}' dir '{}' overlaps game '{}' dir '{}'",
                resolved.display(),
                other.id,
                other_dir.display()
            ));
        }
    }
    Ok(())
}

pub fn steam_root_from_steamapps(configured: &Path) -> PathBuf {
    if configured.file_name() == Some(OsStr::new("steamapps")) {
        return configured
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| configured.to_path_buf());
    }
    if configured.join("steamapps").is_dir() {
        return configured.to_path_buf();
    }
    configured
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| configured.to_path_buf())
}

pub fn compat_tools_dir_for_steamapps(configured: &Path) -> PathBuf {
    steam_root_from_steamapps(configured).join("compatibilitytools.d")
}

fn tool_dir_candidates_for_library(library: &Path, name: &str) -> Vec<PathBuf> {
    vec![
        library.join("common").join(name),
        compat_tools_dir_for_steamapps(library).join(name),
    ]
}

fn tool_exists_at(dir: &Path) -> bool {
    let manifest = dir.join("toolmanifest.vdf");
    let proton = dir.join("proton");
    fs::symlink_metadata(dir).is_ok_and(|meta| meta.is_dir())
        && fs::metadata(&manifest).is_ok_and(|meta| meta.is_file())
        && fs::metadata(&proton).is_ok_and(|meta| meta.is_file())
}

/// Directory of an installed Proton tool in the PC library or
/// compatibilitytools.d, if present.
pub fn find_proton_tool_at(library: &Path, name: &str) -> Option<PathBuf> {
    tool_dir_candidates_for_library(library, name)
        .into_iter()
        .find(|candidate| tool_exists_at(candidate))
}

pub fn find_proton_tool(config: &Config, name: &str) -> Option<PathBuf> {
    let library = config.steamapps_path().ok()?;
    find_proton_tool_at(&library, name)
}

/// Resolve a Steam `CompatToolMapping` tool name (for example
/// `proton_experimental`, `proton_11` or a compatibility tool directory name)
/// to the tool directory name the PC actually has.
pub fn resolve_compat_mapping_tool(library: &Path, raw: &str) -> String {
    let raw = raw.trim();
    if find_proton_tool_at(library, raw).is_some() {
        return raw.to_string();
    }
    let lower = raw.to_ascii_lowercase();
    if lower == "proton_experimental" {
        return "Proton - Experimental".to_string();
    }
    if let Some(digits) = lower.strip_prefix("proton_") {
        if !digits.is_empty() && digits.chars().all(|ch| ch.is_ascii_digit()) {
            let wanted = digits.parse::<u32>().ok();
            let common = library.join("common");
            let mut matches: Vec<String> = Vec::new();
            if let (Some(wanted), Ok(entries)) = (wanted, fs::read_dir(&common)) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    let Some(rest) = name.strip_prefix("Proton ") else {
                        continue;
                    };
                    let first = rest
                        .split(|ch: char| !ch.is_ascii_digit())
                        .find(|part| !part.is_empty())
                        .and_then(|part| part.parse::<u32>().ok());
                    if first == Some(wanted) && tool_exists_at(&common.join(&name)) {
                        matches.push(name);
                    }
                }
            }
            matches.sort();
            if let Some(name) = matches.into_iter().next() {
                return name;
            }
            return format!("Proton {digits}");
        }
    }
    raw.to_string()
}

fn version_key(name: &str) -> Vec<u32> {
    name.split(|ch: char| !ch.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .filter_map(|part| part.parse::<u32>().ok())
        .collect()
}

/// Sensible default from what the PC has: `Proton - Experimental`, then the
/// highest `Proton <version>` in the library, then the first compatibility
/// tool in `compatibilitytools.d`.
pub fn resolve_default_proton(config: &Config) -> Option<String> {
    let library = config.steamapps_path().ok()?;
    resolve_default_proton_at(&library)
}

pub fn resolve_default_proton_at(library: &Path) -> Option<String> {
    let common = library.join("common");
    if tool_exists_at(&common.join("Proton - Experimental")) {
        return Some("Proton - Experimental".to_string());
    }
    let mut library_protons: Vec<(Vec<u32>, String)> = Vec::new();
    if let Ok(entries) = fs::read_dir(&common) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with("Proton ") {
                continue;
            }
            if tool_exists_at(&common.join(&name)) {
                library_protons.push((version_key(&name), name));
            }
        }
    }
    if let Some((_, name)) = library_protons.into_iter().max() {
        return Some(name);
    }
    let compat = compat_tools_dir_for_steamapps(library);
    let mut names: Vec<String> = Vec::new();
    if let Ok(entries) = fs::read_dir(&compat) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if validate_proton_name(&name).is_ok() && tool_exists_at(&compat.join(&name)) {
                names.push(name);
            }
        }
    }
    names.sort();
    names.into_iter().next()
}

fn dir_tree_has_file(path: &Path) -> bool {
    let Ok(entries) = fs::read_dir(path) else {
        return true;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            return true;
        };
        if !meta.is_dir() || meta.file_type().is_symlink() {
            return true;
        }
        if dir_tree_has_file(&path) {
            return true;
        }
    }
    false
}

/// Return the profile layer path when it holds anything besides empty
/// directories (saves, a prefix, a game-folder write, a symlink, a special
/// file). Empty folders created by a pick are not old data.
fn local_game_profile_data_path(data_dir: Option<&Path>, id: &str) -> Option<PathBuf> {
    let data_dir = data_dir?;
    let profiles = data_dir.join("profiles");
    let entries = fs::read_dir(&profiles).ok()?;
    for entry in entries.flatten() {
        let layer = entry.path().join("lib-upper").join("local").join(id);
        let Ok(meta) = fs::symlink_metadata(&layer) else {
            continue;
        };
        if !meta.is_dir() || meta.file_type().is_symlink() || dir_tree_has_file(&layer) {
            return Some(layer);
        }
    }
    None
}

/// Return `Some(reason)` when a configured local game is not ready to mount
/// or launch. Invalid entries are shown this way instead of failing config load.
#[allow(clippy::too_many_arguments)]
pub fn local_game_unavailable_reason_with(
    game: &LocalGame,
    profiles: &[Profile],
    games: &[LocalGame],
    user_home: Option<&Path>,
    data_dir: Option<&Path>,
    library: Option<&Path>,
    config_dir: Option<&Path>,
    runtime_dir: Option<&Path>,
) -> Option<String> {
    if let Err(reason) = validate_local_game_static(game) {
        return Some(reason);
    }
    if games.iter().filter(|other| other.id == game.id).count() > 1 {
        return Some(format!(
            "duplicate game id '{}': every [[games]] entry with this id is unavailable; remove or change the duplicates",
            game.id
        ));
    }
    match fs::symlink_metadata(&game.dir) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Some(format!(
                "game folder is a symlink (symlink changed): '{}'",
                game.dir.display()
            ));
        }
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => {
            return Some(format!(
                "game folder is not a directory: '{}'",
                game.dir.display()
            ));
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Some(format!(
                "game folder does not exist: '{}'",
                game.dir.display()
            ));
        }
        Err(err) => {
            return Some(format!(
                "cannot access game folder '{}': {err}",
                game.dir.display()
            ));
        }
    }
    let canonical = match fs::canonicalize(&game.dir) {
        Ok(path) => path,
        Err(err) => {
            return Some(format!(
                "cannot resolve game folder '{}': {err}",
                game.dir.display()
            ));
        }
    };
    let stored = resolved_home(&game.dir);
    if canonical != stored {
        return Some(format!(
            "game folder resolves differently than configured (symlink changed): '{}' -> '{}'",
            game.dir.display(),
            canonical.display()
        ));
    }
    if let Err(reason) = validate_local_game_host_checks(
        profiles,
        games,
        &game.id,
        &canonical,
        user_home,
        data_dir,
        library,
        config_dir,
        runtime_dir,
    ) {
        return Some(reason);
    }
    let candidate_exe = canonical.join(&game.exe);
    match fs::metadata(&candidate_exe) {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => {
            return Some(format!(
                "game exe is not a regular file: '{}'",
                candidate_exe.display()
            ));
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Some(format!(
                "game exe does not exist: '{}'",
                candidate_exe.display()
            ));
        }
        Err(err) => {
            return Some(format!(
                "cannot access game exe '{}': {err}",
                candidate_exe.display()
            ));
        }
    }
    match fs::canonicalize(&candidate_exe) {
        Ok(exe) if exe.starts_with(&canonical) && exe != canonical => {}
        Ok(_) => {
            return Some(format!(
                "game exe is outside the game folder: '{}'",
                candidate_exe.display()
            ));
        }
        Err(err) => {
            return Some(format!(
                "cannot resolve game exe '{}': {err}",
                candidate_exe.display()
            ));
        }
    }
    let Some(library) = library else {
        return Some("Steam library path is unavailable".to_string());
    };
    match game.proton.as_deref() {
        Some(name) => {
            if find_proton_tool_at(library, name).is_none() {
                return Some(format!(
                    "Proton tool '{name}' not found in the Steam library or compatibilitytools.d"
                ));
            }
        }
        None => {
            if resolve_default_proton_at(library).is_none() {
                return Some(
                    "no Proton tool found in the Steam library or compatibilitytools.d".to_string(),
                );
            }
        }
    }
    None
}

pub fn local_game_unavailable_reason(config: &Config, game: &LocalGame) -> Option<String> {
    let data_dir = data_dir_from_env().ok();
    let library = config.steamapps_path().ok();
    let config_dir = crate::config::config_dir_from_env().ok();
    let runtime_dir = crate::config::runtime_dir_from_env().ok();
    local_game_unavailable_reason_with(
        game,
        &config.profiles,
        &config.games,
        user_home_from_env().as_deref(),
        data_dir.as_deref(),
        library.as_deref(),
        config_dir.as_deref(),
        runtime_dir.as_deref(),
    )
}

/// Effective public state of a configured local game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalGameStatus {
    pub state: &'static str,
    pub reason: Option<String>,
}

/// Computes ready/pending/unavailable from the stored state plus the live
/// filesystem checks. Unavailable wins over pending, so a pending game whose
/// folder or Proton disappears is shown honestly.
pub fn local_game_status(config: &Config, game: &LocalGame) -> LocalGameStatus {
    if let Some(reason) = local_game_unavailable_reason(config, game) {
        return LocalGameStatus {
            state: "unavailable",
            reason: Some(reason),
        };
    }
    if game.state == crate::config::LocalGameState::Pending {
        return LocalGameStatus {
            state: "pending",
            reason: game.reason.clone(),
        };
    }
    LocalGameStatus {
        state: "ready",
        reason: None,
    }
}

/// Validate a new hand-added game against the filesystem and candidate
/// config without mutating it.
pub fn validate_local_game_for_config(
    config: &Config,
    input: &LocalGameInput,
) -> Result<LocalGame, OcdError> {
    validate_local_game_for_config_inner(config, input, crate::config::LocalGameState::Ready, false)
}

fn validate_local_game_for_config_inner(
    config: &Config,
    input: &LocalGameInput,
    state: crate::config::LocalGameState,
    allow_pending_update: bool,
) -> Result<LocalGame, OcdError> {
    validate_game_id(&input.id).map_err(OcdError::Failure)?;
    validate_game_name(&input.id, &input.name).map_err(OcdError::Failure)?;
    validate_args(&input.id, &input.args).map_err(OcdError::Failure)?;
    if let Some(proton) = &input.proton {
        validate_proton_name(proton).map_err(OcdError::Failure)?;
    }
    let raw_dir = Path::new(&input.dir);
    if input.dir.is_empty() {
        return Err(OcdError::failure("game dir must not be empty"));
    }
    if !raw_dir.is_absolute() {
        return Err(OcdError::failure(format!(
            "game dir must be an absolute path: '{}'",
            input.dir
        )));
    }
    if path_has_parent_dir(raw_dir) {
        return Err(OcdError::failure(format!(
            "game dir must not contain '..': '{}'",
            input.dir
        )));
    }
    if path_has_nul(raw_dir) {
        return Err(OcdError::failure("game dir must not contain NUL"));
    }
    if path_has_control(raw_dir) {
        return Err(OcdError::failure(
            "game dir must not contain control characters",
        ));
    }
    let metadata = match fs::metadata(raw_dir) {
        Ok(metadata) if metadata.is_dir() => metadata,
        Ok(_) => {
            return Err(OcdError::failure(format!(
                "game dir is not a directory: '{}'",
                input.dir
            )))
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(OcdError::failure(format!(
                "game dir does not exist: '{}'",
                input.dir
            )))
        }
        Err(err) => {
            return Err(OcdError::failure(format!(
                "cannot access game dir '{}': {err}",
                input.dir
            )))
        }
    };
    let _ = metadata;
    let canonical_dir = fs::canonicalize(raw_dir).map_err(|err| {
        OcdError::failure(format!("cannot resolve game dir '{}': {err}", input.dir))
    })?;
    let user_home = user_home_from_env();
    let data_dir = data_dir_from_env().ok();
    let library = config.steamapps_path().ok();
    let config_dir = crate::config::config_dir_from_env().ok();
    validate_local_game_against_host(
        config,
        &input.id,
        &canonical_dir,
        user_home.as_deref(),
        data_dir.as_deref(),
        library.as_deref(),
        config_dir.as_deref(),
    )
    .map_err(OcdError::Failure)?;
    let updating_pending = config
        .games
        .iter()
        .find(|game| game.id == input.id)
        .is_some_and(|game| game.state == crate::config::LocalGameState::Pending);
    if config.games.iter().any(|game| game.id == input.id)
        && !(allow_pending_update && updating_pending)
    {
        return Err(OcdError::failure(format!(
            "game '{}' already exists",
            input.id
        )));
    }
    if !updating_pending {
        if let Some(layer) = local_game_profile_data_path(data_dir.as_deref(), &input.id) {
            return Err(OcdError::failure(format!(
                "game '{}' already has local profile data in '{}' (old saves are kept); use a new game id to keep them, or delete that directory to discard them before reusing the id",
                input.id,
                layer.display()
            )));
        }
    }
    validate_exe_syntax(&input.id, &input.exe).map_err(OcdError::Failure)?;
    let candidate_exe = canonical_dir.join(&input.exe);
    let exe_meta = match fs::metadata(&candidate_exe) {
        Ok(meta) if meta.is_file() => meta,
        Ok(_) => {
            return Err(OcdError::failure(format!(
                "game exe is not a regular file: '{}'",
                candidate_exe.display()
            )))
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(OcdError::failure(format!(
                "game exe does not exist: '{}'",
                candidate_exe.display()
            )))
        }
        Err(err) => {
            return Err(OcdError::failure(format!(
                "cannot access game exe '{}': {err}",
                candidate_exe.display()
            )))
        }
    };
    let _ = exe_meta;
    let canonical_exe = fs::canonicalize(&candidate_exe).map_err(|err| {
        OcdError::failure(format!(
            "cannot resolve game exe '{}': {err}",
            candidate_exe.display()
        ))
    })?;
    if canonical_exe == canonical_dir || !canonical_exe.starts_with(&canonical_dir) {
        return Err(OcdError::failure(format!(
            "game exe is outside the game dir: '{}'",
            candidate_exe.display()
        )));
    }
    if !fs::metadata(&canonical_exe).is_ok_and(|meta| meta.is_file()) {
        return Err(OcdError::failure(format!(
            "game exe is not a regular file: '{}'",
            candidate_exe.display()
        )));
    }
    let proton = match &input.proton {
        Some(name) => {
            if find_proton_tool(config, name).is_none() {
                return Err(OcdError::failure(format!(
                    "Proton tool '{name}' not found in the Steam library or compatibilitytools.d"
                )));
            }
            name.clone()
        }
        None => resolve_default_proton(config).ok_or_else(|| {
            OcdError::failure(
                "no Proton tool found; pass --proton or install one in the Steam library common/ or compatibilitytools.d",
            )
        })?,
    };
    Ok(LocalGame {
        id: input.id.clone(),
        name: input.name.clone(),
        dir: canonical_dir,
        exe: input.exe.clone(),
        args: input.args.clone(),
        proton: Some(proton),
        runner: "proton".to_string(),
        no_conhost: input.no_conhost,
        state,
        reason: None,
        test_launched: false,
    })
}

pub fn add_local_game(config_path: &Path, input: LocalGameInput) -> Result<LocalGame, OcdError> {
    update_config(config_path, |config| {
        let game = validate_local_game_for_config(config, &input)?;
        config.games.push(game.clone());
        Ok(game)
    })
}

pub fn add_local_game_in_config(
    config: &mut Config,
    input: &LocalGameInput,
) -> Result<LocalGame, OcdError> {
    let game = validate_local_game_for_config(config, input)?;
    config.games.push(game.clone());
    Ok(game)
}

pub fn confirm_local_game_in_config(
    config: &mut Config,
    input: &LocalGameInput,
) -> Result<LocalGame, OcdError> {
    let game = validate_local_game_for_config_inner(
        config,
        input,
        crate::config::LocalGameState::Pending,
        true,
    )?;
    if let Some(index) = config.games.iter().position(|entry| entry.id == game.id) {
        config.games[index] = game.clone();
    } else {
        config.games.push(game.clone());
    }
    Ok(game)
}

pub fn confirm_local_game(
    config_path: &Path,
    input: LocalGameInput,
) -> Result<LocalGame, OcdError> {
    update_config(config_path, |config| {
        confirm_local_game_in_config(config, &input)
    })
}

pub fn mark_local_game_test_launched_in_config(
    config: &mut Config,
    id: &str,
) -> Result<LocalGame, OcdError> {
    let index = config
        .games
        .iter()
        .position(|game| game.id == id)
        .ok_or_else(|| OcdError::failure(format!("game '{id}' does not exist")))?;
    if config.games[index].state != crate::config::LocalGameState::Pending {
        return Err(OcdError::failure(format!("game '{id}' is not pending")));
    }
    config.games[index].test_launched = true;
    config.games[index].reason = None;
    Ok(config.games[index].clone())
}

fn validate_test_failure_reason(id: &str, raw: &str) -> Result<String, OcdError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(OcdError::failure(format!(
            "test failure reason for game '{id}' must not be empty"
        )));
    }
    if trimmed.chars().count() > 512 {
        return Err(OcdError::failure(format!(
            "test failure reason for game '{id}' must be at most 512 characters"
        )));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(OcdError::failure(format!(
            "test failure reason for game '{id}' must not contain control characters"
        )));
    }
    Ok(trimmed.to_string())
}

pub fn record_local_game_test_result_in_config(
    config: &mut Config,
    id: &str,
    worked: bool,
    reason: Option<String>,
) -> Result<LocalGame, OcdError> {
    let index = config
        .games
        .iter()
        .position(|game| game.id == id)
        .ok_or_else(|| OcdError::failure(format!("game '{id}' does not exist")))?;
    let mut game = config.games[index].clone();
    if game.state != crate::config::LocalGameState::Pending {
        return Err(OcdError::failure(format!("game '{id}' is not pending")));
    }
    if !game.test_launched {
        return Err(OcdError::failure(format!(
            "game '{id}' has no test launch to report; run 'ocd game test' first"
        )));
    }
    if worked {
        if let Some(unavailable) = local_game_unavailable_reason(config, &game) {
            return Err(OcdError::failure(format!(
                "game '{id}' is unavailable: {unavailable}"
            )));
        }
        game.state = crate::config::LocalGameState::Ready;
        game.reason = None;
        game.test_launched = false;
    } else {
        let reason = match reason {
            Some(raw) => validate_test_failure_reason(id, &raw)?,
            None => "the test launch did not work".to_string(),
        };
        game.reason = Some(reason);
        game.test_launched = false;
    }
    config.games[index] = game.clone();
    Ok(game)
}

pub fn record_local_game_test_result(
    config_path: &Path,
    id: &str,
    worked: bool,
    reason: Option<String>,
) -> Result<LocalGame, OcdError> {
    update_config(config_path, |config| {
        record_local_game_test_result_in_config(config, id, worked, reason)
    })
}

pub fn remove_local_game_from_config(config: &mut Config, id: &str) -> Result<String, OcdError> {
    if let Some(index) = config.games.iter().position(|game| game.id == id) {
        config.games.remove(index);
        return Ok(id.to_string());
    }
    if let Some(index) = config.invalid_games.iter().position(|game| game.id == id) {
        config.invalid_games.remove(index);
        return Ok(id.to_string());
    }
    Err(OcdError::failure(format!("game '{id}' does not exist")))
}

pub fn remove_local_game(config_path: &Path, id: &str) -> Result<String, OcdError> {
    update_config(config_path, |config| {
        remove_local_game_from_config(config, id)
    })
}

#[cfg(test)]
mod host_path_tests {
    use super::*;
    use crate::config::Profile;

    fn check(
        id: &str,
        dir: &str,
        user_home: Option<&Path>,
        runtime: Option<&Path>,
    ) -> Result<(), String> {
        validate_local_game_host_checks(
            &[] as &[Profile],
            &[] as &[LocalGame],
            id,
            Path::new(dir),
            user_home,
            None,
            None,
            None,
            runtime,
        )
    }

    #[test]
    fn mounted_drive_paths_are_allowed_while_run_runtime_and_system_parts_are_refused() {
        let runtime = Path::new("/run/user/1000/open-console");
        assert_eq!(
            check("usb", "/run/media/tester/USB/Game", None, Some(runtime)),
            Ok(())
        );
        assert_eq!(check("mnt", "/mnt/games/Game", None, Some(runtime)), Ok(()));
        assert_eq!(
            check("media", "/media/tester/Game", None, Some(runtime)),
            Ok(())
        );
        for denied in [
            "/run",
            "/run/user/1000/Game",
            "/run/systemd/Game",
            "/run/udev/Game",
            "/run/oc-ctl/Game",
            "/run/open-console/Game",
        ] {
            let result = check("bad", denied, None, Some(runtime));
            assert!(result.is_err(), "{denied} was allowed");
        }
    }
}
