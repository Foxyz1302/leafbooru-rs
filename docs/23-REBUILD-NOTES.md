# 23 — gpui-kit / gpui-fast rebuild: implementation notes

**Branch:** `gpui-kit-rebuild` (from `android-renderer-perf`, 2026-11-28).
**Plan:** `docs/MASTER PLAN.md`.

## Stack as built

| Layer | Choice | Why |
|---|---|---|
| UI facade | `gpui-kit 0.11.0` + `gpui-component 0.11.0` | One dependency, `component::Root` hosts sheets/dialogs/toasts; mobile affordances and touch Slider built in |
| Engine | `gpui-fast 0.1.19` (lib name `gpui`), enabled by `gpui-kit/gpui-fast` | Pins `=30.0.1` wgpu and exposes `DynamicTexture`; `gpui-pre-wgpu 0.3.14` has **no** public external-texture path (only macOS/iOS CVPixelBuffer). Verified against the crate sources |
| GPU | `wgpu 30.0.1` only | `Cargo.lock` contains exactly one `wgpu` version |
| Mobile | `vendor/gpui-mobile` (longbridge fork, ported) | Only place a mobile `Platform` impl exists; gpui-fast has no Android backend. See `vendor/gpui-mobile/PATCHES.md` |

## Layout

```
core/                  leafbooru-core (unchanged apart from AppState::set_query)
crates/leaf-widgets/   waterfall, pager, zoomable, video_controls (feature-gated modules)
crates/leaf-media/     VideoPlayer over vendored mpv-engine -> GPUI DynamicTexture
app/                   model (shared state), root, grid_view, detail_view, settings
android/               JNI host over vendor/gpui-mobile; Gradle app packages libmpv.so
```

Retired from the workspace but kept on disk for reference: `gpui/`, `desktop/`,
`renderer/`, `gpui-kit-probe/`, and the old `vendor/*` forks
(`gpui-ce`, `gpui_ce_mobile`, `gpui_ce_wgpu`, `wgpu-hal`, `wgpu-external-frame`).

## Deviations from the master plan

1. **Desktop video is the software-upload path, not DMA-BUF.** GPUI exposes no
   public `wgpu::Device`/`GpuContext` handle on `Window`, and
   `WgpuDynamicTexture` needs the renderer's own context. mpv renders RGBA via
   `render_sw`; `leaf-media` swizzles to BGRA8 and uploads through
   `Window::create/update_dynamic_texture`. The zero-copy path is marked
   `TODO(gpu-handle)` and needs either an upstream accessor or a small patch.
2. **Android zero-copy is not implemented.** `wgpu-external-frame 0.4.0` can
   import an `AHardwareBuffer`, but mpv-engine has no Android exporter. Android
   ships the software path first, as the plan's Step 3a allows.
3. **Android SurfaceView underlay (`--wid`) is not used.** docs/21 records the
   opposite z-order (native SurfaceView composes above GPUI), so a hole-punch
   underlay would need device work; the in-scene software texture avoids it.
4. **Zoom's native tier is capped.** `AppState` still decodes Full at 1600 px;
   the zoom view uses that tier at every scale. Fetching the untouched native
   file needs a new core API (`media_native`); `ZoomState::wants_full_res` is not
   acted on yet.
