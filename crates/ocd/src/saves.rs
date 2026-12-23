//! Per-profile Steam Proton saves: listing and one-way copy from the PC's
//! `steamapps/compatdata/<appid>` into a profile's own prefix layer
//! `<data dir>/profiles/<id>/lib-upper/compatdata/<appid>`.
//!
//! The PC side is strictly read-only. Symlinks are copied as symlinks and
//! never followed, special files are skipped with warnings, and an import
//! fills a temporary sibling before an atomic rename. Existing profile data
//! is never overwritten without `replace`, and old data is moved aside to a
//! timestamped sibling, never deleted. New profiles get the image's
//! `.steamapps-v2` format marker durably before their library layer becomes
//! non-empty; a legacy non-empty `lib-upper` without that marker is refused
//! untouched.

use crate::registry::RegistryError;
use crate::test_overrides;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::CString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::io::{AsRawFd, FromRawFd};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const FICLONE: libc::c_ulong = 0x4004_9409;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SavesError {
    NotReady,
    Registry(RegistryError),
    InvalidGameId(String),
    PcSavesMissing { id: String },
    AlreadyPresent { profile: String, id: String },
    PrefixInUse { id: String },
    LegacyLayer { profile: String },
    InsufficientSpace { required: u64, available: u64 },
    InvalidPath(String),
    Io { context: String, message: String },
}

impl std::fmt::Display for SavesError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotReady => f.write_str("daemon has not rebuilt from running containers yet"),
            Self::Registry(err) => write!(f, "{err}"),
            Self::InvalidGameId(raw) => write!(f, "invalid Steam game id '{raw}'"),
            Self::PcSavesMissing { id } => {
                write!(f, "the PC has no Proton saves for steam:{id}")
            }
            Self::AlreadyPresent { profile, id } => write!(
                f,
                "profile '{profile}' already has data for steam:{id}; use --replace to move it aside"
            ),
            Self::PrefixInUse { id } => write!(
                f,
                "steam:{id} is running on the PC with that prefix; close it before importing"
            ),
            Self::LegacyLayer { profile } => write!(
                f,
                "profile '{profile}' has a non-empty lib-upper without the .steamapps-v2 marker (legacy layout); archive the old layer before importing"
            ),
            Self::InsufficientSpace {
                required,
                available,
            } => {
                if *required == 0 && *available == 0 {
                    f.write_str("not enough free space for saves: storage is full")
                } else {
                    write!(
                        f,
                        "not enough free space for saves: need {required} bytes, {available} available"
                    )
                }
            }
            Self::InvalidPath(detail) => write!(f, "unsafe saves path: {detail}"),
            Self::Io { context, message } => write!(f, "{context}: {message}"),
        }
    }
}

impl std::error::Error for SavesError {}

impl From<RegistryError> for SavesError {
    fn from(err: RegistryError) -> Self {
        Self::Registry(err)
    }
}

fn io_error(context: impl Into<String>, err: io::Error) -> SavesError {
    if matches!(err.raw_os_error(), Some(libc::ENOSPC | libc::EDQUOT)) {
        return SavesError::InsufficientSpace {
            required: 0,
            available: 0,
        };
    }
    SavesError::Io {
        context: context.into(),
        message: err.to_string(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedEntry {
    pub path: String,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportReport {
    pub profile: String,
    pub source: String,
    pub id: String,
    pub bytes: u64,
    pub files: u64,
    pub symlinks: u64,
    pub skipped: Vec<SkippedEntry>,
    pub replaced: bool,
    pub backup: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedGame {
    pub name: String,
    pub source: String,
    pub id: String,
    pub size: u64,
    pub in_profile: bool,
    pub pc_has_data: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavesListing {
    pub profile: String,
    pub games: Vec<SavedGame>,
}

pub fn parse_appid(raw: &str) -> Result<u32, SavesError> {
    if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(SavesError::InvalidGameId(raw.to_string()));
    }
    let value: u32 = raw
        .parse()
        .map_err(|_| SavesError::InvalidGameId(raw.to_string()))?;
    if value == 0 {
        return Err(SavesError::InvalidGameId(raw.to_string()));
    }
    Ok(value)
}

fn c_path(path: &Path) -> Result<CString, SavesError> {
    CString::new(path.as_os_str().as_bytes())
        .map_err(|_| SavesError::InvalidPath("path contains NUL".to_string()))
}

fn trim_trailing_slashes(mut bytes: &[u8]) -> &[u8] {
    while bytes.len() > 1 && bytes.last() == Some(&b'/') {
        bytes = &bytes[..bytes.len() - 1];
    }
    bytes
}

fn prefix_in_use(prefix: &Path) -> bool {
    #[cfg(target_os = "linux")]
    {
        let target = trim_trailing_slashes(prefix.as_os_str().as_bytes());
        let pfx = prefix.join("pfx");
        let pfx_target = trim_trailing_slashes(pfx.as_os_str().as_bytes());
        let Ok(proc_entries) = fs::read_dir("/proc") else {
            return false;
        };
        for entry in proc_entries.flatten() {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse::<u32>().ok())
            else {
                continue;
            };
            if pid == std::process::id() {
                continue;
            }
            let proc_dir = entry.path();
            if let Ok(data) = fs::read(proc_dir.join("environ")) {
                for var in data.split(|byte| *byte == 0) {
                    if let Some(value) = var.strip_prefix(b"STEAM_COMPAT_DATA_PATH=") {
                        let value = trim_trailing_slashes(value);
                        if value == target || value == pfx_target {
                            return true;
                        }
                    }
                    if let Some(value) = var.strip_prefix(b"WINEPREFIX=") {
                        let value = trim_trailing_slashes(value);
                        if value == target || value == pfx_target {
                            return true;
                        }
                    }
                }
            }
            if let Ok(cmdline) = fs::read(proc_dir.join("cmdline")) {
                for arg in cmdline.split(|byte| *byte == 0) {
                    let arg = trim_trailing_slashes(arg);
                    if arg == target || arg == pfx_target {
                        return true;
                    }
                }
            }
        }
    }
    let _ = prefix;
    false
}

fn resolve_source_prefix(library: &Path, appid: &str) -> Result<PathBuf, SavesError> {
    let compat = library.join("compatdata");
    let compat_meta = match fs::symlink_metadata(&compat) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(SavesError::PcSavesMissing {
                id: appid.to_string(),
            })
        }
        Err(err) => return Err(io_error("cannot inspect PC compatdata", err)),
    };
    if compat_meta.file_type().is_symlink() || !compat_meta.is_dir() {
        return Err(SavesError::InvalidPath(format!(
            "PC compatdata is not a real directory: '{}'",
            compat.display()
        )));
    }
    let prefix = compat.join(appid);
    let meta = match fs::symlink_metadata(&prefix) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(SavesError::PcSavesMissing {
                id: appid.to_string(),
            })
        }
        Err(err) => return Err(io_error("cannot inspect PC prefix", err)),
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(SavesError::InvalidPath(format!(
            "PC prefix is not a real directory: '{}'",
            prefix.display()
        )));
    }
    Ok(prefix)
}

