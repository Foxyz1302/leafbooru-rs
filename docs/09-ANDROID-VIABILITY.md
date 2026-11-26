# 09 — Android viability

Research report, 2026-11-27. Tags: **[V]** verified from a primary source or crate source; **[I]** inference/estimate. Full source list at the end of the original report; key links reproduced below.

## Bottom line

- **Do not start a gpui-ce Android spike now.** gpui-ce 0.3.0 does ship an Android backend (`gpui_ce_mobile`), but it is pre-alpha: crates.io-only, absent from the public repo and CI, no reference host, and the published snapshot predates known ANR/lifecycle fixes.
- **Decisive blocker:** `SurfaceSource::Texture` is compiled out on Android and `gpui_ce_wgpu` selects `surfaces/unsupported.rs`. The existing GPU/software video paths do not composite into GPUI on Android; native platform views always draw above GPUI, so in-UI video controls are not possible without a second native UI. **[V]**
- **Recommended path:** a native Kotlin/Compose shell over the existing Rust core, built only after the desktop slice wins. Keep Flutter on Android until then. **[I/recommendation]**
- Forking `mpv-engine` for Android is feasible only for a zero-copy AHardwareBuffer export backend; it is not needed for a SurfaceView/libmpv path and does not solve gpui's wgpu 29/30 mismatch. **[V/I]**

## Verdict table

| Option | Android support | Video | IME/text | Perf risk | Maint. risk | Effort |
|---|---|---|---|---|---|---|
| gpui-ce 0.3 + existing shell | Backend exists (NativeActivity, wgpu Vulkan/GLES, touch, insets, AccessKit), but pre-alpha, no public Android source/CI | No in-tree GPU texture surface; native overlay only; controls cannot draw over video | Implemented but unproven | High, unmeasured | High | 4–8 pw |
| egui/eframe 0.37 | Official Android features, wgpu 30 | Possible via AHardwareBuffer/Media3, plumbing ours | Open Android keyboard/IME issues | Medium | Low–medium | 3–6 pw |
| Slint 1.19.1 | Active Android backend | GL import only; custom integration | Open SwiftKey/IME bugs; licence review | Medium | Medium | 4–8 pw |
| Dioxus 0.7 | WebView by default; WGPU experimental | WebView | Native | High (wrong layer) | Medium | reject |
| Xilem/Masonry | No usable Android support | n/a | n/a | n/a | experimental | reject |
| Kotlin/Compose + Rust core | Native | Media3 `PlayerSurface`/ExoPlayer or libmpv `--wid` | Native Android IME | Low–medium, unmeasured | Low | 3–5 pw |
| Flutter UI + Rust core FFI | Shipping | Existing media-kit fork (119 fps texture / 4K60 on phone) | Native | Low gain | Low | 1–2 pw |
| Makepad | Android tooling | OES SurfaceTexture claimed, unverified | Unverified | Medium | High | 4–8 pw |

“pw” = person-weeks, estimates, excluding visual polish.

## gpui-ce 0.3 Android specifics

**Exists [V]**
- `gpui_ce_platform` depends on `gpui_ce_mobile 0.3.0` for Android; published 2026-10-20 (1,282 downloads, one version).
- Real stack: `android-activity 0.6`, `jni 0.22`, `ndk 0.9`, `accesskit_android`, `gpui_ce_wgpu`, `gpui_ce_parley`; wgpu over Vulkan with OpenGL ES fallback.
- `InputConnection` bridge with composition/selection sync exists.
- `AndroidNdkWindowHandle`; wgpu 29/hal 29 implements Android surfaces (`create_surface_android`, `VK_KHR_android_surface`).
- Platform views: hybrid composition, positioned to element bounds, `set_z_index`; always above GPUI content.

**Does not work [V]**
- No `SurfaceSource::Texture` on Android; `gpui_ce_wgpu` falls through to `surfaces/unsupported.rs` (`DrawError::ExternalSurface`). The current shell's video paths would not compile for Android without cfg-gating.
- Overlay-only native video means GPUI cannot draw seek/pause controls on top.

