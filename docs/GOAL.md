# Goal — a faster leafbooru

This file is the anchor. Read it before the stack docs.

## The goal

Port **leafbooru** off Flutter to a stack that delivers better performance. The port is the vehicle; performance is the success criterion. Do not pick a stack first and then look for a reason.

## What "better" means

Measured against the current Flutter leafbooru on the same machine/content where possible:

- startup and time to first usable grid;
- scroll frame pacing and jank at the display refresh rate;
- video start/seek latency, dropped frames, decode path;
- CPU/GPU usage, power draw, heat, battery;
- memory;
- no crashes over open/close/seek/scroll loops.

"119 fps" alone is not success. A smooth grid with low heat and no jank matters more than a peak number.

## Fixed

- **App:** leafbooru — the real product and its core flows, not a generic demo.
- **First proof:** a desktop vertical slice — search, virtualized waterfall thumbnail grid, detail view, one mpv video, settings/source.
- **Platform order:** desktop Linux first, then Windows; Android is phase two.
- **Content:** default to synthetic fixtures. The user explicitly permits real Sankaku testing with `rating:s` (safe) only. Never open, describe or screenshot adult media; do not log credentials.
- **The port is a test:** if no candidate clearly beats the Flutter baseline on the metrics that matter, stop and reassess.

## Open

- **UI stack:** egui/eframe, gpui-kit, gpui-ce, wgpui, NSH GPUI embedding, or another Rust option if justified. GPUI is the user's main interest; egui is the existing baseline. Neither is "settled" before the probe.
- **Media path:** `mpv-engine` + wgpu where the stack allows it; a bridge or native video layer where it does not.
- **Architecture:** shared Rust core + per-platform shells is the leading hypothesis, to be validated by the slice — not a dogma.
- **Android shell:** decide only after the desktop proof.

## Method

1. Build the same leafbooru mini-slice in each candidate: search with real text input, a virtualized grid of ~30 synthetic thumbnails, a detail view, one mpv clip.
2. Run it on the real display; collect the metrics above.
3. Compare with the egui baseline and the Flutter leafbooru.
4. Pick the stack with evidence. Report the ranking and the numbers, not adjectives.
5. Only then expand toward feature parity and Android.

## Non-goals

- A Starsync rewrite. Starsync remains Flutter and is out of scope.
- Full leafbooru feature parity before the performance proof.
- Android-first.
- A throwaway benchmark that does not exercise the real UI/media path.
