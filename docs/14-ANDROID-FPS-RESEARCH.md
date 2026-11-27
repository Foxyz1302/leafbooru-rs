# Android FPS research — why the GPUI CE spike sits at ~48 fps

Date: 2026-11-27. Read-only research; no project code changed, no device interaction.
Device: Xiaomi 2312DRA50G, Android 16 (SDK 36), 120 Hz, Adreno 710. Shell: GPUI CE 0.3.0
(`gpui_ce_mobile 0.3.0`, host-driven path) on wgpu 29.0.4 (Vulkan).

## Files read (short names used below)

| Short name | Path |
|---|---|
| `ce-mobile/` | `/home/foxyz/.claude/jobs/f0465b75/tmp/research/ce-mobile/gpui_ce_mobile-0.3.0/` |
| `upstream/` | `/home/foxyz/.claude/jobs/f0465b75/tmp/research/longbridge-gpui-mobile/` |
| `gpui-ce/` | `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/gpui-ce-0.3.0/` |
| `gpui_ce_wgpu/` | `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/gpui_ce_wgpu-0.3.0/` |
| `hal29/` | `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/wgpu-hal-29.0.4/` |
| `hal30/` | `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/wgpu-hal-30.0.1/` |
| repo | `/mnt/torrents/G_drive_backup/.Projects/SoyDev/leafbooru-rs/` |

Both forks (`upstream/`, `research/gpui-mobile`, the itsbalamurali fork) carry the same
`frame_pacer.rs` / `frame_source.rs` design as `ce-mobile/`; the only differences are looper
plumbing. `ce-mobile/` is the authoritative copy here.

## Verdict in one paragraph

The host loop draws **one GPUI frame per `AChoreographer` callback, and only posts that callback
after the previous frame has been drawn and presented** (`ce-mobile/src/android/frame_source.rs:98-101`
via `frame_pacer.rs:88-110`). The pacer's notion of one frame interval is **hardcoded 1/60 s**
(`frame_source.rs:64`). Two regimes follow: frames shorter than 16.667 ms wait for a vsync (so at
120 Hz they land on 2 or 3 vsync boundaries, i.e. 16.7 / 25 ms), and frames of 16.667 ms or longer
are served **immediately with no vsync at all** (`frame_pacer.rs:92-97`). So either the 21 ms average is
a real per-frame time (the loop is in the second regime: the pacer adds nothing and the frame itself
takes 21 ms, of which only ~30 % is CPU, i.e. most of it is blocked in `get_current_texture()` /
`present()`), or the frame time is just under 16.667 ms and the pacer quantises it to an alternating
16.7 / 25 ms. The average-only instrumentation cannot distinguish those two, and they have different
fixes, so the first next action is one distribution measurement plus a per-phase present measurement.

## 1. Pipeline, step by step (verified by reading)

1. **Render thread / looper.** `ce-mobile/src/android/host.rs:316-325` prepares an `ALooper`,
   installs the frame source and builds `AndroidPlatform` on this thread.
2. **Loop body** (`host.rs:340-447`): drain JNI commands → `platform.tick()` →
   `platform.flush_main_thread_tasks()` (`:419-420`) → `can_draw = win.is_active()` →
   `if can_draw && frame_source::take_frame() { win.request_frame() }` (`:426-432`) →
   `ALooper_pollOnce(poll_timeout(...))` (`:437-446`).
3. **`request_frame` is asynchronous.** `ce-mobile/src/android/window.rs:897-902` dispatches
   `CallbackEvent::Frame`; `callbacks.rs:151-168` sees a non-headless dispatcher and calls
   `dispatcher.dispatch_on_main_thread(...)`, which pushes onto the dispatcher's main queue and
   writes the wake pipe (`dispatcher.rs:300-316`). The draw therefore runs **inside the following
   `ALooper_pollOnce`**, not in `request_frame`. Cost: one looper wakeup, not a vsync.
