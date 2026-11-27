# gpui_ce_mobile patches

Based on gpui_ce_mobile 0.3.0 (crates.io). Vendored to fix Android frame pacing
(see docs/14-ANDROID-FPS-RESEARCH.md).

1. **Host-reported refresh rate.** `android/frame_source.rs` hardcoded a 60 Hz
   `REFRESH_INTERVAL`; on a 120 Hz panel that made every frame wait for the
   next vsync at a 16.7 ms cadence. `set_refresh_rate(hz)` (re-exported at the
   crate root) replaces it; `AndroidDisplay::refresh_interval()` now reports it
   to GPUI. The Java host reads the panel rate and calls it before the render
   thread starts.
2. **One-frame vsync pipeline.** The pacer posted the next vsync callback only
   after the current frame (including present) finished, so every frame paid a
   full vsync wait on top of its own work. `FramePacer::pipeline` posts the next
   callback when a frame is taken while demand exists.

Both are small, self-contained changes; re-check them on upgrade.
