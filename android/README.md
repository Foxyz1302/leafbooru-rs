# Android

The Android app is a plain Java `Activity` owning a `SurfaceView`; a thin JNI
layer (`src/host.rs`) drives the vendored `gpui-mobile` backend, which runs GPUI
on a process-lived render thread. Activity recreation re-attaches the surface
without rebuilding the app.

```
android/gradle/app/src/main/java/dev/foxyz/leafbooru/LeafbooruActivity.java
  nativeStart(hostId, activity, filesDir)     -> gpui_mobile::android::host
  nativeSurfaceCreated/Destroyed, Resumed/Paused/Destroyed
  nativeTouch(action, index, ids[], xs[], ys[])   (all pointers; pinch support)
  nativeKey, nativeIme, nativeInsets, nativeRefreshRate, nativeConfigurationChanged
android/src/host.rs                           -> leafbooru_app::open_shell
app/src/lib.rs
```

The Java side points `LEAFBOORU_CONFIG_DIR`/`LEAFBOORU_CACHE_DIR` at app-private
storage before the render thread starts.

## Building

```sh
export PATH="$HOME/.cargo/bin:$PATH"
export ANDROID_NDK_HOME=/opt/android-sdk/ndk/28.2.13676358
# LGPL arm64 libmpv (media_kit v1.1.7 build); see docs/21.
export MPV_LIBRARY_DIR=/home/foxyz/.claude/jobs/f0465b75/tmp/mpv-android/lib/arm64-v8a

cargo ndk -t arm64-v8a -o android/gradle/app/src/main/jniLibs \
  build --release -p leafbooru-android -j 6

cd android/gradle
JAVA_HOME=/usr/lib/jvm/java-21-openjdk ANDROID_HOME=/opt/android-sdk \
  ./gradlew assembleDebug --no-daemon -Dorg.gradle.workers.max=2
```

`jniLibs` is gitignored; copy `libmpv.so` into
`android/gradle/app/src/main/jniLibs/arm64-v8a/` (already done on this machine).
Only `arm64-v8a` is built: there is no x86_64 libmpv, so the emulator ABI is
disabled in `build.gradle.kts`.

## Video

mpv decodes and renders in software on Android (`mpv-engine` is compiled with
`default-features = false`, no export/wgpu). `leaf-media` swizzles RGBA→BGRA and
uploads each frame into a GPUI `DynamicTexture` painted inside the scene.
Zero-copy `AHardwareBuffer` import is not implemented: `wgpu-external-frame`
can import AHB, but mpv-engine has no Android exporter.

## Verified / pending

- Verified: `cargo check --target aarch64-linux-android` for the vendored backend
  and for the full `leafbooru-android` crate (with the NDK clang env above).
- Pending (device): APK install, 120 Hz scroll/pager numbers, pinch on glass,
  safe-area/IME insets on the Xiaomi 2312DRA50G.
