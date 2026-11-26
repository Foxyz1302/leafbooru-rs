# Decisions and open questions

Last updated: 2026-11-26 (scope corrected).

## Settled

1. **Rust is the direction.** The user wants to stop accumulating Flutter/Impeller workarounds and build the foundation they actually want.
2. **Architecture: shared Rust core + per-platform shells.** Mirror Discord Phoenix's shape, not "one renderer everywhere": shared domain/state/media logic; desktop shell; native mobile shell later.
3. **The Rust test is leafbooru, not Starsync.** The user asked for an experimental minimal port of leafbooru. Starsync was mentioned only as an example of a desktop-first app; it is not being remade. Do not build a Starsync slice.
4. **The goal is a faster leafbooru; the stack is open.** Port leafbooru off Flutter and beat it on measured performance. egui/eframe is the existing baseline; GPUI (gpui-kit, gpui-ce, wgpui, NSH embedding) is the main candidate family; another Rust option is allowed if justified. No stack is "settled" before the same leafbooru slice is tried.
5. **Desktop-first candidate probe.** Search → virtualized thumbnail grid → detail view → one mpv video via `mpv-engine`, built in each top candidate. Real input, correct aspect, no blank scroll, no frozen video. Android is phase two.
6. **The production leafbooru app stays Flutter on Android for now.** The Rust port is a separate prototype; do not rewrite the Android app before the desktop slice proves itself.
7. **No Flutter fork.** If a single upstream patch is unavoidable, patch it; otherwise replace the shell. Do not own the engine.
8. **No throwaway spike.** Build the real leafbooru desktop slice, with a measurable go/no-go gate at the first vertical slice.
9. **One workflow for app-like projects, long-term.** Shared core modules, reusable UI/media layer, per-app themes/screens. Games stay in Godot. This is the destination, not the first milestone.
10. **Docs-first and primary sources.** Every non-obvious API/version decision gets a source and a line in `AGENTS.md` or these docs.
11. **Agent rules:** write/edit tools only for files; no `cat >>`/heredocs; `cargo check` before test/run; default parallelism; no output pipes that hide progress; no builds into `/mnt/torrents`; synthetic fixtures only; regular milestone reports; no overclaims.

## Open questions

1. **Which UI stack:** egui/eframe, gpui-kit, gpui-ce, wgpui, NSH GPUI embedding, or another Rust option. Decide by building the same mini-slice and measuring, not by feature list. GPUI is the user's main interest; egui is the baseline.
2. **mpv path per candidate:** `mpv-engine` 0.2.1 with the `wgpu` feature (wgpu 30) is the zero-copy path. gpui-ce's wgpu 29 needs export + `wgpu_external_frame` (copy path); gpui-kit needs a surface workaround or a separate native video layer; wgpui's wgpu version must be checked. Measure the cost.
3. **Android phase two:** MediaCodec → AHardwareBuffer → wgpu via `wgpu_external_frame` 0.4, or a native SurfaceView; no decision yet. Do not block the desktop slice on it.
4. **Workspace/build strategy:** keep the egui baseline and the GPUI probes without letting the default build pull two GPUI ecosystems and two wgpu majors. Decide which probes are default members; keep the rest opt-in.
5. **Booru source and cache:** which networked source(s) to implement after the fixture slice; cache key/versioning; tag parsing; rate limits.
6. **Media engine beyond mpv:** image decode/caching, animated formats, subtitles; what stays in Rust vs the shell.
7. **Packaging/licensing:** mpv GPL/LGPL implications; Linux/Windows packaging/updater. Not yet scoped.

## Rejected / deferred

- **Starsync Rust remake.** Not now; Starsync remains Flutter.
- **Picking egui by default without testing the GPUI candidates.** egui is the baseline, not the winner.
- **Choosing any stack by feature list alone.** Each candidate has a hard tradeoff (gpui-kit surface, gpui-ce wgpu 29 + componentless, wgpui youth, NSH native video); probe with leafbooru.
- **Flutter as the long-term foundation.** It remains the Android baseline and a reference, not the target.
- **Full Rust rewrite of leafbooru Android now.** Deferred until the desktop slice proves the model.
- **gpui-kit as a cross-platform mobile framework.** Its official docs say desktop-first and mobile is experimental; do not bet the mobile app on it.
- **Tauri/Electron/Wails for media.** Webview UI is the wrong layer for mpv shaders/zero-copy.
- **MAUI for Linux.** No first-class Linux; experimental backends only.
- **Python/Go UI toolkits** for 120 Hz media apps.
- **Forking Flutter** as a first resort.

## Success criteria for the leafbooru desktop slice

The first slice, in each top candidate, must demonstrate on real hardware and a real display:

- search and real text input/IME; a virtualized waterfall grid with no blank viewport; a detail view with correct aspect and tags; settings/source;
- one mpv video with zero-copy import, letterboxed, controls overlay, seek/pause/resize, audio;
- no stretched media, no frozen fallback, no stale-cache gaps;
- startup, time to first grid, scroll frame pacing, video start/seek latency, dropped frames, CPU/GPU, memory;
- a repeated open/close/seek loop without crashes.

Compare against Flutter leafbooru on the same machine where it runs. The phone comparison belongs to the Android phase. If the Rust slice does not clearly beat the baseline on the metrics that matter, stop and reassess before expanding.
