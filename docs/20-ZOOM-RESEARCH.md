# Image zoom for the detail PageView — behaviour spec and GPUI CE mapping

Date: 2026-11-27. Branch: `android-renderer-perf`. Read-only research: no project code changed,
no app launched, no device or adb interaction.

Goal: specify a proper image zoom for our Android/desktop detail PageView, matching the user's
existing Flutter implementation, and map it onto GPUI CE 0.3 / `gpui_ce_wgpu`.

Sources read in full:

- `leaf_widgets/lib/src/viewer/` — `leaf_zoom_controller.dart`, `leaf_pan_zoom_recognizer.dart`,
  `leaf_zoomable.dart`, `leaf_viewer.dart`, `leaf_viewer_internal.dart`, `leaf_chrome.dart`.
  Path prefix below: `/mnt/torrents/G_drive_backup/.Projects/SoyDev/Flutter/leaf_widgets/lib/src/viewer/`.
- The leafbooru Flutter app's viewer integration:
  `/mnt/torrents/G_drive_backup/.Projects/SoyDev/Flutter/leafbooru/lib/post_page.dart` and
  `.../lib/post_view.dart`. Note: the app's `pubspec.yaml` resolves `leaf_widgets` to
  `leaf_widgets-wt/controls-kit`; the three zoom files (`leaf_zoom_controller.dart`,
  `leaf_zoomable.dart`, `leaf_pan_zoom_recognizer.dart`) are byte-identical between that copy and
  `leaf_widgets/lib` (verified with `diff`), only `leaf_viewer.dart` gained `chrome`/`heroSource`
  parameters. Citations below use the files the user named.
- `gpui-ce-0.3.0`, `gpui_ce_render-0.3.0`, vendored `gpui_ce_wgpu`, vendored `gpui_ce_mobile`.
- `docs/17-IMPELLER-SKIA-VULKAN.md`, `docs/18-ANDROID-PERF-FINDINGS.md`, and the current shell
  (`gpui/src/lib.rs`).

---

## 0. Executive summary

1. **The reference zoom is photo_view's model with our own input and fling.** Scale is relative to
   the *contained* (fit) size; 1.0 is rest. Double-tap runs a cycle **fit → cover → 1:1 → fit**,
   200 ms `easeOut`, anchored at the tap point. Pinch clamps to **[1, 5]** with no rubber band.
   Pan is clamped to the overflow (centred image, position 0 when the image is smaller than the
   viewport). Fling decays 0.92 per frame at a 60 Hz assumption. Edge release is decided once per
   gesture, at claim time (>4 px), not mid-drag.
2. **The app does not zoom the pager page.** In leafbooru, the `LeafViewer` pager's pages are
   `_ImageMedia(zoomable: false)` (`post_view.dart:1015`, `:1057`); a double-tap opens a separate
   fullscreen **single-page** `LeafViewer` zoom overlay (`post_page.dart:202-217`, opened at
   `post_view.dart:1046-1056`). A two-finger pinch only runs `PinchLift`, an Instagram-style
   "peek" that springs back and never opens the zoom view (`post_page.dart:12-125`). So in the
   app's zoom view there is no next/previous image at all; edge release pages only in the general
   leaf_widgets multi-page viewer, which the app does not use.
3. **GPUI CE has no transform primitive and does not need one.** `paint_image` already takes a
   `bounds`/`image_bounds` pair and paints the intersection as an atlas sub-rect
   (`gpui-ce-0.3.0/src/window.rs:6460-6566`), i.e. UV sub-rect + scale exist at the primitive
   level. Clipping is a rectangle `ContentMask`, applied per primitive in the shader
   (`gpui_ce_render-0.3.0/src/shaders/sprites.rs:208-267`), with no offscreen layer.
   The cheapest correct implementation is therefore **layout scaling**: size the `img` element to
   `contained × scale`, position it at the centred offset plus pan, and let the media area's
   `overflow_hidden` clip it. One draw call, one quad, at most one viewport of fragment work.
4. **Input is the hard part.** GPUI's Android touch recognizer delivers axis-locked pan deltas as
   synthetic `ScrollWheelEvent`s, with platform momentum after release, and taps as mouse clicks
   carrying `click_count` (so double-tap is detectable). It **does not implement pinch** and
   ignores extra pointers (`gpui-ce-0.3.0/src/gestures.rs:15`, `:561-563`). `PinchEvent` and
   `.on_pinch` exist and `PlatformInput::Pinch` is already dispatched
   (`interactive.rs:683-713`, `window.rs:7441-7445`, `elements/div.rs:461`), so pinch is a
   contained patch in the already-vendored `gpui_ce_mobile`, not a gpui-ce fork.
5. **Consequence to accept or fix:** the recognizer axis-locks every pan to one axis for the
   whole gesture (`gestures.rs:32-140`, `:735-790`). Flutter pans a zoomed image in 2D. Phase 1
   can ship with one-axis-per-gesture panning; a platform patch (relax the lock while a zoom mode
   is active) is the follow-up if 2D panning is required.

---

## 1. Verified / unverified

