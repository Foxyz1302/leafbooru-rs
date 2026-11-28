# Per-element frosted glass in gpui-fast 0.1.19

Research date: 2026-11-28. Branch `gpui-kit-rebuild`. Read-only investigation of
`gpui-fast 0.1.19` + `gpui-fast-wgpu 0.1.19` (wgpu 30.0.1) as vendored in
`~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/` (called `R/` below).
App-side paths are in this worktree.

## 0. Which renderer actually runs in this tree

* `Cargo.toml:41-42` pins `gpui-fast 0.1.19`; Android/iOS build on
  `vendor/gpui-mobile`, which constructs `gpui_wgpu::WgpuRenderer`
  (`vendor/gpui-mobile/src/android/window.rs:1322,1406`,
  `vendor/gpui-mobile/src/ios/window.rs:779`). So every target we ship uses the
  **wgpu renderer**, including iOS (wgpu-over-Metal).
* The "fast" frame recorder is the only path: `WgpuRendererCore::record_frame`
  delegates to `crate::fast::frame::record_frame`
  (`R/gpui-fast-wgpu-0.1.19/src/wgpu_renderer.rs:1386-1390`), which always
  returns `Some` (`../src/fast/frame.rs:232-240`). The legacy upstream pass
  code below it is a fallback that never runs on this stack.
* Correction to docs/17: its opacity-layer analysis is about **gpui-ce**, not
  gpui-fast. In gpui-fast `Window::with_element_opacity` only multiplies the
  element opacity into painted colours (`R/gpui-fast-0.1.19/src/window.rs:4700-4716`,
  `:5365-5414`); there is no per-element offscreen target. The only
  render-to-texture-and-composite path in the engine is **scroll-layer tiles**
  (§1.2). docs/17 §5.3 numbers must not be reused for this tree.

## 1. Scene primitives today

### 1.1 `Primitive` variants and what each can sample

`R/gpui-fast-0.1.19/src/scene.rs:507-519` (kind map `:523-535`, bounds
`:537-549`, content mask `:566-578`):

| Variant | Struct | Samples | Notes |
|---|---|---|---|
| `Shadow` | `scene.rs:925-939` | nothing | analytic blurred rounded rect in `vs_shadow/fs_shadow` (`shaders.wgsl:1025-1134`) |
| `Quad` | `scene.rs:886-898` | nothing | `Background` = solid / linear gradient / slash / checkerboard only (`color.rs:745-787`) |
| `Path` | `PaintedPath` `scene.rs:1273-1308` | nothing | winding shader, solid/gradient paint |
| `Underline` | `scene.rs:906-917` | nothing | solid colours |
| `MonochromeSprite` | `scene.rs:1086-1097` | atlas glyph mask | tinted by colour |
| `SubpixelSprite` | `scene.rs:1151-1162` | atlas glyph (LCD) | dual-source blending |
| `PolychromeSprite` | `scene.rs:1170-1188` | **any atlas / dynamic texture / layer tile**, with grayscale, opacity, corner radii | the only general textured primitive; verified in `frame.rs:940-977` |
| `Surface` | `scene.rs:1190-1204` | CVPixelBuffer, macOS/iOS Metal only | wgpu renderer skips it (`frame.rs:978-982`) |
| `NativeView` | `scene.rs:1206-1232` | platform view hole | skipped by wgpu renderer |

No primitive accepts a texture supplied by element code other than through the
dynamic-texture id space (below). A `Quad`'s `Background` cannot carry an image.

### 1.2 Layer / offscreen / group primitives

* `Scene::push_layer/pop_layer` (`scene.rs:142-163`) and `insert_layer`
  (`:165-182`) are **draw-order scopes only** — they assign one `DrawOrder` to
  a group and copy its primitives into the frame's per-kind vectors. No texture.
* Rounded-clip "scopes" (`R/gpui-fast-wgpu-0.1.19/src/fast/rounded_clip.rs`)
  are shader masks: the clip geometry goes into a small RGBA32Float texture
  (`:119-149`) and every fragment shader multiplies coverage
  (`:315-359`). The clipped subtree is drawn in the **parent pass**, not
  offscreen (`frame.rs:694-734`).
