# Android present cost on Adreno 710 — round 3: render scaling, producer throttling, and cross-vendor policy

Date: 2026-11-27. Read-only research; no project code changed, no app launched or killed, no input sent,
no install. Device: Xiaomi 2312DRA50G, Android 16 / SDK 36, 120 Hz, Adreno 710. Shell: GPUI CE 0.3.0
(`gpui_ce_mobile` + `gpui_ce_wgpu`) on wgpu 29.0.4 (Vulkan), host-driven `SurfaceView` Activity.
Predecessors: `docs/14-ANDROID-FPS-RESEARCH.md`, `docs/15-ANDROID-FPS-ROUND2.md`.

## 0. Executive summary

Three findings change the previous picture.

1. **The 17x "superlinear" result is confounded by the logical viewport.** The 610×1356 test was not a
   pure 4x-pixel experiment. Android density is 480 dpi, so the display scale factor is 3.0. The full
   surface is 1220×2712 physical = 406.7×904 logical; the half surface is 610×1356 = 203.3×452 logical.
   `waterfall_layout` chooses `ceil(width / (280 + 4))` columns (`core/src/layout.rs:29`), so the grid
   went from **2 columns to 1 column** and the visible height halved. That is roughly **4x fewer visible
   tiles** and 4x fewer pixels: about **16x less work**, which matches the observed ~17x drop in present
   time. The test therefore does not prove a superlinear Adreno swapchain cliff. It must be redone with
   the scale factor compensated and the scene held fixed.

2. **The 26 ms present is the Android BufferQueue producer throttle, not the compositor.** AOSP
   `BufferQueueProducer::queueBuffer` waits on the **previous buffer's acquire fence** for EGL/Vulkan
   producers:
   `lastQueuedFence->waitForever("Throttling EGL Production")`. That fence is signalled when the app's
   GPU finishes rendering the previous buffer. The NDK documents the same behaviour: by default
   `vkPresentKHR()` "stalls the CPU until the GPU is done processing the previous frame", and API 37 adds
   `ANativeWindow_setProducerThrottlingEnabled(false)` to disable it. Filament merged exactly this fix
   (`google/filament#9381`, "This allows vkPresentKHR to not block"). So the phase timer labelled
   "present" is currently a **GPU-completion proxy**, not a compositor cost.

3. **Compensated render scaling is legitimate and cross-vendor, but it is a tradeoff, not a root-cause
   fix.** Unity URP Render Scale, Unreal Screen Percentage, and Godot resolution scaling all render
   below native and upscale; Android additionally documents
   `ANativeWindow_setBuffersGeometry` as "the buffers ... will be scaled to match [the window] size when
   compositing". On Android the cheapest variant is a smaller native buffer scaled by the compositor;
   the variant in the question (render offscreen at low resolution, blit into a full-size swapchain) is
   also standard and is the more predictable cross-vendor option. But if a *trivial* full-size scene is
   fast, the 26 ms is a content/renderer bug and scaling would hide it. Run the attribution experiments
   in §5 before making scaling the primary fix.

Recommendation in one line: **do not implement a naive swapchain shrink and do not ship scaling on the
strength of the 17x number; implement a compensated, auto/performance render-scale path as the portable
fallback, but first run the fixed-scene scale sweep, the trivial-scene test, and a GPU-time measurement.
Add the producer-throttle disable via `dlsym` (API 37+, no-op below), keep the swapchain minimal, test
RGBA vs BGRA, and verify `preTransform`.**

## 1. Device facts measured today (read-only)

| Item | Value |
|---|---|
| Model / OS | 2312DRA50G, Android 16, SDK 36 (`ro.build.version.sdk=36`, codename `REL`) |
| GPU | Adreno 710 (`gpu_model=Adreno710v1`), driver `Qualcomm Technologies Inc. Adreno Vulkan Driver`, driver version 2150002787 |
| Panel | 1220×2712, 120 Hz active mode, 90/60 modes also available |
| SF pacesetter | `dumpsys SurfaceFlinger --latency` = **8,333,333 ns** (120 Hz) |
| Display policy | `primaryRanges`/`appRequestRanges` = 120–120 Hz after the later dump; `FrameRateOverrides=none`; `GameFrameRateOverrides` only for other UIDs |
| App layer | `SurfaceView[...](BLAST)`, display frame 1220×2712, `geomBufferSize=[0 0 1220 2712]`, `default-size=[1220x2712]`, `default-format=1` (RGBA_8888), `transform-hint=00`, `requestedFrameRate {120.00 Hz ExactOrMultiple}` |
| Layer state | `composition type=DEVICE` (HWC, not GPU client composition), `isOpaque=true`, `blend=NONE`, `dataspace=V0_SRGB (142671872)` |
| HWC | `--hwclayers` shows the app layer as `DEVICE`, 120.00 ExactOrMultiple, OnlySeamless, focused |
| Vulkan extensions | `VK_KHR_incremental_present`, `VK_KHR_shared_presentable_image`, `VK_GOOGLE_display_timing`, `VK_EXT_swapchain_maintenance1`, `VK_EXT_fragment_density_map(2)`, `VK_KHR_fragment_shading_rate`, `VK_QCOM_render_pass_transform`, `VK_QCOM_render_pass_store_ops`, `VK_QCOM_render_pass_shader_resolve`, `VK_QCOM_rotated_copy_commands`, `VK_EXT_surface_maintenance1`, `VK_EXT_swapchain_colorspace` |
| Not offered | `VK_EXT_image_compression_control`, `VK_EXT_image_compression_control_swapchain`, `VK_KHR_present_wait`, `VK_KHR_present_id`, `VK_EXT_full_screen_exclusive` |
| Timestamps | `timestampComputeAndGraphics=1`, `timestampPeriod=52.083332 ns`, `timestampValidBits=48` |
| GPU sysfs | `/sys/class/kgsl/kgsl-3d0/*` is root-only (`Permission denied`); no GPU clock/busy read without root or a perfetto/AGI trace |

Phase-log observations from this session (the app was on screen; the panel later went off, so treat the
last rows as idle/screen-off):

```
draw phases: frames=8  acquire=0.2ms render=1.3ms present=20.2ms
draw phases: frames=8  acquire=0.2ms render=1.5ms present=14.5ms
draw phases: frames=8  acquire=0.2ms render=1.4ms present=0.7ms
draw phases: frames=8  acquire=0.3ms render=2.2ms present=11.2ms
draw phases: frames=8  acquire=0.4ms render=2.5ms present=11.2ms
```

Two things follow. (a) The same full-size swapchain can present in **0.6–1.1 ms**, so there is no fixed
~26 ms full-size compositor penalty. (b) Present time varies with the frame being drawn (static vs
animated/loading), which is consistent with the producer-throttle mechanism. The earlier active-scroll
samples were ~26 ms.

Anomaly worth a dedicated capture, not a conclusion: at idle, `dumpsys SurfaceFlinger --latency <layer>`
showed actual present 60–115 ms after the desired timestamp, and `--frametimeline -jank` classified a
frame as `Display HAL, App Deadline Missed, Buffer Stuffing`. That may be idle/screen-off behaviour, a
vendor display-feature path, or a real SF/HWC delay. It does not distinguish app GPU from display HAL;
capture it during a screen-on scroll with a correlated GPU trace before acting on it.

## 2. Q1 — Is "render offscreen at lower resolution and upscale" standard on Android?

