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
