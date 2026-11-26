# Audit and media-kit findings

Summaries of the independent audit and the user's `media_kit` fork. Full audit: `AGENT-WORK-REVIEW.md`.

**Scope note (2026-11-26):** the audit evaluated the leafbooru Rust prototype. Its "not an Android port" finding is accurate; the current goal is a faster leafbooru, desktop-first, so Android is phase two. The gpui-ce/gpui-kit findings feed the current stack evaluation; no stack is settled. The audit's "stop adding UI" recommendation is superseded by the goal: try the candidates on the same leafbooru slice, then decide.

## Audit verdict on `leafbooru-rs`

- **Real prototype, not vapour:** 4,044 lines of Rust, six workspace crates, clean `core` (14/14 tests), real wgpu/mpv desktop fallback, running gpui-ce shell, real gpui-kit probe.
- **Not an Android port:** 18-line host stub, no APK, no Android video, no mobile UI, no usable networked booru source.
- **Overclaims / defects:**
  - `CARET_GEOMETRY=true` is `text_bounds().is_some()`, not caret geometry; masked field `value()` is raw text.
  - gpui scroll A/B numbers reproduce, but scrolled viewport is blank; `ScrollHandle::offset()` is negative and used as positive in the visibility filter.
  - gpui software video freezes after one frame (`frame_no` increments only on save; `% 24` unreachable).
  - settings username/API-key fields unfocusable; key unmasked.
  - desktop media stretch (640×480 → 900×490; 320×180 clip exported into 640×800).
  - waterfall "fixed" only with fresh cache; cache keys unversioned.
  - `cargo test -p leafbooru-gpui-kit-probe` crashes rustc (stack overflow/SIGSEGV); workspace test cannot be green.
  - gpui-ce 0.3 has both `gpui_ce_ios` and `gpui_ce_mobile`; previous "half mobile" conclusion checked the wrong crate.
  - gpui-kit is desktop-first with experimental mobile, not literally "desktop+WASM only".
  - Native Shell GPUI backend is documented as available in v0.7.1, not "in development".
- **Calibration:** ~40% model/strategic, 25% task/ecosystem, 15% environment/tooling, 20% process/reporting.
- **Credit:** core, waterfall replay, wgpu/desktop video fallback, real probe, much source research.

## media_kit fork (`Foxyz1302/media-kit`)

- Main line: branch `integration`, tag `v1.5.0-starsync.3` = `75c5011a`; state doc `docs/rewrite/STATE.md`. Working checkout at `Flutter/media-kit` is on `android-playback`; integration worktree at `Flutter/media-kit-wt/integration`.
- Solved: core locks/idempotent dispose/guardian isolate/async mpv; Android surface-before-decoders, zero-copy `mediacodec`, render-at-view-size, start-burst fix, decoder budget; Linux non-blocking render; Windows libmpv/ANGLE/TLS.
- Benchmarks (Xiaomi 2312DRA50G, SM7435, Android 16, 120 Hz):
  - Before: media_kit rate 0.05–0.79, negative rates, 28/30 `Invalid video timestamp`.
  - After: 20/20 runs ≥0.99, no invalid timestamps, 4K60, overlay ~119 fps, no leaks.
  - Native hybrid composition: 57–84 fps despite low raster; texture mode ~119 fps.
- Remaining: #1417 late-keyframe start, TS cut without SPS/PPS → software, mid-stream resolution switch ~1 s hold, surface `setSize` not exposed, zero-copy EOF log noise, Linux render-context edge, decoder handover with 3+ pages, CI flakes.
- Lesson: Flutter Android video is viable; the fork is the baseline the Rust port never measured against.

## Source dates

- Flutter 3.47 (Aug 2026); Impeller desktop GLES; Vulkan desktop open design (flutter/flutter#183495).
- Compose Multiplatform 1.12.1 (Sep 2026) / 1.13 RC (Nov 2026); Skiko D3D12/Metal/OpenGL.
- Avalonia 12.2 (Nov 23 2026); Uno 7.0 (Nov 12 2026); Native Shell 0.7.1 (Nov 25 2026).
- gpui-kit 0.11.0 (Nov 23 2026); gpui-ce 0.3.0 (Oct 20 2026); wgpui 0.4.1 (Nov 20 2026).
- mpv-engine 0.2.1; wgpu_external_frame 0.4 (Android AHardwareBuffer), 0.1.1 (desktop only).
