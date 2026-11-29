//! Pixel conversion and render-size math for the software video path.

use gpui::{point, px, size, Bounds, Pixels};

/// Largest render dimension we ask mpv for. The software renderer and the
/// CPU→GPU upload run on the UI thread, so a 4K source must not be rendered at
/// native size for a phone-sized destination.
pub const MAX_RENDER_WIDTH: u32 = 1920;
/// See [`MAX_RENDER_WIDTH`].
pub const MAX_RENDER_HEIGHT: u32 = 1080;

/// Swap the red and blue channels of tightly packed RGBA8 pixels in place,
/// turning mpv's software-render output into the BGRA8 the GPUI dynamic
/// texture backend expects. Alpha is left untouched (mpv-engine already
/// forces it opaque).
///
/// Runs on the player's render worker, never on the UI thread. mpv itself
/// could emit BGRA (`bgr0`) and make this unnecessary, but the vendored
/// mpv-engine hardcodes `SwPixelFormat::Rgb0` in `Engine::render_sw` and
/// rsmpv's format parameter is not reachable from its public API — see
/// `TODO(vendor-sw-format)` in `player/worker.rs`.
///
/// A trailing partial pixel, which a valid frame never has, is ignored.
pub fn rgba_to_bgra(buf: &mut [u8]) {
    for pixel in buf.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
}

/// Pick the size mpv should render at for `destination` device pixels.
///
/// * Keep the destination's aspect while fitting it inside
///   [`MAX_RENDER_WIDTH`] × [`MAX_RENDER_HEIGHT`].
/// * Never render larger than the source (`source` is the decoded
///   `dwidth`/`dheight`; `None` means mpv has not reported it yet).
/// * Round both dimensions to even numbers, which the YUV→RGB conversion
///   and the upload path are happiest with.
///
/// Returns `(0, 0)` when the destination has no area yet, so callers can
/// skip rendering until layout has run.
pub fn fit_render_size(destination: (u32, u32), source: Option<(u32, u32)>) -> (u32, u32) {
    let (dest_w, dest_h) = destination;
    if dest_w == 0 || dest_h == 0 {
        return (0, 0);
    }

    let dest_w = dest_w as f32;
    let dest_h = dest_h as f32;
    let cap = (MAX_RENDER_WIDTH as f32 / dest_w)
        .min(MAX_RENDER_HEIGHT as f32 / dest_h)
        .min(1.0);
    let mut width = dest_w * cap;
    let mut height = dest_h * cap;

    if let Some((source_w, source_h)) = source {
        if source_w > 0 && source_h > 0 {
            let source_cap = (source_w as f32 / width)
                .min(source_h as f32 / height)
                .min(1.0);
            width *= source_cap;
            height *= source_cap;
        }
    }

    (
        even_dimension(width, MAX_RENDER_WIDTH),
        even_dimension(height, MAX_RENDER_HEIGHT),
    )
}

/// Largest rectangle with `width:height` that fits in `bounds`, centered.
///
/// Used at paint time so a frame whose aspect does not match the layout box is
/// letterboxed instead of stretched.
pub fn contain_bounds(bounds: Bounds<Pixels>, width: f32, height: f32) -> Bounds<Pixels> {
    let available_width = f32::from(bounds.size.width).max(1.0);
    let available_height = f32::from(bounds.size.height).max(1.0);
    let scale = (available_width / width)
        .min(available_height / height)
        .max(0.0);
    let draw_width = (width * scale).min(available_width);
    let draw_height = (height * scale).min(available_height);
    let x = f32::from(bounds.origin.x) + (available_width - draw_width) / 2.0;
    let y = f32::from(bounds.origin.y) + (available_height - draw_height) / 2.0;
    Bounds {
        origin: point(px(x), px(y)),
        size: size(px(draw_width), px(draw_height)),
    }
}

/// Round to the nearest even integer, clamped to `[2, max]`.
fn even_dimension(value: f32, max: u32) -> u32 {
    let rounded = ((value / 2.0).round() as u32).saturating_mul(2);
    rounded.clamp(2, max.max(2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swizzles_rgba_to_bgra() {
        let mut pixels = [1, 2, 3, 4, 5, 6, 7, 8];
        rgba_to_bgra(&mut pixels);
        assert_eq!(pixels, [3, 2, 1, 4, 7, 6, 5, 8]);
    }

    #[test]
    fn swizzle_leaves_alpha_and_trailing_bytes_alone() {
        let mut pixels = [10, 20, 30, 40, 99];
        rgba_to_bgra(&mut pixels);
        assert_eq!(pixels, [30, 20, 10, 40, 99]);
    }

    #[test]
    fn fits_into_1080p_keeping_aspect() {
        assert_eq!(fit_render_size((3840, 2160), None), (1920, 1080));
        assert_eq!(fit_render_size((2560, 1440), None), (1920, 1080));
        assert_eq!(fit_render_size((1280, 720), None), (1280, 720));
    }

    #[test]
    fn small_destination_is_not_upscaled() {
        assert_eq!(fit_render_size((640, 360), None), (640, 360));
        assert_eq!(fit_render_size((320, 180), None), (320, 180));
    }

    #[test]
    fn never_upscales_beyond_source() {
        assert_eq!(fit_render_size((1280, 720), Some((640, 480))), (640, 360));
        assert_eq!(fit_render_size((1920, 1080), Some((854, 480))), (854, 480));
    }

    #[test]
    fn dimensions_are_always_even() {
        for (w, h) in [
            (1001, 563),
            (1919, 1079),
            (333, 777),
            (1921, 1081),
            (1, 1),
            (3839, 2159),
        ] {
            let (render_w, render_h) = fit_render_size((w, h), None);
            assert_eq!(render_w % 2, 0, "width {render_w} for {w}x{h} is odd");
            assert_eq!(render_h % 2, 0, "height {render_h} for {w}x{h} is odd");
            assert!(render_w >= 2 && render_h >= 2);
            assert!(render_w <= MAX_RENDER_WIDTH && render_h <= MAX_RENDER_HEIGHT);
        }
    }

    #[test]
    fn empty_destination_renders_nothing() {
        assert_eq!(fit_render_size((0, 720), None), (0, 0));
        assert_eq!(fit_render_size((1280, 0), None), (0, 0));
    }
}
