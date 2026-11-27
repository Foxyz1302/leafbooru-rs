# 21 — libmpv on Android arm64: licensing, build, and integration experiment

Date: 2026-11-27. Branch: `android-renderer-perf`. Scope: desktop-side research and
cross-compilation only. **No adb, install, launch or device interaction was done.**
Artifacts live under `/home/foxyz/.claude/jobs/f0465b75/tmp/mpv-android/`; the only
repository change is this document.

Tags: **[V]** verified from a primary source or an executed build/run; **[I]**
inference/estimate; **[U]** unverified, needs the phone.

## TL;DR

- **A libmpv for arm64 Android is available, linkable, and works with our existing
  `vendor/mpv-engine` unchanged.** `cargo build --target aarch64-linux-android`
  with `default-features = false` succeeds in ~6 s against the LGPL
  `libmpv.so`; the resulting binary is a valid Android PIE with
  `DT_NEEDED libmpv.so` and `mpv_render_context_{create,update,render,
  set_update_callback}` resolved. **[V]**
- **Use an LGPL build, not the GPL mpv-android APK.** Two verified prebuilts:
  media_kit `v1.1.7` (single self-contained 12.4 MB `libmpv.so`,
  `mpv v0.36.0-549-g78d43740f5-dirty` / FFmpeg 6.0, LGPLv3) for the immediate
  spike, and FlowVid `v0.1.12-lgpl-9` (mpv 0.41.0 / FFmpeg 8.1.3, modular
  `.so` set, LGPLv3) for a current shipping build. **[V]**
- **Phase 3 (software `render_sw` → wgpu texture) is the right first step.**
  `render_sw` is platform-neutral in mpv-engine and measured at
  0.21 / 0.82 / 1.46 ms per frame for 360p / 720p / 1080p output on the host
  (Ryzen 5 5600, target-time blocking disabled). 720p30 on the phone is very
  likely; 1080p30 is plausible but unmeasured. **[V host / I phone]**
- **The SurfaceView `--wid` route is the proven fallback** (mpv-android), but a
  native view always draws above GPUI, so in-UI controls need a second native
  UI layer. It is not needed for Phase 3.
- **Phase 4 AHB export is viable on this device:** the Adreno 710 exposes
  `VK_ANDROID_external_memory_android_hardware_buffer` (from the earlier
  `vkjson` capture), but **wgpu-hal 29 does not enable it** (and no AHB import
  plumbing was found in wgpu-hal 30.0.2 either). Phase 4 needs a wgpu-hal patch
  plus an EGL/AHB export path; 2–4 pw, higher risk than Phase 3.
  **[V extension / I effort]**

## 1. Licensing and packaging facts (primary sources)

### 1.1 The layers

| Layer | License | What it means |
|---|---|---|
| leafbooru app | MIT OR Apache-2.0 | Our code. |
| `vendor/mpv-engine` | MIT OR Apache-2.0 | Our wrapper. |
| `rsmpv` / `rsmpv-sys` | MIT OR Apache-2.0 / ISC | Clean-room bindings written from mpv's ISC client headers. |
| `libmpv.so` | **GPLv2+ by default; LGPLv2.1+ only with `-Dgpl=false`** | The copyleft event is the libmpv build, not the Rust crates. |
| FFmpeg inside libmpv | **LGPL-2.1+ by default; GPL with `--enable-gpl`; non-redistributable with `--enable-nonfree`** | An LGPL mpv linked against a GPL FFmpeg is still GPL overall. |
| Bundled helper libs (libass, dav1d, mbedTLS, libxml2, freetype, harfbuzz, fribidi, libc++) | ISC / BSD / Apache-2.0 / MIT / FTL / LGPL-2.1+ / Apache-2.0-with-LLVM-exception | Notices required; no effect on the app's own license if dynamically linked. |

Primary sources: mpv `Copyright` (GPLv2+ statement and GPL-only file list),
mpv `meson.options` (`gpl` option defaults to true), mpv `DOCS/compile.md`,
FFmpeg license documentation. **[V]**

### 1.2 What `-Dgpl=false` actually does

mpv's `Copyright` states: mpv is GPLv2+ by default; it can be built as
LGPLv2.1+ "without using any GPL only files"; `-Dgpl=false` excludes exactly
those files; and **"using the `-Dgpl=false` configure switch does not in itself
create a LGPLv2.1+ license grant."**

The GPL-only files excluded by `-Dgpl=false` are:

```
audio/out/ao_jack.c, audio/out/ao_oss.c
stream/dvb*, stream/stream_cdda.c, stream/stream_dvdnav.c
video/out/vo_caca.c, vo_direct3d.c, vo_vaapi.c, vo_vdpau.c,
vo_x11.c, vo_xv.c, video/out/x11_common.*
video/vdpau.*, video/vdpau_mixer.*
DOCS/man/, etc/mplayer-input.conf, etc/mpv.desktop, etc/restore-old-bindings.conf
```

**None of these matter for Android.** The features we use — `render_sw`,
`MPV_RENDER_API_TYPE_OPENGL`, MediaCodec hwdec, OpenSLES/AudioTrack audio,
libass subtitles, dav1d — are not on the GPL-only list. The LGPL build is
therefore not feature-limited for this app. **[V]**

### 1.3 What the three candidate Android builds actually are

| Build | mpv / FFmpeg | License mode | Shape | Verified |
|---|---|---|---|---|
| media_kit `libmpv-android-video-build` v1.1.7 | `mpv v0.36.0-549-g78d43740f5-dirty` / FFmpeg n6.0 | `-Dgpl=false`; FFmpeg `--disable-gpl --disable-nonfree --enable-version3` → **LGPLv3** | **One self-contained `libmpv.so`** (12,369,680 B); only system `libm/libandroid/libOpenSLES/libEGL/libdl/libc` | **[V]** version string, config string, `DT_NEEDED`, symbols |
| FlowVid `flowvid-libmpv-android` v0.1.12-lgpl-9 | `mpv v0.41.0` / FFmpeg n8.1.3 | `-Dgpl=false`; FFmpeg `--disable-gpl --enable-version3` → **LGPLv3** | Modular: `libmpv.so` + `libav{codec,device,filter,format,util}.so` + `libsw{resample,scale}.so` + `libxml2.so` + `libc++_shared.so` + `libplayer.so` | **[V]** AAR SHA-256 matches published value, version/config strings, symbols |
| mpv-android release 2026-09-17 | `mpv v0.41.0-1049-g0b7ed670f` / FFmpeg 9.x (`Lavc63.13.100`) | **No `-Dgpl=false` → GPLv2+** | Modular, same shape as FlowVid | **[V]** version string, config string, `DT_NEEDED` |

