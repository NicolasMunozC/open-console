//! Hand-added local games: strict validation, default Proton resolution and
//! config mutations shared by the CLI and the daemon.

use crate::config::{
    data_dir_from_env, load_config, paths_overlap, resolved_home, user_home_from_env,
    validate_named, Config, LocalGame, Profile,
};
use crate::error::OcdError;
use crate::store::{update_config, with_config_lock, write_config_atomic};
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
    /// `None` when the request omitted `args`; `Some(vec![])` is explicit none.
    pub args: Option<Vec<String>>,
    pub proton: Option<String>,
    /// `None` when the request omitted `no_conhost`; `Some(bool)` is explicit.
    pub no_conhost: Option<bool>,
    pub from: Option<String>,
    /// True for an edit of an existing configured game (`--edit`/`edit`).
    pub edit: bool,
}

#[derive(Debug, Clone)]
pub struct ConfirmOutcome {
    pub game: LocalGame,
    pub linked_shortcut: Option<String>,
    pub hints: Vec<crate::game_detect::LinkHint>,
    pub warning: Option<String>,
    pub unchanged: bool,
    pub edit: bool,
}

impl ConfirmOutcome {
    pub fn hint_message(&self) -> Option<String> {
        crate::game_detect::link_hint_message(&self.game, &self.hints, self.edit)
    }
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

fn local_game_metadata_size(game: &LocalGame, definition: &str, proton: &str) -> u64 {
    fn pair(key: &str, value: &str) -> u64 {
        key.len() as u64 + 1 + value.len() as u64 + 1
    }
    let mut size = pair("runner", &game.runner)
        + pair("definition", definition)
        + pair("proton", proton)
        + pair("exe", &game.exe)
        + pair("no_conhost", if game.no_conhost { "1" } else { "0" });
    for arg in &game.args {
        size += pair("arg", arg);
    }
    size
}

fn validate_local_game_metadata_size(
    game: &LocalGame,
    definition: &str,
    proton: &str,
) -> Result<(), String> {
    let size = local_game_metadata_size(game, definition, proton);
    if size > MAX_LOCAL_GAME_METADATA_BYTES {
        return Err(format!(
            "game '{}' launch metadata would be {size} bytes, over the {MAX_LOCAL_GAME_METADATA_BYTES}-byte limit; shorten or remove arguments",
            game.id
        ));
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
    let definition = local_game_definition_fingerprint_with_proton(game, game.proton.as_deref());
    validate_local_game_metadata_size(game, &definition, game.proton.as_deref().unwrap_or("-"))?;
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
        && (game.reason.is_some() || game.test_launched || game.test_definition.is_some())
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

/// Read `installdir` values from every appmanifest in one library.
/// Manifests are bounded and parsed read-only; any manifest that cannot be
/// read or parsed fails the whole check so an installed game's folder is never
/// mistaken for an unowned one.
fn steam_manifest_installdirs(library: &Path) -> Result<Vec<String>, String> {
    let mut dirs = Vec::new();
    let entries = fs::read_dir(library).map_err(|err| {
        format!(
            "cannot read Steam library '{}' to verify its app manifests: {err}",
            library.display()
        )
    })?;
    for entry in entries {
        let entry = entry.map_err(|err| {
            format!(
                "cannot read an entry of Steam library '{}' to verify its app manifests: {err}",
                library.display()
            )
        })?;
        let path = entry.path();
        let Some(name) = path.file_name().and_then(OsStr::to_str) else {
            continue;
        };
        if !name.starts_with("appmanifest_") || !name.ends_with(".acf") {
            continue;
        }
        let invalid = |reason: String| {
            format!(
                "app manifest '{}' in Steam library '{}' is unreadable or invalid: {reason}",
                path.display(),
                library.display()
            )
        };
        let meta = fs::symlink_metadata(&path).map_err(|err| invalid(err.to_string()))?;
        if meta.file_type().is_symlink() {
            return Err(invalid("it is a symlink".to_string()));
        }
        if !meta.is_file() {
            return Err(invalid("it is not a regular file".to_string()));
        }
        if meta.len() > oc_steam::MAX_STEAM_CONFIG_BYTES {
            return Err(invalid(format!(
                "it is larger than {} bytes",
                oc_steam::MAX_STEAM_CONFIG_BYTES
            )));
        }
        let bytes = fs::read(&path).map_err(|err| invalid(err.to_string()))?;
        if bytes.len() as u64 > oc_steam::MAX_STEAM_CONFIG_BYTES {
            return Err(invalid(format!(
                "it is larger than {} bytes",
                oc_steam::MAX_STEAM_CONFIG_BYTES
            )));
        }
        let text = String::from_utf8_lossy(&bytes);
        let doc = oc_steam::parse_vdf(&text)
            .map_err(|err| invalid(format!("it cannot be parsed: {err}")))?;
        let app = doc
            .get_block("AppState")
            .ok_or_else(|| invalid("it has no AppState block".to_string()))?;
        let Some(installdir) = app.get_str("installdir").map(str::trim) else {
            return Err(invalid("it has no installdir".to_string()));
        };
        if installdir.is_empty()
            || installdir == "."
            || installdir == ".."
            || installdir.contains('/')
            || installdir.contains('\\')
            || installdir.contains('\0')
        {
            return Err(invalid(format!("its installdir '{installdir}' is invalid")));
        }
        dirs.push(installdir.to_string());
    }
    Ok(dirs)
}

fn steam_tool_marker_between(dir: &Path, common: &Path) -> bool {
    let mut current = Some(dir);
    while let Some(path) = current {
        if path == common {
            break;
        }
        if path.join("toolmanifest.vdf").is_file() || path.join("compatibilitytool.vdf").is_file() {
            return true;
        }
        if !path.starts_with(common) {
            break;
        }
        current = path.parent();
    }
    false
}

/// A Windows game installed inside a Steam Proton prefix
/// (`<steamapps>/compatdata/<numeric id>/pfx/drive_c/<game folder>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrefixInstalledGame {
    pub prefix_id: String,
    pub prefix_dir: PathBuf,
    pub drive_c: PathBuf,
    /// Game folder relative to `drive_c`.
    pub relative_dir: PathBuf,
}

const WINE_SYSTEM_FIRST_COMPONENTS: &[&str] = &[
    "windows",
    "programdata",
    "users",
    "$recycle.bin",
    "system volume information",
];

const PROGRAM_FILES_NAMES: &[&str] = &[
    "program files",
    "program files (x86)",
    "program files (arm)",
];

/// Windows' own subfolders of `Program Files` that are never a game install.
/// Normal game installs such as `Program Files/LEGO Party` are allowed.
const PROGRAM_FILES_SYSTEM_SUBFOLDERS: &[&str] = &[
    "common files",
    "internet explorer",
    "modifiablewindowsapps",
    "reference assemblies",
    "uninstall information",
    "windows defender",
    "windows mail",
    "windows media player",
    "windows nt",
    "windows photo viewer",
    "windows portable devices",
    "windows security",
    "windowspowershell",
    "steam",
    "openxr",
];

fn os_component_lower(component: &OsStr) -> Option<String> {
    component.to_str().map(str::to_ascii_lowercase)
}

fn prefix_game_components(path: &Path) -> Vec<std::ffi::OsString> {
    path.components()
        .filter_map(|component| match component {
            Component::Normal(value) => Some(value.to_os_string()),
            _ => None,
        })
        .collect()
}

fn check_real_dir_components_below(library: &Path, target: &Path) -> Result<(), String> {
    let relative = target.strip_prefix(library).map_err(|_| {
        format!(
            "path '{}' is not strictly inside the Steam library '{}'",
            target.display(),
            library.display()
        )
    })?;
    let mut current = library.to_path_buf();
    for component in relative.components() {
        let Component::Normal(part) = component else {
            return Err(format!(
                "path '{}' in the Steam library '{}' contains an invalid component",
                target.display(),
                library.display()
            ));
        };
        current.push(part);
        let meta = fs::symlink_metadata(&current).map_err(|err| {
            format!(
                "cannot inspect '{}' in the Steam library '{}': {err}",
                current.display(),
                library.display()
            )
        })?;
        if meta.file_type().is_symlink() {
            return Err(format!(
                "path '{}' in the Steam library '{}' has a symlink component '{}'; refusing",
                target.display(),
                library.display(),
                current.display()
            ));
        }
        if !meta.is_dir() {
            return Err(format!(
                "path '{}' in the Steam library '{}' has a non-directory component '{}'; refusing",
                target.display(),
                library.display(),
                current.display()
            ));
        }
    }
    Ok(())
}

fn prefix_layout_path(dir: &Path, library: &Path) -> bool {
    let resolved = resolved_home(dir);
    [library.to_path_buf(), resolved_home(library)]
        .iter()
        .any(|base| {
            let compat = base.join("compatdata");
            dir.starts_with(&compat) || resolved.starts_with(&compat)
        })
}

fn check_no_symlink_below(
    id: &str,
    raw_dir: &Path,
    start: &Path,
    library: &Path,
    relative: &Path,
) -> Result<(), String> {
    let mut current = start.to_path_buf();
    for component in relative.components() {
        let Component::Normal(part) = component else {
            return Err(format!(
                "game '{id}' dir '{}' has an invalid component below the Steam library '{}' that may hide a symlink; refusing",
                raw_dir.display(),
                library.display()
            ));
        };
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(format!(
                    "game '{id}' dir '{}' has a symlink component '{}' below the Steam library '{}'; refusing",
                    raw_dir.display(),
                    current.display(),
                    library.display()
                ))
            }
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => break,
            Err(err) => {
                return Err(format!(
                    "cannot inspect '{}' below the Steam library '{}': {err}",
                    current.display(),
                    library.display()
                ))
            }
        }
    }
    Ok(())
}