* Retained subtrees (`R/gpui-fast-0.1.19/src/fast/retained.rs`) replay their
  recorded `PaintOperation`s into the scene; they do not render to a texture.
* **Scroll-layer tiles are the one real offscreen-subtree mechanism.**
  `SceneLayers`/`LayerFrame` (`R/.../fast/layers/scene.rs:63-137`) hand the
  renderer the content and tile list; the renderer rasterizes each 512-px tile
  into its own texture (`R/gpui-fast-wgpu-0.1.19/src/fast/layers/raster.rs:44-74`,
  `tile_cache.rs:308-337`, format = surface format, usage includes
  `COPY_SRC`) and composites the tiles as `PolychromeSprite`s whose texture id
  is in `LAYER_TILE_TEXTURE_BASE..` (`fast/layers/scene.rs:27-38`,
  `fast/layers/composite.rs:71-90`). Note `fast/layers/mod.rs:38-44`:
  layers are **not compiled on Android** (`COMPILED = linux|macos|windows`),
  so Android has no offscreen content to borrow.

### 1.3 Can an element supply a wgpu texture? Can it come from the current frame?

* Yes to supplying a texture. Two routes, both ending in a
  `PolychromeSprite` with a dynamic id:
  * CPU upload: `Window::create_dynamic_texture` / `update_dynamic_texture` /
    `paint_dynamic_texture` (`R/gpui-fast-0.1.19/src/fast/dynamic_textures.rs:405-475`;
    paint body `:348-380`). BGRA8, atlas id space `0xE000_0000..`
    (`:43-77`).
  * GPU-owned: `gpui_wgpu::WgpuContext::create_dynamic_texture`
    (`R/gpui-fast-wgpu-0.1.19/src/fast/dynamic_textures.rs:1046-1077`)
    allocates a `RENDER_ATTACHMENT | TEXTURE_BINDING` texture in
    `color_texture_format()`, and `WgpuDynamicTexture::render`
    (`:1091-1108`) runs an arbitrary wgpu command closure into its view, then
    `paint` (`:1112-1114`) inserts it in the scene. The context is reachable
    from app code via `gpui_wgpu::wgpu_context()`
    (`src/fast/wgpu_context.rs:31-53`, noted in
    `wgpu_renderer.rs:333`). This is the API docs/23 §1 called missing; it
    exists but is **not re-exported by `gpui-fast`**, so the app must add
    `gpui-fast-wgpu = "0.1.19"` directly.
* **No, it cannot be produced from the current frame.** The surface texture is
  acquired and owned inside `WgpuRenderer::draw`
  (`wgpu_renderer.rs:1141-1176`) and only a `TextureView` is handed to
  `render_frame`/`record_frame`; no texture or renderer handle is exposed, the
  scene is not rendered yet when element paint runs, and the surface is
  configured without `COPY_SRC` (`:469`). Any "backdrop from the frame"
  feature is therefore a renderer change, not an app trick.

## 2. Where a backdrop effect would hook (fast path)

Pass order per frame (`R/gpui-fast-wgpu-0.1.19/src/fast/frame.rs:259-369,582-627`):

1. `raster::rasterize` for every scroll-layer tile the frame composites — one
   render pass per tile, `LoadOp::Clear(layer background)`, depth clear
   (`raster.rs:44-74`, `frame.rs:600-611`).
2. `draw_scene` for the window's scene (`frame.rs:613-625`): **one** render
   pass, color `LoadOp::Clear(TRANSPARENT)` + `StoreOp::Store`, depth
   `Clear(0.0)` + `Discard` (`frame.rs:813-833`).
   * Step 1: `StepKind::Opaque` — every fully opaque quad, front-to-back,
     depth write on (`frame.rs:680-688,857-863`).
   * Then one `DrawStep` per `PrimitiveBatch`, ordered by
     `(DrawOrder, PrimitiveKind)`: quads, shadows, paths, underlines, mono
     sprites, subpixel sprites, polychrome sprites (layer tiles split into
     per-texture runs), surfaces/native views skipped (`frame.rs:736-761,866-983`).
   * Rounded-clip scopes are extra steps in the same pass (`:694-734`).
3. Single submit (`frame.rs:626`); present in `draw` (`wgpu_renderer.rs:1176`).

