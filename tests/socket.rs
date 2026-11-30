//! The service over a real socket: the binary is started, called with the contract, and ends by itself when nobody uses it.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use fs_interfaces::render_capnp::{ColorScheme, renderer};

#[test]
fn render_over_the_socket_and_problems_as_data() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("r.sock");
    let mut child = Command::new(env!("CARGO_BIN_EXE_fs-runner-html"))
        .args(["serve", "--socket"])
        .arg(&sock)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let started = Instant::now();
    while !sock.exists() && started.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    tokio::task::LocalSet::new().block_on(&rt, async {
        let conn = fs_rpc::connect::<renderer::Client>(&sock).await.unwrap();
        let c = conn.client;

        let report = c.support_report_request().send().promise.await.unwrap();
        let report = report.get().unwrap().get_report().unwrap();
        assert_eq!(report.get_entries().unwrap().len(), 4);

        let lim = c.limits_request().send().promise.await.unwrap();
        assert!(lim.get().unwrap().get_limits().unwrap().get_max_pixels() * 4 < 64 * 1024 * 1024);
        let limits = lim.get().unwrap().get_limits().unwrap();
        assert!(
            limits.get_max_html_bytes() > 0
                && limits.get_max_stylesheets() > 0
                && limits.get_max_stylesheet_bytes() > 0
                && limits.get_max_stylesheets_total_bytes() > 0
        );

        let mut req = c.render_request();
        {
            let mut r = req.get().init_request();
            r.reborrow()
                .init_source()
                .set_html("<body style='margin:0;background:#00ff00'>");
            let mut s = r.reborrow().init_surface();
            s.set_width(30);
            s.set_height(10);
            r.set_scale(2.0);
            r.set_color_scheme(ColorScheme::Light);
        }
        let res = req.send().promise.await.unwrap();
        let res = res.get().unwrap().get_result().unwrap();
        assert!(res.get_problem().unwrap().get_type().unwrap().is_empty());
        let img = res.get_image().unwrap();
        assert_eq!((img.get_width(), img.get_height()), (60, 20));
        assert_eq!(img.get_rgba8().unwrap().len(), 60 * 20 * 4);
        assert_eq!(&img.get_rgba8().unwrap()[..4], &[0, 255, 0, 255]);

        // a problem comes as data, with its type, and the image is empty
        let mut req = c.render_request();
        {
            let mut r = req.get().init_request();
            r.reborrow().init_source().set_html("x");
            r.reborrow().init_surface().set_width(0);
        }
        let res = req.send().promise.await.unwrap();
        let res = res.get().unwrap().get_result().unwrap();
        let p = res.get_problem().unwrap();
        assert_eq!(p.get_status(), 400);
        assert_eq!(
            p.get_type().unwrap().to_str().unwrap(),
            fs_interfaces::render_capnp::INVALID_REQUEST_PROBLEM_TYPE
        );
        assert_eq!(res.get_image().unwrap().get_width(), 0);
    });
    let _ = child.kill();
    let _ = child.wait();
}
