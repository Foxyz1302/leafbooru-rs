# Agent handoff — leafbooru desktop slice (GPUI)

You are taking over from a review agent. The previous docs incorrectly made Starsync the target. The target is the experimental Rust port of **leafbooru**, and the goal is better performance; the UI stack is still being chosen. Read `GOAL.md`, `00-CONTEXT.md`, `01-DECISIONS.md`, `02-STACK-LANDSCAPE.md` and `03-RUST-PLAN.md` first. Also read `AGENT-WORK-REVIEW.md`.

## Mandate

- **Continue as the same agent** (same session), with all prior rules.
- **Target: the experimental minimal Rust port of leafbooru.** Not Starsync. Starsync was only an example of a desktop-first app; it is not being remade. Do not search for, clone, open, or build Starsync.
- **Desktop-first.** The first proof is a leafbooru desktop vertical slice. Android is phase two; do not chase it first.
- **UI stack is open.** Evaluate egui/eframe (baseline) and the GPUI candidates (gpui-kit, gpui-ce, wgpui, NSH embedding) against leafbooru's needs, and pick with a concrete probe. GPUI is the user's main interest; egui is the baseline. Do not silently switch the product shell.
- **Fix, don't just report.** The previous agent overclaimed and left P0/P1 defects. Your job is to produce a verified leafbooru desktop slice and correct the record.
- **No app code changes outside the Rust workspace** unless the user explicitly asks. Read Flutter `leafbooru` and `media-kit` for reference only.
- **Synthetic fixtures only.** Never open, decode, describe or screenshot real booru media. No live booru credentials in logs.
- **No deadline.** Work for as long as needed, but report at milestones and do not go silent for hours.

## Immediate tasks

1. **Triage and candidate baseline.**
   - `git init` and make the first commit; no more hash-only traceability.
   - Keep `core`, `renderer`, `desktop` (egui baseline), `gpui` (gpui-ce candidate), `gpui-kit-probe` (gpui-kit candidate), `android` (stub), and the synthetic fixtures.
   - Primary-source audit of the candidates (egui baseline + GPUI variants) against the criteria in `03-RUST-PLAN.md`; rank them and define the probe.
   - Decide which probes are default workspace members so the default build does not pull two GPUI ecosystems and two wgpu majors. Exclude the crashed gpui-kit probe test from the workspace test gate.
   - Run the existing `leafbooru-gpui` shell and the gpui-kit probe on the real display; record what works and what fails.

2. **Confirm the media path per candidate.**
   - `mpv-engine` 0.2.1 with the `wgpu` feature (wgpu 30) is the zero-copy path.
   - gpui-ce (wgpu 29) needs `export` + `wgpu_external_frame` or a wgpu-29 dmabuf import; measure the copy.
   - gpui-kit cannot composite an mpv wgpu texture on Linux/Windows through its public API; verify any native-overlay or patch workaround.
   - wgpui: check its wgpu version and `WgpuSurface` support.
   - NSH: native video players, not libmpv; only viable if that is acceptable.
   - Do not use Xvfb output as proof; `khronos-egl` panics and mpv GBM export fails there.

3. **Build the leafbooru candidate probe/slice** (not a throwaway):
   - search with real text input, caret, focus, clipboard/IME;
   - virtualized waterfall thumbnail grid with correct aspect and no blank viewport;
   - detail view with correctly fitted image, tags, and metadata;
   - settings/source panel with focusable fields and a masked API key;
   - one mpv video, letterboxed, with controls overlay, seek/pause/resize, audio;
   - no stretched media, no frozen fallback, no stale-cache gaps.
   - Build the same mini-slice in the top two candidates, measure, then commit to one.

4. **Fix the previous defects that apply to the gpui-ce shell/core:**
   - gpui scroll offset sign (`ScrollHandle::offset()` is negative; use `-offset`/max offset);
   - gpui software video `frame_no % 24` gate (increments only on save; one frame then freeze);
   - unfocusable settings fields; mask the API key;
   - media stretch (use decoded dimensions + `contain_size`);
   - cache keys versioned (fixture/schema version) so stale thumbnails cannot reproduce gaps;
   - `cargo test --workspace` must not include a probe whose test harness crashes rustc; either fix the stack size or exclude it;
   - save full image with the real extension/kind, not always `.png`.
   - Verify caret/focus/masking with real interaction, not `text_bounds().is_some()`.

5. **Measure against the egui baseline and Flutter leafbooru.**
   - Same machine, same synthetic clips, real display.
   - Startup, time to first grid, frame pacing, dropped frames, CPU/GPU, memory.
   - Phone comparison belongs to the Android phase; do not fake it here.
   - Report numbers, not adjectives. If the chosen stack does not beat the baseline, say so and stop.

## Environment / process rules

- `CARGO_TARGET_DIR=/home/foxyz/opencode-probe-target` for every cargo command. **Never build into `/mnt/torrents`** (disk was 100% full; only ~13 GB free).
- `cargo check` first; default parallelism; no `CARGO_BUILD_JOBS=1`; no `| tail` that hides progress; realistic timeouts. No `cat >>`/heredocs/interactive shell; use write/edit tools.
- Real display for visual/media gates. Xvfb: `khronos-egl` panics and mpv GBM export fails; do not treat Xvfb output as proof.
- No `rustup`/Android target/device here; no APK. Do not claim Android works.
- If a task is genuinely blocked by environment, report it with the exact command/error, not a workaround claim.
- Do not run broad `grep -R`/`find` over the whole Flutter tree; narrow the path and the pattern.

## Reporting

- Short report at each milestone: what changed, exact commands run, result, what is verified vs unverified, blockers, next.
- Maintain a `VERIFIED.md` or a table in `AGENTS.md`: claim → evidence → date.
- If you overclaim, correct it in the same session.
- The user wants to see progress; do not disappear into a multi-hour build. If a build is long, report before starting it and after.

## First response required

Before implementation, reply with:
1. which docs you read;
2. the stack ranking (egui baseline + GPUI candidates) with primary sources and the concrete probe plan;
3. the repo plan (existing `leafbooru-rs`; what to keep/default/opt-in);
4. the first milestone and its go/no-go gate;
5. any blockers.

Then proceed. The target app is settled: leafbooru. The UI stack is the only open choice; decide it with evidence, not by feature list.
