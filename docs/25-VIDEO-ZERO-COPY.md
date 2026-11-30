# 25 — Zero-copy video into GPUI on Android

Investigation and bounded spike, 2026-11-29. Scope: get a hardware-decoded
frame into GPUI's renderer with no CPU copy on Android, and determine the
smallest fork patch that allows it.

**Result:** the patch is small and already implemented in
[`vendor/gpui-fast-wgpu`](../vendor/gpui-fast-wgpu). Only **`gpui-fast-wgpu`**
needs to be forked; `gpui-fast` does not. The fork adds ~180 lines (63 in
`wgpu_context.rs`, 119 in `fast/dynamic_textures.rs`, including docs) and
compiles cleanly on Linux x86_64. No app, `leaf-media`, Android host or root
manifest file was changed.

---

## 1. What already exists (the reason the fork is tiny)

`gpui-fast-wgpu 0.1.19` already has the hard parts:

- `gpui_wgpu::wgpu_context() -> Option<WgpuContext>` — a public accessor for
  the context drawing this thread's windows. `WgpuContext` has public
  `instance`, `adapter`, `device: Arc<wgpu::Device>` and
  `queue: Arc<wgpu::Queue>` fields, plus `color_texture_format()`. It is
  installed by `WgpuRenderer::new` (`fast/wgpu_context.rs::note_gpu_context`),
  which the Android host reaches through `gpui_wgpu::WgpuRenderer::new`.
  So a `wgpu::Device`/`Queue` is reachable **today**; the `TODO(gpu-handle)` in
  `AGENTS.md` is stale on this point.
- `WgpuContext::create_dynamic_texture(size) -> WgpuDynamicTexture` — the
  renderer's GPU-written dynamic-texture path. A `WgpuDynamicTexture` owns a
  texture on GPUI's device, is sampled through the ordinary sprite pipeline,
  and has `render`, `paint`, and `Drop`.
- `gpui::DynamicTexture::new_gpu(size)` and
  `Window::refresh_dynamic_texture(DynamicTexture)` in `gpui-fast` — the
  renderer-agnostic half: a GPUI texture handle with no CPU upload, whose
  version bump invalidates cached tiles/views.
- The sprite pipeline resolves a dynamic texture before the atlas
  (`fast/frame.rs::polychrome_bind_group`), builds its bind group with the
  standard atlas sampler (linear mag filter), and the polychrome fragment
  shader samples it as an ordinary `texture_2d<f32>`. There is **no format or
  channel-order assumption** in that shader: an `Rgba8Unorm` view samples
  correctly with no swizzle, exactly like GPUI's `Bgra8Unorm` atlas views.

The missing piece was only a way to hand the renderer an **already-created**
`wgpu::Texture` (an imported `AHardwareBuffer`) and keep the same GPUI texture
id across frames.

## 2. The fork patch

Path: `vendor/gpui-fast-wgpu/` (copied from
`gpui-fast-wgpu-0.1.19`; `Cargo.toml` now declares its own `[workspace]` so it
can be a `[patch.crates-io]` target without joining the main workspace).

### 2.1 Device-creation hook (`src/wgpu_context.rs`)

`wgpu` has no portable device-extension API, so `create_device` now consults a
process-global hook before falling back to `Adapter::request_device`:

```rust
pub type DeviceCreationHook = fn(
    &wgpu::Adapter,
    &wgpu::DeviceDescriptor<'_>,
) -> Option<(wgpu::Device, wgpu::Queue)>;

pub fn set_device_creation_hook(hook: Option<DeviceCreationHook>);
```

`create_device` builds its `DeviceDescriptor` once, calls the hook, and only
falls back to `adapter.request_device` when the hook returns `None` or is not
installed. The hook is a plain `fn` pointer (no captures), which is all the
AHardwareBuffer path needs and keeps the fork free of an `ndk`/`ash`
dependency. It is compiled on all native targets (`not(wasm)`), so the patch is
also exercised by a normal desktop `cargo check`; on Android it is what enables
the Vulkan extensions.

