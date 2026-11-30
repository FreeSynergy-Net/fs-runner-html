//! The contract `render.capnp` over the socket.
//!
//! Pattern: Adapter + Facade - `RendererService` is what the program serves; it translates the wire form into plain values, hands
//! them to an [`HtmlRenderer`] and translates the answer back. No picture logic lives here. Same shape as the module services
//! (`fs-tasks-server`): the transport (`fs-rpc`) checks who calls, serves, and ends the process after a minute without a user.

use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use capnp_rpc::new_client;
use fs_interfaces::common_capnp::problem;
use fs_interfaces::render_capnp::{self, ColorScheme, renderer, source};

use crate::engine::{HtmlRenderer, Picture, RenderJob, Source};
use crate::error::RenderError;
use crate::limits::Limits;

/// Version of the contract this service speaks (draft, `render.capnp` 0.1).
pub const CONTRACT_VERSION: &str = "0.1";

/// Stack of the thread that draws. Taffy layout and painting recurse over the depth of the page and html5ever does not limit
/// the nesting, so the 2 MiB of a pool thread are too few; 64 MiB is only reserved address space and is touched when used.
pub const RENDER_STACK: usize = 64 * 1024 * 1024;
/// A render that takes longer ends the process (see [`Guard`]); this is the default, `FS_RUNNER_HTML_DEADLINE_SECS` sets another.
pub const DEFAULT_DEADLINE: Duration = Duration::from_secs(10);
/// Name of the environment variable that sets the deadline in seconds.
pub const DEADLINE_ENV: &str = "FS_RUNNER_HTML_DEADLINE_SECS";
/// Exit code after a missed deadline (`EX_TEMPFAIL`: try again; the launcher starts the service again).
pub const EXIT_DEADLINE: i32 = 75;
/// Time between the answer "too slow" and the end of the process, so the answer can leave.
const GRACE: Duration = Duration::from_millis(500);

/// Pattern: Watchdog - what happens when a render is too slow. A thread cannot be stopped, so the process is the border: the
/// caller gets a problem (504, `deadlineProblemType`), and after a short grace `expire` ends the process.
#[derive(Clone, Copy)]
pub struct Guard {
    /// Longest time one render may take.
    pub deadline: Duration,
    /// Called after the grace when the deadline is missed; the default ends the process with [`EXIT_DEADLINE`].
    pub expire: fn(),
}

fn exit_process() {
    eprintln!(
        "fs-runner-html: a render missed its deadline; ending the process (exit {EXIT_DEADLINE})"
    );
    std::process::exit(EXIT_DEADLINE);
}

impl Default for Guard {
    fn default() -> Self {
        Self {
            deadline: DEFAULT_DEADLINE,
            expire: exit_process,
        }
    }
}

/// The deadline from the value of [`DEADLINE_ENV`] (`None` = not set = default).
///
/// # Errors
/// Text for a value that is not a whole number of seconds above 0.
pub fn deadline_from(value: Option<&str>) -> Result<Duration, String> {
    match value {
        None => Ok(DEFAULT_DEADLINE),
        Some(v) => match v.trim().parse::<u64>() {
            Ok(s) if s > 0 => Ok(Duration::from_secs(s)),
            _ => Err(format!(
                "{DEADLINE_ENV} must be a whole number of seconds above 0, not {v:?}"
            )),
        },
    }
}

/// The root capability of the runner.
pub struct RendererService {
    engine: Arc<dyn HtmlRenderer>,
    // One picture at a time: a page can take much memory, and the engine is not asked to share.
    gate: Arc<tokio::sync::Semaphore>,
    guard: Guard,
}

impl RendererService {
    /// Serve `engine`.
    #[must_use]
    pub fn new(engine: Arc<dyn HtmlRenderer>) -> Self {
        Self {
            engine,
            gate: Arc::new(tokio::sync::Semaphore::new(1)),
            guard: Guard::default(),
        }
    }

