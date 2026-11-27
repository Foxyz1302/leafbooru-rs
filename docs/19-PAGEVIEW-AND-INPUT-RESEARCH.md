# 19 — PageView, scroll-input ownership, and full-resolution image sampling

Date: 2026-11-27. Read-only research. No project code changed, no app launched, no
`adb`/device interaction. Branch: `android-renderer-perf`.

Subject: the Android detail shell in `gpui/src/lib.rs` (`leafbooru-gpui` on gpui-ce 0.3.0 +
`gpui_ce_mobile` 0.3.0 + the vendored `vendor/gpui_ce_wgpu`). Three concrete defects:

1. the horizontal pager does not behave like Flutter's `PageView`;
2. a detail-page fling keeps running after Back and scrolls the grid;
3. a 4K full image does not reach 120 fps.

Predecessors: `docs/17-IMPELLER-SKIA-VULKAN.md`, `docs/18-ANDROID-PERF-FINDINGS.md`.

Registry paths below are abbreviated as `.../gpui-ce-0.3.0/...`; the real directory is
`~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/`. Local research clones are under
`/home/foxyz/.claude/jobs/f0465b75/tmp/research/`.

---

## 0. Executive summary

**1. The pager.** Flutter's `PageView` is not "a strip offset plus a ±1 spring". It is a
scroll position with a **continuous pixel coordinate** (`_PagePosition.getPageFromPixels`,
`page_view.dart:401-414`), a drag that applies **incremental deltas** to that coordinate
(`ScrollPositionWithSingleContext.applyUserOffset`, `scroll_position_with_single_context.dart:128-132`),
and a release that selects `round(page ± 0.5)` by release velocity and springs to it with the
release velocity as the spring's initial velocity (`PageScrollPhysics._getTargetPixels` /
`createBallisticSimulation`, `page_view.dart:606-636`). A new drag calls `beginActivity(DragScrollActivity)`,
which disposes the ballistic simulation and starts from the *current* pixels
(`scroll_position_with_single_context.dart:264-276`, `114-131`). The current Rust implementation
models a *discrete* transition (`from_index`, `to`, `dx`, `drag_dx`, `grabbed`) instead of a
coordinate, which directly causes every reported symptom (§4.3).