4. **GPUI frame.** `gpui-ce/src/window.rs:2290-2470` is the frame handler: optional throttling
   (`:2340-2390`), `should_draw = invalidator.is_dirty() || force_render` (`:2411`), then
   `window.draw(cx)` (layout/paint) and `window.present()` (`:2426-2427`).
5. **Present** → `Window::present()` (`gpui-ce/src/window.rs:4525-4536`) →
   `platform_window.draw(&scene)` → `AndroidWindow::draw` (`ce-mobile/src/android/window.rs:849-885`) →
   `WgpuRenderer::draw` (`gpui_ce_wgpu/src/wgpu_renderer/platform.rs:171-218`):
   `get_current_texture()` → `queue.submit()` → `frame.present()`. **These three run synchronously on
   the render thread, inside the GPUI frame**, so their blocking time is part of the measured frame
   interval.
6. **Re-arm demand.** At the end of the frame GPUI calls `platform_window.schedule_frame()` if the
   invalidator is dirty or next-frame callbacks are pending (`gpui-ce/src/window.rs:2440-2453`, plus
   `app.rs:2574-2581`). `AndroidPlatformWindow::schedule_frame` → `AndroidWindow::schedule_owned_frame`
   (`window.rs:1906-1917`) → `frame_source::schedule_frame` (`frame_source.rs:229-234`).
7. **Pacer.** `FramePacer::schedule` (`frame_pacer.rs:88-110`) first demand posts exactly one
   `POST_REQUESTED` wake to the dedicated `gpui-vsync` thread; that thread calls
   `AChoreographer_postFrameCallback` once (`frame_source.rs:167-183`), the callback marks the frame
   due and wakes the main looper (`:186-192`), and `take_frame` consumes it (`frame_pacer.rs:120-133`).

Consequences that matter:

* **Depth is exactly one frame.** The next vsync callback can only be posted after the current frame
  (including present) has finished. The CPU can never be more than one frame ahead, and any frame that
  overruns the boundary pays a whole extra vsync.
* **The choreographer timestamp is thrown away.** `frame_source.rs:186` takes `_frame_time_nanos` and
  ignores it — free evidence about the real vsync cadence, currently unused.

## 2. Where a fixed cadence can come from — and the arithmetic

Let V = the display vsync period the process actually receives (8.333 ms if 120 Hz, 16.667 ms if the
layer/compositor is at 60 Hz) and D = wall time of one frame (layout + paint + encode + acquire +
submit + present block).

| Location | Value | Effect |
|---|---|---|
| `frame_source.rs:64` | `REFRESH_INTERVAL = 16_667 µs` | The pacer's interval: the "loop is behind" threshold and the clock-fallback spacing. **Not** the vsync cadence. |
| `frame_pacer.rs:92-97` | `now - last_frame_at >= interval` → `due = true` (no vsync wait) | With 16.667 ms: any frame ≥ 16.7 ms free-runs, unaligned to vsync. |
| `frame_pacer.rs:98-101` | otherwise post one callback | Fires at the **next** vsync boundary, i.e. the period quantises to `V * ceil(D/V)`. |
| `frame_pacer.rs:113-116,120-133` | one `due` per callback | One frame per vsync, no pipelining. |
| `display.rs:253-258` | `AndroidDisplay::refresh_interval() -> None` | GPUI is never told the display is 120 Hz. Only the profiler consumes this value (`gpui-ce/src/app.rs:477`, `window.rs:4490`), so it is **not** a limiter today — but it is why nothing in the stack knows about 8.333 ms. |
| `ce-mobile/src/android/window.rs:1318-1322` | `preferred_present_mode: Mailbox` | Falls back to FIFO when unsupported (`gpui_ce_wgpu/.../target.rs:196-217`). |
| `gpui_ce_wgpu/.../target.rs:82` | `desired_maximum_frame_latency: 2` | ⇒ Vulkan swapchain `minImageCount = 3` (`hal29/src/vulkan/swapchain/native.rs:192`). wgpu-types documents `2` as a `2 × Hz` Mailbox cap (`wgpu-types-29.0.4/src/surface.rs:225-226`). |
| `hal29/src/vulkan/swapchain/native.rs:459-480` | `vkWaitForFences` after every `vkAcquireNextImageKHR` on **all** platforms | A synchronous driver wait per frame on Android; removed for non-Windows in wgpu 30 (see §5). |
| `gpui-ce/src/window.rs:2340-2354` | inactive → 33.333 ms, thermal Serious/Critical → 16.667 ms | **Does not apply**: the host window is `active` (`host.rs:384-406`, `window.rs:2127`), and Android reports `ThermalState::Nominal` unconditionally (`ce-mobile/src/android/platform.rs:1488-1490`). |
| `gpui_ce_wgpu/.../settings.rs:68-78` | `path_sample_count = [4,2,1]` → 4 on Adreno | Only used when the scene has paths (`frame.rs:109-111`, `ensure_path_textures` `resources.rs:255-275`): a full-res **4× MSAA** intermediate at 1220×2712 if any `path`/SVG element is in the tree. |

