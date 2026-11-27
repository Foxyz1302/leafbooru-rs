# leafbooru-rs — project facts

Experimental Rust port of **leafbooru** in pursuit of better performance. **Goal: port leafbooru off Flutter and beat it on measured performance.** The UI stack is not settled before the probe: egui/eframe is the existing baseline; GPUI (gpui-kit, gpui-ce, wgpui, NSH embedding) is the main candidate family. **Starsync is not being remade and is out of scope.** The anchor is `docs/GOAL.md`; read it and `docs/README.md` first.

## Commands

- Always: `CARGO_TARGET_DIR=/home/foxyz/opencode-probe-target`. Never build into `/mnt/torrents` (disk was full; ~13 GB free).
- `cargo check --workspace`
- `cargo test -p leafbooru-core` (36 tests, offline/synthetic)
- `cargo check -p leafbooru-renderer --features mpv,color-chain`
- `cargo run -p leafbooru-desktop` (egui baseline/reference)
- `cargo run -p leafbooru-gpui` (fast iteration only; debug gpui/wgpu is much slower)
- `cargo run --release -p leafbooru-gpui` (perf/feel checks; release binary ~53 MB, fresh build ~3.5 min)
- `cargo run -p leafbooru-gpui-kit-probe --bin input_check` (gpui-kit 0.11 headless probe)
- Android: no `rustup`/`aarch64-linux-android` std and no reliable device here; no APK can be built. Do not claim otherwise.
- `cargo test -p leafbooru-gpui-kit-probe` currently crashes rustc (test-harness stack overflow); do not use it as a green gate until fixed.

## Structure

- `core/` — models, state, cache, fixtures, waterfall replay, HTTP parsers/tests. Strongest part.
- `renderer/` — wgpu 30 context, texture upload, blit, mpv import/software fallback. Desktop only.
- `desktop/` — egui/eframe 0.37 + wgpu 30 baseline/reference shell.
- `gpui/` — gpui-ce 0.3 candidate shell (wgpu 29; text/scroll/video defects; not yet accepted).
- `gpui-kit-probe/` — gpui-kit 0.11 feasibility probe (not integrated; candidate evaluation).
- `android/` — host stub + README only; no Android code.
- `docs/` — context, decisions, stack landscape, Rust plan, audit, agent handoff.

## Gotchas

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
- Media downloads support determinate progress: `BooruSource::media_with_progress`, `HttpBooru` chunked read + Content-Length, and `AppState::media_path_with_progress`. Cache hits report a completed download immediately. Video prefs persist in `StoredSettings` (`video_volume` 0–100 default 100, `video_muted`, `video_loop`).
- When mpv export (dmabuf) is unavailable, gpui software video renders **every 33 ms tick** and uploads raw RGBA into one reused `wgpu::Texture` (`Rgba8Unorm`, `SurfaceSource::Texture`), capped at 1920×1080 on the UI thread. The old PNG-per-frame path was ~1 fps and must not come back. Export fallback reuses the session's prepared `path`.
- Settings persist at `$XDG_CONFIG_HOME/leafbooru/config.json` (fallback `~/.config`), written atomically with `0600`: source, last submitted query, and per-source user/key accounts. Login state is never persisted. Credentials are plain text on disk (same policy as Flutter's Hive `booru_auth`); never log them. Startup restores the source/query/fields and silently re-authenticates in the background. Gelbooru credentials can come from `SourceCredentials::from_gelbooru_paste` (full API URL or `&api_key=…&user_id=…`).
- Motion policy: read `docs/08-ANIMATION-AUDIT.md` before adding animation. One-shots only (150–250 ms, `ease_out_quint`), springs only for reversible state, no scroll-driven motion, loops, shimmer, scale/rotate, or per-list layout animation. Every animation must have a correct static end state. `LEAFBOORU_REDUCE_MOTION=1|true|on|yes` enables GPUI reduce motion (GPUI does not read the OS).
- Anonymous Sankaku browsing is capped at 200 posts (`browsing-limit-post` header); later keyset pages return HTTP 408. Do **not** retry 408 — `send_retrying` reports `browsing limit reached (N posts)`. The gpui shell stops auto-paging at the cap, shows a Sign-in footer, and clears `thumb_failed`/`more_error` on successful sign-in. Auto-paging is gated to `Page::Grid` so browsing detail does not burn quota.
- The gpui shell must not call `AppState::thumbnail_path` / `load_more` / `full_path` / `video_path` from `render`: all do blocking network. Thumbnails go through a 4-thread worker keyed by a generation counter; next pages go through `request_more` + `poll_more`; detail full media goes through `load_detail_media` + `poll_detail` (`detail_gen` + post ID guard, `AppState::media_path(id, Full, is_video)`). Every search/source switch bumps `search_gen`; in-flight page results from an older generation are discarded (otherwise a stale page from the previous source is appended and every thumbnail fails with “no media URL for post”). Failed thumbnails are logged to `$TMPDIR/leafbooru-thumb-errors.log` (post ID + error only).
- wgpui 0.4.1 advertises a first-class `WgpuSurface`, but it is a tiny/young project; verify API support and maintenance before betting on it.
- `mpv-engine` export is macOS/Linux/Windows only; Android needs MediaCodec → AHardwareBuffer → wgpu or a native SurfaceView.
- 2026-11-27 decision: attempt a gpui-mobile/gpui_ce_mobile Android spike, software video first, IME non-critical; full plan and environment prep in docs/12-HANDOFF-2026-11-27.md. The phone (Xiaomi 2312DRA50G, Android 16, 120 Hz) is available over wireless debugging.
- Android (docs/09-ANDROID-VIABILITY.md): GPUI is not a viable Android phase-two bet today — gpui-ce 0.3's `gpui_ce_mobile` is pre-alpha (no public source/CI/reference host, missing lifecycle/ANR fixes) and `SurfaceSource::Texture` is compiled out, so video cannot composite into GPUI. Recommended: desktop first, then a native Kotlin/Compose shell over the shared Rust core (Media3 or libmpv + `wid`), measured on the phone against the media-kit baseline (119 fps texture / 4K60). Do not send another desktop research agent for Android; fork mpv-engine for Android only if AHardwareBuffer frames genuinely must land in the UI's wgpu device.
- `media_kit` fork is the Flutter baseline: `Flutter/media-kit-wt/integration`, `docs/rewrite/STATE.md`; ~119 fps overlay/4K60 after fixes. Measure against it when the Android phase starts.
- Do not overclaim. Keep a verified/unverified table; every non-obvious API/version decision gets a primary source.
- Real-display testing is user-owned. Do not launch GUI apps, send input, or kill processes while the user is testing. Ask for an agreed window, or use an isolated display/VM/remote. If a process exits 143, do not assume user action or a crash: check with the user. The gpui-kit probe's 143 was an agent kill while the user was interacting with it; record that as an agent error, not a crash, hang, or user action.
