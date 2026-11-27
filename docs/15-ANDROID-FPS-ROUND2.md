# Android 30 fps — round 2: public evidence, mechanisms, and experiment ranking

Date: 2026-11-27. Read-only research; no project code changed, no device interaction, no booru media.
Device under study: Xiaomi 2312DRA50G, Android 16 / HyperOS, 120 Hz, Adreno 710. Shell: shared GPUI CE
0.3.0 (`gpui_ce_mobile` + `gpui_ce_wgpu`) on wgpu 29.0.4 (Vulkan), host-driven `SurfaceView` Activity.
Predecessor: `docs/14-ANDROID-FPS-RESEARCH.md` (round 1). This file does not repeat its code walk-through.

Method: WebSearch was unavailable in this session; evidence was gathered by fetching AOSP sources
(`android.googlesource.com`, base64 `?format=TEXT`), Android developer docs, Perfetto docs, the GitHub
API (issues/PRs/files), and the crates in `~/.cargo/registry`. Everything below that is not a code or
doc quotation is marked in §9.

---

## 0. What round 2 changes

Round 1 ended with "pacing tweaks are exhausted; suspect GPU/composition". Round 2 confirms that and
sharpens it in three ways.

1. **`setFrameRate` is provably not the lever, in either direction.** AOSP's javadoc says the API
   "won't introduce frame rate throttling, or affect other aspects of the application's frame
   production pipeline". It picks a display mode; it cannot cap an app and cannot lift one. The
   round-1 hypothesis "MIUI ignores `setFrameRate`" is true but harmless, and the repo comment that a
   "SurfaceView-level call (API 31+)" exists is wrong — there is no `SurfaceView.setFrameRate`.
2. **The only compositor mechanism that can hard-cap an app is a frame-rate *override*, not a frame-rate
   *vote*.** MIUI has exactly such a mechanism (`com.miui.powerkeeper` → SurfaceFlinger backdoor,
   §1.4), and it is per-UID, so it survives any request the app makes. This is now the first thing to
   check on this device, and it is checkable with one `dumpsys`.
