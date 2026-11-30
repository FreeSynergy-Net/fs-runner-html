//! What the page may read: `data:` addresses and files below `root`, nothing else.
//!
//! Pattern: Proxy (a protection proxy in front of the file system) behind the engine's `NetProvider` port - the engine asks, this
//! decides. A file is opened ONCE, with the kernel resolving the path below an open directory handle (`openat2` with
//! `RESOLVE_BENEATH`): there is no string comparison of paths and no gap between check and use; `..`, absolute links and links
//! that lead out end in 403. Systems without `openat2` (everything but Linux) do not read files at all: `file:` is refused
//! with 501 `render.html.file` (fail closed; a canonicalise-then-open fallback has a gap between check and use).
//! Per render the provider keeps a budget (number of fetches, bytes together): beyond it nothing more is loaded.
//!
//! Parts: `root` (the open directory), `data` (`data:` addresses), `safe` (the provider with its budget).

mod data;
mod root;
mod safe;
#[cfg(test)]
mod tests;

use blitz_traits::net::Url;

use crate::error::RenderError;
use root::file_relative;

pub use data::decode_data;
pub use root::Root;
pub use safe::SafeNet;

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
