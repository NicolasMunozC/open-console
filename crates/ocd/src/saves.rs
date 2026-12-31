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
//! non-empty; a legacy non-empty `lib-upper` (or non-empty old `<id>/compatdata`
//! or `<id>/shadercache`) without that marker is refused untouched.
//!
//! Replace uses a durable swap protocol: the copied tree is synced before it
//! can replace the old prefix, the swap marker is written and synced before
//! the exchange, and every rename is followed by a directory sync. The marker
//! records the old prefix inode and the staged new copy inode; inode numbers
//! survive a reboot while `st_dev` does not (for example btrfs anonymous
//! devices), so recovery never compares device numbers and deletes a temp only
//! with positive proof that it is the recorded new copy while the final entry
//! is the recorded old one (and the new inode differs from the old one).
//! Previous-format markers without the new inode, and every other combination,
//! preserve temp as `<appid>.old-*` instead of deleting it. Temps are created
//! with a `-new-` name and only complete copies are renamed to a `-ready-`
//! name before any exchange, so a leftover `-new-` sibling is proven to be an
//! unfinished copy. Any ambiguous sibling (ready, legacy or other
//! `.oc-import-<appid>-*`) is preserved as `<appid>.old-*` when the marker is
//! missing, empty, truncated or invalid, because after an exchange it can be
//! the only copy of the old prefix.

use crate::dirfd::{
    create_dir_at, entry_inode_at, is_dir_stat, is_regular_stat, is_symlink_stat,
    read_file_at_no_follow, remove_empty_dir_at, remove_entry_at, rename_at, rename_exchange_at,
    same_filesystem, sync_dir_fd, sync_filesystem_fd, unlink_file_at, write_new_file_at, DirFd,
};
use crate::registry::RegistryError;
use crate::test_overrides;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{CString, OsStr};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::io::{AsRawFd, FromRawFd, RawFd};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const FICLONE: libc::c_ulong = 0x4004_9409;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SavesError {
    NotReady,
    Registry(RegistryError),
    InvalidGameId(String),
    UnknownGame {
        source: String,
        id: String,
    },
    PcSavesMissing {
        source: String,
        id: String,
    },
    AlreadyPresent {
        profile: String,
        source: String,
        id: String,
    },
    PrefixInUse {
        source: String,
        id: String,
    },
    PrefixInUseLaunch {
        id: String,
    },
    AmbiguousLocal {
        id: String,
        candidates: Vec<PcPrefixCandidate>,
    },
    LegacyLayer {
        profile: String,
    },
    InsufficientSpace {
        required: u64,
        available: u64,
    },
    Cancelled,
    InvalidPath(String),
    Io {
        context: String,
        message: String,
    },
}

impl std::fmt::Display for SavesError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotReady => f.write_str("daemon has not rebuilt from running containers yet"),
            Self::Registry(err) => write!(f, "{err}"),
            Self::InvalidGameId(raw) => write!(f, "invalid game id '{raw}'"),
            Self::UnknownGame { source, id } => write!(f, "game '{source}:{id}' does not exist"),
            Self::PcSavesMissing { source, id } => {
                write!(f, "the PC has no Proton saves for {source}:{id}")
            }
            Self::AlreadyPresent { profile, source, id } => write!(
                f,
                "profile '{profile}' already has data for {source}:{id}; use --replace to move it aside"
            ),
            Self::PrefixInUse { source, id } => write!(
                f,
                "{source}:{id} is running on the PC with that prefix; close it before importing"
            ),
            Self::PrefixInUseLaunch { id } => write!(
                f,
                "local:{id} is running on the PC with that prefix; close it before opening the game in a console"
            ),
            Self::AmbiguousLocal { id, .. } => write!(
                f,
                "local:{id} has more than one PC Proton prefix with saves; choose one with --from <dir>"
            ),
            Self::LegacyLayer { profile } => write!(
                f,
                "profile '{profile}' has legacy library data (a non-empty lib-upper, compatdata or shadercache) without the .steamapps-v2 marker; archive the old layer before importing"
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
            Self::Cancelled => f.write_str("the prefix copy was cancelled"),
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
pub struct PcPrefixCandidate {
    pub from: PathBuf,
    pub origin: String,
    pub last_used: Option<u64>,
    /// Regular-file bytes an import would copy, or `None` when the prefix
    /// exists but could not be fully inspected (for example an unreadable
    /// directory mid-walk).
    pub size: Option<u64>,
}

impl PcPrefixCandidate {
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "from": self.from.display().to_string(),
            "origin": self.origin,
            "last_used": self.last_used,
            "size": self.size,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalPcStatus {
    Found,
    Ambiguous,
    None,
}

impl LocalPcStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Found => "found",
            Self::Ambiguous => "ambiguous",
            Self::None => "none",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedGame {
    pub name: String,
    pub source: String,
    pub id: String,
    pub size: u64,
    pub in_profile: bool,
    pub pc_has_data: bool,
    /// Additive local-game resolution status; absent for Steam entries.
    pub pc_status: Option<LocalPcStatus>,
    /// Additive local-game PC prefix candidates with last used time and size.
    pub pc_candidates: Vec<PcPrefixCandidate>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavesListing {
    pub profile: String,
    pub games: Vec<SavedGame>,
}

/// How a prefix copy treats the game folder and the PC user's personal data.
#[derive(Debug, Clone)]
pub(crate) struct PrefixCopyOptions {
    /// Game folder relative to `drive_c`, replaced by a link in the copy.
    pub relative_dir: PathBuf,
    pub game_id: String,
    /// Skip `drive_c/users` contents (personal data) in the copy.
    pub skip_users: bool,
}

impl PrefixCopyOptions {
    pub(crate) fn for_seed(relative_dir: &Path, game_id: &str) -> Self {
        Self {
            relative_dir: relative_dir.to_path_buf(),
            game_id: game_id.to_string(),
            skip_users: true,
        }
    }

    pub(crate) fn for_import(relative_dir: &Path, game_id: &str) -> Self {
        Self {
            relative_dir: relative_dir.to_path_buf(),
            game_id: game_id.to_string(),
            skip_users: false,
        }
    }
}

#[derive(Debug, Clone, Default)]
struct CopyRules {
    skip_game: Option<PathBuf>,
    skip_users_dir: Option<PathBuf>,
    link: Option<(PathBuf, PathBuf)>,
    skip_steam_client: bool,
}

fn valid_relative_copy_path(relative: &Path) -> bool {
    let mut has_normal = false;
    for component in relative.components() {
        match component {
            std::path::Component::Normal(_) => has_normal = true,
            _ => return false,
        }
    }
    has_normal
}

impl CopyRules {
    fn from_options(options: Option<&PrefixCopyOptions>) -> Result<Self, SavesError> {
        let Some(options) = options else {
            return Ok(Self::default());
        };
        if !valid_relative_copy_path(&options.relative_dir) {
            return Err(SavesError::InvalidPath(format!(
                "game folder '{}' is not a valid relative path inside drive_c",
                options.relative_dir.display()
            )));
        }
        let game_rel = Path::new("pfx").join("drive_c").join(&options.relative_dir);
        Ok(Self {
            skip_game: Some(game_rel.clone()),
            skip_users_dir: options
                .skip_users
                .then(|| Path::new("pfx").join("drive_c").join("users")),
            link: Some((
                game_rel,
                PathBuf::from(format!("/games/{}", options.game_id)),
            )),
            skip_steam_client: true,
        })
    }

    fn skips_game(&self, relative: &Path) -> bool {
        self.skip_game
            .as_deref()
            .is_some_and(|skip| skip == relative)
    }

    fn skips_users(&self, relative: &Path) -> bool {
        self.skip_users_dir
            .as_deref()
            .is_some_and(|skip| skip == relative)
    }

    fn skips_steam_client(&self, relative: &Path) -> bool {
        if !self.skip_steam_client {
            return false;
        }
        let parts: Vec<String> = relative
            .components()
            .filter_map(|component| match component {
                std::path::Component::Normal(value) => value.to_str().map(str::to_ascii_lowercase),
                _ => None,
            })
            .collect();
        matches!(
            parts.as_slice(),
            [pfx, drive_c, program_files, steam]
                if pfx == "pfx"
                    && drive_c == "drive_c"
                    && (program_files == "program files"
                        || program_files == "program files (x86)")
                    && steam == "steam"
        )
    }
}

pub(crate) fn local_prefix_path(data_dir: &Path, profile: &str, game_id: &str) -> PathBuf {
    data_dir
        .join("profiles")
        .join(profile)
        .join("lib-upper")
        .join("local")
        .join(game_id)
        .join("compatdata")
}

/// True when the profile already has a non-empty (or otherwise unsafe)
/// prefix for the game. An empty real directory left by a pick is not a prefix.
pub(crate) fn profile_prefix_has_data(path: &Path) -> Result<bool, SavesError> {
    match fs::symlink_metadata(path) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(io_error(
            format!("cannot inspect '{}'", path.display()),
            err,
        )),
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(SavesError::InvalidPath(format!(
                    "profile prefix '{}' is not a real directory",
                    path.display()
                )));
            }
            let mut entries = fs::read_dir(path)
                .map_err(|err| io_error(format!("cannot read '{}'", path.display()), err))?;
            Ok(entries.next().is_some())
        }
    }
}