### 2.2 Registering an imported texture (`src/fast/dynamic_textures.rs`)

```rust
impl WgpuContext {
    pub fn register_dynamic_texture(
        &self,
        texture: wgpu::Texture,        // must be on this context's device
        size: Size<DevicePixels>,
    ) -> Result<WgpuDynamicTexture>;
}

impl WgpuDynamicTexture {
    pub fn replace_texture(&self, texture: wgpu::Texture) -> Result<()>;
    pub fn present(&self, window: &mut Window) -> Result<()>;
    // render() and paint() already existed
}
```

- `register_dynamic_texture` validates the size and `TEXTURE_BINDING`, creates
  a GPUI `DynamicTexture::new_gpu(size)`, and inserts
  `texture.create_view(&Default::default())` into the context's `TextureStore`.
  The view is the only GPU object GPUI holds; the caller may drop its
  `wgpu::Texture` handle immediately and the view keeps it alive.
- `replace_texture` swaps the view behind the **same** `DynamicTextureId`, so
  a 30/60 fps producer does not churn ids or the global metadata table. It
  returns the displaced view and drops it **outside** the store lock, because
  that drop may be the last reference to an imported `AHardwareBuffer` and run
  the external crates' retirement (Vulkan destroy + producer release).
- `present` bumps the content version and requests a redraw. Use it after
  `replace_texture` (once per new frame) so cached views and scroll-layer
  tiles re-render. `paint` stays the paint-phase call.

`TextureStore` gained one `replace_view` method for this.

### 2.3 Why not `gpui-fast`

`gpui-fast` (the `gpui` crate) already exposes `DynamicTexture::new_gpu`,
`Window::refresh_dynamic_texture` and `Window::paint_dynamic_texture`, and it
has no `wgpu` dependency by design. The texture lookup table lives only in
`gpui-fast-wgpu`. Forking `gpui-fast` would add nothing.

## 3. Device creation and Vulkan extensions

`AHardwareBuffer` import needs three Vulkan device extensions and one core
Vulkan 1.1 feature:

| Requirement | Why |
| --- | --- |
| `VK_ANDROID_external_memory_android_hardware_buffer` | import the buffer's memory; report its format |
| `VK_EXT_queue_family_foreign` | producer queue-family ownership transfer |
| `VK_KHR_external_semaphore_fd` | turn the producer's acquire fence fd into a GPU wait |
| `samplerYcbcrConversion` feature | only needed by the YCbCr fallback; required by `wgpu-external-frame` for every import |

`wgpu-external-frame 0.4.0` provides exactly the hook implementation:
`ahardware_buffer::request_device(&adapter, &descriptor)` opens the device with
`wgpu::hal::vulkan::Adapter::open_with_callback`, adds the extensions/feature,
and adopts the result with `create_device_from_hal`. The app-side hook is
therefore:

```rust
fn android_ahb_device_hook(
    adapter: &gpui_wgpu::wgpu::Adapter,
    desc: &gpui_wgpu::wgpu::DeviceDescriptor<'_>,
) -> Option<(gpui_wgpu::wgpu::Device, gpui_wgpu::wgpu::Queue)> {
    if adapter.get_info().backend != gpui_wgpu::wgpu::Backend::Vulkan {
        return None; // GL fallback: no AHardwareBuffer import
    }
    match wgpu_external_frame::ahardware_buffer::request_device(adapter, desc) {
        Ok(pair) => Some(pair),
        Err(err) => {
            log::warn!("AHardwareBuffer device extensions unavailable: {err}");
            None // renderer starts; import is unavailable and must fall back
        }
    }
}
```

Install it before the first device is created, e.g. at the top of
`leafbooru_app::open_shell` or in the JNI host just before it. On Android the
device is created when the first Surface arrives, after the shell is built, so
both places work; the JNI host is the stricter choice.