3. **The measured 33.6 fps is not a vsync-locked rate.** Android's own list of paces a 120 Hz device
   can hold is 120 / 90 / 60 / 45 / 40 / 30 (`developer.android.com/games/sdk/frame-pacing`, "Multiple
   refresh rates"). 33.6 is not on it, and neither is any 120/n. So `29.7 ms` is the loop's own wall
   time, not a quantisation artefact — the round-1 H2 (16.7/25 alternation) is now unlikely, and the
   question reduces to "what is the ~26 ms that is not the 4 ms of CPU". §6 is built around that.

One caveat that matters for reading the number: our pacer draws **immediately** whenever a frame begins
≥ `interval` after the last one (`vendor/gpui_ce_mobile/src/frame_pacer.rs:88-110`, the `interval_elapsed`
branch). With the post-F1 interval of one vsync that branch is taken on every 30 ms frame, so the app
never waits for a callback. Consequence: **a compositor-side vsync cap is invisible in our fps number.**
Only `dumpsys SurfaceFlinger --latency` (§5.1) reveals whether the panel/vsync is actually at 120.

---

## 1. Q1 — Does MIUI/HyperOS cap non-whitelisted apps or SurfaceView layers?

Short answer: **it caps apps, and it can whitelist them, but not through `setFrameRate`.** The cap, when
present, is a per-UID frame-rate override applied inside SurfaceFlinger/EventThread, which is a
different code path from the app's `setFrameRate` vote. Evidence splits into AOSP (verified source) and
MIUI (community reverse-engineering, no vendor doc).

### 1.1 What `setFrameRate` actually does (AOSP, verified)

`Surface.setFrameRate` javadoc, `frameworks/base/core/java/android/view/Surface.java` (main):

> "On devices that are capable of running the display at different frame rates, the system may choose a
> display refresh rate to better match this surface's frame rate. **Usage of this API won't introduce
> frame rate throttling, or affect other aspects of the application's frame production pipeline.**
> However, because the system may change the display refresh rate, calls to this function may result in
> changes to Choreographer callback timings, and changes to **the time interval at which the system
> releases buffers back to the application**."

The same paragraph, with the same wording, is on `SurfaceControl.Transaction.setFrameRate` and in the
Frame rate guide (`developer.android.com/guide/topics/media/frame-rate`), which adds:

> "The scheduler takes a number of factors into consideration when deciding on the display refresh rate,
> so there is no guarantee that your app will get the frame rate you request with setFrameRate()."
> "In some cases, the platform may switch to a multiple of the frame rate the app specified."

So: at worst `setFrameRate(120, FIXED_SOURCE)` is ignored; it can never be what holds us at 33 fps.

### 1.2 Correction: there is no `SurfaceView.setFrameRate`

`android/view/SurfaceView.java` (AOSP main) contains no `setFrameRate`. The public API is
`View.setRequestedFrameRate(float)` — **added in API level 35** (Android 15), per
`developer.android.com/reference/android/view/View`, and its javadoc scopes it to view invalidation
("the preferred frame rate affects the frame rate for the next frame … valid as long as the View is
invalidated"), i.e. HWUI drawing, not a native swapchain.

`android/gradle/app/src/main/java/dev/foxyz/leafbooru/LeafbooruActivity.java:99-112` therefore calls
`Surface.setFrameRate` (API 30/31 branches) and the comment above it ("the SurfaceView-level call
(API 31+) is the one the compositor honours") describes an API that does not exist. Harmless, but the
comment should not be trusted as a lead.

### 1.3 The mechanism that *can* hard-cap: per-UID frame-rate overrides (AOSP, verified)

`SurfaceFlinger/Scheduler/LayerHistory.cpp:300-360` documents the layer-vote priority order:

> "1. Game mode intervention frame rate override  2. setFrameRate vote  3. Game default frame rate override"

An override outranks anything the app sends. It is stored per UID in
`Scheduler/FrameRateOverrideMappings.cpp`, from three sources: `mFrameRateOverridesFromBackdoor`,
`mFrameRateOverridesFromGameManager` (GameManager / `cmd game`), and `mFrameRateOverridesByContent`.
The override is delivered to app connections and enforced in `Scheduler/EventThread.cpp:672`:

```cpp
return event.vsync.count % vsyncPeriod(connection->vsyncRequest) == 0;
```

i.e. an overridden app receives **every Nth vsync** — a 30 or 60 Hz cap at the Choreographer, below
`setFrameRate` and invisible to it. Apps can observe it via
`AChoreographer_registerRefreshRateCallback` / `DisplayEventReceiver` `FrameRateOverride` events.

This is the shape of cap that matches "no app request changes the rate".

### 1.4 MIUI/HyperOS specifics (community reverse-engineering, **not** vendor documentation)

The best public write-ups, both with decompiled class names and measured `dumpsys`/`logcat` output:

* `davidgms/gbee-emulator` → `docs/research/miui-smart-refresh.html` (MIUI 14, Android 12, Mi 10T Pro).
  * `com.miui.powerkeeper` picks a rate per foreground app:
    `DisplayFrameSetting.setScreenEffect(pkg, fps, cookie)`.
  * `DisplayFeatureHal` ("Smtfps") **counts the app's frames about once per second** and caps
    SurfaceFlinger through a backdoor: dump shows `primary range [0, X]`, `mode override by backdoor: yes`.
  * The trap, measured: idle app → cap drops to 50 Hz → the app then draws at most 50 → the counter
    reads 50 → the cap never rises. "Even a finger on the screen cannot help. Android's touch boost asks
    for the highest rate allowed, and the highest rate allowed is now 50."
  * Log tags: `DisplayFrameSetting`, `DisplayFeatureHal` (`get frame stat: N`, `Smtfps app set
    input_fps(N)`, `really set fps(N)`), `RefreshRateConfigs` (`TouchBoost - choose N`).
  * Non-root workaround measured 3/3: Home, then back to the app — MIUI restarts from 144 and settles at 60.
  * `service call SurfaceFlinger 1035 i32 <mode>` is the same backdoor (see §1.5).
* `mbcat456/Roblox-Android-120fps-patcher` → `docs/20_MIUI_REFRESH_OVERRIDE.md`.
  * `com.miui.powerkeeper` holds a cloud game table (`SimpleSettings.Misc "key_top_names"` →
    `mDefaultGameApp`) and does `setScreenEffect(pkg, 60, 254)` for those packages; live dump:
    `fpsconfig mDefaultGameApp(60):{...}` / `setScreenEffect pkg=… fps=60 cookie=254`.
  * MIUI's settings list ("follow app settings") comes from Joyose:
    `content://com.xiaomi.Joyose.provider/game_list`.
  * Override path, no root: MIUI's PowerKeeper receiver handles
    `com.xiaomi.joyose.OVERRIDE_GAME_FRESHRATE` with extras `override_pkg_name` / `override_freshrate`,
    and foreground selection consults `mPrivGames` before `mDefaultGameApp`.
    The doc's manual equivalent:
    `adb shell am broadcast -a com.xiaomi.joyose.OVERRIDE_GAME_FRESHRATE --es override_pkg_name <pkg> --ei override_freshrate 120`
  * Xposed modules (`HyperCeiler` `LockMaxFps`, `MIUIForceFPS`, `MIUIPerfSaver`) all hook
    `DisplayFrameSetting.setScreenEffect` — independent confirmation that this method is *the* cap.
* `ccch1mneyyy/dsh-Go` issue #125 (Redmi Turbo 4 Pro, HyperOS 3) reports the same class of problem and
  adds two app-side observations: HyperOS "often ignores `preferredDisplayModeId`" for third-party apps,
  and it **clears the request when the app goes to the background**, so re-request on
  `surfaceChanged`/`onWindowFocusChanged`/`onResume`; it also says Xiaomi's policy consults
  `android:appCategory` in the manifest.

What this means for us, precisely:

* The MIUI cap is a **backdoor/GameManager override**, so it would show up as a per-UID
  `FrameRateOverride` → EventThread dividing vsyncs, and as `mode override by backdoor: yes` /
  `primary range` in `dumpsys SurfaceFlinger --scheduler`.
* It is **not** fixed by `setFrameRate`, and not detectably absent because our layer dump says
  `requestedFrameRate 120 Hz` (that is our own vote being echoed back).
* The self-locking part is the dangerous one: at 33 fps the counter lands near 30, and if MIUI has a
  30 Hz bucket the cap can settle *below* what the app can do, which would look exactly like a
  permanent 2-vsync floor.

`E foxyz.leafbooru: FrameInsert open fail: No such file or directory` is consistent with this stack:
a Xiaomi display-feature/frame-insertion (MEMC) component failing to open something. It does not appear
in AOSP, and I found no public source for the string; treat it as evidence that the vendor display HAL
is active, not as a cause (§9).

### 1.5 AOSP side of the MIUI backdoor (verified, shows what to grep)

`SurfaceFlinger.cpp` transaction **1035** is the debug mode backdoor:

```
case 1035:
  // - (required) i32 mode id.
  // - (optional) i64 display id ...
  // - (optional) f min render rate ...
  // - (optional) f max render rate ...
```

and when it has been used the scheduler dump prints `debugDisplayModeSetByBackdoor`. While that flag is
set, SF also logs "ignore this request as mode is overridden by backdoor" for app mode requests. MIUI's
fork prints the same conceptual state as `mode override by backdoor: yes`, which is why that string is
worth grepping on-device.

---

## 2. Q2 — Adreno + Vulkan + wgpu: known cliffs

### 2.1 wgpu's own CPU cost is microseconds, so the 26 ms is not wgpu bookkeeping

`gfx-rs/wgpu#9937` ("Higher present wall time after upgrading from wgpu 29 to 30") measured, on a
desktop Vulkan driver, acquire 13.8 µs, encode+submit 51 µs, present 83 µs for a minimal
acquire→clear→submit→present loop. `#11101` (the fix for the regression that #9361 introduced) adds the
key sentence for us:

> "`Fifo` hides all of it because the vsync wait swallows it."

So: present blocking is expected with FIFO and impossible to read as CPU cost; with Mailbox the numbers
stay in the tens of µs. Either way **wgpu 29 → 30 is a tens-of-µs question, not a 26 ms one.** Round 1's
F4 (acquire-fence patch) was correctly deprioritised by the on-device A/B (no change).

`#10714` / `#10641` ("Only wait for the Vulkan acquire fence for FIFO on Windows") confirm the fence wait
is a latency fix aimed at FIFO stutter (`#8310`) and that in `Immediate`/`Mailbox` it "only adds
latency" — measured on AMD at 74 µs → 4.8 ms with 20 ms spikes. That is the only public number in the
wgpu tracker of acquire blocking in the milliseconds, and it is Windows/AMD, not Adreno.

### 2.2 The one Adreno-specific cliff with public numbers: buffer→image copies

`Queue::writeTexture` in wgpu 29 is **one staging buffer + one memcpy + one `copy_buffer_to_texture`
per call**. Verified in `wgpu-core-29.0.4/src/device/queue.rs:880,891`
(`StagingBuffer::new(&self.device, stage_size)` inside `write_texture`), and stated in
`gfx-rs/wgpu#9123` ("Speedup data uploads"):

> "`Queue.writeTexture`: `StagingBuffer` creation + `memcpy` + `copy_buffer_to_texture`"

`gpui_ce_wgpu` calls it once **per atlas tile**:
`gpui_ce_wgpu-0.3.0/src/wgpu_atlas.rs:308` (`upload_texture` pushes a `PendingUpload`) and `:319-345`
(`flush_uploads` loops and calls `queue.write_texture` per entry). A fling that brings in a screenful of
new glyphs and covers is therefore hundreds of `vkCreateBuffer` + copy + command-buffer operations.

Public confirmation on Adreno, from `Kopuz-org/kopuz` PR #874 (open, AI-authored, reviewed only by its
author — treat as a report, not a benchmark):

> "On Adreno every buffer-to-image copy allocates kernel memory, so the first frames of a fling, which
> bring in a screenful of new glyphs and covers, spent 20 to 50 ms uploading them. A vendored
> `gpui-pre-wgpu`, patched for the Android build only, batches each atlas texture's new tiles into one
> copy per frame, and row covers are decoded at the size they are drawn."

Their fix is `wgpu_atlas.rs` only: keep the atlas pixels on the CPU on Android and upload one bounding
rectangle per frame instead of one copy per glyph/image. The same PR also reports "scrolling holds 60 fps
on a mid-range phone" after lazy list building — the only public "GPUI on Android at 60" claim I found.

Caveat for us: their 20-50 ms was **CPU** in the draw. Our render thread is ~4 ms CPU, so either our
glyph set is stable (no uploads) or the cost is elsewhere. It still ranks as an experiment (§6, E9)
because it is cheap to instrument (log `pending_uploads.len()` per frame).

### 2.3 Things that are *not* the cliff here (checked, so nobody re-checks)

* **sRGB swapchain**: `gpui_ce_wgpu/src/wgpu_renderer/target.rs:26-40` prefers `Bgra8Unorm` then
  `Rgba8Unorm`, only then a non-sRGB fallback. On Adreno Vulkan that lands on `Bgra8Unorm`. Not an sRGB
  path.
* **Translucent swapchain**: `target.rs:70-76` picks `CompositeAlphaMode::Opaque` for a non-transparent
  window; the odd `clear_color(false) == TRANSPARENT` fallback on non-Windows/non-macOS (`target.rs:263`)
  is therefore ignored by the compositor when alpha mode is Opaque. Worth one `dumpsys` glance
  (`isOpaque`), not a rewrite.
* **MSAA/paths**: already forced to 1x on Android with no change (round 1 "What was tried"). The path
  target only exists when the scene paints paths (`frame.rs:108-111`), and the grid's rounded quads are
  quads.
* **Adreno-specific workarounds in wgpu**: `grep -ri adreno wgpu-hal-29.0.4/src` returns nothing. There
  is no known-in-tree Adreno present/swapchain quirk to inherit.
* **Large swapchain**: 1220×2712 with `minImageCount = desired_maximum_frame_latency + 1 = 3` is the
  same in 29 and 30 (round 1 §5). Nothing public says 3.3 MPix is a problem for Adreno 710 *by itself*.

**Public evidence is thin.** I searched the wgpu issue tracker for Adreno + fps/slow/stutter and found
driver-bug issues (`#10991` Adreno 5xx OpArrayLength, `#10979` Adreno 540), not frame-rate reports.
There is no published "Adreno 710 + wgpu presents at 30" issue. §6 is the fallback.

---

## 3. Q3 — GPUI/Zed on Android: any public frame-rate work?

* **Zed**: `zed-industries/zed#43207` ("gpui: On Android", closed) and `#61057` ("Add Android platform
  support and integration for GPUI", merged 2026-07). #61057's body is the unedited PR template — no
  measurements. There is no Zed Android benchmark.
* **longbridge/gpui-mobile**: `#11` "Pace frames to vsync and sleep between them" is the design now in
  `frame_pacer.rs`. Its measurements are idle CPU and fling delivery on an **API 34 emulator
  (lavapipe)** — no device fps. Its own text says the pre-PR loop drew "as fast as the CPU could lay it
  out" with Mailbox and "most of those frames were dropped by the compositor".
* **itsbalamurali/gpui-mobile**: `#83` "android: pass each touch's sample time to GPUI (fixes runaway
  flings on slow devices)" is **open**. Relevant because our 30 ms frames sit close to GPUI's 40 ms
  stopped-gap threshold; it is not an fps fix.
* **Kopuz PR #874** (§2.2): the only public Android GPU-cost work with numbers, plus "long pages build
  only what is near the screen, so scrolling holds 60 fps".
* **longbridge/gpui-kit#3310**: an on-device component sweep on Redroid/SwiftShader; explicitly "no
  performance claims".
* **Kopuz PR #874** also switched the surface from `Mailbox` to `Fifo` because "Mailbox drew whenever
  input dirtied the window, so on a 60 Hz panel a scroll's steps reached the screen unevenly" — i.e. the
  same Mailbox-vs-Fifo trade-off we A/B'd, with the opposite conclusion and no numbers either way.

Conclusion: **no fork reports a ~30 fps floor, and none publishes a 120 Hz device measurement.** We are
ahead of the public data; do not expect a ready-made fix from this ecosystem.

---

## 4. Q4 — Is there a documented ~30 fps floor from Android compositor pacing?

No floor at 30 exists in AOSP; what exists is **two-vsync quantisation**, which produces 30 from a 60 Hz
cadence, plus the override in §1.3 which produces whatever the override says.

### 4.1 Quantisation arithmetic (verified)

* The app's Choreographer vsync period is the display mode period. Frame times quantise to
  `V * ceil(D / V)` for period `V`, because SF latches at vsync and the producer only gets the buffer
  back on the frame after.
* At `V = 16.67 ms` (60 Hz): D just over 16.67 → 33.3 ms → **30 fps**, the classic floor.
* At `V = 8.33 ms` (120 Hz): D ∈ (8.33, 16.67] → 16.67 → 60 fps; D ∈ (16.67, 25] → 25 → 40 fps.
  Note 40, not 30: the 120 Hz grid gives 120/60/40/30/24, which is why the frame-pacing doc lists
  "120 FPS / 90 FPS / 60 FPS / 45 FPS / 40 FPS / 30 FPS" for a 60+90+120 device. 33.6 fps is not on
  that grid at all (see §0).

### 4.2 The app's deadline is shorter than the vsync (verified, AOSP defaults)

`Scheduler/VsyncConfiguration.cpp`:

* `constructOffsets()` switches to **high-fps offsets when `vsyncDuration < 15 ms`**, i.e. above 66 Hz.
* Defaults: `debug.sf.high_fps_late_app_phase_offset_ns` = 2 000 000 (2 ms) and
  `debug.sf.high_fps_late_sf_phase_offset_ns` = 1 000 000 (1 ms) — the high-fps pair; the normal-rate pair
  is `ro.surface_flinger.vsync_event_phase_offset_ns` = `vsync_sf_event_phase_offset_ns` = 1 ms
  (`sysprop::` in the ctor, defaults at `VsyncConfiguration.cpp:89-90`).
* `appOffsetToDuration(app, sf, V) = V + (sf - app)`.

At 120 Hz the app's work window is `8.33 + (1 - 2) = 7.33 ms` per 8.33 ms vsync (**88 %** of the
period). At 60 Hz it is `16.67 + (1 - 1) = 16.67 ms` (100 %). So on a 120 Hz panel a frame that takes
7.5 ms misses and lands at 16.67 ms — 60 fps — even though the CPU "has time". This is one documented
way to be stuck below 120 with fast frames; it cannot by itself produce 30.

### 4.3 Buffer count / BufferQueue

Android's frame-pacing guide states the queue is small and that over-submitting blocks the producer:

> "The display pipeline contains a queue of frames, typically of size 2, which fills up if the game is
> trying to present frames too quickly. With no more room in the queue, the game loop (or at least the
> rendering thread) is blocked by an OpenGL or Vulkan call."

Perfetto's FrameTimeline doc names the state and its effect: the app "keeps sending new frames to
SurfaceFlinger before the previous frame was even presented … all the frames will be presented at least
one vsync late no matter how quickly the app finishes its work" (`BufferStuffing`).

This matters because it means **the app can be slow without being CPU-busy**: if SF (or the GPU) cannot
retire frames, `get_current_texture()` blocks for the remainder of the frame. That is the shape of our
29.7 ms / 4 ms CPU measurements.

A `SurfaceView` layer is fed through `BLASTBufferQueue`, so every frame is also a surface transaction
that SF must apply before the buffer can be latched and later released. The consequence is the same as
above, one hop further upstream: a slow SF main thread (or a GPU-composited layer) stretches the time
between our `queueBuffer`/`present` and our next `acquireNextImage`, and that is what our render thread
would show as acquire time. (This paragraph is mechanism-level inference from the BLAST architecture and
the FrameTimeline `BufferStuffing` description; it is not a quoted measurement — E4/E5 are how to confirm
it here.)

### 4.4 What this predicts for us

If the panel really is at 120 Hz and our frame is 29.7 ms, the grid cannot produce 29.7; we are
free-running (consistent with the pacer's escape branch). The frame is therefore ~30 ms of
*acquire + GPU + present wall time*. Nothing in AOSP caps that at 30; something must be costing
~26 ms. §6 is designed to find which of the three it is: app GPU work, SF client composition, or buffer
starvation from a vendor override.

---

## 5. Q5 — Tools that actually attribute this, with exact commands

### 5.1 `dumpsys SurfaceFlinger` (Android 16 syntax, verified against `SurfaceFlinger.cpp:5660-5700`)

The dumper table is:

```
--comp-displays --display-id --displays --edid --events --frametimeline --frontend --hdrinfo
--hwclayers --latency --latency-clear --list --planner --scheduler --timestats --vsync --wide-color
```

The three that matter here:

* **`adb shell dumpsys SurfaceFlinger --latency`** with no argument prints **one number: the pacesetter
  vsync period in nanoseconds** (`SurfaceFlinger::dumpStats`: `StringAppendF("%" PRId64 "\n",
  mScheduler->getPacesetterVsyncPeriod().ns())`). 8 333 333 = 120 Hz, 16 666 667 = 60 Hz,
  20 000 000 = 50 Hz, 33 333 333 = 30 Hz. **This is the single cheapest and most decisive check on the
  whole list** — it is the compositor's actual pace, independent of our votes and of the pacer.
* **`adb shell dumpsys SurfaceFlinger --list`** lists one debug string per layer, then
  **`adb shell dumpsys SurfaceFlinger --latency "<exact layer name>"`** prints, per frame, three
  tab-separated int64 (`Layer::dumpFrameStats`: desired present, actual present, frame ready; Android 16
  uses the non-deprecated `FrameStats` path). The match is `layer->getName() == name` — strict equality,
  and `--list` goes through the front-end layer handles while `--latency` goes through the legacy
  `Layer` objects, so the strings are not guaranteed to be byte-identical. If `--latency <name>` prints
  nothing, take the `name` field from the full `dumpsys SurfaceFlinger` layer dump instead; the
  SurfaceView's is typically `SurfaceView[dev.foxyz.leafbooru/.LeafbooruActivity](BLAST)#0`.
  `--latency-clear [name]` resets it.
* **`adb shell dumpsys SurfaceFlinger --frametimeline -jank`** (`FrameTimeline::parseArgs` accepts
  `-jank` and `-all`) gives the jank classification: `AppDeadlineMissed`, `BufferStuffing`,
  `SurfaceFlingerCpuDeadlineMissed`, `SurfaceFlingerGpuDeadlineMissed`, `DisplayHAL`, `PredictionError`.
  This is what distinguishes "our frame is late" from "SF could not composite it".
* **`adb shell dumpsys SurfaceFlinger --scheduler`** dumps the refresh-rate selector: layer votes, the
  chosen mode, `debugDisplayModeSetByBackdoor`, and (on MIUI) the `primary range` /
  `mode override by backdoor` strings.
* **`adb shell dumpsys SurfaceFlinger --vsync`** prints the phase offsets currently in force
  (`sfWorkDuration` / `appWorkDuration` per config) — the practical check on §4.2.
* **`adb shell dumpsys SurfaceFlinger --displays`** prints the active mode id and vsync period.

`adb shell dumpsys gfxinfo <pkg>` is **not** usable here: it reports HWUI's `HardwareRenderer` frame
stats, and a native Vulkan swapchain never enters that path. Expect "no renderer" / empty frame data.
Same for `gfxinfo framestats`.

### 5.2 Perfetto (Android 16)

Config fragments that exist (verified in `perfetto.dev/docs/data-sources/gpu` and `.../frametimeline`):

```protobuf
data_sources { config { name: "linux.ftrace"
  ftrace_config { ftrace_events: "power/gpu_frequency" } } }
data_sources { config { name: "gpu.counters"
  gpu_counter_config { counter_period_ns: 1000000 counter_names: "*" } } }
data_sources { config { name: "android.power" } }   // energy counters
```

* Adreno producers register suffixed data sources (`gpu.counters.adreno` is the name used in Perfetto's
  own docs). If the device exposes it, `counter_names: "*"` enumerates the available counters
  (frequency, busy %, etc.) — no AGI needed.
* `power/gpu_frequency` is the vendor-neutral GPU clock track and exists wherever devfreq does.
* **`gpu.workperiod` does not exist** as a Perfetto data source (zero hits in the docs or the perfetto
  tree; the GPU doc lists `gpu.counters`, `gpu.renderstages`, `vulkan.memory_tracker`, `gpu.log`,
  `linux.ftrace`). `gpu.renderstages` is documented against **Mali** (`gpu.renderstages.mali`); there is
  no Adreno equivalent. On Adreno, per-submission stage timing means AGI (§5.3).
* FrameTimeline tracks need no config: with `atrace` categories `gfx`/`view` (Perfetto's "Android app"
  preset) you get the app's Expected/Actual timeline and SF's, with the jank type per frame.

### 5.3 AGI (Android GPU Inspector)

`developer.android.com/agi/start`: the app must be **debuggable**; for native Vulkan AGI injects its own
Vulkan layer via

```
adb shell settings put global enable_gpu_debug_layers 1
adb shell settings put global gpu_debug_app <pkg>
adb shell settings put global gpu_debug_layer_app com.google.android.gapid.<abi>
adb shell settings put global gpu_debug_layers VK_LAYER_KHRONOS_validation
```

That is heavier than Perfetto and perturbs timing (validation layer), but it is the only route to
per-draw/per-submission GPU counters on Adreno. Use it to answer "which of our draws costs the 26 ms",
not "what is the fps".

### 5.4 MIUI logcat (§1.4)

```
adb logcat -s DisplayFrameSetting DisplayFeatureHal RefreshRateConfigs SurfaceFlinger
```

during a scroll. Look for `get frame stat: N`, `Smtfps app set input_fps(N)`, `really set fps(N)`,
`TouchBoost - choose N`. If `input_fps`/`really set fps` never exceeds 60 while scrolling, the cap is
above the app and MIUI is deciding for us.

### 5.5 SurfaceFlinger debug props — what is and is not worth setting

There are real props, but they change *SF's phase offsets*, not the app's throughput, and on a retail
HyperOS build `setprop` of `debug.sf.*` will be refused (not a `ro.debuggable` build):

```
debug.sf.early_phase_offset_ns                 debug.sf.early_app_phase_offset_ns
debug.sf.early_gl_phase_offset_ns              debug.sf.early_gl_app_phase_offset_ns
debug.sf.high_fps_late_app_phase_offset_ns     debug.sf.high_fps_late_sf_phase_offset_ns
debug.sf.high_fps_early_app_phase_offset_ns    debug.sf.high_fps_early_phase_offset_ns
debug.sf.phase_offset_threshold_for_next_vsync_ns
debug.sf.hwc.min.duration
```

(`Scheduler/VsyncConfiguration.cpp:88-108`.) `debug.hwui.*` is irrelevant — HWUI does not draw this
surface. I found no documented `vendor.debug.*` knob for Adreno Vulkan; the vendor path is
`gpu.counters.adreno`/AGI, not properties. Setting phase offsets is a good way to *make things worse*
and a poor way to diagnose; skip unless §5.1 shows a deadline problem.

---

## 6. Experiments, ranked cheap → expensive, with the signal each one gives

Cost is "what it takes to get an answer", not "how interesting". "E1-E3" need no build.

| # | Experiment | Cost | What it separates | Expected signal / decision rule |
|---|---|---|---|---|
| E1 | `adb shell dumpsys SurfaceFlinger --latency` (no arg) + `--scheduler` + `--displays` during a scroll | minutes, no build | **Is the compositor actually pacing at 120?** Is a vendor backdoor in force? | 8 333 333 → panel fine, go to E4. 16.6 ms → 60 cap → §1.4 path. 20 ms/33.3 ms → MIUI bucket. `mode override by backdoor: yes` or a `primary range` below 120 → MIUI cap, stop chasing our renderer. |
| E2 | `adb logcat -s DisplayFrameSetting DisplayFeatureHal RefreshRateConfigs` while scrolling; optional `am broadcast -a com.xiaomi.joyose.OVERRIDE_GAME_FRESHRATE --es override_pkg_name dev.foxyz.leafbooru --ei override_freshrate 120` | minutes, no build, reversible | Whether MIUI's Smtfps is counting us and at what rate; whether the override lifts it | `input_fps`/`really set fps` = 120 but fps unchanged → MIUI is not the limiter. Broadcast raises the panel *and* fps → it was. Broadcast does nothing → not whitelisted/cap not ours. |
| E3 | Read Adreno clocks during a scroll: `cat /sys/class/kgsl/kgsl-3d0/devfreq/cur_freq`, `.../gpu_busy_percentage`, `.../gpuclk` (names vary; `ls` first), or a 15 s Perfetto trace with `power/gpu_frequency` | minutes, no build | **GPU clock ceiling / GPU saturation** | Clock pinned at min (≈200 MHz class) while busy ≈100 % → the frame is GPU-bound *because of OPP*, and the fix is a power/perf hint, not the renderer. Clock high and busy low → GPU idle, we are blocked elsewhere → E4. |
| E4 | One build, behind an env var: per-frame histogram (p50/p95/max), `AChoreographer` `frameTimeNanos` deltas (currently discarded), and wall time of `get_current_texture` / `submit` / `present` | ~1 build, no behaviour change | **Where the 26 ms is**: acquire (GPU/SF backpressure) vs submit vs present | acquire ≈ 26 ms → frames are retired slowly = GPU work or SF composition (E5/E7/E8). acquire ≈ 0 and present ≈ 26 ms → swapchain pacing/depth. submit ≈ 26 ms → CPU/validation inside wgpu. Bimodal 16.7/33.3 histogram → quantisation after all (§4.1). |
| E5 | `dumpsys SurfaceFlinger --frametimeline -jank` during the same scroll | minutes, needs E4 to correlate | Who is late: app, SF CPU, SF GPU, HWC | `AppDeadlineMissed` → our frame. `SurfaceFlingerGpuDeadlineMissed` → **client composition**; then look at layer composition type in the layer dump (Device vs Client) and at the layer's buffer format/alpha. `BufferStuffing` → we present faster than SF retires. |
| E6 | Present mode `Immediate` (wgpu `PresentMode::Immediate`, already offered by most Vulkan drivers; `AutoNoVsync` also selects Mailbox) then `Fifo` then `Mailbox`, reading frame timestamps in the same build as E4 | 1 build + 3 runs | Whether any vsync gate is involved at all | Immediate ≫ 33 fps → something is gating on vsync (E1/E2 matter). Immediate ≈ 33 → no gate; it is per-frame work, go to E7/E8/E9. (Round 1 tried Fifo vs Mailbox only; `Immediate` was not tried.) |
| E7 | Render scale 0.5 (surface 610×1356) via the scale factor passed to the host | 1 build + 1 run | **Fill-rate vs fixed cost** | Time scales ~4x with pixels → fill/blending/composition bound (E5, and check overdraw). Time barely moves → fixed per-frame cost (pacing, uploads, per-draw overhead) → E8/E9. |
| E8 | Draw only one fullscreen textured quad (temporary `if env` path in the shell) | 1 build | The pipeline's GPU ceiling with the same swapchain | Still ~30 ms → not scene content; it is present/composition/pacing. ~3 ms → scene content; bisect with E9. |
| E9 | Disable the per-tile canvas overlay and glyph runs (`paint_tile_overlay` / badge text) | 1 build | Glyph atlas + sprite count + DOM of the overlay | Linear drop with sprite count → per-sprite cost (draw calls/instances). No drop → keep them; the cost is images/rounded clips. |
| E10 | Log `pending_uploads.len()` in `gpui_atlas.rs::flush_uploads`; if non-trivial, batch per atlas texture per frame (Kopuz pattern, `wgpu_atlas.rs:319-345`) | 1 build, small patch | Adreno buffer→image copy cliff (§2.2) | Hundreds of copies/frame and a matching CPU spike → patch and re-measure. Zero/one copy → not it. |
| E11 | Remove `overflow_hidden` + `rounded_*` from tiles (square, no clip) to see whether a path/mask target is in play | 1 build | Path target / clip masks | Only worth it if E8 says scene content; round 1's 1x-MSAA test already argued against this. |
| E12 | wgpu 30 / fence-free acquire, `desired_maximum_frame_latency` 1 vs 2 | already tried (no change) | — | Do not re-run; `#9937`/`#11101` bound the effect at tens of µs. |

Ordering recommendation: **E1 + E2 + E3 in one sitting (no build)**, then E4 (one build) which is the
pivot; E5/E6 reuse the same binary if E4's timings are logged with the mode selected by an env var.
Do not spend a build on E10-E12 before E4 exists — they are guesses about a number we have not seen.

### 6.1 Why E1 comes first even though it looks trivial

Every hypothesis in this document has a different *owner*:
MIUI (E1/E2), the GPU (E3/E7/E8), SF composition (E5), or our own renderer (E8-E10). The single
`--latency` number tells us which owner to argue with, and it costs one command. In particular it is the
only check that is not fooled by our own pacer free-running (§0) or by our own layer's
`requestedFrameRate` vote being echoed back at us in the dumps.

---

## 7. Concrete reading of the current numbers

Given 29.7 ms/frame, ~4 ms render-thread CPU, 3 swapchain images, Mailbox, no decode, and the content
sensitivity (20 plain tiles 41-54 fps; 12-20 image tiles + overlays ~33):

1. The frame is not CPU-bound and not vsync-quantised (§0, §4.4). Something retires frames at ~30 ms.
2. Content sensitivity means it scales with **draw/upload/coverage**, not with wall-clock housekeeping.
   That points at GPU work or at SF's per-frame composition of a bigger surface, not at the pacer.
3. The two cheapest discriminators are the Adreno clock/busy read (E3) and the acquire-time measurement
   (E4). If the GPU sits at a low OPP with high busy %, the "content" scaling is real work amplified by
   a low clock, and the lever is a platform performance hint, not fewer draw calls.
4. If E1 shows a 60 Hz pace or a MIUI `primary range` below 120, none of the renderer work matters until
   that is lifted — and the current pacer makes that state invisible in the fps counter, which is
   exactly how a week can be spent optimising the wrong layer.

---

## 8. Source list

AOSP (fetched from `android.googlesource.com`, `refs/heads/main`, `?format=TEXT`):

* `frameworks/base/core/java/android/view/Surface.java` — `setFrameRate` javadoc and `nativeSetFrameRate`.
* `frameworks/base/core/java/android/view/SurfaceControl.java` — `Transaction.setFrameRate` javadoc.
* `frameworks/base/core/java/android/view/SurfaceView.java`, `View.java` — no `setFrameRate`; frame-rate
  plumbing is HWUI-side.
* `frameworks/native/services/surfaceflinger/SurfaceFlinger.cpp` — dumpsys table, `dumpStats`
  (pacesetter period), transaction 1035, `debugDisplayModeSetByBackdoor`, "ignore this request as mode
  is overridden by backdoor".
* `.../Layer.cpp` — `dumpFrameStats` (desired/actual/ready triplets).
* `.../Scheduler/LayerHistory.cpp` — vote priority (game override > setFrameRate > game default).
* `.../Scheduler/FrameRateOverrideMappings.cpp` — backdoor / GameManager / content override sources.
* `.../Scheduler/EventThread.cpp:672` — `vsync.count % vsyncPeriod(...) == 0`.
* `.../Scheduler/VsyncConfiguration.cpp` — high-fps offsets (2 ms app / 1 ms SF) and `debug.sf.*` names.
* `.../Scheduler/LayerInfo.cpp` — frame-time heuristic.
* `.../FrameTimeline/FrameTimeline.cpp` — `parseArgs` (`-jank`, `-all`).

Android developer docs:

* Frame rate guide — `developer.android.com/guide/topics/media/frame-rate`.
* Frame pacing guide — `developer.android.com/games/sdk/frame-pacing` (queue "typically of size 2";
  valid paces 120/90/60/45/40/30).
* High refresh rate rendering (2020) — `android-developers.googleblog.com/2020/04/high-refresh-rate-rendering-on-android.html`
  (`VkPresentTimesInfoGOOGLE`, "deepen the pipeline by a few frames").
* `View.setRequestedFrameRate` (API 35) — `developer.android.com/reference/android/view/View`.
* ADPF — `developer.android.com/games/optimize/adpf`; AGI — `developer.android.com/agi/start`.

Perfetto:

* `perfetto.dev/docs/data-sources/gpu` — `gpu.counters`, `gpu.counters.adreno`, `gpu.renderstages` (Mali),
  `power/gpu_frequency`.
* `perfetto.dev/docs/data-sources/frametimeline` — jank classes, BufferStuffing.

GitHub:

* `gfx-rs/wgpu` #9937 (present µs, 29 vs 30), #11101 ("Fifo hides all of it…"), #10714/#10641
  (acquire fence, FIFO/Windows), #8769, #9123 (`writeTexture` = staging + copy).
* `longbridge/gpui-mobile` #11 (pacer; emulator-only numbers), `itsbalamurali/gpui-mobile` #83 (open).
* `zed-industries/zed` #61057, #43207.
* `Kopuz-org/kopuz` PR #874 and `spikes/gpui-mobile/vendor/gpui-pre-wgpu/PATCHES.md` (Adreno
  buffer→image copy cost, atlas batching, "60 fps").
* `davidgms/gbee-emulator` `docs/research/miui-smart-refresh.html`; `mbcat456/Roblox-Android-120fps-patcher`
  `docs/20_MIUI_REFRESH_OVERRIDE.md`; `ccch1mneyyy/dsh-Go` #125; `ReChronoRain/HyperCeiler`
  `LockMaxFps.kt`; `yujincheng08/MIUIForceFPS`.

Repo code:

* `android/gradle/app/src/main/java/dev/foxyz/leafbooru/LeafbooruActivity.java:99-112`.
* `vendor/gpui_ce_mobile/src/frame_pacer.rs:88-110` (free-run escape), `:116` (`pipeline`).
* `vendor/gpui_ce_mobile/src/android/frame_source.rs:75` (`refresh_interval`), `display.rs:253`.
* `gpui_ce_wgpu-0.3.0/src/wgpu_atlas.rs:308,319-345`; `wgpu_renderer/target.rs:26-40,70-76,263`.
* `wgpu-core-29.0.4/src/device/queue.rs:880,891` (staging buffer per `write_texture`).

---

## 9. Verified / unverified

| Claim | Status |
|---|---|
| `setFrameRate` never throttles the app; it only picks a display mode | verified (AOSP javadoc) |
| `SurfaceView.setFrameRate` does not exist; `View.setRequestedFrameRate` is API 35/HWUI | verified (AOSP source + reference) |
| A per-UID frame-rate override outranks the app's `setFrameRate` vote | verified (`LayerHistory.cpp:300-360`) |
| Overrides are enforced by dividing vsyncs per connection | verified (`EventThread.cpp:672`) |
| `dumpsys SurfaceFlinger --latency` with no arg prints the pacesetter vsync period | verified (`SurfaceFlinger::dumpStats`) |
| `--frametimeline` / `-jank` / `-all`, `--scheduler`, `--vsync`, `--list` flags | verified (dumper table) |
| At 120 Hz the app's window is ~7.33 ms of 8.33 ms (AOSP defaults) | verified (`VsyncConfiguration.cpp`); vendor may differ |
| Android frame queue is "typically of size 2"; buffer stuffing = all frames one vsync late | verified (docs) |
| 33.6 fps is not a vsync-locked pace on a 120 Hz panel | verified against the documented pace list; free-run inference (§0) |
| wgpu present/acquire CPU cost is tens of µs | verified (#9937, #11101) — desktop, not Adreno |
| wgpu 29 `write_texture` allocates one staging buffer per call | verified (`wgpu-core-29.0.4`) |
| `gpui_ce_wgpu` uploads one atlas tile per `write_texture` | verified (`wgpu_atlas.rs:319-345`) |
| Adreno charges kernel-memory allocation per buffer→image copy (20-50 ms per fling frame) | **unverified** — one AI-authored PR (#874), no device log |
| MIUI `powerkeeper`/`DisplayFrameSetting.setScreenEffect` is the per-app fps cap | **unverified on this device** — community decompile (two independent write-ups + three Xposed modules) |
| MIUI `DisplayFeatureHal` counts app frames and self-locks the cap | **unverified** — one write-up, MIUI 14 |
| `com.xiaomi.joyose.OVERRIDE_GAME_FRESHRATE` broadcast works on HyperOS 3 / this phone | **unverified** — MIUI 12-era doc; may need a permission |
| `FrameInsert open fail` comes from a Xiaomi frame-insertion service | **unverified** — no public source; only that the string is absent from AOSP |
| GPUI CE can hold 120 fps on this device | **unknown** — no public report at any model/refresh rate |

## Measured on device (same day): present is the whole cost

Per-frame phases instrumented in `gpui_ce_wgpu` (`draw phases` log) during
continuous scrolling at 1220×2712:

```
frames=64  acquire=0.1ms  render=1.9ms  present=26.5ms
frames=66  acquire=0.1ms  render=1.0ms  present=26.4ms
```

`render` is encode+submit, so the frame time is the GPU work + swapchain
present wait, not UI layout.

A/B by swapchain size (temporary hack, reverted because it changes the logical
viewport unless the scale factor is compensated):

| Swapchain | present | frames/2 s |
|---|---|---|
| 1220×2712 | 26 ms | ~66 (33 fps) |
| 610×1356 | 1–2 ms | ~230 (115 fps) |

Quartering the pixels cut present by ~17×, so the full-resolution path is
strongly GPU/present-bound rather than a fixed compositor cadence. Also tried
with no effect: layer frame-rate transaction (`SurfaceControl.Transaction
.setFrameRate(120, FIXED_SOURCE)`, layer still reports 120), swapchain latency
1 vs 2, Mailbox present mode, 1× MSAA.

Conclusion: a real render-scale path (draw to a smaller offscreen target and
upscale into the full-size swapchain, with the window scale compensated so
layout is unchanged) is the remaining practical lever. The naive swapchain
shrink is not viable: it changes the logical viewport and the UI scales up.
