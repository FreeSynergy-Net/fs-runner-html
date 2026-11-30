//! The program: `serve` (the socket service), `--check render.html` (the launcher's question), `render` (a test tool, the only
//! place that writes a PNG).
//!
//! Pattern: Command (one subcommand per job, as `fs-tasks serve`).

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;

use fs_rpc::{
    MODULE_IDLE, ServerIdentity, Serving, Shared, default_socket, run_until_signal_serving,
};
use fs_runner_html::engine::{BlitzCpu, HtmlRenderer, RenderJob, Source};
use fs_runner_html::service::{DEADLINE_ENV, Guard, RendererService};

const USAGE: &str = "fs-runner-html serve [--socket PATH]\n\
fs-runner-html --check render.html\n\
fs-runner-html render --root DIR --url ADDRESS|--html FILE --width N [--height N] [--scale F] [--scheme light|dark] [--css FILE]... --out FILE.png";

fn main() {
    std::process::exit(run(&std::env::args_os().skip(1).collect::<Vec<_>>()));
}

fn run(args: &[OsString]) -> i32 {
    let words: Vec<String> = args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    match words.first().map(String::as_str) {
        Some("--check") => check(words.get(1).map(String::as_str)),
        Some("serve") => serve(&words[1..]),
        Some("render") => render(&words[1..]),
        Some("-h" | "--help") | None => {
            println!("{USAGE}");
            0
        }
        Some(other) => {
            eprintln!("fs-runner-html: unknown argument {other}\n{USAGE}");
            2
        }
    }
}

/// Exit 0 when this program offers the capability (0 and a line per capability on stdout), 1 when it does not, 2 for no argument.
fn check(capability: Option<&str>) -> i32 {
    let Some(id) = capability else {
        eprintln!("fs-runner-html --check needs a capability id\n{USAGE}");
        return 2;
    };
    let caps = BlitzCpu::default().support();
    for e in caps.entries() {
        println!("{}\t{}\t{}", e.capability, e.supported, e.reason);
    }
    i32::from(!caps.is_supported(id))
}

fn serve(args: &[String]) -> i32 {
    let socket = match args {
        [] => default_socket("runner-html"),
        [flag, path] if flag == "--socket" && !path.is_empty() && !path.starts_with("--") => {
            Some(PathBuf::from(path))
        }
        _ => {
            eprintln!("fs-runner-html serve: unknown argument\n{USAGE}");
            return 2;
        }
    };
    let Some(socket) = socket else {
        eprintln!("fs-runner-html serve: no default socket (no $XDG_RUNTIME_DIR): pass --socket");
        return 2;
    };
    let identity = ServerIdentity::new("fs-runner-html", env!("CARGO_PKG_VERSION"));
    // A module service ends after a minute without a user; the launcher starts it again when it is needed.
    let serving = Serving::new(identity).with_idle_timeout(MODULE_IDLE);
    let deadline =
        match fs_runner_html::service::deadline_from(std::env::var(DEADLINE_ENV).ok().as_deref()) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("fs-runner-html serve: {e}");
                return 2;
            }
        };
    let guard = Guard {
        deadline,
        ..Guard::default()
    };
    let engine: Arc<dyn HtmlRenderer> = Arc::new(BlitzCpu::default());
    let served = run_until_signal_serving(&socket, serving, || async move {
        Ok(Shared(
            RendererService::new(engine)
                .with_guard(guard)
                .into_client()
                .client,
        ))
    });
    match served {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("fs-runner-html serve: {e}");
            1
        }
    }
}

fn render(args: &[String]) -> i32 {
    match render_cli(args) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("fs-runner-html render: {e}");
            1
        }
    }
}

fn render_cli(args: &[String]) -> Result<(), String> {
    let (mut root, mut url, mut html, mut out) = (String::new(), None, None, None);
    let (mut width, mut height, mut scale, mut dark) = (None::<u32>, 0_u32, 1.0_f32, false);
    let mut sheets = Vec::new();
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let mut val = || {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        match flag.as_str() {
            "--root" => root = val()?,
            "--url" => url = Some(val()?),
            "--html" => html = Some(val()?),
            "--width" => width = Some(val()?.parse().map_err(|e| format!("--width: {e}"))?),
            "--height" => height = val()?.parse().map_err(|e| format!("--height: {e}"))?,
            "--scale" => scale = val()?.parse().map_err(|e| format!("--scale: {e}"))?,
            "--scheme" => dark = matches!(val()?.as_str(), "dark"),
            "--css" => sheets.push(std::fs::read_to_string(val()?).map_err(|e| e.to_string())?),
            "--out" => out = Some(val()?),
            other => return Err(format!("unknown argument {other}")),
        }
    }
    let source = match (url, html) {
        (Some(u), None) => Source::Address(u),
        (None, Some(f)) => Source::Html(std::fs::read_to_string(f).map_err(|e| e.to_string())?),
        _ => return Err("exactly one of --url and --html".into()),
    };
    let out = out.ok_or("--out is needed")?;
    let job = RenderJob {
        source,
        root,
        width: width.ok_or("--width is needed")?,
        height,
        max_height: 0,
        scale,
        dark,
        user_stylesheets: sheets,
    };
    let pic = BlitzCpu::default()
        .render(&job)
        .map_err(|e| e.to_string())?;
    for w in &pic.warnings {
        eprintln!("warning: {w}");
    }
    let file = std::fs::File::create(&out).map_err(|e| e.to_string())?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), pic.width, pic.height);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()
        .and_then(|mut w| w.write_image_data(&pic.rgba8))
        .map_err(|e| e.to_string())?;
    println!("{out}: {} x {} px", pic.width, pic.height);
    Ok(())
}