**wgpu 30 has no portable device-creation callback.** `Adapter::request_device`
takes only a `DeviceDescriptor`. The only route is `wgpu-hal`'s
`open_with_callback`, which is what `wgpu-external-frame` wraps. A fork (or a
hook into the fork) is therefore unavoidable.

## 4. Android capture pipeline

### 4.1 Recommended shape

```
MediaCodec (hwdec)
   │  YUV hardware frames, zero CPU copy
   ▼
mpv GLES renderer  (vo=gpu, gpu-context=android, hwdec=aimagereader)
   │  GPU colour conversion + draw into the reader's surface
   ▼
AImageReader (AIMAGE_FORMAT_RGBA_8888, GPU_SAMPLED_IMAGE, maxImages=3)
   │  AImage_getHardwareBuffer + acquire fence
   ▼
wgpu-external-frame  (Vulkan aliasing import, no copy)
   ▼
wgpu::Texture (Rgba8Unorm, TEXTURE_BINDING)
   ▼
renderer fork: register_dynamic_texture / replace_texture / present
   ▼
GPUI sprite pipeline
```

No pixel touches the CPU between the decoder and GPUI. There is one GPU
render pass inside mpv (YUV→RGB) and no copy into GPUI: the imported texture
**is** the `AHardwareBuffer` mpv wrote.

### 4.2 mpv combo, against the **bundled** `libmpv.so`

The packaged arm64 `libmpv.so` was built with
`-Dgpl=false -Dlibmpv=true -Dvulkan=disabled -Dlibplacebo=disabled`, and its
strings show `gl`, `egl-android`, `../video/out/opengl/context_android.c` and
`../video/out/hwdec/hwdec_aimagereader.c`. It has **no Vulkan GPU context**.
That rules out `--hwdec=mediacodec` with `vo=gpu` (the `mediacodec` interop
path needs `vo=mediacodec_embed`, which cannot be composited by GPUI).

| vo / gpu-context | hwdec | Result | Verdict |
| --- | --- | --- | --- |
| `gpu` / `android` (GLES) | `aimagereader` | decoder AImages → external OES texture → RGB drawn into our reader surface; zero CPU copy | **recommended** |
| `gpu` / `android` (GLES) | `mediacodec-copy` | decoder frames copied to system memory inside mpv, then rendered RGB; no CPU copy on our side | fallback |
| `gpu` / `android` (GLES) | `mediacodec` | not usable without `vo=mediacodec_embed` | no |
| `mediacodec_embed` | `mediacodec` | direct decoder surface, no GPUI compositing | no |
| any `gpu-next`/Vulkan | `mediacodec` | would be possible after rebuilding libmpv with Vulkan/libplacebo | out of scope |

`hwdec_aimagereader` is mpv's own GL interop: it creates an internal
`AImageReader`, maps MediaCodec output to an OES external texture on the
current EGL context, and returns `IMGFMT_RGB0`. Our reader is the **output**
surface of `vo=gpu`, not mpv's internal reader. That is why the final buffer is
already RGB and can be sampled by GPUI directly.

### 4.3 AImageReader usage flags

Create the reader through the `ndk` crate (which mirrors the NDK call):

```rust
ImageReader::new_with_usage(
    width, height,
    ImageFormat::RGBA_8888,                    // -> AHARDWAREBUFFER_FORMAT_R8G8B8A8_UNORM
    HardwareBufferUsage::GPU_SAMPLED_IMAGE,    // required for the Vulkan import
    3,                                         // ring: mpv's own hwdec uses 3
)
```

The NDK documents `AIMAGE_FORMAT_RGBA_8888` + `GPU_SAMPLED_IMAGE` as a
supported consumer combination (API 26). The producer side is GLES/EGL: mpv's
`context_android.c` calls `ANativeWindow_setBuffersGeometry` with the EGL
config's native visual, then `eglCreateWindowSurface`. Expect that visual to
be 8-8-8-8; if EGL reports RGBX, the imported `AHardwareBuffer` is
`R8G8B8X8_UNORM`, whose alpha is undefined after an external producer writes
it. Treat the video as opaque.