**Yes. It is a normal, widely used technique, not a hack.** It is usually called *render scale*,
*resolution scaling*, or *dynamic resolution*.

Primary evidence:

- **Unity URP Render Scale**: "This slider scales the render target resolution ... Use this when you want
  to render at a smaller resolution for performance reasons or to upscale rendering to improve quality."
  "Unity performs upscaling when the Render Scale value is less than 1.0." UI stays at native resolution.
  <https://docs.unity.com/en-us/engine/6000.0/manual/render-pipelines/universal-render-pipeline/urp-reference/universalrp-asset>
- **Unreal Screen Percentage**: "Screen Percentage is a resolution scaling technique" that can "render a
  lower or higher resolution image than what is actually being presented"; primary scaling is "rendering
  a frame at a lower resolution and then upscaling it before the user interface (UI) is drawn." TAAU
  combines temporal AA and upscaling.
  <https://dev.epicgames.com/documentation/en-us/unreal-engine/screen-percentage-with-temporal-upscale-in-unreal-engine>
- **Godot resolution scaling**: below 1.0 Godot "renders the 3D scene with fewer pixels and enlarges the
  result afterward"; bilinear scaling and FSR1 are offered; it "can improve performance significantly"
  when the GPU is the limit.
  <https://docs.godotengine.org/en/stable/tutorials/3d/resolution_scaling.html>
- **Android native buffer scaling**: `ANativeWindow_setBuffersGeometry` changes "the number of pixels in
  the buffers, not the dimensions of the window on screen. If these are different than the window's
  physical size, then its buffer will be scaled to match that size when compositing it to the screen."
  AOSP implements it as `native_window_set_buffers_format` + `set_buffers_user_dimensions` +
  `set_scaling_mode(SCALE_TO_WINDOW)`.
  <https://developer.android.com/ndk/reference/group/a-native-window#group___a_native_window_1ga155e5218b14386baed6cb833e5842108>
- **Android Frame Pacing** documents the display queue as "typically of size 2" and says a full queue
  blocks "the game loop (or at least the rendering thread) ... by an OpenGL or Vulkan call", which is the
  back-pressure our present timer observes.
  <https://developer.android.com/games/sdk/frame-pacing>

There are two legitimate Android variants:

| Variant | How | Upscaler | Tradeoff |
|---|---|---|---|
| A. Smaller native buffer | `ANativeWindow_setBuffersGeometry(w*s, h*s, RGBA_8888)` (or `SurfaceHolder.setFixedSize`), then create/configure the swapchain at that extent; compensate the logical scale factor | SurfaceFlinger/HWC/DPU | No app-side full-screen blit; upscale quality/performance is vendor HWC-dependent; changes swapchain extent and may interact with WSI/pre-rotation |
| B. Full-size swapchain + offscreen target | Render the scene into an `Rgba8Unorm` texture at `w*s, h*s`, then draw one full-screen textured quad into the native swapchain | App shader (bilinear/FSR/etc.) | Predictable across vendors; costs one full-screen pass and its bandwidth; no change to the platform window/scale factor |

For GPUI, B is the more portable change: the platform window, scale factor, and compositor path stay
exactly as they are, and only the renderer's scene target changes. A is cheaper in GPU bandwidth but
depends on vendor HWC scaling and requires careful scale-factor compensation. Neither is a substitute
for finding out why a 3.3 MP UI needs 26 ms.

Better or complementary alternatives:

- **Fix the content first.** 26 ms for ~12–20 image tiles on a 3.3 MP target is high. Overdraw, large
  uncompressed thumbnails, a full-size path/filter intermediate, or per-tile atlas uploads can dominate.
  See §5 E2–E4.
- **Producer-throttle disable** (API 37+): removes the *serialization* of present behind the previous
  frame's GPU work. It does not reduce GPU work, but it can improve CPU/GPU overlap and latency. It is
  generic AOSP, not Adreno-specific. See §3.
- **VRS / fragment density** (`VK_EXT_fragment_density_map`, `VK_KHR_fragment_shading_rate`): both are
  offered by this Adreno 710. They lower shading rate without changing geometry or swapchain size. wgpu
  29 does not expose them, and support on Mali/PowerVR/MediaTek is not universal, so treat them as a
  vendor-specific optimization, not the portable default. See §7.
- **Native buffer geometry scaling** (A) can be cheaper than an app-side blit because the compositor
  already reads the layer to scan it out; it is the Android-idiomatic "dynamic resolution" mechanism.

## 3. Q2 / Q5 — What the 26 ms actually is

### 3.1 The mechanism: producer throttling on the previous buffer's GPU fence

AOSP `frameworks/native/libs/gui/BufferQueueProducer.cpp` (`queueBuffer`, main branch):

```cpp
lastQueuedFence = std::move(mLastQueueBufferFence);
mLastQueueBufferFence = std::move(acquireFence);
...
if (connectedApi == NATIVE_WINDOW_API_EGL && enableEglCpuThrottling) {
    // Waiting here allows for two full buffers to be queued but not a
    // third. In the event that frames take varying time, this makes a
    // small trade-off in favor of latency rather than throughput.
    lastQueuedFence->waitForever("Throttling EGL Production");
}
```

`acquireFence` is the fence the producer attaches to the buffer it is queueing; it is signalled when the
producer's GPU has finished writing that buffer. `lastQueuedFence` is therefore the *previous* buffer's
GPU-completion fence. The producer thread blocks in `queueBuffer` until the previous frame's GPU work is
done. The Android Vulkan WSI calls `queueBuffer` inside `vkQueuePresentKHR`; that is why the app sees the
stall inside `vkQueuePresentKHR`.

The NDK reference for `ANativeWindow_setProducerThrottlingEnabled` states the behaviour and the fix:

> "By default Vulkan and EGL producers are CPU throttled when they queue a buffer and the consumer is
> still processing the previous buffer. In practice, it means that eglSwapBuffers() or vkPresentKHR()
> calls will stall the CPU until the GPU is done processing the previous frame. This API allows to
> disable this throttling while queueing a buffer. While the default is to have throttling enabled, the
> more correct and efficient behavior is to have it disabled. ... If the CPU produces frames faster than
> the GPU, natural throttling will happen when a buffer is dequeued ..."
> — <https://developer.android.com/ndk/reference/group/a-native-window> (`ANativeWindow_setProducerThrottlingEnabled`, API 37)

The AOSP gate is on `NATIVE_WINDOW_API_EGL`; the NDK text explicitly covers Vulkan. The Android WSI in
practice connects through the producer path the NDK describes. The exact `connectedApi` value used by the
Adreno driver is not observable without an instrumented driver, so mark that detail unverified; the
observable behaviour (present time tracks GPU work) matches the documented Vulkan behaviour.

