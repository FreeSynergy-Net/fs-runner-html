//! `data:` addresses.
//!
//! Pattern: Adapter (data) - the RFC 2397 text form into media type and bytes, with a size cap before and after decoding.

use base64::Engine as _;

use super::MAX_RESOURCE;
use crate::error::RenderError;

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
