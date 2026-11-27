//! Per-frame renderer counters for the Android present-cost investigation.
//!
//! See `docs/16-ADRENO-PRESENT-RESEARCH.md` (E2/E3/E4). Recording is cheap and
//! stays compiled on every platform, but only Android logs and resets the
//! per-frame totals; off Android the recording helpers are no-ops.

/// Command-encoding counters for one frame.
#[derive(Clone, Copy, Debug, Default)]
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) struct FrameCounters {
    /// `begin_render_pass` calls.
    pub passes: u32,
    /// `RenderPass::draw` calls.
    pub draws: u32,
    /// Clipped area per primitive family.
    pub shaded_quad_px: u64,
    pub shaded_shadow_px: u64,
    pub shaded_underline_px: u64,
    pub shaded_path_px: u64,
    /// Clipped area of image/atlas-sampled primitives (sprites, surfaces).
    pub shaded_img_px: u64,
}

impl FrameCounters {
    pub(crate) fn shaded_solid_px(&self) -> u64 {
        self.shaded_quad_px + self.shaded_shadow_px + self.shaded_underline_px + self.shaded_path_px
    }
}

/// Which family a shaded primitive belongs to.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ShadeKind {
    Quad,
    Shadow,
    Underline,
    Path,
    Image,
}

/// Atlas upload work accumulated between frame log points.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct AtlasUploadStats {
    /// Tiles inserted into an atlas texture (normally one upload each).
    pub tiles: u32,
    pub monochrome_tiles: u32,
    pub subpixel_tiles: u32,
    pub polychrome_tiles: u32,
    /// Bytes of tile pixels inserted.
    pub bytes: u64,
    /// `Queue::write_texture` calls and bytes (unbatched path).
    pub write_texture_calls: u32,
    pub write_texture_bytes: u64,
    /// Staging-buffer allocations (batched path).
    pub staging_allocations: u32,
    /// `copy_buffer_to_texture` commands (batched path).
    pub copy_commands: u32,
}

#[cfg(target_os = "android")]
mod imp {
    use super::FrameCounters;
    use gpui::{Bounds, ScaledPixels};
    use std::cell::Cell;

    thread_local! {
        static FRAME: Cell<FrameCounters> =
            const { Cell::new(FrameCounters {
                passes: 0,
                draws: 0,
                shaded_quad_px: 0,
                shaded_shadow_px: 0,
                shaded_underline_px: 0,
                shaded_path_px: 0,
                shaded_img_px: 0,
            }) };
    }

    pub(crate) fn record_pass() {
        FRAME.with(|frame| {
            let mut counters = frame.get();
            counters.passes += 1;
            frame.set(counters);
        });
    }

    pub(crate) fn record_draw() {
        FRAME.with(|frame| {
            let mut counters = frame.get();
            counters.draws += 1;
            frame.set(counters);
        });
    }

    /// Accumulates the viewport-clipped area of a batch of primitives. `extent`
    /// returns each primitive's draw rectangle and its clip rectangle.
    pub(crate) fn record_shaded<T>(
        items: &[T],
        viewport: (f32, f32),
        kind: super::ShadeKind,
        extent: impl Fn(&T) -> (Bounds<ScaledPixels>, Bounds<ScaledPixels>),
    ) {
        if items.is_empty() {
            return;
        }
        let mut area = 0_u64;
        for item in items {
            let (bounds, clip) = extent(item);
            area = area.saturating_add(clipped_area(bounds, clip, viewport));
        }
        FRAME.with(|frame| {
            let mut counters = frame.get();
            match kind {
                super::ShadeKind::Quad => {
                    counters.shaded_quad_px = counters.shaded_quad_px.saturating_add(area);
                }
                super::ShadeKind::Shadow => {
                    counters.shaded_shadow_px = counters.shaded_shadow_px.saturating_add(area);
                }
                super::ShadeKind::Underline => {
                    counters.shaded_underline_px =
                        counters.shaded_underline_px.saturating_add(area);
                }
                super::ShadeKind::Path => {
                    counters.shaded_path_px = counters.shaded_path_px.saturating_add(area);
                }
                super::ShadeKind::Image => {
                    counters.shaded_img_px = counters.shaded_img_px.saturating_add(area);
                }
            }
            frame.set(counters);
        });
    }

    fn clipped_area(
        bounds: Bounds<ScaledPixels>,
        clip: Bounds<ScaledPixels>,
        viewport: (f32, f32),
    ) -> u64 {
        let left = bounds.left().0.max(clip.left().0).max(0.0);
        let top = bounds.top().0.max(clip.top().0).max(0.0);
        let right = bounds.right().0.min(clip.right().0).min(viewport.0);
        let bottom = bounds.bottom().0.min(clip.bottom().0).min(viewport.1);
        let width = right - left;
        let height = bottom - top;
        if width <= 0.0 || height <= 0.0 {
            0
        } else {
            (f64::from(width) * f64::from(height)).round() as u64
        }
    }

    pub(crate) fn take_frame() -> FrameCounters {
        FRAME.with(|frame| frame.replace(FrameCounters::default()))
    }
}

#[cfg(not(target_os = "android"))]
mod imp {
    #[inline(always)]
    pub(crate) fn record_pass() {}

    #[inline(always)]
    pub(crate) fn record_draw() {}
}

#[cfg(target_os = "android")]
pub(crate) use imp::{record_draw, record_pass, record_shaded, take_frame};
#[cfg(not(target_os = "android"))]
pub(crate) use imp::{record_draw, record_pass};
