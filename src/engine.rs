//! The port and its one engine.
//!
//! Pattern: Adapter - Blitz (with the CPU painter of Vello) behind OUR `HtmlRenderer`; another engine can take its place without a
//! consumer noticing. The trait speaks plain Rust values, never an engine type.

use std::sync::Arc;

use anyrender::render_to_buffer;
use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_dom::{DocumentConfig, NodeId};
use blitz_html::HtmlDocument;
use blitz_paint::paint_scene;
use blitz_traits::shell::{ColorScheme, Viewport};
use fs_interfaces::Capabilities;

use crate::error::RenderError;
use crate::limits::{self, Limits};
use crate::net::{self, Root, SafeNet};

/// Deepest nesting of elements a page may have. Layout and paint recurse over the depth; html5ever does not limit it (browsers cut at
/// 512). Deeper is 413, found by an iterative walk before any recursion starts.
pub const MAX_DEPTH: usize = 512;
/// Layout height (CSS pixels) used for `100vh` when the picture is as high as its content.
const CONTENT_VIEWPORT_HEIGHT: u32 = 800;

/// What to draw (the `Source` of the contract).
#[derive(Clone, Debug)]
pub enum Source {
    /// The HTML text itself.
    Html(String),
    /// A `file:` or `data:` address.
    Address(String),
}

/// One request as plain values.
#[derive(Clone, Debug)]
pub struct RenderJob {
    /// What to draw.
    pub source: Source,
    /// Absolute directory below which files may be read; empty = none.
    pub root: String,
    /// CSS pixels, 0 refused.
    pub width: u32,
    /// CSS pixels, 0 = content height.
    pub height: u32,
    /// Upper limit for height 0; 0 = not set.
    pub max_height: u32,
    /// Device pixels per CSS pixel.
    pub scale: f32,
    /// `@media (prefers-color-scheme: dark)`.
    pub dark: bool,
    /// CSS laid over the page.
    pub user_stylesheets: Vec<String>,
}

/// A finished picture: RGBA8, straight alpha, sRGB, rows top to bottom, no padding.
#[derive(Debug)]
pub struct Picture {
    /// Device pixels.
    pub width: u32,
    /// Device pixels.
    pub height: u32,
    /// `width * height * 4` bytes.
    pub rgba8: Vec<u8>,
    /// What did not stop the picture.
    pub warnings: Vec<RenderError>,
}

/// Pattern: Adapter (port) - the one door to an HTML renderer. Stateless: one call, one picture.
pub trait HtmlRenderer: Send + Sync {
    /// What this renderer does at most.
    fn limits(&self) -> Limits;
    /// What it can and cannot do (`render.html` yes; net and script never).
    fn support(&self) -> Capabilities;
    /// Draw the page.
    ///
    /// # Errors
    /// A problem of the contract: no picture.
    fn render(&self, job: &RenderJob) -> Result<Picture, RenderError>;
}

/// Blitz with the CPU painter (no GPU, no window, no network, no script).
#[derive(Clone, Copy, Debug, Default)]
pub struct BlitzCpu {
    limits: Limits,
}

impl BlitzCpu {
    /// An engine with other limits (a test).
    #[must_use]
    pub fn with_limits(limits: Limits) -> Self {
        Self { limits }
    }
}

/// The painter of the engine writes premultiplied alpha (measured by the test `engine::tests::alpha_is_straight`).
const ENGINE_PREMULTIPLIED: bool = true;

/// Premultiplied to straight alpha, once, in place.
pub fn unpremultiply(rgba: &mut [u8]) {
    for px in rgba.chunks_exact_mut(4) {
        let a = u32::from(px[3]);
        if a == 0 || a == 255 {
            if a == 0 {
                px[..3].fill(0);
            }
            continue;
        }
        for c in &mut px[..3] {
            // Round to nearest; the value cannot exceed 255 for a valid premultiplied pixel.
            let v = (u32::from(*c) * 255 + a / 2) / a;
            *c = u8::try_from(v.min(255)).unwrap_or(255);
        }
    }
}

