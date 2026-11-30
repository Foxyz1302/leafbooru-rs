//! Video playback for the leaf GPUI stack.
//!
//! libmpv renders in software; this crate bridges the frames into a GPUI
//! [`DynamicTexture`] that the application paints in its scene. A dedicated
//! render worker owns mpv's render context and does all decode, scaling and
//! pixel conversion; the UI thread only uploads the newest finished frame.
//! The active decoder is visible in [`VideoStats::hwdec`] (software by
//! default; the hardware fallback path is documented on `VideoPlayer`).
//!
//! ```no_run
//! use leaf_media::{VideoPlayer, VideoSource};
//! # fn demo(window: &mut gpui::Window) -> anyhow::Result<()> {
//! let mut player = VideoPlayer::new(
//!     VideoSource::Path("clip.mp4".into()),
//!     false,
//!     80,
//!     true,
//! )?;
//! // Once per application timer:
//! if player.poll(window) {
//!     // schedule a repaint
//! }
//! # Ok(()) }
//! ```
//!
//! ## Platform notes
//!
//! * Desktop builds enable mpv-engine's `export`/`wgpu` features so the
//!   crate's API is available, but the zero-copy DMA-BUF import path is not
//!   reachable through GPUI's public API yet. See the `TODO(gpu-handle)` in
//!   the crate source; the shipped path is the software upload.
//! * Android builds mpv-engine with `default-features = false`: no
//!   `export`/`wgpu` code is compiled. Link against an LGPL arm64
//!   `libmpv.so` (16 KB-page aligned) packaged in `jniLibs`; see
//!   `docs/21-MPV-ANDROID-EXPERIMENT.md`.

mod player;
mod swizzle;

/// Android zero-copy probe (see the module docs). Compiled only on Android and
/// inert unless `zerocopy_spike::ENABLED` is true.
#[cfg(target_os = "android")]
mod zerocopy_spike;

pub use player::{VideoPlayer, VideoSource, VideoStats};

// The size math is internal, but keeping it exported for tests and future
// callers (e.g. an Android surface path) costs nothing.
pub use swizzle::{fit_render_size, rgba_to_bgra};
