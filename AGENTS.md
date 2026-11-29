# leafbooru-rs — project facts

Experimental Rust port of **leafbooru** in pursuit of better performance. **Goal: port leafbooru off Flutter and beat it on measured performance.**

## Current architecture (2026-11-28 rebuild — read this before the legacy notes below)

The workspace was rebuilt on **gpui-kit 0.11.0 + gpui-fast 0.1.19 + wgpu 30.0.1**
(see `docs/MASTER PLAN.md` and `docs/23-REBUILD-NOTES.md`):

- `core/` — `leafbooru-core` (sources, cache, settings, waterfall layout). Unchanged.
- `crates/leaf-widgets/` — `waterfall`, `pager`, `zoomable`, `video_controls`;
  each module is feature-gated so it can be built alone.
- `crates/leaf-media/` — `VideoPlayer` over vendored `mpv-engine`; frames go into
  GPUI's BGRA8 `DynamicTexture` via `Window::{create,update,paint}_dynamic_texture`.
- `app/` — `leafbooru-app`: `model.rs` (shared state/generations), `root.rs`,
  `grid_view.rs` (+ `grid_view/`), `detail_view.rs` (+ `detail_view/`),
  `settings.rs` (+ `settings/`). `open_shell(cx)` is the entry point.
- `android/` — JNI host over `vendor/gpui-mobile`; Gradle packages `libmpv.so`.
- Retired but kept on disk for reference: `gpui/`, `desktop/`, `renderer/`,
  `gpui-kit-probe/`, and the old `vendor/{gpui-ce,gpui_ce_mobile,gpui_ce_wgpu,wgpu-hal,wgpu-external-frame}`.

Engine facts that are easy to get wrong:

- **gpui-kit is configured with the `gpui-fast` feature** (workspace
  `[workspace.dependencies]`). That is what makes `gpui` = `gpui-fast` and
  `gpui_wgpu` = `gpui-fast-wgpu`; both pin `wgpu =30.0.1`. `gpui-pre-wgpu 0.3.14`
  has no public external-texture path, so video would be impossible without
  `gpui-fast`.
- `gpui_kit::open_window` already wraps the built view in
  `component::Root` (sheets/dialogs/notifications). Do not mount a second Root.
- Desktop startup must use
  `gpui_kit::application().with_assets(gpui_kit::assets::Assets)` or icons render
  blank. `gpui_kit::init(cx)` only initialises layers.
- Android must **not** call `gpui_kit::application()`; the JNI host calls
  `host::start_with_assets(...)`, then `gpui_kit::init`, then
  `leafbooru_app::open_shell`.
- `DynamicTexture` is BGRA8 and is **not** accepted by `img()`; paint it with
  `Window::paint_dynamic_texture`. mpv's `render_sw` emits RGBA, so `leaf-media`
  swizzles. There is no public window GPU handle, so the DMA-BUF path is
  `TODO(gpu-handle)`.
- `Window::use_asset` asserts paint/prepaint; call it from render only
  (`get_asset` is the safe one from event handlers).
- GPU access exists after all: `gpui_wgpu::wgpu_context()` returns the renderer's
  `WgpuContext` (public `device`/`queue`), installed by `WgpuRenderer::new`. The
  old `TODO(gpu-handle)` note was stale. The bundled arm64 `libmpv.so` is built
  with `-Dvulkan=disabled -Dlibplacebo=disabled` (only `gl`/`egl-android`
  contexts and `hwdec_aimagereader`), so the Android zero-copy route is
  `--hwdec=aimagereader` into an `AImageReader` (`RGBA_8888`,
  `GPU_SAMPLED_IMAGE`) passed as `--wid`, then `wgpu-external-frame 0.4.0`
  imports the `AHardwareBuffer` — see `docs/25-VIDEO-ZERO-COPY.md` and the
  fork scaffold in `vendor/gpui-fast-wgpu` (device-creation hook +
  `register_dynamic_texture`/`replace_texture`).
