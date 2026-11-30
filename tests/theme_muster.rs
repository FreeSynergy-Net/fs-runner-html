//! The sample page with a theme laid over it: `var()`, `color-mix()` and `calc()` really work (pixel probes), and the help page draws.

use fs_runner_html::engine::{BlitzCpu, HtmlRenderer, Picture, RenderJob, Source};

fn dir(rel: &str) -> String {
    format!("{}/{rel}", env!("CARGO_MANIFEST_DIR"))
}

fn sheet(name: &str) -> String {
    std::fs::read_to_string(dir(&format!("tests/themes/{name}"))).unwrap()
}

fn render(page: &str, dark: bool, themes: &[&str]) -> Picture {
    let job = RenderJob {
        source: Source::Address(format!("file:{page}")),
        root: dir("tests/pages"),
        width: 600,
        height: 0,
        max_height: 0,
        scale: 1.0,
        dark,
        user_stylesheets: themes.iter().map(|t| sheet(t)).collect(),
    };
    BlitzCpu::default().render(&job).unwrap()
}

fn px(p: &Picture, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * p.width + x) * 4) as usize;
    p.rgba8[i..i + 4].try_into().unwrap()
}

fn near(a: [u8; 4], b: [u8; 4]) -> bool {
    a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 2)
}

#[test]
fn var_calc_and_color_mix_work_with_a_theme() {
    let p = render(
        "theme-muster.html",
        false,
        &["crisp.css", "crisp.light.css"],
    );
    // p1: var(--accent) = #0088ff from the theme (the page's own default is grey #777)
    assert!(
        near(px(&p, 5, 5), [0, 136, 255, 255]),
        "var: {:?}",
        px(&p, 5, 5)
    );
    // p2: color-mix(srgb, red 50%, blue)
    assert!(
        near(px(&p, 5, 25), [128, 0, 128, 255]),
        "color-mix: {:?}",
        px(&p, 5, 25)
    );
    // p3: calc(10px * 3 + 20px) = 50 px wide: x = 49 green, x = 51 page background
    assert!(
        near(px(&p, 49, 45), [0, 170, 0, 255]),
        "calc in: {:?}",
        px(&p, 49, 45)
    );
    assert!(
        near(px(&p, 51, 45), [255, 255, 255, 255]),
        "calc out: {:?}",
        px(&p, 51, 45)
    );
    // p4: margin-left var(--space-6) = 24 px (crisp), width calc(100% - 24px * 2)
    assert!(
        near(px(&p, 23, 65), [255, 255, 255, 255]),
        "p4 left: {:?}",
        px(&p, 23, 65)
    );
    assert!(
        near(px(&p, 24, 65), [0, 136, 255, 255]),
        "p4 start: {:?}",
        px(&p, 24, 65)
    );
    assert!(
        near(px(&p, 575, 65), [0, 136, 255, 255]),
        "p4 end: {:?}",
        px(&p, 575, 65)
    );
    assert!(
        near(px(&p, 577, 65), [255, 255, 255, 255]),
        "p4 after: {:?}",
        px(&p, 577, 65)
    );
}

#[test]
fn dark_scheme_answers_prefers_color_scheme() {
    let light = render("theme-muster.html", false, &[]);
    let dark = render("theme-muster.html", true, &[]);
    assert!(near(px(&light, 590, 90), [255, 255, 255, 255]));
    assert!(
        near(px(&dark, 590, 90), [30, 31, 36, 255]),
        "{:?}",
        px(&dark, 590, 90)
    );
}

#[test]
fn help_page_draws_and_is_content_high() {
    let p = render("hilfe.html", false, &[]);
    assert!(p.height > 300 && p.height < 2000, "{}", p.height);
    assert!(
        p.rgba8
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|c| c[0] != 255 || c[1] != 255 || c[2] != 255)
            .count()
            > 1000
    );
}
