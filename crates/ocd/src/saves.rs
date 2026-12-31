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
    LegacyLayer {
        profile: String,
    },
    InsufficientSpace {
        required: u64,
        available: u64,
    },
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
    fn from_options(options: Option<&PrefixCopyOptions>) -> Self {
        let Some(options) = options else {
            return Self::default();
        };
        if !valid_relative_copy_path(&options.relative_dir) {
            return Self::default();
        }
        let game_rel = Path::new("pfx").join("drive_c").join(&options.relative_dir);
        Self {
            skip_game: Some(game_rel.clone()),
            skip_users_dir: options
                .skip_users
                .then(|| Path::new("pfx").join("drive_c").join("users")),
            link: Some((
                game_rel,
                PathBuf::from(format!("/games/{}", options.game_id)),
            )),
        }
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
    let rules = CopyRules::from_options(Some(&options));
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
) -> Result<ImportReport, SavesError> {
    let options = PrefixCopyOptions::for_seed(relative_dir, game_id);
    let rules = CopyRules::from_options(Some(&options));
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

fn sync_dir(path: &Path) -> Result<(), SavesError> {
    File::open(path)
        .and_then(|dir| dir.sync_all())
        .map_err(|err| io_error(format!("cannot sync directory '{}'", path.display()), err))
}

/// Flush the whole filesystem holding `path` (data and metadata), so a copied
/// tree is durable before it can replace the old prefix without one fsync per
/// file.
fn sync_filesystem(path: &Path) -> Result<(), SavesError> {
    #[cfg(target_os = "linux")]
    {
        let dir = File::open(path)
            .map_err(|err| io_error(format!("cannot open '{}' for sync", path.display()), err))?;
        let rc = unsafe { libc::syscall(libc::SYS_syncfs, dir.as_raw_fd()) };
        if rc != 0 {
            return Err(io_error(
                format!("cannot sync filesystem for '{}'", path.display()),
                io::Error::last_os_error(),
            ));
        }
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        Ok(())
    }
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

/// Match the image's `ls -A` legacy check for an old `<id>/compatdata` or
/// `<id>/shadercache`: any entry (including hidden ones) means legacy, an
/// empty directory (or a dangling symlink) does not.
fn old_profile_dir_has_data(path: &Path) -> Result<bool, SavesError> {
    match fs::symlink_metadata(path) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(io_error(
            format!("cannot inspect '{}'", path.display()),
            err,
        )),
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                match fs::read_dir(path) {
                    Ok(mut entries) => Ok(entries.next().is_some()),
                    Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
                    Err(err) if err.kind() == io::ErrorKind::NotADirectory => Ok(true),
                    Err(err) => Err(io_error(format!("cannot read '{}'", path.display()), err)),
                }
            } else if meta.is_dir() {
                let mut entries = fs::read_dir(path)
                    .map_err(|err| io_error(format!("cannot read '{}'", path.display()), err))?;
                Ok(entries.next().is_some())
            } else {
                Ok(true)
            }
        }
    }
}

/// Validate the profile format marker without following symlinks. Returns
/// Present for an existing regular marker, Absent for a fresh profile (no
/// layer, an empty lib-upper and empty/missing old compatdata/shadercache),
/// and refuses a symlink/non-regular marker or a non-empty legacy lib-upper
/// without the marker.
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
    for old in ["compatdata", "shadercache"] {
        if old_profile_dir_has_data(&profile_dir.join(old))? {
            return Err(SavesError::LegacyLayer {
                profile: profile.to_string(),
            });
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

fn measure_source_tree(root: &Path, rules: &CopyRules) -> Result<u64, SavesError> {
    let meta = fs::symlink_metadata(root)
        .map_err(|err| io_error(format!("cannot inspect '{}'", root.display()), err))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(SavesError::InvalidPath(format!(
            "source prefix is not a real directory: '{}'",
            root.display()
        )));
    }
    fn walk(
        path: &Path,
        relative: &Path,
        total: &mut u64,
        rules: &CopyRules,
    ) -> Result<(), SavesError> {
        let entries = fs::read_dir(path)
            .map_err(|err| io_error(format!("cannot read '{}'", path.display()), err))?;
        for entry in entries {
            let entry = entry.map_err(|err| io_error("cannot read directory entry", err))?;
            let entry_path = entry.path();
            let child_rel = relative.join(entry.file_name());
            if rules.skips_game(&child_rel) {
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
                walk(&entry_path, &child_rel, total, rules)?;
            } else if meta.is_file() {
                *total = total.saturating_add(meta.len());
            }
        }
        Ok(())
    }
    let mut total = 0;
    walk(root, Path::new(""), &mut total, rules)?;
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

fn entry_inode(path: &Path) -> Result<Option<u64>, SavesError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta.ino())),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(io_error(
            format!("cannot inspect '{}'", path.display()),
            err,
        )),
    }
}