- GPU image eviction must call `Window::drop_image(arc)` before
  `AppState::remove_asset`; `remove_asset` alone only frees the CPU cache.

The legacy notes below (egui baseline, gpui-ce/wgpu 29, egui/GPUI comparison,
Xvfb caveats) describe the retired shells unless a section says otherwise.

## Commands

- Always: `CARGO_TARGET_DIR=/home/foxyz/opencode-probe-target`. Never build into `/mnt/torrents` (disk was full; ~12 GB free there).
- Cap build memory **and forbid build swap**; this is the real fix for the slowly-filling zram (a `--scope` does NOT enforce limits on this system, a transient *service* does):
  - Desktop check: `systemd-run --user --pipe --wait -p MemoryHigh=8G -p MemoryMax=12G -p MemorySwapMax=0 -- env PATH="$HOME/.cargo/bin:$PATH" CARGO_TARGET_DIR=/home/foxyz/opencode-probe-target cargo check -p leafbooru-app`
  - Desktop run (release only for perf/feel): `... cargo run --release -p leafbooru-app`
  - Tests: `... cargo test -p leafbooru-core -p leaf-widgets -p leaf-media`
  - Android library: `... env ANDROID_NDK_HOME=/opt/android-sdk/ndk/28.2.13676358 MPV_LIBRARY_DIR=/home/foxyz/.claude/jobs/f0465b75/tmp/mpv-android/lib/arm64-v8a cargo ndk --platform 26 -t arm64-v8a -o android/gradle/app/src/main/jniLibs build --release -p leafbooru-android -j 6` (`--platform 26` is required: `libnativewindow.so` exists only from API 26)
  - Gradle: `systemd-run --user --pipe --wait -p MemoryHigh=3G -p MemoryMax=5G -p MemorySwapMax=0 -- env JAVA_HOME=/usr/lib/jvm/java-21-openjdk ANDROID_HOME=/opt/android-sdk ./gradlew assembleDebug --no-daemon -Dorg.gradle.workers.max=2` (run from `android/gradle`).
- Verified: capped `cargo check` leaves zram unchanged (peak tracked by systemd, swap 0). Children (Gradle daemons) die with the unit, so no lingering daemons. If a build is OOM-killed inside the cap, lower `-j`/workers rather than raising the limit. One `sudo sh -c 'swapoff /dev/zram0 && swapon /dev/zram0'` reclaims pages already swapped before this rule.
- `cargo check --workspace`
- `cargo test -p leafbooru-core` (offline/synthetic).
- Android (as of 2026-11-27): rustup is installed in user space (`~/.cargo/bin`, stable 1.100.0), `aarch64-linux-android` target and `cargo-ndk 4.1.2` are present; NDK at `/opt/android-sdk/ndk/28.2.13676358`; use `JAVA_HOME=/usr/lib/jvm/java-21-openjdk`; the phone is attached over wireless ADB (arm64-v8a, Android 16). Non-interactive shells do not inherit `~/.cargo/bin` — prefix with `export PATH="$HOME/.cargo/bin:$PATH"`. The LGPL arm64 `libmpv.so` lives at `/home/foxyz/.claude/jobs/f0465b75/tmp/mpv-android/lib/arm64-v8a/` and is already packaged in `android/gradle/app/src/main/jniLibs/arm64-v8a/`.

## Structure

