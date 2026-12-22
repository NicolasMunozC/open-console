//! Cheap snapshots of the PC's Steam library manifests and change warnings.
//!
//! Snapshots only read manifest metadata through `oc-steam` (manifest name,
//! `StateFlags` and `buildid` per appid). Changes are reported as warnings;
//! they never block a session or a launch.

use oc_steam::{scan, ScanError};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
struct AppFingerprint {
    name: String,
    state_flags: u64,
    build_id: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LibrarySnapshot {
    apps: BTreeMap<u32, AppFingerprint>,
}

impl LibrarySnapshot {
    /// Read the configured `steamapps` directory (read-only) and keep only
    /// the cheap per-app fingerprint.
    pub fn capture(steamapps: impl AsRef<Path>) -> Result<Self, ScanError> {
        let listing = scan(steamapps)?;
        let mut apps = BTreeMap::new();
        for app in listing.games.into_iter().chain(listing.tools) {
            apps.insert(
                app.appid,
                AppFingerprint {
                    name: app.name,
                    state_flags: app.state_flags,
                    build_id: app.build_id,
                },
            );
        }
        Ok(Self { apps })
    }

    /// Apps whose build id or state changed between this snapshot and
    /// `current`, including apps added or removed in the meantime.
    pub fn compare(&self, console: u32, current: &Self) -> Vec<LibraryChangeWarning> {
        let mut appids: BTreeSet<u32> = self.apps.keys().copied().collect();
        appids.extend(current.apps.keys().copied());
        let mut warnings = Vec::new();
        for appid in appids {
            let old = self.apps.get(&appid);
            let new = current.apps.get(&appid);
            match (old, new) {
                (Some(old), Some(new))
                    if old.build_id == new.build_id && old.state_flags == new.state_flags =>
                {
                    continue
                }
                _ => {}
            }
            let name = new
                .or(old)
                .map(|app| app.name.clone())
                .unwrap_or_else(|| format!("appid {appid}"));
            warnings.push(LibraryChangeWarning {
                console,
                appid,
                name,
                old_build_id: old.map(|app| app.build_id),
                new_build_id: new.map(|app| app.build_id),
                old_state_flags: old.map(|app| app.state_flags),
                new_state_flags: new.map(|app| app.state_flags),
            });
        }
        warnings
    }
}

/// A warning produced while checking the library: either an app changed or
/// the library could not be read for a console that has it mounted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LibraryWarning {
    Changed(LibraryChangeWarning),
    Unreadable {
        console: u32,
        path: PathBuf,
        message: String,
    },
}

impl fmt::Display for LibraryWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Changed(warning) => write!(f, "{warning}"),
            Self::Unreadable {
                console,
                path,
                message,
            } => write!(
                f,
                "console {console}: cannot read Steam library '{}': {message}",
                path.display()
            ),
        }
    }
}

/// One library change observed while a console has the library mounted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryChangeWarning {
    pub console: u32,
    pub appid: u32,
    pub name: String,
    pub old_build_id: Option<u64>,
    pub new_build_id: Option<u64>,
    pub old_state_flags: Option<u64>,
    pub new_state_flags: Option<u64>,
}

impl fmt::Display for LibraryChangeWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "console {}: library app '{}' ({}) changed while mounted: build {} -> {}, StateFlags {} -> {}",
            self.console,
            self.name,
            self.appid,
            self.old_build_id
                .map(|v| v.to_string())
                .unwrap_or_else(|| "missing".to_string()),
            self.new_build_id
                .map(|v| v.to_string())
                .unwrap_or_else(|| "missing".to_string()),
            self.old_state_flags
                .map(|v| v.to_string())
                .unwrap_or_else(|| "missing".to_string()),
            self.new_state_flags
                .map(|v| v.to_string())
                .unwrap_or_else(|| "missing".to_string()),
        )
    }
}