fn probe_available_space(start: &Path) -> Result<u64, SavesError> {
    let mut probe = start.to_path_buf();
    loop {
        match fs::symlink_metadata(&probe) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return Err(SavesError::InvalidPath(format!(
                        "'{}' is not a real directory",
                        probe.display()
                    )));
                }
                return available_space(&probe);
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                let Some(parent) = probe.parent() else {
                    return available_space(Path::new("/"));
                };
                if parent == probe {
                    return available_space(&probe);
                }
                probe = parent.to_path_buf();
            }
            Err(err) => {
                return Err(io_error(
                    format!("cannot inspect '{}'", probe.display()),
                    err,
                ));
            }
        }
    }
}

pub(crate) fn prefix_in_use_now(prefix: &Path, client_pid: Option<u32>) -> bool {
    let excluded = excluded_import_pids(client_pid);
    prefix_in_use(prefix, &excluded)
}

/// Read-only first check before seeding: the PC prefix must be free, the copy
/// must fit on the destination filesystem and the source must be real.
pub(crate) fn precheck_prefix_seed(
    data_dir: &Path,
    profile: &str,
    game_id: &str,
    pc_prefix: &Path,
    relative_dir: &Path,
    client_pid: Option<u32>,
) -> Result<(), SavesError> {
    let meta = match fs::symlink_metadata(pc_prefix) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(SavesError::PcSavesMissing {
                source: "local".to_string(),
                id: game_id.to_string(),
            })
        }
        Err(err) => return Err(io_error("cannot inspect PC prefix", err)),
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(SavesError::InvalidPath(format!(
            "PC prefix is not a real directory: '{}'",
            pc_prefix.display()
        )));
    }
    let pfx = pc_prefix.join("pfx");
    let pfx_meta = match fs::symlink_metadata(&pfx) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(SavesError::InvalidPath(format!(
                "PC prefix '{}' does not contain a Proton 'pfx' directory",
                pc_prefix.display()
            )))
        }
        Err(err) => return Err(io_error("cannot inspect PC prefix pfx", err)),
    };
    if pfx_meta.file_type().is_symlink() || !pfx_meta.is_dir() {
        return Err(SavesError::InvalidPath(format!(
            "PC prefix '{}' pfx is not a real directory",
            pc_prefix.display()
        )));
    }
    if prefix_in_use_now(pc_prefix, client_pid) {
        return Err(SavesError::PrefixInUseLaunch {
            id: game_id.to_string(),
        });
    }
    let options = PrefixCopyOptions::for_seed(relative_dir, game_id);
    let rules = CopyRules::from_options(Some(&options))?;
    // Clean stale temporary copies before checking free space so a crashed
    // earlier job cannot make the copy look too large to fit.
    if let Some(root) = open_existing_profile_root(data_dir, profile)? {
        cleanup_hidden_temps(&root, &temp_entry_key("local", game_id, "compatdata"))?;
        if let Some(lib) = root.open_optional_dir("lib-upper")? {
            if let Some(local) = lib.open_optional_dir("local")? {
                if let Some(game_dir) = local.open_optional_dir(game_id)? {
                    if !same_filesystem(&root, &game_dir)? {
                        return Err(SavesError::InvalidPath(
                            "the profile temporary directory and lib-upper are on different filesystems; cannot install the prefix atomically".to_string(),
                        ));
                    }
                    cleanup_stale_temps(&game_dir, "compatdata")?;
                }
            }
        }
    }
    let required = measure_source_tree(pc_prefix, &rules)?;
    let dest = local_prefix_path(data_dir, profile, game_id);
    let probe = dest.parent().unwrap_or(&dest);
    let available = probe_available_space(probe)?;
    if available < required {
        return Err(SavesError::InsufficientSpace {
            required,
            available,
        });
    }
    Ok(())
}

/// Seed one profile's own prefix from the PC's prefix, atomically, skipping
/// the game folder (replaced by a link to `/games/<id>`) and the PC user's
/// personal data under `drive_c/users`. An existing profile prefix is never
/// overwritten.
pub(crate) fn seed_prefix_for_game(
    data_dir: &Path,
    profile: &str,
    game_id: &str,
    pc_prefix: &Path,
    relative_dir: &Path,
    client_pid: Option<u32>,
    cancel: Option<&dyn Fn() -> bool>,
) -> Result<ImportReport, SavesError> {
    let options = PrefixCopyOptions::for_seed(relative_dir, game_id);
    let rules = CopyRules::from_options(Some(&options))?;
    import_prefix_at(
        data_dir,
        profile,
        "local",
        game_id,
        pc_prefix,
        &["local".to_string(), game_id.to_string()],
        "compatdata",
        false,
        client_pid,
        &rules,
        cancel,
    )
}

pub fn parse_appid(raw: &str) -> Result<u32, SavesError> {
    let echoed = crate::text::bounded_echo(raw, 32);
    let invalid = || SavesError::InvalidGameId(echoed.clone());
    if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(invalid());
    }
    let value: u32 = raw.parse().map_err(|_| invalid())?;
    if value == 0 {
        return Err(invalid());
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

fn resolve_process_path(pid: u32, raw: &[u8]) -> Option<PathBuf> {
    let trimmed = trim_trailing_slashes(raw);
    if trimmed.is_empty() {
        return None;
    }
    let path = PathBuf::from(std::ffi::OsStr::from_bytes(trimmed));
    if path.is_absolute() {
        return Some(path);
    }
    let cwd = fs::read_link(format!("/proc/{pid}/cwd")).ok()?;
    Some(cwd.join(path))
}

struct PrefixIdentity {
    prefix_bytes: Vec<u8>,
    pfx_bytes: Vec<u8>,
    prefix_id: Option<(u64, u64)>,
    pfx_id: Option<(u64, u64)>,
    prefix_canon: Option<PathBuf>,
    pfx_canon: Option<PathBuf>,
}

impl PrefixIdentity {
    fn new(prefix: &Path) -> Self {
        let pfx = prefix.join("pfx");
        let id = |path: &Path| fs::metadata(path).ok().map(|meta| (meta.dev(), meta.ino()));
        Self {
            prefix_bytes: trim_trailing_slashes(prefix.as_os_str().as_bytes()).to_vec(),
            pfx_bytes: trim_trailing_slashes(pfx.as_os_str().as_bytes()).to_vec(),
            prefix_id: id(prefix),
            pfx_id: id(&pfx),
            prefix_canon: fs::canonicalize(prefix).ok(),
            pfx_canon: fs::canonicalize(&pfx).ok(),
        }
    }

    /// True when an environment variable value really names this prefix.
    fn matches(&self, pid: u32, raw: &[u8]) -> bool {
        let trimmed = trim_trailing_slashes(raw);
        if trimmed == self.prefix_bytes.as_slice() || trimmed == self.pfx_bytes.as_slice() {
            return true;
        }
        let Some(path) = resolve_process_path(pid, raw) else {
            return false;
        };
        if let Ok(meta) = fs::metadata(&path) {
            let id = (meta.dev(), meta.ino());
            if Some(id) == self.prefix_id || Some(id) == self.pfx_id {
                return true;
            }
        }
        if let Ok(canon) = fs::canonicalize(&path) {
            if Some(&canon) == self.prefix_canon.as_ref() || Some(&canon) == self.pfx_canon.as_ref()
            {
                return true;
            }
        }
        false
    }

    /// True when a path is inside or equal to the prefix or its `pfx`.
    fn contains_path(&self, path: &Path) -> bool {
        let raw_prefix = Path::new(std::ffi::OsStr::from_bytes(&self.prefix_bytes));
        let raw_pfx = Path::new(std::ffi::OsStr::from_bytes(&self.pfx_bytes));
        if path == raw_prefix
            || path.starts_with(raw_prefix)
            || path == raw_pfx
            || path.starts_with(raw_pfx)
        {
            return true;
        }
        let canon = fs::canonicalize(path).ok();
        let Some(canon) = canon else {
            return false;
        };
        self.prefix_canon
            .as_ref()
            .is_some_and(|prefix| canon == *prefix || canon.starts_with(prefix))
            || self
                .pfx_canon
                .as_ref()
                .is_some_and(|pfx| canon == *pfx || canon.starts_with(pfx))
    }
}

fn parent_pid(pid: u32) -> Option<u32> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = stat.rsplit_once(')')?.1.trim_start();
    let ppid = rest.split_whitespace().nth(1)?;
    ppid.parse::<u32>().ok()
}