**Filament** merged the workaround on 2025-10-30 (`google/filament#9381`, "Disable producer throttling on
Vulkan"). It `dlopen`s `libnativewindow.so`, resolves
`ANativeWindow_setProducerThrottlingEnabled`/`ANativeWindow_isProducerThrottlingEnabled` with `dlsym`,
and calls `setProducerThrottlingEnabled(static_cast<ANativeWindow*>(nativeWindow), false)` before
swapchain creation when the symbol exists. The PR body is one line: "This allows vkPresentKHR to not
block." This is the pattern the app should copy: symbol-gated, no hard API-level branch, no-op on older
devices.

On this device the symbol is **absent**: `libnativewindow.so` and `libandroid.so` export
`ANativeWindow_setBuffersGeometry`/`setBuffersDataSpace` but not `setProducerThrottlingEnabled`, and the
device is SDK 36 (API 37 is newer). So the API-37 fix cannot be used here; it should still be added for
future devices, and for this device the options are a separate present thread, more swapchain images, or
reducing GPU work.

### 3.2 Why the 17x result is not a driver cliff

The 610×1356 test changed both resolution and scene size:

| Quantity | 1220×2712 | 610×1356 |
|---|---|---|
| Physical pixels | 3.31 MP | 0.827 MP (4x fewer) |
| Logical width at scale 3.0 | 406.7 | 203.3 |
| `waterfall_layout` columns (`ceil(w/284)`) | 2 | 1 |
| Logical visible height | 904 | 452 |
| Approx. visible tiles | 2 × N | 1 × N/2 (about 4x fewer) |
| Approx. work | 1 | 1/16 |
| Observed present | ~26 ms | ~1.5 ms (17x lower) |

The observed 17x is almost exactly the product of 4x fewer pixels and ~4x less scene. It is not evidence
that a 4x pixel increase costs 17x. The true relationship could still be slightly superlinear (GPU
frequency, tile-memory spill, binning/direct mode), but the existing data cannot show it. A proper test
holds the fixture, query, tile count, and logical viewport fixed while changing only the render target
size.

A large *texture* being sampled quickly does not contradict a slow swapchain. A sampled texture is
read-only, its filtering is pipelined and asynchronous, and it does not participate in the display
queue. A swapchain image is a write target whose completion is serialized by the producer throttle and
then consumed by the display pipeline; a 3.3 MP write target plus a 26 ms GPU-completion wait is a
different path from reading a 4K texture. That is why "the GPU handles larger textures fine" and "the
swapchain present is slow" can both be true.

### 3.3 Swapchain and surface state in the current code

`vendor/gpui_ce_wgpu/src/wgpu_renderer/target.rs`:

| Field | Current value | Notes |
|---|---|---|
| `format` | `Bgra8Unorm` first, then `Rgba8Unorm`, then first non-sRGB | The chosen format is not logged. The layer's `default-format=1` is RGBA_8888; the actual VkFormat is unverified. |
| `usage` | `RENDER_ATTACHMENT` | Minimal; good for preserving compression. |
| `present_mode` | Android: `Mailbox` if offered, else `Immediate`, else `Fifo` | Driver offers Mailbox/Fifo; Mailbox is in use. |
| `desired_maximum_frame_latency` | 2 | `minImageCount = 3` in wgpu-hal. |
| `alpha_mode` | `Opaque` for a non-transparent window | Layer `isOpaque=true`, `blend=NONE`; correct. |
| `view_formats` | empty | Good: non-empty sets `MUTABLE_FORMAT`, which can disable vendor compression. |
| Clear colour | `TRANSPARENT` on Android even when `transparent=false` (`target.rs:289-299`) | Ignored because alpha mode is Opaque; the layer is opaque. Keep an eye on it if alpha mode ever changes. |

`vendor/wgpu-hal/src/vulkan/swapchain/native.rs` (`create_swapchain`):

| Field | Current value | Notes |
|---|---|---|
| `image_colour_space` | `SRGB_NONLINEAR` for 8-bit | Matches layer `V0_SRGB`. |
| `image_format` | mapped from wgpu format | BGRA/RGBA; see above. |
| `image_extent` | `config.extent` | Full 1220×2712. |
| `image_usage` | `RENDER_ATTACHMENT` | Minimal. |
| `image_sharing_mode` | `EXCLUSIVE` | Normal. |
| `pre_transform` | **`IDENTITY` hardcoded** | Android pre-rotation docs say match `currentTransform`; wgpu does not. Verify whether this surface reports IDENTITY. |
| `composite_alpha` | mapped from wgpu | Opaque → `VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR`. |
| `present_mode` | mapped from wgpu | Mailbox → `VK_PRESENT_MODE_MAILBOX_KHR`. |
| `clipped` | `true` | Normal. |
| `min_image_count` | `maximum_frame_latency + 1` | 3. |
| `old_swapchain` | handled | Normal. |

The current `vendor/wgpu-hal` also already has the Windows-only acquire-fence behaviour (the Android
post-acquire `vkWaitForFences` is gone), consistent with the 0.1–0.4 ms acquire times. The acquire path is
not the 26 ms.

### 3.4 Format, sRGB, alpha, UBWC, and surface buffers

- **sRGB / 10-bit.** The surface is 8-bit non-sRGB (`Bgra8Unorm` or `Rgba8Unorm`) with
  `SRGB_NONLINEAR`. Switching to an `*Srgb` format would require the shaders to output linear values and
  would change colour; switching to 10-bit (`Rgb10a2Unorm`) adds bandwidth and may disable compression.
  Neither is justified by the present cost. Keep 8-bit non-sRGB unless the UI is made colour-managed.
- **Alpha.** `CompositeAlphaMode::Opaque` is correct; the layer dump confirms `isOpaque=true`,
  `blend=NONE`, `DEVICE` composition. A translucent/`Inherit` swapchain would force blending and possibly
  client composition; do not change it.
- **UBWC.** The earlier round's dumpsys reported the SurfaceView buffer as `RGBA_8888_UBWC` (compressed).
  Today's dump shows `default-format=1` (RGBA_8888) and `dataspace=V0_SRGB`, but not the UBWC suffix; the
  device offers no `VK_EXT_image_compression_control`, so the app cannot query or force it. UBWC is
  transparent to Vulkan; the practical rules are: keep `view_formats` empty, keep `imageUsage` minimal
  (no `COPY_SRC`/`STORAGE`/`TRANSFER_DST` on the swapchain), use an 8-bit format the display path
  supports, and do not assume compression. A screenshot path should use a separate offscreen texture,
  not `COPY_SRC` on the swapchain.
- **BGRA vs RGBA.** wgpu prefers BGRA because desktop swapchains are BGRA. Android's HAL default is
  RGBA_8888 (`default-format=1`), and the layer dump is consistent with RGBA. Whether the WSI maps BGRA
  onto an RGBA/UBWC allocation or allocates BGRA is driver-specific. A cheap A/B is to prefer
  `Rgba8Unorm` first on Android and compare present/GPU time and colour output. This is a cross-vendor
  experiment, not an Adreno-only hack.
- **SurfaceView default format.** AOSP `SurfaceView` initialises `mRequestedFormat = PixelFormat.RGB_565`
  and `SurfaceHolder.setFormat(PixelFormat.OPAQUE)` maps to `RGB_565`. The app never calls `setFormat`, so
  the Java-side default is 16-bit; the layer dump shows RGBA_8888, which means the Vulkan WSI (or the
  graphics producer) overrides it. Setting `holder.setFormat(PixelFormat.RGBA_8888)` explicitly is cheap
  insurance and makes the intent clear. `setBuffersDataSpace`/`setBuffersTransform` are available from
  native code; the WSI already sets the data space to `V0_SRGB` for `SRGB_NONLINEAR`.
- **`preTransform`.** wgpu hardcodes `IDENTITY`. The Android pre-rotation guide is explicit: set
  `preTransform` to `surfaceCapabilities.currentTransform` and rotate in clip space; otherwise "the
  Android Compositor" may do the rotation, with 1–3 ms preemption and extra GPU pressure measured on
  Pixel 4XL. This surface's layer dump shows `geomLayerTransform (ROT_0)` and a 1220×2712 display frame,
  so `currentTransform` is probably IDENTITY, but the odd `bounds={0,0,2712,1220}` in the layer dump is a
  reminder to log it rather than assume. If it is not IDENTITY, this is a general wgpu limitation, not an
  Adreno bug; fix it by matching `currentTransform` (and applying the rotation), or accept the compositor
  rotation.

### 3.5 Adreno-specific pathologies, rated

| Hypothesis | Status |
|---|---|
| Producer throttling blocks `vkPresentKHR` on the previous GPU frame | **Verified mechanism** (AOSP + NDK + Filament); not Adreno-specific |
| Large swapchain forces GPU frequency/power to a lower OPP, making time superlinear | **Unverified**; plausible but the 17x is already explained by the scene-size confound. Needs `power/gpu_frequency` (perfetto) or AGI; GPU sysfs is root-only here |
| Binning vs direct rendering cliff at large render-target sizes | **Unverified**; Filament says "Adreno GPUs automatically decide whether to be direct or bin" and "direct ... means the GPU could do all its work in a single tile", not necessarily a slow path. No public numeric threshold found |
| UBWC disabled by a particular format/usage | **Unverified on this device**; no `VK_EXT_image_compression_control`. Keep usage minimal; A/B formats |
| MSAA resolve implicit in WSI | **Not applicable**: path MSAA is forced to 1 on Android (`settings.rs`), and the swapchain is not multisampled |
| Per-frame full-target clear is the cost | **Unlikely**: a 3.3 MP clear is small; but a full-size path/filter intermediate would add a clear + composite. Check `uses_path_target`/`uses_offscreen_target` |
| `VK_EXT_full_screen_exclusive` | **Not applicable on Android** |
| "Present wait" | No `VK_KHR_present_wait` on this device; `VK_GOOGLE_display_timing` is present, but wgpu 29 only exposes a feature flag and the hal's `next_present_time` field; using it for throughput is not the lever |

## 4. Q3 — Public reports and what fixed them

Public data is thin. No credible Adreno 710 / 1440p-class Vulkan swapchain benchmark was found; the
reports below are the closest, with confidence marked.

| Source | Finding | Fix / outcome | Confidence |
|---|---|---|---|
| `google/filament#9381` (merged 2025-10-30) | Producer throttling makes `vkPresentKHR` block on Android | `dlsym` `ANativeWindow_setProducerThrottlingEnabled` from `libnativewindow.so`, call `false` before swapchain creation; "This allows vkPresentKHR to not block" | High (established engine, merged code) |
| AOSP `BufferQueueProducer.cpp` + NDK API 37 docs | The block is a wait on the previous buffer's acquire fence; Vulkan and EGL producers are throttled by default | API 37 disable; below API 37, no public control | High (primary source) |
| Android Frame Pacing | Display queue is "typically of size 2"; a full queue blocks the render thread in GL/Vulkan | Swappy uses presentation timestamps and sync fences to inject waits and pipeline CPU/GPU | High (Android docs) |
| `gfx-rs/wgpu#9937`, `#11101` | Minimal acquire/clear/present loop is tens of µs on desktop; "Fifo hides all of it because the vsync wait swallows it" | Not a 26 ms issue; wgpu 29→30 is not the fix | High (wgpu maintainers) |
| `gfx-rs/wgpu#8769` | Mali-G76/API 31 crash from `vkWaitForFences` after acquire | `wait_all = true`; the Android fence wait was later removed for non-Windows | High (wgpu issue/PR) |
| `godotengine/godot#125683` | Adreno 710, Android 16: rare one-frame 3D corruption under GPU stress/heat/low battery; MSAA off, scaling, FSR, V-Sync/Mailbox, Swappy off, `max_fps 30`, queue size 1 did not remove it | No fix; not a present-throughput report, but confirms Adreno 710 driver sensitivity | Medium (real engine issue, no perf numbers) |
| `orktes/jsui#354` | Adreno 610: Vulkan 36–42 fps vs GL 53; "acquire + present 20–29 ms, blocking the main thread"; GL "8 ms swap on a separate present thread" | Separate present thread / GL path helped; low-end device, not 1440p | Low–medium (small project, report not benchmark) |
| `Droid-Deck/DroidDeck#2768` | Adreno 830: `syncdraw` roughly halves FPS; `sysmem`/`flushall`/`noubwc` combinations change behaviour | Driver workarounds; AI-authored report | Low |
| `Droid-Deck/DroidDeck#2209` | Adreno 740 foldable: black frames, "UBWC-related"; lowering swapchain image count reduced but did not eliminate | No clean fix | Low |
| `Kopuz-org/kopuz#874` (from docs/15) | Adreno: each buffer-to-image copy allocates kernel memory; 20–50 ms first fling frames | Batch atlas uploads per frame; "60 fps" claim | Low (single AI-authored PR) |
| Android pre-rotation guide | Compositor rotation costs 1–3 ms frametime hits and extra GPU pressure on Pixel 4XL | Match `preTransform` to `currentTransform`; app-side rotation | High (Android docs) |

No public report of a Mali/PowerVR/MediaTek equivalent of a 17x superlinear present cliff was found. The
mechanism that produces present stalls when GPU-bound (AOSP producer throttling) is generic, so the same
symptom is expected on any vendor when the GPU cannot keep up; it is not Adreno-specific.

Searches of Flutter Impeller, Skia Graphite, SDL, ash, and the Android NDK Vulkan samples did not yield
an Adreno 1440p-class present benchmark either. Mesa/freedreno (Turnip) is a different userspace driver
from the proprietary Adreno driver and is not a proxy for its WSI behaviour; it is useful only as a
cross-check for generic Vulkan/tile-based mechanisms.

## 5. Q4 — Ranked experiments and exact tunables

Cost is "what it takes to get an answer", not novelty. E1–E4 are the pivot; do them before committing to
a render-scale implementation.

| # | Experiment | Exact lever | Expected signal | How to verify | Vendor scope |
|---|---|---|---|---|---|
| E1 | **Fixed-scene compensated scale sweep** | Render the same fixture/query and same visible tile count into offscreen targets at s = 1.0, 0.85, 0.75, 0.67, 0.5, then blit to the 1220×2712 swapchain; keep the logical viewport/scale factor fixed | Present/GPU time falls ~s² if GPU-bound; a step reveals a real cliff. The current 17x should collapse toward ~4x at s=0.5 | `gpui-android` phase logs; `dumpsys SurfaceFlinger --latency`; `--frametimeline -jank` | General |
| E2 | **Trivial scene at full size** | Clear + one full-screen textured quad (or the existing scene with images/overlays/spinner disabled) | <2 ms → the 26 ms is content; ~26 ms → it is the present/driver path | Phase logs; GPU timestamp query if available | General |
| E3 | **Content bisection** | Toggle images off, overlay/glyph off, rounded/clip off, spinner off; log `pending_uploads.len()`, visible tile count, texture sizes, `uses_path_target`/`uses_offscreen_target` | Linear drop with images/overdraw/upload count identifies the cost | Phase logs + per-frame counters | General |
| E4 | **GPU time vs present time** | `wgpu::QuerySet` (`QueryType::Timestamp`, `Features::TIMESTAMP_QUERY`), `CommandEncoder::write_timestamp` at frame begin/end; resolve to a buffer, map, log. Adreno supports timestamps (`timestampPeriod=52.083332 ns`) | GPU ms ≈ present → producer throttle/GPU-bound; GPU ms ≪ present → present/compositor/format | Same build as E1/E2; correlate with present | General (timestamp support varies; fall back to offscreen fence) |
| E5 | **Producer-throttle disable** | `dlopen("libnativewindow.so")`, `dlsym("ANativeWindow_setProducerThrottlingEnabled")`, call with `false` after surface creation; log `isProducerThrottlingEnabled` before/after. API 37+; symbol-gated like Filament | Present drops toward 0; acquire may rise; fps improves only if CPU/GPU overlap was the limit | Phase logs; `dumpsys`; compare fps | General AOSP; no-op below API 37 |
| E6 | **Separate present thread** | Move `frame.present()` off the render thread (dedicated thread/queue) | CPU/GPU overlap; small gain if GPU-bound, larger if present serialization was the limit | Per-thread timing; fps | General |
| E7 | **Image count / present mode** | `desired_maximum_frame_latency` 2 vs 3 (3 → 4 images if `maxImageCount` allows); `Mailbox` vs `Fifo` vs `Immediate`; log `SurfaceCapabilities` | Likely no change because the throttle waits on the previous fence regardless of image count; useful to rule out | Phase logs | General; Mailbox/Immediate not guaranteed |
| E8 | **Format A/B** | Prefer `Rgba8Unorm` first on Android; log the chosen format; compare present/GPU and colours | If BGRA causes a swizzle or disables compression, RGBA is faster; otherwise keep BGRA | Layer `default-format`; phase logs; a known-colour UI screenshot | General; caps-dependent |
| E9 | **Compression-preserving swapchain** | Keep `view_formats=[]`, `usage=RENDER_ATTACHMENT`; do not add `COPY_SRC`/`STORAGE`; inspect UBWC/AFBC/PVRIC via vendor tools | Adding usage/view formats that disable compression increases bandwidth/present | `dumpsys`, vendor GPU tool; A/B | Vendor compression; rule is general |
| E10 | **`preTransform` / rotation** | Log `surfaceCapabilities.currentTransform`; if not IDENTITY, patch wgpu-hal to match it and apply the clip-space rotation (or use `ANativeWindow_setBuffersTransform`/`SurfaceControl.Transaction.setBufferTransform`) | Removes compositor rotation cost; cross-vendor correctness | Layer transform; present/GPU; visual check | General Vulkan; wgpu currently hardcodes IDENTITY |
| E11 | **Buffer geometry vs offscreen** | A: `ANativeWindow_setBuffersGeometry(w*s,h*s,RGBA_8888)` before swapchain creation + scale compensation; B: offscreen s + blit | A offloads upscale to HWC; B is predictable; compare quality, present, GPU, layer `geomBufferSize` | `dumpsys SurfaceFlinger`; phase logs | General Android; HWC quality varies |
| E12 | **Format/data space/alpha** | `SurfaceHolder.setFormat(PixelFormat.RGBA_8888)`; `ANativeWindow_setBuffersDataSpace(SRGB)`; `alpha_mode=Opaque`; `compositeAlpha=Opaque` | No change if already correct; fixes a 16-bit/translucent path if not | Layer `default-format`, `dataspace`, `isOpaque`, `blend` | General |
| E13 | **Present timing / pacing** | `VK_GOOGLE_display_timing` / wgpu `VULKAN_GOOGLE_DISPLAY_TIMING`; `SurfaceControl.Transaction.setDesiredPresentTimeNanos`; pipeline depth | Smoother pacing/latency, not higher throughput; useful for 120 Hz feel | `--latency`; frametimeline; phase histogram | General Android; extension support varies |
| E14 | **Runtime policy** | Default 1.0; probe/dynamic controller; steps 1.0/0.85/0.75/0.67/0.5; hysteresis; user setting | Keeps full res on capable devices; only scales where needed | Per-device logs; settings | General |

### 5.1 wgpu 29 surface fields

Current `SurfaceConfiguration` (`vendor/gpui_ce_wgpu/src/wgpu_renderer/target.rs:102-111`):

```rust
wgpu::SurfaceConfiguration {
    usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
    format,                                   // Bgra8Unorm then Rgba8Unorm then non-sRGB
    width, height,                            // 1220×2712
    present_mode,                             // Mailbox on Android
    desired_maximum_frame_latency: 2,         // minImageCount = 3
    alpha_mode,                               // Opaque
    view_formats: Vec::new(),                 // keep empty
}
```

Tunables and what to expect:

- `present_mode`: `Mailbox` (current), `Fifo`, `Immediate`, `AutoNoVsync`. Mailbox is offered; FIFO is
  always available. `Immediate` may not be offered and can tear. None of these removes the producer
  throttle wait.
- `desired_maximum_frame_latency`: 2 → 3 images; 3 → 4 images if `maxImageCount` allows. The AOSP throttle
  waits on the previous fence regardless, so do not expect a large win; it is still worth one A/B.
- `alpha_mode`: `Opaque` for a non-transparent window; keep.
- `view_formats`: empty; non-empty sets `VK_SWAPCHAIN_CREATE_MUTABLE_FORMAT_BIT_KHR` and can disable
  compression.
- `format`: test `Rgba8Unorm` first; log the chosen format and colour-check.
- `usage`: `RENDER_ATTACHMENT` only; do not add `COPY_SRC` for screenshots.
- `Surface::get_capabilities(&adapter)` at startup: log `formats`, `present_modes`, `alpha_modes`,
  `maximum_frame_latency`, `current_extent`. This is cheap and makes every later A/B interpretable.
- `wgpu::Features::TIMESTAMP_QUERY` / `TIMESTAMP_QUERY_INSIDE_ENCODERS` / `TIMESTAMP_QUERY_INSIDE_PASSES`
  for E4. Adreno reports timestamp support; the current renderer requests only `DUAL_SOURCE_BLENDING`
  plus caller requirements, so timestamps must be added explicitly.
- `wgpu::Features::VULKAN_GOOGLE_DISPLAY_TIMING`: present in wgpu-types 29, but the public API is not
  obvious in this tree (the hal has a `next_present_time` field). Treat E13 as an optional follow-up.

### 5.2 Android / NDK / SurfaceControl calls

- **Surface format** (Java): `SurfaceHolder.setFormat(PixelFormat.RGBA_8888)`. Note that
  `PixelFormat.OPAQUE` maps to `RGB_565` in `SurfaceView` (`mRequestedFormat = PixelFormat.RGB_565`), so
  do not rely on the default if 32-bit is required.
- **Fixed buffer size** (Java): `SurfaceHolder.setFixedSize(w, h)` before surface creation; the buffer
  is scaled to the view bounds by the compositor. This is variant A.
- **Buffer geometry** (NDK): `ANativeWindow_setBuffersGeometry(window, w, h, WINDOW_FORMAT_RGBA_8888)`
  before creating/configuring the swapchain. AOSP implements it as format + user dimensions +
  `SCALE_TO_WINDOW`. `0,0` restores the window base value.
- **Data space** (NDK): `ANativeWindow_setBuffersDataSpace(window, dataSpace)`; the default is
  `ADATASPACE_UNKNOWN`, overridden by the producer. The current layer is `V0_SRGB`, matching
  `SRGB_NONLINEAR`.
- **Transform** (NDK): `ANativeWindow_setBuffersTransform(window, ANATIVEWINDOW_TRANSFORM_IDENTITY)`.
  Supported transforms are mirror H/V and 90° rotation; 180/270 are combinations.
- **Producer throttle** (NDK, API 37+): `ANativeWindow_setProducerThrottlingEnabled(window, false)` and
  `ANativeWindow_isProducerThrottlingEnabled(window, &enabled)`. Load with `dlsym` from
  `libnativewindow.so`; no-op when absent. Do not gate on `Build.VERSION.SDK_INT` alone if the symbol
  can be backported; Filament gates on symbol availability. The API has no effect in asynchronous mode
  (throttling is always enabled there); a normal SurfaceView is not async.
- **SurfaceControl** (Java): `SurfaceControl.Transaction.setBufferSize(sc, w, h)` (API 29) sets the
  default buffer size for dequeues; `setBufferTransform` (API 33) pre-rotates; `setGeometry` is
  deprecated in API 33, use `setCrop` + `setBufferTransform` + `setPosition` + `setScale`;
  `setDataSpace`, `setOpaque`, `setFrameRate`, `setDesiredPresentTimeNanos` are also available. For a
  SurfaceView, `SurfaceHolder.setFixedSize`/`setFormat` is simpler; the SurfaceControl path is useful
  when the app owns the layer.
- **Frame rate**: `Surface.setFrameRate` (already tried), `SurfaceControl.Transaction.setFrameRate`
  (already tried), `ANativeWindow_setFrameRateWithChangeStrategy` (general). These select a display
  mode; they do not throttle the app.
- **Do not ship** `persist.sys.computility.gpulevel`, `debug.sf.*`, or MIUI backdoor broadcasts; they are
  vendor/engineering-only and not portable.

### 5.3 Verification commands

```
adb logcat -s gpui-android                     # phase logs (acquire/render/present)
adb shell dumpsys SurfaceFlinger --latency     # pacesetter period; 8333333 = 120 Hz
adb shell dumpsys SurfaceFlinger --latency '<layer name>'   # one argument; the BLAST name contains parentheses
adb shell dumpsys SurfaceFlinger --scheduler   # votes/overrides
adb shell dumpsys SurfaceFlinger --displays    # active mode/render rate
adb shell dumpsys SurfaceFlinger --hwclayers   # DEVICE vs CLIENT, frame-rate vote
adb shell dumpsys SurfaceFlinger --frametimeline -jank
adb shell dumpsys gpu
adb shell cmd gpu vkjson                       # extensions, timestampPeriod
adb shell dumpsys thermalservice
adb shell dumpsys power
```

Perfetto (recommended for E4/E2): `power/gpu_frequency`, `gpu.counters.adreno` (if exposed),
`linux.ftrace` sched/gfx, and FrameTimeline. AGI is the only route to per-draw Adreno GPU counters, but
it needs a debuggable app and perturbs timing. GPU sysfs (`/sys/class/kgsl/...`) is root-only on this
device.

## 6. Q5 — Could the cost be GPU execution rather than the compositor?

Yes. The evidence points to GPU execution:

- Vulkan spec: `vkQueuePresentKHR` enqueues a wait on the supplied semaphores and a presentation request;
  the call "may block, but must return in finite time"; presentation processing "does not delay
  processing of subsequent commands on the queue". It does not by itself say the app's GPU work is done.
- AOSP: the Android WSI's `queueBuffer` path calls `lastQueuedFence->waitForever(...)`, where the fence is
  the previous buffer's GPU-completion fence. The CPU block is therefore in the producer throttle, and
  its duration is the remaining GPU work of the previous frame.
- Device: the same full-size swapchain presents in 0.6–1.1 ms on static frames and 11–26 ms on
  animated/loading frames; the full size alone is not the cost. The layer is HWC `DEVICE` composition,
  opaque, with no client composition, so the compositor is not doing a per-frame GPU pass over the
  layer.
- The 610×1356 test changed the scene by ~4x, so it does not isolate pixel scaling.

A 26 ms block therefore implies roughly 26 ms of GPU work outstanding in the previous frame (or a
producer/consumer stall of that duration). It does **not** prove the GPU is at 100% utilisation; it could
be a low clock, a slow shader, overdraw, or a driver path. Separate the two with:

1. **Timestamp queries around the command buffer** (E4): GPU ms vs present ms.
2. **Offscreen render at full size, no present, wait on a fence**: if the fence takes ~26 ms, GPU-bound;
   if present is the only place it appears, present/throttle.
3. **Empty/trivial scene** (E2): removes content as a variable.
4. **AGI/Perfetto GPU counters** (no root): clock, busy %, per-stage timing.

If E4 shows GPU ms ≈ present, reducing GPU work (content fixes or render scale) is the only throughput
lever. If GPU ms ≪ present, investigate the producer throttle (E5), format/compression (E8/E9), and
`preTransform` (E10), and the `--frametimeline` Display HAL jank anomaly.

## 7. Cross-vendor portability (Pixel, Mali, PowerVR, MediaTek)

The UI stack must ship on Adreno (Pixel/Qualcomm), Mali (Pixel Tensor? Arm designs; MediaTek Dimensity),
and PowerVR (some MediaTek/other OEMs). The recommendation must be vendor-neutral or degrade explicitly.

### 7.1 Is compensated render-scale acceptable cross-vendor?

Yes. It is the standard engine-level technique (Unity/Unreal/Godot) and Android documents the native
buffer scaling path. It is not an Adreno hack. The portable implementation is variant B (offscreen
low-res + app blit into the full-size swapchain), because it depends only on core wgpu/Vulkan and does
not assume a vendor HWC scaler or a vendor compression scheme. Variant A (smaller native buffer) is also
portable but its quality/performance depends on the HWC/DPU; use it only after measuring it on each
vendor.

The caveat is the one in §0: if full resolution is slow because of a fixable content/renderer bug,
scaling hides the bug. Use it as an auto/performance fallback, not as the only plan.

### 7.2 General vs vendor-specific tunables

| Tunable / mechanism | Scope | Recommendation / fallback |
|---|---|---|
| Compensated render scale (offscreen + blit) | General (core wgpu/Vulkan) | Default 1.0; auto downscale only when measured; cross-vendor |
| Smaller native buffer (`setBuffersGeometry`/`setFixedSize`) | General Android; HWC scaling quality varies | Optional; measure per vendor; compensate scale factor |
| Producer-throttle disable (`ANativeWindow_setProducerThrottlingEnabled`) | General AOSP, API 37+; symbol-gated | `dlsym`, call false when available; no-op otherwise; not Adreno-specific |
| `preTransform` matching `currentTransform` | General Vulkan | Fix/log; do not use `VK_QCOM_render_pass_transform` as the portable path |
| 8-bit non-sRGB swapchain format | General | Keep; A/B RGBA vs BGRA; avoid sRGB/10-bit without colour management |
| Minimal `imageUsage` + empty `view_formats` | General best practice | Keep; preserves UBWC/AFBC/PVRIC |
| `CompositeAlphaMode::Opaque` | General | Keep for an opaque window |
| `present_mode` Mailbox | General API, driver support optional | Mailbox if offered, else FIFO; Immediate only for tests |
| `desired_maximum_frame_latency` 2 / 3 | General | 2 default; 3 only as an experiment; may be capped |
| `VK_GOOGLE_display_timing` | General Android extension; support varies | Optional pacing/latency improvement; fall back to Choreographer/current pacer |
| `VK_EXT_fragment_density_map` / `VK_KHR_fragment_shading_rate` | Extension/vendor-specific (Adreno offers both) | Do not rely on; use only with capability check and fallback |
| `VK_QCOM_render_pass_transform`, `VK_QCOM_*` | Adreno-only | Do not use for portability; core pre-rotation instead |
| `VK_EXT_image_compression_control(_swapchain)` | General extension, vendor support varies; absent on this Adreno 710 | No-op when absent; do not require it |
| UBWC / AFBC / PVRIC | Vendor-specific compression (Qualcomm / Arm / Imagination) | Transparent; keep usage minimal; verify with vendor tools |
| Frame-rate APIs (`Surface.setFrameRate`, `SurfaceControl.Transaction.setFrameRate`, `ANativeWindow_setFrameRate*`) | General Android | Already tried; not a throughput lever |
| MIUI/SF debug props, `persist.sys.computility.gpulevel` | Vendor/engineering only | Do not ship |

### 7.3 Known Mali / PowerVR / MediaTek equivalents

- **Producer throttling is generic.** It lives in AOSP `BufferQueueProducer`, not in Qualcomm code. Any
  vendor's Vulkan/EGL WSI that queues through BufferQueue can block `vkQueuePresentKHR` on the previous
  frame's GPU fence. The API-37 disable is generic AOSP. Below API 37, every vendor has the same
  limitation; a separate present thread or more images is the portable mitigation.
- **Framebuffer compression is vendor-specific but analogous.** Qualcomm uses UBWC, Arm Mali uses AFBC
  (Arm Frame Buffer Compression), Imagination PowerVR uses PVRIC. The Vulkan
  `VK_EXT_image_compression_control` extension (contributors include Arm, Broadcom, Imagination) is the
  cross-vendor query/control API, but support varies and this Adreno 710 does not expose it. The portable
  rule is the same: keep the swapchain format/usage minimal, do not add `MUTABLE_FORMAT`/`STORAGE`/
  `COPY_SRC` without measuring, and do not assume compression.
- **Tile-based bandwidth behaviour is shared.** Adreno, Mali, and PowerVR are tile-based; large render
  targets, MSAA, multiple render passes, and unnecessary `LOAD`/`STORE` increase bandwidth and can spill
  tile memory. The Android/engine guidance (avoid MSAA, use `LoadOp::Clear`/`DontCare`, minimise
  full-screen passes, keep the swapchain opaque) applies to all three. MediaTek Dimensity uses Mali;
  some Helio parts use PowerVR/Mali, so there is no separate MediaTek mechanism to design for.
- **No public report of a 17x superlinear present cliff on Mali/PowerVR/MediaTek was found.** Treat the
  Adreno-specific cliff hypothesis as unverified; the generic producer-throttle + GPU-work explanation
  covers the measured behaviour, and the 17x is explained by the scene-size confound.

### 7.4 How the runtime should decide

Do **not** always-scale, and do **not** hardcode Adreno/Mali. Use a layered policy:

1. **Default scale = 1.0.** If the device meets the frame budget at native resolution, stay there.
2. **Startup/representative probe.** Render a representative offscreen frame (same tile count/query as
   the real grid) at native resolution for N frames; measure GPU time if timestamp queries are available,
   otherwise use present time as a relative proxy. If p95 exceeds the budget (about 8.0 ms for 120 Hz,
   16.0 ms for 60 Hz), lower the scale in steps.
3. **Dynamic controller during interaction.** Monitor a rolling p95 of GPU/present time; step down when
   it exceeds ~90% of the vsync period for M frames; step up when it is below ~60% for a few seconds;
   hysteresis and cooldown; steps 1.0/0.85/0.75/0.67/0.5; never below 0.5; persist the last stable scale
   per device. No animated scale transitions (motion policy: no scale/rotate).
4. **User setting.** Quality (1.0), Auto (default), Performance (cap 0.5/0.67). The setting overrides the
   controller.
5. **Capability fallbacks.** If `setProducerThrottlingEnabled` is absent, no-op. If `Mailbox` is absent,
   FIFO. If the chosen format/compression is unavailable, fall back to the first supported 8-bit non-sRGB
   format. If `currentTransform` is not IDENTITY and pre-rotation is not implemented, accept the
   compositor rotation (or log it) rather than using a QCOM-only extension.

A capability probe alone cannot predict GPU throughput; a micro-benchmark or dynamic controller is
required. A device that reports no problem at full resolution should keep scale 1.0; scaling should be
evidence-driven, not model-driven.

## 8. Recommendation

### 8.1 Should we implement render-scaling?

**Yes, but as a compensated, auto/performance fallback — not as the sole fix, and not on the strength of
the 17x number.** The 17x is confounded, and the 26 ms is a GPU-completion stall whose root cause is not
yet attributed. The order should be:

1. **E1** fixed-scene compensated scale sweep (same tiles, same logical viewport) to get the true
   scaling curve. Expect present/GPU to fall ~4x at s=0.5 if GPU-bound, not 17x.
2. **E2** trivial scene at full size. If a clear + one quad is <2 ms, the 26 ms is content: do E3 and fix
   the content (overdraw, image sampling, atlas uploads, path/filter intermediates). Render scaling would
   hide a bug.
3. **E4** GPU timestamp query / offscreen fence to confirm GPU ms ≈ present ms. If not, investigate the
   producer throttle, format/compression, and `preTransform`.
4. Only then wire the scale into the product: variant B (offscreen low-res + blit) for cross-vendor
   predictability; optionally variant A (`setBuffersGeometry`/`setFixedSize`) where HWC scaling measures
   better. Default 1.0, auto downscale, user override.

If the hard target is 120 fps and the full-res scene really needs 26 ms, the arithmetic is:
s=0.75 → ~14.6 ms (~68 fps); s=0.67 → ~11.7 ms (~85 fps); s=0.5 → ~6.5 ms (~120 fps, before overhead).
0.5 is visibly soft on a 445 ppi panel; 0.75/0.67 are the quality-preserving steps. A dynamic controller
that drops only during motion is preferable to always-0.5.

### 8.2 Cheap, portable changes to land regardless

- `dlsym` `ANativeWindow_setProducerThrottlingEnabled` from `libnativewindow.so`; call false when
  available; log the before/after state. No-op below API 37. This is the Filament pattern and is
  vendor-neutral.
- Log `SurfaceCapabilities` (formats, present modes, alpha modes, max latency, current extent) and the
  chosen `SurfaceConfiguration` at startup. This makes every A/B and every future vendor report
  interpretable.
- Keep `view_formats` empty and `usage=RENDER_ATTACHMENT`; do not add `COPY_SRC` for screenshots.
- Set `SurfaceHolder.setFormat(PixelFormat.RGBA_8888)` explicitly; the SurfaceView default is RGB_565.
- A/B `Rgba8Unorm` vs `Bgra8Unorm` on Android; keep the faster/correct one per vendor, with a fallback.
- Verify `currentTransform`; if not IDENTITY, either implement pre-rotation or log it. Do not use
  `VK_QCOM_render_pass_transform` as the portable path.
- Keep the 120 Hz pacer work from docs/14/15; the present stall is not a vsync-pacing bug.

## 9. Verified / unverified

| Claim | Status |
|---|---|
| Device is SDK 36 / Android 16, Adreno 710, 1220×2712, 120 Hz, pacesetter 8,333,333 ns | verified (`getprop`, `dumpsys SurfaceFlinger --latency/--displays`) |
| Layer is 1220×2712, `default-format=1` (RGBA_8888), `V0_SRGB`, `DEVICE` composition, opaque, `blend=NONE`, vote 120 ExactOrMultiple | verified (`dumpsys SurfaceFlinger`, `--hwclayers`) |
| Current app asks for Mailbox, 3 images, Opaque, `view_formats=[]`, `RENDER_ATTACHMENT`, `preTransform=IDENTITY` | verified (`target.rs:102-111`, `native.rs:220-250`) |
| AOSP producer throttle waits on the previous buffer's acquire fence for EGL/Vulkan | verified (`BufferQueueProducer.cpp`; NDK API 37 docs) |
| API 37 `ANativeWindow_setProducerThrottlingEnabled(false)` disables it; Filament uses `dlsym` | verified (NDK docs, Filament #9381) |
| Symbol is absent on this SDK 36 device | verified (`strings libnativewindow.so`/`libandroid.so`) |
| Present can be 0.6–1.1 ms on static frames on the same full-size swapchain | verified (phase logs) |
| 610×1356 changed the logical viewport from 2 columns to 1 and halved height (~4x less content) | verified (density 480 → scale 3.0; `waterfall_layout` columns; docs/15) |
| The 17x is explained by ~4x pixels × ~4x content | **inference**, strongly supported; not a direct measurement |
| 26 ms present is GPU execution, not compositor | **strongly supported** by AOSP/NDK mechanism + static-frame 0.7 ms; needs E4 timestamp/offscreen confirmation |
| GPU frequency/power causes superlinear scaling | **unverified**; root-only sysfs; needs perfetto/AGI |
| UBWC is active on the current swapchain | **unverified today**; prior dumpsys said `RGBA_8888_UBWC`; no `VK_EXT_image_compression_control` |
| Chosen VkFormat is Bgra8Unorm (vs Rgba8Unorm) | **unverified**; not logged |
| `currentTransform` is IDENTITY | **unverified**; layer transform dump suggests no rotation |
| `ANativeWindow_setBuffersGeometry` changes the Vulkan swapchain extent on this driver | **unverified**; needs E11 |
| HWC scaling of a smaller buffer is free/cheap on this device | **unverified**; needs E11 |
| Mali/PowerVR/MediaTek have the same producer throttle | **verified mechanism** (AOSP), not measured on those devices |
| AFBC (Mali) / PVRIC (PowerVR) are the equivalent compression schemes | vendor technology; named here from public architecture knowledge, not measured in this session |
| No public Adreno 710 1440p present benchmark exists | **search result**; absence of evidence, not evidence of absence |
| `--frametimeline` "Display HAL" jank at idle indicates a display-HAL bottleneck | **unverified**; one idle sample, screen may have been off; needs a screen-on scroll capture |

## 10. Sources

Primary Android / Khronos:

- AOSP `frameworks/native/libs/gui/BufferQueueProducer.cpp` (`queueBuffer` throttle), `libs/gui/Surface.cpp`
  (`queueBuffer` acquire fence), `libs/nativewindow/ANativeWindow.cpp` (`setBuffersGeometry`).
  <https://android.googlesource.com/platform/frameworks/native/+/refs/heads/main/libs/gui/BufferQueueProducer.cpp?format=TEXT>
- Android NDK Native Window reference: `ANativeWindow_setBuffersGeometry`, `setBuffersDataSpace`,
  `setBuffersTransform`, `setProducerThrottlingEnabled` (API 37), `setFrameRate*`.
  <https://developer.android.com/ndk/reference/group/a-native-window>
- Android pre-rotation guide. <https://developer.android.com/games/optimize/vulkan-prerotation>
- Android Frame Pacing library. <https://developer.android.com/games/sdk/frame-pacing>
- Android high refresh rate rendering (2020). <https://android-developers.googleblog.com/2020/04/high-refresh-rate-rendering-on-android.html>
- `SurfaceHolder` reference. <https://developer.android.com/reference/android/view/SurfaceHolder>
- `SurfaceControl.Transaction` reference (`setBufferSize`, `setBufferTransform`, `setGeometry`,
  `setDataSpace`, `setOpaque`, `setFrameRate`, `setDesiredPresentTimeNanos`).
  <https://developer.android.com/reference/android/view/SurfaceControl.Transaction>
- Vulkan `vkQueuePresentKHR` reference. <https://docs.vulkan.org/refpages/latest/refpages/source/vkQueuePresentKHR.html>
- Vulkan `VK_EXT_image_compression_control` and `_swapchain`.
  <https://docs.vulkan.org/refpages/latest/refpages/source/VK_EXT_image_compression_control.html>
  <https://docs.vulkan.org/refpages/latest/refpages/source/VK_EXT_image_compression_control_swapchain.html>

Engines / projects:

- Unity URP Asset Render Scale. <https://docs.unity.com/en-us/engine/6000.0/manual/render-pipelines/universal-render-pipeline/urp-reference/universalrp-asset>
- Unreal Screen Percentage / TAAU. <https://dev.epicgames.com/documentation/en-us/unreal-engine/screen-percentage-with-temporal-upscale-in-unreal-engine>
- Godot 3D resolution scaling. <https://docs.godotengine.org/en/stable/tutorials/3d/resolution_scaling.html>
- Filament PR #9381, "Disable producer throttling on Vulkan". <https://github.com/google/filament/pull/9381>
- `gfx-rs/wgpu` #9937 (present wall time), #11101 ("Fifo hides all of it"), #8769 (Mali acquire fence).
- `godotengine/godot` #125683 (Adreno 710, Android 16 corruption; not a perf fix).
- `orktes/jsui` #354 (Adreno 610 Vulkan 36–42 fps, acquire+present 20–29 ms; low confidence).
- `Droid-Deck/DroidDeck` #2768, #2209 (Adreno 830/740 reports; low confidence).
- `Kopuz-org/kopuz` #874 (Adreno buffer→image copy cost; low confidence, from docs/15).

Repo code:

- `vendor/gpui_ce_wgpu/src/wgpu_renderer/target.rs:23-111` (format/present/alpha/latency/view_formats).
- `vendor/gpui_ce_wgpu/src/wgpu_renderer/platform.rs:171-224` (draw/present phases).
- `vendor/wgpu-hal/src/vulkan/swapchain/native.rs:220-250, 540-611` (swapchain creation, present,
  `preTransform=IDENTITY`).
- `vendor/gpui_ce_mobile/src/android/display.rs:80` (scale factor = density/160; 480 dpi → 3.0).
- `core/src/layout.rs:22-62` (`waterfall_layout`, `ceil(width/284)` columns).
- `gpui/src/lib.rs:3691-3710` (`window.viewport_size()` used as logical layout width).
- `android/gradle/app/src/main/java/dev/foxyz/leafbooru/LeafbooruActivity.java:99-130`
  (SurfaceView + `Surface.setFrameRate`; no `setFormat`/`setFixedSize`).
