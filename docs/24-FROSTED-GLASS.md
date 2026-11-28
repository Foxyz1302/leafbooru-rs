# 24 — Apple-style glass on Windows/Linux/Android: the right architecture

**Revised 2026-11-28 (v3).** Supersedes the capture-first draft. Research:
`docs/research/{frosted-gpui-renderer,liquid-glass-possibilities,frosted-prior-art}.md`.

**Scope:** Windows, Linux, Android.
**Look:** Apple-style material — blurred backdrop, edge lensing/refraction,
subtle chromatic dispersion, specular rim, adaptive tint.
**Hard requirement:** must not collapse like Flutter (`BackdropFilter` per chip:
120 → 1–5 fps on Android). The shader is not the problem; the **backdrop source
and refresh policy** are.

## Reframing the problem

A glass fragment needs three things:

1. **A texture of what is underneath** (`backdrop`).
2. **A shader** that samples it with an SDF/lens/rim treatment (cheap: 5–20
   taps over chip pixels).
3. **A refresh rule** saying when the backdrop texture is valid.

Every design choice is really about (1) and (3). Flutter picks the worst
combination: a new offscreen layer + capture **per chip** and a refresh every
frame, hence O(N) captures and O(N) render-target switches. On a tile-based
Android GPU each switch flushes tiles and re-loads the framebuffer, which is the
real killer — not the blur arithmetic.

## The option space

| # | Backdrop source | Refresh | Per-frame cost | Works over | Verdict |
|---|---|---|---|---|---|
| A | Solid tint (today) | never | one quad | anything | fallback |
| B | **Blurred mip/downsample of the image the chip sits on** (content-owned) | once per image upload; video per frame or LOD | chip pixels only, no capture, no pass break | tile chips over images/video | **best for the chip-density case** |
| C | Shared frame capture + blur | every frame | one capture + blur + one pass break (O(screen)) | arbitrary UI/video | okay on desktop; tiler cost on Android |
| D | Shared capture cache keyed by scene version | only when the region under glass is dirty | idle: 0; while content changes: like C | bars/menus over UI | **best for chrome** |
| E | Reuse gpui-fast scroll-layer tile textures as the backdrop | when tile raster changes | no extra capture; samples existing tiles | grid behind chrome | viable on desktop; layer tiles off on Android |
| F | Native compositor material (DWM/Mica, Linux compositor, Android RenderEffect) | OS-managed | OS cost | whole window, behind app | not the Apple look; cannot follow chips |
| G | Per-chip capture (Flutter) | every frame | O(N) captures/pass breaks | anything | **reject** |
| H | Hybrid LOD: B/C while moving, D exact on settle | movement vs idle | bounded | anything | production default |

## Recommended architecture

### 1. Tile chips: content-owned glass (B) — no captures ever

The chip always sits on a known image (its thumbnail or video frame). We already
own that GPU texture. Give it a **blur pyramid** at upload time:

- static thumbnails: build a small box/Gaussian-downsampled atlas image once,
  off the UI thread, when the thumbnail is decoded (≤ 32×32 or 64×64, 4–16 KB);
  optionally also generate GPU mips for a two-level sample.
- video: regenerate the small level from the video frame on the GPU (mip
  generation or a tiny downsample pass) or reuse the last level for a frame or
  two (imperceptible behind a chip).

Then a single **`GlassImage` primitive** (new, but small): a rounded quad that
samples that texture with the glass shader — rounded-rect SDF, normal from the
SDF gradient, refracted UV at the rim, 3-tap RGB dispersion, luminance tint,
specular/opposing rim. The texture is mapped to the tile exactly like the
thumbnail, so the chip shows the blurred content truly beneath it **while
scrolling**, because it moves with the image — no invalidation, no capture, no
pass break, no full-frame offscreen.

Cost: chip fill only (~0.1–0.3 ms for 60–100 chips), and the blur is precomputed.
This is the piece that beats Flutter by construction, and it is the only path
that stays cheap while the grid moves.