### 4.4 Handing the surface to mpv

Verified in upstream mpv (`video/out/android_common.c`): `--wid` on Android is
a Java **`Surface` jobject**, not an `ANativeWindow`.

1. `reader.window()?` → `ndk::native_window::NativeWindow`.
2. `unsafe { window.to_surface(env) }` (`ANativeWindow_toSurface`, API 26) →
   local `jobject`.
3. `env.new_global_ref(surface)`; keep it for the session.
4. Set mpv properties in this order, before `load`:
   `vo=gpu`, `gpu-context=android`, `hwdec=aimagereader`,
   `wid=<global_ref.as_raw() as i64>`.
5. mpv calls `ANativeWindow_fromSurface` at VO init, so the global ref must
   outlive the VO (and reconfiguration).

Changing `wid` while a VO is running does not switch surfaces. On a size or
session change: stop/unload the current file (or destroy the engine), recreate
the reader and Surface, set `wid`, then load again.

### 4.5 Import loop, fences and the image ring

Per UI tick (or a dedicated consumer thread with a cloned `WgpuContext`):

```rust
// SAFETY: the returned fence is handed to the importer, which waits on the
// GPU before anything samples the image.
let Ok(AcquireResult::Image((image, fence))) =
    unsafe { reader.acquire_latest_image_async() }
else { return; };
let buffer = image.hardware_buffer()?;                // borrowed AHardwareBuffer
let frame = HardwareBufferFrame::new(&buffer, fence)  // fence: Option<OwnedFd>
    .with_lease(Box::new(ImageLease(Some(image))));   // release drops the Image
match importer.import(frame)? {
    ImportedHardwareBuffer::Rgba(texture) => { /* register or replace */ }
    ImportedHardwareBuffer::Ycbcr420(_) => { /* fall back; GPUI cannot paint it */ }
}
```

`ndk::media::image_reader::Image` is `!Send`, but `HardwareBufferLease` requires
`Send` because the renderer may release from its own thread. Wrap it:

```rust
struct ImageLease(Option<ndk::media::image_reader::Image>);
// SAFETY: the lease owns the only reference and only ever drops it, which is
// `AImage_delete`; `AImageReader`/`AImage` are native objects safe to release
// from another thread, as `wgpu-external-frame`'s own buffer lease already
// relies on.
unsafe impl Send for ImageLease {}
impl HardwareBufferLease for ImageLease {
    fn presented(&mut self) {}
    fn release(self: Box<Self>) { drop(self); } // Image::drop -> AImage_delete
}
```

- **Acquire fence:** pass it to `HardwareBufferFrame::new`. The importer turns
  it into a Vulkan semaphore and makes the GPU wait; the CPU never waits.
  Dropping the fd without using it races the producer and can display a
  partially written frame. Submit the import on GPUI's queue before the frame
  that paints the texture; then queue ordering guarantees the acquire wait
  precedes sampling, with no CPU synchronization.
- **Release:** `HardwareBufferLease::release` runs after the GPU is done with
  the imported texture. Implement it by dropping the `ndk::Image`, whose
  `Drop` is `AImage_delete` (API 26). It runs on whichever thread drives
  `wgpu` (`poll`/`submit`), so it must not block; `AImage_delete` releases
  the buffer back to the reader without waiting on a fence we own.
- **Ring and backpressure:** `maxImages = 3` (or 4) is enough. Use
  `acquireLatestImageAsync` so a slow UI drops stale frames rather than
  displaying latency. If the UI is not showing the video, keep acquiring and
  deleting images; otherwise the GPU producer blocks in `eglSwapBuffers` once
  the ring fills, stalling mpv's render thread.
