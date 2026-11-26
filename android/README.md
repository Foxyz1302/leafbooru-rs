# Android path (documented, deferred)

The shared `core` crate is target-agnostic and already builds for any host;
`renderer` is wgpu-only and never imports egui. Only an Android *entry* is
missing. This crate is the stub for that entry.

## Verified on this machine

- NDK **28.2.13676358** is installed at
  `/opt/android-sdk/ndk/28.2.13676358` (its `clang` is present).
- `adb devices` reports no attached device.
- The Android Rust standard library is **not** installed:
  `/usr/lib/rustlib/aarch64-linux-android` does not exist, and there is no
  `rustup` binary to add it. `cargo check --target aarch64-linux-android`
  therefore fails before reaching our code, so no Android artifact can be
  produced or run here. The host check/test of this stub is green.

## What has to be installed elsewhere

1. Install `rustup`, then `rustup target add aarch64-linux-android`.
2. Export `ANDROID_NDK_HOME=/opt/android-sdk/ndk/28.2.13676358` (or the
   equivalent NDK on that machine).
3. Use `cargo-ndk` or set
   `CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER` to the NDK `clang`, with the
   matching `CC`/`AR`, and install API 33+ platform packages.
4. Cross-check first:
   `cargo check -p leafbooru-android-stub --target aarch64-linux-android`.

## Entry crate shape

- eframe 0.37 has `android-native-activity` / `android-game-activity`
  features; a thin binary crate can enable one and reuse the same
  `eframe::App` implementation as `desktop`, with `core` state unchanged.
  A GameActivity shell additionally needs a Java/Kotlin host, which is out
  of scope for this slice.
- The desktop UI code must stay in `desktop/`; only the entry crate is
  platform-specific. `core` must never gain egui/eframe dependencies.

## Media path (deferred, but the seam is already in place)

- Desktop mpv-engine's exported frames depend on Linux DMA-BUF/GBM and are
  not available on Android. Video is therefore deferred rather than
  emulated.
- An Android decoder (`MediaCodec` via a Kotlin/Java bridge, or
  `AImageReader` with hardware usage) hands out `AHardwareBuffer`s.
- `wgpu_external_frame::ahardware_buffer` imports them zero-copy on a
  **Vulkan** device. Open the device with
  `ahardware_buffer::request_device(adapter, descriptor)`: it enables
  `DEVICE_EXTENSIONS` and `samplerYcbcrConversion`. If the renderer opens
  its own device through `wgpu-hal`, use
  `DeviceRequirements::new(hal_adapter)` + `add_to(...)` in the
  `open_with_callback` hook instead.
- Wrap frames as `HardwareBufferFrame::new(&buffer, acquire_fence)` with a
  `HardwareBufferLease`, then
  `HardwareBufferImporter::new(&device, &queue).import(frame)`. The result is
  either one `Rgba8Unorm` texture or YCbCr `R8Unorm`/`Rg8Unorm` planes,
  which can be fed through the same `renderer::FrameSource`/`BlitPipeline`
  path as desktop frames (YCbCr colour conversion can reuse the optional
  `color-chain` feature).
- Still to design on Android: fence/lease lifetime tied to egui repaints,
  surface lifecycle on activity pause/resume, and audio focus.

## Sources

- docs.rs `wgpu-external-frame` 0.4.0, `ahardware_buffer` module
  documentation and `src/ahardware_buffer/{mod,device,frame}.rs`.
- docs.rs `eframe` 0.37.0 feature list (`android-native-activity`,
  `android-game-activity`).
- Local toolchain checks recorded above.