media_kit's own package (`media_kit_libs_android_video` 1.3.8) is MIT-licensed
*wrapper code* that downloads the libmpv JAR from
`github.com/media-kit/libmpv-android-video-build` v1.1.7. The **libmpv inside
is LGPL**, as shown by its `Configuration: -Dgpl=false ...` string; the MIT
LICENSE covers the build scripts, not the binary's mpv/FFmpeg code. **[V]**

FlowVid's repository is MIT-licensed; the AAR carries LGPL libmpv/FFmpeg plus
the permissive component libraries above, and no license file. We must ship
notices and the corresponding source/offer ourselves. **[V]**

### 1.4 May we link/distribute?

| Our app | libmpv build | Verdict |
|---|---|---|
| MIT/Apache (this repo) | **LGPL** (`-Dgpl=false`) dynamically linked | **Yes**, keeping our code MIT/Apache. Ship the LGPL text, notices, and the exact corresponding source (or written offer) for libmpv/FFmpeg; keep `libmpv.so` a separate, replaceable shared library; no EULA clause that forbids reverse engineering for the LGPL parts. |
| MIT/Apache | **GPL** (mpv-android APK) | Possible only by distributing the combined work under GPL-compatible terms (Apache-2.0 is GPLv3-compatible, not GPLv2). Avoid; it would relicense the shipped app. |
| Proprietary | **LGPL** dynamically linked | The standard path, but legal review is required. Android APK signing makes "replace just the `.so`" awkward; satisfy LGPLv3 §4 by shipping relinkable object code/source and build instructions, and keep the library dynamically linked. |
| Proprietary | **GPL** | Not viable as-is. |
| Not distributed (personal/internal/CI) | any | No distribution obligations, but the user's goal is a shipped app; plan for distribution. |

**Do not use the mpv-android release APK's `libmpv.so` in an MIT/Apache app.**
It is the full GPL build. It is useful only as a reference for the SurfaceView
integration. **[V]**

### 1.5 Packaging notes

- Both verified prebuilts are **16 KB-page aligned** (`LOAD ... 0x4000`), which
  matters for Android 15+/16KB-page devices. **[V]**
- media_kit's single `.so` is the simplest spike: drop it in
  `android/gradle/app/src/main/jniLibs/arm64-v8a/libmpv.so`; the existing
  `jniLibs.srcDirs("src/main/jniLibs")` already packages it.
- FlowVid needs the whole `jni/arm64-v8a/` set. `libc++_shared.so` must be
  packaged; `libz.so`/`libm.so`/`libdl.so`/`libc.so`/`libandroid.so`/
  `libOpenSLES.so`/`libEGL.so` are system libraries.
- Android's linker resolves a cdylib's `DT_NEEDED` from the app's native
  library directory; `System.loadLibrary("mpv")` before creating the engine, or
  rely on `libleafbooru_android.so`'s dependency. Verify on device; do not
  assume `LD_LIBRARY_PATH` in an app process. **[U device]**

## 2. Inventory: existing Android libmpv work (prefer reuse)

### 2.1 Prebuilt libmpv distributions

| Source | Version / flags | Artifact / checksum | Notes |
|---|---|---|---|
| **media_kit/libmpv-android-video-build** `v1.1.7` | `mpv v0.36.0-549-g78d43740f5-dirty`, FFmpeg 6.0, `-Dgpl=false`, `-Dvulkan=disabled`, `-Dlibplacebo=disabled`, `-Dlua=disabled`, `-Dcplayer=false` | JAR `default-arm64-v8a.jar`, sha256 `4363dfa5d3d415b91c1f16f6fb90c3fe59a77dfd3f9b824d2b24b492d6b09df9`; inside `libmpv.so` sha256 `adf83fde58a9f6751ce6e83b9b187f651425d53ec0e20da04deb8dfb4aa775e1` | Self-contained; same media_kit libmpv family the Flutter baseline ships; build recipe public; exact artifact used for the probe. |
| **flow-vid/flowvid-libmpv-android** `v0.1.12-lgpl-9` | `mpv v0.41.0`, FFmpeg n8.1.3, `-Dgpl=false`, Vulkan/libplacebo present, NDK r29 | AAR sha256 `b3bc7cb546d480c9d5aac431069b2e8ddec4a6f95724ee4895fc6cad1ec94658` (matches `SHA256SUMS.txt`); arm64 `libmpv.so` sha256 `7e182aa48b0d732cdd1458f6f1d3f1d1f77228fa34e5f070dd32ec382b9a22ff` | Reproducible, attested release; modular; modern codecs; good production candidate. |
| **mpv-android** release `2026-09-17` | `mpv v0.41.0-1049-g0b7ed670f`, FFmpeg 9.x (`Lavc63.13.100`), **GPL** | APK sha256 `0b0e0a534dd6b8d2b117f06952e0600064ad97702e48bff02543e3e32107803d` | Reference for `--wid`/SurfaceView; license unsuitable for MIT/Apache distribution. F-Droid's `is.xyz.mpv` lists the same `2026-09-17-release` (versionCode 48), i.e. the same GPL build. |
| **octans-media/open-octans-player-runtime** | mpv 0.42.0, FFmpeg 9.0.2, libplacebo 7.387, LGPL, Vulkan enabled | release artifacts `octans-player-runtime-lgpl-android-arm64`, `0.3.2` | Docker/Ubuntu 26.04 build recipe; not downloaded/verified here. |
| **edde746/mpv-build** | mpv 0.41.0, FFmpeg n8.0.1, per-commit content-addressed | `libmpv-android-<key>-<abi>.tar.gz`, `mpv-android-<key>.aar` | Repo GPL-3.0; artifacts' license depends on the build flags; useful pipeline, not a drop-in MIT option. |
| **alexmercerind/libmpv-build** | current | — | Build system for Android/iOS/desktop; upstream of the media_kit artifacts. |

