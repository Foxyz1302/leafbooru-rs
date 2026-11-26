# Rust plan — experimental leafbooru port (desktop first)

This is the working plan for the current Rust test. **The goal is a faster leafbooru: port it off Flutter and beat it on measured performance.** The UI stack is open until candidates are tried on the same desktop vertical slice; GPUI is the user's main interest, egui/eframe is the baseline. Keep the core UI-agnostic. Android is phase two.

## Architecture

```
+-------------------------------------------------------------+
| apps/leafbooru (desktop binary)                             |
|   GPUI shell (variant TBD) + app-specific screens/state     |
+----------------------------+--------------------------------+
                             |
+----------------------------v--------------------------------+
| ui/ (optional reusable layer)                               |
|   theme tokens, base components, image widgets, overlays    |
+----------------------------+--------------------------------+
                             |
+----------------------------v--------------------------------+
| media/                                                      |
|   Player trait, mpv backend, frame import, image pipeline   |
+----------------------------+--------------------------------+
                             |
+----------------------------v--------------------------------+
| core/                                                       |
|   models, state, reducers, networking, cache, layout replay |
+-------------------------------------------------------------+
```

Rules:
- `core` has **no UI framework types** (no egui, gpui, winit, Flutter).
- `media` owns the wgpu device/context or exposes a device-agnostic frame interface.
- Each shell owns windows/input/IME/accessibility and app-specific screens.
- Shared crates are reusable across leafbooru and future apps.

## Desktop UI stack

**Open until the probe.** The goal is a faster leafbooru; the stack that delivers it wins. egui/eframe is the existing baseline; GPUI is the user's main interest. Do not declare a winner from docs or feature lists.

Candidates:
- **egui/eframe 0.37 + wgpu 30** — baseline. Mature text input/IME, immediate-mode GPU UI, wgpu 30 matches `mpv-engine`; the existing `desktop/` shell. Cost: custom virtualized grid, manual styling, weaker accessibility.
- **gpui-kit 0.11** — components, virtual lists, Input, dialogs, AccessKit, 75+ widgets. Pins `gpui-pre 0.3.14`. Hard blocker found: gpui-pre surfaces are macOS/iOS `CVPixelBuffer`-only and the wgpu renderer ignores surfaces on Linux/Windows, so an mpv wgpu texture cannot be composited as a normal element without a native overlay or a patch. Verify any workaround before choosing it.
- **gpui-ce 0.3** — has `SurfaceSource::Texture`, uses wgpu 29, and has both `gpui_ce_ios` and `gpui_ce_mobile`. Componentless: Input/caret/IME, virtual list, dialogs and hover must be built. The existing `gpui/` shell is the base; the audit's defects must be fixed.
- **wgpui 0.4.1** — independent GPUI-CE fork with a first-class `WgpuSurface`, unified wgpu+winit, taffy layout. Tiny/young project (25 stars); verify API, wgpu version and maintenance before betting on it.
- **NSH 0.7.1 GPUI embedding** — native views and platform video players, not libmpv. Only viable if native video (AVPlayer/MediaPlayer) is acceptable; otherwise it does not solve the mpv requirement.

Decision criteria:
- mpv external texture on Linux/Windows (hard requirement for the video slice);
- real text input, caret, IME, clipboard;
- virtualized waterfall grid with hover/click;
- desktop Linux/Windows first, Android path later;
- component ecosystem vs hand-built components;
- wgpu version compatibility with `mpv-engine`;
- build cost, license, maintenance.

Probe: build the same leafbooru mini-slice (search + ~30 synthetic thumbnails + one mpv clip) in the top candidates on the real display; measure and pick. Do not choose by feature list alone.

## Media path (desktop)

Target: mpv decodes and renders on the GPU; the frame is imported into the shell's wgpu device as a texture; the shell composites it as a normal UI element. No CPU readback.

Variant compatibility:
- **gpui-ce:** wgpu 29. `mpv-engine`'s `wgpu` feature is wgpu 30, so use `export` + `wgpu_external_frame` (a copied import) or write a wgpu-29 dmabuf import. Measure the copy.
- **wgpui:** check its wgpu version. If it is 30, the direct `mpv-engine` path may work; otherwise use the bridge.
- **gpui-kit:** gpui-pre 0.3.14 has no wgpu texture surface on Linux/Windows; it fails the media criterion unless a native overlay or patch is proven.
- **NSH:** uses AVPlayer/MediaPlayer, not libmpv; it fails the mpv criterion unless a custom mpv native view is added.

1. **`mpv-engine` 0.2.1 `export` + wgpu 30** (best case)
   - mpv renders into IOSurface (macOS), DMA-BUF (Linux), shared D3D11 texture (Windows).
   - `mpv-engine` with the `wgpu` feature imports directly into wgpu 30.
   - Windows pays one GPU-local `CopyResource`; macOS/Linux zero-copy.
2. **Fallback: `mpv-engine` export + `wgpu_external_frame` 0.4/0.1.1**
   - Import the raw dmabuf/shared handle/IOSurface into the shell's wgpu version.
   - The previous port used 0.1.1 and a synchronous `copy_to_texture` + `device.poll(Wait)`; that is a GPU copy per frame and a frame-time hazard. Prefer the wgpu-30 direct path.
