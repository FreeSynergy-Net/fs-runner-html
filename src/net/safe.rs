//! The engine's `NetProvider` with its per-render budget.
//!
//! Pattern: Proxy (protection proxy) behind the engine's `NetProvider` port - the engine asks, this decides; per render a budget of
//! fetches and bytes, refusals become warnings and the picture is still made.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use blitz_traits::net::{Bytes, NetHandler, NetProvider, Request, Url};

use super::root::file_relative;
use super::{
    FILE_ACCESS, FILE_CAPABILITY, MAX_FETCHES, MAX_RESOURCE, MAX_TOTAL_BYTES, Root, decode_data,
};
use crate::error::RenderError;
use crate::limits::Limits;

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