There is **no official mpv-android `libmpv` AAR on Maven/JitPack** that I could
find; mpv-android distributes APKs. The AAR-shaped options are FlowVid
(`mpv-android-lib-v0.1.12-lgpl-9.aar`), Octans, and edde746's
`mpv-android-<key>.aar`. **[V search; I completeness]**

### 2.2 Rust bindings

| Crate | Version / date | Render API | Android support | License | Verdict |
|---|---|---|---|---|---|
| **rsmpv / rsmpv-sys** (ours) | 0.2.1 / 2026-09 | Yes: `render_sw`, `render_gl`, `OwnedRenderContext` | Platform-neutral; `MPV_LIBRARY_DIR` override makes cross-linking trivial | MIT/Apache / ISC | **Verified on arm64**; keep it. |
| **libmpv2** (`kohsine/libmpv-rs`) | 7.0.1 / 2026-11-07 | `render` feature (GL) | No Android-specific code; sys build script only emits `-lmpv`, no link-search/env override, so cross-linking needs `RUSTFLAGS=-L` or a patch | **LGPL-2.1** (crate itself) | Maintained, but copyleft Rust dependency and weaker cross-compile story. |
| **libmpv-sys** (ParadoxSpiral) | 3.1.0 / 2020 | Older bindings | bindgen; unmaintained | **LGPL-2.1** | Not recommended (old + copyleft). |
| **mpv-client** | 1.1.0 / 2025-06 | Plugin-oriented; not an embedder/render guide | n/a | **GPL-3.0** | Not a fit (API and license). |

The permissive path is ours: `rsmpv`/`rsmpv-sys`/`mpv-engine` are the only
reviewed stack whose Rust side is MIT/Apache/ISC; `libmpv2` and `libmpv-sys`
are LGPL-2.1 crates, and `mpv-client` is GPL-3.0. Choosing them would add
copyleft to the Rust tree, not just to the dynamically linked libmpv. **[V]**

### 2.3 Rust projects on Android

- **dexsper/cinebox** (Android TV, Rust, GPL-3.0): uses `libmpv2` on desktop
  (`crates/cinebox-player`), but on Android its `VideoPlayer.java` uses
  **Media3 ExoPlayer in a `SurfaceView` below the egui window**
  (`crates/cinebox-android/src/player.rs` calls Java). This is the strongest
  precedent for a Rust UI on Android: native SurfaceView + platform player, not
  libmpv-in-UI. **[V]**
- **DumDuky/limusic-android** (Tauri 2 + Rust + libmpv): Android port; not
  inspected for render API. Likely native Surface/TextureView. **[U]**
- `Aleinto97/veylo-releases`, `fumoctl/RStream`, `nrpeeee/nimbus`
  (`crates/playback-mpv` is desktop-only, runtime `libloading`): listed by a
  GitHub search, not inspected. **[U]**

**No Rust project was found that imports libmpv render-API frames into wgpu on
Android.** That is the gap this project would fill. GitHub code search was
unauthenticated/unavailable, so this is a search-result conclusion, not an
exhaustive audit. **[I]**

## 3. Build result and artifacts

### 3.1 Chosen build for the experiment: media_kit v1.1.7

Reasons: one self-contained `.so` (no `libav*.so`/`libc++_shared.so` set), it is
the same media_kit libmpv family the Flutter baseline already runs on this
phone (the local Flutter build's copy has a different hash — a fork rebuild —
but the same upstream build recipe), and it is LGPL with a public build recipe.
FFmpeg 6.0 is old, so treat it as a spike artifact; a shipping build should use
FlowVid or a fresh LGPL build.

Verified properties of
`/home/foxyz/.claude/jobs/f0465b75/tmp/mpv-android/lib/arm64-v8a/libmpv.so`:

```
ELF 64-bit LSB shared object, ARM aarch64, for Android 21, NDK r25c, stripped
SONAME libmpv.so; NEEDED: libm libandroid libOpenSLES libEGL libdl libc
sha256 adf83fde58a9f6751ce6e83b9b187f651425d53ec0e20da04deb8dfb4aa775e1
Configuration: -Dgpl=false -Dlibmpv=true -Dlua=disabled -Dcplayer=false
  -Diconv=disabled -Dvulkan=disabled -Dlibplacebo=disabled
  -Dmanpage-build=disabled -Ddefault_library=shared -Dprefer_static=True
LOAD alignment 0x4000 (16 KB)
Exports 55 mpv_* symbols including mpv_render_context_create/_update/_render/
  _set_update_callback/_set_parameter/_free/_report_swap
```

### 3.2 Cross-compile of our engine (the important result)

A standalone probe crate (source kept as an artifact) depends on the vendored
engine exactly as the app would:

```toml
mpv-engine = { path = ".../vendor/mpv-engine", default-features = false }
```

Build command (this is the whole recipe):

```sh
export PATH="$HOME/.cargo/bin:$PATH"
export NDK=/opt/android-sdk/ndk/28.2.13676358
export MPV_LIBRARY_DIR=/home/foxyz/.claude/jobs/f0465b75/tmp/mpv-android/lib/arm64-v8a
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER=\
  $NDK/toolchains/llvm/prebuilt/linux-x86_64/bin/aarch64-linux-android26-clang
cargo build --release --target aarch64-linux-android
```

Result: **success in ~6.5 s**, 437,896-byte stripped PIE:
`interpreter /system/bin/linker64`, `NEEDED libmpv.so libdl.so libc.so`,
`Machine AArch64`. Every `mpv_*` undefined symbol in the probe is defined by
the media_kit `libmpv.so` (55 exported, zero missing). **[V]**

The seam is `rsmpv-sys/build.rs`: it checks `MPV_LIBRARY_DIR` first, emits
`cargo:rustc-link-search=native=<dir>` and `cargo:rustc-link-lib=mpv`, and only
falls back to `pkg-config mpv` / bare `-lmpv`. No patch to the vendored crate
was needed. **[V]**

### 3.3 mpv-engine feature matrix on Android

