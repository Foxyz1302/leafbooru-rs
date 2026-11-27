# 11 — ytm-rs, egui polish, and Android

Research, 2026-11-27. ytm-rs @ `139aed7`; egui/eframe 0.37 (2026-10-15).

## Bottom line

- **ytm-rs does not make egui Android-ready.** It is desktop-only and GPL-3.0; the author declined mobile (issue #11). It proves egui's **desktop polish ceiling**, not Android viability.
- **egui/eframe 0.37 runs on Android, but native IME is still unwired.** winit 0.30.13 can show the soft keyboard, but has no `TextEvent` handling on Android; preedit/commit text is dropped. winit #4451/#4736/#4837 and egui #5590 remain open (Nov 2026). A search/credentials field needs a custom Kotlin `InputConnection` patch — not production-safe.
- **Video remains unsolved for egui Android.** ytm-rs decodes H.264 on the CPU (`openh264`, 720p). The wgpu 30 AHardwareBuffer path exists (`wgpu-external-frame` 0.4) but is new, patches wgpu, and is untested in eframe.
- **Recommendation unchanged:** gpui-ce desktop now; keep Flutter/media-kit for Android until the desktop gate; then native Compose over the Rust core. Keep the egui desktop shell as a fallback/control.

## Why ytm-rs looks good (desktop)

- **Design system, not stock egui**: spacing 8×6, button padding 14×7, text 14 regular / 14 semibold / 22 bold / 12 small, 0.18 s base animation; panel/window/menu radii, strokes, popup shadows, selection and focus styles, 30 themes (`src/theme.rs`).
- **Typography**: bundled Inter (five weights) + Lucide icons, system-font scanning with `skrifa`, fallback chains; this is the biggest reason it does not look like default egui.
- **Custom paint**: ~2.7k-line widget library — squircle corners, mesh soft shadows, hover icon buttons, cards with hover lift/zoom/scrim/play, remote images with shimmer + 0.22 s fade, skeletons, chips (`src/ui/widgets.rs`).
- **Motion**: hover 0.15–0.22 s, page 0.32 s, cascade 0.86 s with 0.07 s stagger, sidebar 0.28 s.
- **Image cache**: disk LRU 64 MB, decoded 32 MB, 8 concurrent downloads, texture-size ladder, last-good-size while resizing, preload; custom 64 MB VRAM LRU texture loader.
- **Keyboard**: Ctrl+K command palette; Space/arrows/L/F/Esc; context-aware guards when a text field is focused.
- **No waterfall virtualization**: only song rows use `visible_rows`; card grids are built fully. Not evidence for a 120-tile waterfall.
- **Video is CPU**: openh264, 12 frames, audio clock, 720p — proves egui can show frames, not a GPU path.

## egui 0.37 facts

- eframe uses **wgpu 30.0**, winit 0.30.13, MSRV 1.95 (leafbooru declares 1.85).
- Styling: `Style`/`Visuals`, corner radii per corner (u8), shadow (offset/blur/spread), custom `Widget` + `Painter`/`Shape`/`Mesh`; animation helpers `animate_bool`, `animate_value_with_time`; no gradients/backdrop blur/spring built in.
- Lists: `ScrollArea::show_rows` (fixed rows) and `show_viewport` (custom virtualization). No masonry; leafbooru would precompute waterfall rects in core and build only intersecting tiles with stable per-post ids.
- Images: `egui_extras` background decode + upload on UI thread; AVIF via `image` + dav1d (already in core); no VRAM LRU — leafbooru would need decode-at-tile-size + budgets + semaphore.
- Video: `egui_wgpu::CallbackTrait` (`prepare`/`paint`) can draw an external texture with controls painted over it; wgpu 30 aligns with `mpv-engine`. DMA-BUF single-plane import exists in wgpu 30 HAL; multi-plane NV12 is still open. The existing desktop egui shell already proves the callback path.
- Android: eframe officially supports Android (glow NativeActivity example); wgpu Android exists but is not exercised by the official example. Android winit handles motion/key events, not text events; soft keyboard toggles but commits/preedit do not arrive. Touch has improved; input latency, split-screen offset, fling jump and pre-resume event bugs remain open. Not usable for search/tag/JCUK input without a Kotlin patch.

## What to borrow regardless of stack

1. Central theme tokens: colors, radii, spacing, shadows, hover, motion durations (above).
2. Bundle a real UI font (Inter OFL) + icon font (Lucide ISC) with CJK fallback; contrast-aware text on accents.
3. Card/tile hover: lift, slight image zoom, scrim, corner action button; restrained.
4. Loading: skeletons + cheap shimmer, 0.22 s image fades, stable placeholder while resizing.
5. Image cache architecture: disk LRU, texture LRU, decoded budget, concurrency cap, size ladder, preload next screen.
6. Virtualization: visible-only tiles, stable ids per post, precomputed waterfall, prefetch just outside the viewport.
7. Keyboard/command UX: Ctrl+K palette, Space/arrow/L/F/Esc, guards when text input is focused.
8. Custom paint details: squircle corners, soft shadows (approximate with layered rounded quads in gpui).
9. Accessibility: named widgets, visible focus rings.

Do not copy ytm-rs code (GPL-3.0); reimplement ideas.

## Options

| Option | Desktop polish | Android IME | Video | Perf risk | Effort | Verdict |
|---|---|---|---|---|---|---|
| gpui-ce desktop + Compose Android | High (current shell, GPU video) | Native Compose | Media3/libmpv | Low–medium | 3–5 pw Android [I] | **Recommended** |
| egui shared desktop+Android | High ceiling, 4–8 pw design system | Broken now | Custom AHardwareBuffer→wgpu | Medium–high | 8–14 pw [I] | Reject for now |
| egui Android-only + gpui desktop | gpui unchanged | Same broken path | Custom import | Medium–high | 5–9 pw [I] | Worse than Compose |
| egui desktop-only fallback | High ceiling; wgpu 30 + mpv clean | n/a | Clean desktop wgpu 30 | Medium | 4–8 pw [I] | Keep as control |
| Flutter + media-kit baseline | Medium desktop | Native | 119 fps texture / 4K60 proven | Low | 1–2 pw to keep [I] | Keep until beaten |

## Gates if egui Android is ever attempted

- IME: soft keyboard commit/preedit/selection/paste/CJK work on a real device with stock winit/eframe in one week, else stop.
- Video: 1080p60 AHardwareBuffer→wgpu 30 import, correct YCbCr, no tearing/leaks, controls over video, 60 s loop, in two weeks, else stop.
- Grid: 120 tiles, p95 frame time/jank vs baseline, AVIF off-thread, bounded VRAM/RSS.
- Desktop: must beat gpui on measured scroll/startup/memory before any switch.

Sources: ytm-rs repo/Cargo.toml/src; issue #11; egui 0.37 changelog and ScrollArea/egui-wgpu/egui_extras docs; eframe hello_android; egui #5590/#3890/#7875/#7491/#8850; winit android source, #4451/#4736/#4837; wgpu #9366/#9801/#10629; wgpu-external-frame.
