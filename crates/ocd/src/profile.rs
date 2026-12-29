use crate::config::{
    data_dir_from_env, homes_nested, load_config, resolved_home, validate_profile_against_host,
    validate_profile_id, validate_profile_name, Config, Profile,
};
use crate::error::OcdError;
use crate::store::{with_config_lock, write_config_atomic};
use std::ffi::{CString, OsString};
use std::fs;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

const DEFAULT_PROFILES_DIR: &str = "open-console-profiles";

pub struct AddedProfile {
    pub profile: Profile,
}

struct CreatedDir {
    parent: OwnedFd,
    name: CString,
    identity: Option<(libc::dev_t, libc::ino_t)>,
}

/// Removes only the empty directories this call created, in reverse order and
/// only if the entry is still the exact directory that was created.
pub(crate) struct HomeGuard {
    dirs: Vec<CreatedDir>,
    armed: bool,
}

impl HomeGuard {
    fn empty() -> Self {
        Self {
            dirs: Vec::new(),
            armed: true,
        }
    }

    pub(crate) fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for HomeGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        for dir in self.dirs.iter().rev() {
            let mut stat: libc::stat = unsafe { std::mem::zeroed() };
            let rc = unsafe {
                libc::fstatat(
                    dir.parent.as_raw_fd(),
                    dir.name.as_ptr(),
                    &mut stat,
                    libc::AT_SYMLINK_NOFOLLOW,
                )
            };
            let same = rc == 0
                && (stat.st_mode & libc::S_IFMT) == libc::S_IFDIR
                && match dir.identity {
                    Some((dev, ino)) => stat.st_dev == dev && stat.st_ino == ino,
                    None => stat.st_uid == crate::config::current_euid(),
                };
            if same {
                let removed = unsafe {
                    libc::unlinkat(
                        dir.parent.as_raw_fd(),
                        dir.name.as_ptr(),
                        libc::AT_REMOVEDIR,
                    )
                };
                if removed != 0 {
                    let err = io::Error::last_os_error();
                    if err.kind() != io::ErrorKind::NotFound {
                        eprintln!(
                            "ocd: warning: cannot remove empty default profile folder '{}': {err}",
                            dir.name.to_string_lossy()
                        );
                    }
                }
            }
        }
    }
}

pub(crate) struct PreparedProfile {
    pub profile: Profile,
    guard: HomeGuard,
}

impl PreparedProfile {
    pub(crate) fn disarm(&mut self) {
        self.guard.disarm();
    }
}

/// Validate a profile registration against the filesystem and the candidate
/// config, returning the profile entry without mutating `config`.
pub(crate) fn validate_profile_for_config(
    config: &Config,
    id: &str,
    name: &str,
    home: &Path,
) -> Result<Profile, OcdError> {
    validate_profile_id(id).map_err(OcdError::Failure)?;
    validate_profile_name(id, name).map_err(OcdError::Failure)?;
    if !home.is_absolute() {
        return Err(OcdError::failure(format!(
            "profile home must be an absolute path: '{}'",
            home.display()
        )));
    }
    match fs::metadata(home) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => {
            return Err(OcdError::failure(format!(
                "profile home is not a directory: '{}'",
                home.display()
            )))
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(OcdError::failure(format!(
                "profile home does not exist: '{}'",
                home.display()
            )))
        }
        Err(err) => {
            return Err(OcdError::failure(format!(
                "cannot access profile home '{}': {err}",
                home.display()
            )))
        }
    }
    let canonical = fs::canonicalize(home).map_err(|err| {
        OcdError::failure(format!(
            "cannot resolve profile home '{}': {err}",
            home.display()
        ))
    })?;
    if config.profiles.iter().any(|profile| profile.id == id) {
        return Err(OcdError::failure(format!("profile '{id}' already exists")));
    }
    for profile in &config.profiles {
        let existing = resolved_home(&profile.home);
        if existing == canonical {
            return Err(OcdError::failure(format!(
                "profile home '{}' is already used by profile '{}'",
                home.display(),
                profile.id
            )));
        }
        if homes_nested(&existing, &canonical) {
            return Err(OcdError::failure(format!(
                "profile home '{}' is nested with profile '{}' home '{}'",
                home.display(),
                profile.id,
                profile.home.display()
            )));
        }
    }
    validate_profile_against_host(config, id, home).map_err(OcdError::Failure)?;
    Ok(Profile {
        id: id.to_string(),
        name: name.to_string(),
        home: home.to_path_buf(),
    })
}