| Claim | Status |
|---|---|
| Reference max scale 5.0, min 1.0, zoom animation 200 ms `Curves.easeOut` | **verified** — `leaf_zoom_controller.dart:33,39,40,325` |
| Double-tap cycle is fit → cover → 1:1 → fit, skipping states whose scale is unchanged | **verified** — same file `:152-171,263-293` |
| Double-tap target position anchors the tap point (centre-based transform), zoom-out resets position to 0 | **verified** — same file `:295-309`; unit test `leaf_widgets/test/viewer/leaf_zoom_controller_test.dart:157-171` |
| Pinch anchoring in `scaleUpdate` uses `curFocal + (position - prevFocal) * k` without subtracting the viewport centre, unlike `doubleTap`/`wheelZoom`, which do | **verified by reading** — `:130-136` vs `:144-145,299-303`. It is masked by clamping in the tests (`leaf_zoom_controller_test.dart:175-183`). Treat as a reference bug; do not port. |
| Pan clamps to ±(scaled − viewport)/2 per axis, or 0 if the image is smaller; no rubber band | **verified** — `:245-259` |
| Fling: start only for pure pans with release speed > 300 px/s; 0.92 decay per ticker frame; stop < 5 px/s; position still clamped each tick | **verified** — `leaf_zoomable.dart:313-318`, `leaf_zoom_controller.dart:174-196,344-355` |
| Fling decay assumes 60 Hz (per-frame /60 and ×0.92); on a 120 Hz ticker it would decay twice as fast in wall time | **verified by reading**, not measured |
| Edge release: claim is decided once at the first move > 4 px; if the image cannot move in that direction, the recognizer rejects and the PageView's drag gets the gesture | **verified** — `leaf_pan_zoom_recognizer.dart:9-24,33,67-84`; `leaf_zoom_controller.dart:207-243` |
| A drag that claims the pan never pages, even if the image reaches its clamp mid-drag | **verified** — claim is one-shot; widget test "zoomed + clamped at edge releases mid-drag and pages" is actually two separate drags (`leaf_viewer_test.dart:123-133`) |
| Page commit rule is Flutter `PageView`'s (`PageScrollPhysics`): beyond half a page, or any release above the framework's small velocity tolerance | **inferred from the framework, not verified against Flutter source here** (no local Flutter engine checkout); the viewer's own dismiss rule is verified: velocity > 800 or > 25 % extent (`leaf_viewer.dart:257-276`) |
| Single tap vs double tap: `DoubleTapGestureRecognizer` and `TapGestureRecognizer` share the arena, so a double tap does not toggle chrome | **verified** — `leaf_zoomable.dart:370-383` |
| Reference does not consult reduce-motion at all | **verified** — no `disableAnimations`/`MediaQuery` check in the viewer directory |
| The app's pager pages are not zoomable; the zoom view is a 1-page overlay opened by double-tap | **verified** — `post_view.dart:1015,1046-1057`, `post_page.dart:202-217` |
| `paint_image` supports a sub-rect of the image drawn into arbitrary bounds (UV + scale) | **verified** — `window.rs:6460-6566` |
| `PolychromeSprite` (images) has no transform field; `MonochromeSprite`/`SubpixelSprite` do | **verified** — `scene.rs:1456-1471,1513-1530` |
| Clipping is an axis-aligned rect `ContentMask` (bounds + fade-out edges) applied in the fragment shader, not a layer or stencil | **verified** — `window.rs:2780-2800`, `style.rs:914-975`, `shaders/sprites.rs:208-267`, `shaders/common.rs:419-432` |
| gpui-ce Android touch: pan is axis-locked, synthetic scroll has `TouchPhase`, momentum is emitted after release with Android `OverScroller` physics | **verified** — `gestures.rs:32-140,735-790,1050-1090`; `vendor/gpui_ce_mobile/src/android/platform.rs:1232-1252` |
| gpui-ce touch recognizer has no pinch and ignores additional touches | **verified** — `gestures.rs:15,561-563` |
| `PinchEvent`/`on_pinch`/`PlatformInput::Pinch` exist and are dispatched; the Android path never produces one | **verified for the types/dispatch** — `interactive.rs:683-713`, `window.rs:7441-7445`, `elements/div.rs:461,3863`; no `Pinch` producer in `gpui_ce_mobile` (grep) |
| A tap is delivered as synthesized `MouseDown`/`MouseUp` with `click_count` 1 then 2 within 400 ms / 16 px | **verified** — `gestures.rs:163-194,828-860` |
| `with_animation` renders at the end state under reduce motion | **verified** — `elements/animation.rs:175` |
| Layout scaling costs no pass and no layer; fragment work is bounded by the viewport | **verified by code reading** (see §4); not measured on the phone |
| A full-viewport image sample costs roughly 5 ms GPU on this phone | **extrapolated** from docs/18's grid decomposition (2.54 Mpx of images ≈ 5 ms); not measured for a single quad |

---

## 2. Behaviour spec (leaf_widgets, and how the app configures it)

### 2.1 Scale model and geometry

- `LeafZoomController` holds `scale` (relative to the contained/fit size, so 1.0 = rest) and
  `position` (a translation in screen px from the centred resting place)
  (`leaf_zoom_controller.dart:24-32,58-60`).
- `imageRect = Rect((vw - cw·s)/2 + tx, (vh - ch·s)/2 + ty, cw·s, ch·s)` where `c` is the
  contained size (`:83-92`). The image is always centred before `position` is applied.
- `zoomed` is `scale > 1.001` (`:77`).
- Contained size: `w/h > aspect ? (vh·aspect, vh) : (vw, vw/aspect)` (`leaf_zoomable.dart:84-90`).
- Layout changes: if the cycle state is not "zoomed by gesture", the state's scale is recomputed
  for the new viewport; position is then re-clamped. Changes are ignored while an animation or
  fling is running (`:95-106`).

### 2.2 Double tap

- Cycle: `initial → covering → originalSize → initial` (`:281-293`).
  - `covering` = `max(vw/cw, vh/ch)` clamped to **[1, maxScale]** — fill the viewport.
  - `originalSize` = `1 / min(vw/ow, vh/oh)` = `max(ow/vw, oh/vh)` clamped — "one image pixel per
    logical pixel". Image dimensions are treated as logical pixels (Flutter convention) and the
    step is skipped when `originalSize` is null, unknown, or its clamped scale equals the current
    one (`:263-277`, `:163-170`; test `:115-146`).
- Advance skips states whose scale equals the previous state's scale (`:163-170`) — this is why a
  square image in a square viewport goes straight from cover to fit.
- If the gesture state is "zoomed by a pinch/pan", a double tap goes **straight to 1×**, position
  zero, regardless of the cycle (`:155-157`).
- Zoom-in target position anchors the tap:
  `t' = clamp((f - vpc)(1 - k) + t·k)` with `k = s'/s`, `vpc` the viewport centre
  (`:298-303`). Zoom-out target is `(0,0)` (`:304-306`).
- Animation: 200 ms, `Curves.easeOut`, `Matrix4Tween` between scale/translation; on completion the
  exact target is applied and re-clamped (`:311-333`). `_snapOnCancel` is true when the target is
  1× so that a new gesture arriving mid-animation snaps to 1× immediately and a following swipe
  pages instead of panning (`:112-120,323`).
- Haptics: `mediumImpact()` on reaching 1× or maxScale (`:357-362`, `leaf_zoomable.dart:125-126`).

Worked example from the test: viewport 800×600, contained 300×200, original 1200×800 →
cover = max(800/300, 600/200) = 3.0; 1:1 = max(1200/800, 800/600) = 1.5; then 1.0
(`leaf_zoom_controller_test.dart:115-126`).

### 2.3 Pinch

- A two-pointer gesture always claims (`leaf_pan_zoom_recognizer.dart:67-77`).
- `newScale = scaleAtStart · details.scale`, clamped to **[1, 5]** (`leaf_zoomable.dart:301-311`,
  `leaf_zoom_controller.dart:130-136`).