/// Refuse any symlink component in the Steam prefix layout (lexically or
/// resolved under `<steamapps>/compatdata`). Other library paths keep their
/// pre-prefix symlink rules.
fn reject_symlink_components_under_library(
    id: &str,
    raw_dir: &Path,
    library: &Path,
) -> Result<(), String> {
    if !prefix_layout_path(raw_dir, library) {
        return Ok(());
    }
    if path_has_parent_dir(raw_dir) {
        return Err(format!(
            "game '{id}' dir '{}' touches the Steam library prefix layout and contains '..' that may hide a symlink; refusing",
            raw_dir.display()
        ));
    }
    let resolved_library = resolved_home(library);
    let mut prefix = PathBuf::new();
    let mut relative = None;
    // Walk from the root down to the first lexical prefix that resolves at or
    // below the library. Aliases above the library are fine only when that
    // first prefix resolves exactly to the library; anything entering the
    // prefix layout below it is refused.
    for component in raw_dir.components() {
        prefix.push(component.as_os_str());
        let resolved = resolved_home(&prefix);
        if !resolved.starts_with(&resolved_library) {
            continue;
        }
        if resolved != resolved_library {
            return Err(format!(
                "game '{id}' dir '{}' has a symlink component entering the Steam library prefix layout below '{}'; refusing",
                raw_dir.display(),
                resolved_library.display()
            ));
        }
        relative = raw_dir.strip_prefix(&prefix).ok().map(Path::to_path_buf);
        break;
    }
    let Some(relative) = relative else {
        return Err(format!(
            "game '{id}' dir '{}' has a symlink component reaching the Steam library prefix layout; refusing",
            raw_dir.display()
        ));
    };
    check_no_symlink_below(id, raw_dir, &resolved_library, library, &relative)
}

fn validate_prefix_game_dir(
    id: &str,
    resolved: &Path,
    library: &Path,
) -> Result<PrefixInstalledGame, String> {
    let relative = resolved.strip_prefix(library).map_err(|_| {
        format!(
            "game '{id}' dir '{}' is not strictly inside the Steam library '{}'",
            resolved.display(),
            library.display()
        )
    })?;
    let parts = prefix_game_components(relative);
    if parts.len() < 5
        || parts[0] != OsStr::new("compatdata")
        || parts[2] != OsStr::new("pfx")
        || parts[3] != OsStr::new("drive_c")
    {
        return Err(format!(
            "game '{id}' dir '{}' is inside the Steam library '{}' but not a game folder inside steamapps/compatdata/<numeric id>/pfx/drive_c/; refusing",
            resolved.display(),
            library.display()
        ));
    }
    let Some(prefix_id) = parts[1].to_str().map(str::to_string) else {
        return Err(format!(
            "game '{id}' dir '{}' has a non-numeric compatdata id in the Steam library '{}'; refusing",
            resolved.display(),
            library.display()
        ));
    };
    if prefix_id.is_empty()
        || !prefix_id.bytes().all(|byte| byte.is_ascii_digit())
        || prefix_id.parse::<u64>().is_err()
    {
        return Err(format!(
            "game '{id}' dir '{}' has a non-numeric compatdata id '{prefix_id}' in the Steam library '{}'; refusing",
            resolved.display(),
            library.display()
        ));
    }
    check_real_dir_components_below(library, resolved)?;
    let Some(first) = parts.get(4).and_then(|value| os_component_lower(value)) else {
        return Err(format!(
            "game '{id}' dir '{}' is the Steam library prefix drive_c itself; refusing",
            resolved.display()
        ));
    };
    if WINE_SYSTEM_FIRST_COMPONENTS.contains(&first.as_str()) {
        return Err(format!(
            "game '{id}' dir '{}' is inside the Wine system folder '{}' of the Steam library prefix '{}'; refusing",
            resolved.display(),
            parts[4].to_string_lossy(),
            library.display()
        ));
    }
    if PROGRAM_FILES_NAMES.contains(&first.as_str()) {
        let Some(second) = parts.get(5).and_then(|value| os_component_lower(value)) else {
            return Err(format!(
                "game '{id}' dir '{}' is the Windows system folder '{}' itself in the Steam library prefix '{}'; refusing",
                resolved.display(),
                parts[4].to_string_lossy(),
                library.display()
            ));
        };
        if PROGRAM_FILES_SYSTEM_SUBFOLDERS.contains(&second.as_str()) {
            return Err(format!(
                "game '{id}' dir '{}' is inside the Windows system subfolder '{}' in the Steam library prefix '{}'; refusing",
                resolved.display(),
                parts[5].to_string_lossy(),
                library.display()
            ));
        }
    }
    let relative_dir: PathBuf = parts[4..].iter().collect();
    let prefix_dir = library.join("compatdata").join(&prefix_id);
    let drive_c = prefix_dir.join("pfx").join("drive_c");
    Ok(PrefixInstalledGame {
        prefix_id,
        prefix_dir,
        drive_c,
        relative_dir,
    })
}