Working the numbers at V = 8.333 ms:

* D ≤ 8.333 → one vsync → 120 fps. Only reachable if the whole frame, including present, fits 8.3 ms.
* 8.333 < D < 16.667 → the callback is posted after the frame and fires at the **next** boundary →
  16.667 ms → **60 fps** (hard ceiling, regardless of the 120 Hz panel).
* D ≥ 16.667 → free-run at D. D = 18.5–21.7 ms → **46–54 fps**, which is exactly the observed band.
* D hovering just under 16.667 with a late post → alternating 16.667 / 25 ms → average 18.5–21.7 ms →
  the same 46–54 fps band. **These two are indistinguishable from a 2-second average.**

The 5-tile (54 fps) vs 20-tile (48 fps) delta is consistent with both: D shifts by 2–3 ms, either
changing the free-run period or shifting the 16.7/25 mix.

Two useful corollaries:

* **The ~48 fps result is itself evidence the compositor is at 120 Hz.** A 60 Hz-latched layer can
  only produce 16.7 / 33.3 ms intervals; 46–54 fps needs 25 ms-class intervals, which only the
  120 Hz boundary grid produces (or a free-running D in that range).
* **`Surface.setFrameRate` changing nothing is expected** once D ≥ 16.667: the pacer is not waiting
  for a vsync at all in that regime, so the layer's frame rate cannot be the limiter.

## 3. Ruled out (so future agents don't re-check)

* **GPUI core 60 Hz assumption** — there is none. `PlatformDisplay::refresh_interval` is only used for
  `Window::refresh_interval()`/the profiler (`gpui-ce/src/app.rs:477,2094`, `window.rs:4490,3642`);
  `FRAME_BUDGET_FLOOR` (8.333 ms) is profiler-only (`profiler.rs:993`). There is no `with_max_fps` in
  gpui-ce 0.3; animation frames are requested per frame via `request_animation_frame` →
  `on_next_frame` → `schedule_frame` (`window.rs:3505-3537`).
* **Inactive-window throttle (33.333 ms)** — `inactive_frame_interval` defaults to 33.333 ms
  (`gpui-ce/src/platform.rs:3907`) but the branch requires `!active.get()` (`window.rs:2348`), and the
  host marks the window active on surface creation/resume (`ce-mobile/src/android/host.rs:384-406,516`;
  `gpui-ce/src/window.rs:2127` initialises GPUI's `active` from `platform_window.is_active()` and
  `window.rs:2526-2531` keeps it in sync).
* **Thermal throttle** — `AndroidPlatform::thermal_state()` returns `Nominal` always
  (`ce-mobile/src/android/platform.rs:1488-1490`); `query_thermal_status_via_jni` is dead code
  (`#[allow(dead_code)]`, `:1091-1092`).
* **Swapchain image count** — 3 images with `desired_maximum_frame_latency: 2` in both wgpu 29 and 30;
  not a 2-image FIFO bottleneck.