- Intended anchor is the focal point (keep the child point under the fingers); the implemented
  formula is the one flagged in §1: it omits the `-vpc` term, so the anchor is correct only when
  the focal point is at the viewport origin. **Implementation should use the mathematically
  correct centre-based form** `t' = (F - vpc)(1 - k) + (t - (F - vpc))·k`, which is exactly what
  `doubleTap` and `wheelZoom` already use.
- No overshoot or rubber band: the clamp is hard on every update. Haptic at the limits.
- Ctrl+wheel (or plain wheel once zoomed) zooms cursor-anchored with
  `newScale = s · (1 - dy·0.001)` (`:139-148`, `leaf_zoomable.dart:320-331`).

### 2.4 Pan clamping

Per axis, independently:

```
half = max(0, (c·s - viewport) / 2)
position = half == 0 ? 0 : clamp(position, -half, +half)
```

(`leaf_zoom_controller.dart:245-259`). Negative `half` never occurs because of the `max`. There is
no rubber band: dragging past an edge stops; releasing somewhere past the edge does not spring
back beyond the clamp because the position was clamped all along.

### 2.5 Fling / inertia

- On gesture end, only if the scale did not change during the gesture (`|Δs| < 0.001`) and the
  release speed is > 300 px/s: `startFling(velocity)` (`leaf_zoomable.dart:313-318`).
- Fling ignores speed < 50 px/s; each ticker frame adds `v/60` px and multiplies `v` by 0.92;
  stops when speed < 5 px/s (`leaf_zoom_controller.dart:174-196`). Position is clamped through
  `_setZoom`, so a fling dies at the image edge.
- Any new scale gesture cancels the fling (`:112-113`), but a motionless tap does not (there is no
  tap-to-stop path despite the comment at `:173`).

### 2.6 Edge interaction with paging

The decision is made **once per gesture**, at the first meaningful move:

1. `LeafPanZoomRecognizer` accumulates the raw finger delta; below 4 px it is treated as jitter
   and decides nothing (`leaf_pan_zoom_recognizer.dart:33,60-68`).
2. Above 4 px it claims (two pointers, or `shouldClaim(delta)`) or rejects immediately. Rejecting
   before the base `ScaleGestureRecognizer`'s own 18-36 px auto-accept is deliberate: it lets the
   parent `PageView` drag (18 px) win (`:9-18,69-84`).
3. `shouldClaim` is true when *either* axis can move:

```
if viewport >= scaled on an axis: that axis is blocked (both corners hit)
else if position is at the min corner: only movement away from min is allowed
     if position is at the max corner: only movement away from max is allowed
     otherwise: free
claim = axis_x_free || axis_y_free
```

(`leaf_zoom_controller.dart:207-243`; sign convention is photo_view's — the finger delta is
negated internally.)

Consequences:

- At 1×, `viewport >= scaled` on both axes, so the pan never claims and horizontal swipes page
  normally.
- Zoomed and mid-image: the pan claims; the PageView never sees the drag.
- Zoomed and already pressed against the edge **at gesture start**: the pan rejects, the PageView
  drag wins, and the ordinary page physics apply.
- Zoomed, started mid-image, reached the edge during the drag: still a pan (claimed); further
  movement is absorbed. A *new* gesture at the edge pages.
- With horizontal paging, the perpendicular (vertical) drag belongs to the viewer's dismiss
  gesture, so a zoomed image clamped on Y releases into dismiss (`leaf_viewer.dart:381-387`; test
  `leaf_viewer_test.dart:135-142`).
- Page commit: Flutter `PageView` physics (half a page, or a fling above the framework velocity
  tolerance). The viewer's dismiss commit is velocity > 800 px/s or > 25 % of the extent
  (`leaf_viewer.dart:257-276`).

### 2.7 Gesture arbitration summary (Flutter)

| Gesture | Winner / effect |
|---|---|
| One-finger drag, zoomed and can move | `LeafPanZoomRecognizer` claims → pan; PageView/dismiss never see it |
| One-finger drag, 1× or blocked at the edge | recognizer rejects at >4 px → PageView drag (horizontal) or viewer dismiss drag (vertical) |
| Two fingers | always claims → pinch/pan |
| Tap | `TapGestureRecognizer` → chrome toggle / `onTap` |
| Double tap | `DoubleTapGestureRecognizer` → zoom cycle; the single tap loses the arena, so chrome is not toggled |
| Long press | not part of the viewer; the app wraps the media in `LeafContextMenu`, so long-press is a context menu and double-tap is zoom (`post_view.dart:1040-1060`) |
| Fling | decays per frame (0.92); cancelled by the next scale gesture; clamped at the edges |

### 2.8 Loading, decode level and rotation

- `LeafZoomable.image` reads the image's pixel size from the image stream and uses it for both
  the contained size and the 1:1 step (`leaf_zoomable.dart:24-40,198-220`).
- While shown at 1× it decodes a half-resolution copy when half still covers the display in both
  orientations and the image is drawn with mipmaps; zooming loads the full resolution and swaps it
  in when decoded; settling back at 1× releases the full copy (`:30-37,181-266,462-471`).
  `decodeFullResolution` opts out.
- Rotation/resize: `updateLayout` recomputes cycle-state scales and re-clamps; the zoom survives
  the rotation (`leaf_zoom_controller.dart:95-106`).
- Reduce motion: not handled by the reference at all. (Only `LeafChrome` has a 200 ms opacity
  animation, unrelated to zoom.)

### 2.9 How the app actually configures it

- Pager: `LeafViewer(pageCount: posts.length + tail, dismissEnabled: false, showPageCounter: false,
  chrome: _chrome, …)` with pages built by `_ImageMedia(post, zoomable: false)`
  (`post_view.dart:602-620,1015,1057`). The inline image is decoded at screen size, not file size
  (`post_view.dart:1455-1474`).
- Double tap on the inline media opens `openZoomView(context, (_) => _ImageMedia(post: post))`
  (`post_view.dart:1046-1056`), i.e. a `LeafViewer` with `pageCount: 1`, `showPageCounter: false`,
  a black backdrop faded by dismiss progress, and a 150 ms fade route
  (`post_page.dart:202-217`). Inside it `_ImageMedia` uses `LeafZoomable.image` on the **full-file
  provider** (`post_view.dart:1488`), which applies the half-res-at-1× / full-on-zoom decode
  policy of §2.8, while the pager's copy is `ResizeImage`d to the screen size.