/// Information for a valid game folder inside a Steam prefix, or `None` when
/// it is not inside the library at all. Invalid library paths are refused.
pub fn prefix_installed_game_info_for(
    library: &Path,
    dir: &Path,
) -> Result<Option<PrefixInstalledGame>, String> {
    let library = resolved_home(library);
    let resolved = resolved_home(dir);
    if !paths_overlap(&resolved, &library) {
        return Ok(None);
    }
    if resolved == library {
        return Ok(None);
    }
    let relative = match resolved.strip_prefix(&library) {
        Ok(relative) => relative,
        Err(_) => return Ok(None),
    };
    let first = prefix_game_components(relative)
        .into_iter()
        .next()
        .and_then(|value| os_component_lower(&value));
    if first.as_deref() != Some("compatdata") {
        return Ok(None);
    }
    validate_prefix_game_dir("", &resolved, &library).map(Some)
}

/// A local game folder may live inside `<steamapps>/common/` only when it is
/// strictly inside `common`, is not a Steam tool folder and belongs to no
/// installed Steam app (no appmanifest `installdir` overlaps it). A Windows
/// game folder inside `<steamapps>/compatdata/<numeric id>/pfx/drive_c/` is
/// accepted under the stricter prefix rules. The folder is mounted read-only
/// like any other local game, so Steam files are never modified.
fn validate_game_dir_against_steam_library(
    id: &str,
    resolved: &Path,
    library: &Path,
) -> Result<(), String> {
    if !paths_overlap(resolved, library) {
        return Ok(());
    }
    let relative = resolved.strip_prefix(library).ok();
    let first_component = relative
        .map(prefix_game_components)
        .and_then(|parts| parts.into_iter().next())
        .and_then(|component| os_component_lower(&component));
    if first_component.as_deref() == Some("compatdata") {
        validate_prefix_game_dir(id, resolved, library)?;
        return Ok(());
    }
    let common = library.join("common");
    let common_resolved = resolved_home(&common);
    let library_message = || {
        format!(
            "game '{id}' dir '{}' overlaps the Steam library '{}'",
            resolved.display(),
            library.display()
        )
    };
    if resolved == library || resolved == common_resolved {
        return Err(library_message());
    }
    if !resolved.starts_with(&common_resolved) {
        return Err(library_message());
    }
    if steam_tool_marker_between(resolved, &common_resolved) {
        return Err(format!(
            "game '{id}' dir '{}' is inside a Steam tool folder in the Steam library '{}'",
            resolved.display(),
            library.display()
        ));
    }
    let installdirs = steam_manifest_installdirs(library).map_err(|reason| {
        format!(
            "game '{id}' dir '{}' cannot be checked against the Steam library '{}': {reason}; refusing folders inside its common directory",
            resolved.display(),
            library.display()
        )
    })?;
    for installdir in installdirs {
        let game_dir = resolved_home(&common.join(installdir));
        if paths_overlap(resolved, &game_dir) {
            return Err(format!(
                "game '{id}' dir '{}' overlaps Steam app folder '{}' in the Steam library '{}'",
                resolved.display(),
                game_dir.display(),
                library.display()
            ));
        }
    }
    Ok(())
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
        validate_game_dir_against_steam_library(id, &resolved, &library)?;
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

fn read_tool_vdf(path: &Path) -> Option<oc_steam::Block> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink()
        || !meta.is_file()
        || meta.len() > oc_steam::MAX_STEAM_CONFIG_BYTES
    {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    if bytes.len() as u64 > oc_steam::MAX_STEAM_CONFIG_BYTES {
        return None;
    }
    let text = String::from_utf8_lossy(&bytes);
    oc_steam::parse_vdf(&text).ok()
}

fn installed_tool_dirs(library: &Path) -> std::collections::BTreeMap<String, PathBuf> {
    let mut tools = std::collections::BTreeMap::new();
    let common = library.join("common");
    let compat = compat_tools_dir_for_steamapps(library);
    for parent in [common, compat] {
        let Ok(entries) = fs::read_dir(&parent) else {
            continue;
        };
        let mut names: Vec<(String, PathBuf)> = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(OsStr::to_str).map(str::to_string) else {
                continue;
            };
            if validate_proton_name(&name).is_ok() && tool_exists_at(&path) {
                names.push((name, path));
            }
        }
        names.sort_by(|a, b| a.0.cmp(&b.0));
        for (name, path) in names {
            tools.entry(name).or_insert(path);
        }
    }
    tools
}

fn internal_tool_names(dir: &Path) -> Vec<String> {
    let mut names = Vec::new();
    if let Some(doc) = read_tool_vdf(&dir.join("compatibilitytool.vdf")) {
        if let Some(compat_tools) = doc
            .get_block("compatibilitytools")
            .and_then(|block| block.get_block("compat_tools"))
        {
            for (key, value) in compat_tools.entries() {
                let key = key.trim();
                if matches!(value, oc_steam::Value::Block(_))
                    && validate_proton_name(key).is_ok()
                    && !names.iter().any(|existing| existing == key)
                {
                    names.push(key.to_string());
                }
            }
        }
    }
    if let Some(doc) = read_tool_vdf(&dir.join("toolmanifest.vdf")) {
        if let Some(manifest) = doc.get_block("manifest") {
            for key in ["internal_name", "compat_tool_name", "tool_name", "name"] {
                if let Some(value) = manifest.get_str(key) {
                    let value = value.trim();
                    if validate_proton_name(value).is_ok()
                        && !names.iter().any(|existing| existing == value)
                    {
                        names.push(value.to_string());
                    }
                }
            }
        }
    }
    names
}

