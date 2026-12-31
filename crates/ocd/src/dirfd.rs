//! Directory-descriptor helpers for operations below a trusted root.
//!
//! Every traversal opens one component at a time with `openat(O_NOFOLLOW |
//! O_DIRECTORY)`, so a symlink swapped into the path by another process is
//! refused instead of followed. Renames and removals operate on entries of an
//! already opened directory descriptor. Recursive removal is iterative with a
//! bounded number of open descriptors and verifies parent device/inode on
//! every ascent, so renames by the slot can never redirect deletion outside.

use crate::saves::SavesError;
use std::ffi::{CStr, CString, OsStr, OsString};
use std::fs::File;
use std::io::{self, Read, Write};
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

fn retry_fd(mut call: impl FnMut() -> libc::c_int) -> io::Result<libc::c_int> {
    loop {
        let fd = call();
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

fn retry_rc(mut call: impl FnMut() -> libc::c_int) -> io::Result<()> {
    loop {
        let rc = call();
        if rc == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            continue;
        }
        return Err(err);
    }
}

fn sync_file(file: &File) -> io::Result<()> {
    loop {
        match file.sync_all() {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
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
        let fd = retry_fd(|| unsafe { libc::fcntl(self.raw(), libc::F_DUPFD_CLOEXEC, 0) })
            .map_err(|err| {
                err_io(
                    format!("cannot duplicate directory '{}'", self.path.display()),
                    err,
                )
            })?;
        Ok(Self::from_raw(fd, self.path.clone()))
    }

    pub(crate) fn open_path(path: &Path) -> Result<Self, SavesError> {
        let cpath = c_name(path.as_os_str())?;
        let fd = retry_fd(|| unsafe {
            libc::open(
                cpath.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            )
        });
        match fd {
            Ok(fd) => Ok(Self::from_raw(fd, path.to_path_buf())),
            Err(err) if matches!(err.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR)) => {
                Err(not_a_dir(path))
            }
            Err(err) => Err(err_io(format!("cannot open '{}'", path.display()), err)),
        }
    }

    fn child_path(&self, name: &OsStr) -> PathBuf {
        self.path.join(name)
    }

    pub(crate) fn fstat_self(&self) -> Result<libc::stat, SavesError> {
        let mut stat: libc::stat = unsafe { std::mem::zeroed() };
        retry_rc(|| unsafe { libc::fstat(self.raw(), &mut stat) })
            .map_err(|err| err_io(format!("cannot inspect '{}'", self.path.display()), err))?;
        Ok(stat)
    }

    pub(crate) fn open_dir(&self, name: &str) -> Result<Self, SavesError> {
        let cname = c_str(name)?;
        let child_path = self.child_path(OsStr::new(name));
        let fd = retry_fd(|| unsafe {
            libc::openat(
                self.raw(),
                cname.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            )
        });
        match fd {
            Ok(fd) => Ok(Self::from_raw(fd, child_path)),
            Err(err) if matches!(err.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR)) => {
                Err(not_a_dir(&child_path))
            }
            Err(err) => Err(err_io(
                format!("cannot open '{}'", child_path.display()),
                err,
            )),
        }
    }

    pub(crate) fn open_optional_dir(&self, name: &str) -> Result<Option<Self>, SavesError> {
        let cname = c_str(name)?;
        let child_path = self.child_path(OsStr::new(name));
        let fd = retry_fd(|| unsafe {
            libc::openat(
                self.raw(),
                cname.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            )
        });
        match fd {
            Ok(fd) => Ok(Some(Self::from_raw(fd, child_path))),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) if matches!(err.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR)) => {
                Err(not_a_dir(&child_path))
            }
            Err(err) => Err(err_io(
                format!("cannot open '{}'", child_path.display()),
                err,
            )),
        }
    }

    pub(crate) fn ensure_dir(&self, name: &str, mode: u32) -> Result<Self, SavesError> {
        let cname = c_str(name)?;
        let child_path = self.child_path(OsStr::new(name));
        let mut created = false;
        match retry_rc(|| unsafe { libc::mkdirat(self.raw(), cname.as_ptr(), mode) }) {
            Ok(()) => created = true,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => {
                return Err(err_io(
                    format!("cannot create '{}'", child_path.display()),
                    err,
                ));
            }
        }
        let fd = retry_fd(|| unsafe {
            libc::openat(
                self.raw(),
                cname.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            )
        });
        let dir = match fd {
            Ok(fd) => Self::from_raw(fd, child_path),
            Err(err) if matches!(err.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR)) => {
                return Err(not_a_dir(&child_path));
            }
            Err(err) => {
                return Err(err_io(
                    format!("cannot open '{}'", child_path.display()),
                    err,
                ))
            }
        };
        retry_rc(|| unsafe { libc::fchmod(dir.raw(), mode) })
            .map_err(|err| err_io(format!("cannot secure '{}'", dir.path.display()), err))?;
        if created {
            sync_dir_fd(self)?;
        }
        Ok(dir)
    }

    pub(crate) fn fstat_at(&self, name: &OsStr) -> Result<Option<libc::stat>, SavesError> {
        let cname = c_name(name)?;
        let mut stat: libc::stat = unsafe { std::mem::zeroed() };
        match retry_rc(|| unsafe {
            libc::fstatat(
                self.raw(),
                cname.as_ptr(),
                &mut stat,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        }) {
            Ok(()) => Ok(Some(stat)),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err_io(
                format!("cannot inspect '{}'", self.child_path(name).display()),
                err,
            )),
        }
    }

    pub(crate) fn read_entry_names(&self) -> Result<Vec<OsString>, SavesError> {
        let dup = retry_fd(|| unsafe { libc::fcntl(self.raw(), libc::F_DUPFD_CLOEXEC, 0) })
            .map_err(|err| err_io(format!("cannot read '{}'", self.path.display()), err))?;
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
                let code = err.raw_os_error().unwrap_or(0);
                if code == 0 {
                    break;
                }
                if code == libc::EINTR {
                    continue;
                }
                unsafe { libc::closedir(dir) };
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
        unsafe { libc::closedir(dir) };
        Ok(names)
    }
}