- A two-finger pinch runs `PinchLift` instead: scale clamped to **[0.8, 8]**, translated with the
  focal point, released with a 220 ms `easeOutCubic` spring-back to scale 1 and shift 0; it is an
  overlay "peek" and never opens the zoom view (`post_page.dart:12-125`, clamps at `:77`, timing
  at `:23,35-38`).
- The zoom view closes on Back or a vertical swipe (`post_page.dart:200-201` prose; the dismiss
  gesture is the standard `LeafViewer` one). There is no next/previous post inside it.

---

## 3. What our shell does today

All in `/mnt/torrents/G_drive_backup/.Projects/SoyDev/leafbooru-rs/gpui/src/lib.rs`.

- Detail is one screen: `Root::detail_view` (`:4788`), media area absolute over the full window
  (`:5988-6085`), details sheet overlaying the bottom ~45 % (`:4833`).
- Full media: the grid thumbnail is drawn under the full image (`still`, `:4951-5010`); both are
  `img(...).size_full().object_fit(ObjectFit::Contain)`. The full image carries
  `.id(("detail-img", post.id))` for GIF/WebP animation (`:4976-4978`). No opacity layers on
  Android (docs/17).
- Paging: a three-page strip (previous thumbnail / current media / next thumbnail) translated by
  `left(px(offset - width))` (`:5999-6037`). Gestures arrive as window-level synthetic
  `ScrollWheelEvent`s in a canvas capture listener (`:6049-6072`), handled by
  `handle_detail_swipe` (`:2239-2338`). Commit at `SWIPE_THRESHOLD = 60` logical px plus a
  horizontal-dominance check (`:72-77`, `:2349-2358`), then a spring settle
  (`spring(900,60,1)`, `:141-148`) that lands the next post (`:2437-2500`). A gesture that starts in
  the top chrome guard (64 px) or on the sheet is ignored (`:79-83`, `:2252-2258`).
- Taps: `media_box.on_click` toggles chrome (`:5965-5968`). There is no double-tap, no pinch, no
  zoom.
- Escape/Back order: settings → sheet → leave detail (`:4082-4100`).

Relevant platform facts for the mapping:

- Pan deltas are axis-locked per gesture (`gestures.rs:32-140,735-790`); the other axis is zeroed.
- After release the recognizer emits its own momentum as further `Moved` scroll events and a final
  `Ended`, using Android `OverScroller` physics with `min_fling_velocity = 50` px/s
  (`gestures.rs:1050-1090`; `vendor/gpui_ce_mobile/src/android/platform.rs:1232-1252`).
- Taps are synthesized as mouse down/up with `click_count` (`gestures.rs:828-860`), so
  `ClickEvent::click_count()` (`interactive.rs:500-503`) is 2 on the second tap within 400 ms and
  16 px.
- No pinch is recognized from touch and extra pointers are ignored (`gestures.rs:15,561-563`).

---

## 4. GPUI CE 0.3 capabilities (file:line)

### 4.1 Painting an image with scale and sub-rect (the important finding)

`Window::paint_image(bounds, image_bounds, corner_radii, corner_smoothing, data, frame_index,
grayscale)` (`gpui-ce-0.3.0/src/window.rs:6460-6479`):

- `visible = bounds ∩ image_bounds`; early-out if empty (`:6480-6487`).
- If `visible == image_bounds`, the whole atlas tile is used; otherwise the UV sub-rect is computed
  by ratio with integer rounding (`:6500-6544`).
- A single `PolychromeSprite { bounds: visible, content_mask, tile: sub_tile, … }` is inserted
  (`:6545-6564`).

So `image_bounds = the full image laid out at `contained × scale` (offset by the pan)` and
`bounds = viewport` gives exactly a zoom: the renderer samples the visible sub-rect and draws it
at viewport bounds, with one draw call. **No transform primitive and no renderer change are
needed.**

The `img` element is a thin wrapper around this: it resolves the image, computes
`object_fit.get_bounds(bounds, data.size(frame))` and calls `paint_image`
(`elements/img.rs:626-655`). `ObjectFit::get_bounds` treats image pixels as **logical pixels**
(`style.rs:40-46`), the same convention as Flutter's 1:1 step.

### 4.2 Transform support

- `PolychromeSprite` (images) has `order, grayscale, opacity, corner_smoothing, bounds,
  content_mask, corner_radii, tile` — **no transform** (`scene.rs:1513-1530`).
- `MonochromeSprite` and `SubpixelSprite` (glyphs) carry `transformation: TransformationMatrix`
  (`scene.rs:1349-1355,1456-1471,1484-1499`), and the shader applies it
  (`gpui_ce_render/shaders/sprites.rs:125,399`). Rotated text is why this exists.
- There is no element-level transform/scale style; `text_transform` is case folding, not geometry
  (`style.rs:647-657`).

A renderer patch could add a `TransformationMatrix` to `PolychromeSprite` (mirroring the
monochrome sprite shader and `paint_bounds`), but the `bounds`/`image_bounds` path already covers
zoom, so this would add fork and shader risk for no capability we need.

### 4.3 Clipping

- `ContentMask { bounds, fade_out }` — a rectangle plus per-edge fade widths
  (`window.rs:2780-2800`); `intersect` combines them (`:2802-2855`).
- `Style::overflow_mask` derives it from `overflow` and `overflow_fade`
  (`style.rs:914-975`); `div` applies it around children with `window.with_content_mask`
  (`window.rs:5285`, `elements/div.rs:3396`).
- The fragment shader discards fragments outside the rect (`is_clipped`) and multiplies by the
  fade alpha (`shaders/sprites.rs:208-267`; `shaders/common.rs:419-432`). This is a hard clip for
  axis-aligned rects only; there is no arbitrary content mask. Rect clipping is all zoom needs.
- Because the clip is a shader discard and not a scissor or layer, there is **no extra render
  pass, target or opacity group** for a clipped image (docs/17 finding #1 is about `.opacity()`,
  which is a different path).

### 4.4 Images, assets, animated frames

- `img()` loads through `ImgResourceLoader` (`img.rs:602-650`); `Window::use_asset` is public
  (`window.rs:5455`), so render code can fetch the same `Arc<RenderImage>` for a path without a
  second decode:
  `window.use_asset::<ImgResourceLoader>(&Resource::Path(path.into()), cx)`.
  `RenderImage::size(frame)` gives the true decoded pixel size, which is what Flutter reads from
  the image stream.
- Animated GIF/WebP frames are advanced by the `img` element's own state, keyed by element id
  (`img.rs:465,528`; shell `:4976-4978`). Anything that replaces `img` with a manual `paint_image`
  loses that unless it reimplements frame timing.
