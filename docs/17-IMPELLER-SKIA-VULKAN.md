# Impeller / Skia Graphite on Android Vulkan — what they do per frame, and an audit checklist for `gpui_ce_wgpu`

Date: 2026-11-27. Read-only research. No project code changed, no app launched, no device interaction.
Device under study: Xiaomi 2312DRA50G, Android 16 / SDK 36, 120 Hz, Adreno 710. Shell: GPUI CE 0.3.0
(`gpui_ce_mobile` + `gpui_ce_wgpu`) on wgpu 29.0.4 (Vulkan), host-driven `SurfaceView` Activity.
Predecessors: `docs/14-ANDROID-FPS-RESEARCH.md`, `docs/15-ANDROID-FPS-ROUND2.md`,
`docs/16-ADRENO-PRESENT-RESEARCH.md`.

Premise from the ask: the same UI (2-column waterfall of image tiles + text chips) runs at 120 fps,
full resolution, in the user's Flutter app on this phone; our renderer sits near 26 ms inside
`vkQueuePresentKHR` at ~14 % CPU. The hypothesis to test is that **our renderer does avoidable GPU work
and render-scaling would only hide it**.

> **Tree state.** The working tree changed while this document was being written. The audited
> baseline is the tree as it stood at the start of the session. During the session the tree gained
> uncommitted renderer instrumentation: `frame_stats.rs` (pass/draw/atlas-upload counters),
> `render_flags.rs` (`skip_scene` clear-only frame and a batched-upload A/B switch), batched atlas
> uploads in `wgpu_atlas.rs` (Android default), and the corresponding Android phase-log fields. Those
> changes are not part of the baseline; §5/§7 line references point at the pre-change files, and
> **R2b and most of §8 are already partially implemented**. R1 (the opacity layers) is unaffected.
> Re-check `git diff` before acting on R2b or §8.

This document answers that by reading the actual renderers, then auditing our own tree. It does not
attribute the 26 ms on-device; it gives the counters and A/Bs that will.

---

## 0. Executive summary

Three findings, in order of expected impact.

1. **`gpui-ce` turns every non-1.0 element opacity into a viewport-sized offscreen layer.** The
   boundary bounds are hard-coded to the whole viewport (`gpui-ce-0.3.0/src/window.rs:5355-5384`,
   `style.rs:1002`). The renderer then gives *every* isolated group a full-size target, a full-screen
   clear, a full-screen composite, and — because any isolated group sets `uses_offscreen_target` —
   it also redirects the entire scene into a second full-size target and blits it into the swapchain
   (`vendor/gpui_ce_wgpu/src/wgpu_renderer/frame.rs:108-136,376-379,491-540`;
   `filters.rs:140-183,229-247`; `resources.rs:275-314`). With `N` opacity groups a frame costs
   **`3N + 2` render passes**, `N + 2` full-screen clears, `N` full-screen composites and one
   full-screen blit. The app has two continuous sources of these: the 3-dot spinner (each dot has
   `.opacity(...)`, `gpui/src/lib.rs:143-174`, used for the "load more" footer at
   `gpui/src/lib.rs:4433-4435`) and the 150 ms per-thumbnail fade-in (`gpui/src/lib.rs:4305`).
   The footer spinner is created whenever `more_loading` is true, which is exactly when a fling pages.
   A conservative bandwidth model puts a single visible spinner at ~10-16 ms/frame and each concurrent
   fade-in at ~2-3 ms/frame. This is the first thing to A/B and the first thing to fix.
2. **`gpui_ce_wgpu` uploads one `queue.write_texture` per atlas tile, and wgpu 29 allocates a fresh
   staging buffer for every call.** A partial first write to a fresh atlas texture also makes wgpu
   clear the whole texture first (`wgpu-core-29.0.4/src/device/queue.rs:880,891,951`;
   `init_tracker/texture.rs:18-28`; `resource.rs:1093-1140`). Impeller appends new glyphs through a
   pooled host buffer + blit pass, and Skia Graphite reuses one 64 KB mapped upload buffer per flush.
   Our `wgpu_atlas.rs` additionally copies every decoded image (`bytes.to_vec()`) before wgpu copies it
   again (`vendor/gpui_ce_wgpu/src/wgpu_atlas.rs:308-350`). This is the "fling frames" cost and it is
   fully avoidable with batching.
3. **The base frame does redundant full-screen work.** The swapchain is cleared to transparent
   (`target.rs:289-299`) and then the root view paints a full-screen opaque background quad
   (`gpui/src/lib.rs:3938-3948`) with alpha blending, because there is no opaque fast path or
   clear-folding (`pipelines.rs:630-656`; `frame.rs:409-415`). Impeller promotes opaque contents to
   `BlendMode::kSrc` and can fold a full-target solid colour into the attachment clear
   (`canvas.cc:2428-2477`); Graphite tracks pass bounds and uses `LoadOp`/clear per pass. This is the
   smallest of the three but it is free to remove.

Impeller does **more** per-frame pixel work than us in one respect — by default its Android root pass
is 4× MSAA with a depth/stencil attachment and a resolve (`swapchain_transients_vk.cc:35-52`,
`surface_vk.cc:48-75`) — and Flutter still reaches 120 fps on the same class of UI. Even if that
build disables MSAA (not verified), the structural point stands and rules out "3.3 MP is
intrinsically 26 ms": Impeller uses one pass, one clear, no viewport-sized opacity layers, and
batched uploads.

---

## 1. Method and sources

- Flutter engine (`flutter/flutter`, `master`) was read directly from
  `raw.githubusercontent.com/flutter/flutter/master/engine/src/flutter/...`; every claim below cites
  the file and line range.
- Skia (`google/skia`, `main`) was read the same way for Graphite.
- Our tree: the vendored `vendor/gpui_ce_wgpu` (identical to `gpui_ce_wgpu-0.3.0` in
  `~/.cargo/registry` under the hash directory) and `gpui-ce-0.3.0` from the registry.
- `wgpu-core-29.0.4` from the registry for the upload path.
- No WebSearch was available in this session; `WebFetch`/`curl` of primary files was used instead.
  Public reports (Kopuz, Filament, wgpu issues) are secondary and labelled as such.

Registry paths below are abbreviated as `~/.cargo/registry/.../gpui-ce-0.3.0/...`; the actual
directory is `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/gpui-ce-0.3.0/`.

---

## 2. Verified / unverified

