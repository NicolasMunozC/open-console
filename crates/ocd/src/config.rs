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
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Config {
    pub profiles: Vec<Profile>,
    pub consoles: Vec<Console>,
    pub games: Vec<LocalGame>,
    /// Raw `[[games]]` entries that failed to parse. Kept so a hand-edited
    /// mistake is shown as unavailable and can still be removed without
    /// locking out `ocd` or the console.
    pub invalid_games: Vec<InvalidLocalGame>,
    pub library: LibraryConfig,
    pub discovery: DiscoveryConfig,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InvalidLocalGame {
    pub id: String,
    pub name: String,
    pub reason: String,
    pub raw: toml::Value,
}

#[derive(Serialize)]
struct ConfigOnDisk<'a> {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    profiles: &'a Vec<Profile>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    consoles: &'a Vec<Console>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    games: &'a Vec<toml::Value>,
    #[serde(skip_serializing_if = "LibraryConfig::is_empty")]
    library: &'a LibraryConfig,
    #[serde(skip_serializing_if = "DetailsConfig::is_default")]
    details: &'a DetailsConfig,
    #[serde(skip_serializing_if = "DiscoveryConfig::is_default")]
    discovery: &'a DiscoveryConfig,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
struct ConfigOnDiskOwned {
    profiles: Vec<ProfileOnDisk>,
    consoles: Vec<Console>,
    games: Vec<toml::Value>,
    library: LibraryConfig,
    details: DetailsConfig,
    discovery: DiscoveryConfig,
    /// Removed `[prepare]` section: accepted and ignored for old configs.
    prepare: Option<toml::Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProfileOnDisk {
    id: String,
    name: String,
    home: PathBuf,
    /// Removed per-profile `prepare` key: accepted and ignored.
    #[serde(default)]
    prepare: Option<toml::Value>,
}

impl Serialize for Config {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut games = Vec::with_capacity(self.games.len() + self.invalid_games.len());
        for game in &self.games {
            games.push(toml::Value::try_from(game.clone()).map_err(serde::ser::Error::custom)?);
        }
        games.extend(self.invalid_games.iter().map(|game| game.raw.clone()));
        ConfigOnDisk {
            profiles: &self.profiles,
            consoles: &self.consoles,
            games: &games,
            library: &self.library,
            details: &self.discovery.details,
            discovery: &self.discovery,
        }
        .serialize(serializer)
    }
}

fn warn_legacy_prepare_once() {
    use std::sync::atomic::{AtomicBool, Ordering};
    static WARNED: AtomicBool = AtomicBool::new(false);
    if !WARNED.swap(true, Ordering::Relaxed) {
        eprintln!(
            "ocd: warning: [prepare] and profile prepare are no longer supported and are ignored (a source opens with its game and closes with it)"
        );
    }
}

impl<'de> Deserialize<'de> for Config {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = ConfigOnDiskOwned::deserialize(deserializer)?;
        if raw.prepare.is_some() || raw.profiles.iter().any(|profile| profile.prepare.is_some()) {
            warn_legacy_prepare_once();
        }
        let profiles: Vec<Profile> = raw
            .profiles
            .into_iter()
            .map(|profile| Profile {
                id: profile.id,
                name: profile.name,
                home: profile.home,
            })
            .collect();
        let mut games = Vec::new();
        let mut invalid_games = Vec::new();
        for value in raw.games {
            let raw_value = value.clone();
            match value.try_into::<LocalGame>() {
                Ok(game) => {
                    if let Err(reason) = crate::local_game::validate_local_game_static(&game) {
                        invalid_games.push(InvalidLocalGame {
                            id: game.id,
                            name: game.name,
                            reason,
                            raw: raw_value,
                        });
                    } else {
                        games.push(game);
                    }
                }
                Err(err) => {
                    let table = raw_value.as_table();
                    let id = table
                        .and_then(|t| t.get("id"))
                        .and_then(toml::Value::as_str)
                        .unwrap_or("-")
                        .to_string();
                    let name = table
                        .and_then(|t| t.get("name"))
                        .and_then(toml::Value::as_str)
                        .unwrap_or(&id)
                        .to_string();
                    let reason = format!("invalid game entry: {err}");
                    invalid_games.push(InvalidLocalGame {
                        id,
                        name,
                        reason,
                        raw: raw_value,
                    });
                }
            }
        }
        // Every unavailable raw entry needs a selector `ocd game remove`
        // accepts. A valid, unique id stays as listed; entries without a
        // usable id (or repeating an invalid one) get a positional handle.
        let mut used: HashSet<String> = games.iter().map(|game| game.id.clone()).collect();
        let mut seen_invalid: HashSet<String> = HashSet::new();
        for (index, entry) in invalid_games.iter_mut().enumerate() {
            let usable = crate::local_game::validate_game_id(&entry.id).is_ok()
                && !used.contains(&entry.id)
                && seen_invalid.insert(entry.id.clone());
            if !usable {
                let mut n = index + 1;
                let handle = loop {
                    let candidate = format!("invalid-{n}");
                    if !used.contains(&candidate) && !seen_invalid.contains(&candidate) {
                        break candidate;
                    }
                    n += 1;
                };
                seen_invalid.insert(handle.clone());
                if let Some(original) = entry
                    .raw
                    .as_table()
                    .and_then(|t| t.get("id"))
                    .and_then(toml::Value::as_str)
                {
                    if original != entry.id {
                        entry.reason = format!("{} (entry id '{original}')", entry.reason);
                    }
                }
                entry.id = handle;
            }
            used.insert(entry.id.clone());
        }
        Ok(Config {
            profiles,
            consoles: raw.consoles,
            games,
            invalid_games,
            library: raw.library,
            discovery: DiscoveryConfig {
                enabled: raw.discovery.enabled,
                details: raw.details,
            },
        })
    }
}

