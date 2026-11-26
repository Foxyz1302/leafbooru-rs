# Shell evaluation — faster leafbooru desktop

Status: **stack open. No winner.** This document replaces the Starsync framing in `03-RUST-PLAN.md` for the desktop shell decision. Starsync is not being remade and is out of scope.

Last updated: 2026-11-26.

## Goal

Port leafbooru off Flutter on desktop and prove it is **faster** than the Flutter baseline on the same machine, same synthetic data and same clip. "Faster" is measured, not asserted: startup, frame pacing/jank, video start and seek, CPU/GPU, memory, and build cost.

The winning shell is the one that passes the slice and wins the measurements. No candidate is settled by documentation alone.

## Non-goals

- Starsync, its session/sync protocol, or its UI.
- Android parity now; leafbooru stays Flutter on Android until the desktop path wins.
- Feature parity with the full leafbooru app. The probe is search -> grid -> detail -> one video.
- Real booru media. Synthetic fixtures only.

## Mini-slice (identical for every candidate)

1. **Search** with real text input: caret, selection, clipboard paste, focus; a password-masked field for source credentials.
2. **Virtualized waterfall grid**: 120 synthetic posts, 5 columns at 1280x800, core `waterfall_layout`, hover and click, scroll to the end without blank tiles.
3. **Detail view**: one image (letterboxed, not stretched) and one video post.
4. **One mpv clip**: a locally generated 10 s 1080p `testsrc2` + sine audio clip, decoded by mpv; play/pause/seek; correct aspect at 16:9 and portrait.
5. **Real display**, 1280x800 or 1600x900, Linux X11/Wayland or Windows. Xvfb is a smoke test only.

The same `leafbooru-core` fixtures, `waterfall_layout`, cache and synthetic clip are used by every candidate. UI code may differ; data and slice must not.

## Candidates and capability evidence

| Candidate | External wgpu texture on Linux/Windows | Text input / IME / clipboard | Virtualized grid | Components | wgpu | Platform | Stability / cost | License |
|---|---|---|---|---|---|---|---|---|
| **egui/eframe 0.37** | **Yes** — `egui_wgpu::Callback` into a `PaintCallback`; wgpu 30 | **Yes** — stock `TextEdit` has caret, selection, clipboard, IME | Custom absolute tiles + `ScrollArea`; existing desktop code | Medium; custom theme | 30 | Linux/Windows | Mature; existing baseline; UI polish is work | MIT/Apache |
| **gpui-kit 0.11** | **No on Linux/Windows** — `gpui-pre` `SurfaceSource` is only `CVPixelBuffer` (macOS/iOS); `gpui-pre-wgpu` ignores `PaintSurface` on other platforms | **Best** — `Input`/`InputState` with caret, mask, IME, clipboard | `v_virtual_list` for variable rows; waterfall still custom | **Best** (75+) | 30 | Desktop + WASM; mobile experimental | 21.4k stars; pinned `gpui-pre`; API churn; large build | Apache-2.0 |
| **gpui-ce 0.3** | **Yes** — `SurfaceSource::Texture { Arc<dyn Any + Send + Sync> }`, downcast to **wgpu 29** `Texture`; `wgpu-surfaces` feature | **Primitives present** — `InputHandler`/`ElementInputHandler`, IME, clipboard; `examples/text_input.rs`; no stock Input | `list`/`uniform_list`; waterfall custom | **None**; hand-build Input/Button/Dialog | 29 | Linux/Windows/iOS/Android | 1.7k stars; API changing; existing shell to fix | Apache-2.0 |
| **wgpui 0.4.0** | **Yes, first-class** — `WgpuSurface` double-buffered wgpu texture in the UI tree; `WgpuSurfaceHandle` gives device/queue/back buffer | **Primitives present** — `InputHandler`, `ImeEvent`, clipboard; text services via Pango/Cairo on Linux | `list`/`uniform_list`; Kit/VirtualList source | **WGPUI Kit 0.8.1 in repo**, adapted from GPUI Kit; not published as a separate crate | 30 | Linux/Windows (desktop only) | 22 stars, 0.4 line, 454 downloads, MSRV 1.95; highest churn | Apache-2.0 AND MIT AND CC-BY-SA-3.0 |
| **NSH 0.7.1 GPUI embedding** | **No** — GPUI backend video is GStreamer on Linux, placeholder on macOS/Windows; native components are not listed for the GPUI backend | Native-quality forms/IME | NSH lists | Good, but NSH tree | GPUI Fast | GPUI backend "待平台验证" for host windows | 3.5k stars, rapid; huge runtime; GStreamer/WebKit deps | Apache-2.0 (plus runtime deps) |

