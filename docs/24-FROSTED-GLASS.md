# 24 — Glass materials on Windows/Linux/Android (v4)

Scope: Windows, Linux, Android. Look: Apple-style material (blur + edge
lensing/refraction + rim + adaptive tint), with optional dispersion. Hard gate:
must not behave like Flutter's per-chip `BackdropFilter` (120 → 1–5 fps on
Android). The shader is cheap; the design is **where the backdrop comes from and
when it refreshes**.

## Three glass populations, three architectures

| Material | What it samples | Live under scroll? | Cost (Adreno 710) | Fork? |
|---|---|---|---|---|
| **Grid tag chips** | Pre-blurred copy of the tile's own thumbnail | yes, rigid with tile | 0.05–0.15 ms | no |
| **Floating video controls** | Video frame texture, Kawase-blurred | yes (video) | 0.4–0.9 ms | small |
| **Sticky bar / search pill over scrolling UI** | Mini-scene re-render of primitives behind the bar: sharp strip + blurred strip | yes | 0.6–1.0 ms | yes (gpui-fast-wgpu) |
| **Mica-style bar** (optional) | Static wallpaper/ambient texture or dominant colour, heavily blurred | no | ~0.05 ms | no |
| Arbitrary large modal over mixed UI | One full-scene capture (fallback) | yes | 2.2–3.8 ms; 60 Hz/settle | yes |

Per-chip framebuffer capture is rejected (Flutter's failure mode). Full-screen
capture is rejected for bars (≈40 MB/frame store+read+blit, 2–3 ms, plus
swapchain `COPY_SRC` portability issues).

## A. Grid chips — tile-local pre-blur (ship first, no fork)

Each chip sits on an image we own. On thumbnail decode (worker), downscale to
48–64 px and box/Gaussian-blur it; store it as a `RenderImage`. Paint that image
behind each chip with the tile's bounds as `image_bounds` (GPUI
`Window::paint_image` crops it to the chip), then a translucent luminance-
adaptive tint and a 1 px specular rim. Because the blur moves rigidly with the
tile, scrolling never invalidates it and never shimmers.

- Tint should adapt to the blurred image's average luminance (dark glass over
  bright images, lighter over dark) for legibility.
- Keep copies tiny (48×48 RGBA8 ≈ 9 KB; 100 tiles < 1 MB) and evict with the
  tile's GPU image so the atlas stays bounded.
- Fallback to the current solid chips for videos, contain-fit tiles, failures,
  and when disabled.

## B. Floating video controls — owned video texture

The player owns the decoded frame on the GPU. Run a small Dual-Kawase chain over
the video texture (or the sub-rect behind the controls) **before** the main pass
opens, then shade the controls in the main pass. No framebuffer capture, no pass
break. Use a half-res sharp level for rim refraction and the blurred level for
the interior. Refresh at video cadence (30–60 Hz), not display rate.

## C. Sticky bars over the scrolling grid — scissored mini-scene pass

The general solution, independent of whether the backdrop is images, text or
mixed widgets:

1. **Padded capture rect:** bar bounds + `blur_radius + max_refraction_px`
   (e.g. +32 px). A 1220×220 bar → ~1220×284 (~1.3 MB).
2. **Cull the scene:** keep primitives below the glass layer whose bounds
   intersect the padded rect. For a media grid that is typically 6–12
   thumbnails plus chips, not the whole screen. Requires a scene marker for the
   glass layer/order so the bar (and anything above it) is excluded.
3. **Pass 0 — `strip_sharp`:** render only those primitives into the small
   offscreen texture at **full native resolution**, with the projection offset
   by `-rect.origin`. ~0.1–0.2 ms.
4. **Passes 1–3 — `strip_blur`:** Dual Kawase downsample to 1/2 → 1/4 and
   upsample to 1/2 over that same small strip. ~0.15–0.25 ms.
5. **Main swapchain pass (opened once):** draw the full UI, then the glass
   primitive. The shader samples `strip_sharp` near the rim (refraction + RGB
   dispersion) and `strip_blur` in the interior (one tap). No mid-pass pass
   break, no GMEM unresolve, no swapchain sampling.

Shader rules that matter:
- **Rim-only dispersion:** 3 taps only in the outer ~18 px along the SDF normal;
  interior = 1 blur tap. Cuts texture fetches ~70% and avoids rainbow fringing
  over text.
- Keep `strip_sharp` full-res: half-res sharp strips make 1 px thumbnail edges
  crawl under the refracted rim at 120 Hz. Only `strip_blur` downsamples.
