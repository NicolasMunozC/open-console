//! Directory-descriptor helpers for operations below a trusted root.
//!
//! Every traversal opens one component at a time with `openat(O_NOFOLLOW |
//! O_DIRECTORY)`, so a symlink swapped into the path by another process is
//! refused instead of followed. Renames and removals operate on entries of an
//! already opened directory descriptor.

use crate::saves::SavesError;
use std::ffi::{CStr, CString, OsStr, OsString};
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

fn err_io(context: impl Into<String>, err: io::Error) -> SavesError {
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

fn c_name(name: &OsStr) -> Result<CString, SavesError> {
    CString::new(name.as_bytes())
        .map_err(|_| SavesError::InvalidPath("path contains NUL".to_string()))
}

fn c_str(name: &str) -> Result<CString, SavesError> {
    CString::new(name).map_err(|_| SavesError::InvalidPath("path contains NUL".to_string()))
}

fn not_a_dir(path: &Path) -> SavesError {
    SavesError::InvalidPath(format!("'{}' is not a real directory", path.display()))
}

pub(crate) struct DirFd {
    fd: OwnedFd,
    pub(crate) path: PathBuf,
}

impl DirFd {
    fn from_raw(fd: RawFd, path: PathBuf) -> Self {
        Self {
            fd: unsafe { OwnedFd::from_raw_fd(fd) },
            path,
        }
    }

    pub(crate) fn raw(&self) -> RawFd {
        self.fd.as_raw_fd()
    }

    pub(crate) fn try_clone(&self) -> Result<Self, SavesError> {
        let fd = unsafe { libc::fcntl(self.raw(), libc::F_DUPFD_CLOEXEC, 0) };
        if fd < 0 {
            return Err(err_io(
                format!("cannot duplicate directory '{}'", self.path.display()),
                io::Error::last_os_error(),
            ));
        }
        Ok(Self::from_raw(fd, self.path.clone()))
    }

    pub(crate) fn open_path(path: &Path) -> Result<Self, SavesError> {
        let cpath = c_name(path.as_os_str())?;
        let fd = unsafe {
            libc::open(
                cpath.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            )
        };
        if fd < 0 {
            let err = io::Error::last_os_error();
            if matches!(err.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR)) {
                return Err(not_a_dir(path));
            }
            return Err(err_io(format!("cannot open '{}'", path.display()), err));
        }
        Ok(Self::from_raw(fd, path.to_path_buf()))
    }

    fn child_path(&self, name: &OsStr) -> PathBuf {
        self.path.join(name)
    }

    pub(crate) fn open_dir(&self, name: &str) -> Result<Self, SavesError> {
        let cname = c_str(name)?;
        let child_path = self.child_path(OsStr::new(name));
        let fd = unsafe {
            libc::openat(
                self.raw(),
                cname.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            )
        };
        if fd < 0 {
            let err = io::Error::last_os_error();
            if matches!(err.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR)) {
                return Err(not_a_dir(&child_path));
            }
            return Err(err_io(
                format!("cannot open '{}'", child_path.display()),
                err,
            ));
        }
        Ok(Self::from_raw(fd, child_path))
    }

    pub(crate) fn open_optional_dir(&self, name: &str) -> Result<Option<Self>, SavesError> {
        let cname = c_str(name)?;
        let child_path = self.child_path(OsStr::new(name));
        let fd = unsafe {
            libc::openat(
                self.raw(),
                cname.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            )
        };
        if fd < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::NotFound {
                return Ok(None);
            }
            if matches!(err.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR)) {
                return Err(not_a_dir(&child_path));
            }
            return Err(err_io(
                format!("cannot open '{}'", child_path.display()),
                err,
            ));
        }
        Ok(Some(Self::from_raw(fd, child_path)))
    }

    pub(crate) fn ensure_dir(&self, name: &str, mode: u32) -> Result<Self, SavesError> {
        let cname = c_str(name)?;
        let child_path = self.child_path(OsStr::new(name));
        let mut created = false;
        let rc = unsafe { libc::mkdirat(self.raw(), cname.as_ptr(), mode) };
        if rc == 0 {
            created = true;
        } else {
            let err = io::Error::last_os_error();
            if err.kind() != io::ErrorKind::AlreadyExists {
                return Err(err_io(
                    format!("cannot create '{}'", child_path.display()),
                    err,
                ));
            }
        }
        let fd = unsafe {
            libc::openat(
                self.raw(),
                cname.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            )
        };
        if fd < 0 {
            let err = io::Error::last_os_error();
            if matches!(err.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR)) {
                return Err(not_a_dir(&child_path));
            }
            return Err(err_io(
                format!("cannot open '{}'", child_path.display()),
                err,
            ));
        }
        let dir = Self::from_raw(fd, child_path);
        let rc = unsafe { libc::fchmod(dir.raw(), mode) };
        if rc != 0 {
            return Err(err_io(
                format!("cannot secure '{}'", dir.path.display()),
                io::Error::last_os_error(),
            ));
        }
        if created {
            sync_dir_fd(self)?;
        }
        Ok(dir)
    }

    pub(crate) fn fstat_at(&self, name: &OsStr) -> Result<Option<libc::stat>, SavesError> {
        let cname = c_name(name)?;
        let mut stat: libc::stat = unsafe { std::mem::zeroed() };
        let rc = unsafe {
            libc::fstatat(
                self.raw(),
                cname.as_ptr(),
                &mut stat,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if rc == 0 {
            return Ok(Some(stat));
        }
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::NotFound {
            Ok(None)
        } else {
            Err(err_io(
                format!("cannot inspect '{}'", self.child_path(name).display()),
                err,
            ))
        }
    }

    pub(crate) fn read_entry_names(&self) -> Result<Vec<OsString>, SavesError> {
        let dup = unsafe { libc::fcntl(self.raw(), libc::F_DUPFD_CLOEXEC, 0) };
        if dup < 0 {
            return Err(err_io(
                format!("cannot read '{}'", self.path.display()),
                io::Error::last_os_error(),
            ));
        }
        let dir = unsafe { libc::fdopendir(dup) };
        if dir.is_null() {
            let err = io::Error::last_os_error();
            unsafe { libc::close(dup) };
            return Err(err_io(
                format!("cannot read '{}'", self.path.display()),
                err,
            ));
        }
        let mut names = Vec::new();
        loop {
            #[cfg(target_os = "linux")]
            unsafe {
                *libc::__errno_location() = 0;
            }
            let entry = unsafe { libc::readdir(dir) };
            if entry.is_null() {
                let err = io::Error::last_os_error();
                unsafe { libc::closedir(dir) };
                if err.raw_os_error().unwrap_or(0) == 0 {
                    break;
                }
                return Err(err_io(
                    format!("cannot read '{}'", self.path.display()),
                    err,
                ));
            }
            let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
            let bytes = name.to_bytes();
            if bytes == b"." || bytes == b".." {
                continue;
            }
            names.push(OsString::from_vec(bytes.to_vec()));
        }
        Ok(names)
    }
}

pub(crate) fn sync_dir_fd(dir: &DirFd) -> Result<(), SavesError> {
    let rc = unsafe { libc::fsync(dir.raw()) };
    if rc != 0 {
        return Err(err_io(
            format!("cannot sync directory '{}'", dir.path.display()),
            io::Error::last_os_error(),
        ));
    }
    Ok(())
}

pub(crate) fn sync_filesystem_fd(fd: RawFd, path: &Path) -> Result<(), SavesError> {
    #[cfg(target_os = "linux")]
    {
        let rc = unsafe { libc::syscall(libc::SYS_syncfs, fd) };
        if rc != 0 {
            return Err(err_io(
                format!("cannot sync filesystem for '{}'", path.display()),
                io::Error::last_os_error(),
            ));
        }
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (fd, path);
        Ok(())
    }
}

pub(crate) fn rename_at(
    old_dir: &DirFd,
    old_name: &OsStr,
    new_dir: &DirFd,
    new_name: &OsStr,
) -> io::Result<()> {
    let old_c = CString::new(old_name.as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))?;
    let new_c = CString::new(new_name.as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))?;
    let rc =
        unsafe { libc::renameat(old_dir.raw(), old_c.as_ptr(), new_dir.raw(), new_c.as_ptr()) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub(crate) fn rename_exchange_at(
    first_dir: &DirFd,
    first_name: &OsStr,
    second_dir: &DirFd,
    second_name: &OsStr,
) -> io::Result<()> {
    let first_c = CString::new(first_name.as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))?;
    let second_c = CString::new(second_name.as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))?;
    let rc = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            first_dir.raw(),
            first_c.as_ptr(),
            second_dir.raw(),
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