| `mpv-engine` features | Result on `aarch64-linux-android` | Why |
|---|---|---|
| none (`default-features = false`) | **builds and links** | `render_sw` is platform-neutral; no toolkit deps. |
| `export` | **builds** | `build.rs` only emits `cfg(export_backend)` for macOS/Linux/Windows; on Android the feature compiles to nothing. |
| `wgpu` | **builds and links** | Same `build.rs` gate: `cfg(wgpu_backend)` is false on Android, so the platform-specific wgpu/ash/objc/windows deps are never compiled. |

So the existing `mpv-engine` **can be compiled for Android with the export and
wgpu features disabled** (and, surprisingly, even with them enabled — they
no-op). The Android video path can call `Engine::video()`,
`attach_sw_render`, `render_sw`, `pump_events`, `render_update` with no changes
to the vendored crate. **[V]**

### 3.4 Reproducing an LGPL build from source (not run end-to-end here)

The prebuilt was used because it matches a public recipe and the experiment is
integration, not build engineering. If the user wants a fresh LGPL build:

**media_kit recipe** (`github.com/media-kit/libmpv-android-video-build`, main):
NDK 25.2.9519653, FFmpeg 6.0, mpv `78d43740`
(`v0.36.0-549-g78d43740f5-dirty` in the released artifact), libass 0.17.1,
dav1d 1.2.0,
mbedTLS 3.4.0, libxml2 2.10.3; `buildscripts/scripts/mpv.sh` runs:

```sh
meson setup _build --cross-file "$prefix_dir"/crossfile.txt --prefer-static \
  --default-library shared -Dgpl=false -Dlibmpv=true -Dlua=disabled \
  -Dcplayer=false -Diconv=disabled -Dvulkan=disabled -Dlibplacebo=disabled \
  -Dmanpage-build=disabled
ninja -C _build
```

and FFmpeg is configured with `--disable-gpl --disable-nonfree
--enable-version3 --enable-mediacodec --enable-libdav1d ...`, static, installed
into the cross prefix which libmpv links into itself.

**FlowVid recipe** (`github.com/flow-vid/flowvid-libmpv-android`, `library`
branch): NDK r29, mpv 0.41.0, FFmpeg n8.1.3 (`Lavc62.28.103`).
`buildscripts/scripts/mpv.sh` pins `-Dgpl=false -Diconv=disabled -Dlua=enabled
-Dlibmpv=true -Dcplayer=false -Dmanpage-build=disabled` (it does **not** disable
Vulkan/libplacebo; FFmpeg is built `--disable-vulkan`). The FFmpeg script uses
`--disable-gpl --enable-version3 --enable-mediacodec --enable-libdav1d
--enable-libxml2`; build with
`./download.sh && ./buildall.sh --arch arm64 mpv && ./buildall.sh`.

Both need a full FFmpeg cross-build plus libass/dav1d/mbedTLS/libxml2; expect
roughly 15–30 min and a few GB on 12 cores. **Not attempted here**; the
prebuilt is byte-identical in behavior for our API surface. **[I]**

## 4. Integration seams

### 4.1 Software render API (Phase 3, recommended)

The API sequence, from `/usr/include/mpv/render.h` (mpv 0.42 headers) and the
rsmpv 0.2.1 source:

1. Create the core with `vo=libmpv` (`Engine::video()` does this) and
   `mpv_initialize` before playback.
2. `mpv_render_context_create(ctx, core, params)` with
   `MPV_RENDER_PARAM_API_TYPE = MPV_RENDER_API_TYPE_SW` (`"sw"`).
3. Register `mpv_render_context_set_update_callback(ctx, cb, userdata)`.
   The callback fires on **mpv's render thread** and once synchronously during
   registration; do not call non-safe libmpv functions from it.
4. Poll `mpv_render_context_update(ctx)` and, when
   `MPV_RENDER_UPDATE_FRAME` is set, call:
   ```c
   mpv_render_param params[] = {
     {MPV_RENDER_PARAM_SW_SIZE,    &(int[2]){w, h}},
     {MPV_RENDER_PARAM_SW_FORMAT,  "rgb0"},     // or "bgr0"
     {MPV_RENDER_PARAM_SW_STRIDE,  &(size_t){stride}},
     {MPV_RENDER_PARAM_SW_POINTER, pixels},
     {MPV_RENDER_PARAM_INVALID,    NULL},
   };
   mpv_render_context_render(ctx, params);
   ```
   `SW_FORMAT` is a `char*`; `SW_STRIDE` is `size_t*`; `SW_POINTER` is the
   destination buffer. mpv says pointer and stride should be 64-byte aligned
   for fast SIMD; unaligned values can force a full copy. `"rgb0"` leaves the
   4th byte undefined, hence mpv-engine's `px[3] = 0xFF` fixup. **`MPV_RENDER_PARAM_FLIP_Y`
   is ignored by the SW backend.**
5. `mpv_render_context_free(ctx)` before `mpv_terminate_destroy`.
6. **Do not block the UI thread.** `render_sw` blocks until the frame's target
   display time by default. Set mpv property `video-timing-offset=0` (or the
   render param `MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME=false` if the wrapper
   exposes it); our measurement was dominated by this until it was set.

rsmpv already implements 1–5 (`OwnedRenderContext::new_software`,
`render_software`) and mpv-engine wraps it (`Engine::attach_sw_render`,
`Engine::render_sw`, `Engine::render_update`). **No Android-specific code is
needed in this layer.** `rsmpv-sys` already declares every symbol the SW path
needs (`mpv_create`, `mpv_initialize`, `mpv_set_option_string`, `mpv_command`,
`mpv_render_context_create/update/render/free/set_update_callback`,
`mpv_error_string`, `mpv_terminate_destroy`), so no new FFI is required. **[V]**

The Android crate change is correspondingly small:

```toml
# android/Cargo.toml
mpv-engine = { path = "../vendor/mpv-engine", default-features = false }
```

plus: un-gate the `#[cfg(not(target_os = "android"))]` video blocks in
`gpui/src/lib.rs` (`VideoMode`, `VideoInput`, `VideoSession`, `load_video_input`,
the video timer), and drop `libmpv.so` into
`android/gradle/app/src/main/jniLibs/arm64-v8a/`. **[V code shape; U device]**

