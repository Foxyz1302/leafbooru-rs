# 08 — Animation audit and motion policy

Read-only audit, 2026-11-26, against gpui-ce 0.3.0. Applies to `gpui/src/main.rs`.

## API facts (verified)

- `AnimationExt::with_animation(id, Animation::new(duration), |el, delta| …)`; stable id per element; change the id (e.g. generation) to replay. One-pass animations render **delta = 1.0 (end state)** under reduce motion.
- `Animation::with_easing`, `.repeat()`, `.repeat_synced()`, `.with_max_fps(f32)`.
- Easing helpers: `linear`, `quadratic`, `ease_in_out`, `ease_out_quint`, `bounce`, `pulsating_between`. No `ease_out_cubic`/elastic.
- Springs: `spring(stiffness, damping, mass)` + `SpringAnimation::new(config).to(target)` + `.with_spring(id, anim, |el, value| …)`. Reduce motion jumps to target.
- Style transitions: `.transitions(|t| t.bg(millis(120)).text_color(…).border_color(…).opacity(…))`; props include bg, border_color, text_color, opacity, size, inset, rounded, ring. Needs ids on repeated elements. Reduce motion jumps to target.
- `.hover(...)` / `.active(...)` for state styles.
- `App::set_reduce_motion(bool)` / `reduce_motion()`; GPUI does **not** read the OS. This app exposes only `LEAFBOORU_REDUCE_MOTION=1` (env).
- Element styling has no transform/scale/rotate (`Style` has none; gpui-ce element-transform PRs #309–312 were closed unmerged and painted-scale #340 is open). But `Svg::with_transformation(Transformation::{scale, rotate, translate})` is a **draw-only** transform (layout and hitbox unchanged), and `Window::paint_svg` / `Window::paint_image` accept a `TransformationMatrix` / animated `image_bounds`, so SVG icons and canvas-painted rasters can scale/rotate without reflowing the grid. No built-in Hero/shared-element; a manual one needs bounds captured in prepaint/canvas, a `deferred`/`anchored` overlay, and an animation/spring.
- `ScrollHandle::offset()` is readable in render and wheel scrolling already notifies the owning view, so a scroll-linked opacity in that view adds **no extra rebuild**. `overflow_fade` is a static edge mask, not scroll-aware.
- Spinners are possible without a custom Element: `svg().data(SVG_BYTES).with_transformation(Transformation::rotate(radians(...)))` inside `with_animation(..., Animation::new(...).repeat_synced().with_max_fps(20.))`. The cost is the root re-render per frame (see below), not a capability limit.
- Active animations re-render the whole `Root` per frame; keep them short and bounded.

Flutter reference durations: grid image fade 150 ms; detail sheet snap 220 ms easeOutCubic; chrome/sheet fade 200 ms; page route fade 150 ms; skeleton pulse 900 ms 0.35–0.7; desktop chrome auto-hide disabled.

## Applied / in progress

- Detail fullscreen viewer + spring-driven bottom details sheet (damping tuned to limit overshoot).
- Toast entrance (180 ms opacity + 6 px rise) and exit (150 ms fade).
- Detail media fade-in 200 ms keyed by post + cached path.
- Settings card entrance (170 ms rise/fade) + scrim fade.
- Grid thumbnail fade-in 150 ms.
- Hover/press style transitions (120–150 ms) on buttons, cards, badges, chips.
- Tile hover no longer changes border width (layout shift); constant transparent 2 px border with animated colour.
- Spinners: an embedded SVG arc rotated draw-only (`svg().data(...)` + `Transformation::rotate`) at 20 fps for search, paging, sign-in, detail image/video loading, video buffering.
- Indeterminate progress bar under the status bar while searching/paging (static 35% segment under reduce motion).
- Static `overflow_fade` edges on the grid, detail sheet and settings content.

## Do NOT animate (cost-based, not capability-based)

- **Scroll position itself** or scroll-driven animation that rebuilds extra work per frame. A scroll-linked opacity in the scrolling view is fine (scroll already notifies).
- **Whole-card scale/rotate/pop**: no element transform; animating width/height/inset reflows every frame. SVG/canvas-painted images can scale draw-only.
- **Loops/shimmer in a populated grid**: any active animation requests a frame, notifies the owning view, and `mark_view_dirty` dirties that view plus every ancestor — this app has one `Root` view, so the whole element tree rebuilds per frame. `with_max_fps` throttles `with_animation` loops; reduce motion stops them.
- **Looping shimmer per tile**: same root-rebuild cost, permanently.
- **Layout-animated entrances in lists** (relayout per frame).
- **Decode/blur/offscreen effects.**
- **Desktop chrome auto-hide** (Flutter intentionally disables it).
- **Grid skeletons before page 1** (no aspects to lay out).
- **Hero/shared-element** (no built-in; manual preparation needed).

## Animated GIF / WebP

- `Img` **must have a stable element id**: gpui keeps frame state per `GlobalElementId`; without `.id(...)` it never advances or requests frames. Use `img(path).id(("thumb-img", post_id))` etc. (Load-bearing; do not remove the ids.)
- It also requires an active window and `!reduce_motion`.
- The full/detail variant must use the **original `file_url`** for animated formats. Sources serve a static resized `sample_url` (often JPEG); `remember` now prefers `file_url` for `gif`/`webp` posts. Cache keys were bumped to `v4` so an old cached static sample cannot shadow the original.
- Grid thumbnails intentionally keep static previews; animating many GIFs re-renders the root every frame.
- Cost: an animated `Img` calls `request_animation_frame()` on every layout pass (not once per GIF delay); there is no `with_max_fps` for `Img`. Keep animated media to the detail viewer.

## Guidance

- Prefer 150–250 ms and `ease_out_quint`; one easing for one-shots.
- Springs only for reversible state (detail sheet); keep damping ratio near 1 unless bounce is intentional.
- Every animated element must have a correct static end state; reduce motion renders it.
- Entrance animations on file arrival cannot wait for image decode (`img` has no on-load event); the fade may finish on the loading placeholder on slow decodes — acceptable.