- Pad the strip and clamp UVs inside it to avoid edge-stretch and dark halos.
- Blur in linear space (or match GPUI's sRGB handling) to avoid a brightness
  step at the bar edge.
- Above ~35–40% screen coverage, the duplicated re-render stops paying; switch
  to a full-scene offscreen path and drop to 60 Hz or freeze the backdrop while
  a sheet is static.

## Platform reality

- The mini-scene pass is a `gpui-fast-wgpu` patch: Linux (Vulkan/GL) and Android
  (Vulkan/GLES) get it directly.
- **Windows does not use `gpui-fast-wgpu`** (it uses `gpui-fast-windows`), and
  the public `gpui_fast_wgpu::wgpu_context()` returns `None` there. Windows
  needs the equivalent pass in its backend (or accept Mica/static glass) —
  budget a separate small port.
- Mica-style static glass is the cheap cross-platform fallback: Windows 11 DWM
  `SYSTEMBACKDROP_TYPE`, or an app-level blurred ambient/dominant-colour texture
  everywhere; it never shimmers while scrolling.

## Implementation order

1. **A now** (no fork): pre-blurred 48 px thumbnails + tile-local clipping +
   luminance tint + rim; setting/fallback; verify 120 Hz sustained.
2. **B** (small shader/pass hook): video-owned Kawase + liquid controls.
3. **C** (fork): scene marker + scissored mini-scene (`strip_sharp`,
   `strip_blur`) + rim-only liquid shader; expose a `GlassSurface` API in
   `leaf-widgets`.
4. **Windows backend port** for C, or ship Mica there.
5. Measure after 15 min sustained load (thermal throttling), not a 30 s cold run.

## Budgets and counters

120 Hz = 8.33 ms; the rebuilt grid currently uses ~7.1 ms GPU on the phone, so
glass must fit in the remaining headroom. Counters: chip pixels, texture
samples, strip texels, captures, pass breaks, GPU timestamps around strip/blur/
composite, sustained 15-minute fling. Gate: A ≤0.2 ms, B ≤0.9 ms, C ≤1.0 ms,
with no main-pass breaks.

## References

- `docs/research/frosted-gpui-renderer.md` (scene/pass hooks, DynamicTexture).
- `docs/research/liquid-glass-possibilities.md` (shader math, open implementations).
- `docs/research/frosted-prior-art.md` (gpui-ce/sonorahq, Flutter costs).
- Open shader references: liquid-glass-studio (MIT), AndroidLiquidGlass (Apache),
  egui-glass (MIT), liquid_glass_widgets (MIT), haze (Apache).

## As built: the floating app bar (2026-11-28)

The pill grew into the whole top chrome — brand · status · search · settings ·
window controls — and paints as a `deferred()` element, i.e. after the frame's
tree, below dialogs (deferred at 10) and tooltips/popups.

- **Why deferred:** the tile chips are a `canvas` child of each tile; gpui-fast
  painted them over a sibling pill, so chip labels showed sharp through the
  frost. Deferring the bar removes every grid primitive from its z-range.
- **Why re-sample every 0.5 px of scroll:** `Window::paint_image` crops a larger
  image by *rounding the crop to whole texels*, so the old padded-strip +
  shift trick stepped in ~2 px and refreshed only every 32 px. Sampling the
  exact bar rect and painting it whole (`image_bounds == bounds`) is 1:1 by
  construction.
- **Sample size:** 128×20 texels with two box passes at radius 3 (triangular
  kernel). For a ~620×44 bar that is ~±30 px horizontal and ~±14 px vertical —
  Flutter `BackdropFilter` class frost at 2,560 texels + one ~10 KB upload per
  scrolled frame.
- **Tint:** `0b0b12a0` over the frost, plus a top sheen; the base fill
  `12121acc` covers the 1 px border rim on frames without a sample.
- Status/`Retry`/`Sign in` moved out of the old paging footer into the bar, so
  the grid gets the whole body height; the paging footer no longer exists.

### Bar layout, take 2 (after the first build looked flat)

- Width capped at 900 and centred in the window content box: a full-bleed bar on
  a 1920 px window is all drag-area and reads as a slab. The frost sample rect
  follows the bar's x.
- No sheen gradient, border down to `ffffff14`, `shadow_lg()` for separation,
  tind down to `0b0b1266`: the blurred colours are the surface, the tint only
  keeps text readable. The bevel + heavy tint was the "Vista" look.
- `WaterfallGrid::set_top_inset(BAR_SPACE)` shifts every tile down inside the
  scroll content (and grows `content_height`), so the first row is not hidden
  at rest — Flutter's `SliverPersistentHeader` behaviour; scrolled content still
  passes under the bar. `scroll_to_index` lands a tile below the chrome.

### Full pass on the shell (2026-11-28)

- Grid: 12 px gutter, 6 px tile gaps, 6 px tile radius, and the scroll content
  paints its own opaque surface (`0e0e12`). The surface is not cosmetic: the
  scroll layer composites content-owned pixels, so an empty band (the top inset)
  showed the *window* behind it — the app bar's inset uncovered exactly that.
- Bar: spans the grid's content box (12 px in from the window edges) instead of
  a centred 900 px capsule, which left bare background in the top corners. Tint
  `0a0a118c`, 1 px `ffffff1f` edge, `shadow_md`, blur back to radius 2 × 2 so the
  frost keeps some structure instead of becoming a flat wash.
- The window is an alpha surface on Linux CSD with a 12 px rounded root clip
  (gpui-fast clips the rounded padding edge, so children are shaped too).
- Bottom gutter under the last row; tiles no longer sit flush on the window edge.

### Blur quality pass (2026-11-28)

"Gives up at the edges" had one shared cause: `box_blur_rgba` clamped at the
border, so every blurred surface flattened towards one colour at its edges —
chips, the app bar's frost and the detail's ambient fill. It now uses reflected
indices (`reflect`), so the blur behaves as if the image continued.

Sample densities were too low for the sizes they were stretched over:

- bar frost: 128 texels across a 1976 px bar = 15 px blocks. Width now follows
  the bar (`width / 4`, 96..320) and the radius follows the texel size, so the
  apparent blur stays ~26 px.
- tile chips: 32 px source stretched ~9x read as faceted; 48 px with 3 x radius 3
  keeps the same strength at ~6x upscale.
- detail ambient: 64 px source, 3 x radius 6, cover-cropped and scrimmed.

And the detail page no longer draws the app bar at all: the viewer owns its top
strip (nav left, facts + window controls right, drag strip between), because a
full-width shell bar over artwork was mostly empty and read as out of place.
