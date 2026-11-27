# Android performance findings (branch `android-renderer-perf`)

Measurements with the renderer's new `gpu=`, `shaded=`, `overdraw=` counters.
Phone: Xiaomi 2312DRA50G (Adreno 710, 1220×2712, 120 Hz).
Emulator: API 36 x86_64, GTX 1080 via gfxstream, 120 Hz.

## Wins landed

| Change | Before | After |
|---|---|---|
| Opacity layers removed (spinner colour alpha, no fades on Android) | ~33 fps scroll | — |
| Page background folded into swapchain clear (`set_clear_color`) | present 15 ms / 40 fps (continuous) | 7.3 ms / 56 fps |
| Tile background removed under full-bleed images | overdraw 2.52×, 1.5 ms GPU (emu) | 1.84×, 1.1 ms |
| Branch build, real scrolling on phone | 26 ms present / 33 fps | **11.5–12.4 ms present, 13.6 ms GPU, ~70 fps** |

## Decomposition on the phone (real scrolling)

| Scene | GPU | present | fps |
|---|---|---|---|
| Full grid with images | 13.6 ms | 11.5 ms | ~70 |
| Grid with image tiles skipped | 8.7 ms | 6.7 ms | ~106 |
| skip-scene clear + present | — | 0.6 ms | 120 |

So images cost ~5 ms GPU, the remaining UI quads ~9 ms. Counter split shows
~3.6 Mpx of "solid" quads (1.4× the 2.59 Mpx target) even with images off —
attribution of that area is the next open question.

## Instrumentation added

- GPU timestamps (non-blocking ring; `TIMESTAMP_QUERY` +
  `TIMESTAMP_QUERY_INSIDE_ENCODERS` when supported) → `gpu=..ms`.
- Deterministic shaded-pixel accounting (`shaded=`, `overdraw=`, split
  `img=`/`solid=`); emulator-compatible, so renderer changes can be iterated
  without the phone.

## Next

1. Attribute the 3.6 Mpx solid area (likely per-tile or shell quads; needs a
   per-element breakdown or a RenderDoc capture).
2. Reduce image cost: decode-time downscale to display size or mipmaps for
   image atlas tiles (~5 ms headroom).
3. Re-measure on the phone at each step; gate: ≥90 fps full-res scrolling.

## Update: root background fold → 120 fps

The page root in `render_root` still painted a full-screen `0x141414` quad
(separate from the wrapper background). Folding it into the clear colour too:

| Phone, real scrolling | GPU | present | fps |
|---|---|---|---|
| before root fold | 13.6 ms | 11.5 ms | ~70 |
| after root fold | **7.1 ms** | **0.7–2.6 ms** | **120** |

Shaded area 6.15 → 3.13 Mpx (img 2.54, quads 0.59), overdraw 0.94×.
Emulator: shaded 3.02 → 0.64 Mpx, GPU 0.3 → 0.1 ms.

The clear colour now matches the real page background (`0x141414` grid, black
detail). Remaining GPU 7.1 ms is mostly image tiles (2.54 Mpx of texture
sampling, no mips); that is the next headroom item if 120 fps drops with 4K
previews or on weaker GPUs.

## Detail view / PageView

Detail had its own full-screen black quad (`div#detail .bg`). Folding it into
the clear (detail clear is already black) plus the agent's interruptible-swipe
and detail-input-occlusion work:

| Phone, detail while paging | GPU | present | shaded |
|---|---|---|---|
| before | 13.3–43 ms | 11.6 ms | 5.4–7.9 Mpx |
| after | **4.7–7.4 ms** | **0.9–3.0 ms** | 1.7–3.0 Mpx |

Grid previews are also re-encoded at cache time to max 512 px (v5 cache key);
full media stays native resolution because detail will gain zoom. The grid GPU
time did not change from preview downscaling (7.1 → 7.2 ms), so the remaining
grid cost is per-pixel shading, not texture bandwidth.

## Detail overdraw: preview under the full image (2026-11-27)

Idle detail on the phone logged `frames=4 gpu=22.6ms shaded=4.30Mpx (img=4.22)`
per ~2 s window — more shaded area than the 3.31 Mpx screen. The still drew the
grid thumbnail preview under the full image for the whole session, so every
frame sampled both. This is ~2× the image fill and explains detail GPU time not
matching the earlier 4.7–7.4 ms measurement (which shaded 1.7–3.0 Mpx).

Fix: query the image asset with `Window::use_asset::<ImgResourceLoader>` during
render and drop the preview as soon as the decoded full image exists
(`b4986cc`). Expected shaded ≈ 2.1 Mpx; confirmation pending on-device.
