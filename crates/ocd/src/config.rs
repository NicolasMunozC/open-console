use crate::console::{block_for_base, port_block_fits, MAX_CONSOLE_INDEX};
use crate::error::OcdError;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub const CONFIG_DIR_NAME: &str = "open-console";
pub const CONFIG_FILE_NAME: &str = "config.toml";

/// The on-disk configuration. Unknown fields are rejected on load so a typo
/// never silently drops a setting.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Config {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub profiles: Vec<Profile>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub consoles: Vec<Console>,
    #[serde(skip_serializing_if = "LibraryConfig::is_empty")]
    pub library: LibraryConfig,
    #[serde(skip_serializing_if = "DiscoveryConfig::is_default")]
    pub discovery: DiscoveryConfig,
}

/// Optional `[discovery]` section. LAN discovery (Avahi/mDNS) is on by default;
/// `enabled = false` opts out without affecting the running consoles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct DiscoveryConfig {
    pub enabled: bool,
}

impl Default for DiscoveryConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

impl DiscoveryConfig {
    pub fn is_default(&self) -> bool {
        self.enabled
    }
}

/// Optional `[library]` section. The Steam library is only ever mounted
/// read-only into consoles; `ocd` never writes to it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct LibraryConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub steamapps: Option<PathBuf>,
}

impl LibraryConfig {
    pub fn is_empty(&self) -> bool {
        self.steamapps.is_none()
    }
}

/// Default Steam `steamapps` directory for a given home directory.
pub fn default_steamapps_dir_for_home(home: &Path) -> PathBuf {
    home.join(".local")
        .join("share")
        .join("Steam")
        .join("steamapps")
}

/// The ocd data directory from the environment: `$XDG_DATA_HOME/open-console`
/// when `XDG_DATA_HOME` is absolute, otherwise `<HOME>/.local/share/open-console`.
pub fn data_dir_from_env() -> Result<PathBuf, OcdError> {
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
        let path = PathBuf::from(&xdg);
        if !xdg.is_empty() && path.is_absolute() {
            return Ok(path.join(CONFIG_DIR_NAME));
        }
    }
    match std::env::var_os("HOME") {
        Some(home) if !home.is_empty() => Ok(PathBuf::from(home)
            .join(".local/share")
            .join(CONFIG_DIR_NAME)),
        _ => Err(OcdError::failure(
            "cannot determine data directory: set XDG_DATA_HOME or HOME",
        )),
    }
}

/// The user's HOME directory from the environment.
pub fn user_home_from_env() -> Option<PathBuf> {
    match std::env::var_os("HOME") {
        Some(home) if !home.is_empty() => Some(PathBuf::from(home)),
        _ => None,
    }
}

/// True when two resolved paths are equal or one contains the other in either
/// direction.
pub(crate) fn paths_overlap(a: &Path, b: &Path) -> bool {
    a == b || a.starts_with(b) || b.starts_with(a)
}