What gpui-ce gives us is enough, but not via `ScrollWheelEvent` deltas: gpui-ce 0.3 can deliver
**raw touch drags** (`TouchDragEvent`) to a window listener that claims the touch with
`window.prevent_default()` (`gestures.rs:438-462`, `1025-1058`; `window.rs:7605-7610`, `7653-7662`).
A claimed
touch never becomes a pan, so there is **no platform fling momentum** for pager gestures, tracking
is 1:1, and touch-down can stop an in-flight spring immediately (Flutter's `hold`). The existing
`ScrollWheelEvent` path cannot see touch-down, has no velocity, and starts a platform momentum
that we cannot cancel.

**2. The leak.** The platform recognizer runs its own post-release fling and dispatches each step at
the gesture's **start position** (`gestures.rs:636-640`, `914-921`, `1067-1101`); the dispatcher
sets `window.mouse_position` to that position and re-hit-tests (`window.rs:7641-7645`, `7728-7741`).
While detail is up, its `.occlude()` hitbox makes `HitTest` stop, so the grid is not scrollable
(`window.rs:924-986`, `div.rs:1654-1656`); after `close_detail` the grid repaints and the still-running
momentum reaches it. Hardware Back is a **key** (AKEYCODE_BACK → `"escape"`,
`gpui_ce_mobile/src/android/keyboard.rs:300`), so it neither cancels momentum nor counts as a touch.
The clean fix is a tiny gpui-ce API to take the recognizer's momentum; the no-fork fix is a short
root capture guard using `cx.stop_propagation()`.

**3. The 4K image.** Today three independent facts disable texture filtering beyond bilinear:
the atlas creates every texture with `mip_level_count: 1` (`vendor/gpui_ce_wgpu/src/wgpu_atlas.rs:271-284`),
the shared sampler never sets `mipmap_filter` (`.../wgpu_renderer/resources.rs:107-116`), and the
sprite fragment samples **explicit level 0** (`texture_sample_level(..., 0.0)`,
`.../gpui_ce_render-0.3.0/src/shaders/sprites.rs:213-215`). Flutter does the opposite: Impeller
generates a full mip chain for every decoded image (`image_decoder_impeller.cc:493-534`), and the
`Image` widget's default `FilterQuality.medium` means mipmap-linear sampling
(`image.dart:389`, `skia_conversions.cc:24-45`).

But the strongest evidence is in our own reference app: its pager does **not** show the native
image. `_mediaPage` passes `zoomable: false` (`Flutter/leafbooru/lib/post_view.dart:1057`), which
decodes the file at **screen size** (`ResizeImage(..., width: screen.width, height: screen.height,
policy: fit)`, `post_view.dart:1455-1466`); the full-resolution decode happens only when the zoom
view is opened (`post_view.dart:1055`). That is why Flutter reaches 120 fps on 4K files: the pager
samples a ~1220×686 texture 1:1, not a 3840×2160 one minified 3×. The cheapest correct fix is to
copy that two-tier strategy, not to add mips. Mips are the fallback for "the page itself must keep
the native texture", and they additionally require a `gpui_ce_render` shader patch.

Recommendations in one line each:

- **D1** Replace the detail strip state with a continuous `page: f32` driven by a claimed
  `TouchDragEvent`; release via Flutter's `_getTargetPixels` math; settle with
  `SpringConfig::step` using the release velocity; render a window of pages anchored at
  `floor(page)`.
- **D2** Add `Window::cancel_touch_momentum()` (≈5 lines in gpui-ce) and call it from
  `close_detail`; ship the root capture guard as the interim.
- **D3** Decode `Full` at screen size for the page (reuse `downscale_media`, new cache tier), keep
  the native file, decode native on zoom. Only if native-on-page is a hard requirement: mip
  chains on dedicated textures **and** a sprite-shader LOD change.

---

## 1. Method and sources

- Flutter framework read from `raw.githubusercontent.com/flutter/flutter/master/packages/flutter/lib/src/...`
  (`page_view.dart`, `page_scroll_physics` is folded into `page_view.dart` in current master,
  `scroll_physics.dart`, `scroll_position.dart`, `scroll_position_with_single_context.dart`,
  `scroll_activity.dart`, `scrollable.dart`, `gestures/recognizer.dart`,
  `gestures/velocity_tracker.dart`, `gestures/constants.dart`, `widgets/image.dart`).
- Flutter engine/Impeller read from `.../master/engine/src/flutter/...`
  (`impeller/display_list/skia_conversions.cc`, `impeller/core/sampler_descriptor.h`,
  `impeller/entity/contents/texture_contents.cc`, `impeller/display_list/dl_sampling_options.h`,
  `lib/ui/painting/image_decoder_impeller.cc`, `lib/ui/painting/image_decoder_skia.cc`,
  `lib/ui/painting.dart`).
- Skia read from `raw.githubusercontent.com/google/skia/main/include/core/SkImage.h`,
  `SkSamplingOptions.h`.
- gpui-ce 0.3.0 from the registry; gpui-ce `main` from the local clone
  (`/home/foxyz/.claude/jobs/f0465b75/tmp/research/gpui-ce-main`) to check whether the gesture API
  changed.
- `gpui_ce_mobile` 0.3.0 (registry and the vendored copy in `vendor/gpui_ce_mobile`).
- Longbridge `gpui-component` 0.11.0 (registry) and the local `gpui-kit` clone
  (`.../research/gpui-kit/crates/component/src/carousel/`); the four carousel files are
  byte-identical between the two trees (verified with `diff -q`).
- `gpui-base` 0.11.0 (registry) — `scroll_bounce.rs`, `scrollable_mask.rs`, `overscroll.rs`.
- The Flutter baseline app `Flutter/leafbooru` and the widget package `Flutter/leaf_widgets`.
- Our tree: `gpui/src/lib.rs`, `core/src/state.rs`, `vendor/gpui_ce_wgpu/src/wgpu_atlas.rs`,
  `.../wgpu_renderer/resources.rs`, `drawing.rs`, `filters.rs`.

No device measurement was made for this document; everything about this phone's GPU is either a
code-derived model or marked unverified.

---

## 2. Verified / unverified

| Claim | Status |
|---|---|
| Flutter keeps one continuous scroll offset; `page = pixels / viewport` (`_PagePosition.getPageFromPixels` / `getPixelsFromPage`) | **verified** — `page_view.dart:401-414` |
| A drag applies each `DragUpdateDetails.primaryDelta` incrementally: `setPixels(pixels - physics.applyPhysicsToUserOffset(...))` | **verified** — `scroll_position_with_single_context.dart:128-132`, `scroll_activity.dart:395-415` |
| With the Android default `ClampingScrollPhysics`, drag/ballistic offsets are clamped, and extra travel is discarded (reversal responds immediately) | **verified** — `scroll_physics.dart:976-1018`, `scroll_position.dart:366-401` |
| Release target = `round(page − 0.5)` if scroll velocity < −tolerance, `round(page + 0.5)` if > +tolerance, else `round(page)` | **verified** — `PageScrollPhysics._getTargetPixels`, `page_view.dart:606-614` |
| `tolerance.velocity = 1 / (0.050 × devicePixelRatio)` logical px/s (≈7.6 px/s on this 2.625 dpr phone) | **verified** — `scroll_physics.dart:462-468` |
| The release spring starts at the release position with the **release velocity** (`ScrollSpringSimulation(spring, pixels, target, velocity)`) | **verified** — `page_view.dart:626-633` |
| Default scroll spring: mass 0.5, stiffness 100, damping ratio 1.1 | **verified** — `scroll_physics.dart:434-438` |
| At the list ends, `PageScrollPhysics` defers to `ClampingScrollPhysics`, which returns `null` for outward motion at the edge → no snap, no motion | **verified** — `page_view.dart:617-623`, `scroll_physics.dart:1040-1048` |
| A new drag during a ballistic: `ScrollPositionWithSingleContext::drag` → `beginActivity(DragScrollActivity)` disposes the old simulation and starts from the current pixels | **verified** — `scroll_position_with_single_context.dart:264-276`, `114-131`; `scroll_position.dart:1015-1040` |
| On pointer **down** (before slop), `Scrollable` calls `position.hold()`, which stops the ballistic immediately and remembers its velocity; `drag()` then carries momentum per the physics (0 on Android) | **verified** — `scrollable.dart:864-881`, `scroll_position_with_single_context.dart:252-259`, `scroll_physics.dart:497-505` |
| `Scrollable.dragStartBehavior` defaults to `start`: the pre-slop travel is not applied to the offset | **verified** — `scrollable.dart:131`, `275-295`; `gestures/recognizer.dart:48-56` |
| Flutter's velocity estimate uses a 100 ms horizon, 20 samples, 40 ms "assume stopped", least-squares (quadratic) fit, min 3 samples | **verified** — `gestures/velocity_tracker.dart:142-145`, `179-240` |
| `kMinFlingVelocity = 50`, `kMaxFlingVelocity = 8000`, `kTouchSlop = 18` logical px | **verified** — `gestures/constants.dart:65,90,95` |
| gpui-ce 0.3 turns a touch pan into `ScrollWheelEvent`s with `Started`/`Moved`/`Ended` (`Cancelled`), axis-locked at the first movement past `touch_slop`, **no velocity field** | **verified** — `gestures.rs:10-13`, `720-802`, `interactive.rs:616-638` |
| gpui-ce 0.3 runs its own post-release momentum and dispatches each step at the gesture's start position | **verified** — `gestures.rs:636-648`, `1067-1101`; `window.rs:7639-7645` |
| Momentum duration on Android is the `SplineOverScroller` friction curve; at the 8000 px/s cap ≈2.6 s (the platform's `FlingGuard` conservatively assumes 4 s) | **verified in code** — `gestures.rs:252-273`; `gpui_ce_mobile/src/fling_guard.rs:38-40`; not measured on device |
| A new raw touch cancels momentum (recognizer `Started` takes it; the Android platform also relays a synthetic contact) | **verified** — `gestures.rs:674-684`; `gpui_ce_mobile/src/fling_guard.rs:92-105`; `android/window.rs:1768-1806` |
| Hardware Back is delivered as the key `"escape"`, not as a touch | **verified** — `gpui_ce_mobile/src/android/keyboard.rs:300` |
| gpui-ce 0.3 can offer a raw `TouchDragEvent` at touch-down; a listener that calls `window.prevent_default()` claims it (no tap/pan/momentum afterwards) | **verified** — `gestures.rs:438-462`; `window.rs:7605-7610`, `7653-7662` |
| A window-level capture listener that calls `cx.stop_propagation()` prevents later bubble scroll listeners (the grid/sheet scrollers) from receiving the event | **verified** — `window.rs:7752-7773`; `app.rs:3318-3325`; `div.rs:4336-4399` |
| While detail is painted, its `.occlude()` (`BlockMouse`) removes the grid from the scroll path | **verified** — `window.rs:954-986`, `1182-1217`; `div.rs:940-941`, `1654-1656`; app `lib.rs:6083-6098` |
| After `close_detail` the grid repaints and its scroll hitbox is again in `iter_scrollable` | **verified by code path** — `window.rs:7738`, `984-986`; app `lib.rs:2189-2218`, `4570-4578` |
| Impeller generates a full mip chain for every decoded image (unless it was resized, in which case the resized texture gets the chain) | **verified** — `image_decoder_impeller.cc:493-534`, `537-563` |
| Flutter's `Image` widget defaults to `FilterQuality.medium`; medium is documented as mipmap-based; Impeller maps `DlImageSampling::kMipmapLinear` to `mip_filter = kLinear` | **verified** — `widgets/image.dart:389`; `lib/ui/painting.dart:1035-1065`; `skia_conversions.cc:38-43` |
| The reference Flutter app decodes the pager image at screen size and decodes the native file only for the zoom view | **verified** — `post_view.dart:1455-1466`, `1055-1057` |
| Our atlas creates all textures with `mip_level_count: 1`; the sampler sets only `min_filter`/`mag_filter`; the sprite fragment samples explicit level 0 | **verified** — `wgpu_atlas.rs:271-284`; `resources.rs:107-116`; `gpui_ce_render-0.3.0/src/shaders/sprites.rs:213-215` |
| wgpu 29 exposes `mipmap_filter`, `lod_min_clamp`, `lod_max_clamp`, per-level `TextureViewDescriptor`, and `TextureDescriptor.mip_level_count` | **verified** — `wgpu-types-29.0.4/src/texture.rs:450-482`, `640-705` |
| Sampling a 3840-wide texture at 1220 px without mips is the cause of the 4K detail slowdown | **unverified** — plausible and consistent with `docs/18`, but not measured per image |
| A fixed `lod_min_clamp` sampler clamp applies to explicit-LOD samples on Adreno's Vulkan driver | **unverified on device** (spec-level: Vulkan clamps the LOD to `[minLod,maxLod]`; not tested here) |
| Claiming `TouchDrag` in the media area works on this Android build | **unverified in our app** — the framework path exists and is used by GPUI's own tests; not exercised by leafbooru yet |
| Mipmapped sampling improves 4K detail fps by a specific amount | **unverified** — no device A/B; §7 gives the measurement |

---

## 3. What already exists (reuse / port, with licenses)

This section answers "before designing anything new". In short: **the state machine exists**
(gpui-kit carousel), **the velocity estimator exists** (gpui_ce_mobile), **the input claim exists**
(gpui-ce `TouchDragEvent`), **the boundary release pattern exists** (gpui-base masks), and **the
behaviour spec exists twice** (Flutter framework and our own `leaf_widgets`). What does **not**
exist anywhere is a velocity-directed *page-snapping* release on top of gpui — that is the part we
must write.

### 3.1 Flutter framework — the behaviour reference (BSD-3-Clause)

Files and roles:

| File | What to take |
|---|---|
| `page_view.dart:289-333` | `PageMetrics.page = clamp(pixels, min, max) / (viewport × viewportFraction)` — the continuous coordinate |
| `page_view.dart:335-414` | `_PagePosition`: `getPageFromPixels` / `getPixelsFromPage`, `_initialPageOffset` for `viewportFraction > 1`, resize handling (`applyViewportDimension` re-derives pixels from the page, not the reverse) |
| `page_view.dart:578-640` | `PageScrollPhysics._getTargetPixels` and `createBallisticSimulation` — the release math and the edge deferral |
| `scroll_position_with_single_context.dart:114-157, 264-276` | `beginActivity` / `goBallistic` / `drag` — interruption and ballistic handoff |
| `scroll_position_with_single_context.dart:128-132` | `applyUserOffset` — incremental application |
| `scroll_activity.dart:395-446` | `ScrollDragController.update/end` — per-event delta, release velocity sign, `cancel()` → `goBallistic(0)` |
| `scroll_physics.dart:976-1055` | `ClampingScrollPhysics` — the clamp semantics we want at the ends |
| `scroll_activity.dart:296-393` | iOS-only momentum carry and motion-start threshold (we do not need these; Android carries none) |

The important design shapes, not just constants:

- The position is **one number over the whole list**, never a per-transition offset.
- The drag applies **deltas** to it, clamped every event.
- The spring's target is computed **once at release** from the current position and the release
  velocity, then the spring runs with that velocity.
- A new gesture replaces the activity; it never "adds" to the old offset.

### 3.2 The reference Flutter app (`Flutter/leafbooru`) — the visual spec

- `post_view.dart:126-136, 255-266`: a `PageController` plus `_pagePos`, `_swipe`, `_fade` derived
  from `PageController.page` as a **continuous double** (`page.floor()`, fractional `t`). The
  minimap, the crossfading details and the video-control fade all read that one coordinate. Any
  Rust pager must expose the same single coordinate so these effects can be ported.
- `post_view.dart:1455-1466`: screen-size decode for the page; native decode only in the zoom view.
- `post_view.dart:1055-1057`: the pager page is `_ImageMedia(..., zoomable: false)` wrapped in
  `PinchLift` (swipe-up dismiss); zoom is a separate route.
- `post_view.dart:1519-1545`: the "loading" state shows a 400 px preview while the full file
  decodes — a third size tier.

### 3.3 `leaf_widgets` — our own viewer (MIT, Copyright 2026 Foxyz)

- `lib/src/viewer/leaf_viewer.dart:329-352`: paging is stock `PageView.builder` with
  `PageScrollPhysics()`; this is the exact behaviour we are porting. `allowImplicitScrolling: true`
  keeps neighbouring pages alive (needed for instant paging).
- `lib/src/viewer/leaf_viewer.dart:236-276`: the vertical dismiss drag uses a 800 px/s or 25 %
  threshold and a `SpringDescription(mass: 1, stiffness: 600, damping: 50)` snap-back. Reusable
  directly for a swipe-up-to-close later.
- `lib/src/viewer/leaf_pan_zoom_recognizer.dart:25-89`: the arena strategy for zoom-vs-pager:
  decide the claim **once**, on the first meaningful move past 4 px of jitter; claim if zoomed and
  the child can move on that axis (or if two fingers), otherwise reject so the `PageView`'s
  horizontal drag or the dismiss drag wins. This is the algorithm for the future zoom mode; the
  current gpui-ce 0.3 has no multi-touch/pinch, so it can only be ported at the single-pointer
  level or after a gpui-ce upgrade.
- `lib/src/viewer/leaf_zoom_controller.dart` / `leaf_zoomable.dart`: the zoom state machine
  (`initial / covering / originalSize / zoomedIn / zoomedOut`), cursor-anchored wheel zoom, and the
  clamp-before-paging rule (pan claims only when a free axis exists). This is the spec for zoom;
  not needed for the three defects here.

### 3.4 gpui-kit / gpui-component carousel — the closest existing gpui pager (Apache-2.0)

Local: `.../research/gpui-kit/crates/component/src/carousel/` (identical to registry
`gpui-component-0.11.0/src/carousel/`). Files: `state.rs` (2006 lines), `carousel.rs` (1302),
`scroll_mask.rs` (483). It targets a newer gpui (gpui-pre), but the state machine is portable.

What is directly reusable:

- **Grab-any-time snapshot.** `begin_drag_snapshot` stores `start_offset = scroll_handle.offset()`
  and `start_index` (`state.rs:980-997`). A new gesture during a snap begins from the *painted*
  offset; `invalidate_scroll_settle` bumps an epoch so a pending settle cannot fire
  (`state.rs:1001-1018`, `1055-1057`). This is the exact "grab the current position" rule we need
  (we will store `page`, not a `ScrollHandle` offset).
- **Interruption of an in-flight snap.** `begin_drag` / `handle_scroll_delta` set
  `pointer_gesture = None` / `scroll_gesture = Some(...)` and cancel the settle epoch
  (`state.rs:477-525`, `548-612`). A `Started` scroll while a scroll gesture is alive finishes it
  first (`state.rs:579-581`).
- **Scroll vs pointer input.** The mask handles both: pointer drags for mice
  (`scroll_mask.rs:117-170`) and scroll deltas for trackpads/touch with `TouchPhase`
  (`scroll_mask.rs:172-247`). It locks the axis with `OngoingScroll::lock_axis`
  (`scroll_mask.rs:177-198`), consumes with `cx.stop_propagation()` (`:244-246`), and **defers a
  gesture that begins at an edge to an ancestor** (`defer_scroll_to_ancestor`, `state.rs:639-646`,
  `scroll_mask.rs:214-226`). That is the pattern for "the sheet owns vertical, the pager owns
  horizontal" without a fight.
- **Geometry-derived snap targets.** `snap_target_for` / `nearest_index` / `snap_offset`
  (`state.rs:452-474`, `1113-1160`): a page's snap point is computed from measured item bounds, not
  assumed equal widths. We can simplify to equal widths for pages, but the "measure, don't assume"
  idea should survive rotation.
- **Loop/edge bookkeeping** (runway cycle, rebase) — not needed for a finite post list; ignore.
- **Axis lock threshold** of 2 px for pointer drags and cancel-cross-axis-to-ancestor
  (`state.rs:491-510`) — useful if we ever accept pointer drags; unnecessary for a claimed
  `TouchDrag` (we get raw positions and can decide ourselves).

What must **not** be ported as-is:

- `finish_snapshot` selects `nearest_index(current_offset)` only (`state.rs:1059-1092`); there is
  no release velocity anywhere in the file. Using it for a page pager gives the "a fast short
  flick does not turn the page, a slow half-drag does" feel, which is not `PageView`.
- `schedule_scroll_settle` starts the snap 28 ms after the **last event** (`state.rs:1001-1018`),
  so a finger that pauses >28 ms mid-drag gets snapped under itself. Flutter only settles on
  `Ended`/`Cancelled`. Our pager must settle only on `Ended`.
- The snap is a `spring(...)` on the selected index with `with_travel(!interacting)`
  (`carousel.rs:396-420`); it retargets by index, not by a continuous coordinate, and does not
  pass the release velocity. Its *look* is fine; its *math* is not PageView's.

License: Apache-2.0 (`LICENSE-APACHE`, "Copyright 2024 - 2026 Longbridge"). Copying or adapting
requires keeping the copyright/NOTICE. If we port `state.rs`, put it in a clearly named module
(e.g. `gpui/src/pager.rs`) with an attribution header and a pointer to this doc.

### 3.5 gpui-base scroll physics (Apache-2.0)

- `scroll_bounce.rs`: a full edge-displacement model (`Overscroll`) with drag tracking and a
  critically damped return (`release`, `let_go`, `step`, around `scroll_bounce.rs:651-780`) plus a
  `ScrollBounceMotion` tuned for Android (`tracking 0.55`, `response 524 ms`). Not needed for a
  clamped pager, but it is the reference if we ever want iOS-style bounce at the list ends.
- `scrollable_mask.rs:52-58`: `last_horizontal_scroll_claim()` — a host pan can let a horizontal
  strip (e.g. a markdown table) scroll first and take over only when it hits its edge. This is the
  same "edge release" idea as `leaf_widgets` and a model for pager-vs-inner-horizontal-scroller
  arbitration later.
- `scrollable_mask.rs:75-110`: the mask must be a **sibling** of the scrolled element, not a child,
  or the scroll offset moves the mask. Relevant if the pager uses a scroll container for the strip
  (we will not).

### 3.6 `gpui_ce_mobile` momentum + fling guard (Apache-2.0)

- `momentum.rs`: **public** `VelocityTracker` (100 ms window, weighted least squares, 20 samples,
  16 000 px/s clamp, `momentum.rs:18-229`) and `MomentumScroller` (exponential decay, closed-form
  step, `momentum.rs:231-391`). The tracker is directly reusable for the pager's release velocity;
  the scroller is not (PageView uses a spring to a page, not free coasting). Note: `min velocity`
  is 30 px/s, Flutter's `kMinFlingVelocity` is 50 — for the page decision use Flutter's threshold,
  not the tracker's.
- `fling_guard.rs` (private, platform-internal): proves the framework itself cannot see the
  recognizer's momentum; it estimates it with a 4 s window and injects a synthetic
  `Started`+`Cancelled` contact to disarm it before a real touch (`fling_guard.rs:1-40, 88-137`).
  This corroborates D2: momentum must be cancelled at the source, and "a touch already does it".
- `android/platform.rs:1230-1253`: Android's `GestureTuning` uses `ScrollPhysics::android()`
  (the friction spline), not the iOS exponential. `android/window.rs:1791-1798`: touch positions
  are converted to logical px by dividing by `scale_factor` — so all recognizer deltas are logical
  px, the same unit as `width`.

### 3.7 gpui-ce 0.3 gestures (Apache-2.0)

Already in the dependency graph:

- `TouchDragEvent` + `Window::prevent_default` claim (`gestures.rs:438-462`, `window.rs:7605-7610`,
  `7653-7662`).
- `OngoingScroll` axis lock for scroll containers (`gestures.rs:57-141`) — usable for the fallback
  wheel path, but it provides **no velocity**.
- `PinchEvent` exists as a type (`interactive.rs:676-700`) but pinch recognition from touch is
  **not implemented** in 0.3.0 (`gestures.rs:15`). gpui-ce `main` has moved to a multi-recognizer
  arena with touch pinch (local clone `crates/gpui/src/gestures.rs:1-12`). A zoom mode on 0.3.0
  needs either a gpui-ce upgrade or our own two-pointer handling (not possible: raw touches are
  not exposed to element listeners).

### 3.8 Zed

The zed repository has **no** pager/carousel/swiper/pinch/zoom component (checked the full
`main` tree via the GitHub trees API: 5 367 paths, no matching path). Zed's `crates/ui` has a
virtualized vertical `list`, not page snapping. Nothing to borrow there.

### 3.9 Net: what we would still have to build

| Piece | Exists? | Work |
|---|---|---|
| Continuous page coordinate + incremental drag | Flutter spec only | ~80 lines state machine |
| Velocity-directed release (`round(page ± 0.5)`) | **nowhere in gpui**; only Flutter | ~20 lines |
| Spring with release-velocity initial state | `SpringConfig::step` exists (`spring.rs:92-100`) | ~30 lines + frame scheduling |
| Grab-on-touch-down / interrupt spring | carousel has grab-at-current-offset; Flutter has `hold` | ~10 lines |
| Raw touch claim without momentum | gpui-ce `TouchDragEvent` | ~40 lines listener + tap synthesis |
| Tap-to-toggle-chrome after claiming | app has `.on_click` today | ~10 lines |
| Momentum cancel API | **not public in gpui-ce** | 5-line patch or §5 guard |
| Page-window strip renderer | app has fixed ±1 strip | rewrite ~60 lines |
| Screen-size media tier | `downscale_media` exists (`core/src/state.rs:364-388`) | new cache key + call |
| Optional mips + LOD | renderer has none | atlas chain + shader patch |

---

## 4. Problem 1 — the PageView

### 4.1 Flutter's algorithm, precisely

State: `pixels` (content offset, continuous, whole list), `viewport` (page width), `page = pixels
/ viewport` (`page_view.dart:401-414`). `minScrollExtent = 0`, `max = (n−1)·viewport` for a
non-looping `PageView` with `viewportFraction = 1`.

**Drag.**

```
on pointer down:  position.hold()          // stops the ballistic now, remembers its velocity
on drag start:    position.drag()          // beginActivity(DragScrollActivity) — disposes ballistic
on drag update:   pixels = clamp(pixels - primaryDelta)   // incremental, clamped
on drag end:      goBallistic(-primaryVelocity)
on drag cancel:   goBallistic(0)
```

(`scrollable.dart:864-894`; `scroll_position_with_single_context.dart:252-276`, `128-132`;
`scroll_activity.dart:395-446`; `scroll_physics.dart:976-1018`.)

**Release (ballistic).**

```
velocity = scroll-direction release velocity, px/s
if (velocity <= 0 && pixels <= min) || (velocity >= 0 && pixels >= max):
    // at the end, moving out: ClampingScrollPhysics returns null -> idle
    return
tol = 1 / (0.05 * devicePixelRatio)          // px/s
p = page
if velocity < -tol: p -= 0.5
elif velocity > tol: p += 0.5
target = p.roundToDouble()                   // Dart rounds half away from zero
if target == page: idle
else: spring from `pixels` to target*viewport, initial velocity = velocity
```

(`page_view.dart:606-636`; `scroll_physics.dart:434-438`, `462-468`; `scroll_physics.dart:1040-1048`.)

Consequences worth stating because they are the spec:

- A **short fast flick** (any velocity above ≈8 px/s at release) commits the next page even from
  5 % of a page. A **half-page drag released slowly** also commits (round(0.5) → 1, half away from
  zero). A **0.4-page drag released slowly** snaps back.
- **At most one page per release.** The ±0.5 nudge is then rounded, so no fling ever travels 3
  pages. "Faster" means "more likely to commit", not "further".
- **Direction reversal is automatic.** The target is computed from the current position, so a
  reversal that ends at page 0.2 with leftward velocity gives `round(0.2 − 0.5) = 0`, i.e. back to
  where it started.
- **No double counting.** Deltas are applied to the position, not accumulated separately and
  reinterpreted at release.
- **Ends.** Outward velocity at `p == 0` or `p == n−1` produces no motion; inward velocity behaves
  normally. There is no "the gesture got swallowed" state.

### 4.2 What gpui-ce 0.3 actually delivers

`ScrollWheelEvent` (`interactive.rs:616-638`):

| Field | Value for a touch pan |
|---|---|
| `position` | the **pan start** position (not the current finger), window logical px |
| `delta` | `ScrollDelta::Pixels(dx, dy)`, logical px, axis-locked |
| `touch_phase` | `Started`, `Moved`, `Ended`, `Cancelled` |
| velocity | **absent** |

Recognizer behaviour (`gestures.rs`):

- `Started` is emitted **only** when the touch crosses `touch_slop` (8 px default) or when it
  catches a fling. A tap emits no scroll event at all (`gestures.rs:710-717`, `674-709`).
- The first `Started` carries the **whole accumulated movement** since touch-down
  (`gestures.rs:729-751`).
- The axis (horizontal/vertical) is chosen at that moment from the dominant accumulated
  movement and **locked for the whole gesture** (`gestures.rs:735-737`, `773-802`). There is no
  unlock in the recognizer; `OngoingScroll` can relax it only for containers that call it.
- `Ended` carries the residual `event.position − emitted_position` so the sum of all deltas equals
  actual finger travel (`gestures.rs:889-928`).
- After `Ended`, if the release speed ≥ `min_fling_velocity` (50 px/s), the recognizer starts its
  own **momentum** and emits `Moved` every frame, then a final `Ended` (`gestures.rs:891-922`,
  `1067-1101`). Each momentum event's `position` is the **pan start**, not the finger.
- A new touch during momentum: the recognizer emits an `Ended` (zero delta, at the momentum
  position) and a zero-delta `Started` (caught fling state), then, on the first movement, a second
  `Started` with the accumulated delta (`gestures.rs:674-718`, `761-772`).

So the event streams are:

```
plain drag:      Started(dx0)  Moved(dx1) ... Moved(dxn)  Ended(residual)
fling:           ...           Ended(residual)  Moved(m1) ... Moved(mk)  Ended(mk)
new touch while flinging:
                 Ended(0, at old start)  Started(0)  [Pending: nothing for a tap]
                 ... or on first movement: Started(dx_acc) Moved(...) ...
```

Can a new gesture arrive while our spring runs? **Yes.** The platform does not know or care about
app animations; a new touch is always recognized. But via the `ScrollWheelEvent` path, the app only
learns about it at slop (or at the caught-fling `Started`), never at touch-down.

**TouchDrag** (`gestures.rs:438-462`) is the other delivery path:

- At touch-down the window offers a `TouchDragEvent::Started` with `start_position == position`.
  A capture listener that calls `window.prevent_default()` claims it; the recognizer moves to
  `TouchDragging` and every subsequent sample is a `TouchDragEvent` `Moved` with the raw `position`,
  then `Ended`/`Cancelled` (`window.rs:7605-7610`, `7653-7662`).
- A claimed touch is **never** a tap, long press or pan, and therefore **never creates momentum**.
- If not claimed, nothing changes for the rest of the app (the touch is a tap/pan as before).

This is strictly better for a pager: touch-down, 1:1 positions, no prediction, no axis lock, no
momentum. Costs: (a) we must synthesize the media tap that `.on_click` used to provide, and (b) the
claim decision is made at touch-down, so the pager owns every touch that starts in the media area
(which is correct: nothing else in that rectangle is interactive on Android — the bottom overlay is
empty, `lib.rs:5674-5675`, and the video controls are desktop-only, `lib.rs:5658-5673`).

### 4.3 Why the current implementation fails (each report mapped)

Current code: `DetailSwipe` (`lib.rs:85-120`), `handle_detail_swipe` (`2222-2337`),
`finish_detail_swipe` (`2339-2441`), strip render (`5983-6081`).

| Report | Cause in the code |
|---|---|
| Rapid same-direction swipes are gated by the settle | A new gesture only overtakes a settle if its **first** event is `dx.abs() > dy.abs()` (`lib.rs:2261-2267`); but the recognizer has already axis-locked the gesture, so a first event with `dy ≥ dx` can never produce horizontal deltas for the rest of that touch. Every later `Moved` returns early while `settle.is_some()` (`2310-2312`). The gesture is dead until the spring ends. |
| Back-and-forth swipes skip pages ("between 2 images with 1 in-between") | The model is discrete: a settle has `from_index` and `target` (`2339-2414`). A reversal mid-settle re-derives `target` from `from_index` (`2368-2377`) instead of from the position, and the `grabbed` rule commits the old direction whenever `drag_dx < 60` (`2363-2364`). Two 30 px reversals can therefore commit two transitions without ever passing through the intermediate page. |
| Two quick flings in opposite directions move backwards | Fling 1 starts a settle from page 0 toward page 1 (`from_index = i`, `to = −width`). Fling 2 grabs at a painted offset (say −0.8 w), and because `from_index` is still `i`, a +60 px rightward drag selects `from_index − 1` (`2372-2376`) — one page *behind* where the user started. Flutter would compute `round(0.2 − 0.5) = 0`, i.e. the original page. |
| The gesture math accumulates across resolutions | `dx` is never bounded; only the painted value is clamped (`6028`). `rendered_dx` is remembered in px (`6031`) and compared against the *current* `width` in the `grabbed` rule (`2363`); `width` is not part of the swipe state, and nothing resets the swipe on a width change (`update_thumbnails` only rebuilds the waterfall, `lib.rs:2976-2987`). A rotation mid-gesture or mid-settle leaves stale px compared with a new width. (Units are not the issue: Android converts touches to logical px, `gpui_ce_mobile/src/android/window.rs:1791-1798`.) |
| A reversal below the 60 px threshold still goes forward | The threshold path (`2361`) falls through to the `grabbed` path (`2363`), whose direction is the sign of `from`, not the finger. |
| The strip cannot show more than ±1 page | The strip is exactly three pages built once per render (`5999-6007`); the painted offset is clamped to ±width (`6028`). Overtaking one page mid-settle has nowhere to render. |

Two secondary issues: the release spring starts with **zero** velocity
(`SpringState { position: from, velocity: 0.0 }`, `lib.rs:2422-2429`), so a fling loses its
momentum at lift; and the spring config (`spring(900, 60, 1)`, `lib.rs:141-143`) is much stiffer
than Flutter's (`ω≈30` vs `ω≈14.1`), so the page arrives faster and harder than Flutter's.

### 4.4 Recommended state model and algorithm

State (`#[cfg(target_os = "android")]`, in `Root`):

```rust
struct Pager {
    /// Continuous page coordinate, 0.0..=(n-1) as f32. THE source of truth.
    page: f32,
    state: PagerState,
    /// Logical px per page at the current width.
    width: f32,
    /// Samples for release velocity (reuse gpui_ce_mobile::momentum::VelocityTracker).
    velocity: VelocityTracker,
    /// Active drag, if any.
    drag: Option<PagerDrag>,
    /// Ballistic spring target (page units) and the clock for `step`.
    ballistic: Option<Ballistic>,
    /// Spring velocity in page units/s (only meaningful while Ballistic).
    velocity_pages: f32,
    /// Monotonic epoch so a settle timer from an older gesture cannot commit.
    epoch: u64,
    /// Post index the page coordinate was anchored to when the gesture began,
    /// used only to detect "another path changed the post" (e.g. keyboard nav).
    anchor_post: Option<usize>,
}

enum PagerState { Idle, Dragging, Ballistic }

struct PagerDrag {
    /// Pointer x at the last sample (logical px, window coords).
    last_x: f32,
    /// Total movement, for tap-vs-drag and for cancel handling.
    total: f32,
    started_at: Instant,
}

struct Ballistic {
    target: f32,      // page units, integer
    clock: Instant,   // last step time
    // Spring state lives in `page` + `ballistic_velocity`.
}
```

The spring state can be `(page, ballistic_velocity)` stored on `Pager`; `SpringConfig::step`
takes `SpringState { position, velocity }` and returns the next state (`spring.rs:92-100`), so no
extra struct is needed.

**Input (TouchDrag, primary).**

```rust
// Registered from a canvas that is the FIRST child of the detail page, so it
// paints before any scroll container. One listener, all three phases.
window.on_mouse_event(move |event: &TouchDragEvent, phase: DispatchPhase, window, cx| {
    if phase != DispatchPhase::Capture { return; }
    let p = event.start_position;
    let in_media = p.y >= swipe_top && p.y < swipe_bottom;
    if !in_media { return; }                 // chrome, sheet, minimap keep their gestures
    match event.phase {
        TouchPhase::Started => {
            // Claim the touch: no tap, no pan, no momentum for this gesture.
            window.prevent_default();
            this.begin_pager_drag(event.position, cx); // page untouched; stops any spring
        }
        TouchPhase::Moved => this.move_pager(event.position, cx),
        TouchPhase::Ended => this.end_pager(false, cx),
        TouchPhase::Cancelled => this.end_pager(true, cx),
    }
});
```

`begin_pager_drag`:

```rust
fn begin_pager_drag(&mut self, at: Point<Pixels>, cx) {
    if self.state.post_count() <= 1 { /* still track for tap */ }
    self.pager.epoch += 1;                   // invalidate any pending settle
    self.pager.state = Dragging;             // disposes the ballistic (page stays as painted)
    self.pager.drag = Some(PagerDrag {
        last_x: at.x.as_f32(),
        total: 0.0,
        started_at: Instant::now(),
    });
    self.pager.velocity.reset();
    self.pager.velocity.record(at.x.as_f32(), 0.0);
    self.pager.anchor_post = self.detail;
    // no notify needed unless the spring was running and the strip must stop moving
}
```

The crucial difference from Flutter's `hold`: Flutter stops the ballistic on touch-down and keeps
its velocity for iOS momentum carry; on Android `carriedMomentum` is 0, so we simply stop. Because
`page` is already the painted coordinate (the ballistic writes it every step), there is **no
offset to grab**: the "grab at current" problem disappears by construction.

`move_pager`:

```rust
fn move_pager(&mut self, at: Point<Pixels>, cx) {
    let Some(drag) = self.pager.drag.as_mut() else { return };
    let dx = at.x.as_f32() - drag.last_x;
    drag.last_x = at.x.as_f32();
    drag.total += dx;
    self.pager.velocity.record(at.x.as_f32(), 0.0);
    if drag.total.abs() <= TOUCH_SLOP && dx.abs() >= dy.abs() { /* still a tap candidate */ }

    // Flutter: setPixels(pixels - applyPhysicsToUserOffset(this, delta))
    // applyPhysicsToUserOffset is identity here; boundary conditions clamp.
    let next = (self.pager.page - dx / self.pager.width)
        .clamp(0.0, (self.state.post_count() - 1) as f32);
    if next != self.pager.page {
        self.pager.page = next;
        cx.notify();                          // strips re-render from `page`
    }
}
```

Notes:

- Apply the delta **incrementally**, not `origin + total`, so clamping at an end cannot accumulate
  a debt: the moment the finger reverses, `page` moves.
- Do **not** apply Flutter's `.start` pre-slop discard; gpui's `TouchDragEvent` has no
  "accept position", and its positions are raw, so this is equivalent to `DragStartBehavior.down`.
  The movement is real and 1:1; dropping it would create a constant offset between finger and
  page.
`gpui_ce_mobile` is already a direct dependency of the Android host (`android/Cargo.toml`), but the
shared UI crate needs it under `[target.'cfg(target_os = "android")'.dependencies]` in
`gpui/Cargo.toml` to `use gpui_ce_mobile::momentum::VelocityTracker` (Apache-2.0; 60 lines to
reimplement if the dependency is unwanted).

- Axis: decide on the first movement past ~4 px (`leaf_pan_zoom_recognizer.dart:33`). If
  `|dy| > 1.9·|dx|`, mark the drag "vertical": stop changing `page` but keep the claim (nothing
  else in the media area wants it on Android). This avoids a diagonal touch nudging the page.
- `width` must be part of the pager and re-based on resize: if `width` changes with a drag or
  ballistic alive, set `page = round(page)` (or preserve the fractional position relative to the
  new width — `_PagePosition.applyViewportDimension` preserves the *page*, `page_view.dart:470-498`)
  and restart an idle state. Preserving the page is what Flutter does; do that.

`end_pager`:

```rust
fn end_pager(&mut self, cancelled: bool, cx) {
    let Some(drag) = self.pager.drag.take() else { return };
    let n = self.state.post_count() as f32;
    let max = (n - 1.0).max(0.0);

    // Tap: claimed touch that never moved -> reproduce the old media click.
    if !cancelled && drag.total.abs() <= TAP_SLOP {
        self.chrome = !self.chrome;
        cx.notify();
        self.pager.state = Idle;
        return;
    }

    let v_finger = self.pager.velocity.velocity().0;   // logical px/s, finger direction
    let v_scroll  = -v_finger;                          // content/page direction (Flutter sign)
    // `scale` is window.scale_factor(), captured per paint (Context has no scale_factor).
    let tol = 1.0 / (0.050 * scale);                    // px/s, scroll_physics.dart:462-468
    let at_start = self.pager.page <= 0.0 && v_scroll <= 0.0;
    let at_end   = self.pager.page >= max && v_scroll >= 0.0;

    let target = if cancelled || at_start || at_end {
        if cancelled { self.pager.page.round().clamp(0.0, max) } else { self.pager.page }
    } else {
        let mut p = self.pager.page;
        if v_scroll < -tol { p -= 0.5; }
        else if v_scroll > tol { p += 0.5; }
        p.round().clamp(0.0, max)
    };

    if (target - self.pager.page).abs() < 1e-3 && !cancelled {
        self.pager.page = target;
        self.pager.state = Idle;
        self.commit_page(target, cx);       // select_detail(round(target)) once
        return;
    }
    self.start_ballistic(target, v_scroll / self.pager.width, cx); // page/s
}
```

At the ends, "at_start/at_end with outward velocity" must produce **no** motion; note that
`0.0.round()` etc. are fine, but the guard prevents `round(−0.5)` (Rust rounds half away from zero,
same as Dart) from producing −1 and a spring off the end.

`start_ballistic` / `step`:

```rust
fn start_ballistic(&mut self, target: f32, v_pages: f32, cx) {
    self.pager.state = Ballistic;
    self.pager.ballistic = Some(Ballistic { target, clock: Instant::now() });
    self.pager.velocity_pages = v_pages;
    cx.notify();
}

// Called from render() while Ballistic, then request_animation_frame().
fn step_ballistic(&mut self, window: &mut Window) {
    let Some(b) = self.pager.ballistic.as_mut() else { return };
    let now = Instant::now();
    let dt = (now - b.clock).as_secs_f32().min(0.033);
    b.clock = now;
    if dt > 0.0 {
        let s = spring(100.0, 2.0 * 1.1 * (100.0f32 * 0.5).sqrt(), 0.5) // 15.556 damping
            .step(SpringState { position: self.pager.page, velocity: self.pager.velocity_pages },
                  b.target, dt);
        self.pager.page = s.position.clamp(0.0, (n - 1) as f32);
        self.pager.velocity_pages = s.velocity;
    }
    let settled = (self.pager.page - b.target).abs() < 1e-3
        && self.pager.velocity_pages.abs() < 0.01;
    if settled {
        self.pager.page = b.target;
        self.pager.state = Idle;
        self.pager.ballistic = None;
        self.commit_page(b.target, cx);
    } else {
        window.request_animation_frame();   // window.rs:3529-3537
    }
}
```

`spring` is `gpui::spring(stiffness, damping, mass)` (`spring.rs:47`); the constants are Flutter's
default (`scroll_physics.dart:434-438`): stiffness 100, mass 0.5, damping ratio 1.1 →
damping = 2·1.1·√(100·0.5) = 15.556. With `reduce_motion()`, skip the spring and set
`page = target`, `commit_page` immediately (the app already does this for the current settle,
`lib.rs:2415-2418`).

`commit_page` must be idempotent and must not be called from `render`; call `select_detail` only
when `round(target) != self.detail`. This also removes the old `detail_settle_timer` / `SwipeSettle`
machinery (`lib.rs:122-136`, `141-148`, `2443-2494`) entirely: there is no "switch the post after
the spring", because the page is already a continuous coordinate — at the end of the ballistic the
coordinate equals the target integer, and the strip's centre page is already showing that post's
thumbnail/media. `select_detail` then swaps the thumbnail for the loaded media at the same slot;
that swap is the only "jump", and it is a content change, not a position change (the current code
does the same thing, `lib.rs:2466-2471`).

One subtlety: the media element (`media_box`) is built once and lives at the *selected* post's slot.
While `page` is off an integer, the slot at `round(page)` may not be the selected post. Two clean
rules:

- Render the `media_box` at the slot of `self.detail` (the selected post); every other slot is a
  thumbnail. When a swipe crosses into the next post and releases, `self.detail` still points at
  the old post until `commit_page`; the target slot shows its thumbnail during the settle, then
  `select_detail` swaps in the media. Exactly the current visual contract, and the reference app
  does the same with `_currentPost` vs `_fade`.
- Do not let `select_detail` mutate the page coordinate. It must only change the post and the
  media; the pager's `page` is the authority.

### 4.5 Rendering the strip

Replace the fixed three pages with a window computed from `page` every render:

```rust
let page = self.pager.page;
let anchor = page.floor().max(0.0) as usize;      // page `anchor` sits at x=0 of the strip
// Render anchor.saturating_sub(1) ..= min(anchor + 2, n-1) (4 slots cover the
// visible pair plus one page of margin on each side).
let left = (anchor as f32 - 1.0 - page) * width;  // page j at (j - page) * width
let strip = div().absolute().top_0().h_full().w(px(width * slots as f32))
    .left(px(left))
    .flex()
    .children(slots.map(|j| page_slot(j)));
```

`page_slot(j)` renders, in order: the selected post's `media_box` if `Some(j) == self.detail`,
otherwise the cached thumbnail for `j`, otherwise black. At the list ends render a black slot for
`j < 0` / `j >= n`. Because the window follows `floor(page)`, a drag that overtakes more than one
page still renders correctly; because it is derived from a float, there is no re-anchoring jump at
`page = k ± 0.5` (the slot contents change only when `floor(page)` changes, and the same post's
thumbnail moves from "next" to "centre" with no pixel jump).

Neighbour bitmaps: the current code uses `thumb_paths` for ±1 (`lib.rs:5949-5958`). A 4-slot window
needs thumbnails for `anchor−1..=anchor+2`; the grid layout has them for visible tiles and the LRU
(`lru`, `lib.rs:1430`) evicts old ones. Missing slots render black (as today). If overtaking is
expected to feel continuous, prefetch `anchor±2` thumbnails on drag start (the thumbnail worker
already takes arbitrary posts, `lib.rs:1619`).

### 4.6 Fallback: keep `ScrollWheelEvent`

If claiming `TouchDrag` turns out to interfere with a platform behaviour we have not seen (the one
real risk: a claimed touch that starts in the media area can no longer be a tap anywhere else), the
same state machine can be fed from `ScrollWheelEvent`:

- On `Started`: if `state != Dragging`, begin a drag at the current `page` and **discard** the
  event's accumulated delta only if you also want Flutter's `.start`; otherwise apply it as a move.
  If already dragging (the caught-fling double-`Started` sequence, §4.2), treat the delta as a
  move, never as a new origin.
- On `Moved`: move.
- On `Ended`: end; then **ignore every subsequent `Moved` until a `Started`** (those are the
  platform momentum). But those momentum events still reach the grid/sheet unless consumed, which
  is exactly the leak in §5: with this path you must also call `cx.stop_propagation()` in a capture
  listener for every momentum event (and after Back, from the root guard). This is why TouchDrag is
  recommended.

**Quiet-period settle.** With `TouchDragEvent` there is always an explicit `Ended`, so the release
math runs then and a timer is unnecessary. A quiet-period settle (28 ms without an event) is only
needed for a `ScrollWheelEvent` path on a platform that emits nothing but `Moved` — the case
`OngoingScroll` documents (`gestures.rs:70-72`, `SCROLL_EVENT_SEPARATION = 28 ms`,
`gestures.rs:30`) and the reason gpui-kit's carousel settles on a timer (`state.rs:1001-1018`).
If the fallback is used, settle after the quiet period with the same epoch guard, but **never**
while a real `Ended` is available: a quiet-period settle snaps the page under a finger that pauses
mid-drag, which is one of the reported feel defects.

### 4.7 Edge cases

| Case | Rule |
|---|---|
| Single post (`n == 1`) | Claim the touch for the tap only; never move `page`; no ballistic. (Flutter's PageView with one page still rubber-bands only with Bouncing physics; clamped is idle.) |
| Ends of the list | `page` clamped to `[0, n−1]` every move; outward release at an end → target = page, idle (`page_view.dart:617-623`). No debt accumulation because moves are incremental. |
| Direction reversal | Free: `page` is the current position; release only looks at it and the new velocity. No threshold may override the finger's sign (the old `grabbed` rule is deleted). |
| New touch during the spring | TouchDrag `Started` arrives at touch-down; stop the spring (`state = Dragging`), leave `page` where it is. One listener handles both cases, so there is no "overtake gate". |
| Vertical pan in the media | After ~4 px, if `|dy| > 1.9·|dx|`, stop changing `page`; keep the claim (Android media has no other gesture). Do not settle to a neighbour on a vertical release: target = `round(page)` (i.e. snap back). |
| Sheet / chrome / minimap | `start_position` outside `[swipe_top, swipe_bottom)` → never claim. `swipe_top` is the chrome guard when chrome is shown (`lib.rs:6035`); `swipe_bottom` is the sheet's top edge while it is open/closing (`lib.rs:6036-6040`). Keep those bounds and re-evaluate them per paint (they are currently captured per paint — correct). |
| Rotation / width change | On a width change: `page = page.round()` if idle (or preserve the page while ballistic by re-deriving the target), drop any drag (the pointer coordinate space changed), and cancel the spring. Flutter preserves the *page* across viewport changes (`page_view.dart:470-498`). |
| Reduce motion | `cx.reduce_motion()` → no spring: set `page = target` and commit immediately. The static end state is identical. |
| Wheel / trackpad (`ScrollDelta::Lines`) | Ignore for the pager; there is no page gesture from a wheel on Android. (Desktop `PageView` also pages by wheel, but this feature is Android-gated.) |
| Cancelled touch | `Cancelled` → target = `round(page)`, spring back or snap instantly under reduce motion. Never commit a page from a cancel. |
| Another path changes the post (keyboard arrows, back) mid-ballistic | If `self.detail != anchor_post` when the ballistic ends, do **not** commit; set `page = self.detail as f32`, idle. (Replaces the `from_index` guard, `lib.rs:2452-2458`.) |
| Post list replaced (new search) | Reset `page` to the new `detail` index and drop the drag/ballistic (`reset_detail_swipe` today, `lib.rs:2483-2494`). |
| Sheet opens mid-drag | End the drag (snap back) and recompute `swipe_bottom`; the sheet's gesture takes over. |

---

## 5. Problem 2 — why the detail fling reaches the grid, and how to stop it

### 5.1 The dispatch chain (file:line)

1. **Momentum keeps the pan's start position.** `Momentum.position = touch.start_position`
   (`gestures.rs:914-921`, field comment `636-640`); each `tick_momentum` builds a
   `ScrollWheelEvent` at that `position` (`gestures.rs:1067-1101`, `1104-1115`).
2. **The window sets the pointer to the event's position and dispatches.** For a recognized
   scroll: `self.mouse_position = scroll_wheel.position; dispatch_mouse_event(...)`
   (`window.rs:7641-7645`).
3. **Hit-testing uses the last rendered frame at that pointer position.**
   `let hit_test = self.rendered_frame.hit_test(self.mouse_position());` (`window.rs:7738`).
4. **HitTest stops at the first `BlockMouse` hitbox**, and `iter_scrollable` returns only the ids
   collected before that stop (`window.rs:944-968`, `979-986`). `HitboxBehavior::BlockMouse` is set
   by `.occlude()` (`div.rs:938-941`, `1654-1656`), and `occludes()` is true for it
   (`window.rs:1207-1217`).
5. **Scroll containers only accept in the bubble phase if their hitbox is in that list**:
   `if phase == DispatchPhase::Bubble && hitbox.should_handle_scroll(window)`
   (`div.rs:4351-4353`); `should_handle_scroll` is `iter_scrollable().contains(&self)`
   (`window.rs:1085-1091`).
6. **Capture listeners run first, and `cx.stop_propagation()` skips the bubble phase**
   (`window.rs:7752-7773`; `App::stop_propagation`, `app.rs:3318-3325`).

### 5.2 Why it is fixed *while* detail stays

The detail root is `.occlude()` and full-window (`lib.rs:6083-6098`). At the momentum position
(inside the media), the hit test collects the media/detail hitboxes, marks `num_until_mouse_blocked`,
and then finds the detail's `BlockMouse` and stops (`window.rs:954-962`). The grid's scroller — even
if a stale hitbox were still in the frame — is behind that stop and is not in `ordered_ids`, so
`should_handle_scroll` is false. That is why vertical pans stopped scrolling the grid while
staying. (The details sheet is a descendant above/inside the occluder and remains scrollable; the
same is true for the settings modal, `lib.rs:3603-3610`.)

### 5.3 Why Back leaks

`close_detail` (`lib.rs:2189-2218`) does three things: `reset_detail_swipe()` (app state only),
`self.detail = None`, and `self.scroll.set_offset(tile)` — and notifies. The next paint removes the
detail `.occlude()` hitbox and paints the grid, whose `#grid` div is `.overflow_y_scroll()` with a
scroll listener (`lib.rs:4570-4578`; listener registration `div.rs:4336-4399`). Meanwhile the
recognizer still has `momentum: Some(..)`; nothing in the app can see or clear it (`momentum` is
private; only `has_momentum`/`tick_momentum` are `pub(crate)`, `gestures.rs:1060-1069`). Its next
tick sets `mouse_position` back to the detail pan's start position (e.g. mid-screen), the grid
scroller's hitbox is now in `iter_scrollable`, and the event scrolls the grid. It continues for
the rest of the fling.

Two rows of the flash: a hardware Back is `AKEYCODE_BACK → "escape"`
(`gpui_ce_mobile/src/android/keyboard.rs:300`, app binding `lib.rs:6944-6945`), so neither the
recognizer's `Started`-cancels-momentum path (`gestures.rs:674-684`) nor the platform's
`FlingGuard` synthetic contact (`gpui_ce_mobile/src/fling_guard.rs:92-105`) runs. A **tap** on the
Back button *does* cancel it (the touch-down disarms momentum), which is why the bug is "fling +
(hardware) back".

Variant: a vertical fling of the **details sheet**, then hardware Back. The sheet's momentum has
the same start position and the same fate; the pager is not involved. Both cases need the same fix.

Also note the app's own settle timer does not leak: `reset_detail_swipe` clears it
(`lib.rs:2483-2494`); the leak is purely the recognizer's invisible momentum.

### 5.4 Fixes, in order of preference

**A. Cancel at the source (recommended).** Add to gpui-ce:

```rust
// window.rs, next to the touch-drag capture helpers
/// Stops the touch recognizer's post-release fling, if one is running.
/// Returns whether momentum was active.
pub fn cancel_touch_momentum(&mut self) -> bool {
    self.touch_gestures.cancel_momentum()      // momentum.take().is_some()
}
```

with a four-line `pub(crate) fn cancel_momentum(&mut self) -> bool` in `gestures.rs`. Then:

- call it in `close_detail` (kills both the pager's and the sheet's momentum);
- optionally call it in the pager's `begin_pager_drag` (defensive; with TouchDrag there should be
  none).

This is ~5 lines across two files, and it is the only fix that works regardless of which scroll
container owned the gesture. It does not change the API of `ScrollWheelEvent`, so no other code is
affected. Precedent: the platform already does the equivalent with a synthetic contact because
`momentum` is not reachable (`fling_guard.rs:1-40`).

**B. Root capture guard (no fork, interim).** Register, while `page == Grid`, an early capture
listener (a `canvas` that is the first child of the root, so it paints before the grid scroller)
that holds `suppress_scroll_until: Option<Instant>`:

```rust
if phase != DispatchPhase::Capture { return; }
if this.page != Page::Grid || this.settings_open { return; }
let Some(until) = this.suppress_scroll_until else { return };
if Instant::now() >= until { this.suppress_scroll_until = None; return; }

match event.touch_phase {
    // A real pan beginning: momentum has already been disarmed by the platform
    // (FlingGuard), so let this gesture through and drop the guard.
    TouchPhase::Started => { this.suppress_scroll_until = None; }
    // Momentum's own final step is Ended with a non-zero delta; a zero-delta
    // Ended is the recognizer being disarmed by a new contact.
    TouchPhase::Ended if event.delta.is_zero() => { this.suppress_scroll_until = None; }
    _ => cx.stop_propagation(),
}
```

and set `suppress_scroll_until = Some(now + 2.7 s)` in `close_detail`. 2.7 s is the friction
spline's maximum duration at the 8000 px/s cap (`gestures.rs:252-273`; computed 2.57 s); using the
framework's conservative 4 s (`fling_guard.rs:38-40`) is also fine. The guard only blocks scroll
events, so taps/clicks still work; it is cleared by the first real pan, so the user is never
locked out for the full window.

**C. Keep the current listener and consume momentum (rejected).** The pager could consume the
momentum stream while detail is up, but it cannot after `close_detail` (the listener is gone), so
this only half-fixes it and adds a second interpretation of the same gesture.

**D. Reset the grid offset on close (rejected).** `ScrollHandle::set_offset` is already called to
reveal the tile; the momentum continues and moves it again. This treats the symptom, not the
cause.

**E. Disable grid scrolling (rejected).** Blocking the grid's scroll for a fixed period without
the "Started clears it" rule would make the grid feel dead after every Back.

**What not to blame.** `HitboxBehavior::BlockMouseExceptScroll` (`div.rs:956`) is not the issue:
it would *let* scrolls through, and the detail uses full `BlockMouse`. The grid is not "hovered"
either — scroll handling deliberately ignores hover (`window.rs:1166-1173`); the bug is position
+ occlusion, not hover.

---

## 6. Problem 3 — full-resolution image sampling

### 6.1 What Flutter/Impeller actually does with a 4K image

Chain of evidence:

1. `Image` defaults to `FilterQuality.medium` (`widgets/image.dart:389, 480, 558, 732, 801`).
2. `FilterQuality.medium` is documented in dart:ui as "utilizing a Mipmap that pre-computes high
   quality lower resolutions … and then blends between those" (`lib/ui/painting.dart:1035-1065`).
3. The display list maps that to `DlImageSampling::kMipmapLinear`
   (`impeller/display_list/dl_sampling_options.h:17-22`).
4. Impeller maps `kMipmapLinear` to `min_filter = mag_filter = kLinear`,
   `mip_filter = kLinear` (`impeller/display_list/skia_conversions.cc:24-45`).
5. The image decoder creates the texture with a **full mip count** and runs a GPU mip-generation
   blit before the first draw (`image_decoder_impeller.cc:493-534`; for a decoded-at-target-size
   image, the resized texture gets the chain, `:537-563`).
6. `TextureContents` binds the sampler produced from that descriptor
   (`impeller/entity/contents/texture_contents.cc:218-226`).

So a Flutter image is mipmapped and mip-linear by default. Skia's vocabulary is the same:
`SkSamplingOptions{ SkFilterMode, SkMipmapMode }` (`SkSamplingOptions.h:24-31`), with
`SkImage::withDefaultMipmaps()` as the API to attach a generated chain (`SkImage.h:790-796`).

**But the decisive fact is in our reference app**: the pager never asks for the native image.

```dart
final screen = MediaQuery.sizeOf(context) * MediaQuery.devicePixelRatioOf(context);
final provider = zoomable
    ? booruImage(post.fileUrl!, headers: headers)
    : ResizeImage(booruImage(...), width: screen.width, height: screen.height,
                  policy: ResizeImagePolicy.fit);
```

(`Flutter/leafbooru/lib/post_view.dart:1455-1466`.) The pager page is constructed with
`zoomable: false` (`post_view.dart:1057`), and the full file is decoded only by the zoom route
(`post_view.dart:1055`). A 3840×2160 landscape original becomes ~1220×686 on this phone: 0.84 MP
instead of 8.3 MP, sampled essentially 1:1. That is the same texture size our grid already renders
at 120 fps (`docs/18`: grid image tiles ~2.54 Mpx at 120 fps). Mips are a secondary effect; the
primary effect is that Flutter is not sampling a 4K texture in the pager at all.

### 6.2 What our renderer does today

- `vendor/gpui_ce_wgpu/src/wgpu_atlas.rs:248-319`: images larger than the 1024² default atlas get
  a **dedicated** texture of their own size (`push_texture`), created with
  `mip_level_count: 1` (`:278`) and `usage: TEXTURE_BINDING | COPY_DST` (`:282`).
- `.../wgpu_renderer/resources.rs:107-116`: one shared `atlas_sampler` with
  `mag_filter = min_filter = Linear` and the wgpu default `mipmap_filter` (nearest); no
  `lod_min_clamp`/`lod_max_clamp` tuning.
- `.../gpui_ce_render-0.3.0/src/shaders/sprites.rs:213-215`: the polychrome fragment calls
  `texture_sample_level(POLYCHROME_TEXTURE, POLYCHROME_SAMPLER, tile_position, 0.0)` — an
  **explicit level 0** sample. Even with mips present, this shader would never use them.

Therefore adding mips alone changes nothing; the sampler patch alone changes nothing; all three
must change together.

### 6.3 Options

| Option | What it costs | Effect on 4K page | Zoom later | Fork surface |
|---|---|---|---|---|
| **A. Screen-size decode tier** (recommended) | one extra decode+encode at cache time (`downscale_media` already exists, `core/src/state.rs:364-388`), a new cache key; native file kept | 0.84 MP texture, 1:1 sampling; no mips needed | first zoom decodes the native file (one hitch, cacheable) | none |
| **B. Native + mip chain + shader LOD** | atlas: mip count on dedicated textures + GPU chain (reuse the fullscreen downsample pass); `gpui_ce_render`: per-sprite LOD (CPU or `textureSampleGrad`) | correct minification, texture-cache friendly; still 8.3 MP of memory and a 4K upload | native already resident; zoom is free | vendor `gpui_ce_render` + change the sprite shader |
| **C. Global `lod_min_clamp` hack** | one sampler field | forces a fixed LOD; no shader change | blurs at high zoom; wrong per draw | none, but it is a hack and `minLod > maxLod` is unsafe for 1-mip textures unless a second sampler is bound per texture |
| **D. GPU compressed (ASTC/ETC2)** | offline/at-cache transcoding; quality/alpha constraints (ETC2 has no straight alpha; ASTC is fine but slow to encode) | 4–8× less bandwidth, but still 4K; mips still needed for minification | texture stays | large, and no evidence it is needed |

On option B in more detail, if it is chosen:

1. **Atlas.** In `push_texture`, when the new texture is dedicated to one image (the `min_size`
   is larger than the 1024 default, which is exactly the `>1024` case at
   `wgpu_atlas.rs:235-246`), set `mip_level_count = 1 + floor(log2(max(w, h)))` and add
   `RENDER_ATTACHMENT` to the usage. Packed atlas textures (many small tiles) must stay at 1 level:
   mips would bleed between neighbours.
2. **Generation.** After all level-0 copies are submitted in `flush_uploads` (both the individual
   `write_texture` path `:358-397` and the batched copy path `:402-502`), generate the chain for
   each new dedicated texture. The renderer already has the exact pass shape:
   `blur_downsample` is a fullscreen triangle that samples the source at the destination texel
   centre with a linear sampler (`gpui_ce_render/src/shaders/filters.rs:172-178`), which for a 2×
   reduction is the 2×2 box average. Record one pass per level with
   `source = view{ base_mip_level: n-1, mip_level_count: 1 }`,
   `target = view{ base_mip_level: n, mip_level_count: 1 }`, a no-blend target (the pipelines
   already have an `overwrite_target`, `pipelines.rs:399`) and `LoadOp::Clear(TRANSPARENT)`. ~12
   tiny passes for 3840 wide, once per image.
3. **Sampler.** `atlas_sampler` gains `mipmap_filter: FilterMode::Linear` (safe for single-mip
   textures: the LOD clamps to the only level).
4. **Shader.** Replace the explicit-0 sample with a real LOD. Two ways:
   - *CPU LOD* (robust): add a `lod: f32` to the sprite instance, computed in
     `Window::paint_image` (`window.rs:6460-6556`) as
     `log2(max(tile_px / (bounds_logical * dpr)))`, and call `texture_sample_level(uv, lod)`.
     Needs a gpui-ce struct change plus the render pass-through.
   - *Fragment derivatives* (smaller change, only `gpui_ce_render`): compute
     `dpdx/dpdy(tile_position)` at the **top** of `fragment_polychrome_sprite` before the
     `is_clipped` early return (`sprites.rs:251-255`), and use `texture_sample_grad`. This is only
     valid while the derivative is taken in uniform control flow; the current early return makes
     implicit `textureSample` unsafe, but a derivative taken before it is fine.
   Caution: the app's `paint_image` passes a **sub-tile** when only part of the image is visible
   (`window.rs:6500-6538`); the UVs are still linear, so derivatives remain correct.

Option A implementation sketch in our tree:

- Add a cache tier, e.g. `MediaVariant::Display` or an app-side `page_path(id)` that fetches Full
  once and writes a second cache entry `"{id}-display-{max}.jpg"` via
  `downscale_media(bytes, ext, max_dim)`. `downscale_media` bounds the **long edge**, whereas the
  reference app's `ResizeImagePolicy.fit` bounds both edges. A practical bound that matches the
  drawn size on this phone is `max_dim = 1600`: a 16:9 image becomes 1600×900 and is drawn at
  1220×686 (≈1.3× supersample in each axis), a 9:16 image becomes 900×1600 and is drawn at
  686×1220. That is 1.44 MP instead of 8.3 MP, keeps a little headroom for a 2× zoom, and covers
  1440p and 4K originals with the same rule.
- Alternatively, compute the target from the laid-out contain rect at load time and pass
  `max_dim = ceil(1.3 * max(drawn_w, drawn_h) * dpr)`, which is exact but needs the detail bounds
  at download time; the fixed 1600 is simpler and within 10 % at this screen size.
- Keep the native download in the cache for the zoom route (the current `Full` entry).
- In the detail render, `img(page_path)` instead of `img(full_path)`; on zoom entry, reload with
  `full_path` (the asset cache will decode it on a background thread; keep the page image visible
  until the native one is ready, as `_LoadingImage` does in `post_view.dart:1519-1545`).

### 6.4 Recommendation

For the stated goal (120 fps now, zoom later, no quality loss), **A** is the cheapest correct
option and is exactly what the app we are porting does. It needs no renderer or gpui changes, no
shader fork, and it removes the 4K upload and the 4K sampling entirely. The native file stays on
disk and is decoded on zoom; "downscaling" applies only to the page-tier cache, which is
regenerable.

Choose **B** only if the product requirement is "the page texture itself must be native even
before zoom" (e.g. instant zoom with no decode hitch). Then mips + the shader LOD are required
together, and the fork surface is `vendor/gpui_ce_render` (one shader file) plus the vendored atlas.
Option C is a useful 10-minute A/B to prove the mechanism on device, not a shipping design; D is
not justified by any measurement.

---

## 7. Measurement plan

Pager correctness (no device needed beyond a manual pass):

- End-to-end state assertions in a `#[cfg(test)]` harness around the pure state machine (feed
  synthetic `(x, t)` samples): a 20 px/16 ms flick commits one page; a 300 px slow drag commits;
  a 200 px drag reversed to 40 px releases to page 0; a second gesture during a ballistic starts
  from the current `page`; a drag at page 0 outward never accumulates debt (reverse by 1 px moves).
- On device, with `LEAFBOORU_REDUCE_MOTION=1` for a deterministic pass: five rapid left flicks
  from post 5 must land on 10; left-then-right must return to 5; a diagonal start must not move
  the page.

Leak:

- Log (post ID + `page`) on every `select_detail`, and log grid offset changes with the event
  phase. Repro: fling the sheet vertically, hardware Back within 200 ms; the grid offset must not
  change. Repeat for a pager horizontal fling + Back (with TouchDrag there is no momentum; this
  test should show no events at all). Also verify that a real grid pan immediately after Back
  still scrolls (the guard must clear on `Started`).

4K:

- Per-image: log decoded dimensions, drawn size, and the frame's `gpu=`/`present=` from `docs/18`'s
  counters for the settled detail page (paused, no animation). Compare 4K vs 1080p images on the
  same query.
- A/B A: page tier at 1600 vs native. Expect the 4K `gpu=` to fall to the 1080p number and fps to
  reach the pacer.
- A/B B (if B is pursued): mips + shader LOD, same images. If `gpu=` does not fall, mips are not the
  limiter and A is the only sensible answer.
- A/B C (mechanism probe): set `lod_min_clamp` on a dedicated large-image sampler to ~1.5 and
  measure. A large drop proves sampling is the cost; a small drop says the cost is elsewhere
  (upload, clear, or present).

---

## 8. Open questions

1. Does a claimed `TouchDrag` on Android break anything else (e.g. the IME/focus path, or the
   `PinchLift`-style dismiss we may add later)? The claim is scoped to the media rectangle, so the
   blast radius is one rectangle; still unverified on device.
2. Does the pager need per-page `allowImplicitScrolling` equivalent (neighbour media preloading)?
   Today the neighbours are thumbnails only; the reference app keeps adjacent pages alive
   (`leaf_viewer.dart:341`). For instant full media on commit, prefetch the next/prev `Full` in the
   background worker when the pager is idle on a post.
3. Zoom on gpui-ce 0.3: no touch pinch. Either upgrade gpui-ce (main has a multi-recognizer arena
   that recognizes pinch from touch) or implement it after the upgrade. Do not design a
   two-finger gesture into 0.3.
4. Should the page tier be a `MediaVariant` or an app-side cache key? The core cache is keyed by
   `(id, variant)` (`core/src/state.rs:226`), and `MediaVariant` currently maps to source URLs; a
   new *local* tier is cleaner as a second key derived after download.
5. Whether `FlingGuard`'s synthetic contact interacts with our root guard's zero-delta `Ended`
   detection. It should (the recognizer emits the `Ended` at the momentum position), but verify in
   the event log.

---

## 9. Sources

Flutter framework (`packages/flutter/lib/src/...`):

- `widgets/page_view.dart:289-333` (`PageMetrics.page`), `335-414` (`_PagePosition`
  page/pixels/resize), `470-498` (viewport resize), `578-640` (`PageScrollPhysics`,
  `_getTargetPixels`, `createBallisticSimulation`).
- `widgets/scroll_physics.dart:210-333` (`applyPhysicsToUserOffset`,
  `applyBoundaryConditions`), `434-468` (default spring, tolerance), `497-511`
  (`carriedMomentum`, drag threshold), `964-1055` (`ClampingScrollPhysics`).
- `widgets/scroll_position.dart:366-401` (`setPixels`), `592-611` (`applyBoundaryConditions`),
  `1015-1040` (`beginActivity`).
- `widgets/scroll_position_with_single_context.dart:114-157` (`beginActivity`, `goBallistic`),
  `252-276` (`hold`, `drag`).
- `widgets/scroll_activity.dart:296-393` (momentum carry; iOS-only), `395-446`
  (`ScrollDragController.update/end`).
- `widgets/scrollable.dart:131`, `275-295`, `864-894` (drag start behavior, hold/drag).
- `gestures/recognizer.dart:48-56` (`DragStartBehavior`), `gestures/constants.dart:65,90,95`,
  `gestures/velocity_tracker.dart:142-145, 179-240`.
- `widgets/image.dart:389` (`FilterQuality.medium` default).

Flutter engine (`engine/src/flutter/...`):

- `impeller/display_list/dl_sampling_options.h:17-22`, `impeller/display_list/skia_conversions.cc:24-45`.
- `impeller/core/sampler_descriptor.h:10-24` (sampler defaults), `impeller/core/texture.h:45-56`
  (`GetMipCount`, `NeedsMipmapGeneration`).
- `impeller/entity/contents/texture_contents.cc:218-226`.
- `lib/ui/painting/image_decoder_impeller.cc:493-534, 537-563`.
- `lib/ui/painting.dart:1035-1065` (`FilterQuality` documentation).

Skia: `include/core/SkSamplingOptions.h:24-31`, `include/core/SkImage.h:790-796`.

gpui-ce 0.3.0 (`.../gpui-ce-0.3.0/src/`):

- `gestures.rs:10-15` (module contract), `57-141` (`OngoingScroll`), `162-193`
  (`GestureTuning`), `196-305` (momentum physics + friction spline), `438-462`
  (`TouchDragEvent`), `529-549` (velocity constants), `660-975` (recognizer state machine),
  `1060-1115` (`has_momentum`, `tick_momentum`, event construction).
- `interactive.rs:109-125` (`TouchPhase`), `616-638` (`ScrollWheelEvent`), `676-700`
  (`PinchEvent`).
- `window.rs:924-1016` (`HitTest`), `1182-1217` (`HitboxBehavior`), `3505-3527`
  (`on_next_frame`/`request_animation_frame`), `4223-4229` (`prevent_default`), `7183-7196`
  (`on_mouse_event`), `7600-7775` (touch dispatch, momentum scheduling, gesture dispatch, capture
  and bubble).
- `elements/div.rs:440-455` (`on_scroll_wheel`), `938-956` (`occlude`,
  `block_mouse_except_scroll`), `1654-1656` (`occlude`), `4336-4399` (`paint_scroll_listener`).
- `app.rs:3318-3325` (`stop_propagation`).
- `spring.rs:47, 92-100, 362-367` (`spring`, `step`, `SpringState`).

`gpui_ce_mobile` 0.3.0 (registry / `vendor/gpui_ce_mobile`):

- `src/momentum.rs:18-229` (`VelocityTracker`), `231-391` (`MomentumScroller`).
- `src/fling_guard.rs:1-40, 88-137`.
- `src/android/platform.rs:1230-1253` (`AndroidGestures`, friction spline).
- `src/android/window.rs:1755-1806` (touch relay, logical px conversion).
- `src/android/keyboard.rs:300` (`AKEYCODE_BACK → "escape"`).

gpui-kit / gpui-component 0.11.0 (`.../gpui-kit/crates/component/src/carousel/`):
`state.rs:20-60` (geometry and gesture structs), `452-474` (snap/nearest), `477-525`
(begin/update drag), `548-646` (scroll delta, finish, defer), `980-1057` (snapshots, settle,
epoch), `1059-1092` (`finish_snapshot`, nearest only); `scroll_mask.rs:20-30`, `115-247`
(capture listeners, axis lock, stop-propagation, edge deferral); `carousel.rs:396-420` (snap
spring).

gpui-base 0.11.0: `scroll_bounce.rs:23-115, 651-780` (edge physics), `scrollable_mask.rs:52-58,
75-110` (host pan claim and sibling mask).

Our tree:

- `gpui/src/lib.rs:85-120` (`DetailSwipe`), `141-148` (spring), `2189-2218` (`close_detail`),
  `2222-2337` (`handle_detail_swipe`), `2339-2441` (`finish_detail_swipe`), `2443-2494`
  (settle completion, reset), `2976-2987` (width change), `3603-3610` (settings occluder),
  `4570-4578` (grid scroller), `5636-5645` (sheet scroller), `5949-5969` (neighbours,
  `media_box`), `5983-6081` (strip + window capture listener), `6083-6098` (detail `.occlude()`),
  `6944-6945` (Back binding).
- `core/src/state.rs:200-235` (cache policy), `360-388` (`downscale_media`).
- `vendor/gpui_ce_wgpu/src/wgpu_atlas.rs:235-319` (allocation, `mip_level_count: 1`, sampler
  upload), `358-502` (upload paths), `550-591` (texture metadata).
- `vendor/gpui_ce_wgpu/src/wgpu_renderer/resources.rs:107-116` (samplers),
  `pipelines.rs:399-401` (`overwrite_target`), `drawing.rs:222-245` (per-texture bind group with
  `atlas_sampler`), `filters.rs:140-183` (composite path).
- `.../gpui_ce_render-0.3.0/src/shaders/sprites.rs:213-215` (explicit level 0),
  `251-255` (clipped early return), `filters.rs:172-178` (downsample sample).

Reference app and widget package:

- `Flutter/leafbooru/lib/post_view.dart:126-136, 255-266` (continuous page coordinate),
  `1055-1057` (pager uses `zoomable: false`), `1445-1510` (screen-size decode, native only for
  zoom).
- `Flutter/leaf_widgets/lib/src/viewer/leaf_viewer.dart:329-352` (`PageView` +
  `PageScrollPhysics`), `236-276` (dismiss thresholds/spring), `leaf_pan_zoom_recognizer.dart:25-89`
  (claim-once arena strategy).
- Licenses: Flutter BSD-3-Clause; leaf_widgets MIT (Copyright 2026 Foxyz); gpui-ce, gpui_ce_mobile,
  gpui-base, gpui-component/gpui-kit Apache-2.0 (Longbridge / Zed Industries), so any copied code
  keeps its notice.