| Claim | Status |
|---|---|
| Impeller's Android KHR swapchain uses `FIFO`, `minImageCount = surface.min + 1` (3 here), `preTransform = IDENTITY`, `imageUsage = ColorAttachment | InputAttachment`, `clipped = true`, exclusive sharing | **verified** — `.../impeller/renderer/backend/vulkan/swapchain/khr/khr_swapchain_impl_vk.cc:169-203` |
| Impeller keeps 2 frames in flight with a per-frame acquire fence and per-image present semaphore | **verified** — same file `:22-68, 352-427, 436-536` |
| Impeller's Android root pass is 4× MSAA + depth/stencil, resolved into the swapchain, when `enable_msaa` (the default) is true | **verified in code** — `SwapchainVK::Create` default `enable_msaa = true` (`swapchain_vk.h`), `AndroidSurfaceVKImpeller::SetNativeWindow` omits it, `swapchain_transients_vk.cc:35-52`, `surface_vk.cc:48-75`; **not observed on this phone's Flutter build** |
| Impeller renders the whole UI in one render pass unless a save layer / backdrop / advanced blend forces a readback | **verified** — `display_list/canvas.cc:1723-1770, 2690-2760`; `renderer/backend/vulkan/render_pass_vk.cc:241, 502-590, 709` |
| Impeller's glyph atlas is a persistent 4096-wide texture, appended with per-glyph blit copies, not recreated per frame | **verified** — `typographer/backends/skia/typographer_context_skia.cc:208-225, 310-470, 548-740` |
| Impeller stages atlas data through a host buffer because it benchmarks faster on Android | **verified** — comment at `typographer_context_skia.cc:365-371` |
| Impeller promotes opaque contents to `BlendMode::kSrc` and can fold a full-target solid colour into the clear | **verified** — `display_list/canvas.cc:2437-2477` |
| Impeller's `Texture::SetContents` uploads once via a staging buffer and a separate command-buffer submit | **verified** — `renderer/backend/vulkan/texture_vk.cc:62-135` |
| Flutter's SurfaceControl/AHB swapchain is **off by default**; `enable_surface_control` defaults false and requires a command-line switch | **verified** — `common/settings.h:240`, `shell/common/switches.cc:520-528`, `shell/platform/android/platform_view_android.cc:54-68` |
| Flutter on Android uses Impeller Vulkan by default (with GLES fallback) | **verified in engine code** (`AndroidRenderingAPI::kImpellerVulkan`, `android_context_vk_impeller.cc`); not re-verified against the installed Flutter app |
| Skia Graphite sorts all draws by pipeline/uniform/texture key and emits one DrawPass per flush with minimal state changes and instanced draws | **verified** — `src/gpu/graphite/draw/DrawList.cpp:112-345` |
| Graphite reuses one 64 KB write-mapped upload buffer per flush; larger uploads get a dedicated buffer | **verified** — `src/gpu/graphite/buffer/UploadBufferManager.cpp:15, 40-115` |
| Graphite can size the MSAA render area to the draw bounds and resolve with an offset | **verified** — `src/gpu/graphite/task/RenderPassTask.cpp:30-52` |
| wgpu 29 `Queue::write_texture` allocates one staging buffer per call (`hal::BufferDescriptor`, mapped) | **verified** — `wgpu-core-29.0.4/src/device/queue.rs:880,891`; `resource.rs:1093-1140` |
| A partial `write_texture` into an uninitialized texture triggers a full-texture `clear_texture` first | **verified** — `queue.rs:820-845`; `init_tracker/texture.rs:18-28` |
| `gpui_ce_wgpu` calls `write_texture` once per pending atlas tile | **verified in the audited baseline** — `vendor/gpui_ce_wgpu/src/wgpu_atlas.rs:308-350`; the uncommitted working tree now batches this by default |
| The image atlas is never re-uploaded or recreated per frame | **verified** — `wgpu_atlas.rs:122-140, 319-350` (cache hit path); only new keys upload |
| `gpui-ce` uses the whole viewport as the bounds of an element-opacity filter boundary | **verified** — `~/.cargo/registry/.../gpui-ce-0.3.0/src/window.rs:5355-5384` |
| The app's spinner dots and thumbnail fade-in use element opacity | **verified** — `gpui/src/lib.rs:143-174, 4305` |
| The app never drops atlas tiles when it evicts a thumbnail; it only calls `remove_asset` | **verified** — `gpui/src/lib.rs:2983-2990`; `gpui-ce-0.3.0/src/app.rs:3746-3749, 3808-3818` |
| The app's root paints a full-screen opaque background over a transparent clear | **verified** — `gpui/src/lib.rs:3938-3948`; `target.rs:289-299` |
| The measured 26 ms is caused by the opacity layers / uploads | **unverified** — this is the hypothesis; §8 gives the counters and A/Bs |
| Adreno effective memory bandwidth is 15-30 GB/s (used only for order-of-magnitude estimates) | **unverified** — no device measurement; GPU sysfs is root-only (docs/16) |
| Adreno charges kernel-memory allocation per buffer→image copy, 20-50 ms per fling screenful | **unverified** — one AI-authored public PR (Kopuz #874); no device log |
| Impeller's shipping build on this phone actually has MSAA enabled | **unverified on device** — code default is true; a Flutter embedder could override |
| The Flutter leafbooru app has per-tile fade-in/opacity animations like ours | **unknown** — if it does, it pays a save layer too, but tight to the layer bounds |

---

## 3. Impeller: what happens per frame on Android Vulkan

Flutter's own docs state Impeller has been the default renderer on Android API 29+ since 3.27 and
falls back to OpenGL only where Vulkan is unavailable (<https://docs.flutter.dev/perf/impeller>).
This phone is API 36 with a Vulkan driver, so the Vulkan path below is the relevant one.

### 3.1 Pass structure

Impeller has no fixed "N passes per frame". It builds a tree of entity passes while recording the
display list, then renders the root pass. For a UI made of quads, rounded rects, images and text with
no `saveLayer`/filter/backdrop, that is:

- **one root `RenderPass`** targeting the swapchain,
- with a **4× MSAA colour attachment**, a **depth/stencil attachment**, and a **resolve** into the
  swapchain image when MSAA is on (`surface_vk.cc:48-75`; `swapchain_transients_vk.cc:35-52`),
- one `vkCmdBeginRenderPass` / `vkCmdEndRenderPass` for the whole pass
  (`renderer/backend/vulkan/render_pass_vk.cc:241`; each entity's `Draw()` binds its pipeline and
  issues the draw inline at `:502-590`, and `OnEncodeCommands` only ends the pass at `:709`),
- one queue submit and one present (`khr_swapchain_impl_vk.cc:436-536`).

Extra passes appear only for:
- a `saveLayer` whose opacity/filter cannot be distributed (one offscreen target + one composite),
- a backdrop filter or an advanced blend that needs to read the destination,
- a readback of an onscreen texture (not supported on Android; Impeller redirects the root to an
  offscreen texture + blit only in that case, `canvas.cc:1735-1752, 2690-2760`).

On frames that add glyphs there is also a **blit pass** into the glyph atlas, but it is a separate
small command buffer/upload, not a scene pass (`typographer_context_skia.cc:310-470`).

Clips are not passes: Impeller uses a stencil buffer with clip depth
(`canvas.cc:1723-1748`; `entity_pass_target` / `ClipStack`). A rounded-rect clip is stencil or
scissor, not an offscreen target.

A useful consequence: **Flutter's "one screen = one pass" is the norm**, and it is achieved while
doing *more* fragment work than us (4× MSAA + depth/stencil). If a Flutter UI with the same tiles is
fast, pixel count and blending are not the problem.

### 3.2 Batching and draw emission

Impeller does **not** globally sort draws. `Canvas::AddRenderEntityToCurrentPass` calls
`entity.Render(renderer, pass)` for each entity in paint order (`canvas.cc:2520-2527`). Each content
type records its own draw(s):

- `TextureContents` (an image) records one 4-vertex triangle strip per image
  (`entity/contents/texture_contents.cc:115-235`).
- `TextContents` walks every glyph of a text frame, builds vertex data, and records one draw for the
  frame (`entity/contents/text_contents.cc`, `Render`).
- `AtlasContents` (`drawAtlas`) records one draw for many images from the same atlas
  (`entity/contents/atlas_contents.cc:158-240`).
- `DrawImageRectAtlasGeometry` builds 6 vertices per image.

So Impeller's draw-call count is comparable to ours for a grid of separate images (about one per
image) and better only where the app uses `drawAtlas`. A Flutter grid with per-tile background
rects, images and text can easily be 50-100 draws; Impeller does not merge them. **Draw-call count is
therefore not what separates us from Flutter.** The important difference is that all of these draws
share **one open render pass**, so there is no pass break between an image and its chip text, and no
per-element offscreen target.

### 3.3 Atlases and uploads

**Glyph atlas.** A persistent texture, 4096 px wide, starting at 1024 px high and doubling
(`typographer_context_skia.cc:208-225`). When new glyphs fit, they are rasterised into a *host
buffer* and blitted as small dirty rectangles into the existing texture, then one
`ConvertTextureToShaderRead` finishes the batch (`:310-470, 548-626`). When it no longer fits, a
larger atlas is allocated, the old one is blitted into the top-left, and the missing glyphs are bulk
uploaded (`:626-740`). The atlas is **never rebuilt from scratch per frame**.

The code comment at `:365-371` is worth quoting because it is the Adreno-specific part:

> "Writing to a malloc'd buffer and then copying to the staging buffers benchmarks as substantially
> faster on a number of Android devices."

That is the same class of problem we have, solved by staging once per frame instead of once per
upload.

**Images.** Decoded images become a `Texture` and are uploaded once with `Texture::SetContents`
(`texture_vk.cc:62-135`): allocate a staging buffer, copy, record `copyBufferToImage`, transition to
`ShaderReadOnlyOptimal`, submit a **separate command buffer**. This is not batched, but it happens
once per image, not per frame. (An app that decodes images into the engine's image cache pays this
once per image; a grid that reuses a decoded image does not pay it again.)

**Uniforms/vertices.** Per-draw data goes through a per-frame transient data host buffer
(`renderer.GetTransientsDataBuffer()`), written into mapped memory; no per-draw buffer allocation.

### 3.4 Android swapchain and present

`KHRSwapchainImplVK` (`khr_swapchain_impl_vk.cc:126-281`):

| Field | Impeller value |
|---|---|
| format | preferred default (B8G8R8A8 / R8G8B8A8, sRGB nonlinear colour space) |
| present mode | `VK_PRESENT_MODE_FIFO_KHR` |
| image count | `clamp(minImageCount + 1, minImageCount, maxImageCount)` → 3 here |
| preTransform | `IDENTITY` |
| composite alpha | `Inherit`, then `PreMultiplied`, `PostMultiplied`, `Opaque` (`:98-114`) |
| image usage | `COLOR_ATTACHMENT | INPUT_ATTACHMENT` |
| clipped | true |
| frames in flight | 2 (`kMaxFramesInFlight = 2`, `:22`) |
| acquire | `vkAcquireNextImageKHR` with a per-frame fence + render-ready semaphore, host waits on the fence of the frame slot (`:48-68, 352-427`) |
| present | transition to `PRESENT_SRC_KHR`, submit with the render-ready semaphore, `vkQueuePresentKHR` waiting on a per-image present semaphore (`:436-536`) |

The AHB/SurfaceControl swapchain exists for API 34+ but is behind an off-by-default embedder flag
(§2). On a stock Flutter app this phone uses the KHR path above, so `vkQueuePresentKHR` and the
Android producer throttle are still in play.

Impeller does not disable producer throttling (the API 37 symbol is absent on this device anyway).
It avoids the stall by having little outstanding GPU work: with FIFO and 2 frames in flight, the
previous frame's fence is normally already signalled when it presents. Our 26 ms is therefore a
statement about *our* outstanding GPU work, not about Impeller having found a magic present call.

### 3.5 What Impeller does **not** do

- It does not render a normal UI into an offscreen texture and blit it.
- It does not allocate a target per element opacity unless the app asks for a save layer, and then
  the target is bounded to the layer.
- It does not clear a full-size target once per opacity group.
- It does not issue a per-tile upload command at draw time; glyph diffs are batched into a blit pass.

---

## 4. Skia Graphite: the same problem solved by sorting and batching

Graphite is not Flutter's Android renderer (Impeller is), but it is the best reference for how a
modern Skia backend handles many images/text per frame.

### 4.1 Recording: a DrawList of everything

`Device::draw*` records a `Draw` into a `DrawList`. Each draw carries a sort key derived from
render step, paint parameters, uniform data and texture bindings
(`src/gpu/graphite/draw/DrawList.cpp:112-145`). Nothing is submitted yet.

### 4.2 Snapping: global sort, minimal state changes

On flush, `DrawList::snapDrawPass` sorts all keys (`DrawList.cpp:200-230`) and walks them in order
(`:230-345`):

- a pipeline is bound only when the pipeline index changes,
- uniforms and textures are bound only when their cache index changes,
- a scissor is set only when the render step asks for a new one,
- `DrawWriter` accumulates consecutive draws with the same state and flushes them as **instanced
  draws**.

The result is a `DrawPass`: "analogous to a subpass, storing the drawing operations in the order they
are stored in the eventual command buffer" (`DrawPass.h`). It also records the union of draw bounds
(`fPassBounds`), so the pass can be scissored and the MSAA area can be sized to the draws rather than
the whole target (`RenderPassTask.cpp:30-52`).

This is the structural opposite of our paint-order-preserving batch iterator
(`gpui-ce-0.3.0/src/scene.rs:830-1045`): we group runs by kind/order and switch
pipeline/bind group per run, but never merge across types and never sort by state.

### 4.3 Uploads

`UploadBufferManager` (`UploadBufferManager.cpp:15, 40-115`):

- a 64 KB mapped `kXferCpuToGpu` buffer is reused for every upload in a flush,
- sub-allocations are aligned and handed to `UploadTask`,
- only requests larger than 64 KB get a dedicated host-visible buffer,
- `UploadTask::addCommand` records one `copyBufferToTexture` per upload into the flush's command
  buffer.

So even Graphite's "many small copies" have **one buffer allocation per flush**, not one per upload.

### 4.4 Text

`TextAtlasManager` uses 1024-2048 px atlases divided into 256/512 px plots; glyphs are written into
plots and uploaded by `recordUploads` as dirty regions (`src/gpu/graphite/text/TextAtlasManager.cpp`).
This is the same idea as Impeller's glyph atlas.

---

## 5. `gpui_ce_wgpu`: what happens per frame today

### 5.1 Frame entry, uploads, submission

- `WgpuRenderer::draw` (`vendor/gpui_ce_wgpu/src/wgpu_renderer/platform.rs:171-226`):
  `get_current_texture()` → create a `TextureView` for the swapchain image → `render_to_view` →
  `queue.submit` → `frame.present()`.
- `PreparedTargets::prepare` (`frame.rs:73-138`) calls `begin_frame`, which calls
  `atlas.before_frame()` (`frame.rs:140-176`); that drains the pending uploads
  (`wgpu_atlas.rs:83-86, 319-350`). Each pending tile is one `queue.write_texture`.
- Instance data is written into a mapped per-frame staging region (`buffers.rs:610-660`), then
  submitted in the same command buffer. This part is healthy: one allocation, one mapped write per
  frame, zero-copy into a storage buffer.

### 5.2 One main render pass — in the simple case

`FrameEncoder::encode_commands` (`frame.rs:408-555`) opens one pass:

```text
main_pass  LoadOp::Clear(clear_color)        frame.rs:409-415
  batch... (set_pipeline + set_bind_group + draw per batch)   drawing.rs:165-175
```

Draw batches come from `ScenePlan`'s `BatchIterator` (`gpui-ce-0.3.0/src/scene.rs:830-1045`). They
are runs of the same primitive kind and draw order, split additionally by atlas texture id
(`:1000-1045`). For the grid this is roughly one background-quad batch, one tile-quad/border batch,
one batch per image atlas texture (~3-5 for 20 Sankaku previews, which are small enough to share
1024² atlases), and one or two text batches. That is fine.

**The problem is what "in the simple case" excludes.** Every one of these interrupts the pass and
forces an offscreen detour:

- a `FilterBoundary` with a matching end (`ScenePlan` marks it `Isolated` and sets
  `uses_offscreen_target`, `scene/plan.rs:96-115`),
- a backdrop filter,
- a path batch (a separate rasterisation pass).

### 5.3 The opacity/filter amplification (primary finding)

`gpui-ce`'s `Window::with_element_opacity` (`window.rs:5355-5384`) is called by `Style::paint`
(`style.rs:1002`) for **every element whose computed `opacity != 1.0`**. It does this:

```rust
// The existing targets cover the viewport, preserving shadows and visible overflow.
let bounds = self.cover_bounds(Bounds::new(Point::default(), self.viewport_size()));
let boundary = FilterBoundary { bounds, ..., opacity, is_start: true, ... };
```

Those bounds are the **whole viewport**, not the element's bounds. A 6 px spinner dot and a 600×900
image both produce a 1220×2712 boundary.

The renderer then does the following for each such boundary:

1. `PreparedTargets::prepare` sees `uses_offscreen_target` and makes the **whole scene** render into
   `scene_color_texture`, a full-size `RENDER_ATTACHMENT | TEXTURE_BINDING` texture
   (`frame.rs:116-128`; `resources.rs:275-314`).
2. `BeginFilter { Isolated }` drops the main pass and begins a **new pass into a full-size filter
   group target with `LoadOp::Clear(TRANSPARENT)`** (`frame.rs:491-511`).
3. `EndFilter` drops that pass and calls `blur_and_composite`, which (for zero blur) calls
   `composite_texture` (`filters.rs:58-138, 140-183`): a **full-viewport** textured quad with
   `LoadOp::Load`, no scissor, drawn into the parent.
4. `frame.rs:534-540` reopens the main pass with `LoadOp::Load` for the next segment.
5. After the scene, `blit_to_frame` (`filters.rs:229-247`) clears the swapchain and draws the
   full-size `scene_color` into it as one more full-viewport quad (`frame.rs:376-379`).

Pass count with `N` opacity/filter groups:

```text
(N + 1) main-pass segments
+ N group passes
+ N composite passes
+ 1 blit pass
= 3N + 2 vkCmdBeginRenderPass per frame        (for N >= 1; N = 0 is the single main pass)
```

Full-screen clears: `N` group clears + 1 blit clear + 1 main-segment clear = `N + 2`.
Full-screen textured composites: `N` + 1 blit.

Concrete counts for the grid (draw calls are approximate; the image atlas count depends on preview
sizes):

| Frame | Render passes | Full-screen clears | Full-screen composites | Draw calls | Uploads |
|---|---|---|---|---|---|
| static grid, no opacity/filter | 1 | 1 | 0 | ~10-20 | 0 (steady state) |
| + 3-dot footer spinner | 11 | 5 | 4 | ~13-23 | 0 |
| + 3 dots + 5 fading thumbnails | 26 | 10 | 9 | ~28-38 | 0 (already uploaded) |
| fling that inserts 10 new thumbnails | as above | as above | as above | as above | 10 `write_texture` + up to ~3 full-atlas init clears |

The app's two continuous producers:

- **Spinner.** `spinner()` creates three dots, each `div().size(px(dot)).rounded_full().bg(color)
  .opacity(0.25 + 0.75 * wave)` inside a repeating 1000 ms animation
  (`gpui/src/lib.rs:143-174`). The grid footer renders it whenever `more_loading`
  (`gpui/src/lib.rs:4433-4435`). That is **3 full-viewport groups per frame, every frame, while
  paging**; the repeating animation also keeps the app redrawing continuously. The search spinner
  (`:4227`) and detail spinner (`:4848`) do the same. `more_loading` is set by
  `request_more`/`poll_more` and does not depend on the footer being inside the viewport, so the cost
  is not tied to whether the spinner is visible.
- **Thumbnail fade-in.** Each newly loaded grid image is wrapped in a 150 ms animation that sets
  `image.opacity(delta)` (`gpui/src/lib.rs:4305`). During a fling that loads thumbnails, several
  tiles are inside this window at once, each producing a full-viewport group.

**Off-screen elements are not free.** `FilterBoundary` primitives are never dropped for empty clipped
bounds (`scene.rs:208-260`), so an off-screen footer spinner still creates the isolated target, the
clears and the composites.

**Corroboration from the earlier rounds (conditional).** docs/14:132 records that turning images off
did **not** change the ~48 fps result, and docs/16 records static full-size frames at 0.7-1.1 ms.
Image sampling and image uploads therefore cannot be the *constant* limiter; a viewport-sized layer
that exists independently of images can be. The footer spinner is such a layer: it is created whenever
`more_loading` is true — which is while a fling pages — and it is independent of whether thumbnails
are enabled. **If a spinner was visible during the images-off A/B** (likely, since that run paged),
this explains the unchanged fps and the "20 plain tiles 41-54 fps" observation in docs/15 §7. If it
was not, the constant limiter is something else, and the pass/area counters in §8 will show it
immediately. This is why the spinner A/B is the first measurement, not a conclusion.

Order-of-magnitude model (unverified, but the constants are from the code): a 1220×2712 BGRA target is
13.2 MB. A group clear + composite with `LoadOp::Load` moves roughly `13.2 (clear write) + 13.2
(source read) + 13.2 (parent read) + 13.2 (parent write) ≈ 53 MB`; add another ~26 MB for the
tile-memory load/store caused by breaking the main pass. At 15-30 GB/s that is **~2.6-5.3 ms per
group**. Three spinner dots: **~8-16 ms**. Ten concurrent fades: **~26-53 ms** before any other work.
The whole-scene offscreen + blit adds another `~40 MB` (blit clear + source read + swapchain write,
~1.5-2.7 ms) and forces the scene to render into an extra full-size target. This covers the observed
26 ms without requiring a fill-rate cliff or a low GPU clock.

### 5.4 Atlas and upload path

`WgpuAtlas` (`wgpu_atlas.rs`):

- Tiles are allocated in 1024×1024 atlas textures, one per `AtlasTextureKind` pool; an image larger
  than 1024 in either dimension gets its own texture (`:235-306`).
- `upload_texture` copies the decoded bytes into a new `Vec` (`:308-317`), then `flush_uploads` calls
  `queue.write_texture` per pending tile (`:319-350`).
- wgpu allocates a fresh mapped staging buffer for each call and destroys it after submission
  (`wgpu-core-29.0.4` above).
- The first partial write into a new atlas texture also triggers a full-texture `clear_texture` for
  the uninitialised remainder (`queue.rs:820-845`). For a 1024² BGRA atlas that is 4 MB of GPU clear
  before the first tile's copy.
- The atlas is **not** rebuilt per frame; steady-state frames with no new tiles do zero uploads.
- The flush runs **after** `get_current_texture` and inside `render_to_view` (`platform.rs:171-226`,
  `frame.rs:73-79`), so the upload copies and the scene draw are in the same submission, copies
  first. They cannot overlap the previous frame's GPU work; a large upload directly lengthens the
  current frame.
- **Tiles are never evicted.** The app evicts a thumbnail by calling
  `ImageSource::from(path).remove_asset(cx)` (`gpui/src/lib.rs:2987`), which only removes the loading
  entry (`gpui-ce-0.3.0/src/app.rs:3746-3749`). `Window::drop_image` / `PlatformAtlas::remove` is
  never called (`window.rs:6582-6590`). Re-visiting an evicted thumbnail re-decodes it (new
  `ImageId`) and allocates a **new** atlas tile next to the old one. Atlas memory and the number of
  distinct image textures grow for the whole session.

### 5.5 Swapchain and present

Current config is as docs/16 recorded (`target.rs:23-118`): `Bgra8Unorm` (then `Rgba8Unorm`), Mailbox
on Android, 3 images, `Opaque`, `view_formats: []`, `RENDER_ATTACHMENT`, `preTransform` hardcoded
IDENTITY in `vendor/wgpu-hal`. The present phase is the producer-throttle wait on the previous
frame's GPU fence (docs/16 §3.1), i.e. a **GPU-completion proxy**, so a large present means large
GPU work, not a compositor cost.

`clear_color(false)` returns `TRANSPARENT` on Android (`target.rs:289-299`) even for an opaque
surface, then the app paints a full-screen opaque `0x141414` quad (`gpui/src/lib.rs:3938-3948`)
through the `SrcAlpha` blend state (`pipelines.rs:630-656`). That is a full-screen clear plus a
full-screen blended write before content.

---

## 6. Per-frame pipeline comparison

| Stage | Impeller (Android Vulkan) | Skia Graphite | `gpui_ce_wgpu` today |
|---|---|---|---|
| Recording | DisplayList → Canvas → entities in paint order | DrawList + sort keys | Scene → `ScenePlan` batches in kind/order |
| Passes, simple UI | 1 root pass (4× MSAA + depth/stencil + resolve) | 1 DrawPass / RenderPassTask | 1 pass |
| Passes with `N` element opacities | `N` bounded save layers (only if the app uses them) | `N` layer passes, merged where compatible | **`3N + 2`**; plus whole-scene offscreen + blit |
| Batching | per content type; one open pass; no global sort | global sort by pipeline/uniform/texture; instancing | runs by kind/order + atlas texture; state change per run |
| Text | one draw per text frame, one 4096-wide persistent atlas, dirty blits | plot atlases, dirty-region uploads, instanced text | one draw per mono atlas texture; 1024² append-only atlas |
| Images | one draw per image (or one per `drawAtlas`) | sorted/instanced into one pass | one draw per image atlas texture |
| Image upload | once per decoded image, staging + submit | UploadTask, one 64 KB mapped buffer per flush | one `write_texture` per tile, **one staging buffer per tile**, full-atlas clear on first partial write |
| Glyph upload | host buffer + small blits into persistent atlas | plot dirty uploads | one `write_texture` per new glyph tile |
| Clear | root clear; opaque full-target solid can fold into the clear | LoadOp/Clear per pass, pass bounds tracked | full-screen clear + full-screen opaque background quad, blended |
| Opaque fast path | `IsOpaque` → `BlendMode::kSrc`; clear folding | sorted pipelines + no blend for opaque render steps | none; all quad/sprite draws blend |
| Depth/stencil | yes (clips) | optional per renderer | none (content masks in shader) |
| MSAA | 4× + resolve (default) | optional; render area can shrink to draw bounds | 1× (forced on Android) |
| Sync | 2 frames in flight, per-frame fence, per-image present semaphore | per-submission fence | wgpu 29, 3 images, Mailbox, present fence |
| Present mode | FIFO | varies | Mailbox |
| Surface control/AHB | available, off by default | n/a | n/a |

---

## 7. Ranked fixes

Each item names the file and line, the mechanism, the expected GPU-time impact (model estimate unless
noted), and the measurement that proves or disproves it. "App" means `gpui/src/lib.rs`; "gpui-ce"
means the registry crate; "renderer" means `vendor/gpui_ce_wgpu`.

### R1 — Stop paying viewport-sized layers for element opacity (expected: 10-25 ms)

**R1a (app, 3 lines).** Replace the spinner dots' element opacity with colour alpha:

- `gpui/src/lib.rs:164` — `div().bg(color).opacity(0.25 + 0.75 * wave)` →
  `div().bg(color.opacity(0.25 + 0.75 * wave))` (the dot is a solid colour; visually equivalent).
- Same for the other spinner instances at `:772, 3196, 4227, 4434, 4848` only if they set opacity on
  children; the single `spinner()` helper covers all of them.
- Expected: while any spinner is visible, removes 3 full-viewport groups and the whole-scene
  offscreen + blit those groups force, i.e. ~8-16 ms/frame by the §5.3 model.
- Measure: the frame-time histogram before/after; `draw phases` present p50; and the new pass counter
  (§8) should drop from `3N+2` to `3(N-3)+2` while a 3-dot spinner is the source, or to 1 when it was
  the only opacity source.

**R1b (app).** Remove or replace the 150 ms thumbnail fade:

- `gpui/src/lib.rs:4305` — `with_animation(("thumb-in", id), ..., |image, delta| image.opacity(delta))`.
  Delete the fade, or replace it with a cheap equivalent that does not use element opacity (for
  example, a background-coloured overlay quad whose colour alpha animates). A renderer-side version is
  possible but is a bigger change: `paint_image` already has an `opacity` field on the sprite
  (`gpui-ce-0.3.0/src/window.rs:6545-6556`, shader at
  `gpui_ce_render-0.3.0/src/shaders/sprites.rs:252-262`), but `Style::paint` (`style.rs:1002`) wraps
  the element in `with_element_opacity` *before* the Img closure runs, so the layer has to be opted
  out of per element (a `leaf_opacity` capability) for the multiply to remove the boundary. The
  app-level change is the quick win.
- Expected: each concurrent fade is ~2.6-5.3 ms; a fling with 5-10 concurrent fades is ~13-53 ms.
- Measure: `LEAFBOORU_NO_TILE_FADE=1` A/B with everything else fixed.

**R1c (gpui-ce, small patch).** Make the opacity boundary tight:

- `gpui-ce-0.3.0/src/window.rs:5368` — use the element `bounds` passed to `Style::paint`
  (`style.rs:1002`) instead of `Bounds::new(Point::default(), self.viewport_size())`, expanded by the
  element's overflow/shadow margin; intersect with the current content mask.
- Expected: a 6 px dot's layer becomes 6×6 px instead of 1220×2712 (13.2 MB); a tile's layer becomes
  ~0.5 MB.
- Verify visually for shadows/overflow; an expansion margin of the largest shadow radius (or the
  current `content_mask` bounds) keeps overflow correct.

**R1d (gpui-ce, better).** Fold single-primitive opacity into the primitive:

- In `ScenePlan`/`Scene` (`scene/plan.rs`), when a `FilterBoundary` group contains exactly one
  primitive and its opacity is the only effect, multiply the opacity into that primitive's colour
  (quad background/border, sprite `opacity`, text colour) and drop the boundary. No offscreen target.
- This removes the layer for the spinner dots and the image fade without any visual change.

**R1e (renderer, defensive).** Don't redirect the whole scene to `scene_color` + blit for opacity-only
groups:

- `frame.rs:108-136` — split `ScenePlanRequirements` into `needs_backdrop_readback` (backdrop
  filters / advanced blends) and `has_isolated_opacity_groups`. Only the former needs the whole-scene
  offscreen + `blit_to_frame`.
- `frame.rs:491-511` — render an opacity group into a **bounded** target (or scissor the full-size
  target to the boundary bounds) instead of clearing the whole viewport.
- `filters.rs:140-183` — set a scissor on the composite (`pass.set_scissor_rect`) to
  `composite_bounds` instead of shading the whole viewport.
- `frame.rs:512-540` — do not reopen the main pass between two adjacent boundaries; batch them.
- Expected: the whole-scene offscreen + blit disappears, and each group's clear/composite covers the
  boundary area instead of the viewport. The pass count stays O(N) — a group target has to be sampled
  from a different pass — but the fill and bandwidth drop by the ratio of the boundary area to the
  viewport. R1c/R1d are what remove the groups entirely; this item is damage control while they are
  not available.
- Measure: pass count and bytes-log counters (§8), plus the same A/B.

### R2 — Batch atlas uploads and stop the per-call staging buffer (expected: 5-20 ms on upload frames)

- **R2a** `wgpu_atlas.rs:308-317` — remove the unconditional `bytes.to_vec()`; pass the decoded slice
  (or an `Arc<[u8]>`) to the upload. On the `Rgba8Unorm` fallback path the swizzle is still needed,
  but it should be a single conversion, not a copy plus a conversion.
- **R2b** `wgpu_atlas.rs:319-350` — coalesce all pending tiles per atlas texture into one staging
  buffer and one `copy_buffer_to_texture` per texture per frame (the pattern in wgpu's own
  `write_texture` but with the staging buffer allocated once). This is the Kopuz pattern from
  docs/15 §2.2 and the Graphite/Impeller pattern in §3.3/§4.3. **Partially present in the working
  tree as of the end of this session** (`flush_uploads_batched`: one staging buffer per frame,
  Android default, with an unbatched A/B path), but it still records one `copy_buffer_to_texture` per
  tile rather than one per texture. The remaining work is merging the copies, R2a (still copies
  bytes), R2c (init clear) and R2e (eviction).
- **R2c** `wgpu_atlas.rs:235-306` — avoid the full-texture `clear_texture` wgpu does for a partial
  first upload by initialising a new atlas texture once (a full upload of zeros) or by sizing the
  texture exactly to the tile for large images.
- **R2d** `wgpu_atlas.rs:214-233, 235-271` — for image tiles, pack into a real atlas of 512-1024 px
  tiles and batch all images from a screenful into one texture where they fit, instead of one texture
  per >1024 image. This also cuts draw calls and texture binds (§5.4).
- **R2e (app)** `gpui/src/lib.rs:2983-2990` — call `cx.drop_image(image)` (or `window.drop_image`) when
  evicting a thumbnail, and keep the decoded `RenderImage` in a small cache so re-visiting does not
  re-decode/re-upload. The eviction path only has the path, so obtain the decoded
  `Arc<RenderImage>` first (`ImageSource::from(path)` resolves through `ImgResourceLoader`;
  `window.get_asset::<ImgResourceLoader>(&resource)` returns it) or make `App::remove_asset` drop
  the atlas entry for the asset. This bounds atlas growth and eliminates re-uploads of revisited
  tiles.
- Expected: R2a-R2c remove one full-image CPU copy and one GPU buffer alloc/clear per new tile; on a
  fling that loads 20 previews this is several ms, and it removes a documented Adreno cliff. R2e has
  no immediate frame cost but prevents session-long growth and repeated work.
- Measure: log `pending_uploads.len()` and total bytes per frame; count `write_texture` calls and
  allocated staging bytes; A/B with `LEAFBOORU_NO_TILE_FADE` off so only uploads remain.

### R3 — Remove redundant full-screen clear/background/blend work (expected: 1-3 ms)

- **R3a** `frame.rs:409-415` + `gpui/src/lib.rs:3938-3948` — if the first batch is a single opaque
  quad covering the target, fold its colour into `LoadOp::Clear` and skip the draw (Impeller's
  `AsBackgroundColor`; `canvas.cc:2450-2477`). The renderer can expose a "background colour" hint or
  detect the primitive.
- **R3b** `pipelines.rs:630-656`, `drawing.rs:16-30, 107-128` — add a blend-disabled pipeline variant
  and pick it when a quad/sprite is fully opaque (Impeller's `IsOpaque` → `kSrc`,
  `canvas.cc:2437-2439`). Applies to the root background, tile backgrounds, and opaque images.
- **R3c** `target.rs:289-299` — `clear_color(false)` returning `TRANSPARENT` for an opaque surface is
  wasted; pass the actual background colour or use R3a. (Not a correctness bug because the alpha mode
  is Opaque, but it forces a full-target clear that could be merged.)
- Expected: one 13.2 MB blended full-screen quad becomes a clear write; ~0.5-2 ms/frame.
- Measure: GPU timestamp around the main pass before/after; `dumpsys SurfaceFlinger --frametimeline`
  for app GPU vs SF.

### R4 — Stop the atlas/asset leak (expected: prevents growth; re-upload avoidance)

- Covered by R2e. Also add an LRU or generation to `WgpuAtlas` for image tiles, or wire
  `Window::drop_image` into the thumbnail eviction path.
- Measure: count live atlas textures and total bytes over a 60 s fling; they should plateau, not grow.
  The current tree has no eviction, so expect growth proportional to distinct thumbnails viewed.

### R5 — Image sizing and sampling (expected: 0.5-2 ms + bandwidth)

- Decode/preview at the drawn size (the app already uses Sankaku `preview_url`, which is small) and
  consider mipmaps if any image is minified. Graphite/Impeller both keep UI image textures small and
  upload once.
- `gpui-ce` `paint_image` (`window.rs:6460-6578`) takes the full decoded image every time; there is no
  per-draw downscale.
- Measure: log atlas tile sizes and bytes uploaded per thumbnail.

### R6 — Scissor/tighten filter and composite targets (covered by R1e)

- `filters.rs:140-183` composite has `scissor: None`; `frame.rs:491-511` group clear is full-size;
  `resources.rs:309-314` group targets are full target size.
- Expected: an opacity group over a 100×100 element drops from 13.2 MB clear + 13.2 MB composite to
  ~40 KB each. This is the difference between "a spinner costs a screen" and "a spinner costs
  nothing".

### R7 — Swapchain/present A/B (expected: 0-2 ms; not the primary)

- `target.rs:57-70, 102-111` — A/B `Mailbox` vs `Fifo` vs `Immediate`; prefer `Rgba8Unorm` first on
  Android (the layer is RGBA_8888); log `SurfaceCapabilities` (formats, present modes, alpha modes,
  `currentExtent`, `currentTransform`) at startup.
- `vendor/wgpu-hal/src/vulkan/swapchain/native.rs` — `preTransform` is hardcoded IDENTITY; log
  `currentTransform` and implement pre-rotation if it is not IDENTITY.
- API 37 producer-throttle disable via `dlsym` (docs/16 E5) and a separate present thread (E6) are
  latency/overlap fixes, not GPU-work fixes. Do not expect them to explain 26 ms of GPU time.
- Measure: docs/16 E4/E6/E7/E8/E10.

### R8 — Sprite/quad shader fast paths (expected: 0.3-1 ms)

- `gpui_ce_render-0.3.0/src/shaders/sprites.rs:252-262, 322-340` — every polychrome sprite fragment
  computes a rounded-rect signed distance and a content-mask alpha, even when `corner_radii` is zero
  and the content mask is the full element. Add a pipeline variant for `Corners::is_zero` + no fade.
- `gpui_ce_render-0.3.0/src/shaders/quads.rs` — similarly, the quad shader carries border/dash code;
  check whether the unrounded/no-border case branches out cheaply on Adreno.
- Measure: GPU timestamp around the main pass with and without the variant; AGI per-draw counters if
  available.

### R9 — Glyph atlas geometry (expected: 0-0.5 ms)

- `wgpu_atlas.rs:242-252` — the monochrome atlas starts at 1024×1024; Impeller uses 4096 wide and
  Graphite 1024-2048. A 1024 atlas with many overlay glyphs can split text into several textures and
  therefore several batches. Match Impeller's 4096-wide, 1024-high growth for the mono atlas.
- Measure: count distinct mono atlas textures and text batches per frame.

### R10 — Present/queue polish (not a GPU-work fix)

- Separate present thread (docs/16 E6), API 37 `ANativeWindow_setProducerThrottlingEnabled(false)`
  (E5), and `desired_maximum_frame_latency` 2 vs 3 (E7). These change overlap/latency, not the amount
  of GPU work. Do them after R1-R3.

---

## 8. Measurement plan (counters and A/Bs, no code changes required to this doc)

Add these counters next to the existing `draw phases` log (`platform.rs:627-673`), once per 2 s.
(As of the end of this session the working tree already has `frame_stats.rs` for passes/draws/atlas
uploads, `render_flags.rs::set_skip_scene` for the clear-only test, and the expanded phase log; the
list below is the full set to complete, including group area and GPU timestamps.)

1. **Passes per frame**, counted in `FrameEncoder::encode_commands` and
   `PreparedTargets::prepare`: `begin_render_pass` calls by label (`main_pass`, `filter_group`,
   `blur_composite`, `scene_blit`, `path_rasterization_pass`, ...), plus `uses_offscreen_target`,
   `isolated_filter_count`, `path count`, `backdrop_filter_count`.
2. **Groups**: count `BeginFilter { Isolated }` and sum their `bounds` area / viewport area. This
   directly shows whether the spinner/fade layers are full-screen.
3. **Uploads**: `pending_uploads.len()`, total bytes, number of distinct atlas texture ids, and number
   of `write_texture` calls per frame.
4. **Draws**: `instance_batch_count` and per-pipeline counts.
5. **Clear/coverage**: bytes cleared and bytes composited (area × 4).
6. **GPU ms** with `wgpu::QuerySet` timestamps at frame begin/end and around the main pass
   (docs/16 E4). The renderer currently requests only `DUAL_SOURCE_BLENDING`; add
   `TIMESTAMP_QUERY`/`TIMESTAMP_QUERY_INSIDE_ENCODERS`.
7. **Present/acquire** already measured; keep the phase log.

A/B matrix, one variable at a time, same fixture/query/tile count:

| A/B | Expected signal |
|---|---|
| spinner opacity → colour alpha (R1a) | present drops by ~8-16 ms while a spinner is visible; pass count drops by three groups' worth (or to 1 if the spinner was the only opacity source) |
| remove thumb fade (R1b) | present drops by ~3-5 ms per concurrent fade; pass count drops |
| fixed-scene scale sweep at s=1.0/0.75/0.5 with scale compensation (docs/16 E1) | present falls ~s² if fill-bound; if it falls much more, the scene content is the confound |
| trivial scene: clear only; + one quad (docs/16 E2) | see §9 |
| images off (existing A/B) vs images on, with no fade | isolates upload/sampling from the fade layer |
| `LEAFBOORU_NO_TILE_OVERLAYS=1` (existing) | isolates overlay quads/glyphs |
| `LEAFBOORU_NO_TILE_FADE=1` (new) | isolates R1b |
| scissor/tight group target (R1e/R6) | pass area counter falls; present falls without changing the scene |

If the spinner A/B alone takes a 20-26 ms frame to <2 ms, the hypothesis is confirmed and render
scaling is unnecessary. If it does not, go to the trivial-scene and GPU-timestamp tests before any
render-scale work.

External attribution (docs/16 §5):
- `adb shell dumpsys SurfaceFlinger --latency` (pacesetter), `--scheduler`, `--displays`,
  `--frametimeline -jank` to separate app GPU from SF/HWC.
- Perfetto `gpu.counters.adreno` (if exposed), `power/gpu_frequency`, FrameTimeline.
- AGI (`VK_LAYER_KHRONOS_validation`) for per-draw/per-submission Adreno counters; it perturbs
  timing and needs a debuggable build.
- MIUI `DisplayFrameSetting`/`DisplayFeatureHal` logs (docs/15 §1.4) to rule out a vendor override.

---

## 9. What a healthy renderer should show on this phone

All of these are for 1220×2712, Mailbox (so present is not a vsync wait), and the same pacer. Numbers
are expectations derived from the code, not measurements. The working tree's
`render_flags.rs::set_skip_scene(true)` already implements the clear-only row (a solid clear of the
acquired swapchain image, no scene), so this is the first number to capture.

| Scene | acquire | render (encode+submit) | present | Expected fps |
|---|---|---|---|---|
| Empty: acquire → clear → submit → present | 0.1-0.5 ms | 0.2-0.8 ms | **0.3-1.5 ms** | pacer-bound (~115-120) |
| Clear + one full-screen textured quad | 0.1-0.5 ms | 0.3-1.0 ms | 0.4-1.8 ms | ~120 |
| Static grid, no spinner/fade/upload | 0.1-0.4 ms | 0.5-2.0 ms | **0.6-2.5 ms** | ~120 |
| Grid + one 3-dot spinner (current code) | 0.1 | 1-2 ms | **~10-20 ms** | ~45-90 from the spinner alone |
| Grid + 3 dots + 5-10 fading thumbnails | 0.1 | 1-2 ms | **~25-45 ms** | ~22-40, matching the observed 26 ms |

Interpretation:

- **A clear-only frame at full size moves 3.3 MP × 4 B = 13.2 MB.** At a plausible 10-30 GPix/s that
  is 0.1-0.3 ms of GPU work. Present should be sub-millisecond to ~1.5 ms with Mailbox. If an empty
  scene shows >3 ms of present, the problem is in the present/format/queue path, not in UI content.
- **If an empty scene shows ~26 ms**, the renderer/present path is broken independent of the scene;
  render scaling would not help.
- **If a static grid is 1-3 ms and scrolling is 26 ms**, the delta is exactly the per-frame opacity
  layers and uploads that only exist while loading; that is the target.
- Impeller uses FIFO, so its present can contain a vsync wait (up to 8.3 ms) even when the GPU is idle.
  Do not compare Impeller's present number to ours; compare GPU work / frame time.

Healthy target for the real grid: **GPU work ≤ 5-6 ms** (about two thirds of the 8.33 ms vsync; the
AOSP high-fps app work window is ~7.33 ms, docs/15 §4.2), present near 0 with Mailbox, and 120 fps on
the pacer. At 1220×2712 with 20 tiles, 1× MSAA, no layers, and no per-frame uploads, that is
achievable; Impeller does it with 4× MSAA.

---

## 10. Direct answers to the questions in the brief

**How many passes per frame?**
- Impeller: one root render pass for a normal UI; MSAA resolve is part of it; extra pass per save
  layer/filter, bounded to the layer. No full-scene offscreen + blit.
- Graphite: one DrawPass per flush/layer, with compatible subpasses merged into one RenderPassTask.
- `gpui_ce_wgpu`: one pass in the simple case, but **`3N + 2` passes with `N` element-opacity/filter
  groups**, plus a full-scene offscreen and a full-screen blit whenever any group exists.

**How are primitives and text batched?**
- Impeller: per content type, in paint order, one open pass; text is one draw per text frame; images
  one per image or one per `drawAtlas`.
- Graphite: global sort by pipeline/uniform/texture, minimal state changes, instanced draws.
- `gpui_ce_wgpu`: consecutive runs of the same kind/order, split by atlas texture; no cross-type
  merge and no state sort; one `set_pipeline`/`set_bind_group`/`draw` per batch.

**How do atlas/texture uploads work?**
- Impeller: persistent 4096-wide glyph atlas, per-glyph dirty blits into a host buffer + blit pass;
  image textures uploaded once per image.
- Graphite: one 64 KB write-mapped upload buffer per flush, `copyBufferToTexture` per upload; plot
  atlases for text.
- `gpui_ce_wgpu`: one `write_texture` per tile, a fresh staging buffer per call, a full-atlas clear on
  the first partial write, a CPU copy of every decoded image, no eviction, no batching.

**Swapchain on Android Vulkan?**
- Impeller: FIFO, 3 images, IDENTITY, `COLOR_ATTACHMENT | INPUT_ATTACHMENT`, `Inherit`/opaque alpha,
  2 frames in flight, per-frame fence, per-image present semaphore, AHB/SurfaceControl path off by
  default.
- `gpui_ce_wgpu`: Mailbox, 3 images, IDENTITY, `RENDER_ATTACHMENT`, Opaque, `view_formats: []`,
  wgpu's present/fence path. The present phase is the producer-throttle wait on the previous frame's
  GPU fence.

**Does anyone re-upload the glyph/image atlas per frame?**
- No. All three persist atlases across frames and upload only new tiles. Ours is not re-uploaded or
  recreated per frame; the problem is the *shape* of the uploads (per tile, per staging buffer) and
  the fact that image tiles are never evicted.

**Known wgpu/Adreno pitfalls that Impeller avoids:**
- per-call staging buffer allocation in `write_texture` (wgpu-core),
- a full-texture `clear_texture` for a partial first upload (wgpu-core init tracker),
- many small `copy_buffer_to_image` commands in one submit (public Adreno reports, low confidence),
- viewport-sized offscreen targets and pass breaks (ours, not Impeller's),
- redundant full-screen clears and blended opaque backgrounds (ours),
- `LoadOp::Load` on a full-size tile-based target after every group (ours),
- one texture per large image instead of a packed atlas (ours).

Not currently a problem, checked so nobody re-checks: sRGB (both use non-sRGB BGRA with
`SRGB_NONLINEAR`), alpha mode (Opaque, layer is opaque), MSAA (ours is 1×; Impeller does 4× and is
still fast, so MSAA is not the differentiator), view formats (empty), swapchain usage (minimal), and
present-mode CPU cost (tens of µs).

---

## 11. Sources

Flutter engine (read from `raw.githubusercontent.com/flutter/flutter/master/engine/src/flutter/`):

- `impeller/renderer/backend/vulkan/swapchain/khr/khr_swapchain_impl_vk.cc` — `kMaxFramesInFlight`,
  swapchain create info, acquire/present, present semaphores.
- `impeller/renderer/backend/vulkan/swapchain/khr/khr_swapchain_vk.cc` and `swapchain_vk.h` —
  `enable_msaa` default and recreation.
- `impeller/renderer/backend/vulkan/swapchain/surface_vk.cc` — MSAA colour attachment, resolve,
  depth/stencil.
- `impeller/renderer/backend/vulkan/swapchain/swapchain_transients_vk.cc` — 4× MSAA transient.
- `impeller/renderer/backend/vulkan/swapchain/swapchain_vk.cc` — Android SurfaceControl/AHB gate.
- `impeller/renderer/backend/vulkan/render_pass_vk.cc` — one `beginRenderPass`; each entity's
  `Draw()` binds its pipeline and issues the draw inline (`:502-590`); `OnEncodeCommands` ends the
  pass (`:709`).
- `impeller/display_list/canvas.cc` — `SetupRenderPass`, `AddRenderEntityToCurrentPass`
  (opaque→`kSrc`, clear folding), `EndReplay`/`BlitToOnscreen`.
- `impeller/entity/contents/texture_contents.cc`, `atlas_contents.cc`, `text_contents.cc` — draw
  emission.
- `impeller/typographer/backends/skia/typographer_context_skia.cc` — 4096-wide persistent glyph
  atlas, incremental blits, host-buffer staging comment.
- `impeller/renderer/backend/vulkan/texture_vk.cc` — image upload via staging + submit.
- `shell/platform/android/android_surface_vk_impeller.cc` — swapchain creation without an MSAA
  override.
- `shell/platform/android/platform_view_android.cc`, `common/settings.h`, `shell/common/switches.cc`
  — SurfaceControl/AHB off by default.

Flutter documentation:

- <https://docs.flutter.dev/perf/impeller> — Impeller is the default renderer on Android API 29+;
  OpenGL fallback only where Vulkan is unavailable.

Skia (read from `raw.githubusercontent.com/google/skia/main/`):

- `src/gpu/graphite/draw/DrawList.cpp` — sort keys, coalescing, `DrawWriter`.
- `src/gpu/graphite/draw/DrawPass.h` — DrawPass as a subpass.
- `src/gpu/graphite/task/RenderPassTask.cpp` — one DrawPass per task, MSAA render area.
- `src/gpu/graphite/buffer/UploadBufferManager.cpp` — 64 KB reused mapped upload buffer.
- `src/gpu/graphite/text/TextAtlasManager.cpp` — plot atlases and dirty uploads.

wgpu:

- `wgpu-core-29.0.4/src/device/queue.rs:820-960` — `write_texture`: init clear, fresh staging buffer,
  `copy_buffer_to_texture`.
- `wgpu-core-29.0.4/src/resource.rs:1093-1140` — `StagingBuffer` allocates and maps a new HAL buffer.
- `wgpu-core-29.0.4/src/init_tracker/texture.rs:18-28` — partial-init coverage.

Repo code:

- `vendor/gpui_ce_wgpu/src/wgpu_renderer/frame.rs`, `filters.rs`, `resources.rs`, `target.rs`,
  `platform.rs`, `buffers.rs`, `drawing.rs`, `pipelines.rs`.
- `vendor/gpui_ce_wgpu/src/wgpu_atlas.rs`.
- `gpui/src/lib.rs` — spinner, thumbnail fade, tile construction, LRU eviction, root background.
- `~/.cargo/registry/.../gpui-ce-0.3.0/src/window.rs`, `style.rs`, `scene.rs`, `scene/plan.rs`,
  `app.rs`.
- `~/.cargo/registry/.../gpui_ce_render-0.3.0/src/shaders/sprites.rs`, `quads.rs`, `common.rs`.

Secondary / public reports (low confidence, do not build a plan on them alone):

- docs/15 §2.2 and docs/16 §4 (Kopuz PR #874; Adreno buffer→image copy cost).
- docs/16 §3 (AOSP `BufferQueueProducer` producer throttle; NDK API 37; Filament #9381).
- docs/16 §4 (Adreno 710 reports; no present-throughput benchmark).