/// Optional `[details]` section: online store text for game details.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct DetailsConfig {
    /// Fetch descriptions/genres/developer from the provider's online store.
    pub online: bool,
    /// Preferred language code or provider language name; omitted means the
    /// system locale, else English.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
}

impl Default for DetailsConfig {
    fn default() -> Self {
        Self {
            online: true,
            language: None,
        }
    }
}

impl DetailsConfig {
    pub fn is_default(&self) -> bool {
        self.online && self.language.is_none()
    }

    pub fn effective_language(&self) -> String {
        self.language
            .as_deref()
            .and_then(|raw| normalize_language(raw).ok())
            .unwrap_or_else(default_language_from_locale)
    }
}

pub fn normalize_language(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let normalized = trimmed.to_ascii_lowercase().replace('_', "-");
    let valid = normalized.len() >= 2
        && normalized.len() <= 24
        && normalized
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_alphabetic())
        && normalized
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-')
        && !normalized.ends_with('-')
        && !normalized.contains("--");
    if !valid {
        return Err(format!(
            "details language '{raw}' must be 2-24 ASCII letters, digits or '-' starting with a letter"
        ));
    }
    Ok(normalized)
}

/// Default language from the system locale environment, else English.
pub fn default_language_from_locale() -> String {
    for name in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        let Ok(value) = std::env::var(name) else {
            continue;
        };
        let value = value.trim();
        if value.is_empty()
            || value.eq_ignore_ascii_case("c")
            || value.eq_ignore_ascii_case("posix")
            || value.starts_with("C.")
        {
            continue;
        }
        let base = value
            .split(['.', '@'])
            .next()
            .unwrap_or(value)
            .to_ascii_lowercase()
            .replace('_', "-");
        if base.starts_with("pt-br") {
            return "pt-br".to_string();
        }
        if base.starts_with("zh-tw") || base.starts_with("zh-hk") || base.starts_with("zh-hant") {
            return "zh-tw".to_string();
        }
        if base.starts_with("zh") {
            return "zh-cn".to_string();
        }
        if base.starts_with("es-419") || base.starts_with("es-mx") {
            return "es-419".to_string();
        }
        let language = base.split('-').next().unwrap_or("");
        if language.len() >= 2
            && language.len() <= 3
            && language.chars().all(|ch| ch.is_ascii_alphabetic())
        {
            return language.to_string();
        }
    }
    "en".to_string()
}

/// Optional `[discovery]` section. LAN discovery (Avahi/mDNS) is on by default;
/// `enabled = false` opts out without affecting the running consoles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct DiscoveryConfig {
    pub enabled: bool,
    #[serde(skip)]
    pub(crate) details: DetailsConfig,
}

impl Default for DiscoveryConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            details: DetailsConfig::default(),
        }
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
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

fn default_game_runner() -> String {
    "proton".to_string()
}

fn is_default_game_runner(runner: &String) -> bool {
    runner == "proton"
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Stored confirmation state of a local game. Omitted in old config files and
/// serialized omitted when `ready`, so existing games need no migration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum LocalGameState {
    #[default]
    Ready,
    Pending,
}

impl LocalGameState {
    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Pending => "pending",
        }
    }
}

/// A hand-added game that is not Steam's: a folder on the PC, an executable
/// relative to it, optional arguments and the Proton runner to use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalGame {
    pub id: String,
    pub name: String,
    pub dir: PathBuf,
    pub exe: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// Tool directory name under the PC library's `common/` or the Steam
    /// root's `compatibilitytools.d/`. Omitted means resolve the PC default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proton: Option<String>,
    #[serde(
        default = "default_game_runner",
        skip_serializing_if = "is_default_game_runner"
    )]
    pub runner: String,
    /// Opt-in workaround for games whose Proton launch hangs on conhost.
    #[serde(default, skip_serializing_if = "is_false")]
    pub no_conhost: bool,
    /// Explicit additive state; omitted means `ready`.
    #[serde(default, skip_serializing_if = "LocalGameState::is_ready")]
    pub state: LocalGameState,
    /// Why a pending game is still pending (last failed test).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// A test launch was accepted for this pending game and its result has
    /// not been reported yet. Never set for ready games.
    #[serde(default, skip_serializing_if = "is_false")]
    pub test_launched: bool,
    /// Fingerprint of the game definition the current test launch ran. Kept
    /// internal and omitted unless a test launch is pending.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_definition: Option<String>,
    /// Canonical executable path of the detected Steam shortcut this game
    /// came from; never contains an account id or Steam account directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detected_shortcut: Option<String>,
}

impl Config {
    pub fn details_config(&self) -> &DetailsConfig {
        &self.discovery.details
    }

    pub fn validate(&self) -> Result<(), String> {
        if let Some(language) = &self.discovery.details.language {
            normalize_language(language)?;
        }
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

pub(crate) fn validate_named(kind: &str, label: &str, name: &str) -> Result<(), String> {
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
