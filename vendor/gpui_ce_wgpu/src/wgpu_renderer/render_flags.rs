//! Process-wide experiment switches for the renderer.
//!
//! These exist for the measurement passes in
//! `docs/16-ADRENO-PRESENT-RESEARCH.md`; they are not a settings UI.

use std::sync::atomic::{AtomicBool, Ordering};

static SKIP_SCENE: AtomicBool = AtomicBool::new(false);
// The experiment targets Adreno, so other platforms keep the existing path.
static BATCH_ATLAS_UPLOADS: AtomicBool = AtomicBool::new(cfg!(target_os = "android"));

/// When enabled, every [`crate::WgpuRenderer::draw`] clears the swapchain to a
/// solid colour and presents without drawing the scene.
///
/// This measures the GPU/present floor at the full swapchain size. It is a
/// diagnostic switch for the Android present investigation, not a feature.
pub fn set_skip_scene(skip: bool) {
    if SKIP_SCENE.swap(skip, Ordering::Relaxed) != skip {
        log::info!("skip scene set to {skip}");
    }
}

pub(crate) fn skip_scene() -> bool {
    SKIP_SCENE.load(Ordering::Relaxed)
}

/// Controls how atlas tile uploads reach the GPU.
///
/// Batched (the Android default) coalesces every tile queued since the
/// previous frame into one staging buffer and one command submission.
/// Unbatched issues one `Queue::write_texture` per tile, which allocates a
/// staging buffer per call in wgpu; keep it for A/B measurement on Adreno.
pub fn set_batch_atlas_uploads(batched: bool) {
    if BATCH_ATLAS_UPLOADS.swap(batched, Ordering::Relaxed) != batched {
        log::info!("batch atlas uploads set to {batched}");
    }
}

pub(crate) fn batch_atlas_uploads() -> bool {
    BATCH_ATLAS_UPLOADS.load(Ordering::Relaxed)
}

static CLEAR_COLOR_ENABLED: AtomicBool = AtomicBool::new(false);
static CLEAR_COLOR_BITS: [std::sync::atomic::AtomicU32; 4] =
    [const { std::sync::atomic::AtomicU32::new(0) }; 4];

/// Overrides the swapchain clear colour (linear RGBA, 0..1). Used on Android
/// to fold a full-window background quad into the pass clear, which avoids a
/// full-surface pass through the primitive shader on tiled GPUs.
pub fn set_clear_color(rgba: [f32; 4]) {
    for (slot, value) in CLEAR_COLOR_BITS.iter().zip(rgba) {
        slot.store(value.to_bits(), Ordering::Relaxed);
    }
    if !CLEAR_COLOR_ENABLED.swap(true, Ordering::Relaxed) {
        log::info!("renderer clear colour override enabled");
    }
}

pub(crate) fn clear_color() -> Option<wgpu::Color> {
    if !CLEAR_COLOR_ENABLED.load(Ordering::Relaxed) {
        return None;
    }
    let c = |i: usize| f32::from_bits(CLEAR_COLOR_BITS[i].load(Ordering::Relaxed)) as f64;
    Some(wgpu::Color {
        r: c(0),
        g: c(1),
        b: c(2),
        a: c(3),
    })
}
