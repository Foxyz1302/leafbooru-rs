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
