//! The open directory below which files are read.
//!
//! Pattern: Proxy (a protection proxy in front of the file system) - the one place that touches the file system; the kernel resolves
//! the path below the open directory handle, no string comparison of paths.

use std::fs::File;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use blitz_traits::net::Url;

use crate::error::RenderError;

/// An open directory below which files may be read.
pub struct Root {
    pub(super) path: PathBuf,
    #[cfg(target_os = "linux")]
    dir: rustix::fd::OwnedFd,
}

impl Root {
    /// Open `root`: an absolute, normalised directory path (400 otherwise).
    ///
    /// # Errors
    /// 400 for a relative or odd path or something that is not a directory.
    pub fn open(root: &str) -> Result<Self, RenderError> {
        let path = PathBuf::from(root);
        if root.contains('\0') || !path.is_absolute() || root.starts_with("file:") {
            return Err(RenderError::invalid(
                "root must be an absolute directory path",
            ));
        }
        if path
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
        {
            return Err(RenderError::invalid("root must not contain . or .. parts"));
        }
        #[cfg(target_os = "linux")]
        {
            use rustix::fs::{Mode, OFlags};
            let dir = rustix::fs::open(
                &path,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(|e| RenderError::invalid(format!("root cannot be opened: {e}")))?;
            Ok(Self { path, dir })
        }
        #[cfg(not(target_os = "linux"))]
        {
            if !path.is_dir() {
                return Err(RenderError::invalid("root is not a directory"));
            }
            Ok(Self { path })
        }
    }

    /// The root as a base address for relative references (`file:///root/`).
    #[must_use]
    pub fn base_url(&self) -> Option<String> {
        Url::from_directory_path(&self.path).ok().map(String::from)
    }

    /// The part of an absolute `path` below the root (lexical only to find the relative part; the kernel does the check).
    fn relative(&self, path: &Path) -> Result<PathBuf, RenderError> {
        let rel = path.strip_prefix(&self.path).map_err(|_| {
            RenderError::outside_root(format!("{} is not below the root", path.display()))
        })?;
        if rel.as_os_str().is_empty() {
            return Err(RenderError::invalid(
                "the address names the root itself, not a file",
            ));
        }
        Ok(rel.to_path_buf())
    }

    /// Read the file `rel` (relative to the root): regular files only, at most `max` bytes (the size is checked before the read).
    pub(super) fn read_rel(&self, rel: &Path, max: u64) -> Result<Vec<u8>, RenderError> {
        let file = self.open_rel(rel)?;
        let meta = file
            .metadata()
            .map_err(|e| RenderError::invalid(format!("{}: {e}", rel.display())))?;
        if !meta.is_file() {
            return Err(RenderError::invalid(format!(
                "{} is not a regular file",
                rel.display()
            )));
        }
        if meta.len() > max {
            return Err(RenderError::too_large(format!(
                "{} is larger than {max} bytes",
                rel.display()
            )));
        }
        let mut buf = Vec::new();
        file.take(max + 1)
            .read_to_end(&mut buf)
            .map_err(|e| RenderError::invalid(format!("{}: {e}", rel.display())))?;
        if buf.len() as u64 > max {
            return Err(RenderError::too_large(format!(
                "{} is larger than {max} bytes",
                rel.display()
            )));
        }
        Ok(buf)
    }

    #[cfg(target_os = "linux")]
    fn open_rel(&self, rel: &Path) -> Result<File, RenderError> {
        use rustix::fs::{Mode, OFlags, ResolveFlags};
        use rustix::io::Errno;
        // O_NONBLOCK: opening a FIFO must not block; the check for a regular file follows.
        let fd = rustix::fs::openat2(
            &self.dir,
            rel,
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_MAGICLINKS,
        )
        .map_err(|e| match e {
            Errno::XDEV | Errno::LOOP | Errno::PERM | Errno::ACCESS => {
                RenderError::outside_root(format!(
                    "{} leads out of the root or is not allowed ({e})",
                    rel.display()
                ))
            }
            other => RenderError::invalid(format!("{}: {other}", rel.display())),
        })?;
        Ok(File::from(fd))
    }

    #[cfg(not(target_os = "linux"))]
    fn open_rel(&self, _rel: &Path) -> Result<File, RenderError> {
        use super::FILE_CAPABILITY;
        // No atomic "open below this directory" here: fail closed instead of a racy fallback.
        Err(RenderError::unsupported(FILE_CAPABILITY))
    }
}

/// The path part of a `file:` address as the contract reads it: `file:///abs/x` (absolute, must be below the root) or
/// `file:rel/x` (relative to the root).
pub(super) fn file_relative(root: &Root, address: &str) -> Result<PathBuf, RenderError> {
    let rest = &address[5..];
    if rest.starts_with("//") {
        let url = Url::parse(address).map_err(|e| RenderError::invalid(format!("address: {e}")))?;
        let path = url
            .to_file_path()
            .map_err(|()| RenderError::invalid("file: address with a host or an odd path"))?;
        root.relative(&path)
    } else {
        let rest = rest.split(['?', '#']).next().unwrap_or(rest);
        let decoded = percent_encoding::percent_decode_str(rest)
            .decode_utf8()
            .map_err(|_| RenderError::invalid("file: address is not UTF-8"))?;
        if decoded.contains('\0') {
            return Err(RenderError::invalid("file: address with a NUL"));
        }
        let p = PathBuf::from(decoded.as_ref());
        if p.is_absolute() {
            root.relative(&p)
        } else if p.as_os_str().is_empty() {
            Err(RenderError::invalid("empty file: address"))
        } else {
            Ok(p)
        }
    }
}