/// The daemon itself, the importing CLI process and the caller's shell (its
/// ancestor chain) may have a working directory inside the source prefix;
/// they are not a game using it.
fn excluded_import_pids(client_pid: Option<u32>) -> std::collections::HashSet<u32> {
    let mut excluded = std::collections::HashSet::new();
    excluded.insert(std::process::id());
    let mut current = client_pid;
    for _ in 0..128 {
        let Some(pid) = current else {
            break;
        };
        if pid <= 1 || !excluded.insert(pid) {
            break;
        }
        current = parent_pid(pid);
    }
    excluded
}

fn prefix_in_use(prefix: &Path, excluded: &std::collections::HashSet<u32>) -> bool {
    #[cfg(target_os = "linux")]
    {
        let identity = PrefixIdentity::new(prefix);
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
            if excluded.contains(&pid) {
                continue;
            }
            let proc_dir = entry.path();
            if let Ok(data) = fs::read(proc_dir.join("environ")) {
                for var in data.split(|byte| *byte == 0) {
                    if let Some(value) = var.strip_prefix(b"STEAM_COMPAT_DATA_PATH=") {
                        if identity.matches(pid, value) {
                            return true;
                        }
                    }
                    if let Some(value) = var.strip_prefix(b"WINEPREFIX=") {
                        if identity.matches(pid, value) {
                            return true;
                        }
                    }
                }
            }
            // Real use of a prefix: working directory, executable or an open
            // file descriptor under it. Command-line text alone never counts.
            for link in ["cwd", "exe"] {
                if let Ok(path) = fs::read_link(proc_dir.join(link)) {
                    if identity.contains_path(&path) {
                        return true;
                    }
                }
            }
            if let Ok(fds) = fs::read_dir(proc_dir.join("fd")) {
                for fd in fds.flatten() {
                    if let Ok(path) = fs::read_link(fd.path()) {
                        if identity.contains_path(&path) {
                            return true;
                        }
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
                source: "steam".to_string(),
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
                source: "steam".to_string(),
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

fn ensure_profile_root(data_dir: &Path, profile: &str) -> Result<DirFd, SavesError> {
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
    let data = DirFd::open_path(data_dir)?;
    loop {
        if unsafe { libc::fchmod(data.raw(), 0o700) } == 0 {
            break;
        }
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            continue;
        }
        return Err(io_error(
            format!("cannot secure '{}'", data_dir.display()),
            err,
        ));
    }
    let profiles = data.ensure_dir("profiles", 0o700)?;
    let root = profiles.ensure_dir(profile, 0o700)?;
    Ok(root)
}

fn open_existing_profile_root(data_dir: &Path, profile: &str) -> Result<Option<DirFd>, SavesError> {
    let profiles_dir = data_dir.join("profiles");
    let profile_dir = profiles_dir.join(profile);
    for path in [data_dir, profiles_dir.as_path(), profile_dir.as_path()] {
        if inspect_existing_component(path)?.is_none() {
            return Ok(None);
        }
    }
    let data = DirFd::open_path(data_dir)?;
    let profiles = data.open_dir("profiles")?;
    let root = profiles.open_dir(profile)?;
    Ok(Some(root))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MarkerState {
    Absent,
    Present,
}

fn old_profile_dir_has_data_fd(root: &DirFd, name: &str) -> Result<bool, SavesError> {
    let Some(stat) = root.fstat_at(OsStr::new(name))? else {
        return Ok(false);
    };
    if is_symlink_stat(&stat) {
        // Preserve the previous legacy check for an old directory that is a
        // symlink: read-only probe of the target, dangling or empty is not
        // legacy, a non-directory or non-empty target is. Never modified.
        let path = root.path.join(name);
        return match fs::read_dir(&path) {
            Ok(mut entries) => Ok(entries.next().is_some()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(err) if err.kind() == io::ErrorKind::NotADirectory => Ok(true),
            Err(err) => Err(io_error(format!("cannot read '{}'", path.display()), err)),
        };
    }
    if !is_dir_stat(&stat) {
        return Ok(true);
    }
    let child = root.open_dir(name)?;
    Ok(!child.read_entry_names()?.is_empty())
}

/// Validate the profile format marker without following symlinks. Returns
/// Present for an existing regular marker, Absent for a fresh profile (no
/// layer, an empty lib-upper and empty/missing old compatdata/shadercache),
/// and refuses a symlink/non-regular marker or a non-empty legacy lib-upper
/// without the marker.
fn profile_marker_state_fd(root: &DirFd, profile: &str) -> Result<MarkerState, SavesError> {
    let marker_name = OsStr::new(".steamapps-v2");
    if let Some(stat) = root.fstat_at(marker_name)? {
        if is_symlink_stat(&stat) || !is_regular_stat(&stat) {
            return Err(SavesError::InvalidPath(format!(
                "profile marker '{}' is a symlink or not a regular file",
                root.path.join(".steamapps-v2").display()
            )));
        }
        return Ok(MarkerState::Present);
    }
    if let Some(lib_upper) = root.open_optional_dir("lib-upper")? {
        if !lib_upper.read_entry_names()?.is_empty() {
            return Err(SavesError::LegacyLayer {
                profile: profile.to_string(),
            });
        }
    }
    for old in ["compatdata", "shadercache"] {
        if old_profile_dir_has_data_fd(root, old)? {
            return Err(SavesError::LegacyLayer {
                profile: profile.to_string(),
            });
        }
    }
    Ok(MarkerState::Absent)
}

fn ensure_profile_marker_fd(root: &DirFd, profile: &str) -> Result<(), SavesError> {
    match profile_marker_state_fd(root, profile)? {
        MarkerState::Present => return Ok(()),
        MarkerState::Absent => {}
    }
    let marker_name = OsStr::new(".steamapps-v2");
    match write_new_file_at(root, marker_name, 0o600, b"") {
        Ok(true) => {
            sync_dir_fd(root)?;
            Ok(())
        }
        Ok(false) => match profile_marker_state_fd(root, profile)? {
            MarkerState::Present => Ok(()),
            MarkerState::Absent => Err(SavesError::Io {
                context: format!(
                    "cannot create profile marker '{}'",
                    root.path.join(".steamapps-v2").display()
                ),
                message: "marker vanished after create race".to_string(),
            }),
        },
        Err(err) => Err(err),
    }
}

fn ensure_profile_layout(data_dir: &Path, profile: &str) -> Result<DirFd, SavesError> {
    let root = ensure_profile_root(data_dir, profile)?;
    ensure_profile_marker_fd(&root, profile)?;
    let lib_upper = root.ensure_dir("lib-upper", 0o700)?;
    let _compatdata = lib_upper.ensure_dir("compatdata", 0o700)?;
    Ok(root)
}

fn ensure_dest_parent(root: &DirFd, extra_components: &[String]) -> Result<DirFd, SavesError> {
    let mut current = root.open_dir("lib-upper")?;
    for component in extra_components {
        current = current.ensure_dir(component, 0o700)?;
    }
    Ok(current)
}

fn open_dest_parent(root: &DirFd, extra_components: &[String]) -> Result<DirFd, SavesError> {
    let mut current = root.open_dir("lib-upper")?;
    for component in extra_components {
        current = current.open_dir(component)?;
    }
    Ok(current)
}

const TEMP_ROOT_NAME: &str = ".oc-prefix-tmp";

fn temp_entry_key(source_name: &str, game_id: &str, entry_name: &str) -> String {
    if source_name == "steam" {
        entry_name.to_string()
    } else {
        format!("{source_name}-{game_id}")
    }
}

fn valid_hidden_temp_suffix(suffix: &str) -> bool {
    let mut parts = suffix.split('-');
    let (Some("new"), Some(pid), Some(stamp), Some(attempt), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return false;
    };
    [pid, stamp, attempt]
        .iter()
        .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

fn cleanup_hidden_temps(root: &DirFd, temp_key: &str) -> Result<(), SavesError> {
    let Some(temp_root) = root.open_optional_dir(TEMP_ROOT_NAME)? else {
        return Ok(());
    };
    let prefix = format!(".oc-import-{temp_key}-");
    let mut changed = false;
    for name in temp_root.read_entry_names()? {
        let Some(text) = name.to_str() else {
            continue;
        };
        let Some(suffix) = text.strip_prefix(&prefix) else {
            continue;
        };
        if valid_hidden_temp_suffix(suffix) {
            remove_entry_at(&temp_root, &name)?;
            changed = true;
        }
    }
    if changed {
        sync_dir_fd(&temp_root)?;
    }
    Ok(())
}

fn create_hidden_temp(temp_root: &DirFd, temp_key: &str) -> Result<String, SavesError> {
    for attempt in 0..100u32 {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let name = format!(
            ".oc-import-{temp_key}-new-{}-{stamp}-{attempt}",
            std::process::id()
        );
        if create_dir_at(temp_root, OsStr::new(&name), 0o700)?.is_some() {
            return Ok(name);
        }
    }
    Err(SavesError::Io {
        context: "cannot create temporary import directory".to_string(),
        message: "no unique sibling name".to_string(),
    })
}

fn tree_size_nofollow(root: &Path) -> Result<u64, SavesError> {
    const MAX_TREE_DEPTH: usize = 256;
    let meta = fs::symlink_metadata(root)
        .map_err(|err| io_error(format!("cannot inspect '{}'", root.display()), err))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Ok(0);
    }
    let mut total = 0u64;
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((path, depth)) = stack.pop() {
        if depth > MAX_TREE_DEPTH {
            return Err(SavesError::InvalidPath(
                "profile data directory tree is too deep".to_string(),
            ));
        }
        let entries = fs::read_dir(&path)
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
                stack.push((entry_path, depth + 1));
            } else if meta.is_file() {
                total = total.saturating_add(meta.len());
            }
        }
    }
    Ok(total)
}

fn measure_source_tree(root: &Path, rules: &CopyRules) -> Result<u64, SavesError> {
    const MAX_TREE_DEPTH: usize = 256;
    let meta = fs::symlink_metadata(root)
        .map_err(|err| io_error(format!("cannot inspect '{}'", root.display()), err))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(SavesError::InvalidPath(format!(
            "source prefix is not a real directory: '{}'",
            root.display()
        )));
    }
    let mut total = 0u64;
    let mut stack = vec![(root.to_path_buf(), PathBuf::new(), 0usize)];
    while let Some((path, relative, depth)) = stack.pop() {
        if depth > MAX_TREE_DEPTH {
            return Err(SavesError::InvalidPath(
                "source prefix directory tree is too deep".to_string(),
            ));
        }
        let entries = fs::read_dir(&path)
            .map_err(|err| io_error(format!("cannot read '{}'", path.display()), err))?;
        for entry in entries {
            let entry = entry.map_err(|err| io_error("cannot read directory entry", err))?;
            let entry_path = entry.path();
            let child_rel = relative.join(entry.file_name());
            if rules.skips_game(&child_rel) || rules.skips_steam_client(&child_rel) {
                continue;
            }
            let meta = fs::symlink_metadata(&entry_path).map_err(|err| {
                io_error(format!("cannot inspect '{}'", entry_path.display()), err)
            })?;
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                if rules.skips_users(&child_rel) {
                    continue;
                }
                stack.push((entry_path, child_rel, depth + 1));
            } else if meta.is_file() {
                total = total.saturating_add(meta.len());
            }
        }
    }
    Ok(total)
}

pub(crate) fn available_space(path: &Path) -> Result<u64, SavesError> {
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

fn valid_sibling_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains('/') && !name.contains('\0')
}

/// Classify an `.oc-import-...` sibling. `Some(true)` means it was created
/// with the `-new-` token, which is only ever used for an unfinished copy that
/// never participates in an exchange; `Some(false)` is any other sibling for
/// this appid (staged/ready or legacy), which might hold old data after a
/// crash; `None` is unrelated.
fn classify_import_sibling(name: &str, appid: &str) -> Option<bool> {
    let rest = name.strip_prefix(".oc-import-")?;
    let (id_part, rest) = rest.split_once('-')?;
    if id_part != appid {
        return None;
    }
    let kind = rest.split('-').next().unwrap_or("");
    Some(kind == "new")
}

struct SwapMarker {
    temp_name: String,
    backup_name: String,
    old_ino: u64,
    new_ino: Option<u64>,
}

fn parse_swap_marker(text: &str, appid: &str) -> Option<SwapMarker> {
    let temp_name = parse_marker_field(text, "temp")?;
    let backup_name = parse_marker_field(text, "backup")?;
    // `dev` is kept for format compatibility and diagnostics only; it is not
    // stable across reboots on filesystems with anonymous devices (btrfs).
    let _old_dev = parse_marker_field(text, "dev")?.parse::<u64>().ok()?;
    let old_ino = parse_marker_field(text, "ino")?.parse::<u64>().ok()?;
    let new_ino = match parse_marker_field(text, "new_ino") {
        Some(raw) => Some(raw.parse::<u64>().ok()?),
        None => None,
    };
    let backup_prefix = format!("{appid}.old-");
    if !valid_sibling_name(temp_name)
        || !valid_sibling_name(backup_name)
        || temp_name == backup_name
    {
        return None;
    }
    if classify_import_sibling(temp_name, appid) != Some(false) {
        return None;
    }
    if !backup_name.starts_with(&backup_prefix) {
        return None;
    }
    Some(SwapMarker {
        temp_name: temp_name.to_string(),
        backup_name: backup_name.to_string(),
        old_ino,
        new_ino,
    })
}

fn write_swap_marker_at(
    compatdata: &DirFd,
    marker_name: &str,
    text: &str,
) -> Result<(), SavesError> {
    let created = write_new_file_at(compatdata, OsStr::new(marker_name), 0o600, text.as_bytes())?;
    if !created {
        return Err(SavesError::Io {
            context: format!(
                "cannot write import marker '{}'",
                compatdata.path.join(marker_name).display()
            ),
            message: "already exists".to_string(),
        });
    }
    Ok(())
}

fn preserve_ambiguous_prefix_at(
    compatdata: &DirFd,
    appid: &str,
    name: &str,
) -> Result<(), SavesError> {
    let alternate = unique_backup_name(compatdata, appid)?;
    rename_at(
        compatdata,
        OsStr::new(name),
        compatdata,
        OsStr::new(&alternate),
    )
    .map_err(|err| {
        io_error(
            format!("cannot preserve '{}'", compatdata.path.join(name).display()),
            err,
        )
    })
}

fn recover_swap(compatdata: &DirFd, appid: &str) -> Result<(), SavesError> {
    let marker_name = format!(".oc-import-{appid}.swap");
    let Some(marker_stat) = compatdata.fstat_at(OsStr::new(&marker_name))? else {
        return Ok(());
    };
    if is_symlink_stat(&marker_stat) {
        unlink_file_at(compatdata, OsStr::new(&marker_name))?;
        sync_dir_fd(compatdata)?;
        return Ok(());
    }
    if !is_regular_stat(&marker_stat) {
        return Err(SavesError::InvalidPath(format!(
            "import marker '{}' is not a regular file",
            compatdata.path.join(&marker_name).display()
        )));
    }
    let parsed = if marker_stat.st_size > 4096 {
        None
    } else {
        read_file_at_no_follow(compatdata, OsStr::new(&marker_name), 4096)?.and_then(|bytes| {
            std::str::from_utf8(&bytes)
                .ok()
                .and_then(|text| parse_swap_marker(text, appid))
        })
    };
    let Some(parsed) = parsed else {
        unlink_file_at(compatdata, OsStr::new(&marker_name))?;
        sync_dir_fd(compatdata)?;
        return Ok(());
    };
    let temp_name = parsed.temp_name.as_str();
    let backup_name = parsed.backup_name.as_str();
    let final_name = appid;
    let temp_inode = entry_inode_at(compatdata, OsStr::new(temp_name))?;
    let final_inode = entry_inode_at(compatdata, OsStr::new(final_name))?;
    let backup_inode = entry_inode_at(compatdata, OsStr::new(backup_name))?;
    let old_ino = parsed.old_ino;
    let new_ino = parsed.new_ino.filter(|ino| *ino != old_ino);
    let temp_is_old = temp_inode == Some(old_ino);
    let temp_is_new = new_ino.is_some() && temp_inode == new_ino;
    let final_is_old = final_inode == Some(old_ino);
    let backup_is_old = backup_inode == Some(old_ino);
    let mut changed = false;
    if temp_inode.is_some() {
        if temp_is_old {
            if final_inode.is_some() {
                let destination = if backup_inode.is_some() {
                    unique_backup_name(compatdata, appid)?
                } else {
                    backup_name.to_string()
                };
                rename_at(
                    compatdata,
                    OsStr::new(temp_name),
                    compatdata,
                    OsStr::new(&destination),
                )
                .map_err(|err| io_error("cannot recover moved old prefix", err))?;
            } else {
                rename_at(
                    compatdata,
                    OsStr::new(temp_name),
                    compatdata,
                    OsStr::new(final_name),
                )
                .map_err(|err| io_error("cannot restore old prefix", err))?;
            }
            changed = true;
        } else if final_inode.is_none() && backup_is_old {
            rename_at(
                compatdata,
                OsStr::new(backup_name),
                compatdata,
                OsStr::new(final_name),
            )
            .map_err(|err| io_error("cannot restore old prefix", err))?;
            if temp_is_new {
                remove_entry_at(compatdata, OsStr::new(temp_name))?;
            } else {
                preserve_ambiguous_prefix_at(compatdata, appid, temp_name)?;
            }
            changed = true;
        } else if final_inode.is_some() {
            if final_is_old && temp_is_new {
                remove_entry_at(compatdata, OsStr::new(temp_name))?;
            } else {
                preserve_ambiguous_prefix_at(compatdata, appid, temp_name)?;
            }
            changed = true;
        } else {
            preserve_ambiguous_prefix_at(compatdata, appid, temp_name)?;
            changed = true;
        }
    } else if final_inode.is_none() && backup_is_old {
        rename_at(
            compatdata,
            OsStr::new(backup_name),
            compatdata,
            OsStr::new(final_name),
        )
        .map_err(|err| io_error("cannot restore old prefix", err))?;
        changed = true;
    }
    if changed {
        sync_dir_fd(compatdata)?;
    }
    unlink_file_at(compatdata, OsStr::new(&marker_name))?;
    sync_dir_fd(compatdata)?;
    Ok(())
}

fn cleanup_stale_temps(compatdata: &DirFd, appid: &str) -> Result<(), SavesError> {
    recover_swap(compatdata, appid)?;
    let names = compatdata.read_entry_names()?;
    let mut changed = false;
    for entry_name in names {
        let Some(name) = entry_name.to_str() else {
            continue;
        };
        match classify_import_sibling(name, appid) {
            Some(true) => {
                remove_entry_at(compatdata, &entry_name)?;
                changed = true;
            }
            Some(false) => {
                let alternate = unique_backup_name(compatdata, appid)?;
                rename_at(compatdata, &entry_name, compatdata, OsStr::new(&alternate)).map_err(
                    |err| {
                        io_error(
                            format!(
                                "cannot preserve ambiguous import leftover '{}'",
                                compatdata.path.join(name).display()
                            ),
                            err,
                        )
                    },
                )?;
                changed = true;
            }
            None => {}
        }
    }
    if changed {
        sync_dir_fd(compatdata)?;
    }
    Ok(())
}

fn stage_temp_dir(
    temp_root: &DirFd,
    temp_name: &str,
    dest_parent: &DirFd,
    entry_name: &str,
) -> Result<String, SavesError> {
    for attempt in 0..100u32 {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let name = format!(
            ".oc-import-{entry_name}-ready-{}-{stamp}-{attempt}",
            std::process::id()
        );
        if dest_parent.fstat_at(OsStr::new(&name))?.is_some() {
            continue;
        }
        rename_at(
            temp_root,
            OsStr::new(temp_name),
            dest_parent,
            OsStr::new(&name),
        )
        .map_err(|err| {
            io_error(
                format!(
                    "cannot stage temporary import '{}'",
                    dest_parent.path.join(&name).display()
                ),
                err,
            )
        })?;
        return Ok(name);
    }
    Err(SavesError::Io {
        context: "cannot stage temporary import directory".to_string(),
        message: "no unique sibling name".to_string(),
    })
}

fn unique_backup_name(compatdata: &DirFd, appid: &str) -> Result<String, SavesError> {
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
        if compatdata.fstat_at(OsStr::new(&name))?.is_none() {
            return Ok(name);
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
    fn retry_open(cpath: &CString, flags: libc::c_int) -> Result<RawFd, io::Error> {
        loop {
            let fd = unsafe { libc::open(cpath.as_ptr(), flags) };
            if fd >= 0 {
                return Ok(fd);
            }
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
    }
    match retry_open(&cpath, base | libc::O_NOATIME) {
        Ok(fd) => Ok(unsafe { File::from_raw_fd(fd) }),
        Err(first) if first.raw_os_error() == Some(libc::EPERM) => {
            let fd = retry_open(&cpath, base)
                .map_err(|err| io_error(format!("cannot read '{}'", path.display()), err))?;
            Ok(unsafe { File::from_raw_fd(fd) })
        }
        Err(err) => Err(io_error(format!("cannot read '{}'", path.display()), err)),
    }
}

fn cancelled(cancel: Option<&dyn Fn() -> bool>) -> bool {
    cancel.is_some_and(|is_cancelled| is_cancelled())
}

fn check_cancel(cancel: Option<&dyn Fn() -> bool>) -> Result<(), SavesError> {
    if cancelled(cancel) {
        Err(SavesError::Cancelled)
    } else {
        Ok(())
    }
}

fn copy_regular_file(
    source: &Path,
    dest: &Path,
    meta: &fs::Metadata,
    stats: &mut CopyStats,
    cancel: Option<&dyn Fn() -> bool>,
) -> Result<(), SavesError> {
    check_cancel(cancel)?;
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
        use std::io::Read;
        let mut buffer = [0u8; 64 * 1024];
        loop {
            check_cancel(cancel)?;
            let read = source_file
                .read(&mut buffer)
                .map_err(|err| io_error(format!("cannot copy '{}'", source.display()), err))?;
            if read == 0 {
                break;
            }
            dest_file
                .write_all(&buffer[..read])
                .map_err(|err| io_error(format!("cannot copy '{}'", source.display()), err))?;
        }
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

#[allow(clippy::too_many_arguments)]
fn copy_dir_contents(
    source_root: &Path,
    source_dir: &Path,
    relative_dir: &Path,
    dest_dir: &Path,
    stats: &mut CopyStats,
    limits: &CopyLimits,
    rules: &CopyRules,
    depth: usize,
    cancel: Option<&dyn Fn() -> bool>,
) -> Result<(), SavesError> {
    check_cancel(cancel)?;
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
        check_cancel(cancel)?;
        let source = entry.path();
        let child_rel = relative_dir.join(entry.file_name());
        if rules.skips_game(&child_rel) || rules.skips_steam_client(&child_rel) {
            continue;
        }
        stats.entries += 1;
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
            if !rules.skips_users(&child_rel) {
                copy_dir_contents(
                    source_root,
                    &source,
                    &child_rel,
                    &dest,
                    stats,
                    limits,
                    rules,
                    depth + 1,
                    cancel,
                )?;
            }
            fs::set_permissions(&dest, fs::Permissions::from_mode(meta.mode() & 0o7777)).map_err(
                |err| io_error(format!("cannot preserve mode on '{}'", dest.display()), err),
            )?;
            set_times_no_follow(&dest, &meta)?;
        } else if meta.is_file() {
            copy_regular_file(&source, &dest, &meta, stats, cancel)?;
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

fn create_copy_link(temp: &Path, rules: &CopyRules) -> Result<(), SavesError> {
    let Some((relative, target)) = &rules.link else {
        return Ok(());
    };
    let link_path = temp.join(relative);
    let Some(parent_rel) = relative.parent() else {
        return Err(SavesError::InvalidPath(
            "game link has no parent directory".to_string(),
        ));
    };
    let mut current = temp.to_path_buf();
    for component in parent_rel.components() {
        let std::path::Component::Normal(part) = component else {
            return Err(SavesError::InvalidPath(
                "game link parent contains an invalid component".to_string(),
            ));
        };
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
                return Err(SavesError::InvalidPath(format!(
                    "'{}' is not a real directory for the game link",
                    current.display()
                )))
            }
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                let mut builder = fs::DirBuilder::new();
                builder.mode(0o700);
                builder.create(&current).map_err(|err| {
                    io_error(
                        format!("cannot create link directory '{}'", current.display()),
                        err,
                    )
                })?;
            }
            Err(err) => {
                return Err(io_error(
                    format!("cannot inspect '{}'", current.display()),
                    err,
                ))
            }
        }
    }
    match fs::symlink_metadata(&link_path) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Ok(_) => {
            return Err(SavesError::InvalidPath(format!(
                "game link path '{}' already exists in the copied prefix",
                link_path.display()
            )))
        }
        Err(err) => {
            return Err(io_error(
                format!("cannot inspect '{}'", link_path.display()),
                err,
            ))
        }
    }
    std::os::unix::fs::symlink(target, &link_path).map_err(|err| {
        io_error(
            format!("cannot create game link '{}'", link_path.display()),
            err,
        )
    })
}

struct ImportTempGuard {
    dir: DirFd,
    name: String,
    armed: bool,
}

impl ImportTempGuard {
    fn new(dir: DirFd, name: String) -> Self {
        Self {
            dir,
            name,
            armed: true,
        }
    }

    fn set(&mut self, dir: DirFd, name: String) {
        self.dir = dir;
        self.name = name;
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for ImportTempGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = remove_entry_at(&self.dir, OsStr::new(&self.name));
            let _ = sync_dir_fd(&self.dir);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn import_prefix_at(
    data_dir: &Path,
    profile: &str,
    source_name: &str,
    game_id: &str,
    source: &Path,
    extra_dest_components: &[String],
    entry_name: &str,
    replace: bool,
    client_pid: Option<u32>,
    rules: &CopyRules,
    cancel: Option<&dyn Fn() -> bool>,
) -> Result<ImportReport, SavesError> {
    let excluded = excluded_import_pids(client_pid);
    if prefix_in_use(source, &excluded) {
        return Err(SavesError::PrefixInUse {
            source: source_name.to_string(),
            id: game_id.to_string(),
        });
    }
    let required = measure_source_tree(source, rules)?;

    let profiles_dir = data_dir.join("profiles");
    let profile_dir = profiles_dir.join(profile);
    let lib_upper = profile_dir.join("lib-upper");
    let mut dest_parent_path = lib_upper.clone();
    for component in extra_dest_components {
        dest_parent_path = dest_parent_path.join(component);
    }
    let final_path = dest_parent_path.join(entry_name);

    // Validate existing destination components and the format marker before
    // creating or cleaning anything; a symlink anywhere in the destination
    // chain is refused, and a legacy layer is never blessed with a marker.
    let existing_root = open_existing_profile_root(data_dir, profile)?;
    let mut existing_dest_parent: Option<DirFd> = None;
    if let Some(root) = &existing_root {
        let _ = profile_marker_state_fd(root, profile)?;
        if let Some(lib) = root.open_optional_dir("lib-upper")? {
            let mut current = Some(lib);
            for component in extra_dest_components {
                let Some(dir) = current else { break };
                current = dir.open_optional_dir(component)?;
            }
            existing_dest_parent = current;
        }
    }
    let temp_key = temp_entry_key(source_name, game_id, entry_name);
    if let Some(root) = &existing_root {
        cleanup_hidden_temps(root, &temp_key)?;
    }
    if let Some(dest_parent) = &existing_dest_parent {
        cleanup_stale_temps(dest_parent, entry_name)?;
    }
    let old_exists = match &existing_dest_parent {
        Some(dest_parent) => dest_parent.fstat_at(OsStr::new(entry_name))?.is_some(),
        None => false,
    };
    // An empty destination directory left by a profile pick is not a save;
    // import into it without requiring --replace.
    if old_exists && !replace {
        let dest_parent = existing_dest_parent.as_ref().expect("existing parent");
        let stat = dest_parent
            .fstat_at(OsStr::new(entry_name))?
            .expect("existing entry");
        let is_empty_real_dir = if !is_symlink_stat(&stat) && is_dir_stat(&stat) {
            let dir = dest_parent.open_dir(entry_name)?;
            dir.read_entry_names()?.is_empty()
        } else {
            false
        };
        if is_empty_real_dir {
            remove_empty_dir_at(dest_parent, OsStr::new(entry_name))?;
        } else {
            return Err(SavesError::AlreadyPresent {
                profile: profile.to_string(),
                source: source_name.to_string(),
                id: game_id.to_string(),
            });
        }
    }

    let probe_dir = if let Some(dest_parent) = &existing_dest_parent {
        dest_parent.path.clone()
    } else {
        let mut probe = dest_parent_path.clone();
        loop {
            if probe.exists() {
                break;
            }
            let Some(parent) = probe.parent() else {
                break;
            };
            if parent == probe {
                break;
            }
            let next = parent.to_path_buf();
            probe = next;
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
    let root = ensure_profile_layout(data_dir, profile)?;
    let dest_parent = ensure_dest_parent(&root, extra_dest_components)?;
    let temp_root = root.ensure_dir(TEMP_ROOT_NAME, 0o700)?;
    if !same_filesystem(&temp_root, &dest_parent)? {
        return Err(SavesError::InvalidPath(
            "the profile temporary directory and lib-upper are on different filesystems; cannot install the prefix atomically".to_string(),
        ));
    }
    let temp_name = create_hidden_temp(&temp_root, &temp_key)?;
    let temp_path = temp_root.path.join(&temp_name);
    let mut guard = ImportTempGuard::new(temp_root.try_clone()?, temp_name.clone());

    let fail_after_entries = test_overrides::var("OCD_TEST_IMPORT_FAIL_AFTER_ENTRIES")
        .and_then(|value| value.parse::<usize>().ok());
    let limits = CopyLimits {
        fail_after_entries,
        required,
        available,
    };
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
    let source_meta = fs::symlink_metadata(source)
        .map_err(|err| io_error(format!("cannot inspect '{}'", source.display()), err))?;
    copy_dir_contents(
        source,
        source,
        Path::new(""),
        &temp_path,
        &mut stats,
        &limits,
        rules,
        0,
        cancel,
    )?;
    check_cancel(cancel)?;
    create_copy_link(&temp_path, rules)?;
    check_cancel(cancel)?;
    fs::set_permissions(
        &temp_path,
        fs::Permissions::from_mode(source_meta.mode() & 0o7777),
    )
    .map_err(|err| {
        io_error(
            format!("cannot preserve mode on '{}'", temp_path.display()),
            err,
        )
    })?;
    set_times_no_follow(&temp_path, &source_meta)?;
    debug_pause("after-copy")?;
    check_cancel(cancel)?;

    // Re-open the destination chain from the trusted profile root after the
    // copy: a component swapped for a symlink while the copy was paused is
    // refused instead of followed.
    let install_parent = open_dest_parent(&root, extra_dest_components)?;
    let mut replaced = false;
    let mut backup = None;
    let old_exists_now = install_parent.fstat_at(OsStr::new(entry_name))?.is_some();
    if old_exists_now && !replace {
        return Err(SavesError::AlreadyPresent {
            profile: profile.to_string(),
            source: source_name.to_string(),
            id: game_id.to_string(),
        });
    }
    // Make the complete copied tree durable before it can replace old data.
    sync_filesystem_fd(install_parent.raw(), &install_parent.path)?;
    if old_exists_now {
        let old_stat = install_parent
            .fstat_at(OsStr::new(entry_name))?
            .expect("existing entry");
        let backup_name = unique_backup_name(&install_parent, entry_name)?;
        let ready_temp = stage_temp_dir(&temp_root, &temp_name, &install_parent, entry_name)?;
        guard.set(install_parent.try_clone()?, ready_temp.clone());
        let new_stat = install_parent
            .fstat_at(OsStr::new(&ready_temp))?
            .expect("staged entry");
        let marker_name = format!(".oc-import-{entry_name}.swap");
        let marker_text = format!(
            "temp={ready_temp}\nbackup={backup_name}\ndev={}\nino={}\nnew_ino={}\n",
            old_stat.st_dev, old_stat.st_ino, new_stat.st_ino
        );
        if let Err(err) = write_swap_marker_at(&install_parent, &marker_name, &marker_text) {
            let _ = unlink_file_at(&install_parent, OsStr::new(&marker_name));
            let _ = remove_entry_at(&install_parent, OsStr::new(&ready_temp));
            return Err(err);
        }
        // Marker file is fsynced; sync the directory to make the marker entry
        // and the staged rename durable before the exchange.
        sync_dir_fd(&install_parent)?;
        // Recheck right before the swap: a game may have started while the
        // copy was in progress.
        if prefix_in_use(source, &excluded) {
            let _ = unlink_file_at(&install_parent, OsStr::new(&marker_name));
            let _ = remove_entry_at(&install_parent, OsStr::new(&ready_temp));
            let _ = sync_dir_fd(&install_parent);
            return Err(SavesError::PrefixInUse {
                source: source_name.to_string(),
                id: game_id.to_string(),
            });
        }
        guard.disarm();
        match rename_exchange_at(
            &install_parent,
            OsStr::new(&ready_temp),
            &install_parent,
            OsStr::new(entry_name),
        ) {
            Ok(()) => {
                // final now holds the new complete prefix; ready_temp holds the
                // old prefix. Make the exchange durable before moving old data.
                debug_pause("after-exchange")?;
                sync_dir_fd(&install_parent)?;
                match rename_at(
                    &install_parent,
                    OsStr::new(&ready_temp),
                    &install_parent,
                    OsStr::new(&backup_name),
                ) {
                    Ok(()) => {
                        sync_dir_fd(&install_parent)?;
                        let _ = unlink_file_at(&install_parent, OsStr::new(&marker_name));
                        let _ = sync_dir_fd(&install_parent);
                        replaced = true;
                        backup = Some(backup_name);
                    }
                    Err(err) => {
                        if rename_exchange_at(
                            &install_parent,
                            OsStr::new(&ready_temp),
                            &install_parent,
                            OsStr::new(entry_name),
                        )
                        .is_err()
                        {
                            // Leave the marker so the next import preserves the
                            // old prefix at its backup name.
                        } else {
                            sync_dir_fd(&install_parent)?;
                            let _ = unlink_file_at(&install_parent, OsStr::new(&marker_name));
                            let _ = sync_dir_fd(&install_parent);
                            let _ = remove_entry_at(&install_parent, OsStr::new(&ready_temp));
                        }
                        return Err(io_error(
                            format!(
                                "cannot move old prefix to '{}'",
                                install_parent.path.join(&backup_name).display()
                            ),
                            err,
                        ));
                    }
                }
            }
            Err(err) if exchange_unsupported(&err) => {
                // Fallback: move old aside, then install new; marker recovery
                // restores old if interrupted between the two renames.
                if let Err(rename_err) = rename_at(
                    &install_parent,
                    OsStr::new(entry_name),
                    &install_parent,
                    OsStr::new(&backup_name),
                ) {
                    let _ = unlink_file_at(&install_parent, OsStr::new(&marker_name));
                    let _ = sync_dir_fd(&install_parent);
                    let _ = remove_entry_at(&install_parent, OsStr::new(&ready_temp));
                    return Err(io_error(
                        format!(
                            "cannot move existing prefix '{}' aside",
                            install_parent.path.join(entry_name).display()
                        ),
                        rename_err,
                    ));
                }
                sync_dir_fd(&install_parent)?;
                match rename_at(
                    &install_parent,
                    OsStr::new(&ready_temp),
                    &install_parent,
                    OsStr::new(entry_name),
                ) {
                    Ok(()) => {
                        sync_dir_fd(&install_parent)?;
                        let _ = unlink_file_at(&install_parent, OsStr::new(&marker_name));
                        let _ = sync_dir_fd(&install_parent);
                        replaced = true;
                        backup = Some(backup_name);
                    }
                    Err(rename_err) => {
                        if rename_at(
                            &install_parent,
                            OsStr::new(&backup_name),
                            &install_parent,
                            OsStr::new(entry_name),
                        )
                        .is_ok()
                        {
                            let _ = sync_dir_fd(&install_parent);
                            let _ = unlink_file_at(&install_parent, OsStr::new(&marker_name));
                            let _ = sync_dir_fd(&install_parent);
                            let _ = remove_entry_at(&install_parent, OsStr::new(&ready_temp));
                        }
                        return Err(io_error(
                            format!(
                                "cannot install imported prefix '{}'",
                                install_parent.path.join(entry_name).display()
                            ),
                            rename_err,
                        ));
                    }
                }
            }
            Err(err) => {
                let _ = unlink_file_at(&install_parent, OsStr::new(&marker_name));
                let _ = sync_dir_fd(&install_parent);
                let _ = remove_entry_at(&install_parent, OsStr::new(&ready_temp));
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
        if prefix_in_use(source, &excluded) {
            let _ = remove_entry_at(&temp_root, OsStr::new(&temp_name));
            let _ = sync_dir_fd(&temp_root);
            return Err(SavesError::PrefixInUse {
                source: source_name.to_string(),
                id: game_id.to_string(),
            });
        }
        rename_at(
            &temp_root,
            OsStr::new(&temp_name),
            &install_parent,
            OsStr::new(entry_name),
        )
        .map_err(|err| {
            io_error(
                format!(
                    "cannot install imported prefix '{}'",
                    install_parent.path.join(entry_name).display()
                ),
                err,
            )
        })?;
        guard.disarm();
        sync_dir_fd(&install_parent)?;
    }

    Ok(ImportReport {
        profile: profile.to_string(),
        source: source_name.to_string(),
        id: game_id.to_string(),
        bytes: stats.bytes,
        files: stats.files,
        symlinks: stats.symlinks,
        skipped: stats.skipped,
        replaced,
        backup,
    })
}

pub fn import_saves_prefix(
    data_dir: &Path,
    library: &Path,
    profile: &str,
    appid: u32,
    replace: bool,
    client_pid: Option<u32>,
) -> Result<ImportReport, SavesError> {
    let appid_text = appid.to_string();
    let source = resolve_source_prefix(library, &appid_text)?;
    let rules = CopyRules::default();
    import_prefix_at(
        data_dir,
        profile,
        "steam",
        &appid_text,
        &source,
        &["compatdata".to_string()],
        &appid_text,
        replace,
        client_pid,
        &rules,
        None,
    )
}

pub fn import_local_saves_prefix(
    data_dir: &Path,
    profile: &str,
    game_id: &str,
    from: &Path,
    replace: bool,
    client_pid: Option<u32>,
) -> Result<ImportReport, SavesError> {
    import_local_saves_prefix_with_options(
        data_dir, profile, game_id, from, replace, client_pid, None,
    )
}

pub fn import_local_saves_prefix_with_options(
    data_dir: &Path,
    profile: &str,
    game_id: &str,
    from: &Path,
    replace: bool,
    client_pid: Option<u32>,
    options: Option<&PrefixCopyOptions>,
) -> Result<ImportReport, SavesError> {
    crate::local_game::validate_game_id(game_id)
        .map_err(|_| SavesError::InvalidGameId(crate::text::bounded_echo(game_id, 32)))?;
    if !from.is_absolute() {
        return Err(SavesError::InvalidPath(format!(
            "local game prefix path must be absolute: '{}'",
            from.display()
        )));
    }
    if from
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err(SavesError::InvalidPath(format!(
            "local game prefix path must not contain '..': '{}'",
            from.display()
        )));
    }
    let meta = match fs::symlink_metadata(from) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(SavesError::PcSavesMissing {
                source: "local".to_string(),
                id: game_id.to_string(),
            })
        }
        Err(err) => return Err(io_error("cannot inspect local game prefix", err)),
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(SavesError::InvalidPath(format!(
            "local game prefix is not a real directory: '{}'",
            from.display()
        )));
    }
    let pfx = from.join("pfx");
    let pfx_meta = match fs::symlink_metadata(&pfx) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(SavesError::InvalidPath(format!(
                "local game prefix '{}' does not contain a Proton 'pfx' directory",
                from.display()
            )))
        }
        Err(err) => return Err(io_error("cannot inspect local game pfx", err)),
    };
    if pfx_meta.file_type().is_symlink() || !pfx_meta.is_dir() {
        return Err(SavesError::InvalidPath(format!(
            "local game prefix '{}' pfx is not a real directory",
            from.display()
        )));
    }
    let rules = CopyRules::from_options(options)?;
    import_prefix_at(
        data_dir,
        profile,
        "local",
        game_id,
        from,
        &["local".to_string(), game_id.to_string()],
        "compatdata",
        replace,
        client_pid,
        &rules,
        None,
    )
}

fn real_candidate_dir(path: &Path) -> bool {
    matches!(
        fs::symlink_metadata(path),
        Ok(meta) if !meta.file_type().is_symlink() && meta.is_dir()
    )
}

fn valid_local_pc_candidate(library: &Path, prefix: &Path) -> bool {
    let compat = library.join("compatdata");
    if !real_candidate_dir(&compat) || prefix.parent() != Some(compat.as_path()) {
        return false;
    }
    real_candidate_dir(prefix) && real_candidate_dir(&prefix.join("pfx"))
}

fn lower_relative_components(relative: &Path) -> Vec<String> {
    relative
        .components()
        .filter_map(|component| match component {
            std::path::Component::Normal(value) => value.to_str().map(str::to_ascii_lowercase),
            _ => None,
        })
        .collect()
}

fn is_user_data_file(relative: &Path) -> bool {
    let parts = lower_relative_components(relative);
    parts.len() >= 4 && parts[0] == "pfx" && parts[1] == "drive_c" && parts[2] == "users"
}

/// Paths Proton rewrites on prefix updates or uses as scratch space under
/// `drive_c/users`; they say nothing about when the person last played.
fn is_proton_rewritten_user_path(relative: &Path) -> bool {
    let parts = lower_relative_components(relative);
    parts.iter().skip(3).any(|part| {
        matches!(
            part.as_str(),
            "temp"
                | "temporary internet files"
                | "inetcache"
                | "inetcookies"
                | "crashdumps"
                | "webcache"
        )
    })
}

fn inspect_prefix_candidate(
    prefix: &Path,
    rules: &CopyRules,
) -> Result<(u64, Option<u64>), SavesError> {
    const MAX_TREE_DEPTH: usize = 256;
    const MAX_TREE_ENTRIES: usize = 20_000;
    let meta = fs::symlink_metadata(prefix)
        .map_err(|err| io_error(format!("cannot inspect '{}'", prefix.display()), err))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(SavesError::InvalidPath(format!(
            "source prefix is not a real directory: '{}'",
            prefix.display()
        )));
    }
    let mtime_secs = |meta: &fs::Metadata| -> Option<u64> {
        meta.modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_secs())
    };
    let mut total = 0u64;
    let mut latest: Option<u64> = None;
    let mut seen_entries = 0usize;
    let mut stack = vec![(prefix.to_path_buf(), PathBuf::new(), 0usize)];
    while let Some((path, relative, depth)) = stack.pop() {
        if depth > MAX_TREE_DEPTH {
            return Err(SavesError::InvalidPath(
                "source prefix directory tree is too deep".to_string(),
            ));
        }
        let entries = fs::read_dir(&path)
            .map_err(|err| io_error(format!("cannot read '{}'", path.display()), err))?;
        for entry in entries {
            seen_entries += 1;
            if seen_entries > MAX_TREE_ENTRIES {
                return Err(SavesError::InvalidPath(format!(
                    "source prefix directory tree has more than {MAX_TREE_ENTRIES} entries"
                )));
            }
            let entry = entry.map_err(|err| io_error("cannot read directory entry", err))?;
            let entry_path = entry.path();
            let child_rel = relative.join(entry.file_name());
            if rules.skips_game(&child_rel) || rules.skips_steam_client(&child_rel) {
                continue;
            }
            let meta = fs::symlink_metadata(&entry_path).map_err(|err| {
                io_error(format!("cannot inspect '{}'", entry_path.display()), err)
            })?;
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                if rules.skips_users(&child_rel) {
                    continue;
                }
                stack.push((entry_path, child_rel, depth + 1));
            } else if meta.is_file() {
                total = total.saturating_add(meta.len());
                if is_user_data_file(&child_rel) && !is_proton_rewritten_user_path(&child_rel) {
                    if let Some(secs) = mtime_secs(&meta) {
                        latest = Some(latest.map_or(secs, |current| current.max(secs)));
                    }
                }
            }
        }
    }
    Ok((total, latest))
}