    /// Another [`Guard`] (the deadline from the settings; a test).
    #[must_use]
    pub fn with_guard(mut self, guard: Guard) -> Self {
        self.guard = guard;
        self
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

fn read_job(
    request: render_capnp::render_request::Reader<'_>,
    limits: &Limits,
) -> Result<RenderJob, RenderError> {
    let bad = |e: capnp::Error| RenderError::invalid(format!("request: {e}"));
    let source = match request
        .get_source()
        .map_err(bad)?
        .which()
        .map_err(|e| RenderError::invalid(e.to_string()))?
    {
        source::Which::Html(t) => Source::Html({
            let t = t.map_err(bad)?;
            if t.len() as u64 > limits.max_html_bytes {
                return Err(RenderError::too_large("html text is too large"));
            }
            t.to_string()
                .map_err(|e| RenderError::invalid(e.to_string()))?
        }),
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
    // Limits before anything is copied: a list of millions of texts must not be multiplied in memory first.
    if sheets.len() > limits.max_stylesheets {
        return Err(RenderError::too_large("too many userStylesheets"));
    }
    let mut css_bytes = 0_u64;
    let mut user_stylesheets = Vec::new();
    for i in 0..sheets.len() {
        let s = sheets.get(i).map_err(bad)?;
        let len = s.len() as u64;
        css_bytes = css_bytes.saturating_add(len);
        if len > limits.max_stylesheet_bytes || css_bytes > limits.max_stylesheets_total_bytes {
            return Err(RenderError::too_large("userStylesheets are too large"));
        }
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

type Outcome = Result<Picture, RenderError>;
type Slot = Arc<Mutex<Option<tokio::sync::oneshot::Sender<Outcome>>>>;

/// Hand `outcome` over once; whoever is first (the render or the watchdog) wins.
fn deliver(slot: &Slot, outcome: Outcome) {
    if let Ok(mut s) = slot.lock()
        && let Some(tx) = s.take()
    {
        let _ = tx.send(outcome);
    }
}

/// Render while holding the one place of `gate`, on a thread of its own with a big stack and a watchdog.
///
/// The place is given back by the thread that draws, when it is done - not by this future: a client that cancels or disconnects
/// drops the future, but the thread cannot be stopped, and a place given back too early would let the next render start while
/// the old one still takes memory and CPU. The watchdog does not depend on the future either: when the render is not done after
/// `guard.deadline`, it answers with a problem and, after the grace, calls `guard.expire` (the process ends).
async fn render_exclusive(
    gate: Arc<tokio::sync::Semaphore>,
    engine: Arc<dyn HtmlRenderer>,
    job: RenderJob,
    guard: Guard,
) -> Result<Outcome, capnp::Error> {
    let permit = gate
        .acquire_owned()
        .await
        .map_err(|_| capnp::Error::failed("render gate closed".into()))?;
    let failed = |what: &str, e: std::io::Error| capnp::Error::failed(format!("{what}: {e}"));
    let (tx, rx) = tokio::sync::oneshot::channel();
    let slot: Slot = Arc::new(Mutex::new(Some(tx)));
    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
    let watch = slot.clone();
    std::thread::Builder::new()
        .name("render-watchdog".into())
        .spawn(move || {
            if done_rx.recv_timeout(guard.deadline)
                == Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            {
                deliver(
                    &watch,
                    Err(RenderError::deadline(format!(
                        "the render took longer than {} s (deadline); the service restarts",
                        guard.deadline.as_secs()
                    ))),
                );
                std::thread::sleep(GRACE);
                (guard.expire)();
            }
        })
        .map_err(|e| failed("cannot start the watchdog", e))?;
    // If starting fails, the closure (with the place and `done_tx`) is dropped: the place returns, the watchdog ends.
    std::thread::Builder::new()
        .name("render".into())
        .stack_size(RENDER_STACK)
        .spawn(move || {
            let out = engine.render(&job);
            deliver(&slot, out);
            drop(permit);
            let _ = done_tx.send(());
        })
        .map_err(|e| failed("cannot start the render thread", e))?;
    rx.await
        .map_err(|_| capnp::Error::failed("the renderer stopped".into()))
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
        out.set_max_html_bytes(l.max_html_bytes);
        out.set_max_stylesheet_bytes(l.max_stylesheet_bytes);
        out.set_max_stylesheets(l.max_stylesheets);
        out.set_max_stylesheets_total_bytes(l.max_stylesheets_total_bytes);
        Ok(())
    }

    async fn render(
        self: Rc<Self>,
        params: renderer::RenderParams,
        mut results: renderer::RenderResults,
    ) -> Done {
        let job = read_job(params.get()?.get_request()?, &self.engine.limits());
        let outcome = match job {
            Err(e) => Err(e),
            Ok(job) => {
                render_exclusive(self.gate.clone(), self.engine.clone(), job, self.guard).await?
            }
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
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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
            let first = tokio::task::spawn_local(render_exclusive(
                gate.clone(),
                slow.clone(),
                some_job(),
                Guard::default(),
            ));
            tokio::time::sleep(Duration::from_millis(50)).await;
            first.abort(); // the client went away
            let _ = first.await;
            assert_eq!(
                gate.available_permits(),
                0,
                "the place was given back too early"
            );
            let second =
                render_exclusive(gate.clone(), slow.clone(), some_job(), Guard::default()).await;
            assert!(second.unwrap().is_ok());
        });
        assert_eq!(
            slow.most.load(Ordering::SeqCst),
            1,
            "two renders overlapped"
        );
    }

    static EXPIRED: AtomicBool = AtomicBool::new(false);
    fn mark_expired() {
        EXPIRED.store(true, Ordering::SeqCst);
    }

    fn run_one(
        engine: Arc<dyn HtmlRenderer>,
        job: RenderJob,
        guard: Guard,
    ) -> Result<Outcome, capnp::Error> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let gate = Arc::new(tokio::sync::Semaphore::new(1));
        rt.block_on(render_exclusive(gate, engine, job, guard))
    }

    /// A render that does not end: the caller gets a problem at the deadline, then (after the grace) the process would end.
    #[test]
    fn a_render_past_the_deadline_gets_a_problem_and_expires() {
        let guard = Guard {
            deadline: Duration::from_millis(200),
            expire: mark_expired,
        };
        let started = std::time::Instant::now();
        let out = run_one(Arc::new(Slow::default()), some_job(), guard)
            .unwrap()
            .unwrap_err();
        assert_eq!(out.kind, crate::error::Kind::Deadline);
        assert!(out.detail.contains("deadline"), "{out}");
        assert!(
            started.elapsed() < Duration::from_millis(290),
            "{:?}",
            started.elapsed()
        );
        assert!(!EXPIRED.load(Ordering::SeqCst), "expired before the grace");
        std::thread::sleep(Duration::from_millis(900));
        assert!(
            EXPIRED.load(Ordering::SeqCst),
            "the process would not have ended"
        );
    }

    /// Deeply nested `<div>` (2000, 10000): no crash of the process, a clean 413. (100000 was run by hand too: also 413, but the parser
    /// needs 124 s for it in a debug build; that is what the deadline is for.)
    #[test]
    fn deeply_nested_html_does_not_crash_the_process() {
        for depth in [2_000_usize, 10_000] {
            let html = format!("{}x{}", "<div>".repeat(depth), "</div>".repeat(depth));
            let mut job = some_job();
            job.source = Source::Html(html);
            job.width = 100;
            job.height = 100;
            let guard = Guard {
                deadline: Duration::from_secs(120),
                expire: || (),
            };
            let out = run_one(Arc::new(BlitzCpu::default()), job, guard).unwrap();
            // reaching this line means the process lives; the page is deeper than MAX_DEPTH: a clean 413
            assert_eq!(out.as_ref().unwrap_err().kind, crate::error::Kind::TooLarge);
            eprintln!(
                "depth {depth}: {}",
                out.map_or_else(
                    |e| e.to_string(),
                    |p| format!("picture {}x{}", p.width, p.height)
                )
            );
        }
    }

    #[test]
    fn the_deadline_comes_from_the_environment_value() {
        assert_eq!(deadline_from(None).unwrap(), DEFAULT_DEADLINE);
        assert_eq!(
            deadline_from(Some(" 30 ")).unwrap(),
            Duration::from_secs(30)
        );
        for bad in ["0", "-1", "abc", "", "1.5"] {
            assert!(deadline_from(Some(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn read_job_checks_the_limits_before_copying() {
        use crate::error::Kind;
        let mut msg = capnp::message::Builder::new_default();
        let mut req = msg.init_root::<render_capnp::render_request::Builder>();
        req.reborrow().init_source().set_html("x");
        req.reborrow().init_surface().set_width(10);
        let n = Limits::default().max_stylesheets + 1;
        let mut sheets = req.reborrow().init_user_stylesheets(n);
        for i in 0..n {
            sheets.set(i, "p{}");
        }
        let e = read_job(req.into_reader(), &Limits::default()).unwrap_err();
        assert_eq!(e.kind, Kind::TooLarge, "{e}");
    }
}
