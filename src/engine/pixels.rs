//! Pixel format of the engine's answer.
//!
//! Pattern: Adapter (data) - the painter writes premultiplied alpha, the contract speaks straight alpha; this is the one conversion.

/// The painter of the engine writes premultiplied alpha (measured by the test `engine::tests::alpha_is_straight`).
pub(super) const ENGINE_PREMULTIPLIED: bool = true;

/// Premultiplied to straight alpha, once, in place.
pub fn unpremultiply(rgba: &mut [u8]) {
    for px in rgba.as_chunks_mut::<4>().0 {
        let a = u32::from(px[3]);
        if a == 0 || a == 255 {
            if a == 0 {
                px[..3].fill(0);
            }
            continue;
        }
        for c in &mut px[..3] {
            // Round to nearest; the value cannot exceed 255 for a valid premultiplied pixel.
            let v = (u32::from(*c) * 255 + a / 2) / a;
            *c = u8::try_from(v.min(255)).unwrap_or(255);
        }
    }
}