fn validate_layout_paths(
    profiles: &[(&str, &Path)],
    user_home: Option<&Path>,
    data_dir: Option<&Path>,
    library: Option<&Path>,
    config_dir: Option<&Path>,
) -> Result<(), String> {
    let resolved_user_home = user_home.map(resolved_home);
    let resolved_data = data_dir.map(resolved_home);
    let resolved_library = library.map(resolved_home);
    let resolved_config = config_dir.map(resolved_home);
    for (id, home) in profiles {
        let resolved = resolved_home(home);
        if let Some(user_home) = &resolved_user_home {
            if resolved == *user_home || user_home.starts_with(&resolved) {
                return Err(format!(
                    "profile '{id}' home '{}' must not be the user HOME '{}' or contain it",
                    resolved.display(),
                    user_home.display()
                ));
            }
        }
        if let Some(library) = &resolved_library {
            if paths_overlap(&resolved, library) {
                return Err(format!(
                    "profile '{id}' home '{}' overlaps the Steam library '{}'",
                    resolved.display(),
                    library.display()
                ));
            }
        }
        if let Some(data) = &resolved_data {
            if paths_overlap(&resolved, data) {
                return Err(format!(
                    "profile '{id}' home '{}' overlaps the ocd data directory '{}'",
                    resolved.display(),
                    data.display()
                ));
            }
        }
        if let Some(config) = &resolved_config {
            if paths_overlap(&resolved, config) {
                return Err(format!(
                    "profile '{id}' home '{}' overlaps the ocd config directory '{}'",
                    resolved.display(),
                    config.display()
                ));
            }
        }
    }
    if let (Some(library), Some(data)) = (&resolved_library, &resolved_data) {
        if paths_overlap(library, data) {
            return Err(format!(
                "Steam library '{}' overlaps the ocd data directory '{}'",
                library.display(),
                data.display()
            ));
        }
    }
    if let (Some(library), Some(config)) = (&resolved_library, &resolved_config) {
        if paths_overlap(library, config) {
            return Err(format!(
                "Steam library '{}' overlaps the ocd config directory '{}'",
                library.display(),
                config.display()
            ));
        }
    }
    if let (Some(data), Some(config)) = (&resolved_data, &resolved_config) {
        if paths_overlap(data, config) {
            return Err(format!(
                "ocd data directory '{}' overlaps the ocd config directory '{}'",
                data.display(),
                config.display()
            ));
        }
    }
    Ok(())
}

/// Validate a candidate profile home against the user's HOME, the configured
/// library and the ocd data directory.
pub(crate) fn validate_profile_against_host(
    config: &Config,
    id: &str,
    home: &Path,
) -> Result<(), String> {
    let user_home = user_home_from_env();
    let data_dir = data_dir_from_env().ok();
    let library = config.steamapps_path().ok();
    let config_dir = config_dir_from_env().ok();
    validate_layout_paths(
        &[(id, home)],
        user_home.as_deref(),
        data_dir.as_deref(),
        library.as_deref(),
        config_dir.as_deref(),
    )
}

impl Config {
    /// Effective Steam `steamapps` directory: the configured absolute path
    /// or `<HOME>/.local/share/Steam/steamapps`.
    pub fn steamapps_path(&self) -> Result<PathBuf, OcdError> {
        if let Some(path) = &self.library.steamapps {
            return Ok(path.clone());
        }
        match std::env::var_os("HOME") {
            Some(home) if !home.is_empty() => Ok(default_steamapps_dir_for_home(Path::new(&home))),
            _ => Err(OcdError::failure(
                "cannot determine the default Steam library: set HOME or [library] steamapps",
            )),
        }
    }

