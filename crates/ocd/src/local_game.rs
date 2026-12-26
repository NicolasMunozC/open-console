//! Hand-added local games: strict validation, default Proton resolution and
//! config mutations shared by the CLI and the daemon.

use crate::config::{
    data_dir_from_env, paths_overlap, resolved_home, user_home_from_env, validate_named, Config,
    LocalGame,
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

pub fn validate_proton_name(raw: &str) -> Result<(), String> {
    let echoed = crate::text::bounded_echo(raw, 64);
    let valid = !raw.is_empty()
        && raw.len() <= 128
        && raw != "."
        && raw != ".."
        && !raw.chars().any(char::is_control)
        && !raw.contains('/')
        && !raw.contains('\\')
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
    Ok(())
}

/// Host/profile/data/config/library path overlap rules for one game folder.
pub fn validate_local_game_against_host(
    config: &Config,
    id: &str,
    dir: &Path,
    user_home: Option<&Path>,
    data_dir: Option<&Path>,
    library: Option<&Path>,
    config_dir: Option<&Path>,
) -> Result<(), String> {
    let resolved = resolved_home(dir);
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
    for profile in &config.profiles {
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

fn tool_dir_candidates(config: &Config, name: &str) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(library) = config.steamapps_path() {
        candidates.push(library.join("common").join(name));
        candidates.push(compat_tools_dir_for_steamapps(&library).join(name));
    }
    candidates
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
pub fn find_proton_tool(config: &Config, name: &str) -> Option<PathBuf> {
    tool_dir_candidates(config, name)
        .into_iter()
        .find(|candidate| tool_exists_at(candidate))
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
    let compat = compat_tools_dir_for_steamapps(&library);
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

/// Validate a new hand-added game against the filesystem and candidate
/// config without mutating it.
pub fn validate_local_game_for_config(
    config: &Config,
    input: &LocalGameInput,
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
    if config.games.iter().any(|game| game.id == input.id) {
        return Err(OcdError::failure(format!(
            "game '{}' already exists",
            input.id
        )));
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

pub fn remove_local_game_from_config(config: &mut Config, id: &str) -> Result<LocalGame, OcdError> {
    let index = config
        .games
        .iter()
        .position(|game| game.id == id)
        .ok_or_else(|| OcdError::failure(format!("game '{id}' does not exist")))?;
    Ok(config.games.remove(index))
}

pub fn remove_local_game(config_path: &Path, id: &str) -> Result<LocalGame, OcdError> {
    update_config(config_path, |config| {
        remove_local_game_from_config(config, id)
    })
}