fn inspect_existing_component(path: &Path) -> Result<Option<fs::Metadata>, SavesError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(SavesError::InvalidPath(format!(
                    "'{}' is not a real directory",
                    path.display()
                )));
            }
            Ok(Some(meta))
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(io_error(
            format!("cannot inspect '{}'", path.display()),
            err,
        )),
    }
}

fn sync_dir(path: &Path) -> Result<(), SavesError> {
    File::open(path)
        .and_then(|dir| dir.sync_all())
        .map_err(|err| io_error(format!("cannot sync directory '{}'", path.display()), err))
}

fn ensure_private_dir_strict(path: &Path) -> Result<(), SavesError> {
    let existed = inspect_existing_component(path)?.is_some();
    if !existed {
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700);
        builder
            .create(path)
            .map_err(|err| io_error(format!("cannot create '{}'", path.display()), err))?;
    }
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
        .map_err(|err| io_error(format!("cannot secure '{}'", path.display()), err))?;
    if !existed {
        if let Some(parent) = path.parent() {
            sync_dir(parent)?;
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MarkerState {
    Absent,
    Present,
}

fn marker_path(profile_dir: &Path) -> PathBuf {
    profile_dir.join(".steamapps-v2")
}

/// Validate the profile format marker without following symlinks. Returns
/// Present for an existing regular marker, Absent for a fresh profile (no
/// layer or an empty lib-upper), and refuses a symlink/non-regular marker or
/// a non-empty legacy lib-upper without the marker.
fn profile_marker_state(profile_dir: &Path, profile: &str) -> Result<MarkerState, SavesError> {
    let marker = marker_path(profile_dir);
    match fs::symlink_metadata(&marker) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(SavesError::InvalidPath(format!(
                    "profile marker '{}' is a symlink or not a regular file",
                    marker.display()
                )));
            }
            return Ok(MarkerState::Present);
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(io_error(
                format!("cannot inspect profile marker '{}'", marker.display()),
                err,
            ))
        }
    }
    let lib_upper = profile_dir.join("lib-upper");
    match fs::symlink_metadata(&lib_upper) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(SavesError::InvalidPath(format!(
                    "'{}' is not a real directory",
                    lib_upper.display()
                )));
            }
            let mut entries = fs::read_dir(&lib_upper)
                .map_err(|err| io_error(format!("cannot read '{}'", lib_upper.display()), err))?;
            match entries.next() {
                None => {}
                Some(Ok(_)) => {
                    return Err(SavesError::LegacyLayer {
                        profile: profile.to_string(),
                    })
                }
                Some(Err(err)) => {
                    return Err(io_error(
                        format!("cannot read '{}'", lib_upper.display()),
                        err,
                    ))
                }
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(io_error(
                format!("cannot inspect '{}'", lib_upper.display()),
                err,
            ))
        }
    }
    Ok(MarkerState::Absent)
}