pub(crate) fn remove_empty_dir_at(dir: &DirFd, name: &OsStr) -> Result<(), SavesError> {
    let cname = c_name(name)?;
    let rc = unsafe { libc::unlinkat(dir.raw(), cname.as_ptr(), libc::AT_REMOVEDIR) };
    if rc == 0 {
        return Ok(());
    }
    let err = io::Error::last_os_error();
    if err.kind() == io::ErrorKind::NotFound {
        return Ok(());
    }
    Err(err_io(
        format!(
            "cannot remove empty pick directory '{}'",
            dir.child_path(name).display()
        ),
        err,
    ))
}

pub(crate) fn unlink_file_at(dir: &DirFd, name: &OsStr) -> Result<(), SavesError> {
    let cname = c_name(name)?;
    let rc = unsafe { libc::unlinkat(dir.raw(), cname.as_ptr(), 0) };
    if rc == 0 {
        return Ok(());
    }
    let err = io::Error::last_os_error();
    if err.kind() == io::ErrorKind::NotFound {
        return Ok(());
    }
    Err(err_io(
        format!("cannot remove '{}'", dir.child_path(name).display()),
        err,
    ))
}

pub(crate) fn entry_inode_at(dir: &DirFd, name: &OsStr) -> Result<Option<u64>, SavesError> {
    Ok(dir.fstat_at(name)?.map(|stat| stat.st_ino))
}

