//! Safe image lookup and validation for game details.
//!
//! Files are opened component by component with `openat` and `O_NOFOLLOW`, so
//! neither intermediate directories nor the final file can escape the allowed
//! roots through symlinks. Only regular files up to 10 MB are read, and the
//! media type is decided from the file's leading bytes, never its extension.

use crate::config::Config;
use crate::providers::{GameProvider, ImageKind};
use sha1::{Digest, Sha1};
use std::ffi::{CStr, CString, OsStr};
use std::fs::File;
use std::io::Read;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::io::{AsRawFd, FromRawFd, IntoRawFd};
use std::path::Path;

pub const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct ResolvedImage {
    pub bytes: Vec<u8>,
    pub content_type: &'static str,
    pub etag: String,
}

fn c_name(name: &OsStr) -> Option<CString> {
    use std::os::unix::ffi::OsStrExt;
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.contains(&0) {
        return None;
    }
    CString::new(bytes).ok()
}

pub(crate) fn open_root_dir(path: &Path) -> Option<File> {
    let file = File::open(path).ok()?;
    if !file.metadata().ok()?.is_dir() {
        return None;
    }
    Some(file)
}

pub(crate) fn open_subdir(parent: &File, name: &OsStr) -> Option<File> {
    let name = c_name(name)?;
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return None;
    }
    Some(unsafe { File::from_raw_fd(fd) })
}

fn open_regular(parent: &File, name: &OsStr) -> Option<File> {
    let name = c_name(name)?;
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
        )
    };
    if fd < 0 {
        return None;
    }
    let file = unsafe { File::from_raw_fd(fd) };
    let meta = file.metadata().ok()?;
    if !meta.file_type().is_file() || meta.len() > MAX_IMAGE_BYTES {
        return None;
    }
    Some(file)
}

pub(crate) fn read_limited(mut file: File) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    file.by_ref()
        .take(MAX_IMAGE_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.is_empty() || bytes.len() as u64 > MAX_IMAGE_BYTES {
        return None;
    }
    Some(bytes)
}

/// Read a regular file under `root` without following symlinks in any
/// component. The last component is the file; earlier components are
/// directories opened with `O_NOFOLLOW`.
pub(crate) fn read_beneath(root: &File, components: &[&OsStr]) -> Option<Vec<u8>> {
    let (last, dirs) = components.split_last()?;
    let mut current = root.try_clone().ok()?;
    for name in dirs {
        current = open_subdir(&current, name)?;
    }
    let file = open_regular(&current, last)?;
    read_limited(file)
}

pub(crate) fn read_in_dir(dir: &File, name: &OsStr) -> Option<Vec<u8>> {
    let file = open_regular(dir, name)?;
    read_limited(file)
}

pub(crate) fn list_subdirectories(dir: &File) -> Vec<std::ffi::OsString> {
    let Ok(dup) = dir.try_clone() else {
        return Vec::new();
    };
    let raw = unsafe { libc::fdopendir(dup.into_raw_fd()) };
    if raw.is_null() {
        return Vec::new();
    }
    let mut names = Vec::new();
    loop {
        let entry = unsafe { libc::readdir(raw) };
        if entry.is_null() {
            break;
        }
        let name_ptr = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
        let bytes = name_ptr.to_bytes();
        if bytes == b"." || bytes == b".." || bytes.is_empty() {
            continue;
        }
        names.push(std::ffi::OsString::from_vec(bytes.to_vec()));
    }
    unsafe {
        libc::closedir(raw);
    }
    names.sort();
    names
}

/// Detect JPEG, PNG or WebP from the leading bytes.
pub fn detect_media_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return Some("image/jpeg");
    }
    if bytes.len() >= 8 && bytes[..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] {
        return Some("image/png");
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    None
}

pub fn etag_for(bytes: &[u8]) -> String {
    let digest = Sha1::digest(bytes);
    format!("\"{digest:x}\"")
}

pub fn finish_image(bytes: Vec<u8>) -> Option<ResolvedImage> {
    if bytes.is_empty() || bytes.len() as u64 > MAX_IMAGE_BYTES {
        return None;
    }
    let content_type = detect_media_type(&bytes)?;
    let etag = etag_for(&bytes);
    Some(ResolvedImage {
        bytes,
        content_type,
        etag,
    })
}

fn user_image(data_dir: &Path, source: &str, id: &str, kind: ImageKind) -> Option<ResolvedImage> {
    let base = open_root_dir(data_dir)?;
    for extension in ["jpg", "png", "webp"] {
        let file_name = format!("{}.{extension}", kind.as_str());
        let components: [&OsStr; 4] = [
            OsStr::new("games"),
            OsStr::new(source),
            OsStr::new(id),
            OsStr::new(&file_name),
        ];
        if let Some(bytes) = read_beneath(&base, &components) {
            if let Some(image) = finish_image(bytes) {
                return Some(image);
            }
        }
    }
    None
}

/// Resolve one image: the user's own image first, then the provider's, then
/// absent. Both sources go through the same content and size checks.
pub fn resolve_image(
    provider: &dyn GameProvider,
    config: &Config,
    data_dir: &Path,
    source: &str,
    id: &str,
    kind: ImageKind,
) -> Option<ResolvedImage> {
    if let Some(image) = user_image(data_dir, source, id, kind) {
        return Some(image);
    }
    let bytes = provider.image(config, id, kind)?;
    finish_image(bytes)
}
