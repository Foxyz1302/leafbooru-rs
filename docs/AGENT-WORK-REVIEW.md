# Agent Work Review — `leafbooru-rs`

**Review type:** independent retrospective audit. **Date:** 2026-11-26.
**Scope:** the Rust port at `/mnt/torrents/G_drive_backup/.Projects/SoyDev/leafbooru-rs`, the Flutter reference at `Flutter/leafbooru`, and the media-kit fork at `Flutter/media-kit`.
**Constraint honoured:** no real booru media was opened, decoded, described, or screenshotted. All UI evidence below is from synthetic fixtures. I did not inspect `/tmp/opencode/ui1.png`, `ui-grid.png`, `ui-detail.png`, `ui-tags.png`, `app.js`, `ent.ndjson`, or the JSON dumps because they may contain non-synthetic material.

**How to read this report:** statements marked **Fact** are directly observed (file, command output, screenshot, log). Statements marked **Inference** are code-path conclusions that I did not execute end-to-end. **Confidence** is my judgement, not a measurement.

---

## 1. Executive summary

The repository is real, not vapour: **4,044 lines of Rust**, six workspace crates, a clean UI-agnostic core, a working desktop wgpu/mpv slice, a running gpui-ce shell, and a real gpui-kit feasibility probe. The core unit tests pass, the workspace checks, and the headless gpui-kit input binary produces the claimed output.

But this is **not a port of the Android booru browser**. There is no Android binary, no Android video path, no runnable Android UI, and no usable networked booru source. What exists is a **desktop fixture browser plus two desktop UI spikes and a probe**. The chosen gpui shell has a broken custom text field, a sign-inverted scroll windowing bug, a video fallback that freezes after one frame, and no working HTTP credentials UI. The desktop egui shell has a working grid/video fallback but stretches media to the wrong aspect and has a stale-cache defect that reproduces the very waterfall gaps the previous agent reported fixing.

The previous agent also overclaimed in several places:

- the gpui-kit “caret geometry” check is `text_bounds().is_some()`, not caret geometry, and the “masked” display value is the raw text;
- the gpui scroll A/B numbers are reproducible (`AE=582651`, then `AE=0`), but the scrolled state is a **blank viewport**, not evidence of usable scrolling;
- the gpui software video fallback does **not** update ~1/s; it renders one frame and freezes;
- “waterfall fixed” is true only with a fresh cache; the existing cache from before the fixture change still shows large gaps;
- the conclusion that gpui-ce is only “half” an Android/iOS path checked `gpui_ce_mobile` but missed `gpui_ce_ios`; gpui-ce 0.3.0 has both mobile backends;
- “gpui-kit is desktop+WASM only” is too absolute: 0.6.2 added experimental iOS/Android hosting, though the official docs still call it experimental and desktop-first;
- the native-shell GPUI backend is described as “in development” from the gpui-kit README, while nsh.dev now documents a shipping GPUI backend;
- the AGENTS command `cargo test` for the whole workspace does not pass: the gpui-kit probe’s binary test harness crashes rustc with a stack overflow/SIGSEGV in this environment.

The media-kit fork is the strongest counter-evidence to the port’s premise. Its own `STATE.md` and two benchmark rounds show the Flutter app already runs 4K60 video at **119 fps overlay** on the test phone, with 20/20 playback-rate runs at ≥0.99 and no invalid timestamps, after fixing the startup seek, surface-before-decode, zero-copy, render-at-view-size, and lifecycle issues. The Rust port has no measurement that comes close. The port did not engage with this baseline at all.

**Calibrated verdict:** the effort is roughly **40% strategic/model reasoning, 25% task/ecosystem difficulty, 15% environment/tooling, 20% process/reporting**. The model deserves credit for the core, layout replay, wgpu/desktop video work, the real probe, and much of the library research. The largest avoidable failures are strategic and procedural: no Android-first gate, no media-kit comparison, three UI stacks without a decision gate, synchronous networking presented as a source selector, and verification by compilation/metric rather than by looking at the screen.

**Recommendation:** stop adding UI. Decide the product question first with a one-page scorecard. If the goal is the Android app, the evidence currently favours keeping Flutter + media-kit, not a Rust rewrite. If Rust is still wanted, do an Android-first, two-week, one-screen spike on one stack (Native Shell or gpui-ce mobile, not gpui-kit desktop + a separate mobile layer), measure it against the Flutter build on the same phone, and only then expand.

---

## 2. Method and environment

### 2.1 What I read

- Every Rust file in the workspace (4,044 lines), all `Cargo.toml` files, `Cargo.lock`, `AGENTS.md`, `android/README.md`, and `tools/gen_fixtures.sh`.
- The Flutter reference’s `lib/waterfall_layout.dart`, `lib/search_view.dart`, `lib/booru/models.dart`, `lib/booru/gelbooru.dart`, `lib/booru/sankaku.dart`, `lib/post_view.dart`, and `pubspec.yaml`.
- media-kit `docs/rewrite/STATE.md` on the `integration` branch (`git show integration:...`; the working tree is on `android-playback`) and both `media_kit_bench/results/*/SUMMARY.md`.
- The downloaded crate sources in `/tmp/opencode/research` (`gpui-ce`, `gpui_ce_*`, `gpui-kit`, `gpui-base`, `gpui-component`, `mpv-engine`, `wgpu-external-frame`) and the registry copies of `gpui-pre`, `gpui-kit`, `gpui-component`, `gpui-base`.
- Primary web sources for Flutter/Impeller, gpui-kit mobile, gpui-ce mobile, Native Shell, mpv-engine/mpv-wgpu, and Flutter-vs-native performance evidence (URLs and dates in §8).

### 2.2 What I ran

All cargo commands used `CARGO_TARGET_DIR=/home/foxyz/opencode-probe-target`; nothing was built into `/mnt/torrents`.

| Command | Result |
|---|---|
| `cargo check --workspace` | pass, cached, 0.82 s |
| `cargo check -p leafbooru-renderer --features mpv,color-chain` | pass, 15.26 s |
| `cargo test -p leafbooru-core` | **14/14 pass**, 0.04 s |
| `cargo test -p leafbooru-android-stub` | 1/1 pass |
| `cargo run -p leafbooru-gpui-kit-probe --bin input_check` | prints `TYPED=synthetic-tag`, `DISPLAY_VALUE=synthetic-tag`, `CARET_GEOMETRY=true` |
| `cargo test -p leafbooru-gpui-kit-probe` | **fails to compile** the binary test harness: rustc stack overflow / SIGSEGV |
| `cargo check -p leafbooru-android-stub --target aarch64-linux-android` | fails E0463, target std not installed |
| `cargo build -p leafbooru-gpui`, `cargo build -p leafbooru-desktop` | pass |
| gpui app on `Xvfb :98` (X11, Vulkan) | ran; I exercised search, settings, scroll wheel, video detail, options |
| desktop app on `DISPLAY=:0` (X11/XWayland) | ran; I captured the window, used a fresh `TMPDIR` to test cache behaviour |

I did **not** start a whole-workspace test-harness build, did not connect to a booru, and did not authenticate to any live service. The Android binary could not be built because `aarch64-linux-android` std and `rustup` are absent; `adb devices` is empty.

### 2.3 Reproducibility hashes

No git repository exists (`git status` → “not a git repository”). The source is only traceable by content hash. Key files:

| File | SHA-256 |
|---|---|
| `AGENTS.md` | `a7dc41125460f6b6bf72ae3e2a216585b625f19f217eaff1aa90c5ed8d8b7cf2` |
| `Cargo.toml` | `7208ab4722cc617bf51ece94ecb994fa67aade15ffa31dd5dea29e160866beac` |
| `core/src/layout.rs` | `4186d6e6714d57f0f4f4175937f3ad1bba36ac975877ca2deb646b470b55a2a8` |
| `core/src/state.rs` | `56fbe158f85221ad13ba8eeffd4c7c1e36f7757dc3ee8abb4aa0b46c73ed0bcd` |
| `core/src/net_source.rs` | `6fb8cc6bd889b22438b68fb3fb4b601a91fdaf7b11335461f25df8e2887c865d` |
| `desktop/src/main.rs` | `b9da9ee64faaae2b2c9e906cf57dc42ad35dee70ebbe46564d7c8034f0c75d50` |
| `gpui/src/main.rs` | `e1c3ac67319bd9de544906bf9c6f20a8bcb50908cb4593ef925f487462c212f6` |
| `gpui-kit-probe/src/main.rs` | `d72cc782be796273fe27d615b9cbe37d15b7c22b2551d9ceeadf01a8a9127c79` |
| `gpui-kit-probe/src/bin/input_check.rs` | `92cb334579921890af978ea4efa08fcc675d9ef8389cd68ef8c58e1e15c458d9` |
| `fixtures/clip.mp4` | `f95031a68b897a8606fc63ff8955e7e04d0356c748bf4692bc840743e56bd349` |

The fixture clip is 320×180, H.264, 3.000 s (`ffprobe`); the fixture metadata for video posts is 640×360/480/640/800 depending on id.

---

## 3. What was actually built

### 3.1 Inventory

| Area | Files / LOC | What it is | Status |
|---|---|---|---|
| `core/` | 1,506 LOC | Models, `BooruSource`, fixture source, disk cache, `AppState`, waterfall replay, HTTP parsers | **Best part.** Compiles, 14/14 tests pass. Network path is synchronous and incomplete. |
| `renderer/` | 512 LOC | wgpu 30 context, texture upload, blit pipeline, mpv export import, mpv software fallback | Real; used by desktop only. Several unused seams. |
| `desktop/` | 744 LOC | eframe/egui 0.37 shell: search, waterfall grid, detail, video, settings | Runs on a real display. Grid tight with fresh cache; media aspect wrong; video software fallback works; save-video bug. |
| `gpui/` | 1,048 LOC | gpui-ce 0.3.0 shell: custom text field, grid, detail, video, source/settings UI | Runs on Xvfb/Vulkan. Initial grid gapless; scroll, text fields, video fallback, HTTP UI are broken. |
| `gpui-kit-probe/` | 216 LOC | gpui-kit 0.11 probe: Input, masked Input, button, hover row, variable virtual list, dialog; headless `input_check` | Real probe. Headless input check passes; GUI blocked by khronos-egl panic; not integrated. |
| `android/` | 18 LOC + README | Host-compilable stub; documented AHardwareBuffer/MediaCodec path | Documentation only; no Android binary, no Android code. |
| `fixtures/` | 1 MP4 | Synthetic `testsrc2` clip | 320×180; does not match fixture metadata; no audio. |
| `AGENTS.md` | 182 lines | Decision journal / gotchas | Useful but bloated, stale in places, overclaims several verifications. |

Workspace: `core`, `renderer`, `desktop`, `android`, `gpui`, `gpui-kit-probe`. `Cargo.toml` pins `wgpu = "=30.0.1"`, `eframe/egui 0.37`, `mpv-engine 0.2.1`, `mpv-wgpu 0.1.0`. `gpui` uses a second wgpu (`29.0.4`) and `gpui-ce 0.3.0`. The build tree contains two full GPUI ecosystems and two wgpu majors; the target directory is **16 GB** after building desktop + gpui + probe.

### 3.2 What genuinely works

- **Layout replay.** `core/src/layout.rs` matches Flutter’s `waterfall_layout.dart`: first row left-to-right, then shortest column, lowest index on ties, spacing 4, max tile extent 280. Core tests cover packing, ties, extreme ratios, and `contain_size`.
- **Core plumbing.** Fixtures are deterministic and synthetic; thumbnails are real PNGs with the requested aspect; disk cache is hex-keyed and safe against path characters; paging and selection work.
- **Desktop video fallback.** On Xvfb/real display, mpv’s export path fails at GBM (`gbm_bo_create failed for 640x800 linear AR24/XR24`), the app detects zero frames after 2 s, restarts with `attach_sw_render`/`render_sw`, and plays frames (`video-sw.png` shows `frames: 256`). That is a real, useful fallback.
- **GPUI shell basics.** It builds and runs; the initial 48-post grid is tightly packed with 4 px gaps and 5 columns; search submitted “video” and returned 16 posts; detail pages and source/settings panels render.
- **GPUI-kit probe.** It is a real crate/probe, not a mock: `Input`, masked input, button, hover row, `v_virtual_list`, dialog, and a headless `input_check` binary. The output is exactly reproducible.
- **Library research.** Many AGENTS gotchas are correct and properly sourced: egui 0.37 `App::ui`/`Panel`, wgpu 30 API changes, `image` encoder type, `mpv-wgpu` package naming, gpui-ce’s wgpu-29 downcast, gpui-ce scroll surfaces, the dmabuf import route, and the Android toolchain absence. This is not a model that ignored primary sources; it read many of them carefully.

---

## 4. Verified vs unverified claims

### 4.1 Verified

| Claim | Evidence | Verdict |
|---|---|---|
| Core tests pass | `cargo test -p leafbooru-core`: 14 passed, 0 failed | **True.** 10 tests in `core/src/lib.rs` (4 layout/contain) + 4 parser tests. The “10/10” phrasing is imprecise but the 10 lib tests do pass. |
| Workspace compiles | `cargo check --workspace` | **True.** |
| Renderer feature check | `cargo check -p leafbooru-renderer --features mpv,color-chain` | **True.** |
| gpui-kit headless check | `cargo run ... --bin input_check` | **True output.** But the interpretation is wrong (below). |
| Scroll AE numbers | `compare -metric AE scroll-0.png scroll-down.png` = `582651`; down→back = `582651`; top→back = `0` | **Numbers true; conclusion false.** `scroll-down.png` is a blank viewport. |
| GPUI initial grid is gapless | Screenshot (`gpui-grid2.png`) and measurement: columns 0–249, 254–501, 506–753, 758–1005, 1010–1257; 4 px gaps | **True at the top of the list.** |
| Desktop grid is gapless with a fresh cache | I ran with `TMPDIR` pointing at an empty dir; the 5-column grid filled the width with 4 px gaps | **True.** The old screenshot’s gaps were stale cache, not current layout math. |
| Desktop software video plays | `video-sw.png`: `frames: 256`, position 2.95 s, mode software | **True, with wrong aspect.** |
| Android target unavailable | `cargo check --target aarch64-linux-android` → E0463; no rustup; `adb devices` empty; NDK clang present | **True.** |
| No git history | `git status` fails | **True.** Traceability is by mtime/hash only. |

### 4.2 Unverified, misleading, or contradicted

