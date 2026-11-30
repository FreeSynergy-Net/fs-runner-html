//! What the page may read: `data:` addresses and files below `root`, nothing else.
//!
//! Pattern: Proxy (a protection proxy in front of the file system) behind the engine's `NetProvider` port - the engine asks, this
//! decides. A file is opened ONCE, with the kernel resolving the path below an open directory handle (`openat2` with
//! `RESOLVE_BENEATH`): there is no string comparison of paths and no gap between check and use; `..`, absolute links and links
//! that lead out end in 403. Systems without `openat2` (everything but Linux) do not read files at all: `file:` is refused
//! with 501 `render.html.file` (fail closed; a canonicalise-then-open fallback has a gap between check and use).
//! Per render the provider keeps a budget (number of fetches, bytes together): beyond it nothing more is loaded.

use std::fs::File;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use blitz_traits::net::{Bytes, NetHandler, NetProvider, Request, Url};

use crate::error::RenderError;
use crate::limits::Limits;

/// The most one file or `data:` address may hold.
pub const MAX_RESOURCE: u64 = 32 * 1024 * 1024;
/// Most fetches (also failed ones) of one render; limits the width of `@import` and iframe bombs (Blitz limits only the depth).
pub const MAX_FETCHES: usize = 256;
/// Most bytes of all resources of one render together.
pub const MAX_TOTAL_BYTES: u64 = 64 * 1024 * 1024;
/// Capability id of reading files below a root.
pub const FILE_CAPABILITY: &str = "render.html.file";
/// Whether this build can read `file:` addresses safely (Linux: `openat2`).
pub const FILE_ACCESS: bool = cfg!(target_os = "linux");

/// An open directory below which files may be read.
pub struct Root {
    path: PathBuf,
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
    fn read_rel(&self, rel: &Path, max: u64) -> Result<Vec<u8>, RenderError> {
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
        // No atomic "open below this directory" here: fail closed instead of a racy fallback.
        Err(RenderError::unsupported(FILE_CAPABILITY))
    }
}

/// Decode a `data:` address (`data:[<mime>][;base64],<payload>`), at most [`MAX_RESOURCE`] bytes. Returns the media type and bytes.
///
/// # Errors
/// 400 for a malformed address, 413 for too much data.
pub fn decode_data(address: &str) -> Result<(String, Vec<u8>), RenderError> {
    let rest = address
        .get(5..)
        .filter(|_| address[..5].eq_ignore_ascii_case("data:"))
        .ok_or_else(|| RenderError::invalid("not a data: address"))?;
    let rest = rest.split('#').next().unwrap_or(rest);
    let (meta, payload) = rest
        .split_once(',')
        .ok_or_else(|| RenderError::invalid("data: address without a comma"))?;
    if payload.len() as u64 > MAX_RESOURCE * 2 {
        return Err(RenderError::too_large("data: address is too large"));
    }
    let lower = meta.to_ascii_lowercase();
    let (mime, is_b64) = match lower.strip_suffix(";base64") {
        Some(m) => (m.to_string(), true),
        None => (lower, false),
    };
    let bytes = if is_b64 {
        let clean: String = payload
            .chars()
            .filter(|c| !c.is_ascii_whitespace())
            .collect();
        let decoded = percent_encoding::percent_decode_str(&clean).collect::<Vec<u8>>();
        base64::engine::general_purpose::STANDARD
            .decode(&decoded)
            .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(&decoded))
            .map_err(|e| RenderError::invalid(format!("data: base64: {e}")))?
    } else {
        percent_encoding::percent_decode_str(payload).collect::<Vec<u8>>()
    };
    if bytes.len() as u64 > MAX_RESOURCE {
        return Err(RenderError::too_large("data: address is too large"));
    }
    let mime = if mime.is_empty() {
        "text/plain".to_string()
    } else {
        mime
    };
    Ok((mime, bytes))
}