### Evidence notes

- gpui-kit: `gpui-pre 0.3.14` `src/elements/surface.rs` defines `SurfaceSource::Surface(CFRetained<CVPixelBuffer>)` only under `cfg(any(target_os = "macos", target_os = "ios"))`; `paint_surface` is macOS/iOS-only. `gpui-pre-wgpu` `src/wgpu_renderer.rs` says "Surfaces are macOS-only for video playback and are not..." and skips them. Therefore gpui-kit cannot composite an mpv wgpu texture on Linux/Windows through its public surface API. A native child window (mpv `wid`) or a patched `gpui-pre` is a workaround, not the requirement.
- gpui-ce: `gpui-ce 0.3.0` `src/elements/surface.rs` has `SurfaceSource::Texture { texture: Arc<dyn Any + Send + Sync>, size }`; `gpui_ce_wgpu 0.3.0` `wgpu_renderer/surfaces/texture.rs` downcasts to `wgpu::Texture` (wgpu 29) and draws it. `examples/text_input.rs` and `examples/list.rs` exist; the platform layer has `InputHandler`, IME and clipboard.
- wgpui: `wgpui 0.4.0` docs `WgpuSurface` is a double-buffered texture that the renderer samples directly; `Page`/`List`/`UniformList` exist; `src/platform.rs` has `InputHandler`, `ImeEvent`, `ClipboardItem`. The crate's `Cargo.toml` pins `wgpu = "30.0.1"`; WGPUI Kit is in the repo (`docs/kit/README.md`, adapted from GPUI Kit 0.8.1), not a published dependent crate.
- egui: `eframe/egui 0.37` uses wgpu 30; `egui-wgpu` callbacks draw into the frame; `TextEdit` is stock. The previous desktop shell proves the compositing path, but its media rect was wrong and its look was rough; those are fixable, not architectural blockers.
- NSH: `nsh.dev/docs/gpui` says video plays on Linux via GStreamer; on macOS/Windows it shows a placeholder and reports `onError`; native components list iOS/Android/macOS/Linux/Windows hosts, not GPUI; the GPUI host window is marked "待平台验证". It cannot satisfy the mpv frame requirement.

## Provisional probe order (not a ranking, not a winner)

1. **gpui-ce 0.3** — closest to the requirement with the least new framework risk: external texture API exists, text/IME primitives exist, Linux/Windows, existing shell to fix, mobile seam later. Main risk: wgpu 29 import/copy path and hand-built components.
2. **wgpui 0.4** — technically the cleanest media architecture (wgpu 30 + `WgpuSurface` + direct mpv import + text/IME + Kit source). Main risk: 22-star, 0.4, unpublished Kit; build/API churn.
3. **egui/eframe 0.37** — mature text and compositing, existing baseline; UI polish and "rough" look are the risk, not capability.
4. **gpui-kit 0.11** — best components and Input, but its Linux/Windows external-texture gap is a hard failure for the video slice unless we accept a native child window or patch `gpui-pre`. Probe it to confirm the failure and quantify the workaround, not to crown it.
5. **NSH GPUI embedding** — not relevant for this slice: video is placeholder on Windows/macOS, and native components are not a GPUI path. Keep only as a future mobile/NSH note.

These are hypotheses. The probe decides.

## Probe protocol

### Data and clip

- 120 deterministic `FixtureSource` posts, with the existing 4:3/1:1/16:9/portrait mix.
- A 10 s 1920x1080 `testsrc2` H.264 clip with a sine audio track, generated locally with ffmpeg; no real media.
- A 3 s 320x180 portrait clip for the aspect test (or a 1080x1920 clip), generated locally.

### Modes

- **UI mode (fair across stacks):** an animated synthetic RGBA checker texture in the detail/video box, 60 fps, no mpv. Measures UI layout, compositing, scroll, text, startup.
- **mpv mode:** the real mpv clip through the candidate's video path. Measures decode/import/start/seek. If the Linux mpv export path is blocked by GBM, the software fallback is run for functional evidence and clearly labelled; it is not a zero-copy result.
- The same binary logs both modes.

### Metrics

