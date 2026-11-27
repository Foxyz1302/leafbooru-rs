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
    use std::cell::Cell;

    thread_local! {
        static FRAME: Cell<FrameCounters> =
            const { Cell::new(FrameCounters { passes: 0, draws: 0 }) };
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
pub(crate) use imp::{record_draw, record_pass, take_frame};
#[cfg(not(target_os = "android"))]
pub(crate) use imp::{record_draw, record_pass};