pub(crate) fn sync_dir_fd(dir: &DirFd) -> Result<(), SavesError> {
    retry_rc(|| unsafe { libc::fsync(dir.raw()) }).map_err(|err| {
        err_io(
            format!("cannot sync directory '{}'", dir.path.display()),
            err,
        )
    })
}

pub(crate) fn sync_filesystem_fd(fd: RawFd, path: &Path) -> Result<(), SavesError> {
    #[cfg(target_os = "linux")]
    {
        loop {
            let rc = unsafe { libc::syscall(libc::SYS_syncfs, fd) };
            if rc == 0 {
                return Ok(());
            }
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err_io(
                format!("cannot sync filesystem for '{}'", path.display()),
                err,
            ));
        }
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
    retry_rc(|| unsafe {
        libc::renameat(old_dir.raw(), old_c.as_ptr(), new_dir.raw(), new_c.as_ptr())
    })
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
    loop {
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
            return Ok(());
        }
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            continue;
        }
        return Err(err);
    }
}

pub(crate) fn remove_empty_dir_at(dir: &DirFd, name: &OsStr) -> Result<(), SavesError> {
    let cname = c_name(name)?;
    match retry_rc(|| unsafe { libc::unlinkat(dir.raw(), cname.as_ptr(), libc::AT_REMOVEDIR) }) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err_io(
            format!(
                "cannot remove empty pick directory '{}'",
                dir.child_path(name).display()
            ),
            err,
        )),
    }
}

pub(crate) fn unlink_file_at(dir: &DirFd, name: &OsStr) -> Result<(), SavesError> {
    let cname = c_name(name)?;
    match retry_rc(|| unsafe { libc::unlinkat(dir.raw(), cname.as_ptr(), 0) }) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err_io(
            format!("cannot remove '{}'", dir.child_path(name).display()),
            err,
        )),
    }
}

pub(crate) fn entry_inode_at(dir: &DirFd, name: &OsStr) -> Result<Option<u64>, SavesError> {
    Ok(dir.fstat_at(name)?.map(|stat| stat.st_ino))
}