5. **Android pinch was implemented locally.** Neither fork had it on Android
   (itsbalamurali's pinch is iOS-only). Two-finger samples now come from the
   full pointer set and become `PlatformInput::Pinch`. A pinch cancels the
   first finger's pan, so it never pages.
6. **Android safe-area insets** are wired end to end: Java `nativeInsets` →
   `host::update_insets` → `AndroidWindow::set_safe_area_insets` →
   `PlatformWindow::insets`; the IME height is folded into the bottom inset and
   `AppRoot` pads its content with `window.insets().effective()`.
7. **`wgpu-external-frame 0.4.0` needs Rust ≥ 1.95.** The installed toolchain
   (1.100) is fine; the crate is not a dependency yet.
8. **Settings is stacked sections, not gpui-component `Tabs`.** The panel is
   split into `settings/{credentials,video_prefs,cache,source_cards}.rs`.
9. **No live perf HUD yet.** `perf_hud` is persisted and toggled in settings,
   but `AppRoot` does not render the overlay (the old 500 ms sampler was not
   ported).
10. **Detail-view gaps accepted for this pass:** keyboard/chevron paging snaps
    (`PagerState` has no animated `snap_to`); the loading state is a spinner,
    not a byte-progress bar; `VideoSource::Stream` carries no header map, so
    authenticated streams may fail; vertical swipe-dismiss is not implemented
    (Back/Esc is the guaranteed path). Fullscreen is true: `AppRoot` hides its
    search bar on `Page::Detail`. The shared `video_chrome` widget is active
    (`app` feature `video`).

## Feedback round 1 (2026-11-28)

Fixed after the first desktop test pass:

- **Paging reset**: appending a page no longer resets the scroll to the top and
  no longer clears in-flight thumbnail loads; evicted visible thumbnails are
  re-attached from the known path instead of waiting forever.
- **Detail GIF/WebP** now animates: the `img` needs a stable `.id(...)`; the
  detail view was missing it (the grid already had one).
- **Video start/loop**: streamed video now sends `user-agent` and
  `http-header-fields` from `MediaLocation.headers` (Gelbooru needs Referer),
  and mpv runs with `cache=yes`, `cache-secs=10`, `demuxer-max-bytes=150MiB`,
  `cache-pause-initial=yes`. `loop-file=inf` now has a seekable cache.
- **Buffering UI**: `paused-for-cache` + `demuxer-cache-time` feed a buffered
  span and a buffering label in the seek band.
- **Input**: single click is debounced (260 ms) so a double-click no longer
  pages first; plain wheel zooms around the cursor (Shift+wheel pages); mouse
  drag pans while zoomed; drag does not emit a click.
- **Video chrome**: 3 s auto-hide over playing video, gradient scrims top and
  bottom, uosc-style capsules, buffered/played spans, times inside the band,
  keyboard shortcuts (Space/K, J/L, M, ↑/↓, `[`/`]`, Shift+L, digits, Home).
- **Theme**: dark by default (`Theme::change(ThemeMode::Dark)`).
- **Chips**: Flutter parity — file size, resolution tier, extension top-left,
  duration top-right, AI/copyright/artist badges bottom-left with the Flutter
  palette; score/rating chips removed.
- **Grid layout toggle**: Settings → Layout → "Justified rows" (full-width rows,
  equal heights, cover-cropped); waterfall remains the default.
- **Performance HUD**: renders when Settings → Performance HUD is on.
- **Startup restore**: the last submitted query is persisted and restored into
  the search box and run on start; stored credentials are silently
  re-authenticated first (status "Signing in…"), falling back to an anonymous
  search if sign-in fails. Source switches load that source's own account.
- **Linux client-side titlebar restored**: 32 px custom bar with drag strip,
  double-click maximize, minimize/maximize/close gated by platform
  capabilities, and real resize edge/corner zones (`Window::start_window_move`
  / `start_window_resize`).
- **Thumbnail scheduling**: the FIFO worker channel became a cancellable
  priority queue — every visible-band change drops queued offscreen requests
  so the tiles on screen go first. The image LRU no longer evicts tiles inside
  the visible band (the cap is soft when the band itself exceeds it), which
  stops loaded thumbnails from reverting to "Loading…" while scrolling.
- **Justified trailing row** stays at the target height instead of being
  pre-stretched, so appending a page cannot resize the row the user is
  looking at.
- **Restored layout mode** is applied to the grid in `GridView::new`; before,
  `sync_layout` only reacted to changes, so a stored "justified" looked
  waterfall after restart until toggled twice.
- **Aspect mismatch**: when a decoded thumbnail's aspect differs from the API
  metadata by >4% (usually posts with missing `width`/`height`, where the
  fallback cell is square), the tile uses `ObjectFit::Contain` and letterboxes
  instead of cropping the subject.
- **Full media quality**: `full_media_url` now always prefers the original
  `file_url` (the `sample_url` is a downscaled derivative; Gelbooru's made the
  viewer look preview-sized). `AppState` cache key v7 decodes Full natively on
  desktop; Android keeps a 1600 px cap to protect the atlas.
- **Gelbooru tag types**: post search still returns an untyped tag string; the
  core now resolves types from `s=tag&q=index` in batches of 100 (mapping
  1/3/4/5 → artist/copyright/character/meta), persists them to
  `gelbooru-tag-types.json`, and applies them to the page before it reaches the
  UI (Flutter's `_resolveTagTypes` equivalent).
- **Grid sizing**: Settings → Sizing exposes justified row height (140-360 px)
  and waterfall tile width (160-420 px); applied live via the widget setters.
- **Desktop scrolling**: Settings → Layout adds "Smooth wheel scrolling" (eased
  target instead of instant deltas) and "Drag to scroll" (left-button pan; a
  drag suppresses the tile click). Both persisted. Drag release now coasts
  with iOS-style momentum (0.998/ms, 30 px/s stop, 8000 px/s cap), and every
  drag step refreshes the visible band so `NearEnd`/auto-paging still fires;
  the drag clamp uses the scroller's real `max_offset`, not the content math.
- **App bar doubles as the window titlebar on Linux CSD**: the separate 32 px
  titlebar row is gone. The brand block and a spacer are drag handles,
  window controls sit at the right of the 44 px app bar, and the detail view
  gets a slim 30 px drag/control row. `WindowDecorations::Client` remains.

- **Frosted chips (no-fork "Architecture A")**: on decode, each tile gets a
  48 px box-blurred copy of its thumbnail; chips paint that image tile-locally
  (GPUI `paint_image` crops it to the chip), so the blur moves with the tile and
  stays correct while scrolling at zero per-frame cost. Tint alpha adapts to the
  blurred image's luminance and a 1 px specular/opposing rim is drawn. Setting:
  Settings → Layout → "Frosted chips". Blurred atlas images are dropped with
  their overlay cache (bounded band +64). See `docs/24-FROSTED-GLASS.md`.

Known limits after this round:

- **No per-element backdrop blur in `gpui-fast`.** True frosted glass (Flutter's
  `BackdropFilter`) is not available in the active engine; chips use Flutter's
  non-blur composition. The retired `gpui-ce 0.3.0` did implement backdrop
  filters, and `docs/24-FROSTED-GLASS.md` records the port plan and cheaper
  pre-blurred-thumbnail option.
- Keyboard paging still snaps (`PagerState` has no animated `snap_to`).
- Drag-to-scroll for the desktop grid is not implemented (use the wheel).
- Native zoom tier remains the 1600 px `Full` image.

## Verification log

| Gate | Status |
|---|---|
| Desktop `cargo check --workspace` (new tree) | PASS, no warnings from app/crates |
| Android `cargo check --target aarch64-linux-android -p leafbooru-android` | PASS (needs NDK `CC/AR` env for `aws-lc-sys`) |
| Vendored backend `cargo check --target aarch64-linux-android` | PASS |
| `cargo test -p leafbooru-core` | 40 passed |
| `cargo test -p leaf-widgets -p leaf-media` | 19 + 7 passed |
| No wgpu 29 in `Cargo.lock` | PASS (only 30.0.1) |
| File-size rule (≤500 LOC; `settings.rs` parent ≤400) | PASS |
| Desktop `--release` build | PASS (`target/release/leafbooru`, 76 MB) |
| Desktop run on the real display | user-owned (not launched by the agent) |
| Android APK build (`cargo ndk --platform 26` + `gradlew assembleDebug`) | PASS (`app-debug.apk`, debug build; packages `libleafbooru_android.so` (58 MB unstripped) + `libmpv.so`) |
| Android device run / 120 Hz counters / pinch | user-owned, pending |
| VRAM eviction bounded | code path in place (`drop_image`); measured check pending |

## Build commands

Desktop check:

```sh
systemd-run --user --pipe --wait -p MemoryHigh=8G -p MemoryMax=12G -p MemorySwapMax=0 -- \
  env PATH="$HOME/.cargo/bin:$PATH" CARGO_TARGET_DIR=/home/foxyz/opencode-probe-target \
  cargo check -p leafbooru-app
```

Android library (needs the LGPL libmpv for linking; packaged from
`android/gradle/app/src/main/jniLibs/arm64-v8a/libmpv.so`):

```sh
MPV_LIBRARY_DIR=/path/with/libmpv.so \
ANDROID_NDK_HOME=/opt/android-sdk/ndk/28.2.13676358 \
cargo ndk --platform 26 -t arm64-v8a -o android/gradle/app/src/main/jniLibs \
  build --release -p leafbooru-android
```
