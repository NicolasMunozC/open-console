//! Steam provider: installed Steam games, local librarycache images and the
//! public Steam store appdetails endpoint for text.

use crate::config::Config;
use crate::providers::{GameProvider, GameSummary, GameText, ImageKind};
use crate::text::plain_text;
use serde_json::Value;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

const DEFAULT_DETAILS_URL: &str = "https://store.steampowered.com/api/appdetails";
const DESCRIPTION_MAX_CHARS: usize = 2000;
const GENRE_MAX_CHARS: usize = 64;
const GENRES_MAX: usize = 16;
const DEVELOPER_MAX_CHARS: usize = 256;

pub struct SteamProvider;

impl SteamProvider {
    pub fn new() -> Self {
        Self
    }
}

fn library_directories(configured: &Path) -> Vec<PathBuf> {
    let nested = configured.join("steamapps");
    let (top, is_root) = if nested.is_dir() {
        (nested, true)
    } else {
        (configured.to_path_buf(), false)
    };
    let mut libs = vec![top.clone()];
    if is_root {
        let vdf = top.join("libraryfolders.vdf");
        if let Ok(text) = std::fs::read_to_string(&vdf) {
            if let Ok(doc) = oc_steam::parse_vdf(&text) {
                if let Some(folders) = doc.get_block("libraryfolders") {
                    for (_, value) in folders.entries() {
                        let oc_steam::Value::Block(block) = value else {
                            continue;
                        };
                        let Some(path) = block.get_str("path") else {
                            continue;
                        };
                        let root = PathBuf::from(path);
                        if root.is_absolute() {
                            libs.push(root.join("steamapps"));
                        }
                    }
                }
            }
        }
    }
    libs.sort();
    libs.dedup();
    libs
}

fn steam_root_from_steamapps(configured: &Path) -> PathBuf {
    if configured.join("steamapps").is_dir() {
        return configured.to_path_buf();
    }
    match configured.parent() {
        Some(parent) if configured.file_name() == Some(OsStr::new("steamapps")) => {
            parent.to_path_buf()
        }
        Some(parent) => parent.to_path_buf(),
        None => configured.to_path_buf(),
    }
}

fn steam_language_code(language: &str) -> &'static str {
    let normalized = language.trim().to_ascii_lowercase().replace('_', "-");
    match normalized.as_str() {
        "en" | "en-us" | "en-gb" | "english" => "english",
        "es" | "es-es" | "spanish" => "spanish",
        "es-419" | "es-mx" | "latam" => "latam",
        "pt" | "pt-pt" | "portuguese" => "portuguese",
        "pt-br" | "brazilian" => "brazilian",
        "fr" | "fr-fr" | "french" => "french",
        "de" | "de-de" | "german" => "german",
        "it" | "it-it" | "italian" => "italian",
        "ja" | "ja-jp" | "japanese" => "japanese",
        "ko" | "ko-kr" | "korean" => "korean",
        "ru" | "ru-ru" | "russian" => "russian",
        "zh" | "zh-cn" | "zh-sg" | "schinese" => "schinese",
        "zh-tw" | "zh-hk" | "tchinese" | "tradchinese" => "tchinese",
        "pl" | "pl-pl" | "polish" => "polish",
        "tr" | "tr-tr" | "turkish" => "turkish",
        "uk" | "uk-ua" | "ukrainian" => "ukrainian",
        "cs" | "cs-cz" | "czech" => "czech",
        "da" | "da-dk" | "danish" => "danish",
        "nl" | "nl-nl" | "dutch" => "dutch",
        "fi" | "fi-fi" | "finnish" => "finnish",
        "no" | "nb" | "no-no" | "norwegian" => "norwegian",
        "sv" | "sv-se" | "swedish" => "swedish",
        "hu" | "hu-hu" | "hungarian" => "hungarian",
        "ro" | "ro-ro" | "romanian" => "romanian",
        "bg" | "bg-bg" | "bulgarian" => "bulgarian",
        "el" | "el-gr" | "greek" => "greek",
        "th" | "th-th" | "thai" => "thai",
        "vi" | "vi-vn" | "vietnamese" => "vietnamese",
        _ => "english",
    }
}

fn truncate_chars(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        return value.to_string();
    }
    value
        .chars()
        .take(max)
        .collect::<String>()
        .trim_end()
        .to_string()
}

