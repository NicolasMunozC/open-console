//! Read-only detection of Steam's non-Steam shortcuts.
//!
//! Reads `<steam root>/userdata/*/config/shortcuts.vdf` (binary KeyValues) and
//! `<steam root>/config/config.vdf` (`CompatToolMapping`). Account directory
//! names are never read into results, errors or warnings, so no SteamID or
//! account name can leak. Every file read is bounded; malformed or oversized
//! files are skipped without breaking the other accounts.

use super::binary_vdf::parse_binary;
use super::vdf::{parse as parse_vdf, Block, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Maximum accepted size of a Steam text or binary config file.
pub const MAX_STEAM_CONFIG_BYTES: u64 = 16 * 1024 * 1024;

/// One detected non-Steam shortcut, as stored by Steam.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shortcut {
    pub app_name: String,
    pub exe: String,
    pub start_dir: String,
    pub launch_options: String,
    /// Steam's stored shortcut `AppId` (binary VDF type 2, unsigned u32);
    /// `None` when absent or zero.
    pub appid: Option<u32>,
    /// Raw `CompatToolMapping` tool name selected for this shortcut (or the
    /// default `0` mapping when there is no shortcut-specific entry).
    pub compat_tool: Option<String>,
}

fn read_bounded_regular_file(path: &Path) -> Option<Vec<u8>> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return None;
    }
    if metadata.len() > MAX_STEAM_CONFIG_BYTES {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    if bytes.len() as u64 > MAX_STEAM_CONFIG_BYTES {
        return None;
    }
    Some(bytes)
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xedb8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

fn strip_quotes(value: &str) -> &str {
    let mut current = value.trim();
    loop {
        if current.len() >= 2 && current.starts_with('"') && current.ends_with('"') {
            current = current[1..current.len() - 1].trim();
        } else {
            return current;
        }
    }
}

fn shortcut_app_id_candidates(raw_exe: &str, app_name: &str) -> Vec<u32> {
    let unquoted = strip_quotes(raw_exe);
    let quoted = format!("\"{unquoted}\"");
    let mut combined = Vec::new();
    for exe in [raw_exe, quoted.as_str(), unquoted] {
        for name in [app_name, &app_name.to_ascii_lowercase()] {
            combined.push(format!("{exe}{name}"));
            combined.push(format!("{name}{exe}"));
        }
    }
    let mut ids = Vec::new();
    let mut seen = BTreeSet::new();
    for text in combined {
        let id = crc32(text.as_bytes()) | 0x8000_0000;
        if seen.insert(id) {
            ids.push(id);
        }
    }
    ids
}

fn find_nested_block<'a>(root: &'a Block, keys: &[&str]) -> Option<&'a Block> {
    let mut current = root;
    for key in keys {
        current = current.get_block(key)?;
    }
    Some(current)
}

fn compat_tool_mapping(steam_root: &Path) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let Some(bytes) = read_bounded_regular_file(&steam_root.join("config/config.vdf")) else {
        return map;
    };
    let text = String::from_utf8_lossy(&bytes);
    let Ok(doc) = parse_vdf(&text) else {
        return map;
    };
    let Some(mapping) = find_nested_block(
        &doc,
        &[
            "InstallConfigStore",
            "Software",
            "Valve",
            "Steam",
            "CompatToolMapping",
        ],
    ) else {
        return map;
    };
    for (appid, value) in mapping.entries() {
        let Value::Block(entry) = value else {
            continue;
        };
        let Some(name) = entry.get_str("name") else {
            continue;
        };
        let name = name.trim();
        if name.is_empty() || name.len() > 128 || name.chars().any(char::is_control) {
            continue;
        }
        map.insert(appid.clone(), name.to_string());
    }
    map
}

fn compat_tool_for(
    mapping: &BTreeMap<String, String>,
    raw_exe: &str,
    app_name: &str,
    stored_appid: Option<u32>,
) -> Option<String> {
    if let Some(appid) = stored_appid {
        if let Some(tool) = mapping.get(&appid.to_string()) {
            return Some(tool.clone());
        }
    } else {
        for id in shortcut_app_id_candidates(raw_exe, app_name) {
            if let Some(tool) = mapping.get(&id.to_string()) {
                return Some(tool.clone());
            }
        }
    }
    mapping.get("0").cloned()
}

fn shortcut_blocks(steam_root: &Path) -> Vec<Block> {
    let userdata = steam_root.join("userdata");
    let Ok(entries) = fs::read_dir(&userdata) else {
        return Vec::new();
    };
    let mut accounts: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => accounts.push(path),
            _ => {}
        }
    }
    accounts.sort();
    let mut blocks = Vec::new();
    for account in accounts {
        let path = account.join("config/shortcuts.vdf");
        let Some(bytes) = read_bounded_regular_file(&path) else {
            continue;
        };
        let Ok(document) = parse_binary(&bytes) else {
            continue;
        };
        let root = document.get_block("shortcuts").or_else(|| {
            document
                .entries()
                .iter()
                .find_map(|(_, value)| match value {
                    Value::Block(block) => Some(block),
                    _ => None,
                })
        });
        let Some(root) = root else {
            continue;
        };
        for (_, value) in root.entries() {
            if let Value::Block(block) = value {
                blocks.push(block.clone());
            }
        }
    }
    blocks
}

