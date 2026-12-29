//! Read-only reader for installed Steam games and tools.
//!
//! The crate parses `steamapps/libraryfolders.vdf` and
//! `steamapps/appmanifest_*.acf` and returns games, tools and warnings. It
//! never creates, writes, locks or otherwise modifies anything in a Steam
//! library; all filesystem access is reading metadata and file contents.
//!
//! # Inputs
//!
//! [`scan`] accepts either a Steam root (a directory containing `steamapps/`,
//! for example `~/.local/share/Steam`) or a single library directory directly
//! (the directory containing `libraryfolders.vdf`, `appmanifest_*.acf` and
//! `common/`). A Steam root reads `steamapps/libraryfolders.vdf` and follows
//! every entry with an absolute `path`; an entry whose `path` is not absolute
//! is reported as a warning and skipped, so the result never depends on the
//! current directory. A listed folder that is absent is reported as a warning
//! and the other folders are still scanned. A single library directory is
//! scanned directly and its `libraryfolders.vdf` paths are not followed,
//! because inside a slot those host paths do not exist (for example the
//! library mounted at `/library`).
//!
//! # What "installed" means
//!
//! Every valid `appmanifest_*.acf` is returned, whether or not Steam currently
//! considers it fully installed; [`InstalledApp::fully_installed`] is true
//! exactly when `StateFlags` bit 4 (`0x4`, [`STATE_FULLY_INSTALLED`]) is set.
//! An update-pending manifest with bit 2 ([`STATE_UPDATE_REQUIRED`]) as well as
//! bit 4 (for example `StateFlags` 6) stays fully installed; the raw
//! [`InstalledApp::state_flags`] lets a caller distinguish updating, paused,
//! validating or downloading states. A manifest lacking bit 4 is still listed
//! so callers can show it as incomplete or updating instead of making it
//! vanish mid-update.
//!
//! # Tools versus games
//!
//! Steam manifests carry no type field. A manifest is classified as a tool
//! when its appid is a known Steam tool appid (`228980` Steamworks Common
//! Redistributables, and the known Proton and Steam Linux Runtime appids), or
//! when its name belongs to the Proton or Steam Linux Runtime family and its
//! install directory contains `toolmanifest.vdf`. The tool directory is the
//! validated `installdir` under `<library>/common/`.
//!
//! Limits (from the phase-1 spike evidence): a future tool with a new name
//! family and an unknown appid is reported as a game; a game whose name
//! matches a Proton/Runtime family and that ships `toolmanifest.vdf` is
//! reported as a tool; and Steamworks Common Redistributables is recognised
//! only by appid `228980`. This mirrors `spikes/06-library-owner/tool-dirs.sh`.
//!
//! # Warnings and errors
//!
//! A corrupt manifest, a corrupt or missing `libraryfolders.vdf`, an
//! unreadable manifest and an absent listed library folder each become a
//! [`Warning`] naming the path; they never hide the other games. Scanning a
//! path that does not exist, is not a directory, or (for a single library
//! directory) cannot be read returns a [`ScanError`]. A malformed manifest
//! `installdir` (empty, `.`, `..`, or containing `/`, `\` or NUL) is rejected
//! with a warning.
//!
//! Steam can rewrite manifests while a scan runs, so a manifest that fails to
//! read or parse is retried once after a short delay; all failed manifests
//! share that single delay, keeping the added delay small and bounded even
//! with many corrupt manifests. A manifest that disappears between listing
//! and reading (uninstalled) is silently skipped. Only a failure that persists
//! after the retry becomes a warning. An error on one directory entry becomes a
//! warning naming the library and does not drop the other manifests; failure
//! to open a library directory keeps its previous behaviour (a warning for a
//! Steam root, a [`ScanError`] for a single library directory).
//!
//! One appid found in several libraries is returned once. A fully installed
//! copy wins over an incomplete one; otherwise the first library scanned is
//! kept (the Steam root's `steamapps/` first, then listed folders in file
//! order, with manifest files sorted by file name). Games and tools are
//! ordered case-insensitively by name, then by appid.

pub mod binary_vdf;
pub mod shortcuts;
pub mod vdf;

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