- The atlas uploads a tile once; images larger than 1024 px get their own texture (docs/17 §5.4),
  so the full media is sampled at native resolution and zoom magnification is a linear sample of
  the original, not of a downscaled atlas copy. The atlas sampler is `Linear` for both min and
  mag filtering (`vendor/gpui_ce_wgpu/src/wgpu_renderer/resources.rs:110-111`), with no mipmaps;
  magnification is therefore smooth, and minification never goes below 1× in this design.

### 4.5 Canvas

`canvas(prepaint, paint)` with `prepaint(Bounds, &mut Window, &mut App) -> T` and
`paint(Bounds, T, &mut Window, &mut App)` (`elements/canvas.rs:63-72`), styled like any element.
This is where a manual `paint_image` call would live. The shell already uses a canvas for the
window-level scroll capture (`lib.rs:6049-6072`).

### 4.6 Input

- Raw touches are consumed by `Window::dispatch_touch_event` (`window.rs:7600-7635`); elements only
  see the synthesized mouse events (`window.rs:7660-7680`), and there is no public raw-touch hook
  (`on_mouse_event` is the only public event registration, `window.rs:7183`).
- Synthetic scroll events are dispatched through the ordinary mouse path in Capture then Bubble
  order (`window.rs:7730-7770`), so the existing window-level capture listener sees drags *and*
  momentum.
- `GestureTuning` (400 ms multi-tap, 16 px tap slop, 8 px touch slop, 500 ms long press, 50 px/s
  min fling) (`gestures.rs:163-194`) comes from the platform and is not settable through
  `WindowOptions` (`platform.rs:3673`; consumption at `window.rs:2716-2720`).
- Pinch: types and dispatch exist (`interactive.rs:683-713`, `window.rs:7441-7445`,
  `elements/div.rs:461,3863`) but the Android path never produces them.

### 4.7 Animation and reduce motion

- `with_animation(id, Animation::new(millis(200)).with_easing(ease_out_quint()), |el, delta| …)`
  (`elements/animation.rs:152-167`). Under reduce motion it renders at the end state
  (`animation.rs:175`), so a double-tap zoom animation is reduce-motion-correct by construction.
- `cx.reduce_motion()` is available (`app.rs:1509-1519`); the app already reads
  `LEAFBOORU_REDUCE_MOTION`.

---

## 5. Recommended approach

### 5.1 Primary: layout scaling with `img()` (no renderer change)

Render the media as one clipped box whose size is `contained × scale`, positioned at the centred
resting offset plus pan:

```
media area (viewport vw × vh, .overflow_hidden(), .relative())
└── div().absolute()
        .left(px((vw - cw*s)/2 + tx))
        .top (px((vh - ch*s)/2 + ty))
        .w   (px(cw*s))
        .h   (px(ch*s))
    └── img(path).size_full().object_fit(ObjectFit::Contain).id(("detail-img", post.id))
```

- `c = contain(viewport, image_aspect)`; the box has the image's aspect, so `Contain` fills it
  exactly and the image is not stretched even if the metadata is slightly off (it letterboxes
  instead — see risks).
- One `PolychromeSprite`, one draw call, one texture. The visible fill is
  `viewport ∩ image_rect`; the shader clip discards the rest inside the viewport and the hardware
  clips the triangle to the viewport, so the cost is bounded by `vw·vh`, exactly like any
  full-bleed image. At 1× it is the contained rect, i.e. the same cost as today.