* **Thumbnails / image decode** — already A/B'd (images off → same fps). A decode on the render thread
  would show up as spikes, not a flat 21 ms.
* **Debug-build overhead** — the Rust library is built with `cargo ndk … build --release`
  (`repo/android/gradle/build.gradle.kts:26-30`), so unoptimised code and wgpu validation layers are
  not the explanation.
* **`ALooper` hop / `dispatch_on_main_thread`** — costs a wakeup (µs), and `poll_timeout` returns
  `Some(0)` while a frame is due (`frame_pacer.rs:156-163`), so it cannot add a vsync.

## 4. Ranked hypotheses and the test that settles each

**H1 (most likely). The frame is present/GPU-bound at ~15 ms, not CPU-bound.**
At D ≥ 16.667 the pacer free-runs, so 21 ms is the frame itself; ~30 % CPU leaves ~15 ms blocked in
`get_current_texture()` and/or `present()` (`gpui_ce_wgpu/.../platform.rs:175-208`). Candidates inside
that: wgpu 29's per-acquire `vkWaitForFences` on Android (`hal29/.../native.rs:459-480`), FIFO fallback
if Adreno does not report Mailbox, and 3-image latency at a 1220×2712 swapchain.
*Test:* time the three phases of `WgpuRenderer::draw` on device (the acquire call is already wrapped in
`profiling::scope!("vkAcquireNextImageKHR")`, so a `profile-with-puffin`/tracy build gives it for free;
otherwise eprintln timings around acquire / submit / present). If acquire+present ≈ 14-15 ms → H1.
*Fix:* **(F4)** wgpu 30 (drops the Android fence wait) or a local wgpu-hal patch, plus
`desired_maximum_frame_latency` and present-mode A/B.

**H2 (high). The average hides vsync quantisation at the 2-vsync boundary.**
D ≈ 15–16.6 ms and a post that lands late enough to alternate 16.667 / 25 ms.
*Test:* log every frame interval plus `AChoreographer` `frameTimeNanos` deltas (currently discarded at
`frame_source.rs:186`). A bimodal histogram at 16.7/25 means H2; a tight unimodal 20-21 ms means H1.
*Fix (if H2):* pipeline the vsync callback (post depth 2) — see F2.