Swapchain as a mid-frame sample source: **no.** It is the color attachment of
the only pass; WGSL cannot sample a bound attachment. Sampling it would also
require `TEXTURE_BINDING` in the surface usage, which is not requested
(`wgpu_renderer.rs:469`). The available primitives are therefore:

* (i) end the pass, `copy_texture_to_texture` a scissored rect into a
  sampleable texture, then start a second pass with `LoadOp::Load`; or
* (ii) render the scene into an offscreen `scene_color` texture
  (`RENDER_ATTACHMENT | TEXTURE_BINDING`) and add a composite pass.

(i) needs `COPY_SRC` on the surface (caps-checked, one-line config change) and
a texture handle threaded through `record_frame` (today only views are passed:
`wgpu_renderer.rs:1171`; layer tile textures are reachable but their field is
dead-code-gated, `tile_cache.rs:64-72`). (ii) needs no capability but costs a
full-screen target (13.2 MB at 1220×2712) and a full-screen composite.

Which is cheaper on Adreno 710: (i) pays one extra **full-target load** when the
second pass starts (~13.2 MB; docs/17 §5.3 models a pass break at ~26 MB for
load+store) plus per-chip copies (~50 KB each). (ii) pays an extra store +
read + write of the whole target (~26 MB beyond today's single store;
docs/17:410-415 prices the whole-scene offscreen+blit at ~40 MB, 1.5-2.7 ms).
(i) is roughly half the traffic and scissor-bounded; it is the design below.

## 3. Minimal patch design

### 3.1 Scene / element side (gpui-fast core)

```rust
// scene.rs, next to Shadow/Quad
pub struct BackdropBlur {
    pub order: DrawOrder,
    pub bounds: Bounds<ScaledPixels>,          // chip rect, device px
    pub content_mask: ContentMask<ScaledPixels>,
    pub corner_radii: Corners<ScaledPixels>,
    pub blur_sigma: f32,                       // device px
    pub tint: Hsla,
    pub capture: BackdropCapture,              // After(DrawOrder) | EndOfScene
}
pub enum BackdropCapture { After(DrawOrder), EndOfScene }
```

* Add `Primitive::BackdropBlur` (`scene.rs:509`), `PrimitiveKind::BackdropBlur`
  (`:470-481`, placed after `PolychromeSprite`), and arms in `kind/bounds/
  content_mask/push_primitive/insert_primitive-replay`
  (`:523-578,295-324,326-370`). Do **not** add it to `Scene::batches`
  (`:424-448`); store it in a new `Scene::backdrops: Vec<BackdropBlur>`
  cleared in `Scene::clear` (`:77-94`), mirroring how `native_views` are kept
  out of the batch stream (`:67,375-377`).
* Update the other exhaustive matches the compiler will point at:
  `fast/scene.rs:523-534` (set order), `fast/layers/scene.rs:247-271,316-355`
  (drawn bounds + move), `fast/layers/overlay.rs:55-65` (rank),
  `fast/layers/background.rs:120-136` (order), `fast/layers/tiles.rs:300-315`
  (hash), `fast/layers/paint.rs:806-826` (clip), `fast/layers/verify.rs:50-70,210-225`.
* Public paint API: `Window::paint_backdrop_blur(&mut self, bounds, radii,
  sigma, tint, capture)` next to `paint_quad` (`window.rs:5172-5190`), using
  `snap_bounds`/`snapped_content_mask`/`element_opacity` (`:3722,:3770,:4793`).
  Element opacity folds into `tint`.

### 3.2 Renderer side (gpui-fast-wgpu)

1. **Surface usage.** `surface_configuration` (`wgpu_renderer.rs:388-483`)
   requests `RENDER_ATTACHMENT | COPY_SRC` when
   `surface_caps.usages.contains(COPY_SRC)`; otherwise set a
   `backdrop_supported = false` flag and skip the pass (chips fall back to
   their tinted quad — same visual as today).
2. **Thread the texture.** `WgpuRenderer::draw` passes `&frame.texture` into
   `render_frame` (`:1141-1177`); `SceneDraw` gains an optional
   `source_texture: Option<&wgpu::Texture>` (`frame.rs:630-637`). Layer tiles
   pass their own `TileTexture::texture`.