- **Startup:** process start to first painted frame (`STARTUP_MS`).
- **Frame pacing:** per-frame `Instant` intervals during a 10 s scroll and a 10 s video; p50/p95/p99, jank count > 16.7 ms, max gap.
- **Video start:** load command to first video frame; **seek:** seek command to first new frame at 5 s and 10 s.
- **CPU/GPU:** `pidstat` CPU for the process; `nvidia-smi` GPU utilization and power where available; `perf stat` if permitted.
- **Memory:** `/proc/self/status` VmRSS at idle, peak, and after close.
- **Build cost:** cold `cargo build --release` wall time and target size for each candidate, reported separately.
- **Binary size:** stripped release binary.
- **Correctness:** screenshot at 1280x800; grid top/mid/end; image/video aspect; caret; paste; mask; no blank scroll; no frozen frame.

### First milestone and gate

**M0 — same-slice probe.** One binary per candidate, same data/clip, real display, logs and screenshots.

Gate (all required to advance a candidate):

1. Real text input with visible caret, selection and clipboard paste; password field masks.
2. 120-post virtualized grid scrolls from top to end with no blank viewport; hover/click works.
3. Detail image and video are letterboxed, not stretched; resize works.
4. The animated synthetic texture composites in the video box at a stable frame rate; if the candidate cannot do this, it cannot pass.
5. mpv mode either produces frames through the candidate's real path, or the candidate reports the exact blocker (GBM/EGL/API) and is marked blocked, not passed.
6. No crash in a 60 s open/close/seek loop.

**M1 — winner slice.** The smallest real leafbooru desktop slice (search -> grid -> detail -> video), with the P0/P1 audit defects fixed and measured against Flutter/leafbooru on the same machine. If the winner does not beat the Flutter baseline on the agreed metrics, stop and report; do not expand.

## Known blockers

- **mpv GBM export:** `mpv-engine 0.2.1` `export` fails on this NVIDIA/DRM setup at `gbm_bo_create` for linear `AR24/XR24`. The software fallback works but is CPU readback. This blocks a zero-copy video claim on all candidates equally until a real-hardware/EGL workaround is found. The probe must report this honestly.
- **Windows:** no Windows machine here; Windows evidence is compile/API only until tested.
- **IME:** Linux IME (fcitx5/ibus) needs a live test; stock text fields are not proof.
- **Disk:** the shared target is ~16 GB; four frameworks add cost. Build one candidate at a time; never build into `/mnt/torrents`.
- **Xvfb:** not a visual or media gate.

## Provisional evaluation criteria (weights, to be confirmed by the probe)

| Criterion | Weight |
|---|---|
| External mpv frame compositing correctness on Linux/Windows | 25 |
| Text input/caret/IME/clipboard and focus | 15 |
| Virtualized waterfall grid, scroll correctness, hover/click | 15 |
| Measured startup/frame pacing/jank/video start/seek | 20 |
| CPU/GPU/memory and build/binary cost | 10 |
| Component ecosystem and implementation effort | 5 |
| API stability, licensing, packaging, future mobile seam | 10 |

The weights are a starting point; record any change before running the probe.

## Sources

- gpui-pre surface: `gpui-pre 0.3.14` source `src/elements/surface.rs`; `gpui-pre-wgpu 0.3.14` `src/wgpu_renderer.rs` ("Surfaces are macOS-only").
- gpui-kit: <https://github.com/longbridge/gpui-kit>, `website/docs/mobile.md`, `gpui-component` Input docs.
- gpui-ce: <https://docs.rs/gpui-ce/latest/gpui/_documentation/platforms/index.html>, `gpui-ce 0.3.0` `src/elements/surface.rs`, `gpui_ce_wgpu 0.3.0` `surfaces/texture.rs`, `examples/text_input.rs`, `examples/list.rs`.
- wgpui: <https://docs.rs/wgpui/latest/wgpui/struct.WgpuSurface.html>, <https://crates.io/crates/wgpui> (0.4.0, 2026-11-02), <https://github.com/Muktidaya/wgpui>, `docs/kit/README.md`.
- egui/eframe 0.37: existing `desktop/src/main.rs`, `egui-wgpu` callback docs.
- NSH: <https://nsh.dev/docs/gpui/>, <https://nsh.dev/docs/native-components>, <https://nsh.dev/docs/platforms.md>.
- mpv-engine: <https://github.com/ophymx/mpv-engine>, `src/export/linux.rs` (`gbm_bo_create`), `wgpu` feature on wgpu 30.
- wgpu-external-frame: <https://crates.io/crates/wgpu-external-frame> (0.1.1 wgpu 29; 0.4 Android AHardwareBuffer).
