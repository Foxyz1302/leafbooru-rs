# MASTER PLAN: `leafbooru-rs` — Modular Multi-Platform `gpui-kit` + `gpui-mobile` + `wgpu 30` Architecture

**Read this entire document before running a single command or touching any file.**
This document supersedes all conflicting claims in `AGENTS.md` and `docs/00..22.md`. Do NOT trust old statements in `docs/` that claim `gpui-kit` cannot run on Android or cannot display `wgpu` video textures — those claims were verified false against the actual crate sources.

---

## 1. Post-Mortem: What Was Done Wrong in the Previous Attempt (And Must Never Be Repeated)

1. **Wrong GPUI Fork (`gpui-ce 0.3.0` on `wgpu 29` instead of `gpui-kit 0.11.0` on `wgpu 30.0.1`):**
   - `gpui-ce 0.3.0` uses an older renderer architecture without a hardware depth buffer (`Depth32Float`) or `opaque_quads` pipeline, so every background quad and tile border alpha-blended full-screen overdraw on Adreno (~7+ ms wasted).
   - `gpui-ce 0.3.0` turns every non-1.0 `.opacity(...)` element (spinners, fade-ins) into a **full-viewport 1220×2712 offscreen render target allocation + clear + composite (`3N + 2` passes)**, which tanked Android to 33 fps.
   - `gpui-pre 0.3.14` / `gpui-fast 0.1.19` (the engine inside `gpui-kit 0.11.0`) is **already on `wgpu 30.0.1`**, uses hardware `Depth32Float` early-Z `opaque_quads` (`gpui-pre-wgpu-0.3.14/src/wgpu_renderer.rs:71, 855`), splits hollow border strips (`gpui-pre-0.3.14/src/window.rs:5146`), multiplies element `.opacity()` directly into vertex color in a single pass (`window.rs:5115`), and already includes Android Adreno lifecycle & `Mailbox` present handling (`wgpu_renderer.rs:118, 242, 1100`).
2. **False Claims About `gpui-kit` Mobile & Video Support:**
   - **Fact 1 (Mobile):** Longbridge (creators of `gpui-kit` and `gpui-component`) officially maintains `longbridge/gpui-mobile` (package `gpui-pre-mobile`, library `gpui_mobile`, locally cloned at `/home/foxyz/.claude/jobs/f0465b75/tmp/research/longbridge-gpui-mobile`) and `itsbalamurali/gpui-mobile` (`/home/foxyz/.claude/jobs/f0465b75/tmp/research/gpui-mobile`) specifically to run `gpui-kit` on Android (Vulkan/wgpu) and iOS (Metal/wgpu). Official doc: `gpui-kit/website/docs/mobile.md`.
   - **Fact 2 (Mobile Widgets in `gpui-kit`):** `gpui-kit` (`gpui-base 0.11.0` + `gpui-component 0.11.0`) has built-in mobile support: `gpui_kit::is_mobile()`, mobile touch text selection with grab handles (`crates/base/src/touch_selection.rs`), touch overscroll spring bounce & axis locking (`scroll_bounce.rs`, `overscroll.rs`), touch-drag `Slider`, password-masked `Input` with IME composition, `Sheet` (bottom/side sheets), `Dialog`, `Notification` (toasts), `VirtualList`, long-press `ContextMenu`, and mobile tap-adapted `HoverCard`.
   - **Fact 3 (Video Textures):** `gpui-fast-wgpu 0.1.19` (built into `gpui-kit` via `features = ["gpui-fast"]`) has a first-class cross-platform **`gpui::DynamicTexture`** API (`gpui-fast-wgpu-0.1.19/src/fast/dynamic_textures.rs`) supporting both GPU render targets (`WgpuContext::create_dynamic_texture`) and pooled staging-buffer CPU uploads (`DynamicTexture`) rendered directly by standard `img()` elements across Linux, Windows, macOS, and Android! And on standard `gpui-pre-wgpu`, raw `wgpu::Texture` composition or `zhu0210/gpui-media` / `wgpu-external-frame 0.4.0` works directly on `wgpu 30.0.1`.
3. **Unmaintainable 7,090-Line Single-File Monolith (`gpui/src/lib.rs`):**
   - The previous agent put the entire application, custom widgets, pager physics, waterfall virtualizer, LRU cache, settings modal, and video loop into a single 7,090-line file and a single GPUI `struct Root`.
   - Because there were no child `Entity<T>` views, every 8 ms pager tick, 33 ms video frame, or spinner frame re-ran `Root::render` from top to bottom, and `update_thumbnails` ran `O(N)` allocations inside `render()` on every frame.
   - Worse, nothing was reusable across the user's ~11 media-heavy apps (unlike their Flutter `leaf_widgets` + `leafbooru` split).