fn ensure_profile_marker(profile_dir: &Path, profile: &str) -> Result<(), SavesError> {
    match profile_marker_state(profile_dir, profile)? {
        MarkerState::Present => return Ok(()),
        MarkerState::Absent => {}
    }
    let marker = marker_path(profile_dir);
    match OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&marker)
    {
        Ok(file) => {
            fs::set_permissions(&marker, fs::Permissions::from_mode(0o600))
                .map_err(|err| io_error(format!("cannot secure '{}'", marker.display()), err))?;
            file.sync_all()
                .map_err(|err| io_error(format!("cannot sync '{}'", marker.display()), err))?;
            sync_dir(profile_dir)?;
            if let Some(parent) = profile_dir.parent() {
                sync_dir(parent)?;
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            match profile_marker_state(profile_dir, profile)? {
                MarkerState::Present => Ok(()),
                MarkerState::Absent => Err(SavesError::Io {
                    context: format!("cannot create profile marker '{}'", marker.display()),
                    message: "marker vanished after create race".to_string(),
                }),
            }
        }
        Err(err) => Err(io_error(
            format!("cannot create profile marker '{}'", marker.display()),
            err,
        )),
    }
}

fn ensure_profile_layout(data_dir: &Path, profile: &str) -> Result<PathBuf, SavesError> {
    let profiles_dir = data_dir.join("profiles");
    let profile_dir = profiles_dir.join(profile);
    match fs::symlink_metadata(data_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(SavesError::InvalidPath(format!(
                    "'{}' is not a real directory",
                    data_dir.display()
                )));
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true);
            builder.mode(0o700);
            builder
                .create(data_dir)
                .map_err(|err| io_error(format!("cannot create '{}'", data_dir.display()), err))?;
        }
        Err(err) => {
            return Err(io_error(
                format!("cannot inspect '{}'", data_dir.display()),
                err,
            ))
        }
    }
    for path in [data_dir, profiles_dir.as_path(), profile_dir.as_path()] {
        ensure_private_dir_strict(path)?;
    }
    ensure_profile_marker(&profile_dir, profile)?;
    let lib_upper = profile_dir.join("lib-upper");
    let compatdata = lib_upper.join("compatdata");
    ensure_private_dir_strict(&lib_upper)?;
    ensure_private_dir_strict(&compatdata)?;
    Ok(compatdata)
}

fn tree_size_nofollow(root: &Path) -> Result<u64, SavesError> {
    let meta = fs::symlink_metadata(root)
        .map_err(|err| io_error(format!("cannot inspect '{}'", root.display()), err))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Ok(0);
    }
    fn walk(path: &Path, total: &mut u64) -> Result<(), SavesError> {
        let entries = fs::read_dir(path)
            .map_err(|err| io_error(format!("cannot read '{}'", path.display()), err))?;
        for entry in entries {
            let entry = entry.map_err(|err| io_error("cannot read directory entry", err))?;
            let entry_path = entry.path();
            let meta = fs::symlink_metadata(&entry_path).map_err(|err| {
                io_error(format!("cannot inspect '{}'", entry_path.display()), err)
            })?;
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                walk(&entry_path, total)?;
            } else if meta.is_file() {
                *total = total.saturating_add(meta.len());
            }
        }
        Ok(())
    }
    let mut total = 0;
    walk(root, &mut total)?;
    Ok(total)
}

fn measure_source_tree(root: &Path) -> Result<u64, SavesError> {
    let meta = fs::symlink_metadata(root)
        .map_err(|err| io_error(format!("cannot inspect '{}'", root.display()), err))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(SavesError::InvalidPath(format!(
            "source prefix is not a real directory: '{}'",
            root.display()
        )));
    }
    fn walk(path: &Path, total: &mut u64) -> Result<(), SavesError> {
        let entries = fs::read_dir(path)
            .map_err(|err| io_error(format!("cannot read '{}'", path.display()), err))?;
        for entry in entries {
            let entry = entry.map_err(|err| io_error("cannot read directory entry", err))?;
            let entry_path = entry.path();
            let meta = fs::symlink_metadata(&entry_path).map_err(|err| {
                io_error(format!("cannot inspect '{}'", entry_path.display()), err)
            })?;
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                walk(&entry_path, total)?;
            } else if meta.is_file() {
                *total = total.saturating_add(meta.len());
            }
        }
        Ok(())
    }
    let mut total = 0;
    walk(root, &mut total)?;
    Ok(total)
}

fn available_space(path: &Path) -> Result<u64, SavesError> {
    if let Some(value) = test_overrides::var("OCD_TEST_IMPORT_AVAILABLE_BYTES")
        .and_then(|value| value.parse::<u64>().ok())
    {
        return Ok(value);
    }
    let cpath = c_path(path)?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(cpath.as_ptr(), &mut stat) };
    if rc != 0 {
        return Err(io_error(
            format!("cannot check free space for '{}'", path.display()),
            io::Error::last_os_error(),
        ));
    }
    let block = if stat.f_frsize == 0 {
        stat.f_bsize as u64
    } else {
        stat.f_frsize as u64
    };
    Ok((stat.f_bavail as u64).saturating_mul(block))
}