**H3 (certain, contributory). The hardcoded 1/60 s interval prevents 120 fps and disables vsync
alignment for slow frames.**
`frame_source.rs:64` + `frame_pacer.rs:92-97`. Any frame in (8.333, 16.667) is forced to 60 fps; any
frame ≥ 16.667 stops waiting for vsync entirely.
*Test:* patch `REFRESH_INTERVAL` to `Duration::from_micros(8_333)` (vendored crate) and re-measure —
expect either 120 fps or a *different, aligned* distribution; also expect fling input batching to
change (see the module's own warning at `frame_pacer.rs:14-22`).
*Fix:* F1 + F2.

**H4 (medium). MIUI composites the SurfaceView layer at 60 Hz.**
Cannot explain 48 alone, but it caps at 60 and makes 120 unreachable. Note the Java call in
`LeafbooruActivity.requestHighFrameRate` uses `Surface.setFrameRate` (API 30), which is a no-op for a
surface without a `SurfaceControl`; the API meant for this is `SurfaceView.setFrameRate(120f,
FRAME_RATE_COMPATIBILITY_FIXED_SOURCE)` (API 31+) from the UI thread. The crate's own path
(`window.rs:212-242`) never runs because `device_api_level()` (`window.rs:186-206`) reads
`ro.build.version.sdk` and gets 0.
*Test:* `adb shell dumpsys SurfaceFlinger --latency <leafbooru layer>` and
`adb shell dumpsys display | grep -i fps`; log the return of `SurfaceView.setFrameRate` and read back
`SurfaceView.getFrameRate()`/`getFrameRateCompatibility()`.
*Fix:* F6; also fix `device_api_level()` (F7) so the crate's `ANativeWindow_setFrameRate*` +
`ONLY_IF_SEAMLESS` path (`window.rs:216-235`) runs.

**H5 (medium-low). GPU fill cost.**
1220×2712 target; if the tree contains any `path()`/SVG element, `path_sample_count = 4` allocates and
renders a full-res 4× MSAA intermediate every frame (`settings.rs:68-78`, `resources.rs:262-275`), plus
the scene clear and sprite overdraw.
*Test:* render a scene with zero elements and with one `path()` and compare; log
`adapter.get_texture_format_features(format)` sample counts; check `/sys/class/kgsl/kgsl-3d0/gpuclk`
and `devfreq` while scrolling (MIUI can hold the GPU at a low OPP for non-whitelisted apps).
*Fix:* **(F5)** avoid paths in the grid; if MSAA is unavoidable, force `path_sample_count = 1` for the
Android shell.

**H6 (ruled out, kept for completeness).** Thermal, inactive throttle, image decode, image count,
GPUI-core refresh interval — see §3.

## 5. wgpu 29 vs 30 — what changed for Android surfaces/present

Both gpui-ce 0.3 and our Android shell are on **wgpu 29.0.4** (`gpui_ce_wgpu/Cargo.toml` requires
`wgpu = "29.0.3"`, `Cargo.lock` pins 29.0.4). Our workspace patches `wgpu-hal` to
`repo/vendor/wgpu-hal` (`repo/Cargo.toml:9-11`), which is **29.0.4 with a single-file diff in
`vulkan/adapter.rs`** (VK_EXT_image_drm_format_modifier backport; `diff -rq` against crates.io shows
only that file). The Android swapchain/present code is therefore stock 29.0.4.

Primary-source differences that matter on Android:

1. **Per-acquire fence wait removed off Windows.**
   29: a `vk::Fence` is created unconditionally (`hal29/src/vulkan/swapchain/native.rs:243-250`) and
   after every `vkAcquireNextImageKHR` the code does `vkWaitForFences(..., wait_all = true)` +
   `vkResetFences` (`:459-480`; the comment at `:461-464` says the wait is "very important on Windows",
   and "on other platforms … may serve to slightly decrease frame latency"). `wait_all = true` is the
   fix for the Mali-G76 crash, gfx-rs/wgpu#8769.
   30: the fence exists **only on Windows** (`hal30/src/vulkan/swapchain/native.rs:260-272`) and the
   post-acquire wait is gated on it (`:501-514`). **Net effect on Android: one fewer synchronous
   driver round trip per frame.** This is the single most Android-relevant 29→30 change for us.
   (It parallels wgpu 30's changelog entry “Fixed `vkAcquireNextImage` fence being awaited on
   non-Windows platforms causing frametime spikes”.)
2. **Present API.** 29: `SurfaceTexture::present(self)` (`wgpu-29.0.4/src/api/surface_texture.rs:31`).
   30: `Queue::present(&self, SurfaceTexture)` (`wgpu-30.0.1/src/api/queue.rs:377`), with the texture
   cleared automatically if nothing was submitted. `Surface::get_current_texture` already returns the
   `CurrentSurfaceTexture` enum in 29, which is what `gpui_ce_wgpu` matches on
   (`platform.rs:182-201`) — no behavioural change there.
3. **Unchanged:** swapchain sizing `minImageCount = desired_maximum_frame_latency + 1`
   (`hal29:192` / `hal30:214`), Mailbox/FIFO/Immediate mapping (`hal29/src/vulkan/conv.rs:472-505`),
   `max_image_count` clamping, and Android's `VK_SUBOPTIMAL_KHR`-as-success special case.
4. **New in 30, not fps-related for us:** `Surface::display_hdr_info`, the
   `SYNC-HAZARD-WRITE-AFTER-PRESENT` fix for presenting an unrendered surface texture, and validation
   fixes for frames that outlast the acquire timeout.

Nothing in 30 changes the *cadence*; the win is latency/blocking on the acquire path, i.e. it attacks
H1, not H3. Since gpui-ce 0.3 pins wgpu 29, taking advantage of it means either a gpui-ce bump or a
local `[patch]` of wgpu-hal's Android fence wait — the latter is a ~10-line diff and the cheapest
way to A/B H1.

## 6. Recommended next actions (cheap → expensive)

1. **Instrument the distribution and the phases** (no behaviour change):
   a. In `render()`, log min / p50 / p95 / max of the inter-frame delta, not just the mean.
   b. Log `frameTimeNanos` deltas in `on_vsync` (`frame_source.rs:186`) — is the process getting
      8.333 ms or 16.667 ms vsyncs, and how long after the post does the callback fire?
   c. Time acquire / submit / present in `WgpuRenderer::draw`.
   This one build answers H1 vs H2 and tells us whether H4 is real.
2. **Present-mode A/B** (`Immediate`/`AutoNoVsync`, then `Fifo`, then `Mailbox`): the raw ceiling with
   no vsync lock. `>> 54 fps` proves present gating; unchanged ≈ 48 proves per-frame work.
3. **(F1 + F2)** Vendor `gpui_ce_mobile` and fix the pacing:
   * **F1** — make the pacer's interval the real display interval (8.333 ms) instead of
     `frame_source.rs:64`; feed it from a `refresh_interval()` that actually answers (see F3).
   * **F2** — keep one vsync callback in flight *while* drawing (post depth 2) so a frame that
     finishes mid-interval starts at the next boundary instead of waiting for post→boundary. This is
     the change that makes 120 Hz reachable at all; keep the "behind" escape so input batching and
     flings do not regress (the module docs at `frame_pacer.rs:14-22` explain why it exists).
   * **F3** — fill in `AndroidDisplay::refresh_interval()` (`display.rs:253-258`) from Java
     (`Display.getMode().getRefreshRate()` / `WindowManager.getDefaultDisplay().getRefreshRate()`
     across JNI), so GPUI's own `Window::refresh_interval()` is truthful for any later pacing work.
4. **(F6 + F7)** Fix the frame-rate request: `SurfaceView.setFrameRate(120f, FIXED_SOURCE)` from Java
   (API 31+) instead of `Surface.setFrameRate`, and fix `device_api_level()` so the crate's
   `ANativeWindow_setFrameRate*` + `ONLY_IF_SEAMLESS` path runs; verify with
   `dumpsys SurfaceFlinger --latency`.
5. **wgpu-hal Android fence-wait A/B** (§5.1), i.e. **F4**: patch `vendor/wgpu-hal` so the
   post-acquire `vkWaitForFences` is skipped on Android (the wgpu 30 behaviour), or bump gpui-ce to a
   wgpu-30 line when one exists. Also A/B `desired_maximum_frame_latency` (2 vs 1) and present modes.
6. **(F5)** GPU cost (H5) only if 1–3 show the frame is GPU-bound: check for `path()`/SVG elements,
   MSAA, and GPU clocks.
7. **(F8)** If F1–F4 land and 120 Hz still does not appear, the remaining lever is the compositor:
   `WindowManager.LayoutParams.preferredRefreshRate = 120f`, `setSustainedPerformanceMode(false)`,
   and a check of MIUI's per-app refresh-rate list for `dev.foxyz.leafbooru`.

## 7. Measurement caveats

* The current counter (`git show 3f128a1`, `android/src/app.rs` at that commit; the UI now lives in
  `repo/gpui/src/lib.rs`) divides frames by 2 s and averages deltas below 500 ms. **Averages cannot
  distinguish a constant 21 ms from alternating 16.7/25 ms**, which is precisely the H1/H2 fork.
* “Render thread ~30 %” needs to be per-thread (`adb shell top -H -p <pid>`): process-wide CPU divided
  across cores would read ~30 % while the render thread is saturated.
* Frame counts during a fling also depend on touch sample delivery: the fork's PR “pass each touch's
  sample time to GPUI (fixes runaway flings on slow devices)” is not in 0.3.0, so the fling the counter
  measures may not be the fling the user sees.

## 8. Online sources consulted

* longbridge/gpui-mobile PR #11 “android: Pace frames to vsync and sleep between them” — the design
  now in `frame_pacer.rs`; explicitly says the pre-PR loop “ticked GPUI on every iteration” and that
  “with `Mailbox` presentation a scrolling window was drawn as fast as the CPU could lay it out, most
  of those frames were dropped by the compositor”. No 120 Hz measurement was published.
* itsbalamurali/gpui-mobile PR #55 “Render frames on demand so an idle screen costs no CPU” — idle
  cost “~2 % of a core at 60 Hz (4 % at 120 Hz)”; no scrolling frame-rate numbers.
* gfx-rs/wgpu #8310 “FIFO present modes lead to a long wait for semaphores on Vulkan” (closed;
  Windows, 75 fps expected vs 25 observed) — the same class of symptom as H1, different platform.
