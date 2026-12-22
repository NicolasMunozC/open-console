use crate::console::{port_block_fits, MAX_CONSOLE_INDEX};
use crate::error::OcdError;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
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
        let mut homes: HashMap<PathBuf, &str> = HashMap::new();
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
            let key = fs::canonicalize(&profile.home).unwrap_or_else(|_| profile.home.clone());
            if let Some(other) = homes.insert(key, profile.id.as_str()) {
                return Err(format!(
                    "profiles '{other}' and '{}' use the same home",
                    profile.id
                ));
            }
        }

        match &self.owner {
            Some(owner) => {
                if !ids.contains(owner.as_str()) {
                    return Err(format!(
                        "library owner '{owner}' is not an existing profile"
                    ));
                }
            }
            None => {
                if !self.profiles.is_empty() {
                    return Err("library owner is not set".to_string());
                }
            }
        }

        let mut indexes: HashSet<u32> = HashSet::new();
        let mut ports: HashSet<u16> = HashSet::new();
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
        }
        Ok(())
    }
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
        if !xdg.is_empty() {
            return Ok(PathBuf::from(xdg).join(CONFIG_DIR_NAME));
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