fn swap_marker_path(compatdata: &Path, appid: &str) -> PathBuf {
    compatdata.join(format!(".oc-import-{appid}.swap"))
}

fn rename_exchange(first: &Path, second: &Path) -> io::Result<()> {
    let first_c = CString::new(first.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))?;
    let second_c = CString::new(second.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))?;
    let rc = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            first_c.as_ptr(),
            libc::AT_FDCWD,
            second_c.as_ptr(),
            2u32, // RENAME_EXCHANGE
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn exchange_unsupported(err: &io::Error) -> bool {
    matches!(
        err.raw_os_error(),
        Some(libc::ENOSYS | libc::EINVAL | libc::EOPNOTSUPP | libc::EXDEV)
    )
}

fn parse_marker_field<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines()
        .find_map(|line| line.strip_prefix(&format!("{key}=")))
}

fn recover_swap(compatdata: &Path, appid: &str) -> Result<(), SavesError> {
    let marker = swap_marker_path(compatdata, appid);
    let meta = match fs::symlink_metadata(&marker) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(io_error("cannot inspect import marker", err)),
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        fs::remove_file(&marker).map_err(|err| io_error("cannot remove invalid marker", err))?;
        return Ok(());
    }
    let text =
        fs::read_to_string(&marker).map_err(|err| io_error("cannot read import marker", err))?;
    let temp_name = parse_marker_field(&text, "temp");
    let backup_name = parse_marker_field(&text, "backup");
    let old_dev = parse_marker_field(&text, "dev").and_then(|value| value.parse::<u64>().ok());
    let old_ino = parse_marker_field(&text, "ino").and_then(|value| value.parse::<u64>().ok());
    let (Some(temp_name), Some(backup_name), Some(old_dev), Some(old_ino)) =
        (temp_name, backup_name, old_dev, old_ino)
    else {
        fs::remove_file(&marker).map_err(|err| io_error("cannot remove invalid marker", err))?;
        return Ok(());
    };
    if temp_name.contains('/') || backup_name.contains('/') || temp_name == "." || temp_name == ".."
    {
        fs::remove_file(&marker).map_err(|err| io_error("cannot remove invalid marker", err))?;
        return Ok(());
    }
    let temp = compatdata.join(temp_name);
    let backup = compatdata.join(backup_name);
    let final_path = compatdata.join(appid);
    let temp_meta = fs::symlink_metadata(&temp).ok();
    let final_exists = fs::symlink_metadata(&final_path).is_ok();
    let backup_exists = fs::symlink_metadata(&backup).is_ok();
    if let Some(temp_meta) = temp_meta {
        let temp_is_old = temp_meta.dev() == old_dev && temp_meta.ino() == old_ino;
        if temp_is_old {
            if final_exists {
                // RENAME_EXCHANGE installed the complete new prefix; the old
                // prefix lives at the temp name. Move it to the backup name
                // rather than deleting it.
                if !backup_exists {
                    fs::rename(&temp, &backup)
                        .map_err(|err| io_error("cannot recover moved old prefix", err))?;
                } else {
                    let alternate = unique_backup_path(compatdata, appid)?;
                    fs::rename(&temp, alternate)
                        .map_err(|err| io_error("cannot recover moved old prefix", err))?;
                }
            } else {
                // Exchange did not happen (or final vanished): keep old data
                // at its final name.
                fs::rename(&temp, &final_path)
                    .map_err(|err| io_error("cannot restore old prefix", err))?;
            }
        } else if !final_exists && backup_exists {
            // Fallback rename moved the old prefix to backup before failing;
            // restore it and discard the uninstalled temporary copy.
            fs::rename(&backup, &final_path)
                .map_err(|err| io_error("cannot restore old prefix", err))?;
            remove_entry_nofollow(&temp)?;
        } else if final_exists {
            // Interrupted before exchange: temp is a disposable new copy.
            remove_entry_nofollow(&temp)?;
        } else {
            remove_entry_nofollow(&temp)?;
        }
    } else if !final_exists && backup_exists {
        fs::rename(&backup, &final_path)
            .map_err(|err| io_error("cannot restore old prefix", err))?;
    }
    fs::remove_file(&marker).map_err(|err| io_error("cannot remove import marker", err))
}

fn cleanup_stale_temps(compatdata: &Path, appid: &str) -> Result<(), SavesError> {
    recover_swap(compatdata, appid)?;
    let prefix = format!(".oc-import-{appid}-");
    let entries = fs::read_dir(compatdata)
        .map_err(|err| io_error(format!("cannot read '{}'", compatdata.display()), err))?;
    for entry in entries {
        let entry = entry.map_err(|err| io_error("cannot read directory entry", err))?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if name.starts_with(&prefix) {
            remove_entry_nofollow(&entry.path())?;
        }
    }
    Ok(())
}

