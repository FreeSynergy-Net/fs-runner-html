//! The size rules of the contract, checked before anything is drawn or allocated.
//!
//! Pattern: Specification - the rules of `render.capnp` ("Sizes") as pure functions, 64 bit with checked arithmetic.

use crate::error::RenderError;

/// What this provider does at most (`Limits` of the contract).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limits {
    /// CSS pixels.
    pub max_width: u32,
    /// CSS pixels.
    pub max_height: u32,
    /// Device pixels of one picture; `max_pixels * 4` stays below the 64 MiB message limit.
    pub max_pixels: u64,
    /// Device pixels per CSS pixel.
    pub max_scale: f32,
    /// Bytes of the HTML document (`Source.html`, or the file / `data:` address, decoded).
    pub max_html_bytes: u64,
    /// Bytes of one style sheet (a `userStylesheets` entry, or a CSS file the page loads).
    pub max_stylesheet_bytes: u64,
    /// Entries of `userStylesheets`.
    pub max_stylesheets: u32,
    /// Bytes of all `userStylesheets` entries together.
    pub max_stylesheets_total_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_width: 4096,
            max_height: 8192,
            max_pixels: 8_000_000, // 32 MB of RGBA
            max_scale: 4.0,
            max_html_bytes: 16 * 1024 * 1024,
            max_stylesheet_bytes: 1024 * 1024,
            max_stylesheets: 32,
            max_stylesheets_total_bytes: 1024 * 1024,
        }
    }
}

/// The checked part of a request that does not need the page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plan {
    /// CSS width.
    pub width: u32,
    /// Explicit CSS height; `None` = as high as the content.
    pub height: Option<u32>,
    /// CSS height at which a content-high picture is cut (the smaller of the two maxima).
    pub max_height: u32,
    /// Effective scale (0 became 1.0).
    pub scale: f32,
    /// Device width.
    pub device_width: u32,
}

/// Check width, height, scale (400 / 413) and compute the device width. For an explicit height the pixel count is checked here too.
///
/// # Errors
/// 400 for `width` 0 and a `scale` that is NaN, infinite or negative; 413 for everything above the limits.
pub fn plan(
    limits: &Limits,
    width: u32,
    height: u32,
    surface_max_height: u32,
    scale: f32,
) -> Result<Plan, RenderError> {
    // 0 in @0 to @3 is not "no limit": the provider offers nothing of that kind (contract).
    if limits.max_width == 0
        || limits.max_height == 0
        || limits.max_pixels == 0
        || limits.max_scale <= 0.0
    {
        return Err(RenderError::too_large(
            "this provider offers no picture size (a limit is 0)",
        ));
    }
    if width == 0 {
        return Err(RenderError::invalid("surface.width is 0"));
    }
    if !scale.is_finite() || scale < 0.0 {
        return Err(RenderError::invalid("scale is NaN, infinite or negative"));
    }
    let scale = if scale == 0.0 { 1.0 } else { scale };
    if width > limits.max_width {
        return Err(RenderError::too_large(format!(
            "surface.width {width} > {}",
            limits.max_width
        )));
    }
    if height > limits.max_height {
        return Err(RenderError::too_large(format!(
            "surface.height {height} > {}",
            limits.max_height
        )));
    }
    if scale > limits.max_scale {
        return Err(RenderError::too_large(format!(
            "scale {scale} > {}",
            limits.max_scale
        )));
    }
    let max_height = match surface_max_height {
        0 => limits.max_height,
        m => m.min(limits.max_height),
    };
    let device_width = device_extent(width, scale)?;
    if device_width > u32::from(u16::MAX) {
        return Err(RenderError::too_large(format!(
            "device width {device_width} > {} (the painter takes 16 bit sizes)",
            u16::MAX
        )));
    }
    let plan = Plan {
        width,
        height: (height != 0).then_some(height),
        max_height,
        scale,
        device_width,
    };
    if let Some(h) = plan.height {
        device_size(limits, &plan, f64::from(h))?;
    }
    Ok(plan)
}

/// `ceil(css * scale)` in 64 bit; 413 when it does not fit `u32`.
fn device_extent(css: u32, scale: f32) -> Result<u32, RenderError> {
    let v = (f64::from(css) * f64::from(scale)).ceil();
    if v.is_finite() && (0.0..=f64::from(u32::MAX)).contains(&v) {
        // Checked above: finite and in range, so the cast is exact.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        Ok(v as u32)
    } else {
        Err(RenderError::too_large("device size does not fit 32 bit"))
    }
}

/// The device size `(w, h)` for the effective CSS height `height_css` (explicit, or the content height already cut at `max_height`):
/// rounded up, `w * h <= max_pixels`, and `w * h * 4` fits `usize`.
///
/// # Errors
/// 413 when a rule is broken.
pub fn device_size(
    limits: &Limits,
    plan: &Plan,
    height_css: f64,
) -> Result<(u32, u32), RenderError> {
    let h_css = height_css.max(1.0);
    let h = {
        let v = (h_css * f64::from(plan.scale)).ceil();
        if !(v.is_finite() && v <= f64::from(u32::MAX)) {
            return Err(RenderError::too_large("device height does not fit 32 bit"));
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        {
            v as u32
        }
    };
    if h > u32::from(u16::MAX) || plan.device_width > u32::from(u16::MAX) {
        return Err(RenderError::too_large(format!(
            "device size {} x {h} > {} (the painter takes 16 bit sizes)",
            plan.device_width,
            u16::MAX
        )));
    }
    let w = plan.device_width;
    let pixels = u64::from(w) * u64::from(h);
    if pixels > limits.max_pixels {
        return Err(RenderError::too_large(format!(
            "{w} x {h} = {pixels} pixels > {}",
            limits.max_pixels
        )));
    }
    let bytes = pixels
        .checked_mul(4)
        .and_then(|b| usize::try_from(b).ok())
        .ok_or_else(|| RenderError::too_large("w * h * 4 does not fit usize"))?;
    let _ = bytes;
    Ok((w, h))
}

#[cfg(test)]
mod tests {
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
}
