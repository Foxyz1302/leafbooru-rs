# vendor/gpui-mobile — local patches

Vendored from `longbridge/gpui-mobile` (package `gpui-pre-mobile`, library
`gpui_mobile`; the same codebase as `itsbalamurali/gpui-mobile`). It supplies the
whole mobile `Platform` / `PlatformWindow` / `PlatformTextSystem` implementation;
`gpui-pre`/`gpui-fast` have no built-in Android backend.

## 1. Engine: gpui-pre 0.3.10 → gpui-fast 0.1.19 (wgpu 30.0.1)

`Cargo.toml` now maps:

- `gpui = { package = "gpui-fast", version = "0.1.19", default-features = false }`
  (gpui-fast's library name is also `gpui`, so imports are unchanged)
- `gpui_wgpu = { package = "gpui-fast-wgpu", version = "0.1.19" }` (same library
  name `gpui_wgpu`)

This is the only pairing that matches `gpui-kit 0.11.0` with the `gpui-fast`
feature: `gpui-pre-wgpu` has no public external-texture path, and mixing
`gpui-pre`/`gpui-fast` would produce two incompatible GPUI `App`/`Window` types.

The following were removed because the pinned `gpui-fast-wgpu` provides them (or
they are unnecessary):

- `[patch.crates-io] gpui-pre-wgpu = { path = "vendor/gpui-pre-wgpu" }` and its
  vendored headless-renderer copy. `offscreen` was a 0.3.10-only feature; upstream
  gpui-fast-wgpu has no equivalent public headless constructor.
- the empty Flutter-style feature stubs (`url_launcher`, `clipboard`, …) and the
  `offscreen` feature's `gpui_wgpu/offscreen` dependency. All package modules are
  still present; the features were never implemented.

## 2. `WgpuContext::new` gained a surface config

`src/android/window.rs` `create_context` now passes the `WgpuSurfaceConfig`
through to `WgpuContext::new(instance, &surface, config, None)` — the 0.3.14+
four-argument form. The probe surface selects its adapter with the same config the
renderer will use.

## 3. Two-finger pinch (Android)

Neither upstream fork implemented Android pinch (the itsbalamurali fork's pinch
is iOS-only). Added:

- `src/android/mod.rs`: `PinchPoint { x, y, delta, phase }` (physical pixels,
  log-scale delta, phase 0 start / 1 move / 2 end).
- `src/android/host.rs`: `Command::Pinch`; `motion_event` derives a pinch from
  the first two pointers whenever two or more are down, cancels the first
  finger's pan on the first sample, and swallows the touch stream until the
  extra finger lifts. `host::Pointer` already carried each pointer's id/x/y.
- `src/android/window.rs`: `on_pinch` / `handle_pinch` callback plumbing, and
  `AndroidPlatformWindow::on_input` converts each sample into
  `gpui::PlatformInput::Pinch(PinchEvent { position, delta, modifiers, phase })`.
- The Java host must pass **all** pointers (see
  `android/gradle/.../LeafbooruActivity.java` `onTouchEvent` →
  `nativeTouch(int action, int index, int[] ids, float[] xs, float[] ys)`).

## 4. Deliberately not ported

- `offscreen` / headless renderer (see §1).
- The longbridge multi-host accessibility code was kept as-is; it compiles
  against gpui-fast's `a11y_init`/`a11y_tree_update`.
- Safe-area insets are still derived from the content rect. Feeding the exact
  Java `WindowInsets` (including the IME height) needs a setter on
  `AndroidWindow`; the JNI entry point exists in the app crate as a logging
  stub (`TODO(android-insets)`).

## 4. Safe-area insets that arrive before the first surface (2026-11-28)

The app now feeds the real Java insets (`LeafbooruActivity.nativeInsets` →
`host::update_insets`), and they arrive from the activity's first layout pass —
**before** `onSurfaceCreated`. `Command::Insets` only applied them when a window
was already attached, so the process started with zero insets and
`Window::insets()` stayed zero; the app bar sat under the status bar. The host
keeps them in `PENDING_INSETS` and applies them when the window is created.
Verified on the phone: `top=50.8px bottom=15.8px` reach the view.