- **First frame vs later frames:** call `register_dynamic_texture` once per
  size/session, then `replace_texture` for every later frame and `present`.
  Use the imported `wgpu::Texture`'s own `width()`/`height()` for the GPUI
  size rather than the reader's nominal size, so driver padding cannot cause
  a mismatch. Recreate the handle when the size changes or the context is
  lost.

### 4.6 Colour and alpha

- The import is `Rgba8Unorm`, non-sRGB, exactly like GPUI's atlas
  (`Bgra8Unorm`). The shader samples raw stored values, so the video has the
  same colour treatment as existing `img()` content. No BGRA/RGBA swizzle is
  needed when the buffer really is `R8G8B8A8_UNORM`.
- mpv's GLES output is 8-bit RGBA (HDR is tone-mapped by mpv). Alpha is
  expected to be 1.0; if the driver hands back RGBX with undefined alpha,
  force the sprite opaque (or clear alpha in mpv) rather than relying on the
  `X` byte.
- If the imported buffer turns out to be YCbCr (for example a driver ignores
  the RGBA request, or `vo=mediacodec_embed` is used), `ImportedHardwareBuffer::Ycbcr420`
  cannot be painted by the wgpu sprite pipeline: `PrimitiveBatch::Surfaces`
  is a no-op in the wgpu renderer, and the sprite shader is RGBA-only. Detect
  this and fall back to `mediacodec-copy`. Adding a YCbCr conversion pass is a
  separate, larger task.

## 5. Wiring `leaf-media` (not implemented here)

1. **Root manifest (owner):** add
   `[patch.crates-io] gpui-fast-wgpu = { path = "vendor/gpui-fast-wgpu" }`.
   The fork declares its own `[workspace]`, so it does not need to join the
   main workspace; if Cargo still complains about workspace membership, add
   `vendor/gpui-fast-wgpu` to the root `exclude`. Confirm that
   `gpui-mobile` and `gpui-kit` resolve to the same patched `gpui-fast-wgpu`
   (they depend on 0.1.19).
2. **`crates/leaf-media` Android dependencies:**
   `gpui-wgpu = { package = "gpui-fast-wgpu", version = "0.1.19" }`,
   `wgpu-external-frame = "0.4.0"`, and
   `ndk = { version = "0.9", features = ["api-level-26"] }` (plus JNI access,
   already present in the host). Use `gpui_wgpu::wgpu` for the `wgpu` types so
   there is only one `wgpu` in the graph.
3. **Install the device hook once** before the first window
   (`gpui_wgpu::set_device_creation_hook(Some(android_ahb_device_hook))`).
   The hook falls back to `None` on GL or missing extensions; the renderer
   still starts, and video should then use the existing path.
4. **Session object:** own the `AImageReader`, its `ANativeWindow`, the global
   `Surface` ref and the `HardwareBufferImporter`. Set the mpv properties and
   `wid` before `load`. Stop/unload mpv before tearing any of it down.
5. **Frame consumption:** on each frame notification (or a paced tick), acquire
   the latest image, import it, and update the GPUI side
   (`register_dynamic_texture` / `replace_texture` + `present`). Paint with
   `WgpuDynamicTexture::paint` from the element's paint phase.
6. **Device loss:** `wgpu_context()` can be `None` while GPUI replaces a lost
   device. Drop the old `WgpuDynamicTexture`, wait for a new context, and
   register the next imported texture on it. `replace_texture`/`present` on a
   lost context return an error by design.

Sketch of the swap on the UI side:

```rust
// first frame
let ctx = gpui_wgpu::wgpu_context().context("no GPU context yet")?;
let target = ctx.register_dynamic_texture(texture, size)?; // size = AHB pixel size
// later frames
target.replace_texture(texture)?;
target.present(window)?;          // bumps version, requests redraw
// paint phase
target.paint(window, bounds)?;
```

## 6. Risks

