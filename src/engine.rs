//! The port and its one engine.
//!
//! Pattern: Adapter - Blitz (with the CPU painter of Vello) behind OUR `HtmlRenderer`; another engine can take its place without a
//! consumer noticing. The trait speaks plain Rust values, never an engine type.

mod page;
mod pixels;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use anyrender::render_to_buffer;
use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_dom::DocumentConfig;
use blitz_html::HtmlDocument;
use blitz_paint::paint_scene;
use blitz_traits::shell::{ColorScheme, Viewport};
use fs_interfaces::Capabilities;

use crate::error::RenderError;
use crate::limits::{self, Limits};
use crate::net::{self, Root, SafeNet};

pub use page::MAX_DEPTH;
pub use pixels::unpremultiply;

use page::{nesting_depth, prepare_source, with_sheets};
use pixels::ENGINE_PREMULTIPLIED;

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