fn clean_field(value: &str, max: usize) -> Option<String> {
    let cleaned = plain_text(value, max);
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

impl GameProvider for SteamProvider {
    fn source(&self) -> &'static str {
        "steam"
    }

    fn normalize_id(&self, raw: &str) -> Result<String, String> {
        let invalid = || format!("invalid game id '{}'", crate::text::bounded_echo(raw, 32));
        if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(invalid());
        }
        let value: u32 = raw.parse().map_err(|_| invalid())?;
        if value == 0 {
            return Err(invalid());
        }
        Ok(value.to_string())
    }

    fn list(&self, config: &Config) -> Result<Vec<GameSummary>, String> {
        let path = config.steamapps_path().map_err(|err| err.to_string())?;
        let listing = oc_steam::scan(&path).map_err(|err| err.to_string())?;
        Ok(listing
            .games
            .into_iter()
            .map(|game| GameSummary {
                source: "steam".to_string(),
                id: game.appid.to_string(),
                name: game.name,
                fully_installed: game.fully_installed,
                state: "ready".to_string(),
                reason: None,
                dir: None,
                exe: None,
                proton: None,
                detected: false,
                launch_options: None,
                args: None,
                no_conhost: None,
                proton_default: None,
                prefix_installed: None,
            })
            .collect())
    }

    fn library_key(&self, config: &Config) -> Option<String> {
        config
            .steamapps_path()
            .ok()
            .map(|path| path.to_string_lossy().into_owned())
    }

    fn watch_paths(&self, config: &Config) -> Vec<PathBuf> {
        let Ok(configured) = config.steamapps_path() else {
            return Vec::new();
        };
        let mut paths = vec![configured.clone()];
        for library in library_directories(&configured) {
            paths.push(library.clone());
            paths.push(library.join("libraryfolders.vdf"));
        }
        paths.sort();
        paths.dedup();
        paths
    }

    fn image(&self, config: &Config, id: &str, kind: ImageKind) -> Option<Vec<u8>> {
        let Ok(configured) = config.steamapps_path() else {
            return None;
        };
        let root_path = steam_root_from_steamapps(&configured);
        let root = crate::images::open_root_dir(&root_path)?;
        let mut dir = crate::images::open_subdir(&root, OsStr::new("appcache"))?;
        dir = crate::images::open_subdir(&dir, OsStr::new("librarycache"))?;
        dir = crate::images::open_subdir(&dir, OsStr::new(id))?;
        let file_name = match kind {
            ImageKind::Cover => "library_600x900.jpg",
            ImageKind::Wide => "library_hero.jpg",
            ImageKind::Logo => "logo.png",
        };
        // `header.jpg` is a 460x215 landscape banner (~2.14:1), not usable in
        // the 2:3 portrait cover slot, so it is intentionally not used.
        if let Some(bytes) = crate::images::read_in_dir(&dir, OsStr::new(file_name)) {
            return Some(bytes);
        }
        for subdir in crate::images::list_subdirectories(&dir) {
            if let Some(sub) = crate::images::open_subdir(&dir, &subdir) {
                if let Some(bytes) = crate::images::read_in_dir(&sub, OsStr::new(file_name)) {
                    return Some(bytes);
                }
            }
        }
        None
    }

    fn details_url(&self, id: &str, language: &str) -> Option<String> {
        let base = crate::test_overrides::nonempty("OCD_DETAILS_URL")
            .unwrap_or_else(|| DEFAULT_DETAILS_URL.to_string());
        let language = steam_language_code(language);
        Some(format!("{base}?appids={id}&l={language}"))
    }

    fn parse_details(&self, id: &str, body: &[u8]) -> Result<Option<GameText>, String> {
        let root: Value = serde_json::from_slice(body).map_err(|err| err.to_string())?;
        let Some(entry) = root.get(id) else {
            return Ok(None);
        };
        if entry.get("success").and_then(Value::as_bool) != Some(true) {
            return Ok(None);
        }
        let Some(data) = entry.get("data").filter(|value| value.is_object()) else {
            return Ok(None);
        };
        let description = [
            "short_description",
            "about_the_game",
            "detailed_description",
        ]
        .iter()
        .find_map(|key| {
            data.get(*key)
                .and_then(Value::as_str)
                .and_then(|value| clean_field(value, DESCRIPTION_MAX_CHARS))
        });
        let mut genres: Vec<String> = Vec::new();
        if let Some(items) = data.get("genres").and_then(Value::as_array) {
            for item in items {
                let raw = item
                    .get("description")
                    .and_then(Value::as_str)
                    .or_else(|| item.as_str());
                if let Some(genre) = raw.and_then(|value| clean_field(value, GENRE_MAX_CHARS)) {
                    if !genres.contains(&genre) {
                        genres.push(genre);
                    }
                    if genres.len() >= GENRES_MAX {
                        break;
                    }
                }
            }
        }
        let developer = data
            .get("developers")
            .and_then(Value::as_array)
            .map(|items| {
                let parts: Vec<String> = items
                    .iter()
                    .filter_map(Value::as_str)
                    .filter_map(|value| clean_field(value, DEVELOPER_MAX_CHARS))
                    .collect();
                truncate_chars(&parts.join(", "), DEVELOPER_MAX_CHARS)
            })
            .filter(|value| !value.is_empty())
            .or_else(|| {
                data.get("developer")
                    .and_then(Value::as_str)
                    .and_then(|value| clean_field(value, DEVELOPER_MAX_CHARS))
            });
        Ok(Some(GameText {
            description,
            genres,
            developer,
        }))
    }
}