* gfx-rs/wgpu #8769 “Fix Android crash by setting `waitAll` to true in `vkWaitForFences`” — the
  `wait_all = true` in the 29 acquire path, reproduced on Mali-G76/API 31.
* gfx-rs/wgpu changelog 30.0.0 — `Queue::present`, `display_hdr_info`, the SYNC-HAZARD fix, and the
  non-Windows acquire-fence fix quoted in §5.
* No public issue reports a 30/48 fps cap in either gpui-mobile fork; nothing on
  `ANativeWindow_setFrameRate` vs MIUI was found in primary sources. Treat H4 as unverified.

## 9. Verified / unverified

| Claim | Status |
|---|---|
| One frame per vsync callback, callback posted only after the previous frame | verified (`frame_pacer.rs:88-110`, `frame_source.rs:229-234`) |
| Pacer interval hardcoded 16.667 ms | verified (`frame_source.rs:64`) |
| Frames ≥ 16.667 ms bypass vsync entirely | verified (`frame_pacer.rs:92-101`) |
| GPUI core never applies a 60 Hz cap on Android | verified (§3) |
| Android thermal throttle inactive | verified (`platform.rs:1488-1490`) |
| Mailbox requested, FIFO fallback; 3 swapchain images | verified (`window.rs:1318-1322`, `target.rs:82,196-217`, `hal29:192`) |
| wgpu 29 blocks on the acquire fence on Android; 30 does not | verified (`hal29:459-480`, `hal30:260-272,501-514`) |
| Observed 21 ms is present-bound (H1) | **unverified** — needs the phase timing |
| Observed 48 fps is 16.7/25 quantisation (H2) | **unverified** — needs the distribution |
| Layer composited at 60 Hz on this MIUI build (H4) | **unverified** — `dumpsys SurfaceFlinger --latency` |
| Java `Surface.setFrameRate` is a no-op for a SurfaceView surface | **unverified** — confirm with `SurfaceView.setFrameRate` + read-back |
| GPU cost ~15 ms (H5) | **unverified** — blank-scene A/B |

## What was tried (same day, on device)

Ranked fixes were applied in this order and measured with the shell's perf HUD
during continuous scroll on the 120 Hz phone:

| Change | Result |
|---|---|
| Host-reported refresh rate (`set_refresh_rate`, `AndroidDisplay::refresh_interval`) | 33–34 fps, ~30 ms — no change |
| One-frame vsync pipeline (`FramePacer::pipeline`) | no change |
| wgpu-hal 29 acquire fence made Windows-only (wgpu 30 behavior) | no change |
| 4x MSAA → 1x for paths on Android | no change |
| Present mode Mailbox (offered by the driver, confirmed by log) | no change |

CPU during a 30 ms frame is ~14 % of one core (≈4 ms), so the render thread is
blocked in acquire/present or waiting on GPU completion, not in layout. The
remaining suspects are GPU frame cost at 1220×2712 (texture sampling of many
large thumbnails, glyph atlas, compositor) and MIUI's refresh scheduling for
this layer. Next step is GPU-side profiling (perfetto + Adreno counters) or a
render-scale reduction experiment; pacing tweaks are exhausted.