/// Scans all Steam accounts under `steam_root` for non-Steam shortcuts.
/// Missing directories, unreadable/malformed/huge files and missing Proton
/// mappings are tolerated.
pub fn scan_shortcuts(steam_root: &Path) -> Vec<Shortcut> {
    let mapping = compat_tool_mapping(steam_root);
    let mut shortcuts = Vec::new();
    for block in shortcut_blocks(steam_root) {
        let app_name = block.get_str("AppName").unwrap_or("").to_string();
        let exe = block.get_str("Exe").unwrap_or("").to_string();
        if app_name.trim().is_empty()
            || exe.trim().is_empty()
            || app_name.contains('\u{FFFD}')
            || exe.contains('\u{FFFD}')
        {
            continue;
        }
        let start_dir = block.get_str("StartDir").unwrap_or("").to_string();
        let launch_options = block.get_str("LaunchOptions").unwrap_or("").to_string();
        // Block::get compares keys ASCII case-insensitively, so this also
        // reads the lowercase `appid` field that Steam writes.
        let stored_appid = block
            .get_str("AppId")
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .and_then(|value| value.parse::<u32>().ok())
            .filter(|value| *value != 0);
        let compat_tool = compat_tool_for(&mapping, &exe, &app_name, stored_appid);
        shortcuts.push(Shortcut {
            app_name,
            exe,
            start_dir,
            launch_options,
            appid: stored_appid,
            compat_tool,
        });
    }
    shortcuts
}

/// Files and directories whose metadata changes when shortcuts or compat tool
/// mappings change, for cache invalidation.
pub fn shortcut_watch_paths(steam_root: &Path) -> Vec<PathBuf> {
    let mut paths = vec![
        steam_root.join("config"),
        steam_root.join("config/config.vdf"),
        steam_root.join("userdata"),
    ];
    if let Ok(entries) = fs::read_dir(steam_root.join("userdata")) {
        for entry in entries.flatten() {
            let account = entry.path();
            let config_dir = account.join("config");
            paths.push(config_dir.clone());
            paths.push(config_dir.join("shortcuts.vdf"));
        }
    }
    paths
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir()
                .join(format!("oc-steam-shortcuts-{}-{nanos}", std::process::id()));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn cstr(out: &mut Vec<u8>, text: &str) {
        out.extend_from_slice(text.as_bytes());
        out.push(0);
    }

    fn vdf_string(out: &mut Vec<u8>, key: &str, value: &str) {
        out.push(1);
        cstr(out, key);
        cstr(out, value);
    }

    #[test]
    fn reads_shortcut_appid_case_insensitively_and_selects_mapped_compat_tool() {
        let entries = [
            ("Lowercase", "appid", 0x8000_1234u32, "GE-Proton11-14"),
            ("Canonical", "AppId", 0x8000_1235u32, "Proton 9.0"),
            ("Mixed", "appID", 0x8000_1236u32, "Proton Experimental"),
        ];
        let mut bytes = vec![0];
        cstr(&mut bytes, "shortcuts");
        for (index, (name, key, appid, _)) in entries.iter().enumerate() {
            bytes.push(0);
            cstr(&mut bytes, &index.to_string());
            vdf_string(&mut bytes, "AppName", name);
            vdf_string(&mut bytes, "Exe", &format!("\"C:\\Games\\{name}.exe\""));
            vdf_string(&mut bytes, "StartDir", "\"C:\\Games\"");
            vdf_string(&mut bytes, "LaunchOptions", "");
            bytes.push(2);
            cstr(&mut bytes, key);
            bytes.extend_from_slice(&appid.to_le_bytes());
            bytes.push(8);
        }
        bytes.push(8);

        let tmp = TempDir::new();
        let shortcuts_path = tmp.0.join("userdata/account/config/shortcuts.vdf");
        fs::create_dir_all(shortcuts_path.parent().unwrap()).unwrap();
        fs::write(&shortcuts_path, &bytes).unwrap();
        let mut config = String::from(
            "\"InstallConfigStore\"\n{\n \"Software\"\n{\n \"Valve\"\n{\n \"Steam\"\n{\n \"CompatToolMapping\"\n{\n",
        );
        for (_, _, appid, tool) in entries {
            config.push_str(&format!(
                "  \"{appid}\"\n  {{\n   \"name\" \"{tool}\"\n  }}\n"
            ));
        }
        config.push_str("  \"0\"\n  {\n   \"name\" \"Default Proton\"\n  }\n }\n}\n}\n}\n}\n");
        let config_path = tmp.0.join("config/config.vdf");
        fs::create_dir_all(config_path.parent().unwrap()).unwrap();
        fs::write(config_path, config).unwrap();

        let found = scan_shortcuts(&tmp.0);
        assert_eq!(found.len(), entries.len());
        for (shortcut, (_, _, appid, tool)) in found.iter().zip(entries) {
            assert_eq!(shortcut.appid, Some(appid));
            assert_eq!(shortcut.compat_tool.as_deref(), Some(tool));
        }
    }
}