### 2. Floating chrome (bars, video transport, sheets): invalidation-driven capture (D)

Glass over arbitrary UI/video cannot be content-owned. Here a shared capture is
correct, but **not every frame**:

- key a cache by the window's paint/scene version and the glass union rect;
- capture + downsample + blur only when the content underneath changed (scroll
  offset, video frame, resize, theme change). Idle UI, menus, paused video: zero
  cost. Typing/animations touch only their region if we track damages;
- while the grid scrolls, either recompute at low LOD (1/4, 1–2 passes) or, for
  a bar over the grid, fall back to sampling the scroll-layer/tile LOD (E);
- still one capture and at most one pass break per dirty frame, independent of
  how many glass controls exist.

On Windows/Linux (immediate-mode GPUs) the per-frame capture is affordable if
needed; on Android the tiler pass break is the budget item, so default to LOD
during motion and exact glass on settle.

### 3. Shader (one WGSL, shared by both sources)

Rounded-rect SDF; edge normal; refracted UV (`uv + n * falloff * strength`);
±0.5–1 px RGB dispersion; luminance-adaptive tint/saturation; `pow(edge, 6)`
specular + opposite dark rim; optional soft inner shadow; premultiplied alpha;
content mask. Reference math: `iyinchao/liquid-glass-studio` (WGSL, MIT),
`Kyant0/AndroidLiquidGlass` (AGSL, Apache), `heonny/egui-glass` (wgpu, MIT).
No captures or extra passes are implied by the shader itself.

## Why this beats the alternatives

- **vs Flutter (G):** captures go from O(chips) to 0 (tiles) or O(dirty frames)
  (chrome); no per-chip render targets, so no tiler flush storm.
- **vs capture-first (C):** no full-screen read per frame and no pass break for
  chips; only chrome pays capture, and only when dirty.
- **vs native OS material (F):** works per chip and follows the content.
- **vs pre-blurred chips without shader:** adds the Apple lens/rim/dispersion
  look for a few extra taps on the same small texture.

## Implementation shape (fork is smaller than the capture-first plan)

P0 — engine primitive for B:
- vendor `gpui-fast` + `gpui-fast-wgpu` (path patch);
- add `Primitive::GlassImage { bounds, radii, texture/atlas id, uv_rect, tint,
  lens, dispersion, rim, content_mask }` + pipeline/shader; no offscreen, no
  pass cut;
- build the blurred small image in `leaf-widgets` when a thumbnail decodes and
  reference it from the tile model;
- wire an opt-in “Glass chips” setting; fall back to solid tint for failures,
  contain-fit tiles and when the texture is missing.

P1 — chrome with D:
- `Primitive::GlassBackdrop` with a cut marker + shared capture/blur cache keyed
  by scene version; `COPY_SRC`-gated with GLES fallback; Android LOD policy.

P2 — look/measure:
- shader tuning (lens strength, dispersion, rim); quality tiers `tint|blur|
  liquid`; counters (chip px, texture samples, captures/frame, pass breaks, GPU
  timestamps); 120 Hz A/B with 60–100 chips.

Effort: P0 ≈ 1–1.5 days, P1 ≈ 1–2 days, P2 ≈ 1 day. Much of P1 is optional for
the first useful build; P0 alone delivers the Apple-style chips with no capture
path at all.

## What to measure before committing to P1

1. Chip-fill cost at 60/100 chips with the 10-tap shader (desktop + phone).
2. Cost of one scissored capture + pass break on Adreno 710 (the tiler number
   that decides whether per-frame chrome glass is viable).
3. GPU mip/small-image generation cost for a 512 px thumbnail and a video frame.
4. Cache hit behavior while scrolling: how often a chrome region is actually
   dirty; whether LOD during motion is visually acceptable.

## Rejected

- Per-chip captures (Flutter's failure).
- Full-frame capture every frame for chips.
- Refreshing content-owned blur every frame when the image did not change.
- Native whole-window materials as a substitute for per-chip glass (Windows/
  Linux/Android compositor effects cannot follow arbitrary in-window content).