pub use binary_vdf::{
    parse_binary, BinaryParseError, MAX_BINARY_ENTRIES, MAX_BINARY_NESTING_DEPTH,
    MAX_BINARY_STRING_BYTES, MAX_BINARY_VDF_BYTES,
};
pub use shortcuts::{scan_shortcuts, shortcut_watch_paths, Shortcut, MAX_STEAM_CONFIG_BYTES};
pub use vdf::{parse as parse_vdf, Block, ParseError, Value, MAX_NESTING_DEPTH};

/// `StateFlags` bit 2: Steam wants to update the app.
pub const STATE_UPDATE_REQUIRED: u64 = 0x2;
/// `StateFlags` bit 4: the app is fully installed.
pub const STATE_FULLY_INSTALLED: u64 = 0x4;

/// Known Steam tool appids: Steamworks Common Redistributables, Steam Linux
/// Runtime (scout, soldier, sniper, 4.0) and Proton (Experimental, 9, 10, 11).
const KNOWN_TOOL_APPIDS: &[u32] = &[
    228_980, 1_070_560, 1_391_110, 1_493_710, 1_628_350, 2_805_730, 3_658_110, 4_183_110, 4_628_710,
];

/// Delay before the single retry pass over failed manifests.
const MANIFEST_RETRY_DELAY: Duration = Duration::from_millis(50);

/// One valid app manifest, either a game or a Steam tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledApp {
    pub appid: u32,
    pub name: String,
    pub installdir: String,
    pub build_id: u64,
    pub size_on_disk: u64,
    pub fully_installed: bool,
    pub state_flags: u64,
    /// The `steamapps` directory containing this manifest.
    pub library: PathBuf,
}

impl InstalledApp {
    /// `<library>/common/<installdir>`: the app's install directory.
    pub fn install_dir(&self) -> PathBuf {
        self.library.join("common").join(&self.installdir)
    }
}

/// A non-fatal problem found while scanning: the affected path and a reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Warning {
    pub path: PathBuf,
    pub message: String,
}

impl fmt::Display for Warning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path.display(), self.message)
    }
}

/// Result of a scan: games and tools ordered by name then appid, plus warnings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listing {
    pub games: Vec<InstalledApp>,
    pub tools: Vec<InstalledApp>,
    pub warnings: Vec<Warning>,
}

/// Fatal error: the path passed to [`scan`] cannot be scanned at all.
#[derive(Debug)]
pub enum ScanError {
    Io { path: PathBuf, source: io::Error },
    NotDirectory(PathBuf),
}

impl fmt::Display for ScanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ScanError::Io { path, source } => write!(f, "{}: {}", path.display(), source),
            ScanError::NotDirectory(path) => write!(f, "{}: not a directory", path.display()),
        }
    }
}

impl std::error::Error for ScanError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ScanError::Io { source, .. } => Some(source),
            ScanError::NotDirectory(_) => None,
        }
    }
}