Practical mpv options for Android Phase 3:

```text
vo=libmpv
hwdec=mediacodec-copy   # decode on MediaCodec, copy NV12 back to CPU; falls back
                        # to software decode for unsupported codecs
ao=opensles             # no JavaVM needed; ao=audiotrack needs av_jni app ctx
video-timing-offset=0   # do not block render_sw on display time
keep-open=always
```

`mediacodec-copy` is documented in mpv's manual as "copies video back to
system RAM (Android only)". **[V]**

### 4.2 The GPUI texture-surface seam

`vendor/gpui_ce_wgpu/src/wgpu_renderer/surfaces.rs` still selects
`surfaces/unsupported.rs` for Android: the cfg lists contain `linux`,
`freebsd`, `macos`, wasm, Windows — **not `android`**. The patch from docs/13 is
still pending and is exactly:

- add `target_os = "android"` to the `gpui_render::shaders` import gate;
- add it to the `#[path = "surfaces/texture.rs"] mod platform;` selection;
- add it to the `not(any(...))` fallback so Android no longer reaches
  `unsupported.rs`;
- add it to the `SurfaceBinding` / `frame_stats` gates.

`surfaces/texture.rs` already does what we need: downcast
`gpui::SurfaceSource::Texture { texture, .. }` to `wgpu::Texture`, create a
`TextureView`, and draw it through the normal surface pipeline with
`SurfaceColorFormat::Rgba`. **[V]**

The Phase 3 render loop is then the existing desktop software fallback:

```text
mpv render thread / 30 fps timer
  -> engine.render_sw(w, h, &mut rgba)     // CPU, no GL
  -> queue.write_texture(rgba -> one reused wgpu::Texture, Rgba8Unorm)
  -> SurfaceSource::Texture(texture)        // gpui_ce_wgpu draws it
```

Keep the texture `Rgba8Unorm`, one allocation reused, capped at 720p (or
1080p) by `software_render_size`. Do the `render_sw` + upload on a worker or
the shell timer, never inside `Root::render` (it is blocking). **[V from
docs/13 + code; U device]**

### 4.3 `--wid` / SurfaceView route

mpv-android's `BaseMPVView.kt` + `render.cpp` show the exact route:

```text
MPVLib.setOptionString("vo", "gpu")            // or gpu-next
MPVLib.setOptionString("gpu-context", "android")
MPVLib.setOptionString("opengl-es", "yes")
MPVLib.setOptionString("hwdec", "mediacodec")  // or mediacodec-copy
MPVLib.setOptionString("ao", "audiotrack,opensles")
MPVLib.setOptionString("android-surface-size", "WxH")
MPVLib.attachSurface(holder.surface)           // sets wid to the Surface jobject
```

`render.cpp` does:

```cpp
surface = env->NewGlobalRef(surface_);
int64_t wid = reinterpret_cast<intptr_t>(surface);
mpv_set_option(g_mpv, "wid", MPV_FORMAT_INT64, &wid);
```

mpv's `video/out/android_common.c` converts that `jobject` with
`ANativeWindow_fromSurface(env, surface)` and requires a JNI env from
`MP_JNI_GET_ENV`, i.e. the JavaVM must already be registered. (Although
`client.h` describes `wid` as X11/win32/macOS only, Android is special-cased
here.) mpv-android does this in `main.cpp`:

```cpp
env->GetJavaVM(&g_vm);
av_jni_set_java_vm(g_vm, NULL);
global_appctx = env->NewGlobalRef(appctx);
av_jni_set_android_app_ctx(global_appctx, NULL);
```

These are FFmpeg functions (`av_jni_set_java_vm` /
`av_jni_set_android_app_ctx`). In the modular builds they are exported by
**`libavcodec.so`** (mpv-android and FlowVid both export all four
`av_jni_{get,set}_{java_vm,android_app_ctx}`; verified in
`flowvid_extract/jni/arm64-v8a/libavcodec.so`). media_kit's self-contained
`libmpv.so` exports only `av_jni_set_java_vm` / `av_jni_get_java_vm`, so
`ao=audiotrack` is not guaranteed with that artifact — use `ao=opensles` for
the spike. A Rust shell would call the setters through the `jni` crate from
`JNI_OnLoad`/the Activity callback, then pass the `Surface` pointer as `wid`.
**[V]**

There is also a Vulkan Android VO in mpv
(`video/out/vulkan/context_android.c`, `VK_KHR_android_surface`) used by
`--gpu-api=vulkan --gpu-context=android`. media_kit's build disables Vulkan, so
this only works with FlowVid/mpv-android-style builds. **[V]**

**`vo=mediacodec_embed` is the lowest-overhead Surface route.** mpv's manual:

```text
mediacodec_embed (Android)
  Renders IMGFMT_MEDIACODEC frames directly to an android.view.Surface.
  Requires --hwdec=mediacodec, --vo=mediacodec_embed and
  --wid=(intptr_t)(*android.view.Surface).
  ... many of mpv's features (subtitle rendering, OSD/OSC, video filters,
  etc) are not available with this driver.
```

mpv-android sets `HWDECS = "mediacodec,mediacodec-copy"` and offers
`vo=gpu`/`gpu-next` with `gpu-context=android`; `mediacodec_embed` is the
zero-copy, Surface-only alternative. It is **unusable for in-UI compositing**:
mpv never exposes the frame to us, so the only way to show it is the native
SurfaceView, and subtitles/OSD/filters are unavailable. `vo=gpu` with
`gpu-context=android` keeps those features but still renders to a Surface, not
to a wgpu texture. **[V]**

**The UI cost:** a native `SurfaceView` is always composed above GPUI's
surface. Video controls drawn by GPUI over the video rect will be hidden.
In-UI controls require a second native view/Compose layer on top of the mpv
SurfaceView, or accepting controls outside the video rect. This is the main
reason to prefer Phase 3 for the spike.

### 4.4 Phase 4: AHardwareBuffer → EGLImage/GLES FBO → wgpu

Device evidence from `/home/foxyz/.claude/jobs/f0465b75/tmp/vkjson.txt`
(Xiaomi 2312DRA50G, Adreno 710, driver reports Vulkan 1.4):