pub(crate) fn write_new_file_at(
    dir: &DirFd,
    name: &OsStr,
    mode: u32,
    bytes: &[u8],
) -> Result<bool, SavesError> {
    let cname = c_name(name)?;
    let fd = unsafe {
        libc::openat(
            dir.raw(),
            cname.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            mode,
        )
    };
    if fd < 0 {
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::AlreadyExists {
            return Ok(false);
        }
        return Err(err_io(
            format!("cannot write '{}'", dir.child_path(name).display()),
            err,
        ));
    }
    let mut file = File::from(unsafe { OwnedFd::from_raw_fd(fd) });
    let chmod = unsafe { libc::fchmod(file.as_raw_fd(), mode) };
    if chmod != 0 {
        return Err(err_io(
            format!("cannot secure '{}'", dir.child_path(name).display()),
            io::Error::last_os_error(),
        ));
    }
    file.write_all(bytes).map_err(|err| {
        err_io(
            format!("cannot write '{}'", dir.child_path(name).display()),
            err,
        )
    })?;
    file.sync_all().map_err(|err| {
        err_io(
            format!("cannot sync '{}'", dir.child_path(name).display()),
            err,
        )
    })?;
    Ok(true)
}

pub(crate) fn create_dir_at(
    dir: &DirFd,
    name: &OsStr,
    mode: u32,
) -> Result<Option<DirFd>, SavesError> {
    let cname = c_name(name)?;
    let rc = unsafe { libc::mkdirat(dir.raw(), cname.as_ptr(), mode) };
    if rc != 0 {
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::AlreadyExists {
            return Ok(None);
        }
        return Err(err_io(
            format!("cannot create '{}'", dir.child_path(name).display()),
            err,
        ));
    }
    let child = dir.open_dir(&name.to_string_lossy())?;
    let rc = unsafe { libc::fchmod(child.raw(), mode) };
    if rc != 0 {
        return Err(err_io(
            format!("cannot secure '{}'", child.path.display()),
            io::Error::last_os_error(),
        ));
    }
    sync_dir_fd(dir)?;
    Ok(Some(child))
}

