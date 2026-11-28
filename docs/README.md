# Docs index — leafbooru Rust test

Start here. These files compress the full context, decisions and research so a new agent can take over without the chat history.

1. `GOAL.md` — the anchor: port leafbooru for better performance; what is fixed, open, and measured.
2. `00-CONTEXT.md` — who the user is, the portfolio, goals, frustrations, Discord Phoenix reference, what was tried, environment.
3. `01-DECISIONS.md` — settled decisions, open questions, success criteria.
4. `02-STACK-LANDSCAPE.md` — Flutter, Compose, C#, Rust, Qt, web-tech comparison with dates/sources.
5. `03-RUST-PLAN.md` — architecture, candidate evaluation, milestones, gates, metrics, risks.
6. `04-AGENT-HANDOFF.md` — mandate and rules for the agent taking over and fixing.
7. `05-AUDIT-AND-MEDIA-KIT.md` — audit summary and the user's media_kit fork findings.
8. `AGENT-WORK-REVIEW.md` — full independent audit of the previous port attempt.
9. `07-UX-AUDIT.md` — GPUI shell vs Flutter UX/UI gap audit and gpui_ce_elements 0.3 widget inventory.
10. `08-ANIMATION-AUDIT.md` — gpui-ce motion API, what is animated, what must not be, and the reduce-motion policy.
11. `09-ANDROID-VIABILITY.md` — Android research: gpui-ce 0.3 constraints, stack comparison, mpv-engine fork options, recommended Compose+core path and kill criteria.
12. `10-GPUI-ECOSYSTEM.md` — what real GPUI projects do for spinners, virtualized grids, text cost, media and profiling.
13. `11-EGUI-YTM.md` — ytm-rs/egui polish findings and why egui Android still fails IME/video gates.
14. `12-HANDOFF-2026-11-27.md` — current desktop state, today’s discoveries, and the Android gpui-mobile spike plan (start here after compaction).
15. `13-ANDROID-SPIKE-START.md` — verified Android starting point: installed toolchain, gpui_ce_mobile 0.3.0 facts, the exact gpui_ce_wgpu texture-surface patch, host scaffolding and gates.
16. `14-ANDROID-FPS-RESEARCH.md` — first-round frame-pacing investigation (host refresh rate, vsync depth, wgpu 29 fence).
17. `15-ANDROID-FPS-ROUND2.md` — present-path analysis: pacesetter 120 Hz, free-running frame cost, MIUI overrides, tools/experiments.
18. `16-ADRENO-PRESENT-RESEARCH.md` — swapchain/present research that led to the shading/overdraw work.
19. `17-IMPELLER-SKIA-VULKAN.md` — Impeller/Skia frame structure vs gpui_ce_wgpu; opacity layers, upload strategy, ranked fixes.
20. `18-ANDROID-PERF-FINDINGS.md` — measured wins on the phone: clear-colour folds, 120 fps grid/detail, counters.
21. `19-PAGEVIEW-AND-INPUT-RESEARCH.md` — PageView physics (Flutter source), gpui input mapping, fling-leak root cause, 4K sampling.
22. `20-ZOOM-RESEARCH.md` — zoom behaviour spec from leaf_widgets and gpui-ce implementation plan.
23. `21-MPV-ANDROID-EXPERIMENT.md` — libmpv arm64 builds/licenses, render_sw probe, mpv-engine Android status, AHB plan.
24. `22-MEMORY-AND-CACHE.md` — the tmpfs media cache that became 5.5 GiB of zram, the swap-accounting explanation, and the cache-dir/eviction fix.
25. `23-REBUILD-NOTES.md` — the 2026-11-28 rebuild on gpui-kit/gpui-fast, module layout, deviations from `MASTER PLAN.md`, and the verification log.
26. `24-FROSTED-GLASS.md` — frosted/Liquid Glass feasibility: pre-blurred chips vs. porting the gpui-ce backdrop pipeline, native macOS glass, costs and licensing; research notes in `docs/research/`.

## One-paragraph summary

The user wants a Rust foundation for a portfolio of ~11 media-heavy apps, but the immediate goal is narrower: **port leafbooru off Flutter in pursuit of better performance**, and prove it with a desktop vertical slice. The UI stack is deliberately **not settled** before the probe: egui/eframe is the existing baseline; GPUI is the user's main interest, with gpui-kit, gpui-ce, wgpui and NSH GPUI embedding as candidates. The first slice is search, a virtualized thumbnail grid, a detail view, and one mpv video via `mpv-engine`, with real text input and no blank scroll/stretched media/frozen video. Starsync remains a Flutter app and is not being remade. Android is phase two. The existing `leafbooru-rs` prototype is a real but defective desktop fixture browser: its core is useful, the shells are disposable, and the previous audits found P0/P1 defects to fix.

## Non-negotiables

- Default to synthetic fixtures. Real Sankaku testing is allowed with `rating:s` (safe) only; no adult media, no credentials in logs.
- No builds into `/mnt/torrents`; use `CARGO_TARGET_DIR=/home/foxyz/opencode-probe-target`.
- `cargo check` first; no serial/piped long builds; no `cat >>`/heredocs.
- Verify with screenshots/measurements on a real display; Xvfb is not proof.
- Report at milestones; correct overclaims immediately.
- Do not reopen the target app (leafbooru) without the user. The UI stack is open until the candidate probe produces evidence; GPUI is the main interest, not a pre-decided winner.
- Do not let a GPUI probe pass without a real-display check; Xvfb is not enough.