| Risk | Impact | Mitigation |
| --- | --- | --- |
| GLES cannot render into an `ImageReader` surface on a given driver | no frames | Verify early on the Adreno 710 with a 10-line GLES clear; fall back to `vo=mediacodec_embed` + a different compositing route only if it genuinely fails |
| EGL visual is RGBX, alpha undefined | transparent/black video | Treat as opaque; force alpha in the shader or clear it; `frame.force_opaque()` is available on the imported frame |
| Driver ignores RGBA and yields NV12/YUV | import returns `Ycbcr420`, unpaintable | Detect and fall back to `mediacodec-copy`; YCbCr pass is a separate project |
| Producer backpressure | mpv render thread stalls when the ring fills | Use `maxImages=3`, `acquireLatestImageAsync`, always drain even when hidden |
| Acquire fence dropped | tearing / partially written frames | Always pass the fence fd to `HardwareBufferFrame`; never poll it on the CPU |
| Surface/global-ref lifetime | crash or use-after-free | One session per reader; stop mpv before `DeleteGlobalRef`/`AImageReader_delete`; never change `wid` mid-VO |
| Activity/window teardown | stale `wgpu` device and reader | Pause on background; on device loss drop and re-register from the new `WgpuContext` |
| Import cost on the UI thread | frame-time spikes | Import on a consumer thread with a cloned context (check `WgpuContext: Send`), or budget one import per frame |
| Bind-group churn | one new bind group per imported view | Bind-group cache retains 2 frames; acceptable at video rates; a ring of stable imported textures would remove it later |
| 16 KB page size (Android 15+) | new native code fails to load | No new `.so` from this patch; if libmpv is rebuilt, link with 16 KB max-page-size |
| LGPL libmpv | licensing | The bundled build is LGPL (`-Dgpl=false`); dynamic linking + the public libmpv API is unchanged. Keep notices/source offer and relink ability. AImageReader is NDK/system API |
| JNI missing at VO init | mpv cannot create the Android surface | Ensure the JavaVM is set (`av_jni_set_java_vm`, as media-kit does) before loading video |
| Fork hook forgotten | device lacks extensions; imports fail at runtime | Assert once at startup that `adapter.get_info().backend == Vulkan` and log the hook result; treat import errors as "fall back to software" |

## 7. Effort estimate

| Step | Estimate |
| --- | --- |
| Fork patch (hook + register/replace/present) + compile check | **done** (2–3 h) |
| Root patch wiring + `leaf-media` Android deps | 0.5 d |
| Device hook implementation + startup installation | 0.5 d |
| `AImageReader` / `ANativeWindow_toSurface` / global-ref / `wid` lifecycle | 1–2 d |
| Acquire/import/lease loop, fence handling, drain/backpressure | 1 d |
| GPUI entity integration, pacing, paint phase | 1 d |
| On-device bring-up (Adreno 710): format/alpha/EGL visual, resize, background, fallbacks | 2–4 d |
| Performance validation against the Flutter/media-kit reference | 1 d |
| **Total** | **~1.5–2.5 weeks for one engineer**, fork patch excluded |

## 8. Verified vs assumed

**Verified by reading source / headers / binaries**

- `gpui_wgpu::wgpu_context()` exists and returns `WgpuContext` with public
  `device`/`queue`; `note_gpu_context` is called from `WgpuRenderer::new`, and
  the Android host (`vendor/gpui-mobile/src/android/window.rs`) uses
  `WgpuRenderer::new`.
- `WgpuDynamicTexture` already samples through the ordinary sprite pipeline;
  `polychrome_bind_group` resolves dynamic ids first and uses the shared
  sampler; the polychrome shader has no channel-order assumption.
- `create_device` used only `Adapter::request_device`; wgpu 30 has no portable
  device-creation callback; `wgpu-external-frame` uses
  `wgpu::hal::vulkan::Adapter::open_with_callback`.
- `wgpu-external-frame 0.4.0` maps a `R8G8B8A8_UNORM` `AHardwareBuffer` to an
  aliasing `Rgba8Unorm` texture with `TEXTURE_BINDING | COPY_SRC`, submitted
  with an acquire semaphore from the fence fd.