/// Reads the Steam root or single library directory at `path`.
pub fn scan(path: impl AsRef<Path>) -> Result<Listing, ScanError> {
    let path = path.as_ref();
    let metadata = fs::metadata(path).map_err(|source| ScanError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if !metadata.is_dir() {
        return Err(ScanError::NotDirectory(path.to_path_buf()));
    }

    let mut warnings = Vec::new();
    let mut library_dirs = Vec::new();
    let mut seen_libraries = HashSet::new();
    let steamapps = path.join("steamapps");
    let is_steam_root = steamapps.is_dir();

    if is_steam_root {
        add_library_dir(&steamapps, &mut library_dirs, &mut seen_libraries);
        collect_library_folders(
            &steamapps,
            &mut library_dirs,
            &mut seen_libraries,
            &mut warnings,
        );
    } else {
        add_library_dir(path, &mut library_dirs, &mut seen_libraries);
    }

    let mut manifest_jobs = Vec::new();
    for library in library_dirs {
        let manifests = match list_manifests(&library, &mut warnings) {
            Ok(manifests) => manifests,
            Err(source) => {
                if is_steam_root {
                    warnings.push(Warning {
                        path: library,
                        message: format!("cannot read library directory: {source}"),
                    });
                    continue;
                }
                return Err(ScanError::Io {
                    path: library,
                    source,
                });
            }
        };
        for manifest_path in manifests {
            manifest_jobs.push((manifest_path, library.clone()));
        }
    }

    let mut apps = Vec::new();
    let mut app_indices = HashMap::new();
    let mut retry = Vec::new();
    for (manifest_path, library) in manifest_jobs {
        match read_manifest(&manifest_path, &library) {
            ManifestRead::App(app) => record_app(app, &mut apps, &mut app_indices),
            ManifestRead::Gone => {}
            ManifestRead::Failed(_) => retry.push((manifest_path, library)),
        }
    }

    if !retry.is_empty() {
        thread::sleep(MANIFEST_RETRY_DELAY);
        for (manifest_path, library) in retry {
            match read_manifest(&manifest_path, &library) {
                ManifestRead::App(app) => record_app(app, &mut apps, &mut app_indices),
                ManifestRead::Gone => {}
                ManifestRead::Failed(message) => warnings.push(Warning {
                    path: manifest_path,
                    message,
                }),
            }
        }
    }

    let mut games = Vec::new();
    let mut tools = Vec::new();
    for app in apps {
        if is_tool(&app) {
            tools.push(app);
        } else {
            games.push(app);
        }
    }

    sort_apps(&mut games);
    sort_apps(&mut tools);
    Ok(Listing {
        games,
        tools,
        warnings,
    })
}

fn record_app(app: InstalledApp, apps: &mut Vec<InstalledApp>, indices: &mut HashMap<u32, usize>) {
    if let Some(&index) = indices.get(&app.appid) {
        if !apps[index].fully_installed && app.fully_installed {
            apps[index] = app;
        }
    } else {
        indices.insert(app.appid, apps.len());
        apps.push(app);
    }
}

fn add_library_dir(dir: &Path, dirs: &mut Vec<PathBuf>, seen: &mut HashSet<PathBuf>) {
    let key = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    if seen.insert(key) {
        dirs.push(dir.to_path_buf());
    }
}

fn collect_library_folders(
    steamapps: &Path,
    library_dirs: &mut Vec<PathBuf>,
    seen_libraries: &mut HashSet<PathBuf>,
    warnings: &mut Vec<Warning>,
) {
    let path = steamapps.join("libraryfolders.vdf");
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            warnings.push(Warning {
                path,
                message: "libraryfolders.vdf not found; only the Steam root library is scanned"
                    .into(),
            });
            return;
        }
        Err(err) => {
            warnings.push(Warning {
                path,
                message: format!("cannot read libraryfolders.vdf: {err}"),
            });
            return;
        }
    };
    let doc = match vdf::parse(&text) {
        Ok(doc) => doc,
        Err(err) => {
            warnings.push(Warning {
                path,
                message: format!("invalid VDF: {err}"),
            });
            return;
        }
    };
    let Some(folders) = doc.get_block("libraryfolders") else {
        warnings.push(Warning {
            path,
            message: "missing libraryfolders block".into(),
        });
        return;
    };

    for (key, value) in folders.entries() {
        let folder_path = match value {
            Value::Block(block) => match block.get_str("path") {
                Some(path) if !path.is_empty() => path,
                _ => {
                    warnings.push(Warning {
                        path: path.clone(),
                        message: format!("library entry '{key}' has no path"),
                    });
                    continue;
                }
            },
            _ => {
                warnings.push(Warning {
                    path: path.clone(),
                    message: format!("library entry '{key}' is not a block"),
                });
                continue;
            }
        };
        let root = PathBuf::from(folder_path);
        if !root.is_absolute() {
            warnings.push(Warning {
                path: path.clone(),
                message: format!(
                    "library entry '{key}' path '{folder_path}' is not absolute; skipped"
                ),
            });
            continue;
        }
        let lib_steamapps = root.join("steamapps");
        if !lib_steamapps.is_dir() {
            warnings.push(Warning {
                path: root,
                message: "library folder not found or has no steamapps directory".into(),
            });
            continue;
        }
        add_library_dir(&lib_steamapps, library_dirs, seen_libraries);
    }
}