pub(crate) fn same_filesystem(first: &DirFd, second: &DirFd) -> Result<bool, SavesError> {
    Ok(first.fstat_self()?.st_dev == second.fstat_self()?.st_dev)
}

pub(crate) fn write_new_file_at(
    dir: &DirFd,
    name: &OsStr,
    mode: u32,
    bytes: &[u8],
) -> Result<bool, SavesError> {
    let cname = c_name(name)?;
    let fd = retry_fd(|| unsafe {
        libc::openat(
            dir.raw(),
            cname.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            mode,
        )
    });
    let file = match fd {
        Ok(fd) => File::from(unsafe { OwnedFd::from_raw_fd(fd) }),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => return Ok(false),
        Err(err) => {
            return Err(err_io(
                format!("cannot write '{}'", dir.child_path(name).display()),
                err,
            ))
        }
    };
    retry_rc(|| unsafe { libc::fchmod(file.as_raw_fd(), mode) }).map_err(|err| {
        err_io(
            format!("cannot secure '{}'", dir.child_path(name).display()),
            err,
        )
    })?;
    {
        let mut writer = &file;
        writer.write_all(bytes).map_err(|err| {
            err_io(
                format!("cannot write '{}'", dir.child_path(name).display()),
                err,
            )
        })?;
    }
    sync_file(&file).map_err(|err| {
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
    match retry_rc(|| unsafe { libc::mkdirat(dir.raw(), cname.as_ptr(), mode) }) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => return Ok(None),
        Err(err) => {
            return Err(err_io(
                format!("cannot create '{}'", dir.child_path(name).display()),
                err,
            ))
        }
    }
    let fd = retry_fd(|| unsafe {
        libc::openat(
            dir.raw(),
            cname.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
        )
    });
    let child = match fd {
        Ok(fd) => DirFd::from_raw(fd, dir.child_path(name)),
        Err(err) if matches!(err.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR)) => {
            return Err(not_a_dir(&dir.child_path(name)));
        }
        Err(err) => {
            return Err(err_io(
                format!("cannot open '{}'", dir.child_path(name).display()),
                err,
            ))
        }
    };
    retry_rc(|| unsafe { libc::fchmod(child.raw(), mode) })
        .map_err(|err| err_io(format!("cannot secure '{}'", child.path.display()), err))?;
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
    if is_symlink_stat(&stat) {
        return Err(SavesError::InvalidPath(format!(
            "import marker '{}' is a symlink or not a regular file",
            dir.child_path(name).display()
        )));
    }
    if !is_regular_stat(&stat) {
        return Err(SavesError::InvalidPath(format!(
            "import marker '{}' is not a regular file",
            dir.child_path(name).display()
        )));
    }
    if stat.st_size as u64 > max_len {
        return Ok(Some(Vec::new()));
    }
    let cname = c_name(name)?;
    let fd = retry_fd(|| unsafe {
        libc::openat(
            dir.raw(),
            cname.as_ptr(),
            libc::O_RDONLY | libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    });
    let mut file = match fd {
        Ok(fd) => File::from(unsafe { OwnedFd::from_raw_fd(fd) }),
        Err(err) if matches!(err.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR)) => {
            return Err(SavesError::InvalidPath(format!(
                "import marker '{}' is a symlink or not a regular file",
                dir.child_path(name).display()
            )))
        }
        Err(err) => {
            return Err(err_io(
                format!("cannot read '{}'", dir.child_path(name).display()),
                err,
            ))
        }
    };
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
    let mut buffer = [0u8; 8192];
    loop {
        let read = loop {
            match file.read(&mut buffer) {
                Ok(read) => break read,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => {
                    return Err(err_io(
                        format!("cannot read '{}'", dir.child_path(name).display()),
                        err,
                    ))
                }
            }
        };
        if read == 0 {
            break;
        }
        bytes.extend_from_slice(&buffer[..read]);
        if bytes.len() as u64 > max_len {
            return Ok(Some(Vec::new()));
        }
    }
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

struct RemoveFrame {
    name: OsString,
    dev: u64,
    ino: u64,
    pending: Vec<OsString>,
}

fn open_child_dir(parent: &DirFd, name: &OsStr) -> Result<Option<DirFd>, SavesError> {
    let cname = c_name(name)?;
    let child_path = parent.child_path(name);
    let fd = retry_fd(|| unsafe {
        libc::openat(
            parent.raw(),
            cname.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
        )
    });
    match fd {
        Ok(fd) => Ok(Some(DirFd::from_raw(fd, child_path))),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) if matches!(err.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR)) => Ok(None),
        Err(err) => Err(err_io(
            format!("cannot open '{}'", child_path.display()),
            err,
        )),
    }
}

