//! Tests of the service: gate, deadline, nesting, request limits.
//!
//! Pattern: Test Double - a `Slow` engine stands in for the real one to watch gate and watchdog.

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