fn list_manifests(library: &Path, warnings: &mut Vec<Warning>) -> io::Result<Vec<PathBuf>> {
    let entries = fs::read_dir(library)?;
    let mut manifests = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => {
                warnings.push(Warning {
                    path: library.to_path_buf(),
                    message: format!("cannot read library directory entry: {err}"),
                });
                continue;
            }
        };
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        if name.starts_with("appmanifest_") && name.ends_with(".acf") && entry.path().is_file() {
            manifests.push(entry.path());
        }
    }
    manifests.sort();
    Ok(manifests)
}

enum ManifestRead {
    App(InstalledApp),
    Gone,
    Failed(String),
}

fn read_manifest(manifest_path: &Path, library: &Path) -> ManifestRead {
    let text = match fs::read_to_string(manifest_path) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return ManifestRead::Gone,
        Err(err) => return ManifestRead::Failed(format!("cannot read manifest: {err}")),
    };
    let doc = match vdf::parse(&text) {
        Ok(doc) => doc,
        Err(err) => return ManifestRead::Failed(format!("invalid VDF: {err}")),
    };
    let Some(state) = doc.get_block("AppState") else {
        return ManifestRead::Failed("missing AppState block".into());
    };
    match parse_manifest_fields(state, library) {
        Ok(app) => ManifestRead::App(app),
        Err(message) => ManifestRead::Failed(message),
    }
}

fn parse_manifest_fields(state: &Block, library: &Path) -> Result<InstalledApp, String> {
    let required = |key: &str| -> Result<&str, String> {
        state
            .get_str(key)
            .ok_or_else(|| format!("missing string field '{key}'"))
    };

    let appid_text = required("appid")?;
    let appid = appid_text
        .parse::<u32>()
        .map_err(|_| format!("invalid appid '{appid_text}'"))?;
    let name = required("name")?;
    if name.trim().is_empty() {
        return Err("empty name".into());
    }
    let installdir = required("installdir")?;
    validate_installdir(installdir)?;
    let build_id_text = required("buildid")?;
    let build_id = build_id_text
        .parse::<u64>()
        .map_err(|_| format!("invalid buildid '{build_id_text}'"))?;
    let size_text = required("SizeOnDisk")?;
    let size_on_disk = size_text
        .parse::<u64>()
        .map_err(|_| format!("invalid SizeOnDisk '{size_text}'"))?;
    let flags_text = required("StateFlags")?;
    let state_flags = flags_text
        .parse::<u64>()
        .map_err(|_| format!("invalid StateFlags '{flags_text}'"))?;

    Ok(InstalledApp {
        appid,
        name: name.to_owned(),
        installdir: installdir.to_owned(),
        build_id,
        size_on_disk,
        fully_installed: state_flags & STATE_FULLY_INSTALLED != 0,
        state_flags,
        library: library.to_path_buf(),
    })
}

fn validate_installdir(installdir: &str) -> Result<(), String> {
    if installdir.is_empty() {
        return Err("invalid installdir: empty".into());
    }
    if installdir == "." || installdir == ".." {
        return Err(format!(
            "invalid installdir '{installdir}': not a normal path component"
        ));
    }
    if installdir.contains('/') || installdir.contains('\\') {
        return Err(format!(
            "invalid installdir '{installdir}': must not contain path separators"
        ));
    }
    if installdir.contains('\0') {
        return Err(format!("invalid installdir '{installdir}': contains NUL"));
    }
    Ok(())
}

fn is_tool(app: &InstalledApp) -> bool {
    if KNOWN_TOOL_APPIDS.contains(&app.appid) {
        return true;
    }
    is_tool_name_family(&app.name) && app.install_dir().join("toolmanifest.vdf").is_file()
}

fn is_tool_name_family(name: &str) -> bool {
    if let Some(rest) = name.strip_prefix("Steam Linux Runtime") {
        return rest.is_empty() || starts_with_space_digit(rest);
    }
    if let Some(rest) = name.strip_prefix("Proton") {
        return rest == " Experimental"
            || rest == " - Experimental"
            || starts_with_space_digit(rest);
    }
    false
}

fn starts_with_space_digit(rest: &str) -> bool {
    rest.starts_with(' ') && rest[1..].chars().next().is_some_and(|c| c.is_ascii_digit())
}

fn sort_apps(apps: &mut [InstalledApp]) {
    apps.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.appid.cmp(&b.appid))
    });
}
