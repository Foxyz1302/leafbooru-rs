# 24 — Frosted glass and Liquid Glass: feasibility and recommendation

**Date:** 2026-11-28. Inputs: `docs/research/frosted-gpui-renderer.md`,
`docs/research/liquid-glass-possibilities.md`, `docs/research/frosted-prior-art.md`.
**Question:** can we render Flutter-style frosted chips and/or Apple Liquid Glass
in this stack, and what is the cheapest honest path?

## Executive summary

- `gpui-fast 0.1.19` (our engine) has **no per-element backdrop blur**: the Scene
  only carries quads/paths/shadows/atlas sprites/dynamic textures, and the
  swapchain cannot be sampled mid-pass (RENDER_ATTACHMENT only). The only blur
  is shadow `blur_radius` and whole-window OS materials.
- **Our previous engine, vendored `gpui-ce 0.3.0`, already implemented this**
  (`Styled::blur` / `Styled::backdrop_blur`, `Primitive::BackdropFilter`,
  half-res downsample + separable Gaussian + scissored composite, Apache-2.0).
  The rebuild dropped it with the engine. It is the primary porting blueprint.
- Upstream Zed's effect-layer stack (backdrop blur, rounded clip, variable
  blur) exists only as **closed, unmerged PRs** (#63773/#63778/#63779/…). Do not
  expect it upstream.
- `sonorahq/gpui` (Apache-2.0) independently implements backdrop blur with a
  Gaussian pyramid and radius batching, but mirrors the **full frame** for any
  backdrop — wrong cost profile for Adreno.
- **Cheapest real frost** needs no renderer work: paint a tiny pre-blurred copy
  of each decoded thumbnail behind its chips, cropped to the same rect. ~4-16 KB
  per tile, ~0.05-0.1 ms, works inside scroll tiles. This is the recommended
  frosted-chip mode.
- **True backdrop blur for floating chrome** (bottom bar, video transport) is a
  ~450-550 LOC renderer port (2-3 days, 4-6 with phone validation), gated on
  surface `COPY_SRC`, desktop-on / Android-off by default.
- **Apple Liquid Glass** proper is an OS material (`UIGlassEffect` /
  `NSGlassEffectView`, iOS/macOS 26). GPUI can host its Metal view inside the
  native glass view on macOS (proven by `1234igor/gpui-liquid-glass`); per-chip
  native glass is not practical. The "lensing/dispersion" look is reproducible
  with SDF + refraction WGSL for a few small controls, too costly full-screen.

## Options

| # | Option | Fidelity | Effort | 120 Hz risk | Works over scrolling grid |
|---|---|---|---|---|---|
| 0 | Solid translucent chips (today) | Flutter non-frosted | done | none | yes |
| 1 | Pre-blurred thumbnail behind chips | Real blur of the image under the chip | **S** (50-80 LOC) | ~0.1 ms | yes |
| 2 | Port gpui-ce backdrop pipeline into gpui-fast-wgpu | True backdrop blur | **M-L** (450-550 LOC, 2-3 d) | 0.8-2.7 ms/scene cut; borderline on Android | yes |
| 3 | Liquid extras (SDF refraction, dispersion, rim, morph) | High-ish | **L** (weeks) | 17-33 taps; small controls only | visually noisy over photos |
| 4 | Native macOS/iOS 26 glass | Exact, accessibility-adaptive | M (macOS full-window), L/unproven (iOS per-chip) | system compositor | full-window/bar only |

## Evidence highlights

**Renderer (gpui-fast).** One main pass; opaque quads first, then batched
sprites; swapchain lacks `COPY_SRC`, so a backdrop cut needs either an
offscreen color target or a surface with COPY_SRC and a scissored copy. A
chip-sized copy is ≤48 KB; a full-target load is ~13.2 MB. MSAA is 1, depth is
Depth32Float, target is non-sRGB BGRA8 — blur in encoded space, premultiply
first (frame clear is transparent). Rounded clips are shader masks, not
offscreens. Scroll-layer tiles are the only subtree-to-texture path and are
not compiled on Android.

**gpui-ce blueprint.** `vendor/gpui_ce_wgpu/src/wgpu_renderer/filters.rs`
(249 lines) and `gpui_ce_render-0.3.0/src/blur.rs` (247 lines):
`Styled::backdrop_blur`, scene primitive with an order cut, direct sampling of
the current target (no full-frame mirror), half-res downsample when sigma > 4,
2-pass separable Gaussian, 3-sigma scissor, max 32 taps/side, rounded
composite. `sigma = radius * 0.5`; Flutter sigma 8 ⇒ gpui-ce radius 16.
Optimizations to keep: `LoadOp::Load` instead of clears, one end-of-scene cut,
batch equal radii, premultiply.

**Measured budgets (Adreno 710, 1220×2712, 120 Hz).** Post-rebuild grid:
7.1 ms GPU / 120 fps (docs/18), ~1.2 ms headroom. gpui-ce-era: one viewport
opacity group 2.6-5.3 ms; whole-scene offscreen+blit 1.5-2.7 ms; 3 spinner
dots 8-16 ms. Flutter's own 36-panel BackdropFilter benchmark: 12.4 ms
ungrouped, 4.16 ms grouped-unbounded, 9.76 ms grouped-bounded (desktop RTX
4070). Flutter ships `useFrostedTags` **on for desktop, off on mobile** — that
product default is the strongest signal.

**Liquid Glass sources.** Apple HIG: never in the content layer, use sparingly,
no glass-on-glass. APIs: SwiftUI `.glassEffect`, UIKit `UIGlassEffect`,
AppKit `NSGlassEffectView` (platform 26; guard older). Open references:
`1234igor/gpui-liquid-glass` (MIT; NSGlassEffectView hosting a GPUI Metal view,
M4 Pro 120 Hz: 8.340 vs 8.343 ms with/without glass), `iyinchao/liquid-glass-studio`
(MIT; full WGSL shader math), `Kyant0/AndroidLiquidGlass` (Apache; AGSL
refraction), `heonny/egui-glass` (MIT; wgpu offscreen backdrop),
`sdegenaar/liquid_glass_widgets` (MIT; Flutter/Impeller tiers),
`chrisbanes/haze` (Apache; Android capture/perf reference). Avoid AGPL or
unlicensed repos (`martin65536`, `ybouane`, `BarredEwe`), private APIs, and
shipping a pixel-identical "Apple Liquid Glass" clone under that name.

## Recommendation

1. **Ship option 1 now** as an opt-in "Frosted tags" setting (default on
   desktop, off Android, matching Flutter). In `waterfall/overlay.rs`, derive a
   tiny (≤32×32) box-downsampled `RenderImage` from the tile's decoded
   thumbnail, paint it stretched+cropped behind each chip (same image bounds so
   the crop matches), then the existing tint/border on top. Fall back to the
   solid composition for videos, contain-fit tiles, failures, and when the
   setting is off. No renderer fork, no per-frame cost beyond one small image
   paint per chip.
2. **Only if frosted glass is needed over non-image content** (toolbar, video
   transport, sheets), port the gpui-ce filter stack into `gpui-fast-wgpu`
   and the vendored mobile path: `EndOfScene` cut only, `COPY_SRC`-gated,
   desktop on / Android off until counters show ≤0.5 ms. Use the same
   `BackdropFilter` semantics as gpui-ce (samples everything painted before).
3. **macOS only:** add an optional `NSGlassEffectView` full-window host
   (the `gpui-liquid-glass` technique) when a Mac toolchain is available.
   Park iOS until a device/SDK exists; do not simulate it with shaders there.
4. **Do not** put per-chip backdrop filters on Android, mirror full frames for
   small regions, or use the vendored `gpui-mobile::components::glass` widgets
   (they are translucent fills only; that metadata says AGPL, verify before
   redistribution).

## Measurement plan for option 2

Add `backdrop_mode = off|cut|offscreen`; counters: chips/frame, texels copied,
copy bytes, pass breaks, GPU timestamps around copy/blur/composite; 30 s fling
A/B on the phone; sweep chip count and sigma. Success gate: ≤0.5 ms added at
120 Hz, no tiler pass break, no alpha halos.

## Files

- `docs/research/frosted-gpui-renderer.md` — prismatics, pass order, patch design.
- `docs/research/liquid-glass-possibilities.md` — HIG/APIs, open implementations, tiers.
- `docs/research/frosted-prior-art.md` — Zed PRs, gpui-ce/sonorahq, crates, costs.