/// Read-only PC prefix candidates for a configured local game: the game
/// folder's own Steam prefix (layout) and matching Steam non-Steam shortcut
/// prefixes. Each candidate must be a real directory with a real `pfx`.
fn local_pc_candidates(
    library: &Path,
    game: &crate::config::LocalGame,
) -> Result<Vec<PcPrefixCandidate>, SavesError> {
    let library = crate::config::resolved_home(library);
    let prefix_game = crate::local_game::prefix_installed_game_info_for(&library, &game.dir)
        .ok()
        .flatten();
    let options = prefix_game
        .as_ref()
        .map(|info| PrefixCopyOptions::for_import(&info.relative_dir, &game.id));
    let rules = match options.as_ref() {
        Some(options) => CopyRules::from_options(Some(options))?,
        None => CopyRules::default(),
    };
    let mut seen = BTreeSet::new();
    let mut candidates = Vec::new();
    let mut add = |prefix: PathBuf, origin: &str| -> Result<(), SavesError> {
        if !valid_local_pc_candidate(&library, &prefix) {
            return Ok(());
        }
        let canonical = fs::canonicalize(&prefix).unwrap_or(prefix);
        if !seen.insert(canonical.clone()) {
            return Ok(());
        }
        let (size, last_used) = match inspect_prefix_candidate(&canonical, &rules) {
            Ok((size, last_used)) => (Some(size), last_used),
            Err(_) => (None, None),
        };
        candidates.push(PcPrefixCandidate {
            from: canonical,
            origin: origin.to_string(),
            last_used,
            size,
        });
        Ok(())
    };
    if let Some(info) = prefix_game {
        add(info.prefix_dir, "layout")?;
    }
    for prefix in crate::game_detect::shortcut_prefix_candidates_for_game(&library, game) {
        add(prefix, "shortcut")?;
    }
    candidates.sort_by(|a, b| {
        a.from
            .display()
            .to_string()
            .cmp(&b.from.display().to_string())
    });
    Ok(candidates)
}