fn proton_folder_version(name: &str) -> Option<Vec<u32>> {
    let rest = name.strip_prefix("Proton ")?;
    let mut parts = Vec::new();
    let mut current = String::new();
    for ch in rest.chars() {
        if ch.is_ascii_digit() {
            current.push(ch);
        } else if (ch == '.' || ch == '-') && !current.is_empty() {
            parts.push(current.parse::<u32>().ok()?);
            current.clear();
        } else {
            break;
        }
    }
    if !current.is_empty() {
        parts.push(current.parse::<u32>().ok()?);
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts)
    }
}

fn highest_stable_proton(tools: &std::collections::BTreeMap<String, PathBuf>) -> Option<String> {
    let mut candidates: Vec<(Vec<u32>, String)> = Vec::new();
    for name in tools.keys() {
        if name.contains("Beta") || name.contains("Experimental") {
            continue;
        }
        if let Some(version) = proton_folder_version(name) {
            candidates.push((version, name.clone()));
        }
    }
    candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    candidates.pop().map(|(_, name)| name)
}

fn match_proton_version(
    tools: &std::collections::BTreeMap<String, PathBuf>,
    wanted: &str,
) -> Option<String> {
    if wanted.is_empty()
        || !wanted.chars().all(|ch| ch.is_ascii_digit() || ch == '.')
        || wanted.starts_with('.')
        || wanted.ends_with('.')
    {
        return None;
    }
    let dotted: Option<Vec<u32>> = if wanted.contains('.') {
        let parsed: Option<Vec<u32>> = wanted
            .split('.')
            .map(|part| part.parse::<u32>().ok())
            .collect();
        Some(parsed?)
    } else {
        None
    };
    let mut matches: Vec<(bool, String)> = Vec::new();
    for name in tools.keys() {
        let Some(parts) = proton_folder_version(name) else {
            continue;
        };
        let matched = if let Some(wanted_parts) = &dotted {
            parts.starts_with(wanted_parts)
        } else if let Ok(number) = wanted.parse::<u32>() {
            parts.first() == Some(&number)
                || (parts.len() > 1
                    && parts.iter().map(u32::to_string).collect::<String>() == wanted)
        } else {
            false
        };
        if matched {
            let preferred = !name.contains("Beta");
            matches.push((preferred, name.clone()));
        }
    }
    matches.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    matches.into_iter().next().map(|(_, name)| name)
}

