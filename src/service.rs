//! The contract `render.capnp` over the socket.
//!
//! Pattern: Adapter + Facade - `RendererService` is what the program serves; it translates the wire form into plain values, hands
//! them to an [`HtmlRenderer`] and translates the answer back. No picture logic lives here. Same shape as the module services
//! (`fs-tasks-server`): the transport (`fs-rpc`) checks who calls, serves, and ends the process after a minute without a user.

use std::rc::Rc;
use std::sync::Arc;

use capnp_rpc::new_client;
use fs_interfaces::common_capnp::problem;
use fs_interfaces::render_capnp::{self, ColorScheme, renderer, source};

use crate::engine::{HtmlRenderer, Picture, RenderJob, Source};
use crate::error::RenderError;

/// Version of the contract this service speaks (draft, `render.capnp` 0.1).
pub const CONTRACT_VERSION: &str = "0.1";

/// The root capability of the runner.
pub struct RendererService {
    engine: Arc<dyn HtmlRenderer>,
    // One picture at a time: a page can take much memory, and the engine is not asked to share.
    gate: Arc<tokio::sync::Semaphore>,
}

impl RendererService {
    /// Serve `engine`.
    #[must_use]
    pub fn new(engine: Arc<dyn HtmlRenderer>) -> Self {
        Self {
            engine,
            gate: Arc::new(tokio::sync::Semaphore::new(1)),
        }
    }

    /// The capability to hand to `fs_rpc`.
    #[must_use]
    pub fn into_client(self) -> renderer::Client {
        new_client(self)
    }
}

fn write_problem(e: &RenderError, mut p: problem::Builder<'_>) {
    p.set_type(e.type_uri());
    p.set_title(e.title());
    p.set_detail(e.detail.as_str());
    p.set_status(e.status());
}

fn read_job(request: render_capnp::render_request::Reader<'_>) -> Result<RenderJob, RenderError> {
    let bad = |e: capnp::Error| RenderError::invalid(format!("request: {e}"));
    let source = match request
        .get_source()
        .map_err(bad)?
        .which()
        .map_err(|e| RenderError::invalid(e.to_string()))?
    {
        source::Which::Html(t) => Source::Html(
            t.map_err(bad)?
                .to_string()
                .map_err(|e| RenderError::invalid(e.to_string()))?,
        ),
        source::Which::Address(t) => Source::Address(
            t.map_err(bad)?
                .to_string()
                .map_err(|e| RenderError::invalid(e.to_string()))?,
        ),
    };
    let root = request
        .get_root()
        .map_err(bad)?
        .to_string()
        .map_err(|e| RenderError::invalid(e.to_string()))?;
    if root.len() > 4096 {
        return Err(RenderError::invalid("root is too long"));
    }
    let surface = request.get_surface().map_err(bad)?;
    let dark = matches!(request.get_color_scheme(), Ok(ColorScheme::Dark));
    let sheets = request.get_user_stylesheets().map_err(bad)?;
    let mut user_stylesheets = Vec::new();
    for i in 0..sheets.len() {
        let s = sheets.get(i).map_err(bad)?;
        user_stylesheets.push(
            s.to_string()
                .map_err(|e| RenderError::invalid(e.to_string()))?,
        );
    }
    Ok(RenderJob {
        source,
        root,
        width: surface.get_width(),
        height: surface.get_height(),
        max_height: surface.get_max_height(),
        scale: request.get_scale(),
        dark,
        user_stylesheets,
    })
}

/// Render while holding the one place of `gate`. The place is given back by the thread that draws, when it is done - not by
/// this future: a client that cancels or disconnects drops the future, but the thread cannot be stopped, and a place given back
/// too early would let the next render start while the old one still takes memory and CPU.
async fn render_exclusive(
    gate: Arc<tokio::sync::Semaphore>,
    engine: Arc<dyn HtmlRenderer>,
    job: RenderJob,
) -> Result<Result<Picture, RenderError>, capnp::Error> {
    let permit = gate
        .acquire_owned()
        .await
        .map_err(|_| capnp::Error::failed("render gate closed".into()))?;
    // The engine is CPU work and not `Send` inside: the whole call runs on a thread of its own.
    tokio::task::spawn_blocking(move || {
        let out = engine.render(&job);
        drop(permit);
        out
    })
    .await
    .map_err(|e| capnp::Error::failed(format!("the renderer stopped: {e}")))
}