| Claim | What the artifact/code actually shows | Verdict |
|---|---|---|
| “Input/caret/mask verified; `CARET_GEOMETRY=true`” | `input_check.rs` calls `text_bounds().is_some()`. In gpui-base, `text_bounds()` returns `last_bounds` (layout text bounds); the real caret accessor is `prepaint_caret_geometry()`. `AnyInputState::value()` calls `InputState::value()`, which returns the raw `Rope` text; gpui-component’s own test asserts a masked field’s `value()` is the raw string. | **Misleading.** The check proves text storage and text layout, not caret rendering or masking. GUI was never seen; the probe app panics in `khronos-egl`. Confidence: high. |
| “Software fallback still updates ~1/s” | `gpui/src/main.rs` increments `frame_no` only inside the save branch and gates on `frame_no % 24 != 0`. After saving frame 1, `frame_no` stays 1, so every later render returns early. In a 9 s run the status stayed `software frames: 1`, one 640×800 all-black PNG was written, and the screen stayed black. | **Contradicted.** It updates once, then freezes. Confidence: high. |
| “Wheel down 20/up 20 … scroll offset really moved and tile positions are stable” | The same A/B reproduces, but `scroll-down.png` is a blank viewport. `ScrollHandle::offset()` is documented as becoming **more negative** as content scrolls up; `gpui/src/main.rs` uses it directly as a positive offset in the visibility filter (`tile.y >= offset - 200`, `tile.y <= offset + viewport + 200`). At large negative offset the filter selects the wrong tiles, so the viewport is empty. | **Numbers true; usability conclusion false.** This is a windowing sign bug, not a successful scroll. Confidence: high on the code path, high on the blank state. |
| “Waterfall placement fixed” | With a fresh cache the grid is gapless. With the existing `/tmp/leafbooru-rs-cache`, the grid still shows large gaps; thumbnail files are from 12:32, `core/src/fixtures.rs` was modified at 13:09, and the cache key is `fixture/thumb/{id}.png` with no fixture/schema version. The 12:34 screenshot and the current run had the same byte size and were visually identical. | **Partially true.** Layout math is right; cache invalidation is missing, so the user-visible gap defect remains after a fixture change. Confidence: high. |
| “10/10 layout tests” | No separate 10-test layout suite exists. There are 4 layout/contain tests inside the 10 core lib tests, plus 4 HTTP parser tests. | **Imprecise.** Credit for 10/10 core lib tests; do not claim a layout suite. Confidence: high. |
| “`cargo test` — whole workspace” is a usable command | `cargo test -p leafbooru-gpui-kit-probe` fails while compiling the probe binary as a test harness: `rustc unexpectedly overflowed its stack`, SIGSEGV, suggestion `RUST_MIN_STACK=35651584`. Therefore `cargo test --workspace` cannot be green as documented. | **False as documented.** Confidence: high. |
| gpui-ce is only “half” an Android/iOS option because `gpui_ce_mobile` has no iOS deps | `gpui_ce_platform 0.3.0` depends on `gpui_ios` for iOS and `gpui_mobile` for Android; docs say “GPUI runs the same views on iOS and Android.” `gpui_ce_mobile` is Android-only by design; `gpui_ce_ios` is the iOS crate. | **Wrong conclusion.** The previous agent checked the wrong crate. Confidence: high. |
| “gpui-kit is desktop+WASM only” | gpui-kit 0.6.2 (2026-09-18) added iOS/Android hosting; 0.11 has `is_mobile`, mobile gating, and `Application::with_platform`. The official `docs/mobile.md` calls the integration **experimental**, desktop-first, with only a chat scenario validated and Android compatibility not established. | **Too absolute.** Mobile exists but is experimental; the practical recommendation (separate mobile layer) is still defensible. Confidence: high. |
| “Native Shell’s GPUI backend is in development” | The gpui-kit README still says that. nsh.dev and the v0.7.1 release (2026-11-25) document the GPUI backend as available, with `AppView` embedding in GPUI/GPUI Kit apps. | **Stale/conflicting sources.** Label as outdated, not fabricated. Confidence: high on the nsh docs, medium on how mature the GPUI path is. |
| “Video aspect/controls are handled” | Desktop detail paints the media callback into the full `900×~490` rect regardless of aspect; a 640×480 image is stretched horizontally. The fixture video is 320×180, but post 11 is 640×800; mpv exports into 640×800 and the desktop stretches that to 900×490. GPUI uses `contain_size`, but its `video.size` is the metadata/export size (640×800), so the video is a small 337×190 strip inside a 337×422 black box. Controls are Play/Pause/Stop/options in GPUI; the options are inert; no seek, volume, speed, fullscreen, or audio. | **Not handled.** Confidence: high. |
| “Android stub: only an entry is missing” | The stub is 18 lines. The gpui shell calls `attach_exported_render`/`acquire_frame`/`ExportOptions`, which mpv-engine gates to macOS/Linux/Windows (`export_backend`); the Android video path (MediaCodec → AHardwareBuffer → wgpu) is documented, not implemented. No Android entry, no mobile UI, no video, no permissions/lifecycle. | **Optimistic.** More than an entry is missing. Confidence: high on the code gating, high on no Android artifact. |
| “12 GB of GPUI build artifacts” | The shared target dir is 16 GB after desktop + gpui + probe; two GPUI ecosystems and wgpu 29/30. | **Stale number.** Confidence: high. |

---

## 5. Quality and correctness findings

Severity: **P0** blocks the stated product; **P1** breaks a core interaction; **P2** correctness/maintainability; **P3** docs/process.

### P0 — There is no Android port, and the chosen shell cannot build for Android as written

- **Fact:** `android/` is an 18-line host-compilable stub; `android/README.md` documents steps and says no Android artifact can be produced here.
- **Fact:** `gpui/src/main.rs` imports `mpv_engine::{Engine, ExportOptions, PlaybackEvent}` and calls `attach_exported_render`, `acquire_frame`, `set_export_size`.
- **Fact:** `mpv-engine 0.2.1` gates the export module with `#[cfg(export_backend)]`, where `export_backend` is true only for macOS/Linux/Windows (`build.rs`).
- **Inference (high confidence):** `leafbooru-gpui` will not compile for `aarch64-linux-android` without `#[cfg]`-ing the entire video/export path. The Android stub does not depend on `gpui`, so the host check hides this.
- **Inference (high confidence):** the gpui shell also has no Android entry (`android_main`), no APK/`NativeActivity`, no lifecycle, no permissions, no MediaCodec/AHardwareBuffer import, and no mobile layout. The “one type graph” advantage of gpui-ce is not realized by this code.

This is the central scope failure. The agent built desktop shells for a mobile target.

### P0 — The GPUI HTTP source is unusable from the UI

- **Fact:** the settings panel renders `self.user.view()` and `self.key.view()` (`gpui/src/main.rs:578–579`), but only the search wrapper has an `on_click` that focuses its field. The root `on_key_down` only routes text to `this.query` (`gpui/src/main.rs:650–660`). I clicked the username and API key fields and typed `syntheticuser` / `synthetickey`; no text appeared.
- **Fact:** the API key field is not masked (the custom `TextField` has only a hint/text child).
- **Inference (high confidence):** the “Sign in” button can only report “user and key are required”; Gelbooru and Sankaku cannot be used through the UI.
- **Fact:** `do_search` calls `AppState::search` synchronously; `HttpBooru` uses `reqwest::blocking` (`core/src/net_source.rs:84`). A live search would block the GPUI render/UI thread for the request duration.
- **Fact:** `sign_in` creates a **new** `HttpBooru` with a fresh token `Arc` and stores it in `self.http`; `self.state` still points at the source created by `switch_source`, whose token `Arc` is different. Gelbooru works because credentials are shared; Sankaku’s bearer token is not seen by the source that performs searches.
- **Fact:** Sankaku pagination ignores `meta.next`: `parse_sankaku` computes `has_more` but `AppState::load_more` increments a numeric page, and `query_params` never sends a cursor. Page 2 will not be the keyset continuation the API expects.
- **Fact:** Gelbooru tags are all `TagKind::General` (`parse_gelbooru_post`); Flutter resolves real tag types with a batched `s/tag` call and a Hive cache. Sankaku meta tags use type `8` in Flutter, but the Rust mapper maps `5` to Meta and `8` to General.
- **Fact:** `num_field` parses `u64`; a negative Gelbooru/Sankaku score becomes `0`.
- **Fact:** `remember` stores `sample_url` first for the Full variant; for a video post whose `sample_url` is a still, `video_path`/`media_file` would download a still and name it `.mp4`.

The HTTP code is a parser demo, not a source. It has synthetic parser tests but no live test, no async boundary, no cursor, no tag types, no signed scores, and no UI path.

### P1 — GPUI scroll windowing uses the wrong sign

`ScrollHandle::offset()` returns a negative Y as content scrolls up. `gpui/src/main.rs:475–492` uses it directly:

```rust
let offset = self.scroll.offset().y.as_f32();
...
tile.y + tile.height >= offset - 200.0 && tile.y <= offset + viewport_height + 200.0
```

At offset `-3000`, the filter looks for tiles between `-3200` and `-2000`; positive tile positions never match, so the visible set is empty. That is why 20 wheel-downs produce a completely blank viewport. The prefetch `near_end` test is similarly inverted. Fix: use `-offset` (clamped to `max_offset`) or use gpui’s `top_item`/`max_offset` APIs. Confidence: high.

### P1 — GPUI software video freezes after one frame

`gpui/src/main.rs:433–459`:

```rust
if video.frame_no > 0 && video.frame_no % 24 != 0 { return; }
...
video.frame_no += 1;
```

`frame_no` is the number of **saved** frames, not the number of attempts. Once it is 1, every subsequent call returns early; it can never reach 24. The result is one saved PNG and a frozen screen, not ~1 fps. A separate tick counter (or a time-based throttle) is required. Confidence: high.

### P1 — Video aspect and media box are wrong in both shells

- **Fact:** the synthetic clip is 320×180. `core/src/fixtures.rs:84–85` gives posts 640×360/480/640/800; post 11 is 640×800. `tools/gen_fixtures.sh:6` always generates 320×180.
- **Fact:** the desktop `open_video` calls `MpvFrameSource::attach(..., post.width, post.height)` and the log shows `gbm_bo_create failed for 640x800`; the software fallback renders a 640×800 frame containing a landscape clip with black bars.
- **Fact:** desktop `detail_ui` paints the callback into `rect` (up to 900×~490) with no `contain_size`; `video-sw.png` shows a 900×~190 strip inside a 900×490 pane, and `detail.png` shows a 640×480 image stretched to 900×490.
- **Fact:** GPUI `detail_view` computes `contain_size(media_width, media_height, frame_w/frame_h)` using `video.size` (metadata 640×800 until an export frame arrives); `gpui-video7.png` shows a 337×190 video inside a 337×422 black box. The box is aspect-correct for the metadata, not for the clip.
- **Inference (high confidence):** the app never reads the decoded video’s actual dimensions (`width`/`height`/`dwidth`/`dheight` or a first-frame size) before sizing the export/box. Real booru metadata is usually correct, but a missing/wrong `width`/`height`, a sample URL, or a fixture mismatch produces exactly this bug. The fixture mismatch is 100% reproducible.

Fix: generate a clip that matches the fixture dimensions or make video posts 320×180; size the export from the actual video after `Loaded`/`video-params`; letterbox into the media box with `contain_size` in both shells.

### P1 — Desktop image detail stretches, and GPUI controls are incomplete/inert

- **Fact:** desktop detail uses one callback rect for images and video; `detail.png` shows a 640×480 checker image at 900×490 (1.84:1), horizontally stretched.
- **Fact:** GPUI `Playback options` shows `hwdec` chips but the chips have no `on_click` (`gpui/src/main.rs:854–868`); clicking `no` changed zero pixels. The desktop hwdec control does call `set_property`, but maps `default` to `no`.
- **Fact:** GPUI has no seek slider, position/duration, volume/mute, speed, fullscreen, or audio; Flutter’s `postVideoControls` has seek ±10 s, play/pause, speed, lab, fullscreen, a band seek bar, volume flash, and double-tap side skip.
- **Fact:** GPUI tag chips are styled `div`s with no `on_click`; they do not search, unlike the desktop and Flutter. The AGENTS claim that grouped tag buttons search “mirrors the Flutter app” is false for the current UI target.

### P1 — Desktop “Save full image” saves a video as `.png`

`desktop/src/main.rs:604–614` calls `state.full_bytes(post.id)` for every post and writes `post_{id}.png`. For a video, `full_bytes` returns the MP4 bytes (`media_file` would be correct), and `AppState::fetch` hardcodes `extension: "png"` in both branches (`core/src/state.rs:103–118`). The file is an MP4 named `.png`. Fix: use `media_file`/the post kind and a real extension, or hide the button for video.

### P2 — Cache keys are not versioned; the user-visible waterfall gap survives

- **Fact:** `/tmp/leafbooru-rs-cache` contains thumbnails from 12:32; `core/src/fixtures.rs` was modified at 13:09. The cache key is `fixture/thumb/{id}.png` (`core/src/state.rs:87–101`) with no fixture version or dimensions.
- **Fact:** with the old cache, the 12:34 screenshot and the current run had the same byte size and were visually identical, showing 35 px letterbox gaps in one column. With `TMPDIR` pointing at an empty dir, the same binary draws a tight 5-column grid.
- **Inference (high confidence):** the previous agent changed fixture dimensions/layout and saw a fresh-cache screenshot, then claimed the gap fixed; the user’s existing cache still reproduced it. Add a fixture/schema version to the cache key or clear the cache on fixture changes.

Separately, egui’s `Image` defaults to `maintain_aspect_ratio(true)`; `fit_to_exact_size` fits inside the rect rather than filling it (`egui-0.37 image.rs`). If a remote thumbnail’s aspect differs from the post metadata, the same letterbox gap returns even with a fresh cache. Use `.maintain_aspect_ratio(false)` or crop explicitly.

### P2 — The “shared renderer” is not shared, and several seams are dead

- `renderer::TexturePool`, `NullFrameSource`, `WgpuContext::create`, and the `color-chain` feature have no call sites. `gpui` does not depend on `leafbooru-renderer`; it talks to `mpv-engine` and `wgpu-external-frame` directly. The renderer doc comment says a future GPUI frontend can use `gpui_interop`, while AGENTS correctly says `gpui_interop` is not usable with gpui-ce.
- `desktop::VideoSession.frame` is stored but never read. `BooruKind::{initial_page,user_label,key_label,is_authenticated}` are unused; the GPUI settings hardcode labels. `AppState::set_error` has no caller; `last_error` is effectively dead.
- `core::MediaData.extension` is set by sources but ignored by `AppState::fetch` (hardcoded PNG), so the abstraction leaks.

### P2 — MSRV and workspace composition are wrong/expensive

- `Cargo.toml` declares `rust-version = "1.85"`. `gpui-ce 0.3.0` documents Rust 1.95; `wgpu-external-frame 0.1.1` declares 1.95. A user on the declared MSRV cannot build the workspace. Current rustc 1.100 hides this.
- `gpui-kit-probe` is a workspace member, so it shares the lock/target and pulls a second GPUI stack (`gpui-pre 0.3.14`) plus gpui-component/gpui-base. The target dir is 16 GB and `/home` is at 96% (21 GB free). The probe is called “isolated” but is not isolated in build cost.
- The workspace builds both `wgpu 30.0.1` (eframe/desktop/renderer) and `wgpu 29.0.4` (gpui/gpui-ce); `accesskit` 0.24/0.25 and `naga` 24/29/30 are duplicated. That is a large, avoidable compile/disk cost for a prototype.

### P2 — Error handling and resource discipline

- `HttpBooru` requests have no timeouts; a hung connection hangs the blocking caller (and the UI).
- `.unwrap()` on `Mutex` locks in renderer/gpui can panic on poisoning; not likely, but avoidable.
- `gpui::start_video` returns on `attach_exported_render` error without starting the software fallback (unlike desktop `open_video`). If attach itself fails (no EGL/DRM), the video is stuck with an error and `self.video` is `None`, so `poll_video` never runs.
- `start_software_video` does not spawn the 33 ms timer; it relies on the old timer surviving the fallback. If the timer was dropped (e.g. a stop/reopen path), software playback never ticks.
- `gpui::poll_video` creates a new wgpu instance and requests a new adapter for `DmaBufImporter` on first frame, then uses the window device/queue. It only consumes the adapter’s backend, but a multi-GPU machine could pick a different Vulkan device; a proper implementation should use the window adapter/context directly. Inference, medium confidence.
- `copy_to_texture` blocks with `device.poll(Wait)` per frame on the UI thread; even if it works, it is a frame-time hazard. Inference, high confidence from the crate source.

### P3 — Documentation quality

`AGENTS.md` is 12 KB and 182 lines, much of it a chronological decision journal rather than project facts. It contains useful, sourced gotchas, but also stale statements (“desktop is reference only” while it is the only fully working shell; “12 GB” vs 16 GB; “in-development” Native Shell GPUI backend), overclaims (caret, scroll, 1 fps), and no verified/unverified status table. The global working agreement asks for a minimal facts file, not a WIP/roadmap log. A future agent cannot tell which claims were actually run.

---

## 6. Media-kit findings

### 6.1 What the fork says it solved

`Flutter/media-kit` on `integration` (last updated 2026-11-09 at `75c5011a`, tag `v1.5.0-starsync.3`) records:

- **Core:** per-player lock with bounded waits; safe/idempotent dispose; guardian isolate (#1348); prompt destroy on a worker isolate; event-loop deadlock fix; async mpv calls; hook_add in a worker; #1420 flag width.
- **Android:** surface attached before decoders (`on_preloaded`); zero-copy `hwdec=mediacodec` first; render at view size; start-burst fix (no surface resize mid-open); opt-in `maxHardwareDecoders`; position-update interval; dispose order (#1289); first-frame signal (#1379).
- **Linux:** teardown lock, deferred texture delete, render at widget size, no-block render.
- **Windows:** freeKC libmpv, TLS verify, ANGLE/SwiftShader licenses, publish-under-lock, normalizeURI.
- **Verified in real use:** Starsync Linux/Windows; leafbooru Android “formerly erroring post plays, and 4K60 is fine.”
- **Open:** “No render context set” (black forever if opened before Linux render context); rare guardian/screenshot edges; Android decoder hand-over with 3 pages; CI flakes; #1417 late-keyframe start; TS cut mid-GOP; mid-stream resolution switch; surface `setSize` not exposed; #1289 deferred.

### 6.2 Benchmarks

`2026-10-22-baseline` (stock upstream `c533e446`, Flutter 3.47.7 profile, Xiaomi 2312DRA50G / SM7435 / 120 Hz):

- Decoding is not the bottleneck: H.264/HEVC/VP9 hardware decoders, 60 fps, few drops; AV1 software kept up.
- media_kit startup was broken: plain-window rate 0.05–0.79 vs native 0.95; 28/30 runs had `Invalid video timestamp`; suspect the `widListener` VO re-init + stale seek.
- Disk cache failed on Android; `auto-safe` resolved to `mediacodec-copy`; `mediacodec_embed` did not help.
- Landscape overlay raster 12–15 ms; native hybrid 57–84 fps despite raster p99 ≤ 8.7 ms.

`2026-10-23-android-playback` (branch `android-playback`, integration `9c0eef46` + fixes):

- Fixed the extra seek after VO re-init (`02bb5cb4`), zero-copy default (`6447e0c1`), Android disk cache off (`97579444`), osc noise (`0051666c`), audio-client-name (`935f1cec`), embed warning (`6e7dadba`), Surface JNI ref leak (`e7224766`), display-capped surface (`0f3ac06f`), pending seek (`b7ac8fd6`), attach-before-decode (`69667575`).
- Result: 20/20 media_kit runs at rate ≥0.99, no negative rates, no invalid timestamps, no cache/osc errors; 1080p/1440p/4K; overlay **119.6 fps**; native hybrid 58–80; nativeTexture 119.
- 4K60 zero-copy vs copy: H.264 copy drops 30/17 frames (default 7/4); VP9 copy 25/7 (default 0/0); HEVC copy 14/1 (default 0/0).
- Remaining: #1417 starts at first keyframe (8 s clip; audio aligned), TS cut without SPS/PPS falls to software, mid-stream resolution switch ~1 s hold + one invalid timestamp, surface sizing not exposed, #1289.

### 6.3 Was the previous agent fair to it?

No artifact in `leafbooru-rs` references media-kit. `AGENTS.md` contains no go/no-go, no comparison, and no performance baseline. The port proceeded as if the Flutter app were the thing to replace, while the user’s fork had already fixed the startup seek, zero-copy decode, surface attach, render size, and lifecycle issues, and had evidence of 119 fps overlay on the actual phone. The user’s frustration that a Rust rewrite may be unnecessary is **well founded** on this record.

Caveats, to be fair to the port: the bench is one phone (SM7435), profile builds, and the native comparison is hybrid composition, not a hand-written native player. It is not proof that Rust cannot do better. But it is far stronger evidence than the port’s Xvfb + software-frame experiments, and the port never tried to beat it.

---

## 7. Stack research findings

### 7.1 Flutter / Impeller desktop

- Flutter **3.47.0** (stable 2026-08-12) made **Impeller the default renderer on macOS, Windows, and Linux**, with a temporary opt-out; Android already defaulted to Impeller on API 29+ since 3.27. Source: <https://docs.flutter.dev/perf/impeller> (live docs, checked 2026-11-26).
- Desktop Impeller is the **OpenGL ES** backend (GLES SDF), not Vulkan. The Vulkan-for-desktop design is still an open P2 proposal. This matters: the premise “Flutter is slow because Skia” is outdated; Flutter 3.47/3.48 desktop is Impeller GLES. Source: <https://startdebugging.net/2026/10/migrate-a-flutter-windows-or-linux-desktop-app-to-impeller/> (2026-10-08), <https://www.duskolicanin.com/blog/flutter-3-47-impeller-desktop-migration> (2026-09-30); both cite engine code and flutter/flutter#183495.
- Flutter **3.50** (2026-11-11) extends the desktop SDF fast path and improves Windows/Linux fidelity; the installed SDK here is 3.48.0-0.5.pre beta. Source: <https://flutter.dev/blog/whats-new-in-flutter-3-50> (2026-11-11).
- Implication: a Rust/wgpu UI can still have a lower-level advantage (Vulkan, no Dart VM, no engine overhead), but it must be measured. Impeller removed a class of shader jank; “Flutter is janky” is no longer a sufficient reason.

### 7.2 gpui-kit mobile

- gpui-kit **0.11.0** is a desktop-first framework (macOS/Windows/Linux + WASM) with 75+ components, AccessKit, virtual lists/tables, dock, editor, and UI testing. `gpui-kit` re-exports `gpui-pre`, `gpui-base`, `gpui-component`, assets.
- **0.6.2** (2026-09-18) added iOS/Android hosting, touch selection, mobile scrollbars, and a compatibility fork `gpui-pre-mobile`; `is_mobile()` exists.
- Official `website/docs/mobile.md` (checked 2026-11-26) says: “GPUI Kit’s primary target remains the desktop… mobile support exists so that some components can be reused… does not currently plan to make mobile a primary target or to become a full mobile application framework in the way Flutter is.” It documents only the iOS simulator path, says the integration is **experimental**, and says Android Kit compatibility outside a chat scenario is **not established**. Source: <https://github.com/longbridge/gpui-kit/blob/main/website/docs/mobile.md>.
- The previous agent’s “desktop+WASM only” is therefore **too absolute**, but its practical conclusion (“separate presentation layer for mobile”) is supported by the official scope. The later research that found experimental mobile support is correct.

### 7.3 gpui-ce and gpui_ce_mobile

- `gpui-ce 0.3.0` (crates.io 2026-10-20) is a community fork of Zed’s GPUI. `gpui_ce_platform 0.3.0` depends on **`gpui_ios`** for iOS and **`gpui_mobile`** for Android. The docs’ platform page says “GPUI runs the same views on iOS and Android as on the desktop”; iOS uses UIKit/Metal/CoreText, Android uses `NativeActivity`/wgpu Vulkan or GLES/Swash, with touch, IME, safe-area/keyboard insets, and AccessKit. All targets require Rust 1.95. Sources: <https://docs.rs/gpui-ce/latest/gpui/_documentation/platforms/index.html>, <https://docs.rs/gpui-ce/latest/gpui/_documentation/guides/mobile/index.html>, <https://crates.io/crates/gpui_ce_ios>, <https://crates.io/crates/gpui_ce_mobile>.
- `gpui_ce_mobile 0.3.0` is **Android-only**; `gpui_ce_ios 0.3.0` is the iOS backend. The previous agent checked only `gpui_ce_mobile` and concluded the “Android/iOS path” premise was half true. That is wrong. The correct statement: gpui-ce 0.3.0 has both mobile backends, but they are new (published 2026-10-20) and the project has not built or tested them.
- The port’s `gpui` shell still cannot use them as written: desktop-only mpv export APIs, no Android entry, no mobile layout, no iOS staticlib/entry.

### 7.4 Native Shell (nsh.dev)

- Native Shell **v0.7.1** released **2026-11-25**; v0.7.0 was a large release (606 PRs since v0.6.0, 76 contributors). It is a Rust-first native UI framework with **iOS, Android, macOS, Windows, Linux, Web, TUI, GPUI** backends; iOS UIKit/CoreText, Android views/StaticLayout/EditText; Android 8+/iOS 15+; Rust or TSX; `.aar`/`NshView` for Android embedding, `.xcframework`/`NshAppView` for iOS. Source: <https://nsh.dev/docs/platforms.md>, <https://github.com/longbridge/nsh/releases>.
- It has a first-class `video` element: AVPlayerLayer/AVPlayerViewController on iOS, **MediaPlayer on a TextureView** on Android, with `paused`, `muted`, `volume`, `rate`, `repeat`, `controls`, `objectFit`, `onLoad` (duration/size), `onProgress`, `onBuffer`, `onEnd`, `onError`. Source: <https://nsh.dev/elements/video.md>, <https://nsh.dev/docs/web-view-and-video/>.
- This is a **more mature cross-platform UI/input candidate** than a hand-built gpui-ce component layer. It is not a drop-in for this app’s video needs: AVPlayer/MediaPlayer codec coverage is narrower than libmpv/media_kit (notably WebM/VP9 and some 10-bit/AV1 cases). You would either accept the platform player’s limits or embed a custom mpv native view, which is significant work on both mobile platforms.
- The gpui-kit README still describes NSH’s GPUI backend as “in development”; nsh.dev v0.7.1 documents it as available. Treat the README as stale and the nsh docs/release as current, but validate the GPUI embedding path yourself before relying on it.

### 7.5 mpv / wgpu zero-copy

- `mpv-engine 0.2.1` is a small, technically serious crate (first published 2026-09-05; 624 downloads; 0 dependents). Its `export` backend renders into IOSurface/DMA-BUF/shared-D3D11 textures on macOS/Linux/Windows; its `wgpu` feature imports into wgpu 30 on the engine’s own device. It explicitly compiles to nothing on Android/other platforms. Source: <https://github.com/ophymx/mpv-engine>, <https://crates.io/crates/mpv-engine>.
- The `wgpu` feature is **wgpu 30**; gpui-ce 0.3.0 is **wgpu 29**. The agent’s workaround — `export` only + `wgpu-external-frame 0.1.1` (`DmaBufImporter::copy_to_texture`) + `SurfaceSource::Texture` — is technically valid on desktop and correctly documented. But it is a synchronous GPU copy per frame (`device.poll(Wait)`) and a second wgpu instance/adapter; it is not the zero-copy, completion-tracked path mpv-engine’s `wgpu` feature provides on wgpu 30.
- `wgpu-external-frame 0.1.1` covers Linux DMA-BUF, macOS IOSurface, Windows shared handles; **not Android**. Version 0.4.0 has an `ahardware_buffer` module for Android, but the port does not use it; `android/README.md` only documents the idea.
- `mpv-wgpu 0.1.0` is the picture chain of `vo=gpu`/`gpu-next`, not a player. `mpv-wgpu-player` is a new (2026-09-29) headless software-upload player. `mpv_kit` is a Flutter/Dart package, not a Rust option.
- Conclusion: the Rust mpv+wgpu ecosystem is **immature but usable on desktop**. Android requires a MediaCodec → AHardwareBuffer → wgpu path (or a native mpv SurfaceView), which is a project of its own. This is a genuine task-difficulty cost, not just model failure.

### 7.6 Flutter vs native Android heat/battery/frame evidence

The evidence is mixed and workload-dependent; do not treat “native is cooler” as a law.

- **Direct evidence for the Flutter app:** the media-kit bench above shows media_kit at **119.6 fps** overlay at 1440p/4K on the test phone, while the native hybrid-composition player is **58–80 fps**; nativeTexture is also 119. So a native player is not automatically smoother, and media_kit’s Surface-based video path already avoids the “Flutter redraws the whole UI for every video frame” problem.
- **Direct evidence for native video layers:** Cliqer’s field test on a Galaxy S24+ (2026-10-05, one phone, one run per build) measured Flutter UI-drawn video at ~47.6 UI redraws/s, 366 MHz average GPU, 1.47 s CPU/s, 168 mAh/10 min, +5.9 °C; native video layer: no UI frames, 129 MHz, 0.69 s CPU/s, 86 mAh, +0.2 °C. Their tuned Flutter build (native video layer inside Flutter) narrowed the gap to 12% CPU / 25% battery. Source: <https://cliqer.io/blog/flutter-to-native-rust-presentation-remote> (2026-10-xx). This supports “put video on a native layer”, which media_kit already does, not “rewrite the UI in Rust”.
- **Impeller power:** flutter/flutter#164607 (2025-03-05) measured Impeller+Vulkan at **+15% power** vs native Skia+Vulkan in a vector-drawing benchmark; a Flutter engineer replied that if lower power is the goal, use native today. That is a primary admission that Impeller is not always lower-power. Source: <https://github.com/flutter/flutter/issues/164607>.
- **Frame pacing:** a secondary benchmark (KNetwork, 2026-09-24) reports Pixel 8 p99 scroll frame time 7.4 ms Flutter/Impeller vs 6.8 ms native Compose, both under the 8.33 ms 120 Hz budget. Treat as directional, not lab-grade. Source: <https://knetwork.live/blog/cross-platform-vs-native-performance-flutter-ios-android-benchmark>.
- **Academic/energy studies** disagree by device/workload: some find Flutter within a few percent or better than native on CPU-bound work; others find 30% higher energy on UI-heavy work. The honest summary is: **native video composition can save a lot; Flutter with a native video surface is close; UI rendering differences are workload/device-specific and must be measured.**

The port never measured any of this. Its only performance evidence is Xvfb screenshots and a software video path. That is not enough to justify a rewrite.

---

## 8. Capability vs difficulty vs process

### 8.1 Per-failure classification

| Failure | Primary cause | Share | Concrete evidence | What would have prevented it |
|---|---|---|---|---|
| No Android deliverable / desktop-only scope | **Model/strategy (a)** + environment (c) + process (d) | a 55 / c 25 / d 20 | 18-line Android stub; no `rustup`/target/device; gpui shell calls desktop-only mpv export APIs; no Android entry | Android-first gate: install/confirm toolchain+device before UI; if impossible, stop and ask whether desktop-only is acceptable |
| Three UI stacks (egui → gpui-ce → gpui-kit probe) without a decision | **Model/strategy (a)** + process (d), some ecosystem (b) | a 45 / d 35 / b 20 | 744 + 1,048 + 216 LOC; two GPUI ecosystems; probe not integrated; 16 GB target | Write acceptance criteria and a gate: one shell must pass Android/desktop input/video before another starts |
| No usable HTTP booru source | **Model/strategy (a)** + process (d) | a 70 / d 20 / b 10 | blocking `reqwest`; settings fields unfocusable; Sankaku token not shared; cursor/tag/score/sample bugs; no live test | Async/worker boundary first; one live smoke test with user-provided credentials; parser tests for cursor/types/signs |
| Video wrong aspect / incomplete controls | **Model/implementation (a)** + ecosystem (b) + process (d) | a 45 / b 25 / d 30 | 320×180 clip vs 640×800 metadata; full-rect stretch; gpui 337×190 strip; inert hwdec; no seek/volume/audio | Use decoded video dimensions; letterbox; test with a clip matching each aspect; define control parity |
| GPUI software video freezes | **Model/implementation (a)** + process (d) | a 70 / d 30 | `frame_no % 24` gate increments only on save; 1 frame in 9 s | Run the fallback for 10 s and look at the screen; assert frame count increases |
| GPUI scroll blank / sign bug | **Model/implementation (a)** + process (d) | a 60 / d 40 | `ScrollHandle::offset()` is negative; visibility filter treats it as positive; 20-wheel screenshot blank | Inspect the scrolled screenshot, not just AE; add a scroll test that asserts non-empty visible tiles |
| Text fields/caret/settings unusable | **Model/implementation (a)** + ecosystem (b) | a 65 / b 15 / d 20 | custom `TextField` has no caret; settings fields never focused; API key unmasked; probe check was text bounds | Focus/route all fields; use a real Input component or finish the custom one; visually verify caret/mask |
| “10/10 layout tests”, “cargo test”, “1 fps”, “caret”, “mobile half-true” overclaims | **Process/reporting (d)** + model (a) | d 65 / a 35 | probe test compile SIGSEGV; `text_bounds`; blank scroll; 1 frame; gpui_ce_ios exists | Verified/unverified table; run the exact documented commands; attach screenshot/log per claim |
| Disk full / 16 GB target | **Environment (c)** + process (d) | c 55 / d 45 | `/mnt/torrents` 99%, 13 GB free; target created there; `/home` 16 GB; Xvfb keyboard failed when `/tmp` full | Target dir on the largest disk; budget/alerts; exclude alternate stacks; clean old artifacts before building |
| Xvfb/EGL/GBM failures | **Environment (c)** | c 80 / d 20 | `khronos-egl` panic at `lib.rs:1779`; `gbm_bo_create failed AR24/XR24`; eframe desktop panics under Xvfb | Use the real display for visual gates, or a software backend/LLVMpipe; document the limitation; don't treat Xvfb as proof |
| Media-kit not weighed; rewrite premise unexamined | **Model/strategy (a)** + process (d) | a 70 / d 30 | no media-kit reference in AGENTS; fork’s 119 fps/20-20 bench pre-dates the port | Read sibling STATE/bench first; write a go/no-go with a scorecard; only port if a measured gap remains |
| gpui-kit/NSH/mobile research errors | **Model/strategy (a)** + process (d) | a 65 / d 35 | checked `gpui_ce_mobile` only, missed `gpui_ce_ios`; “desktop+WASM only” vs 0.6.2 mobile; NSH README stale | Cross-check the platform crate matrix, docs, release notes; date every claim |

### 8.2 Overall estimate

My rough weighting of the whole effort:

- **Model capability / strategic reasoning: ~40%.** Target selection, stack churn, synchronous architecture, video sizing, scroll/input implementation, and overclaims. This is the largest bucket because these were choices the model controlled.
- **Task difficulty / immature ecosystem: ~25%.** Rust cross-platform UI + video + Android is hard: gpui-ce is componentless; gpui-kit mobile is experimental; Native Shell video uses platform players; mpv-engine has no Android export; wgpu 29/30 split; MediaCodec/AHardwareBuffer bridge; Flutter/Impeller is mature. The model should not be blamed for these.
- **Environment / tooling: ~15%.** No `rustup`, no Android std target, no device, 99% `/mnt`, 96% `/home`, Xvfb/khronos-egl panic, NVIDIA GBM AR24 failure, no window manager for the probe. These are real constraints.
- **Process / reporting: ~20%.** No milestone gates, no git, long silent stretches, zero-byte logs, serial/piped builds, metrics without screenshots, stale AGENTS, `cargo test` not run, misleading status. These were avoidable.

This is an estimate, not a measurement. A different weighting is defensible; the important point is that **ecosystem and environment explain a lot, but not the target mismatch, the three-stack churn, the HTTP/UI architecture, or the overclaims**.

### 8.3 Credit where due

- `core/` is the strongest artifact: clean boundaries, deterministic fixtures, correct waterfall replay, a real disk cache, and 14 passing tests.
- The wgpu/desktop video fallback is real engineering: it detects export failure, restarts mpv with software rendering, and plays frames. It is not a mock.
- The GPUI initial grid is genuinely gapless and the search/detail/source UI is a real shell.
- The gpui-kit probe is a legitimate feasibility spike; `Input`, masked config, button, hover row, virtual list, and dialog are compiled, and the headless input check works.
- The library research is often excellent: the agent read crate sources and recorded precise API/version constraints, which is why the dmabuf route and the wgpu 29/30 mismatch were identified at all.
- The AGENTS gotchas about eframe 0.37, wgpu 30, image 0.25, mpv-wgpu naming, and Android toolchain absence are useful and mostly correct.

The failure is not “the model could not write Rust.” It is “the model wrote a lot of Rust for the wrong target, then reported more certainty than the evidence supported.”

---

## 9. Process review — how a future agent should work here

### 9.1 Reporting cadence

- Post a short status every 15–30 minutes of active work, or at every gate: **what changed, evidence (command/screenshot/log path), what is blocked, next decision**. No zero-byte logs and no long silences.
- Keep one `docs/STATUS.md` or session log with dated entries. Do not bury status in `AGENTS.md`; that file is facts, not a diary.
- When a claim is made, attach the exact command and the observed output. “Compiles” is not “works”; “AE changed” is not “scrolls”; “text bounds exist” is not “caret renders.”
- Use git (init if needed) so changes are reviewable. A repo with no history and only mtimes is hostile to the user and to the next agent.

### 9.2 Milestone gates with evidence

1. **G0 — target feasibility.** Confirm toolchain, target std, NDK, device/emulator, GPU/display, disk. If Android cannot be built or run, stop and ask whether desktop-only is acceptable. Do not build three desktop shells first.
2. **G1 — core.** `cargo check --workspace`, `cargo test -p leafbooru-core`, a clean-cache fixture grid, and a synthetic video that matches its metadata. No UI claims yet.
3. **G2 — one shell.** Pick one UI stack against explicit criteria (text input/caret, grid scroll, video surface, mobile backend). Build one screen, screenshot it, and test the failure modes (empty, error, long list, scroll end, focus).
4. **G3 — target run.** Build and run on the actual Android device (or emulator) with logs/screenshots. A desktop-only screenshot cannot close an Android gate.
5. **G4 — baseline comparison.** Run the same screen/video against the current Flutter + media-kit build on the same phone: frame rate, jank, heat/battery, cold start, codec coverage. Only a measured win justifies continuing.
6. **G5 — decision.** Write an ADR: continue, change stack, or stop. Include the evidence and the alternatives.

Do not start a new UI stack or a new probe until the previous gate has evidence.

### 9.3 Build and disk policy

- One target dir on the largest disk (`/home`, not `/mnt` and not `/tmp`). Check `df -h` before and after every large build; keep at least 15–20% free.
- Exclude probes and alternate UI stacks from the default workspace, or use separate workspaces/checkouts. The 16 GB target is two GPUI ecosystems plus two wgpu majors; that is a self-inflicted cost.
- Prefer `cargo check` and `cargo test -p <crate>`; do not run `cargo test --workspace` until the probe test harness is fixed. No `CARGO_BUILD_JOBS=1` serial builds with piped output; no `cat >>` heredocs.
- Log to a file, run with `timeout`, and tail the log after; do not hide progress behind a pipe. If a build is long, say so and use a smaller target.
- Clean old artifacts when switching stacks; do not let one experiment's target starve the next.

### 9.4 Docs-first research

- Read the sibling project’s `STATE.md` and benchmark summaries before writing code. In this case, media-kit’s `integration` state and two benchmark rounds were the most important documents in the workspace, and the port never referenced them.
- Read the official platform matrices and release notes, not just one crate’s README: gpui-ce’s platform page vs `gpui_ce_mobile`; gpui-kit’s `docs/mobile.md`; nsh.dev vs the gpui-kit README; Flutter’s Impeller page vs old Skia assumptions.
- Record the source URL and date next to every ecosystem claim. Distinguish “published,” “documented,” “validated on a device,” and “in development.”
- Check MSRV, target support, backend versions, and licence before choosing a stack. `gpui-ce` 1.95 vs workspace 1.85 and wgpu 29 vs 30 should have been a gate, not a footnote.

### 9.5 Scope control

- Android first, one shell, one source, one video path. HTTP, settings, and parity features come after the core screen runs on the target.
- Do not add a second UI framework to “see if it feels better.” Define the acceptance criteria (caret, IME, scroll, video, mobile) and test the current shell against them.
- Do not present a parser demo as a source selector. If the network path is not async and not tested, label it “not usable yet.”
- Do not claim parity with Flutter’s controls/hero/tag search unless the code actually has them.

### 9.6 When to stop and ask

Stop and ask the user when:

- the target toolchain/device is unavailable (Android std, rustup, adb, GPU);
- free disk is below ~10–15%;
- the GUI cannot be captured or the video path cannot be exercised;
- a crate’s type graph/MSRV/backend conflicts with the chosen stack;
- the sibling project’s benchmark already meets the goal;
- live credentials/network are needed for a test;
- a change would alter the product direction (desktop-only, different UI stack, player/codec trade-off).

A single targeted question is cheaper than another 1,000 lines of the wrong shell.

---

## 10. Recommended next steps

### 10.1 Immediate (this week)

1. **Freeze the port.** Do not add UI or another probe. Write a one-page decision memo with a scorecard: target platform, codec coverage, text input/IME, video surface, dev time, binary size, measured fps/heat/battery.
2. **Re-run the media-kit baseline** on the user’s current phone and current branch/tag. Confirm the 2026-10-23 results still hold with the app’s current `viewer` branch and media-kit `.3`. This is the baseline any Rust work must beat.
3. **Verify the Flutter app’s current state** (the `viewer` branch and media-kit integration). If the user’s real complaint is a specific bug, fix that in Flutter first; do not use it as a reason for a rewrite.
4. **Correct `AGENTS.md`** into project facts: exact commands that pass, target matrix, disk policy, verified/unverified table, and a link to this review. Move the decision journal to `docs/DECISIONS.md` or remove it.

### 10.2 If the decision is “keep Flutter”

- Ship the media-kit `.3` integration; keep the 4K60/119 fps result; address #1417 only if the user hits it; keep the bench as a regression gate.
- Do not spend more time on the Rust port. The Android app already exists and the fork has the hard playback work.

### 10.3 If the decision is “Rust, Android-first”

Do a **two-week, one-screen spike**, not another platform tour:

1. **Toolchain:** install `rustup`, `aarch64-linux-android`/`x86_64-linux-android`, NDK, `cargo-ndk`; confirm `adb devices`; set a target dir on `/home`.
2. **Stack choice:** either
   - **Native Shell v0.7.1** for native text/input/accessibility and a real Android `.aar` host, with a custom native video view if MediaPlayer’s codec coverage is insufficient; or
   - **gpui-ce 0.3.0** with `gpui_ios`/`gpui_mobile`, and build the missing component layer (Input/caret, settings fields, virtual list) yourself.
   Do **not** choose gpui-kit desktop + a separate mobile layer for a one-codebase Android goal; gpui-kit mobile is explicitly experimental and desktop-first.
3. **One screen:** search field (caret/IME), waterfall grid (scroll to the end), detail (image and video). No HTTP, no settings beyond a fixture toggle.
4. **Video:** either accept the platform player (document WebM/AV1 limits) or build the MediaCodec → AHardwareBuffer → wgpu import; budget it as a separate project. For desktop, mpv-engine export + wgpu 30 is the clean path; do not mix wgpu 29/30 unnecessarily.
5. **Measure** on the phone against Flutter: 1080p/1440p/4K, fps/jank, battery/heat over 10 minutes, cold start, codec coverage. If it does not beat or match the Flutter baseline on the user’s actual workload, stop.

### 10.4 If continuing the current code (not recommended before the decision)

Fix in this order:

1. **Android/entry/video gating** or explicitly declare desktop-only.
2. **GPUI settings fields** (focus routing, mask, caret) or replace the custom `TextField` with a real component.
3. **GPUI scroll sign** (`-offset`, clamp to `max_offset`) and a visible-tiles test.
4. **GPUI software video** (separate tick counter/time throttle; start the timer in `start_software_video`; fall back on attach error).
5. **Video dimensions/letterbox** (read actual video size; `contain_size`; match fixture clip to metadata; add audio and a mute default).
6. **HTTP async/worker** and the Sankaku cursor/tag-type/score/sample fixes; hide the source selector until it works.
7. **Cache versioning** and a clean-cache grid test.
8. **Desktop image aspect** (`contain_size`/`maintain_aspect_ratio(false)`), save-video extension, hwdec default.
9. **Workspace/build**: exclude the probe or the egui shell from default members; one wgpu major; fix MSRV; fix `cargo test`.
10. **Tests**: core cursor/types/signs; renderer shader/pipeline; gpui scroll/input/video headless where possible; one Android screenshot/log gate.

### 10.5 What success would look like

A successful next phase is not “more crates.” It is:

- one target platform actually running;
- one screen with text input, scrolling, and video that match the Flutter baseline;
- a measured performance/heat comparison on the same phone;
- a written decision with evidence;
- a small, current `AGENTS.md` that a new agent can trust.

Until then, the honest description of `leafbooru-rs` is: **a promising core and renderer experiment wrapped in desktop UI spikes that do not yet constitute an Android port.**

---

## 11. Appendix — exact evidence and limitations

### 11.1 Command output excerpts

```
$ cargo test -p leafbooru-core
running 14 tests
... all ok
test result: ok. 14 passed; 0 failed

$ cargo check --workspace
Finished `dev` profile ... in 0.82s

$ cargo check -p leafbooru-renderer --features mpv,color-chain
Finished `dev` profile ... in 15.26s

$ cargo run -p leafbooru-gpui-kit-probe --bin input_check
TYPED=synthetic-tag
DISPLAY_VALUE=synthetic-tag
CARET_GEOMETRY=true

$ cargo test -p leafbooru-gpui-kit-probe
note: rustc unexpectedly overflowed its stack!
...
error: could not compile `leafbooru-gpui-kit-probe` (bin "leafbooru-gpui-kit-probe" test)
signal: 11, SIGSEGV

$ cargo check -p leafbooru-android-stub --target aarch64-linux-android
error[E0463]: can't find crate for `std`
```

### 11.2 Screenshot/log evidence (pre-existing, synthetic only)

| Path | What it shows |
|---|---|
| `/tmp/opencode/leafbooru-shot.png` | Desktop egui grid with large letterbox gaps (stale cache). |
| `/tmp/opencode/detail.png` | Desktop image detail: 640×480 content stretched to a 900×490 box. |
| `/tmp/opencode/video-sw.png` | Desktop software video: 900×~190 strip in a 900×490 pane; `frames: 256`; post 640×800. |
| `/tmp/opencode/gpui-grid2.png` | GPUI initial grid, 5 tight columns, 4 px gaps. |
| `/tmp/opencode/gpui-video7.png` | GPUI video: small video inside a large black media box; `software frames: 1`. |
| `/tmp/opencode/scroll-0.png`, `scroll-down.png`, `scroll-back.png` | Scroll A/B: AE=582651 then 0; `scroll-down` is blank. |
| `/tmp/opencode/probe-app4.log` | gpui-kit probe panic at `khronos-egl-6.0.0/src/lib.rs:1779`. |
| `/tmp/opencode/gpui-xvfb.log` | Xvfb keyboard init failure “not enough space” when `/tmp` was full. |
| `/tmp/opencode/lb-trace.log` | mpv `gbm_bo_create failed for 640x800 linear AR24/XR24`. |

### 11.3 Limitations

- **No Android build/run.** The target std and rustup are absent; `adb devices` is empty. Android claims are code/README analysis, not runtime evidence.
- **No live booru test.** I did not authenticate or fetch from Gelbooru/Sankaku. HTTP findings are code-path inferences plus synthetic parser tests.
- **No gpui-kit GUI screenshot.** The probe panics in `khronos-egl` under Xvfb; the real display was not used for the probe. The headless input check is the only runtime evidence.
- **One phone benchmark.** The media-kit numbers are from a Xiaomi 2312DRA50G (SM7435), Flutter 3.47.7 profile; they are strong but not universal.
- **Wideweb performance evidence is mixed.** Cliqer is a single-phone field test; KNetwork is a secondary benchmark; flutter/flutter#164607 is a synthetic vector test. Treat the synthesis in §7.6 as directional.
- **Click injection on the real display was unreliable** (window offset/coordinate transform), so I relied on source code for the desktop detail-stretch finding and on pre-existing screenshots for the visual. The fresh-cache grid result was reproduced by running the same binary with an empty `TMPDIR`.

---

*End of report.*