| Extension | Present |
|---|---|
| `VK_ANDROID_external_memory_android_hardware_buffer` | **yes** |
| `VK_KHR_external_memory_fd` | yes |
| `VK_KHR_external_semaphore_fd` | yes |
| `VK_KHR_sampler_ycbcr_conversion` | yes |
| `VK_EXT_queue_family_foreign` | yes |
| `VK_EXT_external_memory_dma_buf` | no |
| `VK_EXT_image_drm_format_modifier` | no |

So the **AHB import extension exists**, but the Linux DMA-BUF/DRM-modifier path
does not. wgpu-hal 29 (vendored) enables `external_memory_fd`,
`external_memory_dma_buf`, `image_drm_format_modifier` and win32, but **not
`VK_ANDROID_external_memory_android_hardware_buffer`**; no AHB import plumbing
was found in wgpu-hal 30.0.2 either. A patch is required. **[V]**

**Design (mirrors the existing desktop export backend):**

1. On a dedicated render thread, create an EGL display/context for GLES3
   (`eglGetDisplay(EGL_DEFAULT_DISPLAY)` / `eglGetPlatformDisplay`, config with
   `EGL_OPENGL_ES3_BIT_KHR` and `EGL_PIXEL_FORMAT_RGBA_8888`, a 1×1 pbuffer or
   `EGL_KHR_surfaceless_context`), make it current. `ndk` 0.9 provides
   `hardware_buffer`, `media::image_reader` and `native_window`, but **no EGL
   module**; use `khronos-egl` (dynamic loading of `libEGL.so`) or raw
   `egl`/`ndk-sys` bindings for this part.
2. For each pool buffer: `AHardwareBuffer_allocate` with
   `AHardwareBuffer_Desc { width, height, layers=1,
   format=AHARDWAREBUFFER_FORMAT_R8G8B8A8_UNORM,
   usage=GPU_SAMPLED_IMAGE|GPU_FRAMEBUFFER }`;
   `eglGetNativeClientBufferANDROID` + `eglCreateImageKHR(EGL_NATIVE_BUFFER_ANDROID)`;
   `glEGLImageTargetTexture2DOES`; attach as the FBO color attachment.
3. `mpv_render_context_render` with `MPV_RENDER_API_TYPE_OPENGL` and
   `MPV_RENDER_PARAM_OPENGL_FBO={fbo,w,h}`. This is exactly what
   `mpv_engine::Engine::attach_gl_render` + `render_gl(fbo, w, h, flip)`
   already expose; the GL context must be current on the calling thread for
   create, every render, and free.
4. Publish barrier: `glFinish()` (the Linux/Windows export backends already use
   this; macOS uses `glFlush`). A fence tier
   (`EGL_ANDROID_native_fence_sync` → `VK_KHR_external_semaphore_fd`) is a later
   optimization; the device supports the Vulkan side.
5. Import the AHB into the wgpu 29 Vulkan device:
   `vkGetAndroidHardwareBufferPropertiesANDROID` for allocation size/type bits;
   create a `VkImage` with `VkExternalMemoryImageCreateInfo{handleTypes =
   ANDROID_HARDWARE_BUFFER_BIT_ANDROID}` (plus `VkExternalFormatANDROID` only if
   YCbCr); allocate `VkDeviceMemory` with
   `VkImportAndroidHardwareBufferInfoANDROID`; bind; wrap with wgpu-hal's
   public `texture_from_raw(..., TextureMemory::External, DropCallback)`.
6. `DropCallback` returns the buffer to the pool after wgpu has retired every
   submission using the texture, exactly like `wgpu_linux.rs`.

**Fork diff, if the engine owns the export path:**

| File | Change |
|---|---|
| `vendor/mpv-engine/src/export/android.rs` | New `Platform` impl: `GlContext` (EGL/GLES init, `make_current`, `begin_render`, `publish_barrier = glFinish`, `proc_address = eglGetProcAddress`) and `SurfaceBuffer` (`AHardwareBuffer_allocate`, EGLImage, FBO, `size`, `delete_gl`, debug `copy_pixels` via `AHardwareBuffer_lock`). Reuse the Linux file's EGL/FBO/render structure; replace GBM with AHB. |
| `vendor/mpv-engine/src/export/wgpu_android.rs` | New `ExportedFrame::into_wgpu_texture`: AHB → `VkImage` import → `texture_from_raw`. Mirror `wgpu_linux.rs`; replace the dmabuf import with AHB properties/import. |
| `vendor/mpv-engine/src/export/mod.rs` | Add `#[cfg(target_os = "android")] mod android;` and the `wgpu_android` import; add an `ExportedFrame::hardware_buffer()` accessor; extend the platform gate in `build.rs` (`export_backend` on Android) and the re-export of `ExportOptions`/`ExportedFrame`. The pool, render thread, update relay, resize, retire/return and DropCallback logic are reusable unchanged. |
| `vendor/wgpu-hal/src/vulkan/adapter.rs` | Enable `VK_ANDROID_external_memory_android_hardware_buffer` at device creation when supported (the same pattern as the existing `image_drm_format_modifier` backport). Possibly ensure `VK_KHR_external_memory` (core 1.1) and `VK_KHR_sampler_ycbcr_conversion` are enabled (sampler YCbCr is already conditional). |
| `vendor/wgpu-hal/src/vulkan/device.rs` | Optional helper `texture_from_android_hardware_buffer`; or keep the ash import in mpv-engine and only use `texture_from_raw` (already public). |

**No-fork alternative:** Phase 4 does **not** require forking mpv-engine at
all. The Android shell can create the EGL/GLES context + AHB-backed FBO and call
the public `Engine::attach_gl_render(proc_address, GlRenderOptions {
block_for_target_time: false, .. }, on_update)` and
`Engine::render_gl(fbo, w, h, flip)`, then import the AHB with its own ash +
`wgpu-hal::texture_from_raw` code. That is a shell-side module (roughly the
same work as `android.rs` without touching the vendored crate) and still needs
the wgpu-hal extension-enablement patch. The fork is worth it only if we want
the engine to own the pool/render-thread machinery symmetrically with desktop.
**[I]**