/// Resolve the single PC prefix to import for a local game. More than one
/// distinct candidate is refused as ambiguous rather than guessed.
pub fn resolve_local_pc_prefix(
    library: &Path,
    game: &crate::config::LocalGame,
) -> Result<PathBuf, SavesError> {
    let candidates = local_pc_candidates(library, game)?;
    match candidates.len() {
        0 => Err(SavesError::PcSavesMissing {
            source: "local".to_string(),
            id: game.id.clone(),
        }),
        1 => Ok(candidates.into_iter().next().expect("one candidate").from),
        _ => Err(SavesError::AmbiguousLocal {
            id: game.id.clone(),
            candidates,
        }),
    }
}

pub fn list_profile_saves(
    data_dir: &Path,
    library: &Path,
    profile: &str,
    local_games: &[crate::config::LocalGame],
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
    let existing_root = open_existing_profile_root(data_dir, profile)?;
    let profile_exists = existing_root.is_some();
    if let Some(root) = &existing_root {
        // Read-only marker/legacy validation: a legacy layer or a
        // symlink/non-regular marker must not be reported as usable data.
        let _ = profile_marker_state_fd(root, profile)?;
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
            pc_status: None,
            pc_candidates: Vec::new(),
        });
    }
    // Local games: configured entries plus any valid local data folder that
    // still exists in the profile layer.
    let mut local_ids: BTreeSet<String> = local_games.iter().map(|game| game.id.clone()).collect();
    let local_root = lib_upper.join("local");
    let mut local_sizes: BTreeMap<String, u64> = BTreeMap::new();
    if profile_exists && inspect_existing_component(&local_root)?.is_some() {
        let entries = fs::read_dir(&local_root)
            .map_err(|err| io_error(format!("cannot read '{}'", local_root.display()), err))?;
        for entry in entries {
            let entry = entry.map_err(|err| io_error("cannot read directory entry", err))?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if crate::local_game::validate_game_id(name).is_err() {
                continue;
            }
            let game_dir = entry.path();
            let Ok(meta) = fs::symlink_metadata(&game_dir) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.is_dir() {
                continue;
            }
            let compat = game_dir.join("compatdata");
            let Ok(meta) = fs::symlink_metadata(&compat) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.is_dir() {
                continue;
            }
            local_ids.insert(name.to_string());
            local_sizes.insert(name.to_string(), tree_size_nofollow(&compat)?);
        }
    }
    for id in local_ids {
        let in_profile = local_sizes.contains_key(&id);
        let configured = local_games.iter().find(|game| game.id == id);
        let name = configured
            .map(|game| game.name.clone())
            .unwrap_or_else(|| format!("Local game {id}"));
        let candidates = configured
            .and_then(|game| local_pc_candidates(library, game).ok())
            .unwrap_or_default();
        let pc_status = match candidates.len() {
            0 => LocalPcStatus::None,
            1 => LocalPcStatus::Found,
            _ => LocalPcStatus::Ambiguous,
        };
        let pc_has_data = !candidates.is_empty();
        games.push(SavedGame {
            name,
            source: "local".to_string(),
            id: id.clone(),
            size: local_sizes.get(&id).copied().unwrap_or(0),
            in_profile,
            pc_has_data,
            pc_status: Some(pc_status),
            pc_candidates: candidates,
        });
    }
    Ok(SavesListing {
        profile: profile.to_string(),
        games,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    static NEXT: AtomicU32 = AtomicU32::new(0);

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "oc-saves-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Scratch(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn invalid_relative_game_folder_errors_before_copying() {
        let scratch = Scratch::new();
        let data_dir = scratch.0.join("data");
        let pc_prefix = scratch.0.join("pc/compatdata/4321");
        let users = pc_prefix.join("pfx/drive_c/users/steamuser");
        fs::create_dir_all(&users).unwrap();
        fs::write(users.join("save.dat"), b"private").unwrap();
        for invalid in [
            Path::new(""),
            Path::new("../escape"),
            Path::new("/absolute"),
        ] {
            let options = PrefixCopyOptions::for_import(invalid, "lego-party");
            assert!(matches!(
                precheck_prefix_seed(&data_dir, "a", "lego-party", &pc_prefix, invalid, None),
                Err(SavesError::InvalidPath(_))
            ));
            assert!(matches!(
                seed_prefix_for_game(
                    &data_dir,
                    "a",
                    "lego-party",
                    &pc_prefix,
                    invalid,
                    None,
                    None
                ),
                Err(SavesError::InvalidPath(_))
            ));
            assert!(matches!(
                import_local_saves_prefix_with_options(
                    &data_dir,
                    "a",
                    "lego-party",
                    &pc_prefix,
                    false,
                    None,
                    Some(&options),
                ),
                Err(SavesError::InvalidPath(_))
            ));
        }
        assert!(!data_dir.join("profiles/a").exists());
    }

    #[test]
    fn ensure_profile_root_propagates_fchmod_failure() {
        assert!(matches!(
            ensure_profile_root(Path::new("/proc/self/fd"), "tester"),
            Err(SavesError::Io { context, .. })
                if context.starts_with("cannot secure '/proc/self/fd'")
        ));
    }
}