- `core/` — models, state, cache, fixtures, waterfall layout, HTTP parsers/tests. Strongest part; UI-agnostic.
- `crates/leaf-widgets/` — reusable GPUI widgets: `waterfall` (retained grid + GPU atlas eviction), `pager` (`PagerState`, Flutter PageView physics), `zoomable` (`ZoomState`), `video_controls` (chrome). Feature-gated modules; no dependency on `core`.
- `crates/leaf-media/` — `VideoPlayer` (mpv-engine software render → BGRA `DynamicTexture`), `swizzle` math. Desktop compiles mpv's export/wgpu features; Android uses `default-features = false`.
- `app/` — `leafbooru-app`: `model.rs`, `root.rs`, `grid_view.rs`, `detail_view.rs`, `settings.rs`. Thin wiring; separate retained `Entity` per screen.
- `android/` — JNI host (`host.rs`) + Gradle app; vendors `gpui-mobile` from `vendor/gpui-mobile`.
- `vendor/` — `mpv-engine` (tiled DMA-BUF patch) and `gpui-mobile` (ported to gpui-fast; see its `PATCHES.md`).
- Retired shells kept for reference: `gpui/` (7090-line gpui-ce/wgpu-29 monolith), `desktop/` (egui), `renderer/`, `gpui-kit-probe/`, old `vendor/{gpui-ce,gpui_ce_mobile,gpui_ce_wgpu,wgpu-hal,wgpu-external-frame}`.
- `docs/` — context, decisions, research, `MASTER PLAN.md`, `23-REBUILD-NOTES.md`.

## Gotchas

