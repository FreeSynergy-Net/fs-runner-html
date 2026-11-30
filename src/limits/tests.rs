//! Tests of the size rules.
//!
//! Pattern: Test Fixture - the default limits, changed per test only where the rule under test needs it.

use super::*;
use crate::error::Kind;

fn lim() -> Limits {
    Limits::default()
}

#[test]
fn bad_width_and_scale_are_400() {
    for (w, s) in [(0, 1.0), (10, f32::NAN), (10, f32::INFINITY), (10, -1.0)] {
        let e = plan(&lim(), w, 0, 0, s).unwrap_err();
        assert_eq!((e.kind, e.status()), (Kind::Invalid, 400), "{w} {s}");
    }
}

#[test]
fn scale_zero_is_one_and_rounding_is_upwards() {
    let p = plan(&lim(), 100, 0, 0, 0.0).unwrap();
    assert_eq!((p.scale, p.device_width), (1.0, 100));
    let p = plan(&lim(), 101, 50, 0, 1.5).unwrap();
    assert_eq!(p.device_width, 152); // 151.5 up
    assert_eq!(device_size(&lim(), &p, 50.0).unwrap(), (152, 75));
    assert_eq!(device_size(&lim(), &p, 33.0).unwrap().1, 50); // 49.5 up
}

#[test]
fn limits_give_413() {
    let l = lim();
    assert_eq!(
        plan(&l, l.max_width + 1, 0, 0, 1.0).unwrap_err().kind,
        Kind::TooLarge
    );
    assert_eq!(
        plan(&l, 10, l.max_height + 1, 0, 1.0).unwrap_err().kind,
        Kind::TooLarge
    );
    assert_eq!(plan(&l, 10, 0, 0, 4.5).unwrap_err().kind, Kind::TooLarge);
    // 4096 x 4096 = 16.7 M pixels > 8 M
    assert_eq!(
        plan(&l, 4096, 4096, 0, 1.0).unwrap_err().kind,
        Kind::TooLarge
    );
    // content-high: checked once the height is known
    let p = plan(&l, 4096, 0, 0, 1.0).unwrap();
    assert!(device_size(&l, &p, 1900.0).is_ok());
    assert_eq!(
        device_size(&l, &p, 2000.0).unwrap_err().kind,
        Kind::TooLarge
    );
}

#[test]
fn surface_max_height_is_the_smaller_one() {
    assert_eq!(plan(&lim(), 10, 0, 500, 1.0).unwrap().max_height, 500);
    assert_eq!(
        plan(&lim(), 10, 0, 99_999, 1.0).unwrap().max_height,
        lim().max_height
    );
    assert_eq!(
        plan(&lim(), 10, 0, 0, 1.0).unwrap().max_height,
        lim().max_height
    );
}

/// The painter cuts the width to 16 bit and the engine computes w * h * 4 in 32 bit: bigger sizes are 413 before drawing.
#[test]
fn sizes_above_16_bit_are_413() {
    let l = Limits {
        max_width: u32::MAX,
        max_height: u32::MAX,
        max_pixels: u64::MAX,
        max_scale: 4.0,
        ..Limits::default()
    };
    assert_eq!(
        plan(&l, 65_536, 10, 0, 1.0).unwrap_err().kind,
        Kind::TooLarge
    );
    assert_eq!(
        plan(&l, 20_000, 10, 0, 4.0).unwrap_err().kind,
        Kind::TooLarge
    );
    assert_eq!(
        plan(&l, 10, 65_536, 0, 1.0).unwrap_err().kind,
        Kind::TooLarge
    );
    let p = plan(&l, 65_535, 0, 0, 1.0).unwrap();
    assert_eq!(device_size(&l, &p, 65_535.0).unwrap(), (65_535, 65_535));
    assert_eq!(
        device_size(&l, &p, 65_536.0).unwrap_err().kind,
        Kind::TooLarge
    );
}

#[test]
fn overflow_is_413_not_a_wrap() {
    let l = Limits {
        max_width: u32::MAX,
        max_height: u32::MAX,
        max_pixels: u64::MAX,
        max_scale: f32::MAX,
        ..Limits::default()
    };
    let e = plan(&l, u32::MAX, 0, 0, 4.0).unwrap_err();
    assert_eq!(e.kind, Kind::TooLarge);
    let p = plan(&l, 60_000, 0, 0, 1.0).unwrap();
    // a u32 height overflow is 413 too:
    assert_eq!(device_size(&l, &p, 5.0e9).unwrap_err().kind, Kind::TooLarge);
}

/// 0 in the first four fields is not "no limit": the provider offers nothing of that kind (contract).
#[test]
fn a_zero_limit_refuses_everything_with_413() {
    for l in [
        Limits {
            max_width: 0,
            ..lim()
        },
        Limits {
            max_height: 0,
            ..lim()
        },
        Limits {
            max_pixels: 0,
            ..lim()
        },
        Limits {
            max_scale: 0.0,
            ..lim()
        },
    ] {
        assert_eq!(plan(&l, 10, 10, 0, 1.0).unwrap_err().kind, Kind::TooLarge);
    }
}