    pub fn steamapps_path_for_home(&self, home: &Path) -> PathBuf {
        self.library
            .steamapps
            .clone()
            .unwrap_or_else(|| default_steamapps_dir_for_home(home))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub home: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Console {
    pub index: u32,
    pub name: String,
    pub port: u16,
}

impl Config {
    pub fn validate(&self) -> Result<(), String> {
        if let Some(path) = &self.library.steamapps {
            if path.as_os_str().is_empty() {
                return Err("library steamapps must not be empty".to_string());
            }
            if !path.is_absolute() {
                return Err(format!(
                    "library steamapps must be absolute: '{}'",
                    path.display()
                ));
            }
        }
        let mut ids: HashSet<&str> = HashSet::new();
        let mut homes: Vec<(&str, PathBuf)> = Vec::new();
        for profile in &self.profiles {
            validate_profile_id(&profile.id)?;
            validate_profile_name(&profile.id, &profile.name)?;
            if profile.home.as_os_str().is_empty() {
                return Err(format!("profile '{}' home must not be empty", profile.id));
            }
            if !profile.home.is_absolute() {
                return Err(format!(
                    "profile '{}' home must be absolute: '{}'",
                    profile.id,
                    profile.home.display()
                ));
            }
            if !ids.insert(profile.id.as_str()) {
                return Err(format!("duplicate profile id '{}'", profile.id));
            }
            let key = resolved_home(&profile.home);
            if let Some((other, _)) = homes.iter().find(|(_, existing)| *existing == key) {
                return Err(format!(
                    "profiles '{other}' and '{}' use the same home",
                    profile.id
                ));
            }
            if let Some((other, other_key)) = homes
                .iter()
                .find(|(_, existing)| homes_nested(existing, &key))
            {
                return Err(format!(
                    "profiles '{other}' and '{}' have nested homes: '{}' and '{}'",
                    profile.id,
                    other_key.display(),
                    key.display()
                ));
            }
            homes.push((profile.id.as_str(), key));
        }

        let layout_profiles: Vec<(&str, &Path)> = self
            .profiles
            .iter()
            .map(|profile| (profile.id.as_str(), profile.home.as_path()))
            .collect();
        let user_home = user_home_from_env();
        let data_dir = data_dir_from_env().ok();
        let library = self.steamapps_path().ok();
        let config_dir = config_dir_from_env().ok();
        validate_layout_paths(
            &layout_profiles,
            user_home.as_deref(),
            data_dir.as_deref(),
            library.as_deref(),
            config_dir.as_deref(),
        )?;

        let mut indexes: HashSet<u32> = HashSet::new();
        let mut ports: HashSet<u16> = HashSet::new();
        let mut blocks: Vec<(u32, u16, u16, u16)> = Vec::new();
        for console in &self.consoles {
            if console.index == 0 || console.index > MAX_CONSOLE_INDEX {
                return Err(format!(
                    "console index must be between 1 and {MAX_CONSOLE_INDEX}: {}",
                    console.index
                ));
            }
            validate_console_name(console.index, &console.name)?;
            if !indexes.insert(console.index) {
                return Err(format!("duplicate console index {}", console.index));
            }
            if !ports.insert(console.port) {
                return Err(format!("duplicate console port {}", console.port));
            }
            if !port_block_fits(console.port) {
                return Err(format!(
                    "console {} port {} has no valid block: base-5..base+21 must fit in ports 1..=65535",
                    console.index, console.port
                ));
            }
            let (low, high) = block_for_base(console.port).expect("port block fits");
            if let Some((other_index, other_port, other_low, other_high)) = blocks
                .iter()
                .find(|(_, _, other_low, other_high)| low <= *other_high && *other_low <= high)
            {
                return Err(format!(
                    "console {} port {} block {}..={} overlaps console {} port {} block {}..={}",
                    console.index,
                    console.port,
                    low,
                    high,
                    other_index,
                    other_port,
                    other_low,
                    other_high
                ));
            }
            blocks.push((console.index, console.port, low, high));
        }
        Ok(())
    }
}

/// Resolve as much of `path` as exists (following symlinks) and append the
/// remaining components, so a not-yet-existing home under a symlink still
/// compares equal to its resolved location.
pub(crate) fn resolved_home(path: &Path) -> PathBuf {
    let mut missing = Vec::new();
    let mut current = path.to_path_buf();
    loop {
        if let Ok(canonical) = fs::canonicalize(&current) {
            let mut resolved = canonical;
            for part in missing.iter().rev() {
                resolved.push(part);
            }
            return resolved;
        }
        match (current.parent(), current.file_name()) {
            (Some(parent), Some(name)) => {
                missing.push(name.to_os_string());
                current = parent.to_path_buf();
            }
            _ => return path.to_path_buf(),
        }
    }
}

/// True when one path is strictly inside the other. Equal paths are handled
/// separately so the existing "same home" message is preserved.
pub(crate) fn homes_nested(a: &Path, b: &Path) -> bool {
    a != b && (a.starts_with(b) || b.starts_with(a))
}

pub fn validate_profile_id(id: &str) -> Result<(), String> {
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
            "invalid profile id '{id}': must be 1-32 characters of a-z, 0-9, '-' or '_', starting with a letter or digit"
        ))
    }
}

