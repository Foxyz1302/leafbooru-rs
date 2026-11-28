# 24 — Frosted / Liquid-style glass for Windows, Linux and Android

**Date:** 2026-11-28 (revised). Inputs: `docs/research/frosted-gpui-renderer.md`,
`docs/research/liquid-glass-possibilities.md`, `docs/research/frosted-prior-art.md`.
**Scope:** Windows, Linux, Android only. No macOS/iOS native material.
**Target:** the real Apple-style effect (blur + edge lensing/refraction + specular
rim + adaptive tint), not just translucent fills, and **strictly cheaper than
Flutter's per-chip `BackdropFilter`** — Flutter drops from 120 fps to 1–5 fps
with many chips on Android.

## Why Flutter collapses, and what beats it

Flutter's `BackdropFilter` is a *layer* per filtered subtree: each chip forces a
save-layer, a backdrop readback/capture and a filter pass. Its own benchmark
(flutter#191207) shows 36 unbounded panels at 12.4 ms p50 on desktop, and bounded
filters cannot be grouped. On a phone with 60–100 chips it is O(N) captures per
frame — hence 1–5 fps.

The only architecture that scales is **one shared backdrop per frame, sampled by
N glass quads**:

1. Draw the normal scene once.
2. Capture the frame region that contains glass (union rect, or full frame) into
   a small texture — one copy/downsample, independent of chip count.
3. Blur it (two separable passes on the 1/2 or 1/4 target).
4. Composite the glass quads in one pass: each chip is a rounded quad that
   samples the shared blurred texture at its screen UV, applies SDF edge
   refraction, chromatic dispersion, tint and specular rim.

Cost is O(1) in captures plus O(chip pixels) for quads. 60 chips of ~100×24 px
are ~0.15 Mpx of shader work; the shared capture on the phone's 1220×2712 frame
downsampled to 1/4 is ~0.8 MB. That is the difference between a few hundred
microseconds and Flutter's per-chip layers.

## What exists to build on

- **`gpui-ce 0.3.0` (retired, Apache-2.0, in the registry):** already had
  `Styled::backdrop_blur`, a `BackdropFilter` scene primitive, half-res
  downsample, 2-pass separable Gaussian, 3-sigma scissor and rounded composite
  (`vendor/gpui_ce_wgpu/src/wgpu_renderer/filters.rs`,
  `gpui_ce_render-0.3.0/src/blur.rs`, ~500 LOC). **Primary porting source.**
- **`sonorahq/gpui` (Apache-2.0):** Gaussian pyramid (6 levels, variance-budgeted)
  and radius batching; mirrors a full frame for any backdrop, which is the wrong
  cost model for Adreno but useful algorithmically.
- **`gpui-fast` / `gpui-fast-wgpu` (ours, Apache-2.0):** no blur primitive; one
  main pass, opaque quads first, swapchain is RENDER_ATTACHMENT-only. The patch
  points are mapped in `docs/research/frosted-gpui-renderer.md`.
- **Shader references for the Apple-style extras (all MIT/Apache):**
  `iyinchao/liquid-glass-studio` (full WGSL: SDF normals, refraction,
  dispersion, glare, squircle corners), `Kyant0/AndroidLiquidGlass` (AGSL
  refraction math, portable to WGSL), `heonny/egui-glass` (wgpu offscreen
  backdrop + SDF bevel, closest architecture), `ziuus/liquid-glass` (Snell
  refraction/Fresnel), `sdegenaar/liquid_glass_widgets` (quality tiers).
  Avoid AGPL/unlicensed repos and do not copy Apple assets or ship an
  "Apple Liquid Glass" clone by name.

## Design to implement

### Renderer (one fork, all three platforms)

Vendor `gpui-fast` and `gpui-fast-wgpu` (patch.crates-io) and add:

- `Primitive::Glass(GlassPrimitive { bounds, corner_radii, cut: DrawOrder |
  EndOfScene, blur_sigma, tint, saturation, refraction, dispersion,
  rim_strength, content_mask })`, reusing `gpui-ce`'s "samples everything painted
  before" semantics.
- Renderer: after the cut, capture the union of glass rects (scissored) into a
  COPY_DST texture at 1/2 (high) or 1/4 (balanced) resolution, run the separable
  blur, then one `LoadOp::Load` pass draws all glass quads in a single pipeline.
- Shader (WGSL, shared by Vulkan/DX12/Metal/GLES):
  - rounded-rect SDF; normal = normalized gradient;
  - refracted UV = uv + normal * edge_falloff * strength (lensing at the rim);
  - 3 taps with ±0.5–1 px RGB offset for dispersion;
  - luminance-adaptive tint (regular vs clear) and slight saturation boost;
  - `pow(edge, 6)` specular rim + opposite dark rim; optional soft inner shadow;
  - premultiplied alpha; content mask/rounded clip from the scene.
- Surface kinds:
  - Vulkan (Linux/Android) and DX12 (Windows): request `COPY_SRC` on the surface
    and copy only the scissored union rect (chips ≤ ~30% of the frame).
  - GL/GLES (fallback): render the main pass into one offscreen color texture,
    composite to the swapchain with glass; still O(1) captures.
  - No surface write/readback leaves the GPU.

### Quality tiers (setting, default per platform)

| Tier | Capture | Shader | Default |
|---|---|---|---|
| `tint` | none | solid Flutter composition | fallback / GLES |
| `blur` | shared, 1/4 | blur + tint + rounded clip | Android default |
| `liquid` | shared, 1/2 | blur + refraction + dispersion + rim | Windows/Linux default |
| `off` | — | current chips | |

Bars (video transport, bottom sheets) use the same primitive; the capture is
shared, so one bar and 80 chips cost the same capture.

### Where glass goes

- Tag/info chips on tiles (the user-visible use case).
- Floating chrome: video transport, bottom facts pill, toasts — where Apple HIG
  actually recommends glass.
- Not full-screen surfaces and not glass-on-glass.

## Phases and effort

| Phase | Work | Effort |
|---|---|---|
| P0 | Vendor `gpui-fast` + `gpui-fast-wgpu`; add the `Glass` primitive + a no-op renderer path behind a feature; keep current builds green | 0.5–1 d |
| P1 | Shared capture + downsample + separable blur + tint composite (no lensing); counters; desktop and phone A/B | 1–1.5 d |
| P2 | Liquid shader (SDF refraction, dispersion, rim, adaptive tint); quality tiers + settings; chip integration | 1–2 d |
| P3 | Phone tuning against the 120 Hz budget; fallback matrix (Vulkan/DX12/GLES); document | 0.5–1 d |

**Gate:** added GPU cost for 60–100 chips ≤ 1 ms at 120 Hz on the phone, no
full-frame offscreen per chip, and clearly better than Flutter's 1–5 fps case.
Counters: capture bytes, blurred texels, glass quads/pixels, pass breaks, GPU
timestamps.

## Rejected options

- Per-chip `BackdropFilter`/per-chip offscreens — Flutter's failure mode.
- Full-frame offscreen + blur for a few chips when scissored capture is possible.
- Native macOS/iOS materials — out of scope now.
- Relying on the vendored `gpui-mobile` “glass” widgets — translucent fills only.
- wgpu-27/29 crates (`backdrop-blur-wgpu`, `dual-kawase-blur`) as dependencies —
  version-mismatched; port the techniques instead.