pub(crate) fn read_file_at_no_follow(
    dir: &DirFd,
    name: &OsStr,
    max_len: u64,
) -> Result<Option<Vec<u8>>, SavesError> {
    let stat = match dir.fstat_at(name)? {
        Some(stat) => stat,
        None => return Ok(None),
    };
    if stat.st_mode & libc::S_IFMT == libc::S_IFLNK {
        return Err(SavesError::InvalidPath(format!(
            "import marker '{}' is a symlink or not a regular file",
            dir.child_path(name).display()
        )));
    }
    if stat.st_mode & libc::S_IFMT != libc::S_IFREG {
        return Err(SavesError::InvalidPath(format!(
            "import marker '{}' is not a regular file",
            dir.child_path(name).display()
        )));
    }
    if stat.st_size as u64 > max_len {
        return Ok(Some(Vec::new()));
    }
    let cname = c_name(name)?;
    let fd = unsafe {
        libc::openat(
            dir.raw(),
            cname.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(err_io(
            format!("cannot read '{}'", dir.child_path(name).display()),
            io::Error::last_os_error(),
        ));
    }
    let mut file = File::from(unsafe { OwnedFd::from_raw_fd(fd) });
    let meta = file.metadata().map_err(|err| {
        err_io(
            format!("cannot inspect '{}'", dir.child_path(name).display()),
            err,
        )
    })?;
    if !meta.is_file() {
        return Err(SavesError::InvalidPath(format!(
            "import marker '{}' is not a regular file",
            dir.child_path(name).display()
        )));
    }
    let mut bytes = Vec::new();
    use std::io::Read;
    file.read_to_end(&mut bytes).map_err(|err| {
        err_io(
            format!("cannot read '{}'", dir.child_path(name).display()),
            err,
        )
    })?;
    Ok(Some(bytes))
}

pub(crate) fn is_dir_stat(stat: &libc::stat) -> bool {
    stat.st_mode & libc::S_IFMT == libc::S_IFDIR
}

pub(crate) fn is_symlink_stat(stat: &libc::stat) -> bool {
    stat.st_mode & libc::S_IFMT == libc::S_IFLNK
}

pub(crate) fn is_regular_stat(stat: &libc::stat) -> bool {
    stat.st_mode & libc::S_IFMT == libc::S_IFREG
}

pub(crate) fn remove_entry_at(parent: &DirFd, name: &OsStr) -> Result<(), SavesError> {
    let Some(stat) = parent.fstat_at(name)? else {
        return Ok(());
    };
    let child_path = parent.child_path(name);
    if is_symlink_stat(&stat) || !is_dir_stat(&stat) {
        return unlink_file_at(parent, name);
    }
    let cname = c_name(name)?;
    let fd = unsafe {
        libc::openat(
            parent.raw(),
            cname.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
        )
    };
    if fd < 0 {
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::NotFound {
            return Ok(());
        }
        if matches!(err.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR)) {
            // The entry changed to a symlink or file after the check: remove
            // that entry itself, never follow it.
            return unlink_file_at(parent, name);
        }
        return Err(err_io(
            format!("cannot open '{}'", child_path.display()),
            err,
        ));
    }
    let child = DirFd::from_raw(fd, child_path);
    let _ = unsafe { libc::fchmod(child.raw(), (stat.st_mode & 0o7777) | 0o700) };
    for entry in child.read_entry_names()? {
        remove_entry_at(&child, &entry)?;
    }
    let rc = unsafe { libc::unlinkat(parent.raw(), cname.as_ptr(), libc::AT_REMOVEDIR) };
    if rc == 0 {
        return Ok(());
    }
    let err = io::Error::last_os_error();
    if err.kind() == io::ErrorKind::NotFound {
        return Ok(());
    }
    Err(err_io(
        format!("cannot remove '{}'", parent.child_path(name).display()),
        err,
    ))
}

#[allow(dead_code)]
pub(crate) fn file_mode(stat: &libc::stat) -> u32 {
    stat.st_mode & 0o7777
}

#[allow(dead_code)]
pub(crate) fn file_dev(stat: &libc::stat) -> u64 {
    stat.st_dev
}

#[allow(dead_code)]
pub(crate) fn stat_len(stat: &libc::stat) -> u64 {
    stat.st_size as u64
}