- NDK 28 provides `AImageReader_newWithUsage` (API 26),
  `AImageReader_acquireNextImageAsync` (fence out), `AImage_getHardwareBuffer`,
  `AImage_delete`, and `ANativeWindow_toSurface` (API 26); the RGBA_8888 +
  `GPU_SAMPLED_IMAGE` consumer combination is documented as supported.
- The bundled `libmpv.so` was built with `-Dvulkan=disabled -Dlibplacebo=disabled`;
  it contains GL/EGL Android context code and `hwdec_aimagereader.c`.
- `--wid` on Android is a Java `Surface` jobject (upstream
  `video/out/android_common.c`).
- The fork compiles on Linux x86_64 with a capped `cargo check`.

**Assumed / needs on-device confirmation**

- GLES/EGL on the Adreno 710 can render into an `AImageReader` window created
  with `RGBA_8888 + GPU_SAMPLED_IMAGE`, and the EGL visual is RGBA8.
- `hwdec=aimagereader` with this prebuilt libmpv actually initializes and
  maps on the phone.
- The Vulkan driver exposes the three extensions + `samplerYcbcrConversion`
  and `wgpu-external-frame` imports cleanly on it.
- Alpha is 1.0 (or safely forceable) for the RGBX case.
- Zero-copy is faster than the current software path in practice.
- `WgpuContext` is `Send` enough for a consumer-thread import (not asserted by
  its API; keep the import on the UI thread first).

---

### Relevant paths

- Fork: `vendor/gpui-fast-wgpu/src/wgpu_context.rs`,
  `vendor/gpui-fast-wgpu/src/fast/dynamic_textures.rs`
- Existing GPUI dynamic-texture API:
  `~/.cargo/registry/src/index.crates.io-*/gpui-fast-0.1.19/src/fast/dynamic_textures.rs`
- Renderer dynamic-texture lookup:
  `vendor/gpui-fast-wgpu/src/fast/frame.rs` (`polychrome_bind_group`)
- Android renderer/context creation:
  `vendor/gpui-mobile/src/android/window.rs`
- Import crate: `~/.cargo/registry/src/index.crates.io-*/wgpu-external-frame-0.4.0/src/ahardware_buffer/`
- Bundled mpv: `android/gradle/app/src/main/jniLibs/arm64-v8a/libmpv.so`

---

## Spike attempts

### 2026-11-29 — libmpv → AImageReader probe (implemented, not yet run on the phone)

This attempt was narrower than the pipeline above: prove on-device that libmpv
hardware-decodes with `vo=gpu`/`gpu-context=android` and writes frames into an
NDK `AImageReader` Surface, and that acquiring an `AImage` exposes an
`AHardwareBuffer`. Nothing was wired to GPUI.

Implementation (Android-only, inert unless `zerocopy_spike::ENABLED` is true):

- `crates/leaf-media/src/zerocopy_spike.rs` creates
  `AImageReader_newWithUsage(1920, 1080, AIMAGE_FORMAT_RGBA_8888,
  GPU_COLOR_OUTPUT | GPU_SAMPLED_IMAGE, 3)`, turns its window into a Java
  `Surface` with `ANativeWindow_toSurface`, keeps the `Surface` as a JNI
  **global** reference, and passes the global's raw pointer as mpv `wid`.
- It calls `av_jni_set_java_vm` (exported by the bundled `libmpv.so`, verified
  with `nm -D`) before `mpv_initialize`, using the process `JavaVM` the host
  already captures at `nativeStart` (`JavaVM::singleton()`).
- `VideoPlayer::new` takes this path when enabled; mpv is built with exactly
  `vo=gpu`, `gpu-context=android`, `gpu-api=opengl`, `hwdec=mediacodec`,
  `wid=<Surface global>`, `keep-open=yes`, `ao=opensles`,
  `video-timing-offset=0`, plus the usual cache options. There is no software
  render context and no render worker.