3. **Software `render_sw` upload RGBA into a texture** — only for hosts without GBM/EGL. It is a fallback, not the product path.

Verification must be on real hardware/display:
- `mpv-engine` export path logs frames; no black screen.
- Playback at 4K60, seek, pause/resume, resize, multi-window.
- Measure start latency, frame pacing, dropped frames, CPU/GPU, power/heat.

## Android path (later)

Options, in order of maturity:
1. **Keep Flutter + media-kit** for the production leafbooru Android app. Already 4K60/119 fps; no rewrite needed yet.
2. **Native Shell / gpui-ce mobile** with the shared Rust core if a Rust mobile shell is desired.
3. **MediaCodec → AHardwareBuffer → wgpu** via `wgpu_external_frame::ahardware_buffer` (0.4) for a Rust media path; this is new work, not a port of the desktop path.
4. **Native SurfaceView** with mpv/Media3 for zero-copy video under a shared Rust UI.

Do not make Android a gate for the desktop proof.

## Milestones and gates

**M0 — Triage and candidate baseline**
- `git init`, AGENTS/docs, target dir policy.
- Primary-source audit of the candidates (egui baseline + GPUI variants) against the criteria; rank them and define the probe.
- Inventory build costs; keep egui `desktop/` as the baseline/reference, not the target. Decide which GPUI probes are default members so the default build does not pull two ecosystems and two wgpu majors.
- `cargo check --workspace`, `cargo test -p leafbooru-core`; run the existing `leafbooru-gpui` shell and the gpui-kit probe on the real display.
- Gate: a ranked recommendation with sources and a probe plan; the existing candidates build/run or fail with exact errors; core tests pass; a real-display smoke test is recorded.

**M1 — Stack probe**
- Build the same leafbooru mini-slice in the top candidates: search with real text input/caret/IME, ~30 synthetic thumbnails in a virtualized waterfall grid, detail view, one mpv clip.
- Fix the audit's defects in the gpui-ce shell (media aspect, versioned cache, save extension, focus/mask, scroll sign, video freeze).
- Gate: real-display screenshots/interactions; no blank scroll, no stretched media, no frozen video, no unfocusable fields; measured build cost and frame pacing; pick the variant with evidence.

**M2 — Media engine**
- In the chosen stack: mpv frame import; 4K60; seek; pause; resize; audio; subtitles if in scope.
- Gate: measured against the egui baseline and Flutter leafbooru on the same machine where it runs: start latency, frame pacing, dropped frames, CPU/GPU, power/heat.

**M3 — Parity slice**
- Networked booru source, tags, pagination, cache, save; a real browsing session with synthetic/authorized content.
- Gate: a real browsing session that matches the Flutter app's core flow.

**M4 — Packaging**
- Linux AppImage/tar.gz; Windows installer/zip; updater; mpv bundling/licensing.
- Gate: clean install/run on a machine without dev tools.

**M5 — Android phase two (only if M2/M3 win)**
- Choose Flutter reuse, NSH, gpui-ce mobile, or native Kotlin/Compose over the Rust core.
- Gate: one-screen Android spike measured against Flutter leafbooru on the same phone.

## Metrics (must be measured, not inferred)

- Time to first frame and time to motion.
- Frame pacing/jank at the display refresh rate, with UI overlays.
- CPU %, GPU %, power (battery/Perfetto or wall meter), device temperature.
- Dropped frames, decode mode, presentation mode.
- Memory (RSS/PSS) and startup time.
- Video start/seek latency.
- Crash-free open/close/seek loops.

## Risks

- Stack risk: gpui-kit's surface/media blocker, gpui-ce's componentless + wgpu 29, wgpui's youth, NSH's native video instead of libmpv, egui's custom grid/accessibility gaps.
- GPUI text/IME/accessibility gaps; budget for building Input/caret/focus and a virtualized grid in gpui-ce.
- API churn and build cost: two GPUI ecosystems and two wgpu majors; keep the default build lean.
- mpv/GBM/EGL/Wayland quirks; test on the real Arch/CachyOS + NVIDIA setup, not only Xvfb.
- Disk: never build into `/mnt/torrents`; target dir on `/home`.
- No Android toolchain here; do not pretend an APK exists.
- Scope creep: one app (leafbooru) and one desktop slice until the gate passes.
- Framework churn if/when the chosen stack changes; keep the core UI-free so the shell is disposable.

## Reuse from `leafbooru-rs`

Keep:
- `core` models/state/cache/layout patterns.
- `renderer` wgpu/mpv/software fallback ideas.
- `gpui/` gpui-ce shell as a candidate; fix its defects rather than discard it.
- `gpui-kit-probe/` as a candidate feasibility probe; integrate only if the surface/media blocker is solved.
- `desktop/` egui shell as the baseline/reference for comparison.
- Synthetic fixture generator and tests.
- AGENTS gotchas that are still true.

Do not keep as the current stack:
- Android stub (documentation only).
- Any probe that only adds build cost without answering a criterion.

The UI shell is disposable; the core is not.