fn remove_entry_nofollow(path: &Path) -> Result<(), SavesError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(io_error(
                format!("cannot inspect '{}'", path.display()),
                err,
            ))
        }
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        fs::remove_file(path)
            .map_err(|err| io_error(format!("cannot remove '{}'", path.display()), err))?;
        return Ok(());
    }
    let mode = meta.mode() & 0o7777;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode | 0o700));
    let entries = fs::read_dir(path)
        .map_err(|err| io_error(format!("cannot read '{}'", path.display()), err))?;
    for entry in entries {
        let entry = entry.map_err(|err| io_error("cannot read directory entry", err))?;
        remove_entry_nofollow(&entry.path())?;
    }
    fs::remove_dir(path).map_err(|err| io_error(format!("cannot remove '{}'", path.display()), err))
}

fn create_temp_dir(compatdata: &Path, appid: &str) -> Result<PathBuf, SavesError> {
    for attempt in 0..100u32 {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = compatdata.join(format!(
            ".oc-import-{appid}-{}-{stamp}-{attempt}",
            std::process::id()
        ));
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700);
        match builder.create(&path) {
            Ok(()) => return Ok(path),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(io_error(
                    format!(
                        "cannot create temporary import directory '{}'",
                        path.display()
                    ),
                    err,
                ))
            }
        }
    }
    Err(SavesError::Io {
        context: "cannot create temporary import directory".to_string(),
        message: "no unique sibling name".to_string(),
    })
}

fn unique_backup_path(compatdata: &Path, appid: &str) -> Result<PathBuf, SavesError> {
    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    for attempt in 0..100u32 {
        let mut name = format!(
            "{appid}.old-{}-{}",
            duration.as_secs(),
            duration.subsec_nanos()
        );
        if attempt > 0 {
            name.push_str(&format!("-{attempt}"));
        }
        let path = compatdata.join(&name);
        match fs::symlink_metadata(&path) {
            Ok(_) => continue,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(path),
            Err(err) => {
                return Err(io_error(
                    format!("cannot inspect '{}'", path.display()),
                    err,
                ))
            }
        }
    }
    Err(SavesError::Io {
        context: "cannot choose backup sibling name".to_string(),
        message: "no unique backup name".to_string(),
    })
}