/// The path part of a `file:` address as the contract reads it: `file:///abs/x` (absolute, must be below the root) or
/// `file:rel/x` (relative to the root).
fn file_relative(root: &Root, address: &str) -> Result<PathBuf, RenderError> {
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

/// What a top address gives: the bytes and the base address for relative references of the page.
pub struct Loaded {
    /// The bytes.
    pub bytes: Vec<u8>,
    /// Base address of the page (`None` for `data:`: its relative references fall back to the root).
    pub base: Option<String>,
}

/// Load the top address of a request, at most `max_bytes` (a `file:` is measured before it is read, a `data:` after decoding). `file:` below the root; `data:`; any other scheme is refused as a whole (501 `render.html.net`).
///
/// # Errors
/// 501, 403, 400, 413 as the contract says.
pub fn load_top(root: Option<&Root>, address: &str, max_bytes: u64) -> Result<Loaded, RenderError> {
    let scheme = address.split(':').next().unwrap_or("").to_ascii_lowercase();
    match (scheme.as_str(), address.contains(':')) {
        ("data", true) => {
            let bytes = decode_data(address)?.1;
            if bytes.len() as u64 > max_bytes {
                return Err(RenderError::too_large(format!(
                    "data: address is larger than {max_bytes} bytes"
                )));
            }
            Ok(Loaded {
                bytes,
                base: root.and_then(Root::base_url),
            })
        }
        ("file", true) => {
            if !FILE_ACCESS {
                return Err(RenderError::unsupported(FILE_CAPABILITY));
            }
            let root =
                root.ok_or_else(|| RenderError::outside_root("root is empty: no file is read"))?;
            let rel = file_relative(root, address)?;
            let bytes = root.read_rel(&rel, max_bytes)?;
            let base = Url::from_file_path(root.path.join(&rel))
                .ok()
                .map(String::from);
            Ok(Loaded { bytes, base })
        }
        _ => Err(RenderError::unsupported("render.html.net")),
    }
}

/// What one render may fetch together; once used up nothing more is loaded.
struct Budget {
    max_fetches: usize,
    max_bytes: u64,
    fetches: AtomicUsize,
    bytes: AtomicU64,
    tripped: AtomicBool,
}

/// The engine's `NetProvider`: the same two rules for every sub-resource, refusals go into `warnings`; the picture is still made.
pub struct SafeNet {
    root: Option<Arc<Root>>,
    warnings: Arc<Mutex<Vec<RenderError>>>,
    budget: Budget,
    // Size limits of sub-resources by kind of file (the path decides; the fetch carries no kind).
    max_css: u64,
    max_html: u64,
}

impl SafeNet {
    /// A provider that reads below `root` (none: no file at all), with the default budget ([`MAX_FETCHES`], [`MAX_TOTAL_BYTES`]).
    #[must_use]
    pub fn new(root: Option<Arc<Root>>, limits: &Limits) -> (Self, Arc<Mutex<Vec<RenderError>>>) {
        Self::with_budget(root, limits, MAX_FETCHES, MAX_TOTAL_BYTES)
    }

    /// As [`SafeNet::new`], with another budget (a test).
    #[must_use]
    pub fn with_budget(
        root: Option<Arc<Root>>,
        limits: &Limits,
        max_fetches: usize,
        max_bytes: u64,
    ) -> (Self, Arc<Mutex<Vec<RenderError>>>) {
        let warnings = Arc::new(Mutex::new(Vec::new()));
        (
            Self {
                root,
                warnings: warnings.clone(),
                max_css: limits.max_stylesheet_bytes,
                max_html: limits.max_html_bytes,
                budget: Budget {
                    max_fetches,
                    max_bytes,
                    fetches: AtomicUsize::new(0),
                    bytes: AtomicU64::new(0),
                    tripped: AtomicBool::new(false),
                },
            },
            warnings,
        )
    }

    fn get(&self, url: &Url) -> Result<Vec<u8>, RenderError> {
        match url.scheme() {
            "data" => {
                let bytes = decode_data(url.as_str())?.1;
                if bytes.len() as u64 > MAX_RESOURCE {
                    return Err(RenderError::too_large("data: address is too large"));
                }
                Ok(bytes)
            }
            "file" => {
                if !FILE_ACCESS {
                    return Err(RenderError::unsupported(FILE_CAPABILITY));
                }
                let root = self.root.as_deref().ok_or_else(|| {
                    RenderError::outside_root(format!("{url}: root is empty, no file is read"))
                })?;
                let rel = file_relative(root, url.as_str())?;
                root.read_rel(&rel, self.limit_for(url))
            }
            _ => Err(RenderError::unsupported("render.html.net")),
        }
    }

    /// The size limit of a sub-resource: CSS files and HTML files have their own, everything else [`MAX_RESOURCE`].
    fn limit_for(&self, url: &Url) -> u64 {
        let ext = |e: &str| {
            Path::new(url.path())
                .extension()
                .is_some_and(|x| x.eq_ignore_ascii_case(e))
        };
        if ext("css") {
            self.max_css.min(MAX_RESOURCE)
        } else if ext("html") || ext("htm") {
            self.max_html.min(MAX_RESOURCE)
        } else {
            MAX_RESOURCE
        }
    }

    fn warn(&self, w: RenderError) {
        if let Ok(mut list) = self.warnings.lock()
            && list.len() < 64
        {
            list.push(w);
        }
    }

    /// Count one fetch; `false` once the budget is used up (ONE warning line the first time, none after).
    fn spend_fetch(&self) -> bool {
        let n = self.budget.fetches.fetch_add(1, Ordering::Relaxed);
        if n >= self.budget.max_fetches {
            return self.trip();
        }
        !self.budget.tripped.load(Ordering::Relaxed)
    }

    /// Count `len` bytes; `false` when they do not fit the budget any more.
    fn spend_bytes(&self, len: usize) -> bool {
        let total = self
            .budget
            .bytes
            .fetch_add(len as u64, Ordering::Relaxed)
            .saturating_add(len as u64);
        if total > self.budget.max_bytes {
            self.trip();
            return false;
        }
        true
    }

    fn trip(&self) -> bool {
        if !self.budget.tripped.swap(true, Ordering::Relaxed) {
            self.warn(RenderError::too_large(format!(
                "resource budget used up ({} fetches, {} bytes): nothing more is loaded",
                self.budget.max_fetches, self.budget.max_bytes
            )));
        }
        false
    }
}

impl NetProvider for SafeNet {
    fn fetch(&self, _doc_id: usize, request: Request, handler: Box<dyn NetHandler>) {
        let url = request.url.to_string();
        if !self.spend_fetch() {
            handler.error(url, "resource budget used up".into());
            return;
        }
        match self.get(&request.url) {
            Ok(bytes) if self.spend_bytes(bytes.len()) => handler.bytes(url, Bytes::from(bytes)),
            Ok(_) => handler.error(url, "resource budget used up".into()),
            Err(e) => {
                self.warn(RenderError::new(
                    e.kind,
                    format!("{}: {}", short(&url), e.detail),
                ));
                handler.error(url, e.detail);
            }
        }
    }
}

/// A `data:` address can be huge; warnings carry only its start.
fn short(url: &str) -> String {
    if url.len() > 80 {
        let cut = (0..=80)
            .rev()
            .find(|i| url.is_char_boundary(*i))
            .unwrap_or(0);
        format!("{}...", &url[..cut])
    } else {
        url.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Kind;
    use std::os::unix::fs::symlink;

    fn tree() -> (tempfile::TempDir, tempfile::TempDir) {
        let outer = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir_in(outer.path()).unwrap();
        std::fs::write(root.path().join("a.css"), "p{}").unwrap();
        std::fs::create_dir(root.path().join("sub")).unwrap();
        std::fs::write(root.path().join("sub/b.txt"), "b").unwrap();
        std::fs::write(outer.path().join("secret.txt"), "secret").unwrap();
        (outer, root)
    }

    fn load(root: &Root, addr: &str) -> Result<Vec<u8>, RenderError> {
        load_top(Some(root), addr, MAX_RESOURCE).map(|l| l.bytes)
    }

    #[test]
    fn files_below_the_root_are_read_relative_and_absolute() {
        let (_o, r) = tree();
        let root = Root::open(r.path().to_str().unwrap()).unwrap();
        assert_eq!(load(&root, "file:a.css").unwrap(), b"p{}");
        assert_eq!(load(&root, "file:sub/b.txt").unwrap(), b"b");
        let abs = format!("file://{}/a.css", r.path().display());
        assert_eq!(load(&root, &abs).unwrap(), b"p{}");
    }

    #[test]
    fn dot_dot_and_absolute_outside_are_403() {
        let (o, r) = tree();
        let root = Root::open(r.path().to_str().unwrap()).unwrap();
        let name = r.path().file_name().unwrap().to_str().unwrap().to_string();
        assert_eq!(
            load(&root, "file:../secret.txt").unwrap_err().kind,
            Kind::OutsideRoot
        );
        assert_eq!(
            load(&root, "file:sub/../../secret.txt").unwrap_err().kind,
            Kind::OutsideRoot
        );
        assert_eq!(
            load(&root, "file:/etc/passwd").unwrap_err().kind,
            Kind::OutsideRoot
        );
        let up = format!("file://{}/{name}/../secret.txt", o.path().display());
        assert_eq!(load(&root, &up).unwrap_err().kind, Kind::OutsideRoot);
        let enc = format!("file://{}/%2e%2e/secret.txt", r.path().display());
        assert_eq!(load(&root, &enc).unwrap_err().kind, Kind::OutsideRoot);
    }

    #[test]
    fn symlinks_that_lead_out_are_403_and_inner_ones_work() {
        let (o, r) = tree();
        symlink(o.path().join("secret.txt"), r.path().join("out.txt")).unwrap();
        symlink("/etc", r.path().join("etc")).unwrap();
        symlink("a.css", r.path().join("inner.css")).unwrap();
        let root = Root::open(r.path().to_str().unwrap()).unwrap();
        assert_eq!(
            load(&root, "file:out.txt").unwrap_err().kind,
            Kind::OutsideRoot
        );
        assert_eq!(
            load(&root, "file:etc/passwd").unwrap_err().kind,
            Kind::OutsideRoot
        );
        assert_eq!(load(&root, "file:inner.css").unwrap(), b"p{}");
    }

    #[test]
    fn schemes_root_and_data() {
        let (_o, r) = tree();
        let root = Root::open(r.path().to_str().unwrap()).unwrap();
        let e = load(&root, "https://example.org/").unwrap_err();
        assert_eq!(
            (e.kind, e.detail.as_str()),
            (Kind::Unsupported, "render.html.net")
        );
        assert_eq!(
            load_top(None, "file:a.css", MAX_RESOURCE)
                .err()
                .unwrap()
                .kind,
            Kind::OutsideRoot
        );
        assert_eq!(
            load(&root, "data:text/html;base64,PGI+aTwvYj4=").unwrap(),
            b"<b>i</b>"
        );
        assert_eq!(load(&root, "data:,%3Cp%3E").unwrap(), b"<p>");
        assert!(Root::open("relative/dir").is_err());
        assert!(Root::open("/a/../b").is_err());
        assert!(Root::open("file:///tmp").is_err());
    }
}