fn default_profile_home_path(id: &str) -> Result<PathBuf, OcdError> {
    let data_dir = data_dir_from_env()?;
    let parent = data_dir.parent().ok_or_else(|| {
        OcdError::failure(format!(
            "cannot determine a default profile home: ocd data directory '{}' has no parent",
            data_dir.display()
        ))
    })?;
    Ok(parent.join(DEFAULT_PROFILES_DIR).join(id))
}

fn validate_default_candidate(config: &Config, id: &str, home: &Path) -> Result<(), OcdError> {
    let resolved = resolved_home(home);
    for profile in &config.profiles {
        let existing = resolved_home(&profile.home);
        if existing == resolved {
            return Err(OcdError::failure(format!(
                "profile home '{}' is already used by profile '{}'",
                home.display(),
                profile.id
            )));
        }
        if homes_nested(&existing, &resolved) {
            return Err(OcdError::failure(format!(
                "profile home '{}' is nested with profile '{}' home '{}'",
                home.display(),
                profile.id,
                profile.home.display()
            )));
        }
    }
    validate_profile_against_host(config, id, home).map_err(OcdError::Failure)
}

fn dup_fd(fd: RawFd) -> io::Result<OwnedFd> {
    let new = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0) };
    if new < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(unsafe { OwnedFd::from_raw_fd(new) })
    }
}

fn open_dir_at(parent: RawFd, name: &CString) -> io::Result<OwnedFd> {
    let fd = unsafe {
        libc::openat(
            parent,
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }
}

fn stat_at(parent: RawFd, name: &CString) -> io::Result<libc::stat> {
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::fstatat(parent, name.as_ptr(), &mut stat, libc::AT_SYMLINK_NOFOLLOW) };
    if rc != 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(stat)
    }
}

fn fd_uid(fd: RawFd) -> io::Result<u32> {
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::fstat(fd, &mut stat) };
    if rc != 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(stat.st_uid)
    }
}