3. **Split the pass.** In `draw_scene`, `collect_steps` already yields the
   ordered `DrawStep` list (`frame.rs:666-762`). Partition it at each
   `BackdropBlur.capture` point (a chip's `order`). Record:
   * pass A: steps before the cut, `LoadOp::Clear` (as today), `StoreOp::Store`;
   * per chip: a persistent ~`(w+2·3σ)×(h+2·3σ)` source texture
     (`COPY_DST | TEXTURE_BINDING`) plus a same-size destination
     (`RENDER_ATTACHMENT | TEXTURE_BINDING`), both in the surface format, and
     `encoder.copy_texture_to_texture(frame_texture, chip_src, origin, extents)`,
     clamped to the target (chips at edges copy less; the shader clamps UVs);
   * blur pass: a small render pass into `chip_dst`, sampling `chip_src`
     (single-pass Gaussian, §3.3);
   * pass B: steps from the cut on, `LoadOp::Load`, `StoreOp::Store`, **no
     depth attachment**; the chips are drawn first in that pass, in order.
   For `EndOfScene` (the app's case) this is exactly one extra pass boundary
   total, no depth store/reload needed, and one copy + one blur pass per chip.
   Multiple mid-scene cuts each cost a full-target load; cap them (e.g. one cut
   per scene, else fall back).
4. **New pipeline + bind groups.**
   * Bind group 0: existing scene globals (`shaders.wgsl:80-101`).
   * Group 1: a small instance buffer of `BackdropInstance { bounds, radii,
     uv_origin, uv_scale, sigma, tint, content_mask, opacity }`, written once
     per frame through a `BindGroupCache::storage`-style binding
     (`fast/bind_groups.rs`), or a plain `queue.write_buffer` since the count
     is tens.
   * Group 2 (blur pass): `chip_src` texture + sampler (reuse `atlas_sampler`,
     `wgpu_renderer.rs:1203-1208`) and a uniform `{sigma, direction?}`.
   * Group 3: reuse the rounded-clip layout slot to keep the pipeline layout
     compatible with `fast/rounded_clip.rs:212-218`? Not needed: use
     `bind_group_layouts: [globals, backdrop, texture]` (the helper
     `pipeline_layouts` only appends group 3 for the masked pipelines).
   * Pipelines: `backdrop_blur` (blur pass, `TriangleStrip`, one instance per
     chip or one full-screen quad per chip via viewport), and `backdrop_chip`
     (draw pass, blend = PREMULTIPLIED/ALPHA per
     `pipelines.premultiplied_alpha`, `depth_stencil: None` so it can live in
     the depthless pass B, `multisample` default = 1 sample,
     `wgpu_renderer.rs:840`).
5. **WGSL** (~80-100 lines, appended to `shaders.wgsl`):
   * Blur fragment: convert to premultiplied (`rgb *= a`) before averaging and
     back after, because the frame clear is transparent (`wgpu_renderer.rs:1171`;
     `frame.rs:819`) even where the app paints an opaque root quad; otherwise
     chip edges get dark halos. Gaussian weights for a 5×5 or 7×7 kernel
     computed from `sigma` at draw time (loop bounds constant).
   * Chip fragment: clip to `content_mask` and rounded-rect SDF exactly as
     `fs_quad`/`fs_poly_sprite` do (`shaders.wgsl:359-393,1448-1460`), sample
     the blurred texture, `mix`/tint, then `blend_color(...)` so the
     premultiplied alpha mode is honoured (`shaders.wgsl:388-393`).

### 3.3 Single-pass vs separable blur

A chip is ≤ 300×40 px (~12 k fragments). A **single-pass downsampled 9-tap**
(or 5×5) Gaussian is enough and simpler than two ping-pong passes:

* copy at full res (only 48 KB), blur pass at the chip's size with a 2×-larger
  sample spacing (the copy is only used blurred, so undersampling the blurred
  result is fine — this is a low-pass filter, not a resample of detail);
* a 5×5 kernel with spacing σ/2 costs 25 samples/fragment, ~0.3 M samples per
  screenful of ~72 chips (see §5) — under 0.05 ms.
Only if σ ≥ ~24 px should the pass first render a half-res copy and blur from
that; the chip sizes here never need it.

### 3.4 Interaction with clipping, rounding, occlusion, retained state

* **Clipping/rounding**: identical to quads — `clip_to_mask` in the vertex
  shader against `content_mask`, `quad_sdf` for the rounded edge. The copy rect
  must be the clipped, snapped bounds.
* **Occlusion**: the chip is composited after every primitive drawn before its
  cut, so anything painted *after* it is not occluded by it — the semantics are
  "blur of everything already painted". That is correct for the app's chips
  (they are the last thing in a tile) but wrong for a panel that later content
  must cover. Document it; do not pretend it is a full backdrop filter.
* **Retained subtrees**: replay re-inserts primitives (`scene.rs:326-370`), so a
  replayed chip still reaches `Scene::backdrops`. Cached content is the
  problem: scroll-layer tiles and hover-freeze reuse rasterized pixels, so a
  chip inside a tile would bake one frame's blur. Two acceptable policies:
  (a) forbid `BackdropBlur` inside layer content — `fast/layers/overlay.rs`
  lifts it out or drops it to a solid quad; (b) allow it and accept that a
  tile's backdrop is the tile's own content, which is correct only when the
  blur region does not straddle a tile edge (512-px tiles, 4 px margin chips:
  ~30% of chips near an edge). Policy (a) is the honest v1.
* **Layer tiles**: on desktop (layers compiled), a `BackdropBlur` inside a
  scroll layer must be disabled or lifted; on Android layers are off
  (`fast/layers/mod.rs:38-44`), so the frame-level path applies to every chip.

## 4. Constraints: MSAA, depth, format, alpha

* **MSAA**: none anywhere. Every pipeline uses
  `MultisampleState::default()` = 1 sample (`wgpu_renderer.rs:840`), all
  textures `sample_count: 1` (`:708,:1601`; `tile_cache.rs:316`). No resolve
  targets, no constraint on the new pass.
* **Depth**: `Depth32Float` (`wgpu_renderer.rs:72`), compare `Greater`, depth
  shared per size (`fast/globals.rs:104-160`). Pass A is depth-tested as
  today. Pass B has **no depth attachment** (the pipeline needs
  `depth_stencil: None`, otherwise wgpu validation rejects the pass); this is
  safe because nothing in pass B writes depth and chips are topmost. If a
  mid-scene cut is ever supported, the depth target must become
  `Store`/`Load` for that split (±13.2 MB, another reason to keep one cut).
* **Format**: surface is `Bgra8Unorm` (preferred) or `Rgba8Unorm`
  (`wgpu_renderer.rs:399-407`), linear UNORM, **not sRGB**, and the shaders
  write display-encoded values directly (`shaders.wgsl:260-280,388-393`).
  Copies must use the same format as the target (`tile_cache.rs:308-337` does
  this for tiles). Blur in that encoded space matches Flutter's default
  behaviour; do not insert linearisation unless you also change the rest.
* **Alpha**: surface alpha mode is `Opaque` normally, `PreMultiplied` when
  transparent (`wgpu_renderer.rs:437-450`); `premultiplied_alpha` drives the
  blend state (`:777-783`) and `blend_color` (`shaders.wgsl:388-393`). The
  frame clear is transparent, so blur must be premultiplied (§3.2.5).
* **Surface usage**: `COPY_SRC` is a surface capability, not a guarantee
  (`wgpu-types-30.0.1/src/surface.rs:506-533`: only `RENDER_ATTACHMENT` is
  guaranteed). Gate on `surface_caps.usages`.

## 5. Alternate hooks inside GPUI (no renderer change)

### (a) Pre-blurred image copies per thumbnail — **feasible, cheap**

Public API: the app owns `Arc<RenderImage>` for each tile
(`crates/leaf-widgets/src/waterfall.rs:277-330`) and can build a second one
from blurred pixels (`RenderImage::new(Frame)`,
`R/gpui-fast-0.1.19/src/assets.rs:59-69`), then paint it with
`ImageSource::Render` (`elements/img.rs:38-45`) or
`Window::paint_image(bounds, image_bounds, radii, data, 0, false)`
(`window.rs:5601-5695`). Painting the blurred surrogate with the **same
`image_bounds` as the real image and `bounds` = chip rect** makes
`paint_image` crop exactly the chip region (`:5631-5680`), so it lines up with
the image under Cover/Contain without extra math; rounded corners come from the
sprite's `corner_radii`. Then draw the tint/quad/text as today.
Correctness: static previews scroll perfectly (sprite carries tile bounds, and
the blurred image participates in layer tiles like any image); videos (detail
view) would show a stale blur — chips are not drawn over video, so fine.
Costs: one downsample+blur per decoded thumbnail off the frame thread (e.g.
area-downsample to 32×32 with the `image` crate, already used at
`core/src/state.rs:389-405`), ~4-16 KB per tile of extra atlas/texture
memory, and ~0.2 Mpx extra sampling per screenful. This is the **cheapest**
option and the only one that works unchanged inside scroll-layer tiles.

### (b) Cached screenshot of the scroll band updated on scroll settle — **not possible**

There is no window screenshot/readback API in gpui-fast
(`Window` has `drop_image` only, `window.rs:5723`). OS-level capture
(`platform/scap_screen_capture.rs`) exists on desktop but not Android, has
capture latency and permission semantics, and would need CPU→GPU re-upload.
Discard.

### (c) Custom `Element` painting an offscreen render of a subtree — **not possible without renderer work**

`Element::paint`/`canvas` (`elements/canvas.rs:11-24`, `element.rs:53-120`)
can only append primitives to the current scene. `WgpuDynamicTexture` renders
*your* wgpu commands, not GPUI primitives, and there is no way to obtain the
window's `Scene` or renderer from a `Window`. Any "render subtree to texture"
API is itself the renderer patch in §3 (with a scene-recording entry point
added). Discard as a shortcut.

## 6. Performance

Reference sizes: 1220×2712 BGRA = 13.2 MB (docs/17:406-415). Chip ≈ 150×18
px; a 2-column screenful has ~10-12 tiles × ~5-6 chips ≈ **60-72 chips**,
~0.2 Mpx total.

| Approach | Extra traffic / frame | Est. on Adreno 710 | Works in layer tiles | Needs COPY_SRC |
|---|---|---|---|---|
| Solid tinted chips (today) | 0 | 0 | yes | no |
| Pre-blurred image (a) | ~0.2 Mpx sampled + 4-16 KB textures | ~0.05-0.1 ms | yes | no |
| Scissored split + blur (§3) | one full-target load (13.2 MB) + 72×(48 KB copy×2 + 25 taps) ≈ 20 MB | ~0.6-1.4 ms | no (v1) | yes |
| Full offscreen + composite | +store 13.2 + read 13.2 + write 13.2 ≈ 40 MB | ~1.5-2.7 ms (docs/17:410-415 model) | no | no |

The 120 Hz budget is 8.33 ms. docs/18 records **7.1 ms GPU / 120 fps** on the
GPUI-CE path after the root-background fold (docs/18:44-56), i.e. ~1.2 ms of
headroom; docs/23:159 says the rebuilt tree's device counters are still
pending. A scissored backdrop is **borderline** at 120 Hz on this phone
(+8-17%), and the full-offscreen variant likely breaks it. The pass break's
cost is uncertain on a tiler (drivers may load more than the scissor), which is
the first thing to measure.

Experiment plan (counters to add):

1. `backdrop_mode = off | image | split | offscreen`, `backdrop_chips`,
   `backdrop_texels`, `backdrop_copy_bytes`, `backdrop_pass_breaks`.
2. GPU timestamps around the copy, the blur pass and pass B, reported as
   `backdrop_gpu=..ms` (reuse the old `gpu=` ring if it survived; otherwise
   `TIMESTAMP_QUERY` around `draw_scene`).
3. A/B on the phone, 30 s fling at 120 Hz: fps, `gpu=`, `present=`,
   `shaded/overdraw=`. Gate: chip blur must stay ≤0.5 ms and fps ≥120; if
   `split` exceeds, ship `image` (or `off`) and keep the primitive behind a
   feature flag for desktop.
4. Microbench: 1 chip vs 72 chips, σ=4/8/16; 1 cut vs 4 cuts; copy-only vs
   copy+blur (isolates the pass-break cost).

## 7. iOS/Metal and Android/Vulkan notes

The same WGSL/Rust patch compiles for every wgpu backend; only the capability
gate is `cfg`-free because it is runtime (`surface_caps.usages`).

* **Metal (iOS via wgpu, and macOS if wgpu is used):** reading the drawable is
  a blit, not framebuffer fetch. wgpu sets `CAMetalLayer.framebufferOnly =
  (usage == COLOR_TARGET)` (`wgpu-hal-30.0.1/src/metal/surface.rs:260,278`), so
  requesting `COPY_SRC` makes the drawable blit-readable; Metal reports
  `COPY_SRC` in surface caps (`metal/adapter.rs:474-479`). `MTLStoreAction` is
  chosen per attachment from `StoreOp` (`metal/conv.rs:312-330`), which wgpu
  already maps from the pass descriptor. No cfg needed.
* **Vulkan/Android:** swapchain images are created with
  `image_usage(config.usage)` (`vulkan/swapchain/native.rs:222`) and the caps
  map `VK_IMAGE_USAGE_TRANSFER_SRC` to `COPY_SRC`
  (`vulkan/swapchain/native.rs:173`, `vulkan/conv.rs:358-361`). Subpass input
  attachments are not an option: the backdrop is sampled after the content,
  not within the same subpass, and wgpu/WGSL does not expose input
  attachments. The texture-to-texture copy is the portable mechanism.
  Watch for `VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL` vs
  `SHADER_READ_ONLY_OPTIMAL` barriers — wgpu handles them, but the copy must
  stay outside the render pass.
* **GL ES fallback:** the GL surface reports only `COLOR_TARGET`
  (`gles/adapter.rs:1379`), so `COPY_SRC` is unavailable; the design must fall
  back to the tint (and/or the pre-blurred image path). This is also the
  WebGL transport in `gpui-fast-wgpu`, where the instance texture path is
  separate; keep the feature off there.
* **Desktop macOS** (if it uses the non-wgpu Metal renderer in
  `gpui-fast`'s private platform crates) would need the same pass changes
  ported to its `frame`/`pipelines`; the registry does not contain that crate,
  so count an extra day and a separate review if desktop macOS must have it.

## 8. Bottom line

* **Effort for (a) renderer primitive:** ~450-550 LOC across
  `scene.rs`/`window.rs` (~150), `wgpu_renderer.rs`/`fast/frame.rs`/shader
  (~300), plus caps/fallback and pixel tests. 2-3 focused days for someone who
  knows this renderer; 4-6 including iOS/Android validation and a
  `[patch]`ed `gpui-fast-wgpu` (it is a crates.io dependency, so a vendored
  fork or upstream PR is part of the cost). Risk: **medium-high** — surface
  `COPY_SRC`, tile pass breaks, alpha halos, chips in scroll-layer tiles, and
  an unknown 120 Hz cost on a GPU with ~1 ms of headroom.
* **Effort for (b) pre-blurred images:** ~50-80 LOC in
  `crates/leaf-widgets/src/waterfall/overlay.rs` + one downsample+blur per
  decoded thumbnail. No renderer fork, works on Android and inside layer
  tiles, ships behind a setting (`useFrostedTags`, mirroring Flutter). Cost
  ~0.1 ms, memory ~4-16 KB/tile.
* **Effort for (c) solid translucent chips:** zero; already implemented.

**Recommendation:** ship **(b) pre-blurred low-res image behind the chip** as
the default "frosted tags" mode, with the existing solid tint as the fallback
for `Contain` tiles, videos, and any platform where the blur surrogate is
missing. Keep **(a)** as an upstream-style feature flag only if frosted glass
is wanted for content that is *not* a thumbnail (sheets, toolbars, floating
panels over the grid on mobile); in that case implement the scissored split
(`EndOfScene` only), gate it on `COPY_SRC`, disable it inside scroll-layer
tiles, and keep it off by default until the phone counters show ≤0.5 ms.
Avoid **(d)** native OS material: it only helps iOS/macOS, is unavailable on
Android, cannot follow arbitrary in-window content, and is a different visual
language from Flutter's.