fn set_times_no_follow(path: &Path, meta: &fs::Metadata) -> Result<(), SavesError> {
    let times = [
        libc::timespec {
            tv_sec: meta.atime(),
            tv_nsec: meta.atime_nsec(),
        },
        libc::timespec {
            tv_sec: meta.mtime(),
            tv_nsec: meta.mtime_nsec(),
        },
    ];
    let rc = unsafe {
        libc::utimensat(
            libc::AT_FDCWD,
            c_path(path)?.as_ptr(),
            times.as_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if rc != 0 {
        return Err(io_error(
            format!("cannot preserve times on '{}'", path.display()),
            io::Error::last_os_error(),
        ));
    }
    Ok(())
}

fn open_source_file(path: &Path) -> Result<File, SavesError> {
    let cpath = c_path(path)?;
    let base = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    let fd = unsafe { libc::open(cpath.as_ptr(), base | libc::O_NOATIME) };
    if fd >= 0 {
        return Ok(unsafe { File::from_raw_fd(fd) });
    }
    let first = io::Error::last_os_error();
    if first.raw_os_error() == Some(libc::EPERM) {
        let fd = unsafe { libc::open(cpath.as_ptr(), base) };
        if fd >= 0 {
            return Ok(unsafe { File::from_raw_fd(fd) });
        }
        return Err(io_error(
            format!("cannot read '{}'", path.display()),
            io::Error::last_os_error(),
        ));
    }
    Err(io_error(format!("cannot read '{}'", path.display()), first))
}

fn copy_regular_file(
    source: &Path,
    dest: &Path,
    meta: &fs::Metadata,
    stats: &mut CopyStats,
) -> Result<(), SavesError> {
    let mut source_file = open_source_file(source)?;
    let mut dest_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(dest)
        .map_err(|err| io_error(format!("cannot create '{}'", dest.display()), err))?;
    let mut cloned = false;
    #[cfg(target_os = "linux")]
    if meta.len() > 0 {
        let rc = unsafe {
            libc::ioctl(
                dest_file.as_raw_fd(),
                FICLONE as libc::c_ulong,
                source_file.as_raw_fd(),
            )
        };
        if rc == 0 {
            cloned = true;
        }
    }
    if !cloned {
        io::copy(&mut source_file, &mut dest_file)
            .map_err(|err| io_error(format!("cannot copy '{}'", source.display()), err))?;
    }
    dest_file
        .flush()
        .map_err(|err| io_error(format!("cannot flush '{}'", dest.display()), err))?;
    drop(dest_file);
    fs::set_permissions(dest, fs::Permissions::from_mode(meta.mode() & 0o7777))
        .map_err(|err| io_error(format!("cannot preserve mode on '{}'", dest.display()), err))?;
    set_times_no_follow(dest, meta)?;
    stats.bytes = stats.bytes.saturating_add(meta.len());
    stats.files += 1;
    Ok(())
}

struct CopyStats {
    bytes: u64,
    files: u64,
    symlinks: u64,
    skipped: Vec<SkippedEntry>,
    entries: usize,
}

struct CopyLimits {
    fail_after_entries: Option<usize>,
    required: u64,
    available: u64,
}

fn special_kind(meta: &fs::Metadata) -> &'static str {
    let ft = meta.file_type();
    if ft.is_fifo() {
        "fifo"
    } else if ft.is_socket() {
        "socket"
    } else if ft.is_block_device() || ft.is_char_device() {
        "device"
    } else {
        "unknown"
    }
}

#[cfg(debug_assertions)]
fn debug_pause(stage: &str) -> Result<(), SavesError> {
    use std::sync::atomic::{AtomicBool, Ordering};
    static PAUSED: AtomicBool = AtomicBool::new(false);
    let configured =
        test_overrides::var("OCD_TEST_IMPORT_PAUSE_STAGE").unwrap_or_else(|| "copy".to_string());
    if configured != stage {
        return Ok(());
    }
    let Some(marker) = test_overrides::path("OCD_TEST_IMPORT_PAUSE_MARKER") else {
        return Ok(());
    };
    if PAUSED.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    fs::write(&marker, b"paused\n")
        .map_err(|err| io_error("cannot write test pause marker", err))?;
    let release = marker.with_extension("release");
    while !release.exists() {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let _ = fs::remove_file(&marker);
    let _ = fs::remove_file(&release);
    Ok(())
}

#[cfg(not(debug_assertions))]
fn debug_pause(_stage: &str) -> Result<(), SavesError> {
    Ok(())
}

fn debug_fail_after_entries(stats: &CopyStats, limits: &CopyLimits) -> Result<(), SavesError> {
    if let Some(limit) = limits.fail_after_entries {
        if stats.entries >= limit {
            return Err(SavesError::InsufficientSpace {
                required: limits.required,
                available: limits.available,
            });
        }
    }
    Ok(())
}

fn copy_dir_contents(
    source_root: &Path,
    source_dir: &Path,
    dest_dir: &Path,
    stats: &mut CopyStats,
    limits: &CopyLimits,
    depth: usize,
) -> Result<(), SavesError> {
    if depth > 256 {
        return Err(SavesError::InvalidPath(
            "source prefix directory tree is too deep".to_string(),
        ));
    }
    let entries = fs::read_dir(source_dir)
        .map_err(|err| io_error(format!("cannot read '{}'", source_dir.display()), err))?;
    let mut entries: Vec<_> = entries
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| io_error(format!("cannot read '{}'", source_dir.display()), err))?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        stats.entries += 1;
        let source = entry.path();
        let dest = dest_dir.join(entry.file_name());
        let meta = fs::symlink_metadata(&source)
            .map_err(|err| io_error(format!("cannot inspect '{}'", source.display()), err))?;
        if meta.file_type().is_symlink() {
            let target = fs::read_link(&source)
                .map_err(|err| io_error(format!("cannot read link '{}'", source.display()), err))?;
            std::os::unix::fs::symlink(&target, &dest)
                .map_err(|err| io_error(format!("cannot create link '{}'", dest.display()), err))?;
            set_times_no_follow(&dest, &meta)?;
            stats.symlinks += 1;
        } else if meta.is_dir() {
            let mut builder = fs::DirBuilder::new();
            builder.mode(0o700);
            builder.create(&dest).map_err(|err| {
                io_error(format!("cannot create directory '{}'", dest.display()), err)
            })?;
            copy_dir_contents(source_root, &source, &dest, stats, limits, depth + 1)?;
            fs::set_permissions(&dest, fs::Permissions::from_mode(meta.mode() & 0o7777)).map_err(
                |err| io_error(format!("cannot preserve mode on '{}'", dest.display()), err),
            )?;
            set_times_no_follow(&dest, &meta)?;
        } else if meta.is_file() {
            copy_regular_file(&source, &dest, &meta, stats)?;
        } else {
            let rel = source
                .strip_prefix(source_root)
                .unwrap_or(&source)
                .to_string_lossy()
                .into_owned();
            stats.skipped.push(SkippedEntry {
                path: rel,
                kind: special_kind(&meta).to_string(),
            });
        }
        debug_fail_after_entries(stats, limits)?;
        debug_pause("copy")?;
    }
    Ok(())
}