**Maturity [V]**
- Public `gpui-ce/gpui-ce` has no `gpui_mobile` crate, no Android CI job, and no `examples/mobile`; the 0.3.0 snapshot is pinned before upstream fixes for Activity recreation (#70), edge-to-edge (#75), ANR/main-thread locks (#81/#82); open flinging issue #83.
- Code lineage is a young fork (`itsbalamurali/gpui-mobile`, 554 stars, Apache-2.0 option); upstream calls itself experimental.

## Video on Android

- `mpv-engine 0.2.1` GL (`attach_gl_render`) and software (`attach_sw_render`) seams are **not platform-gated**; only the zero-copy `export` feature is desktop-only. "Cannot drive video on Android" is false; "export is desktop-only" is true. **[V]**
- libmpv on Android is mature: `--wid=<android.view.Surface>` + `--vo=mediacodec_embed --hwdec=mediacodec`, or `--vo=gpu --gpu-context=android`. mpv-android does exactly this; media_kit_video uses `SurfaceProducer` + `wid` with Flutter texture. **[V]**
- The media-kit fork baseline on the owner's phone: texture mode ~119 fps, 4K60; native hybrid composition 57–84 fps. That is the bar. **[V, repo doc]**

**Fork options**

| Path | Work | Verdict |
|---|---|---|
| mpv-engine `wid`/ANativeWindow (native view, no fork) | 1–2 pw shell | Cheapest, proven; no in-tree compositing |
| mpv-engine AHardwareBuffer export (`export/android.rs` + `wgpu_android.rs`) | 2–4 pw, high risk | Feasible; needs wgpu 30 importer or a 29 backport; does not fix gpui |
| libmpv directly in Kotlin shell + SurfaceView | 3–5 days | Recommended for Compose |
| MediaCodec → AHardwareBuffer → wgpu from scratch | 4–8 pw | Not recommended |

Fork kill criteria: if native SurfaceView overlay is acceptable, never fork. If AHardwareBuffer frames cannot reach the target UI's wgpu device at 60 fps with correct YCbCr, no tearing/leaks, within 2 weeks, abandon. For gpui-ce 0.3, kill unless wgpu 29 import or a wgpu 30 upgrade is proven in the same spike.

## Core portability

| Area | Finding | Needed |
|---|---|---|
| HTTP/TLS | reqwest 0.13 blocking + rustls 0.23 + rustls-platform-verifier; aws-lc-rs in lock | Kotlin verifier component + init; `INTERNET` permission; off main thread |
| Paths | `config_path()` uses XDG/HOME, absent on Android | Inject `Context.filesDir`/`cacheDir` via existing `load_settings_from`/`save_settings_to`/`DiskCache::new` |
| Threading | Core has no threads; all blocking | Call from IO dispatcher; never main thread |
| Image decode | `avif-native` → dav1d 0.11.1 | Cross-compile dav1d, or use Android ImageDecoder/Coil |
| FFI | `Arc<dyn>` + `&mut dyn FnMut` | UniFFI facade with concrete functions/callback interface |

Nothing in core assumes a desktop window; portability cost is image decode and the blocking→async boundary.

## Build/toolchain reality (this machine)

- No rustup, no Android std; Android SDK + NDK 28.2 + build-tools 36 + adb present; Java 27 (GPUI docs want 17); no emulator/AVD/device; 17 GB free on `/home`, 12 GB on `/mnt/torrents`.
- A spike needs rustup + Android targets + cargo-ndk + JDK 17; for wgpu AHardwareBuffer, `wgpu-external-frame 0.4` and NDK `glslc`. Performance must be measured on the owner's phone; an emulator is not a gate.

## Recommendation

**Defer Android; use a native Kotlin/Compose shell with the shared Rust core, after the desktop slice wins.**

Decision criteria:
1. Desktop first: if the desktop Rust slice does not beat Flutter on the agreed metrics, do not build an Android Rust UI.
2. Android must beat the phone baseline (media-kit 119 fps texture / 4K60) on startup, p95 scroll frame time, video start/seek, RSS, and a 60 s open/close/seek loop.
3. Reject stacks without in-UI video with overlay controls and real IME (eliminates gpui-ce 0.3, egui today, Dioxus).
4. Two UIs is acceptable: core ~2.9k lines, shells separate.

**Should we send another research agent?** No. The desk research is conclusive enough to choose the architecture. Send agents in this order:
1. Desktop slice (current plan); Android is blocked on it.
2. After the desktop winner: one Compose+core spike agent with the kill criteria above.
3. Only if one-UI is mandatory: one timeboxed gpui-ce Android build agent (2 weeks, first APK in 3–5 days) with the kill criteria.

## Sources (selected)

- https://crates.io/api/v1/crates/gpui-ce ; https://docs.rs/gpui-ce/0.3.0/gpui/_documentation/platforms/index.html ; https://docs.rs/gpui-ce/0.3.0/gpui/_documentation/guides/mobile/index.html
- https://crates.io/api/v1/crates/gpui_ce_mobile ; https://docs.rs/crate/gpui_ce_mobile/0.3.0/source/src/android/text_input.rs ; https://docs.rs/crate/gpui_ce_mobile/0.3.0/source/src/platform_view.rs
- https://github.com/gpui-ce/gpui-ce ; https://github.com/itsbalamurali/gpui-mobile ; https://github.com/longbridge/gpui-mobile
- https://github.com/emilk/egui/issues/5590 ; https://github.com/emilk/egui/issues/2893 ; https://github.com/rust-windowing/winit/issues/4451 ; https://github.com/rust-windowing/winit/issues/4736
- https://github.com/slint-ui/slint ; https://crates.io/api/v1/crates/i-slint-backend-android-activity ; https://github.com/slint-ui/slint/issues/9240
- https://dioxuslabs.com/learn/0.7/guides/platforms/mobile ; https://github.com/linebender/xilem ; https://github.com/makepad/makepad
- https://mozilla.github.io/uniffi-rs/latest/ ; https://github.com/fzyzcjy/flutter_rust_bridge
- https://developer.android.com/develop/ui/compose/lists ; https://developer.android.com/media/media3
- https://mpv.io/manual/master/ ; https://github.com/mpv-android/mpv-android ; https://github.com/media-kit/media-kit
- https://github.com/water-rs/wgpu-external-frame ; https://github.com/rustls/rustls-platform-verifier