/// Depth of the deepest node below `top` (`top` itself is 1), counted without recursion.
fn nesting_depth(doc: &HtmlDocument, top: NodeId) -> usize {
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

fn prepare_source(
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
fn with_sheets(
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

impl HtmlRenderer for BlitzCpu {
    fn limits(&self) -> Limits {
        self.limits
    }

    fn support(&self) -> Capabilities {
        let mut c = Capabilities::new("fs-runner-html");
        c.supported("render.html");
        if net::FILE_ACCESS {
            c.supported(net::FILE_CAPABILITY);
        } else {
            c.unsupported(
                net::FILE_CAPABILITY,
                "no safe way to open files below a root on this system (Linux only); file: is refused",
            );
        }
        c.unsupported(
            "render.html.net",
            "network is off by design: only data: and file: below root are read",
        )
        .unsupported("render.html.script", "no script engine, by design");
        c
    }

    fn render(&self, job: &RenderJob) -> Result<Picture, RenderError> {
        let plan = limits::plan(
            &self.limits,
            job.width,
            job.height,
            job.max_height,
            job.scale,
        )?;
        let root = if job.root.is_empty() {
            None
        } else {
            Some(Arc::new(Root::open(&job.root)?))
        };
        let (html, base_url) = prepare_source(job, root.as_deref(), &self.limits)?;
        let html = with_sheets(html, &job.user_stylesheets, &self.limits)?;

        let (net, warnings) = SafeNet::new(root, &self.limits);
        let layout_h = plan
            .height
            .unwrap_or(CONTENT_VIEWPORT_HEIGHT.min(plan.max_height));
        let scheme = if job.dark {
            ColorScheme::Dark
        } else {
            ColorScheme::Light
        };
        let viewport = Viewport::new(
            plan.device_width,
            (f64::from(layout_h) * f64::from(plan.scale)).ceil() as u32,
            plan.scale,
            scheme,
        );
        let mut doc = HtmlDocument::from_html(
            &html,
            DocumentConfig {
                base_url,
                net_provider: Some(Arc::new(net)),
                viewport: Some(viewport),
                ..Default::default()
            },
        );
        let depth = nesting_depth(&doc, doc.root_element().id);
        if depth > MAX_DEPTH {
            return Err(RenderError::too_large(format!(
                "the page is nested {depth} levels deep (at most {MAX_DEPTH})"
            )));
        }
        // The provider answers at once; a few rounds settle styles, sheets, fonts and images that depend on each other.
        for _ in 0..8 {
            doc.handle_messages();
            doc.resolve(0.0);
            if !doc.has_pending_critical_resources() && !doc.has_pending_events() {
                break;
            }
        }
        let content_h = f64::from(doc.root_element().final_layout().size.height);
        let height_css = match plan.height {
            Some(h) => f64::from(h),
            None => content_h.ceil().min(f64::from(plan.max_height)),
        };
        let (w, h) = limits::device_size(&self.limits, &plan, height_css)?;
        let (render_w, render_h) = (w, h);
        let mut rgba8 = render_to_buffer::<VelloCpuImageRenderer, _>(
            |scene| {
                paint_scene(
                    scene,
                    &mut doc,
                    f64::from(plan.scale),
                    render_w,
                    render_h,
                    0,
                    0,
                );
            },
            w,
            h,
        );
        if ENGINE_PREMULTIPLIED {
            unpremultiply(&mut rgba8);
        }
        let expected = usize::try_from(u64::from(w) * u64::from(h) * 4).ok();
        if expected != Some(rgba8.len()) {
            return Err(RenderError::invalid(
                "the engine returned a buffer of the wrong size",
            ));
        }
        let warnings = warnings.lock().map(|w| w.clone()).unwrap_or_default();
        Ok(Picture {
            width: w,
            height: h,
            rgba8,
            warnings,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Kind;

    fn job(html: &str) -> RenderJob {
        RenderJob {
            source: Source::Html(html.into()),
            root: String::new(),
            width: 40,
            height: 20,
            max_height: 0,
            scale: 1.0,
            dark: false,
            user_stylesheets: vec![],
        }
    }

    #[test]
    fn support_report_says_no_to_net_and_script() {
        let c = BlitzCpu::default().support();
        assert!(c.is_supported("render.html"));
        assert!(c.why_not("render.html.net").is_some());
        assert!(c.why_not("render.html.script").is_some());
    }

    #[test]
    fn nesting_up_to_the_limit_renders_and_deeper_is_413() {
        // 500 levels do not fit the 2 MiB stack of a test thread (debug build); the service gives the render 64 MiB.
        std::thread::Builder::new()
            .stack_size(crate::service::RENDER_STACK)
            .spawn(|| {
                let page = |n: usize| format!("{}x{}", "<div>".repeat(n), "</div>".repeat(n));
                assert!(
                    BlitzCpu::default()
                        .render(&job(&page(MAX_DEPTH - 10)))
                        .is_ok()
                );
                let e = BlitzCpu::default()
                    .render(&job(&page(MAX_DEPTH + 10)))
                    .unwrap_err();
                assert_eq!(e.kind, Kind::TooLarge, "{e}");
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn file_capability_follows_the_platform() {
        let c = BlitzCpu::default().support();
        assert_eq!(
            c.is_supported("render.html.file"),
            cfg!(target_os = "linux")
        );
        assert_eq!(
            c.why_not("render.html.file").is_some(),
            !cfg!(target_os = "linux")
        );
    }

    #[test]
    fn unpremultiply_restores_straight_alpha() {
        let mut px = [128, 0, 0, 128, 10, 20, 30, 255, 9, 9, 9, 0];
        unpremultiply(&mut px);
        assert_eq!(px, [255, 0, 0, 128, 10, 20, 30, 255, 0, 0, 0, 0]);
    }

    #[test]
    fn stylesheet_cannot_close_the_style_element() {
        let mut j = job("<p>x</p>");
        j.user_stylesheets = vec!["p{} </style><script>x</script>".into()];
        assert_eq!(
            BlitzCpu::default().render(&j).unwrap_err().kind,
            Kind::Invalid
        );
    }

    #[test]
    fn alpha_is_straight() {
        let j = job("<html><body style='margin:0;background:rgba(200,100,50,0.5)'></body></html>");
        let p = BlitzCpu::default().render(&j).unwrap();
        assert_eq!(p.rgba8.len(), 40 * 20 * 4);
        let px = &p.rgba8[(10 * 40 + 20) * 4..][..4];
        // straight alpha: the colour stays (200, 100, 50) while alpha is about 128; a second un-premultiply would lift it to 255
        assert!(
            (198..=202).contains(&px[0])
                && (98..=102).contains(&px[1])
                && (48..=52).contains(&px[2])
                && (126..=130).contains(&px[3]),
            "{px:?}"
        );
    }

    /// A style sheet that imports itself four times: without a budget this is 4^16 parses (Blitz limits only the depth).
    #[test]
    fn import_bomb_is_stopped_by_the_budget_with_one_warning() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            d.path().join("a.css"),
            "@import 'a.css'; @import 'a.css'; @import 'a.css'; @import 'a.css'; p{color:red}",
        )
        .unwrap();
        let mut j = job("<link rel=stylesheet href='file:a.css'><p>hi</p>");
        j.root = d.path().to_str().unwrap().into();
        let started = std::time::Instant::now();
        let p = BlitzCpu::default().render(&j).unwrap();
        assert!(started.elapsed().as_secs() < 30, "{:?}", started.elapsed());
        let budget: Vec<_> = p
            .warnings
            .iter()
            .filter(|w| w.detail.contains("budget"))
            .collect();
        assert_eq!(budget.len(), 1, "{:?}", p.warnings);
        assert_eq!(budget[0].kind, Kind::TooLarge);
    }

    #[test]
    fn file_sub_resource_outside_root_is_a_warning_not_an_error() {
        let d = tempfile::tempdir().unwrap();
        let mut j = job(
            "<link rel=stylesheet href='file:///etc/hostname'><link rel=stylesheet href='http://example.org/x.css'><p>hi</p>",
        );
        j.root = d.path().to_str().unwrap().into();
        let p = BlitzCpu::default().render(&j).unwrap();
        assert!(
            p.warnings.iter().any(|w| w.kind == Kind::OutsideRoot),
            "{:?}",
            p.warnings
        );
        assert!(
            p.warnings.iter().any(|w| w.kind == Kind::Unsupported),
            "{:?}",
            p.warnings
        );
    }

    /// `maxHtmlBytes` holds for the document however it comes: text, `data:` (decoded) or `file:` (size before the read).
    #[test]
    fn html_limit_holds_for_every_way_the_document_comes() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("p.html"), "<p>0123456789</p>").unwrap();
        let small = BlitzCpu::with_limits(Limits {
            max_html_bytes: 10,
            ..Limits::default()
        });
        let mut texts = vec![Source::Html("<p>0123456789</p>".into())];
        texts.push(Source::Address(
            "data:text/html,%3Cp%3E0123456789%3C/p%3E".into(),
        ));
        texts.push(Source::Address("file:p.html".into()));
        for source in texts {
            let mut j = job("");
            j.source = source.clone();
            j.root = d.path().to_str().unwrap().into();
            let e = small.render(&j).unwrap_err();
            assert_eq!(e.kind, Kind::TooLarge, "{source:?}: {e}");
        }
    }

    #[test]
    fn stylesheet_limits_are_413() {
        let l = Limits {
            max_stylesheet_bytes: 4,
            max_stylesheets: 2,
            max_stylesheets_total_bytes: 6,
            ..Limits::default()
        };
        let e = BlitzCpu::with_limits(l);
        for sheets in [
            vec!["p{}p{}"],
            vec!["p{}", "p{}", "p{}"],
            vec!["p{}", "p{ }"],
        ] {
            let mut j = job("<p>x</p>");
            j.user_stylesheets = sheets.iter().map(ToString::to_string).collect();
            assert_eq!(e.render(&j).unwrap_err().kind, Kind::TooLarge, "{sheets:?}");
        }
    }
}