pub(crate) fn remove_entry_at(parent: &DirFd, name: &OsStr) -> Result<(), SavesError> {
    let Some(stat) = parent.fstat_at(name)? else {
        return Ok(());
    };
    if is_symlink_stat(&stat) || !is_dir_stat(&stat) {
        return unlink_file_at(parent, name);
    }
    let root_c = c_name(name)?;
    let root_path = parent.child_path(name);
    let Some(mut current) = open_child_dir(parent, name)? else {
        // It changed to a non-directory or vanished after the stat; remove the
        // entry itself if it still exists.
        return unlink_file_at(parent, name);
    };
    let root_stat = current.fstat_self()?;
    let root_pending = current.read_entry_names()?;
    let mut stack = vec![RemoveFrame {
        name: name.to_os_string(),
        dev: root_stat.st_dev,
        ino: root_stat.st_ino,
        pending: root_pending,
    }];
    loop {
        let next = stack.last_mut().and_then(|frame| frame.pending.pop());
        if let Some(entry) = next {
            let Some(entry_stat) = current.fstat_at(&entry)? else {
                continue;
            };
            if is_symlink_stat(&entry_stat) || !is_dir_stat(&entry_stat) {
                unlink_file_at(&current, &entry)?;
                continue;
            }
            let Some(child) = open_child_dir(&current, &entry)? else {
                // Swapped to a symlink/file or vanished: remove that entry
                // itself, never follow it.
                let _ = unlink_file_at(&current, &entry);
                continue;
            };
            let child_stat = child.fstat_self()?;
            let pending = child.read_entry_names()?;
            stack.push(RemoveFrame {
                name: entry,
                dev: child_stat.st_dev,
                ino: child_stat.st_ino,
                pending,
            });
            current = child;
            continue;
        }
        let frame = stack.pop().expect("non-empty stack");
        if stack.is_empty() {
            drop(current);
            return match retry_rc(|| unsafe {
                libc::unlinkat(parent.raw(), root_c.as_ptr(), libc::AT_REMOVEDIR)
            }) {
                Ok(()) => Ok(()),
                Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(err) => Err(err_io(
                    format!("cannot remove '{}'", root_path.display()),
                    err,
                )),
            };
        }
        let dotdot = c_str("..")?;
        let parent_fd = retry_fd(|| unsafe {
            libc::openat(
                current.raw(),
                dotdot.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            )
        })
        .map_err(|err| {
            err_io(
                format!("cannot ascend from '{}'", current.path.display()),
                err,
            )
        })?;
        let parent_path = current
            .path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| current.path.clone());
        let parent_dir = DirFd::from_raw(parent_fd, parent_path);
        let parent_stat = parent_dir.fstat_self()?;
        let expected = stack.last().expect("parent frame");
        if parent_stat.st_dev != expected.dev || parent_stat.st_ino != expected.ino {
            return Err(SavesError::InvalidPath(format!(
                "directory '{}' changed while being removed",
                current.path.display()
            )));
        }
        drop(current);
        let child_c = c_name(&frame.name)?;
        match retry_rc(|| unsafe {
            libc::unlinkat(parent_dir.raw(), child_c.as_ptr(), libc::AT_REMOVEDIR)
        }) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(err_io(
                    format!(
                        "cannot remove '{}'",
                        parent_dir.child_path(&frame.name).display()
                    ),
                    err,
                ))
            }
        }
        current = parent_dir;
    }
}
