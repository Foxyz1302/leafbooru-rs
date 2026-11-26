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
- No transform/scale/rotate style exists (only `Filter::Blur`). No Hero/shared-element transition.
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

## Do NOT animate

- Scroll position or scroll-edge fades (whole-grid rebuild per frame).
- Scale/rotate/pop (unsupported; would relayout via width/height).
- Looping shimmer/pulse in a populated grid (permanent full-root re-render).
- Layout-animated entrances in lists (relayout per frame).
- Decode/blur/offscreen effects.
- Desktop chrome auto-hide (Flutter intentionally disables it).
- Grid skeletons before page 1 (no aspects to lay out).
- Rotating spinners (needs a custom canvas arc; the sign-in dots already animate).
- Hero/shared-element grid→detail transitions (no transforms).

## Guidance

- Prefer 150–250 ms and `ease_out_quint`; one easing for one-shots.
- Springs only for reversible state (detail sheet); keep damping ratio near 1 unless bounce is intentional.
- Every animated element must have a correct static end state; reduce motion renders it.
- Entrance animations on file arrival cannot wait for image decode (`img` has no on-load event); the fade may finish on the loading placeholder on slow decodes — acceptable.
