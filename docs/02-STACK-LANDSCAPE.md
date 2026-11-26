# Stack landscape — late 2026

Research snapshot. Dates matter; re-check primary sources before relying on versions.

**Current use (2026-11-26):** this is landscape research, not a decision. The goal is a faster leafbooru; the UI stack is open. egui is the baseline; GPUI (gpui-kit/gpui-ce/wgpui/NSH) is the main candidate family. See `GOAL.md` and `03-RUST-PLAN.md`.

## Flutter

- **3.47 (Aug 2026)** made Impeller default on macOS, Windows and Linux. Desktop Impeller is the **OpenGL ES** backend, not Vulkan. A Vulkan desktop backend is still an open design proposal (flutter/flutter#183495, P2). Android has used Impeller Vulkan on modern devices since 3.27.
- Known desktop issues: Skia ~1.6× faster raster on Linux in a layered-scene benchmark (flutter/flutter#191979); Windows startup 1.23 s vs 165 ms with Skia (flutter/flutter#191860); BackdropFilter blur slower on Windows (flutter/flutter#191207).
- Strengths: broadest platform coverage (Android/iOS/desktop/web), mature widgets, text/IME/accessibility, huge ecosystem, hot reload, single UI codebase.
- Weaknesses for this user: desktop GLES ceiling, engine update cadence, workaround debt, texture/media integration.
- Media: `media_kit` fork demonstrates 119 fps overlay / 4K60 on the user's phone after extensive fixes. `mpv_kit_video` (Flutter plugin, 0.1.x) offers zero-copy Vulkan/D3D11/GL mpv output on Windows/Linux/macOS; early, Windows-tested, Linux llvmpipe only.

## Kotlin Multiplatform + Compose Multiplatform

- Compose Multiplatform **1.12.1 stable** (Sep 2026), **1.13 RC** (Nov 2026). Android/iOS/desktop stable; web Beta.
- Rendering: **Skiko** (Skia). Windows **Direct3D 12** default; macOS **Metal**; Linux **OpenGL** (AWT/X11; no Vulkan); Android GLES; iOS Metal; web WebGL.
- Accessibility: macOS fully; Windows via Java Access Bridge (off by default, needs `jdk.accessibility`); **Linux not supported**.
- Linux windowing: stock AWT/X11, XWayland under Wayland. Community `compose-glfw` and Nucleus Tao backend add native Wayland, multi-touch, native views; third-party and tied to Skiko internals.
- Performance: 1.13 AppCDS/AOT: macOS cold start 2.0 s → 424 ms, Windows 1.36 s → 650 ms. GraalVM native image via Nucleus claimed ~0.2 s cold start / ~30 MB RAM.
- Hot Reload 1.3. `jpackage` native installers (MSI/DMG/DEB/RPM/AppImage); Nucleus adds store packaging/auto-update.
- Media: zero-copy mpv into Skia is real but advanced — `open-ani/mediamp` (mpv backend macOS/Windows/Linux; Linux OpenGL merged Jul 2026), `AuraPlayer` (mpv → Skia texture, Compose element). Relies on Skiko internal APIs or a custom host; official external-texture interop still open (SKIKO-1151).
- Strengths: one Kotlin/Gradle workflow across Android + desktop + iOS, strong Android fit, Material3/theming, mature-ish widgets, shared logic/UI.
- Weaknesses: JVM startup/memory without AOT/native-image; Linux accessibility; Wayland/Wayland-host work; mobile/web still maturing; media interop is expert territory.

## C# / .NET

- **Avalonia 12.2** (Nov 2026): SkiaSharp GPU (OpenGL/EGL, D3D, Metal), Windows/Linux/macOS/Android/iOS/Web. Claims 120 fps scrolling, 460 ms Android startup with NativeAOT, idle CPU near zero. Impeller backend experimental with Flutter team. Desktop-first, good widgets, CSS-like styling, smaller binaries. No Vulkan-first path.
- **Uno Platform 7.0** (Nov 2026): SkiaSharp 4 with **Vulkan default on Android, Linux and Windows**, OpenGL fallback; experimental WebGPU backend; WinUI XAML; native views (maps/video) embeddable; 2× Android frame-rate claims. Windows target is real WinUI 3. Closest C# "Vulkan" answer.
- **.NET MAUI**: native platform controls, Android/iOS/Windows/macOS; Linux only experimental (GTK4/maui-labs, OpenMaui, Avalonia backend). Best native feel, weakest custom GPU/media control.
- Media: Avalonia `MediaPlayer` control (GPU compositing, AVFoundation/Media Foundation/FFmpeg/LibVLC fallback); VLCJ/JavaFX/FFmpeg options. No mature libmpv zero-copy equivalent to Rust's `mpv-engine`.
- Strengths: C# productivity, NuGet, NativeAOT, desktop maturity (Avalonia), Vulkan (Uno).
- Weaknesses: another compositor/runtime; mobile ecosystem behind Flutter/Compose; media control harder than Rust/Qt.

## Rust

- **GPUI** (Zed): pre-1.0, lives in Zed repo, no standalone stable crate; no official mobile; zero-copy external textures only via proposals/forks.
- **gpui-kit 0.11.0** (Nov 2026): 21.4k stars, 75+ components, virtual lists/tables, dock, editor, AccessKit, UI testing, WASM. Pins upstream `gpui-pre =0.3.14`. **Desktop-first**; mobile hosting added experimentally in 0.6.2, official docs say it does not plan to become a full mobile framework. Cannot share a type graph with gpui-ce.
- **gpui-ce 0.3.0** (Oct 2026): 1.7k stars, community fork, mostly API-compatible, API changing. Has `gpui_ce_ios` and `gpui_ce_mobile` (Android), `gpui_ce_wgpu` with `wgpu-surfaces`. Componentless; you build Input/hover/dialog yourself. Uses wgpu 29.
- **wgpui 0.4.1** (Nov 2026): independent fork of GPUI-CE 0.3.3, unified wgpu+winit, first-class `WgpuSurface` (double-buffered texture in UI tree), taffy layout, native text, WGPUI Kit. 25 stars, ~570 downloads; desktop-only; separate version line.
- **Native Shell (NSH) 0.7.1** (Nov 2026): 3.5k stars, 2,604 commits, Apache-2.0. Rust engine; native views on iOS (UIKit) and Android (views), native desktop backends (AppKit/Win32/GTK4), HTML web, TUI, GPUI embedding. Rust-only apps supported (`nsh init --template rust`, `examples/gallery-rs`); TSX optional. Store packaging. Video element uses AVPlayer/MediaPlayer on a TextureView (not libmpv); codec coverage narrower, but native views available.
- **mpv-engine 0.2.1**: export backend (IOSurface/DMA-BUF/shared D3D11) on macOS/Linux/Windows only; `wgpu` feature targets wgpu 30; no Android. `wgpu-external-frame` 0.4 has Android `ahardware_buffer` import; 0.1.1 used by the port has Linux/macOS/Windows only. `mpv-wgpu` is a picture chain (not player); `mpv_kit` is Flutter/Dart, not Rust.
- Strengths: control, zero-copy media, no VM, direct wgpu/Vulkan/D3D12/Metal, fast iteration on crates.
- Weaknesses: UI ecosystem immature, API churn, text/IME/a11y/packaging work, Android media bridge is a project of its own.

## Qt / C++

- Qt 6: QML/C++, OpenGL/Vulkan/D3D/Metal, desktop + Android/iOS, mature multimedia, huge widget/component set, commercial/LGPL licensing.
- Industry media standard: VLC, OBS, DaVinci Resolve, Jellyfin Media Player use Qt + libmpv/FFmpeg.
- Strengths: strongest media/desktop control and maturity; C++ performance; libmpv integration proven.
- Weaknesses: licensing, older ergonomics, mobile polish, C++ safety/build complexity.

## Web-tech desktop

- **Electron**: most-used desktop runtime (16% of tracked apps; 123.6k stars; 9.5M weekly npm downloads); widely criticized for RAM/CPU; 41.4% admired (SO 2024).
- **Tauri 2.12**: 112k stars, 3.1M weekly CLI downloads, 73.8% admired (SO 2024), small binaries (median 23–29 MB vs Electron 435–533 MB), system webview, iOS/Android support. Beloved newcomer, but web UI + native plugins; not mpv-first.
- **Wails**: Go + webview; 37k stars; high HN approval in small samples; small binaries.
- None is a good fit for custom GPU video/mpv shaders.

## Popularity / sentiment (caveats)

- Stack Overflow 2026 dropped the "other frameworks/libraries" category; last comparable admiration data is **2024**: Tauri 73.8%, Flutter 60.6%, React Native 56.5%, Electron 41.4%. Treat as sentiment, not benchmarks.
- Hacker News (Nov 2025–Oct 2026): Tauri 56% approval, Wails 81% (small sample), Electron most recommended but heavily criticized.
- Compose Multiplatform: 81% of KMP users use it; 93% say it meets iOS look-and-feel; iOS stable since 1.8 (May 2025); KMP presence in top 10k App Store apps nearly tripled 2024–mid-2026.
- Electron still dominates desktop installs; Tauri is growing fast among new projects; Flutter/React Native dominate cross-platform mobile UI.

## Media-app precedent

- VLC, OBS, DaVinci Resolve, Jellyfin Media Player: **Qt/C++ + libmpv/FFmpeg**.
- Discord: Electron → Rust/GPUI desktop, native views mobile.
- Spotify, Slack, VS Code, Notion, Figma desktop: Electron/web tech.
- Plex/Jellyfin clients: Qt, Electron, native mobile, web.
- Pattern: UI-heavy collaborative apps pick web tech; media/creative apps pick Qt/native; Flutter is the cross-platform outlier.

## What this means for the portfolio

- **One workflow, app-like projects:** Compose Multiplatform is the strongest mainstream unified option; C#/Avalonia or Uno is second; Flutter still broadest; Rust is the control path, not an out-of-the-box workflow.
- **Media desktop:** Qt is the proven industry answer; Rust + mpv-engine is the modern control answer.
- **Android:** Flutter + media-kit is already strong; Compose is the natural Kotlin alternative; Rust mobile is the immature frontier.
- **Games:** Godot/C# stays separate; do not force them into the app workflow.