- No offscreen target, no opacity group, no filter boundary. Do not put `.opacity()` on this
  subtree (docs/17 finding #1).
- Pan frames change `left/top` on an absolutely positioned node (its size is unchanged); scale
  frames change the four style values, which
  cause a taffy re-layout of the detail subtree. The existing strip already changes `left` every
  drag frame and was measured at 120 fps (docs/18 "Detail view / PageView"), so this path is
  proven.
- Cache the decoded size from `window.use_asset::<ImgResourceLoader>` and use it for `c` and the
  1:1 step, matching Flutter's stream-derived size; fall back to the preview's aspect while the
  full file loads, then to `Post.width/height`.

Expected per-frame cost on the phone (extrapolated from docs/18): the still at 1× shades its
contained area (≤ one viewport); fully zoomed it shades one viewport ≈ 2.6 Mpx, which the grid
measurement prices at ~5 ms GPU for image sampling. Current detail frames are 4.7-7.4 ms GPU
(docs/18), so zoomed panning can add roughly 1-3 ms. Mitigation already available: skip the
preview `img` once `detail_ready` and `scale > 1` (today both preview and full image are drawn,
stacked, and the preview is fully covered while zoomed).

### 5.2 Alternative: canvas + `paint_image` (only if 5.1 hits a wall)

Draw with `bounds = viewport`, `image_bounds = zoomed image rect`. This is the same primitive
path, but the layout node stays viewport-sized and the UV sub-rect is computed explicitly. Costs:
manual `use_asset` loading, manual fallback/error UI, and loss of the `img` element's animated
frame state unless frame timing is reimplemented. Recommended only if oversized layout nodes
prove to be a problem (they are not expected to be) or if exact UV cropping is wanted.

### 5.3 Rejected: renderer patch with a transform on `PolychromeSprite`

It duplicates what `bounds`/`image_bounds` already does, requires forking gpui-ce and editing
`gpui_ce_render` shaders, and buys nothing for zoom. Keep it in reserve only if a future effect
needs rotation or non-axis-aligned scaling.

---

## 6. State model and algorithm (pseudocode)

### 6.1 State

```rust
struct DetailZoom {
    post: Option<PostId>,      // state belongs to this post; reset on select_detail
    scale: f32,                // 1.0 = contained
    tx: f32, ty: f32,          // translation from the centred position, logical px
    cycle: ZoomCycle,          // Initial | Covering | Original | Gesture
    anim: Option<ZoomAnim>,    // double-tap animation
    pan: Option<PanGesture>,   // current gesture claim state
    tap_gen: u64,              // single-tap chrome-toggle generation
}

enum ZoomCycle { Initial, Covering, Original, Gesture } // Gesture = zoomed by pinch/pan

struct PanGesture {
    decided: bool,
    active: bool,              // claimed as pan (else paging owns the gesture)
    acc: (f32, f32),           // accumulated delta before the 4 px decision
}

struct ZoomAnim {
    gen: u64,                  // element id + stale-timer guard
    from: (f32, f32, f32),     // scale, tx, ty
    to:   (f32, f32, f32),
    painted: Rc<Cell<(f32, f32, f32)>>, // written by the animator every frame
}
```

Geometry helpers (viewport `vw,vh`; contained `cw,ch`; image pixels `ow,oh`):

```rust
fn contain(vw, vh, aspect) -> (cw, ch) {
    if vw / vh > aspect { (vh * aspect, vh) } else { (vw, vw / aspect) }
}

fn clamp_pos(t: (f32, f32), s: f32, c: (f32, f32), vp: (f32, f32)) -> (f32, f32) {
    let half_x = (((c.0 * s) - vp.0) / 2.0).max(0.0);
    let half_y = (((c.1 * s) - vp.1) / 2.0).max(0.0);
    (if half_x == 0.0 { 0.0 } else { t.0.clamp(-half_x, half_x) },
     if half_y == 0.0 { 0.0 } else { t.1.clamp(-half_y, half_y) })
}

fn scale_for(cycle, vp, c, o) -> f32 {          // matches leaf_zoom_controller:263-279
    match cycle {
        Initial | Gesture => 1.0,
        Covering  => (vp.0 / c.0).max(vp.1 / c.1).clamp(1.0, MAX_SCALE),
        Original  => (o.0 / vp.0).max(o.1 / vp.1).clamp(1.0, MAX_SCALE), // 1/min(vw/ow, vh/oh)
    }
}
```

### 6.2 Double tap

```rust
fn on_click(click_count: usize, focal: (f32, f32), vp: (f32, f32), c, o) {
    if click_count >= 2 {
        cancel_chrome_toggle();          // see 6.6
        double_tap(focal, vp, c, o);
    } else {
        schedule_chrome_toggle(400ms);   // gpui multi_tap_interval
    }
}

fn double_tap(focal, vp, c, o) {
    cancel_zoom_anim_or_fling();         // reference cancelGesture, :112-120
    if zoom.cycle == Gesture && zoom.scale > 1.001 {
        animate_to(1.0, (0.0, 0.0));     // reference :155-157
        return;
    }
    // Advance until the state's scale differs, or the cycle returns to the start
    // (leaf_zoom_controller:159-170). A state whose scale equals the previous one
    // is skipped, so a square image in a square viewport goes cover -> fit.
    let mut prev_state = zoom.cycle;
    let mut prev_scale = scale_for(prev_state, ..);
    let mut next_state = zoom.cycle;
    let mut next_scale = prev_scale;
    loop {
        prev_scale = next_scale;
        prev_state = next_state;
        next_state = next_state.next();   // Initial -> Covering -> Original -> Initial
        next_scale = scale_for(next_state, ..);
        if prev_scale != next_scale || next_state == zoom.cycle { break; }
    }
    if prev_scale == next_scale { return; }   // nothing to do
    let s1 = next_scale;
    let t1 = if s1 > zoom.scale {
        // centre-based focal anchor (the correct form of leaf_zoom_controller:299-303)
        let k = s1 / zoom.scale;
        let vpc = (vp.0 / 2.0, vp.1 / 2.0);
        clamp_pos(((focal.0 - vpc.0) * (1.0 - k) + zoom.tx * k,
                   (focal.1 - vpc.1) * (1.0 - k) + zoom.ty * k), s1, c, vp)
    } else { (0.0, 0.0) };
    zoom.cycle = next_state;
    animate_to(s1, t1);
}

fn animate_to(s1, t1) {
    if cx.reduce_motion() { zoom.scale = s1; zoom.(tx,ty) = t1; return; } // with_animation also
                                                                          // ends at target
    let gen = bump();
    let painted = Rc::new(Cell::new((zoom.scale, zoom.tx, zoom.ty)));
    zoom.anim = Some(ZoomAnim { gen, from: .., to: (s1, t1.0, t1.1), painted: painted.clone() });
    // In detail_view: element.with_animation(
    //     ("detail-zoom", gen),
    //     Animation::new(millis(200)).with_easing(ease_out_quint()),
    //     move |el, d| { let v = lerp(from, to, d); painted.set(v); apply(el, v) })
}
```

Commit rule: at the start of the next `detail_view` (and at the start of any gesture), copy
`anim.painted` into `zoom.scale/tx/ty`; if the painted value equals the target, clear `anim`.
On gesture start, stop the animation at the painted value, except when the target is 1×, in which
case snap to 1× immediately (reference `_snapOnCancel`, `:112-120,323`).

### 6.3 Pan and edge claim (per gesture)

```rust
// TouchPhase::Started (start position already filtered by the chrome/sheet guards)
fn pan_start() { zoom.pan = Some(PanGesture { decided: false, active: false, acc: (0,0) }); }

// TouchPhase::Moved
fn pan_move(dx: f32, dy: f32) {
    let Some(g) = &mut zoom.pan else { return };
    if !g.decided {
        g.acc.0 += dx; g.acc.1 += dy;
        if g.acc.0.abs() + g.acc.1.abs() <= CLAIM_SLOP { return; }   // 4 px, reference :33
        g.decided = true;
        let d = g.acc;
        g.active = zoom.scale > 1.001 && can_move(d);
        if !g.active {
            // hand the gesture to the existing paging code, from the accumulated delta
            self.detail_swipe_seed(d);
            return;
        }
        cancel_zoom_anim_on_gesture();   // snap to 1x if it was heading there
    }
    if g.active { pan_by(dx, dy); }      // includes platform momentum events
    else { self.handle_detail_swipe_move(dx, dy); }
}

fn can_move(d: (f32, f32)) -> bool {     // reference :207-243, in content-drag sign
    let half_x = ((c.0 * s) - vp.0) / 2.0;
    let half_y = ((c.1 * s) - vp.1) / 2.0;
    let free_x = half_x > 0.0 && ((d.0 > 0.0 && tx < half_x) || (d.0 < 0.0 && tx > -half_x));
    let free_y = half_y > 0.0 && ((d.1 > 0.0 && ty < half_y) || (d.1 < 0.0 && ty > -half_y));
    free_x || free_y
}

fn pan_by(dx, dy) {
    let t = clamp_pos((tx + dx, ty + dy), s, c, vp);
    if t != (tx, ty) { tx = t.0; ty = t.1; cx.notify(); }
}
```

- Platform momentum after `Ended` arrives as further `Moved` scroll events; feeding them through
  `pan_move` gives inertia for free, frame-rate independent, with Android's spline, and the clamp
  kills it at the edges. This replaces the reference's 0.92/frame fling (§2.5), which is both
  weaker (300 px/s entry) and frame-rate dependent.
- Because the recognizer axis-locks, `d` has one non-zero component per gesture (§1). Panning is
  therefore one axis per gesture in phase 1.

### 6.4 Edge release to paging

- Decision at claim time (6.3). If the gesture is claimed as a pan, paging never happens in that
  gesture, even when the clamp is reached (reference semantics, §2.6).
- If the claim fails (at the edge), seed the existing `DetailSwipe` with the accumulated delta and
  run the normal strip. Before starting the strip, **reset the zoom to 1×** so the next post opens
  at fit and the strip's thumbnails are meaningful; the strip currently draws only grid
  thumbnails for neighbours, and a zoomed current page would otherwise overdraw or be overdrawn
  by them (z-order: pages are prev/current/next, and `next` is painted last at `:6005-6007`).
  The reset is a visible snap at the start of that page drag; the alternative is per-post zoom
  state (a small map keyed by post id) plus fixing that z-order, which the reference gets for free
  from `allowImplicitScrolling` (`leaf_viewer.dart:339-341`).
- Commit threshold: keep the shipped 60 px rule for now (`lib.rs:77`). It is more sensitive than
  Flutter `PageView` (half a page or a fling above the framework tolerance, §2.6); changing it is
  a separate feel decision. The doc records the difference rather than silently retuning.
- If a page settle is running when a gesture starts, the existing overtake logic
  (`:2261-2286`) still applies. If a double tap arrives during a settle, call
  `reset_detail_swipe()` (snap the strip back, do not switch posts) and then zoom the current
  post — the closest analogue of `cancelGesture` (`:112-120`) in a one-post-at-a-time model.
- `select_detail` must reset `detail_zoom` (it already resets the swipe, `:2178`).

### 6.5 Rendering the zoomed media

```rust
fn zoom_layer(vw, vh, c, z, still: AnyElement) -> AnyElement {
    let s = z.scale;
    let w = c.0 * s; let h = c.1 * s;
    let left = (vw - w) / 2.0 + z.tx;
    let top  = (vh - h) / 2.0 + z.ty;
    div().absolute().left(px(left)).top(px(top)).w(px(w)).h(px(h)).child(still)
}
```

Inside the media area's `.overflow_hidden()` (`lib.rs:6073-6079`). If `z.anim` is live, wrap the
positioned div in `with_animation(("detail-zoom", gen), …)` instead of using the committed values.
When `s > 1.001`, draw only the full image (drop the preview layer under it) and render only the
current page (or the strip with the neighbour thumbnails, see 6.4) — the neighbours are only ever
visible during a page gesture, which cannot start while a pan is claimed.

### 6.6 Double tap vs chrome toggle

The platform labels the second tap with `click_count == 2` (`gestures.rs:828-860`), so:

```rust
fn on_click(event, cx) {
    if event.click_count() >= 2 {
        self.tap_gen += 1;                 // invalidates a pending single-tap timer
        self.double_tap_at(event.position());
    } else {
        let gen = self.tap_gen + 1; self.tap_gen = gen;
        // 400 ms = GestureTuning::default().multi_tap_interval (gestures.rs:187-188)
        self.chrome_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(400)).await;
            let _ = this.update(cx, |this, cx| {
                if this.tap_gen == gen { this.chrome = !this.chrome; cx.notify(); }
            });
        }));
    }
}
```

This preserves the reference's behaviour that a double tap does **not** toggle chrome
(`leaf_zoomable.dart:370-383`). Cost: the chrome toggle is delayed 400 ms on touch, which matches
Flutter's double-tap timeout feel. On desktop, where taps come from a real mouse, the same code
path works but a click is delayed too; consider toggling immediately on desktop
(`cfg(not(target_os = "android"))`) since double-click is a mouse convention users expect to be
immediate.

### 6.7 Pinch (requires a `gpui_ce_mobile` patch — it is already vendored)

`PinchEvent { position, delta, phase }` (`interactive.rs:683-713`), `.on_pinch`
(`elements/div.rs:461`), and `PlatformInput::Pinch` dispatch (`window.rs:7441-7445`) already
exist. The Android platform (ours) never emits one. Patch point: the per-touch fan-out in
`vendor/gpui_ce_mobile/src/android/window.rs:1740-1810` (`self.window.on_touch`), which already
sees every pointer through `host::motion_event` (`host.rs:677-700`):

```text
keep active: Map<raw_pointer_id, Point<logical px>>
on Started when active.len() == 2:
    emit TouchPhase::Cancelled for the touch id gpui-ce is tracking (stop the 1-finger pan)
    pinching = true; span0 = |p1 - p2| (max 1)
    emit PinchEvent { position: midpoint, delta: 0.0, phase: Started }
on Moved while pinching:
    emit PinchEvent {
        position: midpoint,
        delta: (span - last_span) / last_span,   // "0.1 is 10% zoom in" per docs
        phase: Moved,
    }
on a finger up / cancel while pinching:
    emit PinchEvent { position: midpoint, delta: 0.0, phase: Ended }
    pinching = false; suppress raw touches until all pointers lift
```

App side: `window.on_mouse_event(|e: &PinchEvent, phase, ..|)` in Capture; on `Started` record the
current scale, on `Moved` apply `scale = (scale0 * (1 + Σdelta))` clamped and anchor at
`e.position` with the correct focal formula, on `Ended` keep the result (no spring — Flutter's
pinch does not spring either). Turning the first finger's pan into a `Cancelled` is what
`FlingGuard` already does for fling overtake, so the pattern exists in the same file
(`fling_guard.rs`). This patch also disables the app's one-finger pan for the rest of that touch
sequence, which is the desired arbitration.

Do **not** attempt to relax the axis lock inside gpui-ce from the app; it is `pub(crate)` and
per-gesture. A follow-up could add a `GestureTuning` flag in a gpui-ce fork if free 2D panning is
required without pinch.

### 6.8 Rotation, loading, reduce motion

- On viewport change (`vw,vh` from `window.viewport_size()` each render): recompute `c`; if
  `cycle` is `Covering`/`Original`, recompute its scale; clamp `tx/ty`; if the app is mid-pan,
  re-clamp too (reference ignores layout changes while interacting, `:100`; our pan state is
  simpler and re-clamping is harmless).
- Loading: use the preview's decoded aspect for `c` until `detail_ready`, then the full image's
  `RenderImage::size(0)`, falling back to `Post.width/height`. The zoom box wraps the still
  (preview + full) so a zoom does not jump when the full image replaces the preview; hide the
  preview when the full image is ready and `scale > 1`.
- Enable gestures only when a preview or the full image exists. Before that, a double tap does
  nothing (reference disables via `enabled`, `leaf_zoomable.dart:38-40,351`).
- Reduce motion: `with_animation` already renders at the end state
  (`elements/animation.rs:175`), so keep the element animation and skip the explicit
  `cx.reduce_motion()` branch unless you want the state committed in the same frame. If
  momentum-driven panning should also be suppressed under reduce motion, ignore post-`Ended`
  `Moved` events (track that the gesture ended) — opt-in, because direct manipulation itself is
  not animation.
- Back order (`lib.rs:4082-4100`): while `scale > 1.001`, Back should exit zoom (set 1× /
  clear zoom) before the sheet/close path. This mirrors the app's zoom overlay Back. Desktop:
  also add wheel zoom with the reference's cursor-anchored `s · (1 - dy·0.001)` and the same
  clamp; the shell already receives real wheel events on desktop through the same listener.

---

## 7. Flutter → shell mapping table

| Reference behaviour | Shell implementation |
|---|---|
| scale relative to contained, 1.0 rest | same definition; `c = contain(viewport, aspect)` per render |
| max 5.0, min 1.0 | `MAX_SCALE = 5.0`, `MIN_SCALE = 1.0` |
| double-tap cycle fit → cover → 1:1 → fit | same, with `gpu`'s `click_count >= 2`; 1:1 from decoded pixels (pixels as logical px) |
| 200 ms `Curves.easeOut` | 200 ms `ease_out_quint` via `with_animation` (project motion policy; curve differs slightly) |
| anchor at tap point | centre-based formula (§6.2), same as reference `doubleTap` |
| pinch 1-5, focal anchor | needs §6.7 patch; use the corrected focal formula |
| pan clamp, no rubber band | `clamp_pos` (§6.3) |
| fling 0.92/frame, 300 px/s entry | platform momentum (Android spline, 50 px/s entry) for free; no custom fling |
| claim once at >4 px, page when blocked | same rule in `pan_move`; seed `DetailSwipe` on rejection |
| PageView commit (half page / fling) | shipped 60 px rule kept; noted as a deliberate difference |
| vertical dismiss at a Y edge | not part of detail today; would be a separate detail-dismiss gesture, out of scope |
| tap toggles chrome, double tap does not | delayed chrome toggle (§6.6) |
| Back / swipe closes zoom overlay | Back exits zoom to 1× before leaving detail |
| half-res decode at 1×, full on zoom | not applicable: detail already downloads the full file; hide the preview under the full image when zoomed |
| per-page zoom state survives paging | reset on `select_detail` (one post at a time; paging is impossible while zoomed) |
| app's PinchLift peek (0.8-8, spring back 220 ms) | not planned for phase 1 (no pinch input); if added, it is a separate overlay and must not create an opacity layer on Android |

---

## 8. Risks and limitations

1. **One-axis pan per gesture (high).** The platform recognizer axis-locks; Flutter pans freely.
   Phase 1 is one axis at a time (drag horizontally, then vertically). Fixing it needs a gpui-ce
   fork flag or a mobile-side synthetic 2D scroll mode. This is the largest UX gap.
2. **No pinch without a platform patch (high).** The patch is confined to the vendored
   `gpui_ce_mobile` and uses the existing `PlatformInput::Pinch`; it must cancel the tracked touch
   and suppress touches until all fingers lift, or the one-finger pan and pinch will fight.
3. **Double-tap chrome delay (medium).** `multi_tap_interval` is fixed at 400 ms and not settable
   through `WindowOptions`; a chrome toggle on touch is delayed. Desktop should toggle
   immediately.
4. **Metadata/aspect mismatch (medium).** `Post.width/height` may disagree with the decoded file
   (rotated JPEG, source error). `Contain` inside a mismatched box letterboxes, so the image is
   not distorted, but the clamp extents and the 1:1 step are wrong. Prefer the decoded size from
   `window.use_asset::<ImgResourceLoader>`; treat `width/height == 0` as "zoom disabled until
   decoded".
5. **Oversized layout nodes (low).** At 5× on a 1220×2712 phone the image node is up to
   ~6100×13560 logical px. Taffy handles absolute nodes with explicit sizes cheaply, and the
   fill is clipped, but this should be measured with the `shaded=`/`gpu=` counters; if it ever
   bites, switch to §5.2.
6. **Zoom fill cost (medium).** A zoomed image shades a full viewport; docs/18 prices that class
   of image work at ~5 ms GPU. The current detail frame is 4.7-7.4 ms, so zoomed panning may
   approach the 8.3 ms budget. Remove the stacked preview while zoomed; measure before touching
   the renderer.
7. **Z-order with the three-page strip (medium).** Neighbour pages are painted after the current
   page (`lib.rs:6005-6007`), so a zoomed overflow could be overdrawn by the next thumbnail.
   Render the current page alone while zoomed, or reset zoom before starting a page interaction.
8. **Reference pinch-anchor bug (low, informational).** Port the centre-based formula, not
   `scaleUpdate`'s. The unit tests do not catch it because clamping hides the drift.
9. **Fling feel differs (low).** Android spline with 50 px/s entry vs the reference's 0.92/frame
   with 300 px/s entry and its 60 Hz assumption. Ours is frame-rate independent; the entry
   threshold is lower, so slow releases drift a little further.
10. **GIF/WebP zoom (low).** Scaling the `img` element preserves animation because the element id
    is unchanged. Any move to a manual `paint_image` loses frame advance.
11. **Hitboxes (low).** A huge `img` hitbox sits inside the media area; the top chrome and sheet
    are painted later and win hit-testing. Verify taps on the sheet handle still reach it while
    zoomed.

---

## 9. Suggested implementation order (no device work in this document)

1. Media-only layout scaling with `detail_zoom` state, no gestures: verify the image draws
   identically at 1× (shaded area, no new pass) and correctly at a hard-coded 2×.
2. Double tap (cycle + 200 ms animation + chrome delay), desktop wheel zoom behind the same
   clamped model.
3. Pan with claim/edge rule + platform momentum; render the current page alone while zoomed.
4. Edge release into the existing `DetailSwipe`; reset zoom on landing and on Back.
5. Decoded-size lookup via `window.use_asset::<ImgResourceLoader>`; drop the loaded/empty
   transitions; rotation re-clamp.
6. Optional: `gpui_ce_mobile` pinch patch (§6.7), then tune the claim slop and momentum entry.

Gate: the grid and detail numbers in docs/18 (120 fps scrolling; 4.7-7.4 ms detail GPU) must not
regress at 1×; zoomed panning should stay within one viewport of image fill and add no render
passes (watch `passes=`, `gpu=`, `shaded=` on the branch's instrumentation).