pub fn import_saves_prefix(
    data_dir: &Path,
    library: &Path,
    profile: &str,
    appid: u32,
    replace: bool,
) -> Result<ImportReport, SavesError> {
    let appid_text = appid.to_string();
    let source = resolve_source_prefix(library, &appid_text)?;
    if prefix_in_use(&source) {
        return Err(SavesError::PrefixInUse { id: appid_text });
    }
    let required = measure_source_tree(&source)?;

    // Validate existing destination components and the format marker before
    // creating or cleaning anything; a symlink anywhere in the destination
    // chain is refused, and a legacy layer is never blessed with a marker.
    let profiles_dir = data_dir.join("profiles");
    let profile_dir = profiles_dir.join(profile);
    let lib_upper = profile_dir.join("lib-upper");
    let compatdata = lib_upper.join("compatdata");
    let mut compatdata_existed = false;
    for path in [
        data_dir,
        profiles_dir.as_path(),
        profile_dir.as_path(),
        lib_upper.as_path(),
        compatdata.as_path(),
    ] {
        let existed = inspect_existing_component(path)?.is_some();
        if path == compatdata.as_path() {
            compatdata_existed = existed;
        }
    }
    let _ = profile_marker_state(&profile_dir, profile)?;
    let final_path = compatdata.join(&appid_text);
    // Recover/clean stale temporary siblings from an interrupted copy before
    // deciding whether existing profile data must be refused.
    if compatdata_existed {
        cleanup_stale_temps(&compatdata, &appid_text)?;
    }
    let old_exists = match fs::symlink_metadata(&final_path) {
        Ok(_) => true,
        Err(err) if err.kind() == io::ErrorKind::NotFound => false,
        Err(err) => {
            return Err(io_error(
                format!("cannot inspect '{}'", final_path.display()),
                err,
            ))
        }
    };
    if old_exists && !replace {
        return Err(SavesError::AlreadyPresent {
            profile: profile.to_string(),
            id: appid_text,
        });
    }

    let probe_dir = if compatdata_existed {
        compatdata.clone()
    } else {
        let mut probe = compatdata.clone();
        while !probe.exists() {
            let Some(parent) = probe.parent() else {
                break;
            };
            if parent == probe {
                break;
            }
            probe = parent.to_path_buf();
        }
        probe
    };
    let available = available_space(&probe_dir)?;
    if available < required {
        return Err(SavesError::InsufficientSpace {
            required,
            available,
        });
    }
    // Marker creation happens inside ensure_profile_layout before lib-upper
    // becomes non-empty.
    let compatdata = ensure_profile_layout(data_dir, profile)?;

    let fail_after_entries = test_overrides::var("OCD_TEST_IMPORT_FAIL_AFTER_ENTRIES")
        .and_then(|value| value.parse::<usize>().ok());
    let limits = CopyLimits {
        fail_after_entries,
        required,
        available,
    };
    let temp = create_temp_dir(&compatdata, &appid_text)?;
    if fail_after_entries == Some(0) {
        return Err(SavesError::InsufficientSpace {
            required,
            available,
        });
    }
    let mut stats = CopyStats {
        bytes: 0,
        files: 0,
        symlinks: 0,
        skipped: Vec::new(),
        entries: 0,
    };
    let source_meta = fs::symlink_metadata(&source)
        .map_err(|err| io_error(format!("cannot inspect '{}'", source.display()), err))?;
    copy_dir_contents(&source, &source, &temp, &mut stats, &limits, 0)?;
    fs::set_permissions(
        &temp,
        fs::Permissions::from_mode(source_meta.mode() & 0o7777),
    )
    .map_err(|err| io_error(format!("cannot preserve mode on '{}'", temp.display()), err))?;
    set_times_no_follow(&temp, &source_meta)?;
    debug_pause("after-copy")?;

    let mut replaced = false;
    let mut backup = None;
    let old_exists_now = match fs::symlink_metadata(&final_path) {
        Ok(_) => true,
        Err(err) if err.kind() == io::ErrorKind::NotFound => false,
        Err(err) => {
            return Err(io_error(
                format!("cannot inspect '{}'", final_path.display()),
                err,
            ))
        }
    };
    if old_exists_now {
        if !replace {
            return Err(SavesError::AlreadyPresent {
                profile: profile.to_string(),
                id: appid_text,
            });
        }
        let backup_path = unique_backup_path(&compatdata, &appid_text)?;
        let backup_name = backup_path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let old_meta = fs::symlink_metadata(&final_path).map_err(|err| {
            io_error(
                format!("cannot inspect existing prefix '{}'", final_path.display()),
                err,
            )
        })?;
        let temp_name = temp
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let marker = swap_marker_path(&compatdata, &appid_text);
        let marker_text = format!(
            "temp={temp_name}\nbackup={backup_name}\ndev={}\nino={}\n",
            old_meta.dev(),
            old_meta.ino()
        );
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&marker)
            .and_then(|mut file| file.write_all(marker_text.as_bytes()))
            .map_err(|err| {
                io_error(
                    format!("cannot write import marker '{}'", marker.display()),
                    err,
                )
            })?;
        match rename_exchange(&temp, &final_path) {
            Ok(()) => {
                // final now holds the new complete prefix; temp holds the old
                // prefix. Move it to the timestamped backup name unchanged.
                debug_pause("after-exchange")?;
                match fs::rename(&temp, &backup_path) {
                    Ok(()) => {
                        let _ = fs::remove_file(&marker);
                        replaced = true;
                        backup = Some(backup_name);
                    }
                    Err(err) => {
                        if rename_exchange(&temp, &final_path).is_err() {
                            // Leave the marker so the next import preserves the
                            // old prefix at its backup name.
                        } else {
                            let _ = fs::remove_file(&marker);
                        }
                        return Err(io_error(
                            format!("cannot move old prefix to '{}'", backup_path.display()),
                            err,
                        ));
                    }
                }
            }
            Err(err) if exchange_unsupported(&err) => {
                // Fallback: move old aside, then install new; marker recovery
                // restores old if interrupted between the two renames.
                if let Err(rename_err) = fs::rename(&final_path, &backup_path) {
                    let _ = fs::remove_file(&marker);
                    return Err(io_error(
                        format!(
                            "cannot move existing prefix '{}' aside",
                            final_path.display()
                        ),
                        rename_err,
                    ));
                }
                match fs::rename(&temp, &final_path) {
                    Ok(()) => {
                        let _ = fs::remove_file(&marker);
                        replaced = true;
                        backup = Some(backup_name);
                    }
                    Err(rename_err) => {
                        if fs::rename(&backup_path, &final_path).is_ok() {
                            let _ = fs::remove_file(&marker);
                        }
                        return Err(io_error(
                            format!("cannot install imported prefix '{}'", final_path.display()),
                            rename_err,
                        ));
                    }
                }
            }
            Err(err) => {
                let _ = fs::remove_file(&marker);
                return Err(io_error(
                    format!(
                        "cannot exchange temporary prefix into '{}'",
                        final_path.display()
                    ),
                    err,
                ));
            }
        }
    } else {
        fs::rename(&temp, &final_path).map_err(|err| {
            io_error(
                format!("cannot install imported prefix '{}'", final_path.display()),
                err,
            )
        })?;
    }

    Ok(ImportReport {
        profile: profile.to_string(),
        source: "steam".to_string(),
        id: appid_text,
        bytes: stats.bytes,
        files: stats.files,
        symlinks: stats.symlinks,
        skipped: stats.skipped,
        replaced,
        backup,
    })
}

