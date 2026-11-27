# gpui-ce patch: texture surfaces on Android

Based on gpui-ce 0.3.0 (crates.io). The `Surface` element's
`SurfaceSource::Texture` path (as opposed to the platform-native surface) is
compiled behind desktop-only cfg attributes upstream. Android needs it for
software video: mpv decodes into RGBA, we upload that into a `wgpu::Texture`,
and the element composites it.

Patch: allow the texture-source variant and its draw path on Android
(`src/elements/surface.rs`, plus the texture-surface hooks in the vendored
`gpui_ce_wgpu`). See `docs/21-MPV-ANDROID-EXPERIMENT.md`.

# gpui-ce patch: cancel post-release touch momentum

`Window::cancel_touch_momentum()` (with `TouchGestureRecognizer::cancel_momentum`
in `src/gestures.rs`) drops a running fling. Needed when the view that started
the touch gesture goes away — closing the detail page used to leave momentum
that scrolled the grid underneath.

Patch: expose `momentum.take()` through the window. Small and generic; a
candidate upstream PR.
