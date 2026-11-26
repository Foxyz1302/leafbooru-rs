# Context — Rust app platform effort

Last updated: 2026-11-26. This file is the compressed history and product context for the Rust direction. Read it before any implementation work.

## Who and what

The user is a Flutter developer with a portfolio of ~11 apps, almost all media-related, each with a different look and feel. Projects page: https://foxyz1302.github.io/projects/#upcoming

Shipped / active:
- **Starsync** — desktop-first (Linux/Windows) watch-together app. Flutter + a serious `media_kit` fork + real mpv playback + a sync protocol/server, Jellyfin, yt-dlp. Released.
- **Booru browser / leafbooru** — Android-first image/video booru browser. Flutter, `waterfall_flow`, `media_kit` fork, image cache. Working prototype/private.
- **RimWorld mod manager**, **Elin mod manager**, **Deadlock mod manager** — visual mod managers.
- **SwarmUI app**, **ComfyUI app** — mobile/native clients for self-hosted AI image generation.
- **Meme collector**, **Torrent client**, **Kemono app**, **Pixiv app** — media browsers/clients.
- **VR physics controller** (Godot/C#), **colony sim** (prototype) — games; separate track.

The user wants **one workflow** across the app-like projects, not a different framework per project. Games (Godot) are the exception.

## Product goals

- **Ultimate performance**, not "good enough". Both **Android and desktop are first-class**; Starsync is desktop-first, leafbooru is Android-first, and both should eventually run on both. (Starsync is not part of the current Rust test; the test is leafbooru.)
- Media-heavy: image grids, video playback with mpv, thumbnails, caching, AI-generated media, torrents.
- Wants to solve engineering problems directly instead of accumulating workarounds around a framework.
- Wants a shared core + per-platform presentation, so the same logic serves every shell.
- Values control over GPU/media paths, fast iteration, and not being blocked by a framework's release cycle.
- Prefers agents that work autonomously, research primary sources, record decisions, report at milestones, and never overclaim.

## Specific frustrations with Flutter

- **Desktop Impeller is OpenGL ES, not Vulkan**; the Vulkan desktop backend is still an open proposal. The user considers this a structural ceiling, not a bug.
- **Flutter update cycle**: features/fixes on `main` can take months to reach beta/stable; the user has considered forking Flutter or shipping `main` to production. Both are signals the foundation is fighting the product.
- **Workaround debt**: the `media_kit` fork exists largely because of Flutter's texture/lifecycle/embedder behavior. The user feels that effort would be better spent on a better foundation.
- **Heat/battery and jank**: even at ~119 fps overlay, video start latency, UI jank, and 120 Hz power draw are not acceptable. "119 fps" is not proof of a good experience.
- **Image grid jank**: another agent spent a full day optimizing the leafbooru grid; it improved a lot but minor jank remains.

## The Discord Phoenix reference

The user's main motivator is Discord's Rust rewrite (Phoenix). Research established:

- Desktop Phoenix uses a **private fork of GPUI** (wgpu/blade; Metal/DX12/Vulkan).
- Mobile Phoenix keeps **native platform views**; a Rust layer (`crates/gpui-native`) reconciles a declarative tree, flattens it, and sends UI ops over a bridge to Java/Kotlin/Swift. It does not render the mobile UI with wgpu.
- Web keeps HTML; application logic is compiled to WASM.
- So "multiplatform" means **one Rust core + a shared view abstraction + per-platform renderers**, not one renderer everywhere.
- No Phoenix source has leaked. Only compiled APKs/AppImage/IPA/installers. Rust binaries are stripped; strings expose source paths/crate names, and Sunbird's schema doc describes the UI-op protocol, but there is no recoverable source. Sunbird is a patcher/plugin runtime, not Discord source.
- Discord has **not** committed to open-sourcing the client or `gpui-native`; only vague "upstream GPUI patches if relevant".

The user wants the same shape: shared Rust logic, platform-appropriate UI/media. They are willing to build the UI layer where needed.

## What was tried

### Rust `leafbooru-rs` prototype

Path: `/mnt/torrents/G_drive_backup/.Projects/SoyDev/leafbooru-rs`

Built by a previous agent:
- `core/` — models, `BooruSource`, fixtures, disk cache, `AppState`, waterfall layout replay, HTTP parsers (1,506 LOC; 14/14 tests pass).
- `renderer/` — wgpu 30 context, texture upload, blit pipeline, mpv export import, software fallback (512 LOC; desktop only).
- `desktop/` — eframe/egui 0.37 shell (744 LOC; runs, but UI too rough, media aspect wrong, stale-cache gaps).
- `gpui/` — gpui-ce 0.3.0 shell (1,048 LOC; runs; custom text fields, scroll windowing, video fallback broken).
- `gpui-kit-probe/` — gpui-kit 0.11 probe with real `Input`, masked field, button, hover row, `v_virtual_list`, dialog, headless `input_check` (216 LOC). Headless check passes; GUI blocked by khronos-egl under Xvfb.
- `android/` — 18-line host stub + README only. **No Android binary, no Android video path, no mobile UI.**

Audit verdict (`docs/AGENT-WORK-REVIEW.md`): a real, compiling desktop prototype, **not an Android port**. Overclaims included caret/mask verification (`text_bounds` only), scroll "fixed" (blank viewport), software video "~1 fps" (actually one frame then freeze), waterfall "fixed" (only fresh cache), `cargo test --workspace` (probe test harness crashes rustc), and gpui-ce's mobile support (it has both `gpui_ce_ios` and `gpui_ce_mobile`).

Calibrated blame for the failed port attempt: **40% model/strategic, 25% task/ecosystem difficulty, 15% environment/tooling, 20% process/reporting.** Credit: clean core, correct waterfall replay, real wgpu/mpv software fallback, real probe, much good library research.

### `media_kit` fork

Path: `/mnt/torrents/G_drive_backup/.Projects/SoyDev/Flutter/media-kit`
GitHub: https://github.com/Foxyz1302/media-kit

This is serious, user-owned engineering, not a toy:
- Main line is branch **`integration`** (worktree at `Flutter/media-kit-wt/integration`; tag `v1.5.0-starsync.3` = `75c5011a`). The working checkout at `Flutter/media-kit` is on `android-playback` (older lane).
- `docs/rewrite/STATE.md` is the fork's current-state document.
- Harvested 14 upstream PRs and added core lifecycle fixes (locks, idempotent dispose, guardian isolate, async mpv calls, deadlock fixes), Android fixes (surface before decoders, zero-copy `hwdec=mediacodec`, render at view size, start-burst fix, decoder budget), Linux non-blocking render, Windows libmpv/ANGLE/TLS.
- Benchmarks on the user's phone (Xiaomi 2312DRA50G, Snapdragon 7s Gen 2, Android 16, 120 Hz): after fixes, 20/20 playback runs ≥0.99 rate, no invalid timestamps, 4K60 fine, overlay ~119 fps, no leaks; native hybrid composition was worse (57–84 fps).
- Remaining: #1417 late-keyframe start, TS cut without SPS/PPS falls to software, mid-stream resolution switch ~1 s hold, surface `setSize` unavailable, zero-copy log noise, Linux render-context edge, decoder handover with 3+ pages, CI flakes.

The media-kit fork is strong evidence that Flutter **can** do good Android video, but it also embodies the workaround debt the user wants to escape.

## What was decided in this conversation

- **Pursue Rust**, but realistically: **shared Rust core + per-platform shells**, not one magical renderer everywhere.
- **The goal is a faster leafbooru.** Port leafbooru off Flutter and beat it on measured performance. The port is the test; the UI stack is open until candidates are tried on the same slice.
- **Leafbooru is the app; Starsync is out of scope.** Starsync was only an example of a desktop-first app; it is not being remade. Do not build a Starsync slice.
- **Desktop-first test.** The first proof is a leafbooru desktop vertical slice; Android is phase two. The production leafbooru app stays Flutter on Android for now.
- **No Flutter fork** unless a single unavoidable upstream patch is needed; replacing the shell is cleaner than owning the engine.
- **No throwaway spike**: build the real leafbooru desktop slice, but define a measurable gate at the first vertical slice. The gate is not bureaucracy; it is how we avoid another 4,000-line dead end.
- **One workflow** across app-like projects, long-term: shared core modules + reusable UI/media layer, per-app themes and screens; games stay in Godot. This is the destination, not the first milestone.

## Environment constraints

- Cargo/rustc 1.100 on Arch Linux; **no rustup**, no `aarch64-linux-android` std target, no reliable Android device attached. No Android artifact can be built here until the toolchain is installed.
- `/mnt/torrents` is ~932 GB and was 100% full; it is now ~13 GB free after deleting a generated `target/`. **Never build into `/mnt/torrents`.**
- Use `CARGO_TARGET_DIR=/home/foxyz/opencode-probe-target` (already ~3.5–16 GB of compiled deps) for all cargo commands. `/home` has ~24 GB free.
- Xvfb limitations: `khronos-egl` panics at `lib.rs:1779`; mpv GBM export fails (`gbm_bo_create ... AR24/XR24`). Real display (DISPLAY=:0 / Wayland) is required for meaningful visual/media checks; Xvfb is only for smoke tests.
- `leafbooru-rs` is **not a git repo**; traceability is by content hash. Consider `git init` before substantial new work.
- Real booru media: default to synthetic fixtures. The user permits real Sankaku testing with `rating:s` (safe) only; never open or describe adult media; never log credentials.

## Important corrections from the user

- "119 fps" alone is not success; startup lag, UI jank, heat and battery matter. The media-kit benchmark is a baseline, not a finish line.
- The goal is the port: a faster leafbooru. Do not pre-pick the UI stack before trying candidates on the same slice; the stack is the variable, performance is the criterion.
- Desktop is **not** secondary; the audit's Android-first framing was too narrow because it audited a leafbooru port, not the whole portfolio.
- The user is not interested in endlessly working around Flutter; the point of Rust is to stop doing that.
- The user is open to C#/Compose alternatives but currently wants to pursue Rust.
- The user wants agents to report more, overclaim less, and not run silent multi-hour commands.