**True zero-copy decoder frames are out of scope.** MediaCodec's output is a
Surface/AHB; getting it directly into wgpu without the GL render step would
need a custom mpv VO or an `AMediaCodec`/`ImageReader` path outside mpv. The
proposed Phase 4 is a **GPU copy** (decode → mpv GL → AHB), not zero-copy from
the decoder. **[I]**

## 5. Minimal proof: the arm64 probe

### 5.1 What was built

Source: `/home/foxyz/.claude/jobs/f0465b75/tmp/mpv-android/probe-mpv-engine/`
(`Cargo.toml` + `src/main.rs`). It:

- builds `Engine::video()` with `ao=null`, `hwdec=no`,
  `video-timing-offset=0`;
- calls `attach_sw_render`, `load_when_ready`, loops `pump_events` /
  `render_update` / `render_sw(1280, 720)` (overridable via `PROBE_W`/`PROBE_H`);
- writes the first frame as raw RGBA, then prints frames/s, non-black pixel
  fraction and average `render_sw` time.

Artifact:
`/home/foxyz/.claude/jobs/f0465b75/tmp/mpv-android/probe-target/aarch64-linux-android/release/mpv-android-probe`
sha256 `a54edc8d590e9cb68fca8f5d7a009aff9d9c0d0a7281e3db424f30ea30620beb`.

### 5.2 Host validation (same source, system libmpv)

```sh
MPV_LIBRARY_DIR=/usr/lib PROBE_W=640 PROBE_H=360 \
  ./probe-target-host/release/mpv-android-probe fixtures/clip.mp4 frame.rgba 4
```

Output (verified, 2026-11-27):

```text
wrote first frame: frame.rgba (921600 bytes)
loaded
t=1.0s frames=24 fps=23.3 nonblack_avg=220800
...
RESULT frames=75 pixbuf=640x360 nonblack_total=17049600 nonblack_frac=0.9867 failed=false
```

`clip.mp4` is 640×360 H.264, 24 fps, 3 s. A non-black fraction of ~0.99 proves
real decoded pixels, not a blank buffer. **[V]**

Software-render cost, same host (Ryzen 5 5600), target-time blocking disabled:

| Output | `render_sw` avg |
|---|---|
| 640×360 | 0.21 ms |
| 1280×720 | 0.82 ms |
| 1920×1080 | 1.46 ms |

A tight loop re-calling `render_sw` without a new frame is a no-op (mpv skips
it), so measure on new frames, not in a re-render loop. **[V host]**

### 5.3 Run on the phone (user only; not performed by this agent)

```sh
adb push /home/foxyz/.claude/jobs/f0465b75/tmp/mpv-android/lib/arm64-v8a/libmpv.so /data/local/tmp/
adb push /home/foxyz/.claude/jobs/f0465b75/tmp/mpv-android/probe-target/aarch64-linux-android/release/mpv-android-probe /data/local/tmp/
adb push <some clip.mp4> /data/local/tmp/clip.mp4
adb shell 'chmod +x /data/local/tmp/mpv-android-probe'
adb shell 'cd /data/local/tmp && LD_LIBRARY_PATH=/data/local/tmp ./mpv-android-probe clip.mp4 frame.rgba 10'
```

Expected: `RESULT frames≈240 ... nonblack_frac≈0.98 failed=false`, a written
921,600-byte frame at 1280×720, and per-second fps near the clip's frame rate.
For 1080p: prefix `PROBE_W=1920 PROBE_H=1080`. The probe hardcodes `hwdec=no`
(software decode) so the first run isolates the render path; for a decode-path
test change it to `hwdec=mediacodec-copy`. For audio, change `ao=null` to
`ao=opensles` in the probe source (not exercised here). **[U device]**

If the linker rejects `libmpv.so`, check that the pushed binary and library are
both arm64 and that the shell can read `/data/local/tmp`; on Android 10+ some
shells restrict `LD_LIBRARY_PATH`, in which case push to the app's native lib
dir or use `adb shell run-as`. **[U]**

## 6. Recommendation

### 6.1 Order of work

1. **Phase 3 (software `render_sw` → GPUI texture) first.** It is the smallest
   end-to-end proof: one `.so`, one vendored cfg patch, the existing desktop
   fallback path, controls stay in GPUI. Use media_kit v1.1.7 for the spike.
2. **Measure on the phone** with the probe and then in the app at 720p30 and
   1080p30; gate on dropped frames, p95 frame time, RSS and a 60 s
   open/seek/close loop.
3. **Only if software is too slow**, do the native SurfaceView overlay
   (proven, 1–2 pw) or the AHB export (2–4 pw, higher risk). Do not start
   Phase 4 before Phase 3 numbers exist.
4. **For production**, replace the media_kit FFmpeg 6.0 artifact with FlowVid
   v0.1.12-lgpl-9 or a fresh LGPL build; keep the license/notices/source offer.

### 6.2 Effort (estimates)

| Work | Effort |
|---|---|
| Package media_kit `libmpv.so` + load on device | 0.5–1 day |
| Un-gate the Android video session; wire `attach_sw_render`/`render_sw` into the existing timer; 720p cap; settings/seek | 3–5 days |
| Patch `gpui_ce_wgpu` texture-surface cfg and validate RGBA sampling on device | 1–2 days |
| Phase 3 total (incl. device bring-up) | **1–2 pw** |
| Native SurfaceView overlay + JavaVM/JNI + native controls layer | **1–2 pw** |
| AHB export (EGL/AHB + wgpu-hal patch + sync + device validation) | **2–4 pw** |
| Fresh LGPL build pipeline (FlowVid/media_kit recipe) | 1–2 days + CI |

### 6.3 Performance expectations

Host `render_sw` is ~0.8 ms at 720p and ~1.5 ms at 1080p on a 4.4 GHz Zen 3
core. A phone A78/A55 cluster with NEON is roughly 3–6× slower per pixel for
this kind of swscale work, so expect **~2.5–5 ms at 720p and ~5–9 ms at 1080p**
for the conversion alone, plus decode and upload:

- `mediacodec-copy` decode + NV12→CPU copy: ~1–3 ms at 720p/1080p (codec and
  bitrate dependent); software H.264 decode is more.