fn dir_is_empty(fd: RawFd) -> io::Result<bool> {
    let dup = dup_fd(fd)?;
    let raw = unsafe { libc::fdopendir(dup.as_raw_fd()) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    std::mem::forget(dup);
    let mut empty = true;
    loop {
        unsafe {
            *libc::__errno_location() = 0;
        }
        let entry = unsafe { libc::readdir(raw) };
        if entry.is_null() {
            let err = io::Error::last_os_error();
            if err.raw_os_error().unwrap_or(0) != 0 {
                unsafe {
                    libc::closedir(raw);
                }
                return Err(err);
            }
            break;
        }
        let name = unsafe { std::ffi::CStr::from_ptr((*entry).d_name.as_ptr()) };
        let bytes = name.to_bytes();
        if bytes != b"." && bytes != b".." {
            empty = false;
            break;
        }
    }
    unsafe {
        libc::closedir(raw);
    }
    Ok(empty)
}

fn component_open_error(
    parent: RawFd,
    name: &CString,
    target: &Path,
    component: &str,
    err: io::Error,
) -> OcdError {
    let is_symlink = match err.raw_os_error() {
        Some(libc::ELOOP) => true,
        Some(libc::ENOTDIR) => stat_at(parent, name)
            .map(|stat| (stat.st_mode & libc::S_IFMT) == libc::S_IFLNK)
            .unwrap_or(false),
        _ => false,
    };
    if is_symlink {
        return OcdError::failure(format!(
            "cannot use default profile home '{}': component '{}' is a symlink; symlink components are not followed",
            target.display(),
            component
        ));
    }
    match err.raw_os_error() {
        Some(libc::ENOTDIR) => OcdError::failure(format!(
            "cannot use default profile home '{}': component '{}' is not a directory",
            target.display(),
            component
        )),
        _ => OcdError::failure(format!(
            "cannot use default profile home '{}': cannot open '{}': {err}",
            target.display(),
            component
        )),
    }
}

fn ensure_default_profile_home(target: &Path) -> Result<(PathBuf, HomeGuard), OcdError> {
    let mut names: Vec<OsString> = Vec::new();
    for component in target.components() {
        match component {
            Component::RootDir | Component::CurDir => {}
            Component::Normal(name) => names.push(name.to_os_string()),
            Component::ParentDir => {
                return Err(OcdError::failure(format!(
                    "cannot use default profile home '{}': path contains '..'",
                    target.display()
                )))
            }
            Component::Prefix(_) => {
                return Err(OcdError::failure(format!(
                    "cannot use default profile home '{}': unsupported path prefix",
                    target.display()
                )))
            }
        }
    }
    if !target.is_absolute() || names.len() < 2 {
        return Err(OcdError::failure(format!(
            "cannot use default profile home '{}': expected an absolute path",
            target.display()
        )));
    }
    let root_index = names.len() - 2;
    let mut guard = HomeGuard::empty();
    let root_name = CString::new("/").expect("root path has no nul");
    let fd = unsafe {
        libc::open(
            root_name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(OcdError::failure(format!(
            "cannot use default profile home '{}': cannot open '/': {}",
            target.display(),
            io::Error::last_os_error()
        )));
    }
    let mut current = unsafe { OwnedFd::from_raw_fd(fd) };

    for (index, name) in names.iter().enumerate() {
        let is_root = index == root_index;
        let is_target = index + 1 == names.len();
        let cname = CString::new(name.as_bytes()).map_err(|_| {
            OcdError::failure(format!(
                "cannot use default profile home '{}': invalid path component",
                target.display()
            ))
        })?;
        let label = name.to_string_lossy().into_owned();
        let mut created = false;
        let mut attempts = 0;
        let dir = loop {
            attempts += 1;
            let parent = dup_fd(current.as_raw_fd()).map_err(|err| {
                OcdError::failure(format!(
                    "cannot use default profile home '{}': cannot keep parent of '{}': {err}",
                    target.display(),
                    label
                ))
            })?;
            let rc = unsafe { libc::mkdirat(current.as_raw_fd(), cname.as_ptr(), 0o700) };
            if rc == 0 {
                created = true;
                guard.dirs.push(CreatedDir {
                    parent,
                    name: cname.clone(),
                    identity: None,
                });
                let stat = stat_at(current.as_raw_fd(), &cname).map_err(|err| {
                    OcdError::failure(format!(
                        "cannot use default profile home '{}': cannot inspect '{}': {err}",
                        target.display(),
                        label
                    ))
                })?;
                if let Some(entry) = guard.dirs.last_mut() {
                    entry.identity = Some((stat.st_dev, stat.st_ino));
                }
                match open_dir_at(current.as_raw_fd(), &cname) {
                    Ok(dir) => break dir,
                    Err(err) => {
                        return Err(component_open_error(
                            current.as_raw_fd(),
                            &cname,
                            target,
                            &label,
                            err,
                        ))
                    }
                }
            }
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::AlreadyExists {
                match open_dir_at(current.as_raw_fd(), &cname) {
                    Ok(dir) => break dir,
                    Err(open_err) if open_err.kind() == io::ErrorKind::NotFound && attempts < 4 => {
                        continue
                    }
                    Err(open_err) => {
                        return Err(component_open_error(
                            current.as_raw_fd(),
                            &cname,
                            target,
                            &label,
                            open_err,
                        ))
                    }
                }
            }
            return Err(OcdError::failure(format!(
                "cannot create default profile home '{}': cannot create directory '{}': {err}",
                target.display(),
                label
            )));
        };
        if created {
            let rc = unsafe { libc::fchmod(dir.as_raw_fd(), 0o700) };
            if rc != 0 {
                return Err(OcdError::failure(format!(
                    "cannot set permissions on default profile folder '{}': {}",
                    target.display(),
                    io::Error::last_os_error()
                )));
            }
        }
        let uid = fd_uid(dir.as_raw_fd()).map_err(|err| {
            OcdError::failure(format!(
                "cannot inspect default profile folder '{}': {err}",
                target.display()
            ))
        })?;
        if (is_root || is_target) && uid != crate::config::current_euid() {
            return Err(OcdError::failure(format!(
                "default profile folder '{}' is not owned by the current user",
                target.display()
            )));
        }
        if is_target {
            if !created {
                let empty = dir_is_empty(dir.as_raw_fd()).map_err(|err| {
                    OcdError::failure(format!(
                        "cannot inspect default profile folder '{}': {err}",
                        target.display()
                    ))
                })?;
                if !empty {
                    return Err(OcdError::failure(format!(
                        "default profile home '{}' already exists and is not empty; pass it explicitly as home (--home) if you want to use it",
                        target.display()
                    )));
                }
            }
            return Ok((target.to_path_buf(), guard));
        }
        current = dir;
    }
    Err(OcdError::failure(format!(
        "cannot use default profile home '{}'",
        target.display()
    )))
}

/// Validate a profile registration and, when `home` is absent, create or
/// reuse its private default folder. The returned guard removes only empty
/// directories created by this call unless it is disarmed after a successful
/// config write.
pub(crate) fn prepare_profile(
    config: &Config,
    id: &str,
    name: &str,
    home: Option<&Path>,
) -> Result<PreparedProfile, OcdError> {
    match home {
        Some(home) => {
            let profile = validate_profile_for_config(config, id, name, home)?;
            Ok(PreparedProfile {
                profile,
                guard: HomeGuard::empty(),
            })
        }
        None => {
            validate_profile_id(id).map_err(OcdError::Failure)?;
            validate_profile_name(id, name).map_err(OcdError::Failure)?;
            if config.profiles.iter().any(|profile| profile.id == id) {
                return Err(OcdError::failure(format!("profile '{id}' already exists")));
            }
            let candidate = default_profile_home_path(id)?;
            if !candidate.is_absolute() {
                return Err(OcdError::failure(format!(
                    "profile home must be an absolute path: '{}'",
                    candidate.display()
                )));
            }
            validate_default_candidate(config, id, &candidate)?;
            let (home, guard) = ensure_default_profile_home(&candidate)?;
            let profile = validate_profile_for_config(config, id, name, &home)?;
            Ok(PreparedProfile { profile, guard })
        }
    }
}

/// Register a profile, in place. Never copies, moves or writes to an existing
/// home directory. When `home` is absent, creates or safely reuses the
/// default folder and removes it again if the registration cannot be written.
pub fn add_profile(
    config_path: &Path,
    id: &str,
    name: &str,
    home: Option<&Path>,
) -> Result<AddedProfile, OcdError> {
    with_config_lock(config_path, || -> Result<AddedProfile, OcdError> {
        let mut config = load_config(config_path)?;
        let mut prepared = prepare_profile(&config, id, name, home)?;
        config.profiles.push(prepared.profile.clone());
        config.validate().map_err(|message| {
            OcdError::failure(format!(
                "invalid config {}: {message}",
                config_path.display()
            ))
        })?;
        write_config_atomic(config_path, &config)?;
        prepared.disarm();
        Ok(AddedProfile {
            profile: prepared.profile,
        })
    })
}