type Done = Result<(), capnp::Error>;

impl renderer::Server for RendererService {
    async fn support_report(
        self: Rc<Self>,
        _: renderer::SupportReportParams,
        mut results: renderer::SupportReportResults,
    ) -> Done {
        self.engine
            .support()
            .write(CONTRACT_VERSION, results.get().init_report());
        Ok(())
    }

    async fn limits(
        self: Rc<Self>,
        _: renderer::LimitsParams,
        mut results: renderer::LimitsResults,
    ) -> Done {
        let l = self.engine.limits();
        let mut out = results.get().init_limits();
        out.set_max_width(l.max_width);
        out.set_max_height(l.max_height);
        out.set_max_pixels(l.max_pixels);
        out.set_max_scale(l.max_scale);
        Ok(())
    }

    async fn render(
        self: Rc<Self>,
        params: renderer::RenderParams,
        mut results: renderer::RenderResults,
    ) -> Done {
        let job = read_job(params.get()?.get_request()?);
        let outcome = match job {
            Err(e) => Err(e),
            Ok(job) => render_exclusive(self.gate.clone(), self.engine.clone(), job).await?,
        };
        let mut result = results.get().init_result();
        match outcome {
            Ok(Picture {
                width,
                height,
                rgba8,
                warnings,
            }) => {
                let mut image = result.reborrow().init_image();
                image.set_width(width);
                image.set_height(height);
                image.set_rgba8(&rgba8);
                let mut list =
                    result.init_warnings(u32::try_from(warnings.len()).unwrap_or(u32::MAX));
                for (i, w) in (0u32..).zip(&warnings) {
                    write_problem(w, list.reborrow().get(i));
                }
            }
            Err(e) => write_problem(&e, result.init_problem()),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::BlitzCpu;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    /// An engine that takes its time and counts how many renders run at once.
    #[derive(Default)]
    struct Slow {
        now: AtomicUsize,
        most: AtomicUsize,
    }

    impl HtmlRenderer for Slow {
        fn limits(&self) -> crate::limits::Limits {
            BlitzCpu::default().limits()
        }
        fn support(&self) -> fs_interfaces::Capabilities {
            BlitzCpu::default().support()
        }
        fn render(&self, _job: &RenderJob) -> Result<Picture, RenderError> {
            let n = self.now.fetch_add(1, Ordering::SeqCst) + 1;
            self.most.fetch_max(n, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(300));
            self.now.fetch_sub(1, Ordering::SeqCst);
            Ok(Picture {
                width: 1,
                height: 1,
                rgba8: vec![0; 4],
                warnings: vec![],
            })
        }
    }

    pub(super) fn some_job() -> RenderJob {
        RenderJob {
            source: Source::Html("x".into()),
            root: String::new(),
            width: 1,
            height: 1,
            max_height: 0,
            scale: 1.0,
            dark: false,
            user_stylesheets: vec![],
        }
    }

    /// Start a render, cancel it (drop the future) while it draws, start the next one: they must not overlap.
    #[test]
    fn a_cancelled_call_keeps_its_place_until_the_thread_is_done() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let slow = Arc::new(Slow::default());
        let gate = Arc::new(tokio::sync::Semaphore::new(1));
        tokio::task::LocalSet::new().block_on(&rt, async {
            let first =
                tokio::task::spawn_local(render_exclusive(gate.clone(), slow.clone(), some_job()));
            tokio::time::sleep(Duration::from_millis(50)).await;
            first.abort(); // the client went away
            let _ = first.await;
            assert_eq!(
                gate.available_permits(),
                0,
                "the place was given back too early"
            );
            let second = render_exclusive(gate.clone(), slow.clone(), some_job()).await;
            assert!(second.unwrap().is_ok());
        });
        assert_eq!(
            slow.most.load(Ordering::SeqCst),
            1,
            "two renders overlapped"
        );
    }
}
