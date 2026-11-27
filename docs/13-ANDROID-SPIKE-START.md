# 13 — Android spike: verified starting point (2026-11-27)

Short, fact-only companion to `12-HANDOFF-2026-11-27.md`. Everything below was
checked against the actual crates/devices today, not inferred.

## Toolchain: installed and working

| Item | State |
|---|---|
| rustup | installed to `~/.cargo/bin` (user space, `--no-modify-path`), stable = rustc 1.100.0, same as system |
| Android target | `aarch64-linux-android` installed |
| cargo-ndk | 4.1.2 at `~/.cargo/bin/cargo-ndk` |
| NDK | `/opt/android-sdk/ndk/28.2.13676358` |
| SDK | `/opt/android-sdk` (build-tools 36, platform-tools, cmdline-tools) |
| JDK | `/usr/lib/jvm/java-21-openjdk` — use as `JAVA_HOME` (Gradle/AGP accepts 21) |
| Device | Xiaomi 2312DRA50G, Android 16, arm64-v8a, attached over wireless ADB as `adb-e71ee0a-XdYWZY._adb-tls-connect._tcp` |
| Disk | `/home` ~14 GB free — build artifacts must stay under `/home` |

PATH note: non-interactive shells do not inherit `~/.cargo/bin`; prefix commands
with `export PATH="$HOME/.cargo/bin:$PATH"` or call binaries by absolute path.

## Verified on device (2026-11-27)

- APK builds (`cargo ndk` → 25 MB `libleafbooru_android.so` + Gradle debug APK
  ~26 MB), installs, launches, and renders on the phone.
- GPU: Adreno 710, **Vulkan** via `gpui_ce_wgpu` (downlevel warnings only).
- Host path works exactly as documented in `host.rs`: plain `Activity` +
  `SurfaceView`, render thread survives, `open_window` gets the pending surface.
- Text, rounded quads and `overflow_y_scroll` render; touch drag scrolls.
- `android-activity` is linked transitively and its entry glue references
  `android_main`; a cdylib must define that symbol even when using the
  host-driven path (upstream example does the same).
- Settings: push the desktop `config.json` into the app's files dir and point
  `LEAFBOORU_CONFIG_DIR` at it (the Java side passes `getFilesDir()`):
  `adb push` → `adb shell run-as dev.foxyz.leafbooru cp … files/config.json`.
  Core's `avif-native` feature is off for Android (no dav1d), so Gelbooru
  JPEG/PNG thumbnails only.

## The base is gpui_ce_mobile 0.3.0 (matches our shell exactly)

`gpui_ce_mobile 0.3.0` (crates.io, Apache-2.0) depends on **`gpui-ce = 0.3.0`** and
**`gpui_ce_wgpu = 0.3.0`** — the same crates the desktop shell already uses. Its
`NOTICE.md` states the Android platform adaptation is derived from
`longbridge/gpui-mobile` pinned 2026-10-14, Apache-2.0 option selected. ~15k lines,
real Android backend:

- host-driven entry (`src/android/host.rs`): a plain Java `Activity` owns a
  `SurfaceView`; GPUI runs on a process-lived render thread that survives Activity
  recreation (explicitly fixes the `must construct App on main thread` black screen
  of the `android-activity` path);
- `src/android/jni.rs` for ANativeActivity compatibility;
- input: `motion_event`, `key`, `ime_event`, plus `GpuiInputActivity` Java class with
  `InputConnection` for multistage IME;
- bundled Noto Color Emoji (CBDT), accesskit adapter, fling guard / frame pacer /
  momentum modules shared from the pinned upstream.

The Java host lives with the upstream example, not in the crate: the itsbalamurali
example has 25 files under
`app/src/main/java/dev/gpui/mobile/` (`GpuiActivity`, `GpuiInputActivity`,
`GpuiPathPicker`, …). Take the minimal subset actually needed by leafbooru.

Note: `itsbalamurali/gpui-mobile` itself tracks `gpui-pre = 0.3.12` and is a
different API line. Do **not** port the shell to gpui-pre; use `gpui_ce_mobile`,
which was built against gpui-ce 0.3.

## Video: the exact seam to patch

`gpui_ce_wgpu 0.3.0` `src/wgpu_renderer/surfaces.rs` selects the surface module
with cfg lists that include `linux`, `freebsd`, `macos`, wasm, Windows — **not
android**, so Android falls to `surfaces/unsupported.rs`. `surfaces/texture.rs`
already does exactly what software video needs: downcast `Arc<dyn Any>` to
`wgpu::Texture`, sample RGBA, draw through the normal surface pipeline.

Patch: vendor `gpui_ce_wgpu` and add `target_os = "android"` next to every
`target_os = "linux"` in that cfg set (module selection, `SurfaceBinding`, the
`gpui_render::shaders` import gate, `create_surface_bind_group`). Small and
mechanical — same maintenance model as `vendor/wgpu-hal`.

Then software video is our existing desktop fallback path: libmpv `render_sw`
RGBA → `queue.write_texture` into one reused `wgpu::Texture` → `surface(...)`.
720p/1080p cap, 30 fps tick; controls stay in GPUI.

## Host scaffolding needed

1. Extract the shell from `gpui/src/main.rs` into a reusable library (a `run(app,
   window_options)` entry) so desktop and Android open the same `Root` view.
2. New Android Rust cdylib crate: depends on the shell lib, `gpui_ce_mobile`,
   `leafbooru-core`; exposes the JNI entry points and calls
   `gpui_mobile::android::host::launch(...)` with the shell's window builder.
3. Gradle app under `android/` (currently a stub): minimal `GpuiActivity` +
   `GpuiInputActivity` + manifest, `cargo ndk -t arm64-v8a -P 26` output into
   `jniLibs`, `JAVA_HOME=/usr/lib/jvm/java-21-openjdk`, `ANDROID_NDK_HOME` set.
4. Phone install: `adb install -r`, `adb logcat` filtered to our package.

## Order of work / gates

- **G0 host**: APK launches, survives rotation/background, logcat has no panic.
- **G1 grid**: synthetic posts, touch drag + momentum, safe-area insets, p95 frame
  time recorded on the phone.
- **G2 (optional) IME**: search field commits via `GpuiInputActivity`.
- **G3 software video**: patched `gpui_ce_wgpu` + libmpv arm64 (`render_sw`),
  720p30 stable 60 s, seek works, no leaks.
- **G4 only if G3 passes**: AHardwareBuffer zero-copy export.

Fallbacks unchanged: native `SurfaceView` overlay for video; Compose shell over the
Rust core if G0/G1 fail.