fn write_swap_marker(marker: &Path, text: &str) -> Result<(), SavesError> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(marker)
        .map_err(|err| {
            io_error(
                format!("cannot write import marker '{}'", marker.display()),
                err,
            )
        })?;
    file.write_all(text.as_bytes()).map_err(|err| {
        io_error(
            format!("cannot write import marker '{}'", marker.display()),
            err,
        )
    })?;
    file.sync_all().map_err(|err| {
        io_error(
            format!("cannot sync import marker '{}'", marker.display()),
            err,
        )
    })?;
    Ok(())
}

fn preserve_ambiguous_prefix(
    compatdata: &Path,
    appid: &str,
    path: &Path,
) -> Result<(), SavesError> {
    let alternate = unique_backup_path(compatdata, appid)?;
    fs::rename(path, &alternate)
        .map_err(|err| io_error(format!("cannot preserve '{}'", path.display()), err))
}

fn recover_swap(compatdata: &Path, appid: &str) -> Result<(), SavesError> {
    let marker = swap_marker_path(compatdata, appid);
    let meta = match fs::symlink_metadata(&marker) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(io_error("cannot inspect import marker", err)),
    };
    if meta.file_type().is_symlink() {
        fs::remove_file(&marker).map_err(|err| io_error("cannot remove invalid marker", err))?;
        sync_dir(compatdata)?;
        return Ok(());
    }
    if !meta.is_file() {
        return Err(SavesError::InvalidPath(format!(
            "import marker '{}' is not a regular file",
            marker.display()
        )));
    }
    let parsed = if meta.len() > 4096 {
        None
    } else {
        let bytes = fs::read(&marker).map_err(|err| io_error("cannot read import marker", err))?;
        std::str::from_utf8(&bytes)
            .ok()
            .and_then(|text| parse_swap_marker(text, appid))
    };
    let Some(parsed) = parsed else {
        fs::remove_file(&marker).map_err(|err| io_error("cannot remove invalid marker", err))?;
        sync_dir(compatdata)?;
        return Ok(());
    };
    let temp = compatdata.join(&parsed.temp_name);
    let backup = compatdata.join(&parsed.backup_name);
    let final_path = compatdata.join(appid);
    let temp_inode = entry_inode(&temp)?;
    let final_inode = entry_inode(&final_path)?;
    let backup_inode = entry_inode(&backup)?;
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
                // RENAME_EXCHANGE installed the complete new prefix; the old
                // prefix lives at the temp name. Move it to the backup name
                // rather than deleting it.
                let destination = if backup_inode.is_some() {
                    unique_backup_path(compatdata, appid)?
                } else {
                    backup.clone()
                };
                fs::rename(&temp, &destination)
                    .map_err(|err| io_error("cannot recover moved old prefix", err))?;
            } else {
                // Exchange did not happen (or final vanished): keep old data
                // at its final name.
                fs::rename(&temp, &final_path)
                    .map_err(|err| io_error("cannot restore old prefix", err))?;
            }
            changed = true;
        } else if final_inode.is_none() && backup_is_old {
            // Fallback rename moved the old prefix to backup before failing;
            // restore it, and delete temp only with positive proof it is the
            // recorded staged new copy.
            fs::rename(&backup, &final_path)
                .map_err(|err| io_error("cannot restore old prefix", err))?;
            if temp_is_new {
                remove_entry_nofollow(&temp)?;
            } else {
                preserve_ambiguous_prefix(compatdata, appid, &temp)?;
            }
            changed = true;
        } else if final_inode.is_some() {
            if final_is_old && temp_is_new {
                // Positive proof: final is the recorded old prefix and temp is
                // the recorded staged new copy (not the old inode).
                remove_entry_nofollow(&temp)?;
            } else {
                preserve_ambiguous_prefix(compatdata, appid, &temp)?;
            }
            changed = true;
        } else {
            // Nothing is proven to be the old prefix or a disposable new copy;
            // preserve temp instead of deleting something that might matter.
            preserve_ambiguous_prefix(compatdata, appid, &temp)?;
            changed = true;
        }
    } else if final_inode.is_none() && backup_is_old {
        fs::rename(&backup, &final_path)
            .map_err(|err| io_error("cannot restore old prefix", err))?;
        changed = true;
    }
    if changed {
        sync_dir(compatdata)?;
    }
    fs::remove_file(&marker).map_err(|err| io_error("cannot remove import marker", err))?;
    sync_dir(compatdata)?;
    Ok(())
}

