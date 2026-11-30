//! Tests of the engine adapter.
//!
//! Pattern: Test Fixture - one `job` builder, then each test changes only what it examines.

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