pub fn list_profile_saves(
    data_dir: &Path,
    library: &Path,
    profile: &str,
) -> Result<SavesListing, SavesError> {
    let installed: BTreeMap<u32, String> = oc_steam::scan(library)
        .map(|listing| {
            listing
                .games
                .into_iter()
                .map(|game| (game.appid, game.name))
                .collect()
        })
        .unwrap_or_default();
    let mut profile_appids: BTreeSet<u32> = BTreeSet::new();
    let mut profile_sizes: BTreeMap<u32, u64> = BTreeMap::new();
    let profiles_dir = data_dir.join("profiles");
    let profile_dir = profiles_dir.join(profile);
    let lib_upper = profile_dir.join("lib-upper");
    let compatdata = lib_upper.join("compatdata");
    let mut profile_exists = true;
    for path in [data_dir, profiles_dir.as_path(), profile_dir.as_path()] {
        match inspect_existing_component(path) {
            Ok(Some(_)) => {}
            Ok(None) => {
                profile_exists = false;
                break;
            }
            Err(err) => return Err(err),
        }
    }
    if profile_exists {
        // Read-only marker/legacy validation: a legacy layer or a
        // symlink/non-regular marker must not be reported as usable data.
        let _ = profile_marker_state(&profile_dir, profile)?;
        let lib_upper_exists = inspect_existing_component(&lib_upper)?.is_some();
        if lib_upper_exists {
            let compat_exists = inspect_existing_component(&compatdata)?.is_some();
            if compat_exists {
                let entries = fs::read_dir(&compatdata).map_err(|err| {
                    io_error(format!("cannot read '{}'", compatdata.display()), err)
                })?;
                for entry in entries {
                    let entry =
                        entry.map_err(|err| io_error("cannot read directory entry", err))?;
                    let name = entry.file_name();
                    let Some(name) = name.to_str() else {
                        continue;
                    };
                    let Ok(appid) = parse_appid(name) else {
                        continue;
                    };
                    if appid.to_string() != name {
                        continue;
                    }
                    let path = entry.path();
                    let meta = fs::symlink_metadata(&path).map_err(|err| {
                        io_error(format!("cannot inspect '{}'", path.display()), err)
                    })?;
                    if meta.file_type().is_symlink() || !meta.is_dir() {
                        continue;
                    }
                    profile_appids.insert(appid);
                    profile_sizes.insert(appid, tree_size_nofollow(&path)?);
                }
            }
        }
    }
    let mut keys: BTreeSet<u32> = installed.keys().copied().collect();
    keys.extend(profile_appids.iter().copied());
    let mut games = Vec::new();
    for appid in keys {
        let id = appid.to_string();
        let in_profile = profile_appids.contains(&appid);
        let pc_has_data = resolve_source_prefix(library, &id).is_ok();
        let name = installed
            .get(&appid)
            .cloned()
            .unwrap_or_else(|| format!("Steam app {appid}"));
        games.push(SavedGame {
            name,
            source: "steam".to_string(),
            id,
            size: profile_sizes.get(&appid).copied().unwrap_or(0),
            in_profile,
            pc_has_data,
        });
    }
    Ok(SavesListing {
        profile: profile.to_string(),
        games,
    })
}