fn cleanup_stale_temps(compatdata: &Path, appid: &str) -> Result<(), SavesError> {
    recover_swap(compatdata, appid)?;
    let entries: Vec<PathBuf> = fs::read_dir(compatdata)
        .map_err(|err| io_error(format!("cannot read '{}'", compatdata.display()), err))?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| io_error("cannot read directory entry", err))?;
    let mut changed = false;
    for path in entries {
        let name = path.file_name().and_then(|name| name.to_str());
        let Some(name) = name else {
            continue;
        };
        match classify_import_sibling(name, appid) {
            Some(true) => {
                // Only unfinished new copies use the `-new-` token and they are
                // never passed to an exchange, so they cannot hold old data.
                remove_entry_nofollow(&path)?;
                changed = true;
            }
            Some(false) => {
                // Staged/legacy sibling without a usable marker: after an
                // exchange this could be the only copy of the old prefix.
                let alternate = unique_backup_path(compatdata, appid)?;
                fs::rename(&path, &alternate).map_err(|err| {
                    io_error(
                        format!(
                            "cannot preserve ambiguous import leftover '{}'",
                            path.display()
                        ),
                        err,
                    )
                })?;
                changed = true;
            }
            None => {}
        }
    }
    if changed {
        sync_dir(compatdata)?;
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
            ".oc-import-{appid}-new-{}-{stamp}-{attempt}",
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

/// Give a complete, durable new copy its `-ready-` name, the only kind of
/// temp the swap protocol may exchange with the final prefix.
fn stage_temp_dir(compatdata: &Path, appid: &str, temp: &Path) -> Result<PathBuf, SavesError> {
    for attempt in 0..100u32 {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = compatdata.join(format!(
            ".oc-import-{appid}-ready-{}-{stamp}-{attempt}",
            std::process::id()
        ));
        match fs::symlink_metadata(&path) {
            Ok(_) => continue,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                fs::rename(temp, &path).map_err(|err| {
                    io_error(
                        format!("cannot stage temporary import '{}'", path.display()),
                        err,
                    )
                })?;
                return Ok(path);
            }
            Err(err) => {
                return Err(io_error(
                    format!("cannot inspect '{}'", path.display()),
                    err,
                ))
            }
        }
    }
    Err(SavesError::Io {
        context: "cannot stage temporary import directory".to_string(),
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
        let source = entry.path();
        let child_rel = relative_dir.join(entry.file_name());
        if rules.skips_game(&child_rel) {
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
                )?;
            }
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
    path: Option<PathBuf>,
    armed: bool,
}

impl ImportTempGuard {
    fn new(path: PathBuf) -> Self {
        Self {
            path: Some(path),
            armed: true,
        }
    }

    fn set_path(&mut self, path: PathBuf) {
        self.path = Some(path);
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for ImportTempGuard {
    fn drop(&mut self) {
        if self.armed {
            if let Some(path) = &self.path {
                let _ = remove_entry_nofollow(path);
            }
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
) -> Result<ImportReport, SavesError> {
    let excluded = excluded_import_pids(client_pid);
    if prefix_in_use(source, &excluded) {
        return Err(SavesError::PrefixInUse {
            source: source_name.to_string(),
            id: game_id.to_string(),
        });
    }
    let required = measure_source_tree(source, rules)?;

    // Validate existing destination components and the format marker before
    // creating or cleaning anything; a symlink anywhere in the destination
    // chain is refused, and a legacy layer is never blessed with a marker.
    let profiles_dir = data_dir.join("profiles");
    let profile_dir = profiles_dir.join(profile);
    let lib_upper = profile_dir.join("lib-upper");
    let mut dest_parent = lib_upper.clone();
    let mut checked_paths = vec![
        data_dir.to_path_buf(),
        profiles_dir.clone(),
        profile_dir.clone(),
        lib_upper.clone(),
    ];
    for component in extra_dest_components {
        dest_parent = dest_parent.join(component);
        checked_paths.push(dest_parent.clone());
    }
    let mut dest_existed = false;
    for path in &checked_paths {
        let existed = inspect_existing_component(path)?.is_some();
        if path == &dest_parent {
            dest_existed = existed;
        }
    }
    let _ = profile_marker_state(&profile_dir, profile)?;
    let final_path = dest_parent.join(entry_name);
    // Recover/clean stale temporary siblings from an interrupted copy before
    // deciding whether existing profile data must be refused.
    if dest_existed {
        cleanup_stale_temps(&dest_parent, entry_name)?;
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
    // An empty destination directory left by a profile pick is not a save;
    // import into it without requiring --replace.
    if old_exists && !replace {
        let meta = fs::symlink_metadata(&final_path)
            .map_err(|err| io_error(format!("cannot inspect '{}'", final_path.display()), err))?;
        let is_empty_real_dir = !meta.file_type().is_symlink()
            && meta.is_dir()
            && fs::read_dir(&final_path)
                .map(|mut entries| entries.next().is_none())
                .unwrap_or(false);
        if is_empty_real_dir {
            fs::remove_dir(&final_path).map_err(|err| {
                io_error(
                    format!(
                        "cannot remove empty pick directory '{}'",
                        final_path.display()
                    ),
                    err,
                )
            })?;
        } else {
            return Err(SavesError::AlreadyPresent {
                profile: profile.to_string(),
                source: source_name.to_string(),
                id: game_id.to_string(),
            });
        }
    }

    let probe_dir = if dest_existed {
        dest_parent.clone()
    } else {
        let mut probe = dest_parent.clone();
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
    let _ = ensure_profile_layout(data_dir, profile)?;
    // Recompute the destination path from the profile directory.
    let mut dest_base = profile_dir.join("lib-upper");
    for component in extra_dest_components {
        dest_base = dest_base.join(component);
        ensure_private_dir_strict(&dest_base)?;
    }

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
    let temp = create_temp_dir(&dest_base, entry_name)?;
    let mut guard = ImportTempGuard::new(temp.clone());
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
        &temp,
        &mut stats,
        &limits,
        rules,
        0,
    )?;
    create_copy_link(&temp, rules)?;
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
    if old_exists_now && !replace {
        return Err(SavesError::AlreadyPresent {
            profile: profile.to_string(),
            source: source_name.to_string(),
            id: game_id.to_string(),
        });
    }
    // Make the complete copied tree durable before it can replace old data.
    sync_filesystem(&dest_base)?;
    if old_exists_now {
        let backup_path = unique_backup_path(&dest_base, entry_name)?;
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
        let ready_temp = stage_temp_dir(&dest_base, entry_name, &temp)?;
        guard.set_path(ready_temp.clone());
        let new_meta = fs::symlink_metadata(&ready_temp).map_err(|err| {
            io_error(
                format!("cannot inspect staged import '{}'", ready_temp.display()),
                err,
            )
        })?;
        let temp_name = ready_temp
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let marker = swap_marker_path(&dest_base, entry_name);
        let marker_text = format!(
            "temp={temp_name}\nbackup={backup_name}\ndev={}\nino={}\nnew_ino={}\n",
            old_meta.dev(),
            old_meta.ino(),
            new_meta.ino()
        );
        if let Err(err) = write_swap_marker(&marker, &marker_text) {
            let _ = fs::remove_file(&marker);
            let _ = remove_entry_nofollow(&ready_temp);
            return Err(err);
        }
        // Marker file is fsynced; sync the directory to make the marker entry
        // and the staged rename durable before the exchange.
        sync_dir(&dest_base)?;
        // Recheck right before the swap: a game may have started while the
        // copy was in progress.
        if prefix_in_use(source, &excluded) {
            let _ = fs::remove_file(&marker);
            let _ = remove_entry_nofollow(&ready_temp);
            let _ = sync_dir(&dest_base);
            return Err(SavesError::PrefixInUse {
                source: source_name.to_string(),
                id: game_id.to_string(),
            });
        }
        guard.disarm();
        match rename_exchange(&ready_temp, &final_path) {
            Ok(()) => {
                // final now holds the new complete prefix; ready_temp holds the
                // old prefix. Make the exchange durable before moving old data.
                debug_pause("after-exchange")?;
                sync_dir(&dest_base)?;
                match fs::rename(&ready_temp, &backup_path) {
                    Ok(()) => {
                        sync_dir(&dest_base)?;
                        let _ = fs::remove_file(&marker);
                        let _ = sync_dir(&dest_base);
                        replaced = true;
                        backup = Some(backup_name);
                    }
                    Err(err) => {
                        if rename_exchange(&ready_temp, &final_path).is_err() {
                            // Leave the marker so the next import preserves the
                            // old prefix at its backup name.
                        } else {
                            sync_dir(&dest_base)?;
                            let _ = fs::remove_file(&marker);
                            let _ = sync_dir(&dest_base);
                            let _ = remove_entry_nofollow(&ready_temp);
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
                    let _ = sync_dir(&dest_base);
                    let _ = remove_entry_nofollow(&ready_temp);
                    return Err(io_error(
                        format!(
                            "cannot move existing prefix '{}' aside",
                            final_path.display()
                        ),
                        rename_err,
                    ));
                }
                sync_dir(&dest_base)?;
                match fs::rename(&ready_temp, &final_path) {
                    Ok(()) => {
                        sync_dir(&dest_base)?;
                        let _ = fs::remove_file(&marker);
                        let _ = sync_dir(&dest_base);
                        replaced = true;
                        backup = Some(backup_name);
                    }
                    Err(rename_err) => {
                        if fs::rename(&backup_path, &final_path).is_ok() {
                            let _ = sync_dir(&dest_base);
                            let _ = fs::remove_file(&marker);
                            let _ = sync_dir(&dest_base);
                            let _ = remove_entry_nofollow(&ready_temp);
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
                let _ = sync_dir(&dest_base);
                let _ = remove_entry_nofollow(&ready_temp);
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
            let _ = remove_entry_nofollow(&temp);
            let _ = sync_dir(&dest_base);
            return Err(SavesError::PrefixInUse {
                source: source_name.to_string(),
                id: game_id.to_string(),
            });
        }
        fs::rename(&temp, &final_path).map_err(|err| {
            io_error(
                format!("cannot install imported prefix '{}'", final_path.display()),
                err,
            )
        })?;
        guard.disarm();
        sync_dir(&dest_base)?;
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
    let rules = CopyRules::from_options(options);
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
    )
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
        let name = local_games
            .iter()
            .find(|game| game.id == id)
            .map(|game| game.name.clone())
            .unwrap_or_else(|| format!("Local game {id}"));
        games.push(SavedGame {
            name,
            source: "local".to_string(),
            id: id.clone(),
            size: local_sizes.get(&id).copied().unwrap_or(0),
            in_profile,
            pc_has_data: false,
        });
    }
    Ok(SavesListing {
        profile: profile.to_string(),
        games,
    })
}