- Frames are drained by `AImageReader_acquireLatestImage` from the existing
  8 ms video poll (non-blocking; `NO_BUFFER_AVAILABLE` when idle). Each image
  is logged with dimensions, format, whether `AImage_getHardwareBuffer`
  succeeds, and the buffer descriptor; it is dropped immediately to recycle
  the 3-buffer ring. `hwdec-current`, `hwdec-interop`, `vo-configured` and
  `estimated-vf-fps` are logged once a second, and every new session logs the
  read-back of each mpv option.

Plan corrections this used: `hwdec=aimagereader` is not a valid value
(`hwdec=mediacodec` + `vo=gpu` + `gpu-context=android` selects the interop);
`gpu-context=android` is GLES/EGL and needs no Vulkan/libplacebo;
`av_jni_set_java_vm` must run before mpv initialises; and
`AImageReader_newWithUsage` with `GPU_COLOR_OUTPUT` is required (plain
`AImageReader_new` uses CPU-read flags).

Built and checked without the phone: capped `cargo ndk --platform 26 -t
arm64-v8a check -p leafbooru-android`, `cargo check -p leafbooru-app`, Gradle
`:app:compileDebugJavaWithJavac`, the arm64 release `cargo ndk ... build` (the
link resolves `av_jni_set_java_vm` against `libmpv.so`), and `assembleDebug`.
APK: `android/gradle/app/build/outputs/apk/debug/app-debug.apk`.

Still unverified until it runs on the phone: whether the Adreno 710 EGL can
render into an `AImageReader` created with `RGBA_8888 + GPU_COLOR_OUTPUT`,
whether the `aimagereader` interop initialises with this prebuilt `libmpv.so`,
the effective `hwdec-current`/`hwdec-interop`, the `AHardwareBuffer`
format/usage, and whether switching between 3+ videos re-initialises cleanly
(mpv-android#966).

## Strategy: one texture seam, OS-specific producers (2026-11-29)

Zero-copy is not one cross-platform path — wgpu has no portable external-texture
import — so the plan is *one clean GPUI texture interface* with OS-specific
plumbing underneath, and zero-copy only where the bottleneck is real.

| Platform | Ship-today | True zero-copy |
| --- | --- | --- |
| Android | event-driven hardware decode + NV12 upload + WGSL YUV→RGB (1080p60 fine, dies at 4K60) | `hwdec=mediacodec` + `vo=gpu`/`gpu-context=android` → `AImageReader` → `wgpu-external-frame` → GPUI texture |
| Windows | `hwdec=d3d11va-copy` + NV12 + WGSL | libmpv ANGLE/D3D11 shared handle → DXGI → `wgpu-external-frame` |
| Linux | `hwdec=vaapi-copy` + NV12 + WGSL | libmpv EGL/VAAPI → DMA-BUF fd → `wgpu-external-frame` |

Order of work:

1. Keep the small `gpui-fast-wgpu` hook — a `wgpu::Texture` from outside must be
   paintable, and `Rgba8Unorm` must be accepted (GPUI's own textures are
   `Bgra8Unorm`; an imported AHB arrives `Rgba8Unorm`).
2. Android zero-copy first (memory bandwidth and battery).
3. Desktop stays on the CPU/NV12 upload path until a measurement says otherwise;
   `render_sw` + full-frame upload is the same structural cost there.
4. If `hwdec_aimagereader` fails the 3-video switch test (mpv-android#966), do
   **not** fight libmpv 0.36: keep libmpv on desktop and replace only Android's
   producer with `MediaCodec`/`Media3` feeding the same `AImageReader` →
   `wgpu-external-frame` seam.

Gate: Stage-1 numbers (fps/drops/`frame ms · upload ms`) decide whether the fork
earns its maintenance; the spike decides whether libmpv can feed it at all.