/// Resolve a Steam `CompatToolMapping` internal tool name to the directory
/// name the PC actually has. Internal names come from each tool's own
/// `compatibilitytool.vdf`/`toolmanifest.vdf`; Steam's own names
/// (`proton_experimental`, `proton-stable`/`proton_stable`,
/// `proton_hotfix`/`proton-hotfix`, `proton_<version>`) are matched only to an
/// installed tool. `proton_hotfix` resolves only to an installed
/// `Proton Hotfix`, never to another Proton. Returns `None` when it cannot be
/// resolved instead of guessing a nonexistent or different tool name.
pub fn resolve_compat_mapping_tool(library: &Path, raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let tools = installed_tool_dirs(library);
    if tools.contains_key(raw) {
        return Some(raw.to_string());
    }
    for (folder, dir) in &tools {
        if internal_tool_names(dir).iter().any(|name| name == raw) {
            return Some(folder.clone());
        }
    }
    for (folder, dir) in &tools {
        if internal_tool_names(dir)
            .iter()
            .any(|name| name.eq_ignore_ascii_case(raw))
        {
            return Some(folder.clone());
        }
    }
    let lower = raw.to_ascii_lowercase();
    if lower == "proton_experimental" {
        return if tools.contains_key("Proton - Experimental") {
            Some("Proton - Experimental".to_string())
        } else {
            None
        };
    }
    if lower == "proton_hotfix" || lower == "proton-hotfix" {
        return tools
            .contains_key("Proton Hotfix")
            .then(|| "Proton Hotfix".to_string());
    }
    if lower == "proton_stable" || lower == "proton-stable" {
        return highest_stable_proton(&tools);
    }
    if let Some(version) = lower
        .strip_prefix("proton_")
        .or_else(|| lower.strip_prefix("proton-"))
    {
        return match_proton_version(&tools, version);
    }
    None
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

/// Effective Proton a configured game runs: its stored tool, or the PC
/// default when the config stores none (explicit default or legacy entry).
pub fn effective_proton_at(library: &Path, game: &LocalGame) -> Option<String> {
    match game.proton.as_deref() {
        Some(name) if !name.is_empty() => Some(name.to_string()),
        _ => resolve_default_proton_at(library),
    }
}

pub fn effective_proton_for_config(config: &Config, game: &LocalGame) -> Option<String> {
    match game.proton.as_deref() {
        Some(name) if !name.is_empty() => Some(name.to_string()),
        _ => resolve_default_proton(config),
    }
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
    if let Some(library) = library {
        if let Err(reason) = reject_symlink_components_under_library(&game.id, &game.dir, library) {
            return Some(reason);
        }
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

/// Stable fingerprint of a local game's launch definition. Marker fields
/// (`state`, `reason`, `test_launched`, `test_definition`, `detected_shortcut`)
/// are not part of the definition.
pub fn local_game_definition_fingerprint(config: &Config, game: &LocalGame) -> String {
    let proton = effective_proton_for_config(config, game);
    local_game_definition_fingerprint_with_proton(game, proton.as_deref())
}

/// Fingerprint with an already resolved effective Proton (used when the
/// runtime writes console metadata from its library path).
pub fn local_game_definition_fingerprint_with_proton(
    game: &LocalGame,
    proton: Option<&str>,
) -> String {
    use sha1::{Digest, Sha1};
    let mut hasher = Sha1::new();
    hasher.update(b"local-game-definition-v1\0");
    let mut push = |bytes: &[u8]| {
        hasher.update(bytes);
        hasher.update(b"\0");
    };
    push(game.id.as_bytes());
    push(game.name.as_bytes());
    push(game.dir.as_os_str().as_bytes());
    push(game.exe.as_bytes());
    for arg in &game.args {
        push(arg.as_bytes());
    }
    push(b"--args-end--");
    push(proton.unwrap_or("").as_bytes());
    push(game.runner.as_bytes());
    push(if game.no_conhost { b"1" } else { b"0" });
    format!("{:x}", hasher.finalize())
}

const MAX_LOCAL_GAME_METADATA_BYTES: u64 = 64 * 1024;

/// Read the `definition` field from a console's local-game launch metadata
/// file written at console start (read-only, regular file, bounded). A
/// missing file or a valid file without a definition field (console started
/// by an older daemon) returns `Ok(None)`; an unreadable, non-regular,
/// symlinked or oversized file is refused instead of skipping the check.
fn local_game_metadata_definition(metadata_path: &Path) -> Result<Option<String>, String> {
    let meta = match fs::symlink_metadata(metadata_path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(format!(
                "cannot inspect the local game launch metadata: {err}"
            ))
        }
    };
    if meta.file_type().is_symlink() {
        return Err("the local game launch metadata is a symlink".to_string());
    }
    if !meta.is_file() {
        return Err("the local game launch metadata is not a regular file".to_string());
    }
    if meta.len() > MAX_LOCAL_GAME_METADATA_BYTES {
        return Err(format!(
            "the local game launch metadata is larger than the {MAX_LOCAL_GAME_METADATA_BYTES}-byte limit"
        ));
    }
    let bytes = fs::read(metadata_path)
        .map_err(|err| format!("cannot read the local game launch metadata: {err}"))?;
    if bytes.len() as u64 > MAX_LOCAL_GAME_METADATA_BYTES {
        return Err(format!(
            "the local game launch metadata is larger than the {MAX_LOCAL_GAME_METADATA_BYTES}-byte limit"
        ));
    }
    let mut fields = bytes.split(|byte| *byte == 0);
    while let (Some(key), Some(value)) = (fields.next(), fields.next()) {
        if key == b"definition" {
            return Ok(Some(String::from_utf8_lossy(value).into_owned()));
        }
    }
    Ok(None)
}

/// Strict check used for test launches: the metadata must carry the current
/// definition fingerprint.
pub fn local_game_metadata_matches(
    metadata_path: &Path,
    config: &Config,
    game: &LocalGame,
) -> bool {
    let expected = local_game_definition_fingerprint(config, game);
    matches!(
        local_game_metadata_definition(metadata_path),
        Ok(Some(value)) if value == expected
    )
}

/// Ready-game launch check: metadata written by an older daemon without a
/// definition field still lets a ready game launch as before, while a present
/// definition must match and unreadable or oversized metadata is refused.
pub fn local_game_ready_launch_check(
    metadata_path: &Path,
    config: &Config,
    game: &LocalGame,
) -> Result<(), String> {
    let expected = local_game_definition_fingerprint(config, game);
    match local_game_metadata_definition(metadata_path)? {
        None => Ok(()),
        Some(value) if value == expected => Ok(()),
        Some(_) => Err(
            "the mounted local game definition does not match the current definition".to_string(),
        ),
    }
}

/// Validate a new hand-added game against the filesystem and candidate
/// config without mutating it.
pub fn validate_local_game_for_config(
    config: &Config,
    input: &LocalGameInput,
) -> Result<LocalGame, OcdError> {
    validate_local_game_for_config_inner(
        config,
        input,
        crate::config::LocalGameState::Ready,
        false,
        false,
        false,
    )
}

fn validate_local_game_for_config_inner(
    config: &Config,
    input: &LocalGameInput,
    state: crate::config::LocalGameState,
    allow_pending_update: bool,
    edit_existing: bool,
    preserve_absent_proton: bool,
) -> Result<LocalGame, OcdError> {
    validate_game_id(&input.id).map_err(OcdError::Failure)?;
    validate_game_name(&input.id, &input.name).map_err(OcdError::Failure)?;
    let args = input.args.clone().unwrap_or_default();
    let no_conhost = input.no_conhost.unwrap_or(false);
    validate_args(&input.id, &args).map_err(OcdError::Failure)?;
    if let Some(proton) = &input.proton {
        if !proton.is_empty() {
            validate_proton_name(proton).map_err(OcdError::Failure)?;
        }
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
    if let Ok(library) = config.steamapps_path() {
        reject_symlink_components_under_library(&input.id, raw_dir, &library)
            .map_err(OcdError::Failure)?;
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
    let existing_game = config.games.iter().find(|game| game.id == input.id);
    let updating_pending =
        existing_game.is_some_and(|game| game.state == crate::config::LocalGameState::Pending);
    if existing_game.is_some() && !(edit_existing || (allow_pending_update && updating_pending)) {
        return Err(OcdError::failure(format!(
            "game '{}' already exists",
            input.id
        )));
    }
    if !updating_pending && !edit_existing {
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
    let missing_default = || {
        OcdError::failure(
            "no Proton tool found; pass --proton or install one in the Steam library common/ or compatibilitytools.d",
        )
    };
    let proton = match input.proton.as_deref() {
        Some("") => {
            resolve_default_proton(config).ok_or_else(missing_default)?;
            None
        }
        Some(name) => {
            if find_proton_tool(config, name).is_none() {
                return Err(OcdError::failure(format!(
                    "Proton tool '{name}' not found in the Steam library or compatibilitytools.d"
                )));
            }
            Some(name.to_string())
        }
        None if preserve_absent_proton => {
            resolve_default_proton(config).ok_or_else(missing_default)?;
            None
        }
        None => Some(resolve_default_proton(config).ok_or_else(missing_default)?),
    };
    let game = LocalGame {
        id: input.id.clone(),
        name: input.name.clone(),
        dir: canonical_dir,
        exe: input.exe.clone(),
        args,
        proton,
        runner: "proton".to_string(),
        no_conhost,
        state,
        reason: None,
        test_launched: false,
        test_definition: None,
        detected_shortcut: None,
    };
    let effective = effective_proton_for_config(config, &game);
    let definition = local_game_definition_fingerprint_with_proton(&game, effective.as_deref());
    validate_local_game_metadata_size(&game, &definition, effective.as_deref().unwrap_or("-"))
        .map_err(OcdError::Failure)?;
    Ok(game)
}

pub fn add_local_game(config_path: &Path, input: LocalGameInput) -> Result<LocalGame, OcdError> {
    update_config(config_path, |config| {
        add_local_game_in_config(config, &input)
    })
}

pub fn add_local_game_in_config(
    config: &mut Config,
    input: &LocalGameInput,
) -> Result<LocalGame, OcdError> {
    let game = validate_local_game_for_config(config, input)?;
    refuse_game_dir_change(config, &game.id, &game.dir)?;
    replace_game_entry(config, &game);
    Ok(game)
}

/// Return the profile game-folder overlay path when it holds anything besides
/// empty directories. Changing a game's folder while this has files would mix
/// files from two folders in the same overlay.
fn local_game_profile_game_overlay_with_data(data_dir: Option<&Path>, id: &str) -> Option<PathBuf> {
    let data_dir = data_dir?;
    let profiles = data_dir.join("profiles");
    let entries = fs::read_dir(&profiles).ok()?;
    for entry in entries.flatten() {
        let overlay = entry
            .path()
            .join("lib-upper")
            .join("local")
            .join(id)
            .join("game");
        let Ok(meta) = fs::symlink_metadata(&overlay) else {
            continue;
        };
        if !meta.is_dir() || meta.file_type().is_symlink() || dir_tree_has_file(&overlay) {
            return Some(overlay);
        }
    }
    None
}

#[derive(Default)]
enum RawArgs {
    #[default]
    Absent,
    Read(Vec<String>),
    Unreadable,
}

#[derive(Default)]
struct RawEditDefaults {
    args: RawArgs,
    no_conhost: Option<bool>,
    proton: Option<String>,
    dir: Option<PathBuf>,
    detected_shortcut: Option<String>,
}

fn raw_edit_defaults(raw: &toml::Value) -> RawEditDefaults {
    let Some(table) = raw.as_table() else {
        return RawEditDefaults::default();
    };
    let args = match table.get("args") {
        None => RawArgs::Absent,
        Some(toml::Value::Array(values)) => {
            match values
                .iter()
                .map(|value| value.as_str().map(str::to_string))
                .collect::<Option<Vec<_>>>()
            {
                Some(args) => RawArgs::Read(args),
                None => RawArgs::Unreadable,
            }
        }
        Some(_) => RawArgs::Unreadable,
    };
    let no_conhost = table.get("no_conhost").and_then(toml::Value::as_bool);
    let proton = table
        .get("proton")
        .and_then(toml::Value::as_str)
        .map(str::to_string);
    let dir = table
        .get("dir")
        .and_then(toml::Value::as_str)
        .filter(|value| !value.is_empty() && Path::new(value).is_absolute())
        .map(PathBuf::from);
    let detected_shortcut = table
        .get("detected_shortcut")
        .and_then(toml::Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    RawEditDefaults {
        args,
        no_conhost,
        proton,
        dir,
        detected_shortcut,
    }
}

/// Compare what a console would actually run. The shortcut link is not part
/// of the definition, and an absent stored Proton equals the resolved default.
fn same_console_definition(config: &Config, a: &LocalGame, b: &LocalGame) -> bool {
    a.id == b.id
        && a.name == b.name
        && resolved_home(&a.dir) == resolved_home(&b.dir)
        && a.exe == b.exe
        && a.args == b.args
        && a.no_conhost == b.no_conhost
        && a.runner == b.runner
        && effective_proton_for_config(config, a) == effective_proton_for_config(config, b)
}

fn replace_game_entry(config: &mut Config, game: &LocalGame) {
    if let Some(index) = config.games.iter().position(|entry| entry.id == game.id) {
        config.games[index] = game.clone();
        let mut kept = false;
        config.games.retain(|entry| {
            if entry.id != game.id {
                return true;
            }
            if kept {
                false
            } else {
                kept = true;
                true
            }
        });
    } else {
        config.games.push(game.clone());
    }
    config.invalid_games.retain(|entry| entry.id != game.id);
}

fn existing_game_dir(config: &Config, id: &str) -> Option<PathBuf> {
    if let Some(game) = config.games.iter().find(|game| game.id == id) {
        return Some(game.dir.clone());
    }
    config
        .invalid_games
        .iter()
        .find(|game| game.id == id)
        .and_then(|game| raw_edit_defaults(&game.raw).dir)
}

fn refuse_game_dir_change(config: &Config, id: &str, new_dir: &Path) -> Result<(), OcdError> {
    let old_dir = existing_game_dir(config, id);
    if old_dir
        .as_deref()
        .is_some_and(|current| resolved_home(current) == new_dir)
    {
        return Ok(());
    }
    refuse_overlay_dir_change(id, old_dir.as_deref(), new_dir)
}

fn refuse_overlay_dir_change(
    id: &str,
    old_dir: Option<&Path>,
    new_dir: &Path,
) -> Result<(), OcdError> {
    let data_dir = data_dir_from_env().ok();
    let Some(overlay) = local_game_profile_game_overlay_with_data(data_dir.as_deref(), id) else {
        return Ok(());
    };
    let old_text = old_dir
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| "(unreadable from raw entry)".to_string());
    Err(OcdError::failure(format!(
        "cannot change game '{id}' dir from '{old_text}' to '{}': profile game layer '{}' already holds files from the old folder and would mix both folders; move the folder back or use a new game id (profile saves are kept)",
        new_dir.display(),
        overlay.display()
    )))
}

fn confirm_local_game_edit_in_config(
    config: &mut Config,
    input: &LocalGameInput,
) -> Result<ConfirmOutcome, OcdError> {
    let id = input.id.clone();
    let existing_valid = config.games.iter().find(|game| game.id == id).cloned();
    let existing_raw = if existing_valid.is_none() {
        config
            .invalid_games
            .iter()
            .find(|game| game.id == id)
            .map(|game| raw_edit_defaults(&game.raw))
    } else {
        None
    };
    if existing_valid.is_none() && existing_raw.is_none() {
        return Err(OcdError::failure(format!("game '{id}' does not exist")));
    }
    let raw_defaults = existing_raw.unwrap_or_default();
    let existing_link = existing_valid
        .as_ref()
        .and_then(|game| game.detected_shortcut.clone())
        .or_else(|| raw_defaults.detected_shortcut.clone());
    let mut input = input.clone();
    if input.args.is_none() {
        input.args = Some(match &existing_valid {
            Some(current) => current.args.clone(),
            None => match &raw_defaults.args {
                RawArgs::Absent => Vec::new(),
                RawArgs::Read(args) => args.clone(),
                RawArgs::Unreadable => {
                    return Err(OcdError::failure(format!(
                        "game '{id}' has arguments in the raw entry that cannot be read; pass --arg values or --no-args (API args) explicitly"
                    )))
                }
            },
        });
    }
    if input.no_conhost.is_none() {
        input.no_conhost = Some(match &existing_valid {
            Some(current) => current.no_conhost,
            None => raw_defaults.no_conhost.unwrap_or(false),
        });
    }
    if input.proton.is_none() {
        input.proton = match &existing_valid {
            Some(current) => current.proton.clone(),
            None => raw_defaults.proton,
        };
    }

    let link = crate::game_detect::resolve_edit_link(
        config,
        &id,
        existing_link.as_deref(),
        Path::new(&input.dir),
        &input.exe,
        input.args.as_deref().unwrap_or(&[]),
        input.from.as_deref(),
    )
    .map_err(OcdError::Failure)?;
    let mut game = validate_local_game_for_config_inner(
        config,
        &input,
        crate::config::LocalGameState::Pending,
        false,
        true,
        true,
    )?;
    game.detected_shortcut = link
        .linked
        .as_ref()
        .map(|linked| linked.identity_key.clone());

    refuse_game_dir_change(config, &id, &game.dir)?;

    if let Some(current) = &existing_valid {
        let same_definition = same_console_definition(config, current, &game);
        let link_changed = current.detected_shortcut != game.detected_shortcut;
        let proton_representation_changed = current.proton != game.proton;
        if same_definition
            && current.state == crate::config::LocalGameState::Ready
            && !link_changed
            && !proton_representation_changed
        {
            return Ok(ConfirmOutcome {
                game: current.clone(),
                linked_shortcut: link.linked.as_ref().and_then(|l| l.detected_id.clone()),
                hints: link.hints,
                warning: None,
                unchanged: true,
                edit: true,
            });
        }
        if same_definition && (link_changed || proton_representation_changed) {
            let mut updated = current.clone();
            updated.detected_shortcut = game.detected_shortcut.clone();
            updated.proton = game.proton.clone();
            replace_game_entry(config, &updated);
            return Ok(ConfirmOutcome {
                game: updated,
                linked_shortcut: link.linked.as_ref().and_then(|l| l.detected_id.clone()),
                hints: link.hints,
                warning: None,
                unchanged: false,
                edit: true,
            });
        }
    }

    replace_game_entry(config, &game);
    Ok(ConfirmOutcome {
        linked_shortcut: link.linked.as_ref().and_then(|l| l.detected_id.clone()),
        hints: link.hints,
        game,
        warning: None,
        unchanged: false,
        edit: true,
    })
}

pub fn confirm_local_game_in_config(
    config: &mut Config,
    input: &LocalGameInput,
) -> Result<ConfirmOutcome, OcdError> {
    if input.edit {
        return confirm_local_game_edit_in_config(config, input);
    }
    let mut input = input.clone();
    let link = crate::game_detect::resolve_confirm_link(
        config,
        &input.id,
        Path::new(&input.dir),
        &input.exe,
        input.args.as_deref().unwrap_or(&[]),
        input.from.as_deref(),
    )
    .map_err(OcdError::Failure)?;
    let mut warning = None;
    if input.args.is_none() {
        match &link.detected_target {
            Some(target) => match &target.args {
                Some(args) => input.args = Some(args.clone()),
                None => {
                    input.args = Some(Vec::new());
                    let detail = target
                        .args_error
                        .as_deref()
                        .unwrap_or("the launch options could not be parsed as plain arguments");
                    warning = Some(format!(
                        "the detected shortcut's launch options were not carried: {detail}"
                    ));
                }
            },
            None => input.args = Some(Vec::new()),
        }
    }
    let mut preserve_absent_proton = false;
    if input.proton.is_none() {
        if let Some(linked) = link.linked.as_ref() {
            if linked.proton_default {
                preserve_absent_proton = true;
            } else if let Some(proton) = linked.proton.clone() {
                input.proton = Some(proton);
            }
        }
    }
    let has_raw_invalid = config
        .invalid_games
        .iter()
        .any(|entry| entry.id == input.id);
    let mut game = validate_local_game_for_config_inner(
        config,
        &input,
        crate::config::LocalGameState::Pending,
        true,
        has_raw_invalid,
        preserve_absent_proton,
    )?;
    game.detected_shortcut = link
        .linked
        .as_ref()
        .map(|linked| linked.identity_key.clone());
    refuse_game_dir_change(config, &game.id, &game.dir)?;
    replace_game_entry(config, &game);
    Ok(ConfirmOutcome {
        linked_shortcut: link.linked.as_ref().and_then(|l| l.detected_id.clone()),
        hints: link.hints,
        game,
        warning,
        unchanged: false,
        edit: false,
    })
}

pub fn confirm_local_game(
    config_path: &Path,
    input: LocalGameInput,
) -> Result<ConfirmOutcome, OcdError> {
    if !input.edit {
        return update_config(config_path, |config| {
            confirm_local_game_in_config(config, &input)
        });
    }
    with_config_lock(config_path, || {
        let mut config = load_config(config_path)?;
        let outcome = confirm_local_game_in_config(&mut config, &input)?;
        if !outcome.unchanged {
            config.validate().map_err(|message| {
                OcdError::failure(format!(
                    "invalid config {}: {message}",
                    config_path.display()
                ))
            })?;
            write_config_atomic(config_path, &config)?;
        }
        Ok(outcome)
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
    let definition = local_game_definition_fingerprint(config, &config.games[index]);
    config.games[index].test_launched = true;
    config.games[index].test_definition = Some(definition);
    Ok(config.games[index].clone())
}

/// Clear a pending game's previous failed-test reason once a test launch
/// request has actually been accepted.
pub fn clear_local_game_test_reason_in_config(config: &mut Config, id: &str) -> bool {
    let Some(game) = config.games.iter_mut().find(|game| {
        game.id == id && game.state == crate::config::LocalGameState::Pending && game.test_launched
    }) else {
        return false;
    };
    game.reason.take().is_some()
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
    let current_definition = local_game_definition_fingerprint(config, &game);
    if game.test_definition.as_deref() != Some(current_definition.as_str()) {
        return Err(OcdError::failure(format!(
            "game '{id}' has no test launch to report for its current definition; run 'ocd game test' first"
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
        game.test_definition = None;
    } else {
        let reason = match reason {
            Some(raw) => validate_test_failure_reason(id, &raw)?,
            None => "the test launch did not work".to_string(),
        };
        game.reason = Some(reason);
        game.test_launched = false;
        game.test_definition = None;
    }
    config.games[index] = game.clone();
    Ok(game)
}

/// Clear a pending game's persisted test-launch marker in a loaded config.
/// Returns whether anything changed.
pub fn clear_local_game_test_launch_in_config(config: &mut Config, id: &str) -> bool {
    let Some(game) = config
        .games
        .iter_mut()
        .find(|game| game.id == id && game.state == crate::config::LocalGameState::Pending)
    else {
        return false;
    };
    if !game.test_launched && game.test_definition.is_none() {
        return false;
    }
    game.test_launched = false;
    game.test_definition = None;
    true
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

#[cfg(test)]
mod prefix_symlink_tests {
    use super::*;
    use std::os::unix::fs::symlink;

    struct TempRoot(PathBuf);
    impl TempRoot {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!("oc-pfx-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&p);
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn proton(common: &Path) {
        let d = common.join("GE-Proton11-14");
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("toolmanifest.vdf"), "\"manifest\"\n{\n}\n").unwrap();
        fs::write(d.join("proton"), "#!/bin/sh\n").unwrap();
    }

    fn game(dir: &Path) {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("game.exe"), b"exe").unwrap();
    }

    fn config(library: &Path) -> Config {
        let mut c = Config::default();
        c.library.steamapps = Some(library.to_path_buf());
        c
    }

    fn validate(c: &Config, id: &str, dir: &Path) -> Result<LocalGame, OcdError> {
        validate_local_game_for_config(
            c,
            &LocalGameInput {
                id: id.into(),
                name: id.into(),
                dir: dir.to_str().unwrap().into(),
                exe: "game.exe".into(),
                args: None,
                proton: Some("GE-Proton11-14".into()),
                no_conhost: None,
                from: None,
                edit: false,
            },
        )
    }

    fn unavailable(game: &LocalGame, library: &Path) -> Option<String> {
        local_game_unavailable_reason_with(game, &[], &[], None, None, Some(library), None, None)
    }

    #[test]
    fn symlinked_common_game_validates_and_stays_available() {
        let root = TempRoot::new("common");
        let library = root.0.join("steamapps");
        let disk_common = root.0.join("other-disk/common");
        proton(&disk_common);
        game(&disk_common.join("My Game"));
        fs::create_dir_all(&library).unwrap();
        symlink(&disk_common, library.join("common")).unwrap();
        let config = config(&library);
        let lexical = library.join("common/My Game");
        let added = validate(&config, "symcommon", &lexical)
            .expect("game reached through a symlinked steamapps/common must validate");
        assert_eq!(
            added.dir,
            fs::canonicalize(disk_common.join("My Game")).unwrap()
        );
        assert_eq!(
            unavailable(&added, &library),
            None,
            "added game must be available"
        );
        let configured = LocalGame {
            dir: lexical,
            ..added
        };
        assert_eq!(
            unavailable(&configured, &library),
            None,
            "configured game through symlinked common must be available"
        );
    }

    #[test]
    fn steam_alias_above_library_is_accepted_when_paths_below_library_are_real() {
        let root = TempRoot::new("alias");
        let library = root.0.join("real/Steam/steamapps");
        proton(&library.join("common"));
        game(&library.join("compatdata/500/pfx/drive_c/Game"));
        let steam_alias = root.0.join("dot-steam/steam");
        fs::create_dir_all(steam_alias.parent().unwrap()).unwrap();
        symlink(root.0.join("real/Steam"), &steam_alias).unwrap();
        let library_alias = root.0.join("steamapps-alias");
        symlink(&library, &library_alias).unwrap();
        let config = config(&library);
        for (id, dir) in [
            (
                "ancestor",
                steam_alias.join("steamapps/compatdata/500/pfx/drive_c/Game"),
            ),
            (
                "steamapps",
                library_alias.join("compatdata/500/pfx/drive_c/Game"),
            ),
        ] {
            let added = validate(&config, id, &dir)
                .unwrap_or_else(|err| panic!("alias {id} must be accepted: {err}"));
            assert_eq!(added.dir, fs::canonicalize(&dir).unwrap());
            assert_eq!(unavailable(&added, &library), None);
        }
        game(&library.join("compatdata/600/pfx/drive_c/Real"));
        symlink(
            library.join("compatdata/600/pfx/drive_c/Real"),
            library.join("compatdata/600/pfx/drive_c/Game"),
        )
        .unwrap();
        let err = validate(
            &config,
            "alias-link",
            &steam_alias.join("steamapps/compatdata/600/pfx/drive_c/Game"),
        )
        .expect_err("symlink below the library must stay refused through the alias");
        assert!(err.to_string().contains("symlink"), "{err}");
    }

    #[test]
    fn external_link_into_compatdata_with_inner_link_back_is_refused() {
        let root = TempRoot::new("loop");
        let library = root.0.join("steamapps");
        proton(&library.join("common"));
        game(&library.join("compatdata/100/pfx/drive_c/Game"));
        fs::create_dir_all(library.join("compatdata/300")).unwrap();
        symlink(&library, library.join("compatdata/300/back")).unwrap();
        let external = root.0.join("external");
        symlink(library.join("compatdata/300"), &external).unwrap();
        let dir = external.join("back/compatdata/100/pfx/drive_c/Game");
        let err = validate(&config(&library), "loop", &dir)
            .expect_err("external link into compatdata with inner link back must be refused");
        assert!(err.to_string().contains("symlink"), "{err}");
    }

    #[test]
    fn dotdot_hiding_a_symlink_in_prefix_layout_is_refused() {
        let root = TempRoot::new("dotdot");
        let library = root.0.join("steamapps");
        fs::create_dir_all(library.join("compatdata")).unwrap();
        game(&root.0.join("outside/Game"));
        symlink(root.0.join("outside"), library.join("linked")).unwrap();
        let dir = library.join("compatdata/../linked/Game");
        let err = reject_symlink_components_under_library("dotdot", &dir, &library)
            .expect_err("'..' hiding a symlink in the prefix layout must be refused");
        assert!(err.contains("symlink"), "{err}");
    }

    #[test]
    fn prefix_symlinks_inside_and_crossing_compatdata_are_refused() {
        let root = TempRoot::new("prefix");
        let library = root.0.join("steamapps");
        proton(&library.join("common"));
        let compat = library.join("compatdata");

        game(&compat.join("100/pfx/drive_c/Real"));
        let inside = compat.join("100/pfx/drive_c/Game");
        symlink(compat.join("100/pfx/drive_c/Real"), &inside).unwrap();

        game(&compat.join("200/pfx/drive_c/Game"));
        symlink(compat.join("200/pfx"), library.join("common/alias")).unwrap();
        let cross_in = library.join("common/alias/drive_c/Game");

        game(&root.0.join("outside/300/pfx/drive_c/Game"));
        symlink(root.0.join("outside/300"), compat.join("300")).unwrap();
        let cross_out = compat.join("300/pfx/drive_c/Game");

        game(&compat.join("400/pfx/drive_c/Game"));
        let outside_in = root.0.join("alias400");
        symlink(compat.join("400/pfx/drive_c/Game"), &outside_in).unwrap();

        let config = config(&library);
        for (id, dir) in [
            ("inside", &inside),
            ("cross-in", &cross_in),
            ("cross-out", &cross_out),
            ("outside-in", &outside_in),
        ] {
            let err =
                validate(&config, id, dir).expect_err("symlinked prefix game must be refused");
            assert!(err.to_string().contains("symlink"), "case {id}: {err}");
        }
    }
}