- gpui-fast/gpui-kit specifics: `DynamicTexture` is BGRA8 and only paintable with `Window::paint_dynamic_texture`; `img()` cannot take it. `Window::use_asset` asserts paint/prepaint (use `get_asset` from handlers). Evict images with `Window::drop_image(arc)` **and** `AppState::remove_asset`, never `remove_asset` alone. `gpui_kit::open_window` already wraps `component::Root`; desktop needs `.with_assets(gpui_kit::assets::Assets)`.
- **No per-element backdrop blur in gpui-fast** (no filter/vibrancy in `Style`/`Scene`; only whole-window `WindowBackgroundAppearance::{Blurred,Mica…}`). Do not promise Flutter-style frosted glass; use semi-transparent fills. The retired `gpui-ce 0.3.0` has a backdrop-filter implementation (Apache-2.0) and `docs/24-FROSTED-GLASS.md` records the port plan and the cheap pre-blurred-thumbnail alternative.
- `on_click` fires for `click_count == 1` **before** the double-click callback; debounce single-click actions (~260 ms, below the platform's 400 ms interval) or a double-click also pages/toggles. Mouse drag needs `on_mouse_down`/`on_mouse_move`; `on_click` has no built-in drag suppression unless an `on_drag` is installed.
- Animated GIF/WebP only advance when the `img` element has a stable `.id(...)` (grid and detail both do now). `ImageSource::Render` animates too; it is not a `Resource` limitation.
- Video streaming: pass `MediaLocation.headers` into `VideoSource::Stream` (mpv `http-header-fields`, comma-joined, no commas in values). mpv runs with `cache=yes`, `cache-secs=10`, `demuxer-max-bytes=150MiB`, `cache-pause-initial=yes`; buffer UI reads `paused-for-cache`/`demuxer-cache-time`.
- Grid layout: Settings → Layout → "Justified rows" toggles `GridLayoutMode`; waterfall is the default. The app applies it live from `GridView::sync_layout`.
- Android host: the JNI layer must pass **all** motion-event pointers (`nativeTouch(int[], float[], float[])`); the vendored backend derives pinch from the first two and cancels the pan. `nativeInsets` now updates safe areas (IME folded into bottom). The backend asks for 120 Hz itself; `nativeRefreshRate` only logs.
- Android emulator loop (2026-11-28): `android/gradle/app/build.gradle.kts` has
  `abiFilters = arm64-v8a`, so the APK contains *only* the arm64 lib — the x86_64
  `leafbooru` AVD runs it through ARM translation. Rebuild the **arm64** lib
  before repackaging or Gradle reports everything up-to-date with stale Rust.
  The emulator needs `-gpu swiftshader_indirect` (Vulkan on SwiftShader works).
  Drive it with `adb shell input tap/text/keyevent` and read `run-as
  dev.foxyz.leafbooru cat files/config.json` to check the submitted query;
  `LeafbooruActivity` logs `insets safe=…` and Gboard logs its `EditorInfo`.
- Content: default to synthetic fixtures. The user explicitly permits real Sankaku testing with `rating:s` (safe) only. Never open, describe or screenshot adult media; do not log credentials. Keep real-media inspection to the minimum needed for the bug.
- `leafbooru-rs` is not a git repo; initialize one before substantial work. Audit hashes are in `docs/AGENT-WORK-REVIEW.md`.
- Xvfb is not a visual gate: `khronos-egl` panics at `lib.rs:1779`; mpv GBM export fails (`gbm_bo_create ... AR24/XR24`). Use the real display.
- No UI stack is settled yet. egui/eframe is the baseline; GPUI (gpui-kit, gpui-ce, wgpui, NSH embedding) is the main candidate family. Do not declare a winner before the leafbooru probe.
- gpui-pre 0.3.14 surfaces are macOS/iOS CVPixelBuffer-only; gpui-kit cannot composite an mpv wgpu texture on Linux/Windows through its public API. Verify any workaround (native overlay, patch, separate surface) before choosing it.
- gpui-ce 0.3 uses wgpu 29; `mpv-engine`'s `wgpu` feature targets wgpu 30. The GPUI bridge is export + `wgpu_external_frame` (a GPU copy, not zero-copy). Three vendored forks make it work on NVIDIA Linux (see `vendor/*/PATCHES.md`): mpv-engine allocates tiled GBM buffers and carries the DRM modifier; wgpu-hal 29 enables `VK_EXT_image_drm_format_modifier` (backported from 30); wgpu-external-frame splits the wgpu clear from the raw Vulkan copy to satisfy wgpu 29's encoder-API guard and avoids `clear_texture`. Verified headlessly: frames publish while paused (first frame), import into wgpu 29, readback non-black. Remove the wgpu forks when the shell moves to wgpu 30.
- `gpui_ce_elements = "0.3.0"` provides the real editable text input (`text_input`, `EditableTextState`, `TextChanged`, `default_bindings`). Register `default_bindings()` under `DEFAULT_INPUT_CONTEXT`; it intentionally has no password mask, so the API-key field remains a small masked widget.
- Sankaku post IDs are opaque strings (e.g. `Jbag3Lqq6aQ`), not numeric. `Post.source_id` is the display/source ID; `Post.id` is a stable internal key (numeric IDs preserved, opaque IDs hashed with the high bit set). Never display `Post.id` as the source ID.
- Sankaku `preview_url` thumbnails are AVIF (`image/avif`, magic `ftypavif`), even though `file_url` is JPEG. The `image` crate's `avif` feature only encodes; decoding needs `avif-native` (mp4parse + `dav1d`). Without it, every gpui `img(path)` hits `with_fallback` and the grid reads “Image unavailable”. The workspace enables `avif-native`; `dav1d` links the system `libdav1d` through pkg-config (no meson needed when `dav1d.pc` is present). Regression test: `core::tests::avif_media_decodes_for_ui_shells`.
- Sankaku `/posts/keyset` ignores `page`: it repeats the first 20 posts forever unless the previous response's `meta.next` is sent back as the `next` query param. `Page.next_cursor` + `SearchQuery.cursor` carry it; `AppState::apply_more` drops duplicate IDs and stops when a page adds nothing. Regression test: `core::tests::paging_forwards_cursor_and_dedupes`.
- Sankaku tag `type` is a JSON **number** (1 artist, 3 copyright, 4 character, 8 meta; 5 and others general). Treating numeric types as strings made every tag General. Page size is authoritative at 20 (`AppState::page_size`), matching Flutter.
- Gelbooru image CDN requests need `Referer: https://gelbooru.com/` (Flutter sends it in `thumbnailHeaders`). Without it the CDN answers 302 and a 200 HTML page, which decodes as an image failure with no logged fetch error. Search also needs `Cookie: fringeBenefits=yup`; the anonymous API is 401 now.
- Animated GIF/WebP (`img`) needs a **stable element id** (`.id(("thumb-img", post_id))`). GPUI keeps frame state in `with_optional_element_state(global_id, …)` and only advances/requests animation frames when `global_id` is Some, the window is active and reduce motion is off. Without an id the image is frozen on frame 0. Since 2026-11-26 `remember` also picks `file_url` for gif/webp Full (samples are static) and the media cache key is `v4` so old static samples cannot shadow originals.
- Video posts are classified from `file_type` (`video/*`), `file_ext` or the URL path extension — never `url.ends_with(".mp4")`, because CDN URLs carry query strings. Misclassification shows “image” in facts and tries to decode an MP4 as a picture.
- The media cache must stay file-backed: `leafbooru_core::media_cache_dir()` (`$XDG_CACHE_HOME/leafbooru/media`; Android overrides with `LEAFBOORU_CACHE_DIR`) and `DiskCache` evicts LRU above 2 GiB. Never use `temp_dir()` for it — this desktop's `/tmp` is tmpfs, its pages swap into zram and become resident RAM (a 5.6 GiB video cache held 5.5 GiB of zram; deleting it freed that instantly). Host zram has no resident cap (`mem_limit=0`) and swappiness 150 is forced by `/usr/lib/udev/rules.d/30-zram.rules`. See `docs/22-MEMORY-AND-CACHE.md`.
- Media downloads support determinate progress: `BooruSource::media_with_progress`, `HttpBooru` chunked read + Content-Length, and `AppState::media_path_with_progress`. Cache hits report a completed download immediately. Video prefs persist in `StoredSettings` (`video_volume` 0–100 default 100, `video_muted`, `video_loop`).
- When mpv export (dmabuf) is unavailable, gpui software video renders **every 33 ms tick** and uploads raw RGBA into one reused `wgpu::Texture` (`Rgba8Unorm`, `SurfaceSource::Texture`), capped at 1920×1080 on the UI thread. The old PNG-per-frame path was ~1 fps and must not come back. Export fallback reuses the session's prepared `path`.
- Settings persist at `$XDG_CONFIG_HOME/leafbooru/config.json` (fallback `~/.config`), written atomically with `0600`: source, last submitted query, and per-source user/key accounts. Login state is never persisted. Credentials are plain text on disk (same policy as Flutter's Hive `booru_auth`); never log them. Startup restores the source/query/fields and silently re-authenticates in the background. Gelbooru credentials can come from `SourceCredentials::from_gelbooru_paste` (full API URL or `&api_key=…&user_id=…`).
- Motion policy: read `docs/08-ANIMATION-AUDIT.md` before adding animation. One-shots only (150–250 ms, `ease_out_quint`), springs only for reversible state, no scroll-driven motion, loops, shimmer, scale/rotate, or per-list layout animation. Every animation must have a correct static end state. `LEAFBOORU_REDUCE_MOTION=1|true|on|yes` enables GPUI reduce motion (GPUI does not read the OS).
- Anonymous Sankaku browsing is capped at 200 posts (`browsing-limit-post` header); later keyset pages return HTTP 408. Do **not** retry 408 — `send_retrying` reports `browsing limit reached (N posts)`. The gpui shell stops auto-paging at the cap, shows a Sign-in footer, and clears `thumb_failed`/`more_error` on successful sign-in. Auto-paging is gated to `Page::Grid` so browsing detail does not burn quota.
- The gpui shell must not call `AppState::thumbnail_path` / `load_more` / `full_path` / `video_path` from `render`: all do blocking network. Thumbnails go through a 4-thread worker keyed by a generation counter; next pages go through `request_more` + `poll_more`; detail full media goes through `load_detail_media` + `poll_detail` (`detail_gen` + post ID guard, `AppState::media_path(id, Full, is_video)`). Every search/source switch bumps `search_gen`; in-flight page results from an older generation are discarded (otherwise a stale page from the previous source is appended and every thumbnail fails with “no media URL for post”). Failed thumbnails are logged to `$TMPDIR/leafbooru-thumb-errors.log` (post ID + error only).
- wgpui 0.4.1 advertises a first-class `WgpuSurface`, but it is a tiny/young project; verify API support and maintenance before betting on it.
- `mpv-engine` export is macOS/Linux/Windows only; Android needs MediaCodec → AHardwareBuffer → wgpu or a native SurfaceView.
- 2026-11-27 decision: attempt a gpui-mobile/gpui_ce_mobile Android spike, software video first, IME non-critical; full plan and environment prep in docs/12-HANDOFF-2026-11-27.md. The phone (Xiaomi 2312DRA50G, Android 16, 120 Hz) is available over wireless debugging.
- Android (verified 2026-11-27): `android/` is a working gpui-ce mobile host running the **shared desktop shell** (`gpui/src/lib.rs`, `leafbooru_gpui::open_shell`) — JNI glue over `gpui_ce_mobile::android::host` (plain Activity + SurfaceView, process-lived render thread), Gradle app, cargo-ndk. On the phone (Adreno 710, Vulkan): grid, waterfall, paging, detail, settings, soft keyboard (IME via `gpuiShowKeyboard` + `InputConnection` → `host::ime_event`), Flutter-style SafeArea (insets in dp), responsive two-row top bar/chrome, and swipe left/right between detail posts. Video is cfg-gated off on Android (placeholder). The cdylib must define `android_main` because android-activity is linked transitively. Vendored crates: `gpui_ce_mobile` (host refresh rate + vsync pipeline), `gpui_ce_wgpu` (Android Mailbox/Immediate present, MSAA experiment), `wgpu-hal` (DRM modifier, Windows-only acquire fence). See `vendor/*/PATCHES.md` and `docs/14-ANDROID-FPS-RESEARCH.md`: steady-state scroll is ~34 fps at ~30 ms/frame with ~14 % CPU; pacing fixes did not change it, so the next step is GPU profiling. Core builds for Android with `default-features = false` (no dav1d/avif-native).
- `media_kit` fork is the Flutter baseline: `Flutter/media-kit-wt/integration`, `docs/rewrite/STATE.md`; ~119 fps overlay/4K60 after fixes. Measure against it when the Android phase starts.
- Prior art first: before building a UI primitive or platform seam, check what already exists in the workspace and upstream — `gpui_ce_elements`/`gpui-component` widgets, Zed GPUI PRs/forks, GPUI apps (gpui-mobile, wgpui, gpui-kit), the vendored `gpui_ce_mobile`/`gpui_ce_wgpu`, and the Flutter reference (`leaf_widgets`). Record the options (crate/PR/link, maturity, adopt-or-reject reason) in the task notes before writing code. Hours were once spent rewriting a text field that `gpui_ce_elements::text_input` already provided; "nobody had checked" is not evidence that nothing exists.
- Do not overclaim. Keep a verified/unverified table; every non-obvious API/version decision gets a primary source.
- Agent/file-search hygiene: never run `find /`, `du /`, `grep -r /` or otherwise scan `/mnt` (a ~1 TB backup drive). Scope searches to the repo, `~/.cargo/registry`, `~/.claude/jobs/<job>/tmp`, `/opt/android-sdk`, or `/usr/include`, and wrap anything potentially wide in `timeout 20`. When delegating, give the subagent the exact paths instead of letting it search. A subagent showing as "running" for many minutes is usually an unbounded filesystem scan: check `ps | grep bfs`/`find` and kill that exact PID tree.
- Performance work must be anchored to a working reference on the same hardware before proposing a workaround. For Android UI/graphics the reference is the Flutter build (Flutter/Impeller, Vulkan) running the same waterfall at 120 fps full resolution; for video it is media-kit; for UI cost it is the desktop gpui shell. If the reference is fast, the cost is ours and fixable — measure per-frame counters/phases (docs/14-17) and fix the renderer; do not add scaling or degrade quality to mask it. Only consider a fallback when counters show the cost is irreducible and no vendor-neutral fix exists.
- Real-display testing is user-owned. Do not launch GUI apps, send input, or kill processes while the user is testing. Ask for an agreed window, or use an isolated display/VM/remote. If a process exits 143, do not assume user action or a crash: check with the user. The gpui-kit probe's 143 was an agent kill while the user was interacting with it; record that as an agent error, not a crash, hang, or user action.