4. **Critical GPU VRAM Leak (`remove_asset` without `drop_image`):**
   - In GPUI, calling `ImageSource::from(path).remove_asset(cx)` (`gpui/src/elements/img.rs`) ONLY drops the decoded `Arc<RenderImage>` from `App::loading_assets` (the CPU cache).
   - It **never** calls `cx.drop_image(render_image, Some(window))` (`window.rs:6582`), which is the only method that calls `self.sprite_atlas.remove(...)` (`wgpu_atlas.rs:175`).
   - Without `drop_image`, every thumbnail and full-res image ever viewed remains allocated in `WgpuAtlas` GPU VRAM forever, and re-scrolling to an evicted thumbnail uploads a duplicate GPU tile with a new `ImageId`.

---

## 2. Target Architecture (Multi-App Foundation Mirroring Flutter `leaf_widgets` + `leafbooru`)

The workspace must be cleanly separated into 4 layers. **Hard rule: No source file may exceed 500 lines of code. Split modules early.**

```text
leafbooru-rs/
├── core/                  # (KEEP AS-IS) leafbooru-core: BooruSource, Sankaku/Gelbooru, DiskCache, settings, waterfall_layout
├── crates/
│   ├── leaf-widgets/      # Reusable GPUI + gpui-kit widgets for all ~11 apps (waterfall grid, zoomable image, continuous pager, video controls, chrome)
│   └── leaf-media/        # Reusable mpv-engine + wgpu 30 video bridge (Desktop DMA-BUF/D3D11 + software fallback; Android libmpv render_sw / Surface underlay / AHB)
├── app/                   # Thin leafbooru GPUI app wiring leafbooru-core + leaf-widgets + leaf-media (separate Entity per screen!)
│   └── src/
│       ├── lib.rs         # open_shell(cx) + app init (<150 LOC)
│       ├── main.rs        # Desktop entrypoint
│       ├── root.rs        # Top-level Entity<AppRoot>: navigation, top bar, Sheet/Dialog/Notification hosts (<350 LOC)
│       ├── grid_view.rs   # Entity<GridView>: owns ScrollHandle, visible-band watcher, thumbnail worker pool, and proper GPU atlas eviction (<450 LOC)
│       ├── detail_view.rs # Entity<DetailView>: owns continuous MediaPager, ZoomableImage, DetailSheet, and VideoPlayerView (<450 LOC)
│       └── settings.rs    # Entity<SettingsView>: uses gpui-component Input (with password mask), Switch, Slider, Tabs (<350 LOC)
├── android/               # Thin JNI + SurfaceView host glue over vendor/gpui-mobile (calling leafbooru_app::open_shell)
└── vendor/
    ├── gpui-mobile/       # Vendored itsbalamurali/gpui-mobile (or longbridge/gpui-mobile) bumped to gpui-pre 0.3.14 (or gpui-fast 0.1.19) + 120 Hz pacer + cancel_touch_momentum + pinch
    └── mpv-engine/        # Existing vendored mpv-engine 0.2.1 (with NVIDIA tiled GBM modifier fix + wgpu 30 native support!)

(Note: Once gpui-pre 0.3.14 / wgpu 30.0.1 is active, the old wgpu 29 backport forks vendor/wgpu-hal, vendor/wgpu-external-frame, vendor/gpui-ce, vendor/gpui_ce_wgpu, and vendor/gpui_ce_mobile, plus the dead desktop/ egui and renderer/ crates, can be retired.)

---

3. Environment & Build Rules (Mandatory — Do Not Violate)

1. Build Target & Memory Cap (Never build into /mnt/torrents and never fill zram):
   - Desktop check/build:
systemd-run --user --pipe --wait -p MemoryHigh=8G -p MemoryMax=12G -p MemorySwapMax=0 -- \
  env PATH="$HOME/.cargo/bin:$PATH" CARGO_TARGET_DIR=/home/foxyz/opencode-probe-target \
  cargo check --workspace
   - Release build (ALWAYS judge performance in --release, never debug):
systemd-run --user --pipe --wait -p MemoryHigh=8G -p MemoryMax=12G -p MemorySwapMax=0 -- \
  env PATH="$HOME/.cargo/bin:$PATH" CARGO_TARGET_DIR=/home/foxyz/opencode-probe-target \
  cargo build --release -p leafbooru-app -j 6
   - Android APK build:
systemd-run --user --pipe --wait -p MemoryHigh=8G -p MemoryMax=12G -p MemorySwapMax=0 -- \
  env PATH="$HOME/.cargo/bin:$PATH" CARGO_TARGET_DIR=/home/foxyz/opencode-probe-target \
  ANDROID_NDK_HOME=/opt/android-sdk/ndk/28.2.13676358 \
  cargo ndk -t arm64-v8a -o android/gradle/app/src/main/jniLibs build --release -p leafbooru-android -j 6
2. Filesystem Search Hygiene:
   - NEVER run find /, du /, or grep -r / or scan /mnt.
   - Local reference clones already exist on disk at:
     - /home/foxyz/.claude/jobs/f0465b75/tmp/research/gpui-kit
     - /home/foxyz/.claude/jobs/f0465b75/tmp/research/gpui-mobile (itsbalamurali/gpui-mobile)
     - /home/foxyz/.claude/jobs/f0465b75/tmp/research/longbridge-gpui-mobile (longbridge/gpui-mobile)
     - ~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/ (gpui-kit-0.11.0, gpui-component-0.11.0, gpui-base-0.11.0, gpui-pre-0.3.14, gpui-pre-wgpu-0.3.14, gpui-fast-0.1.19, gpui-fast-wgpu-0.1.19, wgpu-30.0.1, wgpu-external-frame-0.4.0).
3. Content Safety:
   - Default to synthetic fixtures (FixtureSource). Real Sankaku testing is permitted with rating:s (safe) only. Never open, decode, describe, or screenshot booru images/videos or print live tags/URLs/credentials.

---

4. Step-by-Step Execution Plan

Phase 1: Unify the Foundation (gpui-kit 0.11.0 + gpui-mobile on gpui-pre 0.3.14 / wgpu 30.0.1)

Goal: Have one clean GPUI dependency tree (gpui-kit 0.11.0 + gpui-pre 0.3.14 + gpui-pre-wgpu 0.3.14 + wgpu 30.0.1) that compiles for both x86_64-unknown-linux-gnu (Desktop) and aarch64-linux-android (Android).

1. Vendor gpui-mobile and bump its pin to gpui-pre = "=0.3.14" / gpui-pre-wgpu = "=0.3.14" / wgpu = "30.0.1":
   - Start from /home/foxyz/.claude/jobs/f0465b75/tmp/research/longbridge-gpui-mobile (which already includes the host::* JNI APIs that android/src/host.rs uses, plus request_high_frame_rate(120.0) in src/android/window.rs:211), or itsbalamurali/gpui-mobile (which already implements the 0.3.14 Platform trait methods platform_info, gestures, and FrameRequestSource, plus two-finger pinch-to-zoom PR #77).
   - Port the 3 small mobile fixes we proved in vendor/gpui_ce_mobile / vendor/gpui-ce:
     i. set_refresh_rate(hz) + 1-frame pipelined FramePacer (vendor/gpui_ce_mobile/PATCHES.md).
     ii. TouchGestureRecognizer::cancel_momentum (vendor/gpui-ce/PATCHES.md) so closing a detail view cancels any active touch fling.
     iii. Two-finger pinch-to-zoom (PlatformInput::Pinch / on_pinch from itsbalamurali/gpui-mobile#77 / Bombatomica64/Gpui-android).
   - Update WgpuContext::new call in src/android/window.rs to match gpui-pre-wgpu 0.3.14 (WgpuContext::new / WgpuRenderer::new with WgpuSurfaceConfig { preferred_present_mode: Some(wgpu::PresentMode::Mailbox), .. }).
2. Verify gpui-kit initialization on Desktop and Android:
   - On Desktop (main.rs):
gpui_kit::application().run(|cx: &mut gpui::App| {
    gpui_kit::init(cx);
    leafbooru_app::open_window(cx);
});
   - On Android (android/src/host.rs, per gpui-kit/website/docs/mobile.md:67):
     - Do NOT call gpui_kit::application() on Android (desktop platform is cfg-gated out on Android in gpui-kit/Cargo.toml:330).
     - Inside host::start, call gpui_kit::init(app) once, and in host::on_open_window, mount gpui_kit::component::Root::new(view, window, cx).
     - Call gpui_kit::component::input::set_native_touch_selection(true, app) on Android so text inputs use native selection handles cleanly.
     - Bundle/register a default UI font via cx.text_system().add_fonts(...) or verify cosmic-text Android /system/fonts loading so text & icons render identically.
3. Phase 1 Gate:
   - cargo check -p leafbooru-app (Linux desktop) and cargo check --target aarch64-linux-android -p leafbooru-android both succeed with zero wgpu 29 crates in Cargo.lock (only wgpu 30.0.1).

---

Phase 2: Build crates/leaf-widgets (Reusable Multi-App GPUI Components)

Goal: Build the Rust equivalent of your Flutter leaf_widgets crate so leafbooru, Starsync, kemono, and pixiv can share widgets without copying code.

Create crates/leaf-widgets/ with separate, focused modules (<400 LOC each):

1. waterfall.rs (Entity<WaterfallGrid>):
   - A self-contained retained GPUI Entity that owns:
     - ScrollHandle and visible-band tracking (offset, viewport_height, last_width).
     - Rule (No O(N) work in render()): Only recompute waterfall_layout when posts.len() or width changes. Only run visible-tile filtering & LRU eviction when the scroll offset changes by > 16px, a page arrives, or a thumbnail finishes decoding — never unconditionally on every render() call.
     - Rule (Proper GPU Atlas Eviction — Fixing the VRAM Leak):
       Before calling ImageSource::from(path).remove_asset(cx), obtain the loaded Arc<RenderImage> (by storing HashMap<PostId, Arc<RenderImage>> when loaded via window.use_asset::<ImgResourceLoader>(&resource, cx) or a custom gpui::ImageCache implementation) and call:
cx.drop_image(render_image, Some(window));
ImageSource::from(path).remove_asset(cx);
       This guarantees WgpuAtlas::remove frees the GPU tile slot in BucketedAtlasAllocator.
     - Pre-shaped canvas overlays: Keep the fast ShapedLine + canvas chip painting pattern so tile badges cost zero Taffy layout nodes during scroll.
2. pager.rs (MediaPager — Continuous-Coordinate Horizontal Pager):
   - Reusable horizontal pager modeled on Flutter's PageView / PageScrollPhysics (docs/19-PAGEVIEW-AND-INPUT-RESEARCH.md):
     - Single continuous page: f32 coordinate (0.0..=(count - 1) as f32).
     - Claims horizontal touch drags via TouchDragEvent + window.prevent_default() (so gpui-component's desktop Carousel wheel-step bug never happens on mobile flings).
     - Interruptible ballistic spring settle: a new touch-down while Ballistic immediately stops the spring at the current fractional page coordinate.
3. zoomable.rs (ZoomableMedia — Pinch, Pan, Double-Tap Zoom):
   - Implements the leaf_widgets zoom behavior (docs/20-ZOOM-RESEARCH.md):
     - Two-finger pinch-to-zoom around the focal midpoint + pan while scale > 1.01, double-tap (click_count == 2) animated toggle between 1.0× and 2.5× around the tap point, and desktop Ctrl+Wheel / double-click zoom.
     - Axis/boundary handoff: when scale == 1.0 (or panned to the horizontal edge), horizontal drags pass through to MediaPager.
     - Two-tier texture resolution: displays the screen-sized decoded image (v6 cache tier) at 1.0× for instant 120 fps paging, and swaps in the full native-resolution image when scale > 1.1×, dropping the preview/screen-tier image beneath it (window.drop_image) so there is zero double-image overdraw.
4. video_controls.rs (VideoChrome):
   - Reusable overlay controls built with gpui-component's touch-ready Slider (scrubber + volume), play/pause, mute, loop, fullscreen, and auto-hide timer (2.5 s idle).

---

Phase 3: Build crates/leaf-media (Unified wgpu 30 + mpv-engine Video Layer)

Goal: Isolate all mpv / wgpu 30 video plumbing in one crate (crates/leaf-media) so the UI just mounts a <VideoSurface /> element.

1. Desktop (Linux / Windows):
   - Because gpui-kit is on wgpu 30.0.1, vendor/mpv-engine (with its wgpu feature and NVIDIA tiled GBM modifier patch) and wgpu-external-frame 0.4.0 (from crates.io, no wgpu 29 backport fork needed!) match wgpu 30.0.1 directly!
   - Import the exported DMA-BUF / D3D11 frame (or software RGBA fallback) into gpui-fast's DynamicTexture (or gpui-pre-wgpu surface texture) and request animation frames only when mpv signals a new frame while playing.
2. Android (aarch64-linux-android):
   - Use the verified LGPLv3 libmpv.so prebuilt from media_kit v1.1.7 (or FlowVid v0.1.12-lgpl-9, see docs/21-MPV-ANDROID-EXPERIMENT.md — single 16KB-page-aligned .so, dynamically linked in android/gradle/app/src/main/jniLibs/arm64-v8a/libmpv.so).
   - Step 3a (Immediate In-Scene Software Texture Path): vendor/mpv-engine already compiles for aarch64-linux-android in 6 seconds with default-features = false. Use attach_sw_render + render_sw (720p/1080p) → upload RGBA to DynamicTexture / wgpu::Texture. All GPUI controls draw naturally on top.
   - Step 3b (Zero-Copy 4K60 Hardware Decode Upgrade — Two Options):
     - Option A (Hardware SurfaceView Underlay + Hole Punch): Place a second Android SurfaceView behind the GPUI SurfaceView, pass its Surface to libmpv (--wid=<Surface> --vo=gpu --gpu-context=android --hwdec=mediacodec), and paint a transparent hole (rgba(0,0,0,0)) in the GPUI video bounds while rendering VideoChrome on top. Android's Hardware Composer (HWC) composites 4K60 video at 120 Hz with zero GPU copies.
     - Option B (wgpu-external-frame 0.4.0 AHardwareBuffer): Since we are now on wgpu 30.0.1, wgpu-external-frame 0.4.0 already has an Android AHardwareBuffer importer targeting wgpu 30!

---

Phase 4: Assemble app/ (leafbooru-app) Using gpui-component + Retained Child Entities

Goal: Rebuild the leafbooru UI in <1,600 LOC total across 5 clean files instead of 7,090 lines in one file.

1. app/src/root.rs (Entity<AppRoot>):
   - Holds Arc<Mutex<AppState>>, active tab/page, Entity<GridView>, Entity<DetailView>, Entity<SettingsView>, and wraps content in gpui_kit::component::Root (which provides global Sheet, Dialog, and Notification toast hosts).
   - Responsive top bar (1 row on desktop, compact 2-row thumb-friendly header with safe-area insets on Android, Linux CSD window controls on desktop Linux).
2. app/src/grid_view.rs (Entity<GridView>):
   - Wraps leaf_widgets::WaterfallGrid.
   - Subscribes to search generation changes, drives the 4-thread thumbnail worker pool, and triggers keyset cursor auto-paging (request_more) when scrolling near the end.
   - Uses gpui-component Spinner / status footer (handles Sankaku 200-post anonymous cap + Sign-in prompt).
3. app/src/detail_view.rs (Entity<DetailView>):
   - Fullscreen viewer mounting leaf_widgets::MediaPager + ZoomableMedia + leaf_media::VideoPlayer + gpui-component bottom Sheet for post facts & clickable tag pills (colored by TagKind: artist, copyright, character, meta, general).
4. app/src/settings.rs (Entity<SettingsView>):
   - Uses gpui-component's real Input (with .mask(true) for API keys — deleting the 400 lines of hand-rolled TextField!), source selector cards, Gelbooru URL paste parser, video prefs (Slider for volume, Switch for mute/loop), cache size/clear button, and Diagnostics HUD toggle.

---

5. Verification Gates (Must Measure in --release on Real Display & Phone)

Before declaring any phase complete, the agent must verify and report the numbers:
1. File Size & Modularity Gate: wc -l app/src/*.rs crates/*/src/*.rs — verify no file exceeds 500 lines and GridView / DetailView / SettingsView are separate Entity<T> structs.
2. VRAM Leak Gate: Scroll through 200+ thumbnails in --release; verify cx.drop_image is called on eviction and active atlas texture count in WgpuAtlas stays bounded (does not grow monotonically when scrolling back and forth).
3. Desktop Release Gate: Run --release on real display (never Xvfb):
   - 75 fps waterfall scroll with chip overlays visible.
   - Real Sankaku (rating:s) & Gelbooru search, AVIF thumbnails, keyset paging.
   - GPU video playback via mpv-engine + HTTP streaming at display refresh rate.
4. Android Release Gate (Xiaomi 2312DRA50G, Adreno 710, 120 Hz via wireless ADB):
   - 120 fps steady-state waterfall scrolling and detail MediaPager swiping (verified with GPU timestamp & shaded-Mpx counters).
   - .opacity() animations/spinners do not drop framerate (confirming gpui-pre-wgpu's single-pass vertex opacity and hardware depth buffer).
   - Two-finger pinch-to-zoom and double-tap zoom at 120 fps.
   - libmpv video playback with GPUI overlay controls on Android.