- RGBA upload: 720p = 3.7 MB/frame (~110 MB/s at 30 fps), 1080p = 8.3 MB/frame
  (~250 MB/s); `queue.write_texture` plus GPU sampling.
- **720p30 should be comfortable; 1080p30 is plausible but not guaranteed;
  1080p60 is unlikely.** Cap the first slice at 720p and measure. **[I]**

The software path costs CPU/heat/battery versus a direct Surface; it is a
bring-up path, not the final performance answer.

### 6.4 Risks

| Risk | Mitigation |
|---|---|
| `gpui_ce_wgpu` texture surface untested on Android | Patch is mechanical (docs/13); device-test colors/alpha/tearing before building features. |
| `render_sw` blocks on target time | `video-timing-offset=0` (verified); never call from `Root::render`. |
| Decode: media_kit's FFmpeg 6.0 / MediaCodec coverage | Use `hwdec=mediacodec-copy`; fall back to software; production rebuild on FlowVid/FFmpeg 8.1+. |
| Audio: focus/ducking/latency; `ao=audiotrack` needs app ctx | Start with `ao=opensles`; add AudioFocus via Kotlin/JNI later. |
| Android lifecycle/background | Pause/stop and release the engine on background; keep the render thread off the UI thread. |
| 16 KB pages | Both verified libs are `0x4000` aligned; verify all packaged `.so`s. |
| GPL contamination | Use `-Dgpl=false` + LGPL FFmpeg; ship notices/source; never use the mpv-android GPL APK's lib. |
| AHB extension absent on another device | Adreno 710 has it; gate Phase 4 on `vkjson` and fall back to software. |
| wgpu-hal fork maintenance | Same model as the existing DRM-modifier backport; remove when the shell moves to a wgpu version with AHB support. |

## 7. Verified vs unverified

| Claim | Status |
|---|---|
| libmpv arm64 prebuilts exist, are LGPL, 16 KB aligned, export the render API | **[V]** |
| media_kit v1.1.7 is a single self-contained `libmpv.so`; FlowVid/mpv-android are modular | **[V]** |
| `mpv-engine` cross-compiles and links for `aarch64-linux-android` with `MPV_LIBRARY_DIR`; export/wgpu features no-op | **[V]** |
| SW render produces real RGBA frames (host run) | **[V]** |
| Host `render_sw` cost 0.21/0.82/1.46 ms at 360p/720p/1080p | **[V]** |
| mpv uses `av_jni_set_java_vm`; `wid` is the Surface `jobject`; `mediacodec-copy` exists | **[V source]** |
| GPUI texture surface is gated off on Android today | **[V code]** |
| Adreno 710 exposes `VK_ANDROID_external_memory_android_hardware_buffer` | **[V vkjson]** |
| wgpu-hal 29/30 enable AHB import | **No [V]** |
| Phone SW-render fps, decode cost, upload cost | **[U]** |
| Phase 3 end-to-end in GPUI (patch + texture sampling) | **[U device]** |
| AHB export works with correct sync on this device | **[U]** |
| Audio (`opensles`/`audiotrack`) and focus behavior | **[U]** |

## 8. Artifacts

Base: `/home/foxyz/.claude/jobs/f0465b75/tmp/mpv-android/`

| Path | What |
|---|---|
| `lib/arm64-v8a/libmpv.so` | media_kit v1.1.7 LGPL libmpv, sha256 `adf83fde...` |
| `probe-target/aarch64-linux-android/release/mpv-android-probe` | arm64 probe binary, sha256 `a54edc8d...` |
| `probe-mpv-engine/` | Probe source and `Cargo.toml` (the exact build recipe). |
| `probe-target-host/release/mpv-android-probe` | Host probe used for validation. |
| `downloads/media-kit-libmpv-arm64-v1.1.7.jar` | Canonical media_kit artifact, sha256 `4363dfa5...` |
| `downloads/flowvid-libmpv-v0.1.12-lgpl-9.aar` | FlowVid LGPL AAR, sha256 `b3bc7cb5...` |
| `downloads/flowvid_extract/jni/arm64-v8a/` | FlowVid arm64 `.so` set. |
| `downloads/mpv-android-arm64.apk` | GPL reference APK, sha256 `0b0e0a53...` |
| `downloads/media_kit_libs_android_video-1.3.8.tar.gz` | media_kit wrapper package. |
| `SHA256SUMS.txt` | Checksums for all of the above. |

## 9. Sources

- mpv `Copyright`, `meson.options`, `DOCS/compile.md`, `DOCS/man/options.rst`,
  `video/out/android_common.c`, `video/out/vulkan/context_android.c`,
  `video/out/opengl/context_android.c`, `misc/jni.c`:
  `https://github.com/mpv-player/mpv`
- libmpv client/render headers: `/usr/include/mpv/{client,render,render_gl}.h`
  (mpv v0.42.0 package) and the ISC header text.
- mpv-android: `https://github.com/mpv-android/mpv-android`
  (`app/src/main/jni/{main,render}.cpp`, `BaseMPVView.kt`, `MPVView.kt`);
  F-Droid package `https://f-droid.org/packages/is.xyz.mpv/` (same
  `2026-09-17-release`, versionCode 48)
- media_kit Android build: `https://github.com/media-kit/libmpv-android-video-build`
  (`buildscripts/scripts/mpv.sh`, `flavors/default.sh`, `include/depinfo.sh`)
- media_kit package: `https://pub.dev/packages/media_kit_libs_android_video`
  (1.3.8) and release JAR v1.1.7
- FlowVid: `https://github.com/flow-vid/flowvid-libmpv-android`
  (release `v0.1.12-lgpl-9`, `buildscripts/scripts/{mpv,ffmpeg}.sh`)
- Octans: `https://github.com/octans-media/open-octans-player-runtime`
- libmpv2: `https://github.com/kohsine/libmpv-rs` (crate `libmpv2` 7.0.1)
- rsmpv: `https://github.com/ophymx/rsmpv` (crate `rsmpv` 0.2.1)
- Cinebox: `https://github.com/dexsper/cinebox`
- Device Vulkan extensions: `/home/foxyz/.claude/jobs/f0465b75/tmp/vkjson.txt`
