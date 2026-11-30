//! Checks and preparation of the page text before the engine sees it.
//!
//! Pattern: Specification - the depth, source and style sheet rules as plain functions over plain values.

use blitz_dom::NodeId;
use blitz_html::HtmlDocument;

use super::{RenderJob, Source};
use crate::error::RenderError;
use crate::limits::Limits;
use crate::net::{self, Root};

/// Deepest nesting of elements a page may have. Layout and paint recurse over the depth; html5ever does not limit it (browsers cut at
/// 512). Deeper is 413, found by an iterative walk before any recursion starts.
pub const MAX_DEPTH: usize = 512;

/// Depth of the deepest node below `top` (`top` itself is 1), counted without recursion.
pub(super) fn nesting_depth(doc: &HtmlDocument, top: NodeId) -> usize {
    let mut deepest = 0;
    let mut todo: Vec<(NodeId, usize)> = vec![(top, 1)];
    while let Some((id, depth)) = todo.pop() {
        deepest = deepest.max(depth);
        if let Some(node) = doc.get_node(id) {
            todo.extend(node.children.iter().map(|c| (*c, depth + 1)));
        }
    }
    deepest
}

pub(super) fn prepare_source(
    job: &RenderJob,
    root: Option<&Root>,
    limits: &Limits,
) -> Result<(String, Option<String>), RenderError> {
    match &job.source {
        Source::Html(h) => {
            if h.len() as u64 > limits.max_html_bytes {
                return Err(RenderError::too_large("html text is too large"));
            }
            Ok((h.clone(), root.and_then(Root::base_url)))
        }
        Source::Address(a) => {
            let loaded = net::load_top(root, a, limits.max_html_bytes)?;
            let text = String::from_utf8(loaded.bytes)
                .map_err(|_| RenderError::invalid("the page is not UTF-8"))?;
            Ok((text, loaded.base))
        }
    }
}

/// The style sheets go behind the page as `<style>`; a text that could end the element or open another tag is refused.
pub(super) fn with_sheets(
    mut html: String,
    sheets: &[String],
    limits: &Limits,
) -> Result<String, RenderError> {
    let total: u64 = sheets.iter().map(|s| s.len() as u64).sum();
    if sheets.len() as u64 > u64::from(limits.max_stylesheets)
        || total > limits.max_stylesheets_total_bytes
        || sheets
            .iter()
            .any(|s| s.len() as u64 > limits.max_stylesheet_bytes)
    {
        return Err(RenderError::too_large("userStylesheets are too large"));
    }
    for s in sheets {
        if s.contains("</") || s.contains("<!--") || s.contains('\0') {
            return Err(RenderError::invalid(
                "userStylesheets must be CSS text (no `</`, no `<!--`, no NUL)",
            ));
        }
        html.push_str("\n<style>");
        html.push_str(s);
        html.push_str("</style>");
    }
    Ok(html)
}