pub fn validate_profile_name(id: &str, name: &str) -> Result<(), String> {
    validate_named("profile", id, name)
}

pub fn validate_console_name(index: u32, name: &str) -> Result<(), String> {
    validate_named("console", &index.to_string(), name)
}

fn validate_named(kind: &str, label: &str, name: &str) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err(format!("{kind} '{label}' name must not be empty"));
    }
    if name.chars().any(char::is_control) {
        return Err(format!(
            "{kind} '{label}' name must not contain control characters"
        ));
    }
    Ok(())
}

pub fn config_dir_from_env() -> Result<PathBuf, OcdError> {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
        let path = PathBuf::from(&xdg);
        if !xdg.is_empty() && path.is_absolute() {
            return Ok(path.join(CONFIG_DIR_NAME));
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        if !home.is_empty() {
            return Ok(PathBuf::from(home).join(".config").join(CONFIG_DIR_NAME));
        }
    }
    Err(OcdError::failure(
        "cannot determine config directory: set XDG_CONFIG_HOME or HOME",
    ))
}

pub(crate) fn current_euid() -> u32 {
    #[cfg(unix)]
    {
        unsafe { libc::geteuid() }
    }
    #[cfg(not(unix))]
    {
        0
    }
}

fn validate_runtime_base(path: &Path) -> Result<(), OcdError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let metadata = fs::symlink_metadata(path).map_err(|err| {
            OcdError::failure(format!(
                "cannot use XDG_RUNTIME_DIR '{}': {err}",
                path.display()
            ))
        })?;
        if !metadata.is_dir() {
            return Err(OcdError::failure(format!(
                "cannot use XDG_RUNTIME_DIR '{}': not a directory",
                path.display()
            )));
        }
        if metadata.uid() != current_euid() {
            return Err(OcdError::failure(format!(
                "cannot use XDG_RUNTIME_DIR '{}': it is not owned by the current user",
                path.display()
            )));
        }
        let mode = metadata.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            return Err(OcdError::failure(format!(
                "cannot use XDG_RUNTIME_DIR '{}': it is accessible by others (mode {mode:04o}); it must be 0700",
                path.display()
            )));
        }
    }
    Ok(())
}

pub fn runtime_dir_from_env() -> Result<PathBuf, OcdError> {
    if let Some(xdg) = std::env::var_os("XDG_RUNTIME_DIR") {
        let path = PathBuf::from(&xdg);
        if !xdg.is_empty() && path.is_absolute() {
            validate_runtime_base(&path)?;
            return Ok(path.join(CONFIG_DIR_NAME));
        }
    }
    Err(OcdError::failure(
        "cannot determine runtime directory: set XDG_RUNTIME_DIR to an absolute path",
    ))
}

pub fn admin_socket_path_from_env() -> Result<PathBuf, OcdError> {
    Ok(runtime_dir_from_env()?.join("ocd.sock"))
}

pub fn config_path_from_env() -> Result<PathBuf, OcdError> {
    Ok(config_dir_from_env()?.join(CONFIG_FILE_NAME))
}

/// Load and validate a config. A missing file is an empty config; it is never
/// created here.
pub fn load_config(path: &Path) -> Result<Config, OcdError> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Config::default()),
        Err(err) => {
            return Err(OcdError::failure(format!(
                "cannot read config {}: {err}",
                path.display()
            )))
        }
    };
    let config: Config = toml::from_str(&text)
        .map_err(|err| OcdError::failure(format!("invalid config {}: {err}", path.display())))?;
    config.validate().map_err(|message| {
        OcdError::failure(format!("invalid config {}: {message}", path.display()))
    })?;
    Ok(config)
}

pub fn serialize_config(config: &Config) -> Result<String, OcdError> {
    let mut text = toml::to_string_pretty(config)
        .map_err(|err| OcdError::failure(format!("cannot serialize config: {err}")))?;
    if !text.ends_with('\n') {
        text.push('\n');
    }
    Ok(text)
}
