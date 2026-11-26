# Rust UI survey — leafbooru, desktop first, Android later

Status: **research snapshot, not a decision. No winner.** Survey date **2026-11-26**.

This is the broad landscape survey. The GPUI-focused probe protocol lives in
`06-SHELL-EVALUATION.md`; this file answers the wider question: which Rust UI
options exist, what they actually are, and which ones are worth a leafbooru
slice. Starsync is out of scope and is not evaluated here.

The goal remains `GOAL.md`: a faster leafbooru, measured on the same machine,
same synthetic fixtures and same clip. Nothing below is a performance result.
No candidate was built for this survey; every performance statement is an
architecture argument or a vendor claim, and is labelled as such.

---

## 0. Scope and method

- **Target app:** search, virtualized waterfall thumbnail grid, detail view,
  one mpv video, settings/source. Media-heavy; 120 Hz-class frame pacing and
  low idle/scroll power matter more than a peak FPS number.
- **Platform order:** Linux desktop, then Windows. Android is phase two.
- **Evidence:** crates.io version/date/license data, GitHub repository metadata
  (stars, last push), official docs, READMEs and source files for the specific
  APIs that matter (text input, virtualization, external textures).
- **Rule:** a framework is not credited with a capability because a similar
  project has it. The cell says what the project documents or what its source
  shows; otherwise it is marked unverified.
- **Media rule:** real booru media was never opened. All media references are
  to the planned synthetic fixtures and the existing synthetic clip.

### Evidence labels used in the tables

| Label | Meaning |
|---|---|
| ✅ | Documented by the project, or visible in its public API/source |
| ◐ | Partial, experimental, community-maintained, backend-specific, or requires custom work |
| ❌ | Not supported / no documented path |
| ? | Not verified in this survey; treat as unknown until the probe |
| L / M / H / VH | Order-of-magnitude build/binary cost estimate (low/medium/high/very high), not a measurement |

The L/M/H cost labels are deliberately coarse. No release binary was built for
this survey. The probe must measure stripped release size and cold build time
per candidate, as already required by `03-RUST-PLAN.md`.

---

## 1. What is actually a "Rust UI framework"?

The user's skepticism is justified: several projects marketed as Rust UI
frameworks are libraries, bindings, web wrappers or renderers. The classification
below is used consistently in the matrices.

| Project | What it really is | Why the label matters |
|---|---|---|
| **egui / eframe** | Immediate-mode **library**; `eframe` is the app framework | You rebuild the UI every frame; `eframe` owns window/input/backend |
| **iced** | Native **retained framework** (Elm architecture) | Own widget tree, runtime, renderer; real framework |
| **Slint** | Native **retained declarative toolkit** | `.slint` UI language, own runtime, widgets, mobile backends |
| **Xilem / Masonry** | Native **retained reactive framework** (experimental) | Masonry is the widget toolkit; Xilem is the view layer |
| **Vizia** | Native **retained declarative framework** | Own view tree, style system, accessibility |
| **Floem** | Native **retained reactive framework** | Lapce's UI layer; signals + virtual lists |
| **GPUI** | Native **hybrid immediate/retained framework** | Retained entities, immediate element tree, GPU renderer |
| **gpui-ce** | **Fork of GPUI** (framework) | Adds standalone packaging, mobile, surface API |
| **gpui-kit** | **Component library** on GPUI, not a framework | Pins `gpui-pre`; cannot be mixed with gpui-ce's type graph |
| **wgpui** | **Independent GPUI-CE fork** (framework) | Unified wgpu + winit, first-class `WgpuSurface` |
| **Makepad** | Native **retained framework + DSL/runtime** | Own renderer, live-editable DSL, mobile targets |
| **Azul** | Native **retained WebRender framework** | Real architecture, but its own README says not usable yet |
| **KAS** | Native **retained widget toolkit** | Widgets + `kas-wgpu`; not a full app framework |
| **Conrod** | Native **retained library** (unmaintained) | Widget tree over a graphics backend; dead |
| **Druid** | Native **retained toolkit** (discontinued) | Succeeded by Xilem; no accessibility |
| **OrbTk** | Native **retained ECS toolkit** (dead) | Redox/OrbClient lineage; Android was only planned |
| **imgui-rs** | **FFI bindings** to Dear ImGui (immediate mode) | The UI is C++; Rust is the binding layer |
| **fltk-rs** | **FFI bindings** to FLTK (retained) | The toolkit is C++; Rust is the binding layer |
| **Dioxus** | **App framework**; desktop/mobile default is **webview**, native Blitz is experimental | "Native" on desktop usually means a system webview |
| **Leptos / Yew / Sycamore** | **Web frameworks** (DOM/WASM) | Not native UI; need a browser or webview host |
| **Tauri / Wry** | **Webview wrapper/runtime** | UI is HTML/CSS/JS in the system webview |
| **Freya** | Native **retained framework** on Dioxus + Skia | Real native renderer, but Skia-based |
| **gtk-rs** | **FFI bindings** to GTK4 | GTK is C; Relm4 is a framework on top |
| **Relm4** | Native **framework** over gtk4-rs | Elm-style structure; GTK widgets/renderer |
| **cxx-qt / qmetaobject** | **Rust↔Qt bindings** | Qt is C++/QML; Rust is the integration layer |
| **Bevy UI / Fyrox UI** | **Game-engine UI** | ECS/game loop first; app widgets second |
| **Godot Rust (gdext)** | **Language bindings** to Godot 4 | UI is Godot Control; Rust extends the engine |
| **Ribir** | Native **retained framework** (experimental) | wgpu painter; mobile not yet |
| **WaterUI** | Multi-backend **framework** (native controls/self-drawn) | Pre-1.0; Android/iOS/desktop backends |
| **ZNG** | Native **retained framework** (experimental) | Very small; Android setup documented |
| **Blitz / Dioxus Native** | **HTML/CSS renderer**, not an app framework | Vello/wgpu; usable as a renderer, not a widget toolkit |
| **NSH (Native Shell)** | **Hybrid native-shell runtime** | Native views on mobile/desktop; not a pure Rust UI framework |

Two consequences:

1. **"GPUI" is not one thing.** Upstream GPUI (Zed), GPUI-CE, GPUI Kit and
   wgpui are four different code lines with different mobile and surface
   support. Treating them as one candidate hides the exact blocker.
2. **"Dioxus/Tauri" are not native renderers.** They are excellent app
   delivery frameworks, but their desktop UI is a webview. That is the wrong
   layer for zero-copy mpv shaders and was already rejected in
   `01-DECISIONS.md`.

---

## 2. Comparison matrix

### 2.1 Versions, maintenance, platforms, renderer

Stars and last-push dates are GitHub API values read on **2026-11-26**.
Version/date/license values are crates.io release data read on the same date.
Where the repository has a newer unreleased line, it is noted.

| # | Project | Class | Latest release (date) | Activity | License | Desktop | Android / iOS | Renderer / backend |
|---|---|---|---|---|---|---|---|---|
| 1 | **egui / eframe** | IM library + app framework | egui/eframe **0.37.0** (2026-10-15) | 32.5k stars; pushed 2026-11-26 | MIT OR Apache-2.0 | Linux, Windows, macOS, Web | **Android ✅** (eframe `android-*-activity` features); **iOS ❌** official | wgpu **30** default; glow GL/GLES/WebGL fallback |
| 2 | **iced** | Native retained (Elm) | **0.14.0** (2025-12-07); master `0.15.0-dev` | 32.1k; pushed 2026-11-19 | MIT | Linux, Windows, macOS, Web | **Android ❌; iOS ❌** official | wgpu **27** (Vulkan/Metal/DX12/GL/WebGPU); `vello-cpu` software in 0.14 |
| 3 | **Slint** | Native retained declarative | **1.19.1** (2026-11-24); repo 1.20-dev | 24.7k; pushed 2026-11-26 | GPL-3.0-only OR Slint Royalty-free 2.0 OR Slint Software 3.0 (commercial) | Linux, Windows, macOS, Web, embedded | **Android ✅; iOS ✅** (docs cover Rust and C++ mobile) | femtovg GL/GLES; Skia (GL/Metal/D3D/Vulkan); software; optional Qt backend |
| 4 | **Xilem / Masonry** | Native retained reactive (experimental) | **0.4.0** (2025-10-29) | 5.6k; pushed 2026-11-26 | Apache-2.0 | Linux, Windows, macOS; Web via `xilem_web` | **Android ◐** examples; **iOS ◐** fixes; Masonry Android View "not yet generally usable" | Vello + wgpu **30**; Parley/Fontique text; AccessKit |
| 5 | **Vizia** | Native retained declarative | **0.4.0** (2026-04-23) | 2.4k; pushed 2026-11-26 | MIT | Linux, Windows, macOS | **Android ❌; iOS ❌** | Skia (`skia-safe`): GL/Metal/D3D/Vulkan, software fallback |
| 6 | **Floem** | Native retained reactive | **0.2.0** (2024-11-14); repo active 2026-09-24 | 4.3k; pushed 2026-09-24 | MIT | Linux, Windows, macOS | **Android ❌; iOS ❌** | wgpu **22** published / **27** in git; vger, vello, Skia or tiny-skia |
| 7 | **GPUI (Zed)** | Native hybrid immediate/retained | **0.2.2** (2025-10-22); Zed repo active | 95.8k (Zed); pushed 2026-11-26 | Apache-2.0 (GPUI crate) | Linux, Windows, macOS, Web; iOS | **iOS ✅** (`gpui_ios`); **Android ❌** upstream | wgpu (`gpui_wgpu`): Metal/Vulkan/DX12/GL/WebGPU; macOS Metal |
| 8 | **gpui-ce** | GPUI community fork | **0.3.0** (2026-10-20); repo 0.4-dev | 1.7k; pushed 2026-11-25 | Apache-2.0 | Linux, Windows, macOS, Web | **Android ✅; iOS ✅** (documented mobile backends) | wgpu **29**; `Metal` on Apple; Vulkan/GLES on Android |
| 9 | **gpui-kit** | Component library on GPUI | **0.11.0** (2026-11-23) | 21.4k; pushed 2026-11-26 | Apache-2.0 | Linux, Windows, macOS, WASM | **◐ experimental**; README targets desktop + WASM | `gpui-pre 0.3.14` (Zed GPUI snapshot); wgpu/Metal via GPUI |
| 10 | **wgpui** | Independent GPUI-CE fork | **0.4.1** (2026-11-20) | 25 stars; pushed 2026-11-20 | Apache-2.0 AND MIT AND CC-BY-SA-3.0 | Linux, Windows, macOS (desktop only) | **Android ❌; iOS ❌** | wgpu **30.0.1** + winit; taffy; `WgpuSurface` |
| 11 | **Makepad** | Native retained + DSL/runtime | **1.0.0** (2025-05-13); repo release 2026-11-06 | 7.6k; pushed 2026-11-26 | MIT OR Apache-2.0 | Linux, Windows, macOS, Web | **Android ✅; iOS ✅** (cargo-makepad toolchains) | Own GPU renderer: Metal/Vulkan/D3D11/GL/GLES/WebGL; GStreamer video |
| 12 | **Azul** | Native retained WebRender | **0.1.0** crates (2018); **0.2.0** tag 2026-08-19 (dev snapshot) | 6.1k; pushed 2026-11-26; README says "NOT usable yet" | MIT | Linux, Windows, macOS | **Android ❌; iOS ❌** | WebRender (GPU) |
| 13 | **KAS** | Native retained widget toolkit | **0.17.1** (2026-02-03) | 1.0k; pushed 2026-11-25 | Apache-2.0 | Linux, Windows, macOS | **Android ❌; iOS ❌** | wgpu (Vulkan/GLES/DX12/Metal) |
| 14 | **Conrod** | Native retained library (dead) | **0.62.1** (2020-08-03) | 3.3k; last push 2022-01-17 | MIT OR Apache-2.0 | Linux, Windows, macOS | **Android ❌; iOS ❌** | glium/OpenGL; wgpu/vulkano adapters |
| 15 | **Druid** | Native retained toolkit (discontinued) | **0.8.3** (2023-02-28) | 9.7k; discontinued | Apache-2.0 | Linux, Windows, macOS, Web | **Android ❌; iOS ❌** | piet: CoreGraphics, Direct2D, Cairo, Web |
| 16 | **OrbTk** | Native retained ECS toolkit (dead) | **0.2.31** (2020-01-20) | 3.8k; last push 2022-10-18 | MIT | Redox, Linux, macOS, Windows, Web | **Android planned only**; iOS planned only | OrbClient software framebuffer |
| 17 | **imgui-rs** | FFI bindings to Dear ImGui (IM) | **0.12.0** (2024-05-05) | 3.1k; pushed 2026-06-21 | MIT OR Apache-2.0 (Dear ImGui MIT) | Linux, Windows, macOS | **Android ❌** official | OpenGL/GL3W, Vulkan, wgpu, DX11/12; Metal unverified |
| 18 | **fltk-rs** | FFI bindings to FLTK (retained) | **1.5.24** (2026-11-22) | 1.9k; pushed 2026-11-22 | MIT wrapper; FLTK LGPL-2.0 with static-link exception | Linux, Windows, macOS | **Android ❌; iOS ❌** | FLTK native (X11; Win32; Quartz; Wayland depends on FLTK build) |
| 19 | **Dioxus** | App framework; webview default, Blitz native exp. | **0.7.10** (2026-07-30); 0.8 alpha 2026-10-14 | 39.9k; pushed 2026-11-26 | MIT OR Apache-2.0 | Linux, Windows, macOS | **Android ✅; iOS ✅** (webview; native exp.) | System webview; experimental WGPU/Blitz/Freya |
| 20 | **Leptos** | Web framework (DOM/WASM) | **0.8.23** (2026-10-31) | 21.6k; pushed 2026-11-26 | MIT | Browser; desktop via webview host | Via Tauri/Capacitor | DOM / browser |
| 21 | **Yew** | Web framework (DOM/WASM) | **0.23.0** (2026-03-10) | 32.9k; pushed 2026-11-22 | MIT OR Apache-2.0 | Browser; desktop via webview host | Via Tauri/Capacitor | DOM / browser |
| 22 | **Sycamore** | Web framework (DOM/WASM) | **0.9.4** (2026-10-06) | 3.4k; pushed 2026-11-25 | MIT | Browser; desktop via webview host | Via Tauri/Capacitor | DOM / browser |
| 23 | **Tauri / Wry** | Webview wrapper/runtime | Tauri **2.12.7** (2026-11-18); Wry **0.58.2** (2026-11-26) | 113k; pushed 2026-11-26 | MIT OR Apache-2.0 | Linux, Windows, macOS | **Android ✅; iOS ✅** | WebView2, WKWebView, WebKitGTK, Android WebView |
| 24 | **Freya** | Native retained framework (Dioxus + Skia) | **0.5.4** (2026-11-22); 0.6 alpha | 3.5k; pushed 2026-11-26 | MIT | Linux, Windows, macOS, Web | **Android ◐** (site + `freya-android`; community-contributed); **iOS ❌** | Skia: Vulkan/GL/Metal/software |
| 25 | **gtk-rs** | FFI bindings to GTK4 | **0.11.5** (2026-09-20) | 2.4k; pushed 2026-11-23 | MIT; GTK LGPL-2.1 | Linux, Windows, macOS (X11/Wayland/Win32/Quartz) | **Android ❌; iOS ❌** | GSK: Vulkan/GL/software, Cairo fallback |
| 26 | **Relm4** | Framework over gtk4-rs | **0.11.0** (2026-04-08) | 2.0k; pushed 2026-11-19 | MIT OR Apache-2.0 | Same as GTK4 | **Android ❌; iOS ❌** | GSK (same as GTK4) |
| 27 | **cxx-qt** | Rust↔Qt bindings | **0.10.0** (2026-08-24) | 1.6k; pushed 2026-11-17 | MIT OR Apache-2.0; Qt LGPL/commercial | Linux, Windows, macOS, WASM (CI) | Qt Android/iOS possible; **cxx-qt mobile unverified** | Qt Quick scene graph |
| 28 | **qmetaobject** | Rust↔QML bindings | **0.2.10** (2023-11-03) | 739; pushed 2026-04-13 | MIT; Qt LGPL/commercial | Linux, Windows, macOS | Qt mobile possible; **unverified** | Qt Quick scene graph |
| 29 | **Bevy UI** | Game-engine UI | **0.20.1** (2026-10-28) | 50.0k; pushed 2026-11-25 | MIT OR Apache-2.0 | Linux, Windows, macOS, Web | **Android ✅; iOS ✅** (examples/mobile) | wgpu: Vulkan/Metal/DX12/GL/WebGPU |
| 30 | **Fyrox UI** | Game-engine UI | **1.0.1** (2026-03-28) | 9.7k; pushed 2026-11-25 | MIT | Linux, Windows, macOS, Web | **Android no evidence; iOS no evidence** | OpenGL default; wgpu backend in 2.0-rc |
| 31 | **Godot Rust (gdext)** | Language bindings to Godot 4 | **0.5.6** (2026-11-22) | 5.4k; pushed 2026-11-22 | MPL-2.0; Godot MIT | Linux, Windows, macOS, Web | **Android ✅; iOS ✅** via Godot export | Godot: Vulkan/GLES3/D3D12/Metal |
| 32 | **Ribir** | Native retained framework | **0.3.0** (2024-08-26); 0.4 alpha 2026-04-14 | 1.7k; pushed 2026-04-21 | MIT | Linux, Windows, macOS, Web | **iOS ❌; Android ❌** ("Not yet" in README) | wgpu 0.20 in published crate; lyon tessellation |
| 33 | **WaterUI** | Multi-backend framework | **0.5.2** (2026-09-22); nightly 2026-11-10 | 530; pushed 2026-11-26 | MIT OR Apache-2.0 | Linux, Windows, macOS, Web | **Android ✅; iOS ✅** (pre-1.0, Hydrolysis/Apple) | UIKit/AppKit/GTK4 native; Hydrolysis HWUI/Cherenkov wgpu |
| 34 | **ZNG** | Native retained framework (experimental) | **0.25.7** (2026-11-22) | 83; pushed 2026-11-26 | MIT OR Apache-2.0 | Linux, Windows, macOS (?) | **Android ◐** setup in README; **iOS ?** | ? wgpu/software; not verified |
| 35 | **Blitz / Dioxus Native** | HTML/CSS renderer, not app framework | **0.2.1** (2025-10-08) | 4.5k; pushed 2026-11-26 | MIT OR Apache-2.0 (stylo_taffy additionally MPL-2.0) | Linux, Windows, macOS | **Android ◐** browser builds; **iOS ❌** | Vello/wgpu; AccessKit |
| 36 | **NSH (Native Shell)** | Hybrid native-shell runtime | **0.7.1** (Nov 2026) | 3.5k; pushed 2026-11-26 | Apache-2.0 (repo; GitHub API reports NOASSERTION) | Linux, Windows, macOS, Web, TUI, GPUI | **Android ✅; iOS ✅** native views | Native views; GPUI backend where embedded; GStreamer video on Linux |
| 37 | **Qt 6 (control)** | C++/QML framework with Rust bindings | Qt **6.12** (supported-platforms doc, 2026) | Mature, commercial + LGPL | LGPL-3.0 / commercial | Linux, Windows, macOS | **Android ✅; iOS ✅** | Qt Quick: Vulkan/GL/D3D11/12/Metal/software |

### 2.2 Input, accessibility, virtualization

| # | Project | Text input / IME / caret / clipboard | Accessibility | Virtualized list / grid |
|---|---|---|---|---|
| 1 | **egui / eframe** | ✅ stock `TextEdit`: caret, selection, clipboard, IME; Linux IME needs a live test | ✅ AccessKit (README says Windows/macOS; Linux unverified) | ◐ `ScrollArea::show_rows` for fixed row height; `show_viewport` for custom variable-height; no waterfall built in |
| 2 | **iced** | ✅ text input, caret, selection, clipboard; IME events wired through winit (`Ime::Preedit/Commit`) | ❌ no AccessKit dependency found | ❌ no built-in virtual list; `Scrollable` lays out children; `Lazy` is deferred rendering, not windowing |
| 3 | **Slint** | ✅ `TextInput`/`TextEdit`; caret, selection, clipboard; mobile virtual keyboard handled | ✅ AccessKit integration in winit backend; actively maintained (changelog) | ✅ `ListView` instantiates only visible items; list, no grid/waterfall built in |
| 4 | **Xilem / Masonry** | ✅ text input, IME, accessibility are stated goals; Masonry text stack (Parley) | ✅ AccessKit | ◐ Masonry `virtual_scroll` exists; Xilem list example is a plain flex sequence; waterfall custom |
| 5 | **Vizia** | ✅ text box, selection, clipboard; IME unverified | ✅ AccessKit (default feature) | ? no documented virtual list/grid found |
| 6 | **Floem** | ✅ text editor used by Lapce; IME works in Lapce; clipboard support | ❌ no AccessKit dependency found | ✅ `VirtualList`/`VirtualStack` examples; taffy flex/grid |
| 7 | **GPUI (Zed)** | ✅ platform text-input protocol: composition, selection, autocorrect, clipboard | ✅ AccessKit | ✅ `list` / `uniform_list`; variable-height list support; waterfall custom |
| 8 | **gpui-ce** | ✅ `InputHandler`/IME/clipboard; componentless, so Input UI is yours | ✅ AccessKit; mobile docs say accessibility tree is delivered | ✅ `list`/`uniform_list`; waterfall custom |
| 9 | **gpui-kit** | ✅ best-in-class `Input`/`InputState`: caret, mask, IME, clipboard | ✅ AccessKit roles/states/actions | ✅ `v_virtual_list` for variable rows; data tables |
| 10 | **wgpui** | ✅ `InputHandler`, `ImeEvent`, clipboard; Pango/DirectWrite/CoreText text | ✅ AccessKit 0.25 | ✅ list/uniform_list + WGPUI Kit virtual list |
| 11 | **Makepad** | ✅ text input with IME, caret, selection, clipboard | ◐ semantics/a11y tree exists in source; OS AccessKit integration unverified | ✅ `PortalList` (visible item range; variable row heights) |
| 12 | **Azul** | ? text input exists; IME/accessibility not usable | ❌ no documented a11y | ❌ no documented virtual list |
| 13 | **KAS** | ✅ `EditField`; clipboard; IME unverified | ✅ AccessKit feature | ✅ virtual scrolling list or grid (`kas-view`) |
| 14 | **Conrod** | ◐ basic `TextBox`; no IME/accessibility work | ❌ | ❌ |
| 15 | **Druid** | ✅ text input/caret/clipboard; IME support historically | ❌ README explicitly says no accessibility | ◐ `List` widget; no documented virtualization |
| 16 | **OrbTk** | ◐ basic text input | ❌ | ❌ |
| 17 | **imgui-rs** | ✅ Dear ImGui input; IME via backend (winit); clipboard | ❌ | ◐ `ListClipper` manual windowing |
| 18 | **fltk-rs** | ✅ text widgets; IME partial/platform-dependent | ❌ | ❌ |
| 19 | **Dioxus** | ✅ webview text/IME/clipboard; native Blitz input experimental | ✅ via webview DOM; Blitz uses AccessKit | ◐ manual/CSS; no native virtual grid |
| 20 | **Leptos** | ✅ browser | ✅ DOM | ◐ JS/manual |
| 21 | **Yew** | ✅ browser | ✅ DOM | ◐ JS/manual |
| 22 | **Sycamore** | ✅ browser | ✅ DOM | ◐ JS/manual |
| 23 | **Tauri / Wry** | ✅ webview | ✅ webview | ◐ web/CSS/JS |
| 24 | **Freya** | ◐ inputs; IME likely via winit but not verified; clipboard | ✅ AccessKit (default feature) | ✅ `VirtualScrollView`; components include virtual lists |
| 25 | **gtk-rs** | ✅ GTK4 text widgets; IME; clipboard | ✅ AT-SPI / GTK accessibility | ✅ `GtkListView` / `GtkGridView` (GTK 4.12+) |
| 26 | **Relm4** | ✅ same as GTK4 | ✅ same as GTK4 | ✅ same as GTK4 |
| 27 | **cxx-qt** | ✅ Qt text/IME/clipboard | ✅ Qt accessibility | ✅ QML `ListView`/`GridView` with delegates |
| 28 | **qmetaobject** | ✅ Qt/QML | ✅ Qt | ✅ QML views |
| 29 | **Bevy UI** | ◐ `bevy_input`/text; IME integration limited | ✅ AccessKit (`bevy_a11y`) | ❌ no built-in virtual list/grid |
| 30 | **Fyrox UI** | ◐ text box; IME unverified | ❌ | ❌ |
| 31 | **Godot Rust** | ✅ Godot `LineEdit`/`TextEdit`; IME | ◐ Godot accessibility support is limited/experimental | ◐ `ItemList`/`Tree`; not a virtualized waterfall |
| 32 | **Ribir** | ◐ basic typography/IME "usable but rough" (README) | ❌ | ❌ |
| 33 | **WaterUI** | ✅ native text fields/IME per backend; accessibility tree claimed | ✅ native accessibility tree (README/testing) | ? native lists; no waterfall evidence |
| 34 | **ZNG** | ✅ text input; IME unverified | ✅ README claims accessibility | ? no documented virtual grid |
| 35 | **Blitz** | ◐ HTML input; native text editing limited | ✅ AccessKit | ❌ no widget virtualization |
| 36 | **NSH** | ✅ native forms/IME/accessibility | ✅ | ✅ NSH lists |
| 37 | **Qt 6** | ✅ | ✅ | ✅ |

### 2.3 External video texture, theming, cost, production

| # | Project | External texture / mpv compositing | Theming & layout | Build / package cost, binary size | Production apps |
|---|---|---|---|---|---|
| 1 | **egui / eframe** | ✅ `egui_wgpu::Callback` into a `PaintCallback`; wgpu 30 matches `mpv-engine`; existing baseline proves the path | Strong custom styling (`Style`/`Visuals`); manual layout | M; est. 5–15 MB stripped; no runtime deps | Rerun viewer and many internal tools; no mainstream consumer app |
| 2 | **iced** | ◐ custom `shader` primitive can own a wgpu pipeline; no supported external-texture API; bridge unverified | Strong `Theme`/`Style`; flex layout | M; est. 8–20 MB | COSMIC desktop via `libcosmic`, Halloy IRC |
| 3 | **Slint** | ◐ `Image::from_borrowed_gl_2d_rgba_texture` (GL import) and `to_wgpu_*_texture` (export); no wgpu-texture import; mpv must target Slint's GL context/FBO | Strong declarative styles/palette; grid/flex layouts | M–H; Skia binaries; est. 15–40 MB; mobile toolchains | Concat video editor (desktop/Android), OTIV rail, WesAudio/Aava plugins, SK Signet chargers |
| 4 | **Xilem / Masonry** | ❌ no documented external-texture surface; `imaging` can draw images, not a video surface | Emerging; flex/grid; theme work is yours | M–H; Vello/wgpu; est. 15–30 MB | None known |
| 5 | **Vizia** | ❌ Skia image from pixels; no documented GPU-texture import | Strong stylesheets; morphorm layout | H; Skia; est. 20–50 MB | None known |
| 6 | **Floem** | ❌ no documented external-texture API; custom painter work would be needed | Strong CSS-like classes; taffy flex/grid | M; est. 10–25 MB | Lapce editor |
| 7 | **GPUI (Zed)** | ◐ upstream has no documented public video-surface API; `gpui_wgpu` exists internally | Strong Tailwind-like styling; taffy layout | H; est. 25–60 MB | Zed editor |
| 8 | **gpui-ce** | ✅ `SurfaceSource::Texture { Arc<dyn Any> }`, downcast to a wgpu 29 texture; `wgpu-surfaces` feature; copy path from wgpu 30 | Strong; taffy; components are yours | H; est. 25–60 MB | No major public app yet; community fork |
| 9 | **gpui-kit** | ❌ on Linux/Windows: `gpui-pre 0.3.14` surface API is macOS/iOS `CVPixelBuffer` only; `gpui-pre-wgpu` skips surfaces | Strongest component set (60–75+); theming | VH; est. 40–80 MB | Longbridge ecosystem; no media precedent |
| 10 | **wgpui** | ✅ `WgpuSurface`: double-buffered wgpu 30 texture in the UI tree, `present()`; direct mpv path possible | Strong; taffy; WGPUI Kit adapted from GPUI Kit | M–H; est. 15–35 MB | None known |
| 11 | **Makepad** | ✅ built-in zero-copy video: Linux DMA-BUF/GL, Windows D3D11VA, Android OES SurfaceTexture; **uses GStreamer, not libmpv** | Strong DSL/shaders; custom layout | M; est. 10–30 MB + GStreamer runtime on Linux | Moly AI, Robius, Makepad Studio |
| 12 | **Azul** | ? WebRender external images are theoretically possible; project is not usable | CSS/HTML-like; strong on paper | H; unknown | None; README says not usable |
| 13 | **KAS** | ❌ no documented external-texture API | Moderate; custom widget styling | M; est. 10–20 MB | None known |
| 14 | **Conrod** | ◐ image/texture widgets; no video path | Moderate theme; manual layout | L; est. 5–10 MB | Legacy examples only |
| 15 | **Druid** | ❌ | Moderate; flex | L; est. 5–10 MB | Runebender font editor (historical) |
| 16 | **OrbTk** | ❌ | Theme engine; CSS-like | L; est. 5–10 MB | Redox OS apps |
| 17 | **imgui-rs** | ✅ texture IDs; easy to bind an mpv frame as a texture | Strong theme; immediate layout | L; est. 2–6 MB | Game/debug tools; not consumer apps |
| 18 | **fltk-rs** | ◐ `Fl_RGB_Image`; no zero-copy GPU texture | Limited theming; FLTK layout | L; est. 2–6 MB + FLTK | Small utilities |
| 19 | **Dioxus** | ❌ webview cannot share an mpv wgpu texture; native Blitz is experimental | CSS/HTML; strong | L; Dioxus claims <5 MB desktop/mobile | Small apps/sites; no major media app |
| 20 | **Leptos** | ❌ (web) | CSS | Web bundle | Web apps |
| 21 | **Yew** | ❌ (web) | CSS | Web bundle | Web apps |
| 22 | **Sycamore** | ❌ (web) | CSS | Web bundle | Web apps |
| 23 | **Tauri / Wry** | ❌ system webview; no zero-copy mpv; native child window is a workaround | CSS; strong | L; 3–10 MB + system webview | Many desktop apps; no mpv-first media app |
| 24 | **Freya** | ❌ Skia image from pixels; no documented wgpu/mpv texture import; has optional camera/video integrations | Strong CSS-like styling; Skia | H; Skia; est. 20–40 MB | None major |
| 25 | **gtk-rs** | ✅ `GtkGLArea` + libmpv render API is technically proven; `GdkTexture` for CPU frames | CSS; GTK layout | M binary + GTK runtime; packaging heavy | GNOME Files, Builder, Videos, many distro apps |
| 26 | **Relm4** | ✅ same as GTK4 | CSS; GTK layout | M + GTK runtime | GNOME/Relm4 apps |
| 27 | **cxx-qt** | ✅ `QQuickItem`/`QSGTexture`; libmpv integration proven in the Qt ecosystem | QSS/QML; very strong | H; Qt libs; est. 20–50 MB + Qt runtime | VLC, OBS, Jellyfin Media Player, DaVinci Resolve |
| 28 | **qmetaobject** | ✅ Qt Quick path; same as Qt | QSS/QML | H + Qt; binding is stale | Qt apps using QML |
| 29 | **Bevy UI** | ✅ wgpu textures; engine can sample an imported frame | Custom ECS UI; taffy | H; est. 50–150 MB | Games, not apps |
| 30 | **Fyrox UI** | ✅ engine textures | Custom visual trees; verbose but flexible | H; est. 50–100 MB | Games |
| 31 | **Godot Rust** | ✅ `ImageTexture`/`Texture2D`; mpv via native texture upload, not a supported bridge | Godot themes; strong | H; est. 50–100 MB | Games; Godot apps |
| 32 | **Ribir** | ? wgpu painter could draw a texture; no documented video surface | Theme system; strong on paper | M; est. 10–20 MB | None |
| 33 | **WaterUI** | ✅ `wgpu-external-frame 0.4` + `waterui-video`; designed for frame import | Native theming; platform controls | ?; pre-1.0 | None yet |
| 34 | **ZNG** | ? no documented external texture | Theme; responsive layout | ? | None |
| 35 | **Blitz** | ✅ README lists a WGPU texture integration example; renderer, not app UI | CSS/HTML; strong | M; unknown | None; browser demo |
| 36 | **NSH** | ◐ native video (GStreamer on Linux, AVPlayer/MediaPlayer on mobile); **not libmpv** | Tailwind-like; strong | H; large runtime + web/GStreamer deps | None major |
| 37 | **Qt 6** | ✅ proven with libmpv (Jellyfin Media Player) | QSS/QML; strongest | H + Qt runtime | VLC, OBS, Jellyfin Media Player, DaVinci Resolve |

---

## 3. Candidate notes

### 3.1 egui / eframe — the baseline, not the winner

- **What it is:** immediate-mode library; `eframe` is the official app shell
  (winit + wgpu/glow). This is the existing `desktop/` baseline.
- **Why it is credible:** direct wgpu 30 path matches `mpv-engine`; stock
  `TextEdit` has caret/selection/clipboard/IME; AccessKit is built in; the
  existing slice already proves an external texture callback can composite.
- **Limits:** immediate mode rebuilds the UI each frame; idle is cheap only if
  repaint is disciplined. Variable-height waterfall windowing is custom
  (`show_rows` is fixed-row; `show_viewport` is the escape hatch). The current
  shell's look and media aspect were rough; those are fixable, not
  architectural blockers.
- **Mobile:** eframe documents Android backends (`android-game-activity`,
  `android-native-activity`); iOS is not in the official platform list.
- **Verdict:** the lowest-risk probe and the control against which the retained
  candidates must be measured. Not automatically the winner.

### 3.2 iced — mature retained, wrong mobile story

- **What it is:** a real retained framework (Elm architecture), with its own
  runtime and two renderers: wgpu 27 and `vello-cpu` software.
- **Strengths:** production-proven by System76's COSMIC (`libcosmic` is based
  on iced) and Halloy; text input/IME is wired through winit; strong theming;
  retained rendering should have lower idle/scroll CPU than immediate mode.
- **Limits:** no Android/iOS in the supported-platform list; no AccessKit
  dependency; no virtualized list (you build the waterfall windowing); the
  `shader` widget can own a wgpu pipeline, but there is no supported
  external-texture import, so the mpv path is custom work.
- **Verdict:** a good retained-performance control and a credible desktop app
  framework, but weaker than gpui-ce/egui on the exact leafbooru media and
  mobile criteria.

### 3.3 Slint — real mobile, partial video texture

- **What it is:** a real declarative native toolkit with its own `.slint`
  language, runtime, widgets and mobile backends. Not a webview.
- **Strengths:** Android and iOS are documented for Rust and C++ (the Jan 2026
  discussion said C++ mobile was not yet supported; the current mobile docs
  say it is); `ListView` virtualizes visible items; AccessKit is integrated;
  Skia/femtovg/software renderers; a real production media precedent (Concat
  video editor for desktop and Android) plus industrial/audio customers.
- **Video limit:** `slint::Image` can be built from a borrowed GL 2D texture or
  exported to a wgpu 29/30 texture, but there is no documented wgpu-texture
  *import*. An mpv path would have to render into Slint's GL context/FBO (on
  the femtovg GL backend) or copy pixels; per-backend work, not zero-copy by
  default.
- **Licensing:** GPL-3.0, Slint Royalty-free 2.0, or commercial. The
  royalty-free route needs a legal read before shipping; it is not a plain
  MIT/Apache dependency.
- **Verdict:** the strongest "real Android later" native option after GPUI-CE,
  but the mpv/wgpu path and license need proof before it can rank higher.

### 3.4 Xilem / Masonry — the Linebender successor, still experimental

- **What it is:** Masonry is the retained widget toolkit; Xilem is the reactive
  view layer. Built on winit, Vello + wgpu 30, Parley/Fontique, AccessKit.
- **Strengths:** the most modern Rust-native architecture on paper; AccessKit;
  IME and text layout are explicit goals; `virtual_scroll` exists; Android
  examples exist.
- **Limits:** 0.4.0 is the last release (2025-10-29); APIs are experimental;
  no production app; Android is examples-only and Masonry's Android View
  backend is "not yet generally usable"; no documented external-texture/video
  surface.
- **Verdict:** watch, do not bet the leafbooru slice on it yet.

### 3.5 Vizia — Skia desktop framework, small ecosystem

- **What it is:** declarative retained desktop framework with Skia rendering,
  CSS-like styles, AccessKit and morphorm layout.
- **Limits:** desktop only (Windows/Linux/macOS); no virtualized grid found;
  no documented external GPU texture; 0.4.0 (2026-04-23) and a small
  community. Skia build/package cost is high.
- **Verdict:** good architecture, not enough evidence for a media-heavy app.

### 3.6 Floem — Lapce's UI layer, stale release

- **What it is:** retained reactive framework with fine-grained signals,
  taffy flex/grid, virtual lists, wgpu via vger/vello or Skia/tiny-skia.
- **Strengths:** real production use in Lapce; efficient retained view tree;
  virtual list examples; good styling.
- **Limits:** published crate is 0.2.0 (2024-11-14) while the repo moved on
  (wgpu 27 in git); desktop only; no documented external-texture API; no
  AccessKit. Using it means pinning git or accepting an old release.
- **Verdict:** interesting retained alternative, but release/API risk and the
  video gap put it below iced/Slint.

### 3.7 GPUI family — four different answers

**GPUI upstream (Zed).** The real hybrid immediate/retained framework behind
Zed. It now has split platform crates (`gpui_macos`, `gpui_linux`,
`gpui_windows`, `gpui_ios`, `gpui_web`, `gpui_wgpu`) and wgpu backends
(Metal/Vulkan/DX12/GL/WebGPU). It is pre-1.0, Apache-2.0 as a crate, and tied
to Zed's release cadence. It has iOS but no upstream Android crate. It has no
documented public video-surface API; Zed does not need one.

**GPUI-CE.** A community fork with standalone versioning, `gpui_platform`,
`gpui_ce_wgpu`, `gpui_ce_mobile` (Android) and `gpui_ce_ios`. Its docs state that
the same views run on desktop, iOS and Android; Android uses `NativeActivity`,
wgpu over Vulkan or GLES; iOS uses UIKit/Metal; both deliver touch, system
keyboard composition and an AccessKit tree. Its `SurfaceSource::Texture`
downcasts to a wgpu 29 texture, so an mpv frame can be composited as a normal
element — with a wgpu 29↔30 bridge or a copied import. The cost is that it is
componentless: Input/caret/IME UI, buttons, dialogs, hover and the waterfall
are yours.

**GPUI Kit.** Not a framework. It is published on crates.io as
`gpui-component` (repo `longbridge/gpui-kit`): a large component library
(60–75+ components, Input, virtual lists, tables, dock, editor) pinned to
`gpui-pre 0.3.14`, with desktop + WASM support and experimental mobile
hosting. Its hard blocker for leafbooru is the surface API: `gpui-pre`'s
public surface source is macOS/iOS `CVPixelBuffer` only, and `gpui-pre-wgpu`
ignores surfaces on Linux/Windows. That means no normal-element mpv texture
on the two desktop targets; a native child window or a patched `gpui-pre` is a
workaround, not the requirement. It also cannot share a type graph with
gpui-ce.

**wgpui.** An independent fork of GPUI-CE 0.3.3 with a unified wgpu 30 + winit
backend, taffy layout, native text (CoreText/DirectWrite/Pango), AccessKit,
and a first-class `WgpuSurface` (double-buffered wgpu texture in the UI tree,
`present()` for the producer). It is the cleanest media architecture of the
four. It is also 25 stars, 0.4.1, MSRV 1.100, and explicitly says it is not a
drop-in for GPUI-CE or Zed GPUI. Treat it as a high-upside, high-churn probe,
not a foundation.

**Correction to `02-STACK-LANDSCAPE.md`:** that document says GPUI has "no
official mobile". That is no longer true for the family as a whole. Upstream
GPUI now ships `gpui_ios`; GPUI-CE documents both Android and iOS backends;
wgpui is still desktop-only; GPUI Kit remains desktop + WASM with experimental
mobile hosting. The blanket claim must be split by variant.

### 3.8 Makepad — the media dark horse

- **What it is:** a real native framework/runtime with its own live-editable
  DSL, renderer and mobile toolchains. Not a webview.
- **Media strength:** it has built-in zero-copy video paths: Linux DMA-BUF/GL
  (including NVIDIA OES handling), Windows D3D11VA NV12 planes, Android OES
  `SurfaceTexture`. `PortalList` virtualizes visible rows with variable
  heights.
- **Limits:** the video stack is GStreamer-based, not libmpv; the leafbooru
  slice explicitly requires mpv. Its renderer/DSL are its own, the ecosystem
  is small, and its crates.io release (1.0.0, 2025-05-13) lags the repo's 2.0
  line. Accessibility is a semantics/a11y tree in source, not a verified
  platform AccessKit integration.
- **Verdict:** if the mpv requirement were relaxed, Makepad would be a serious
  candidate because it already solves zero-copy video on desktop and Android.
  Under the current requirement, it is a dark horse that needs an mpv bridge.

### 3.9 Azul, KAS, and the dead toolkits

- **Azul:** real WebRender-based architecture and an active repo, but its own
  README says **"Azul is NOT usable yet"**; the current release is from 2+
  years ago, APIs change frequently, and there is no production app. Exclude.
- **KAS:** a real retained toolkit with wgpu, AccessKit and virtual list/grid
  support; desktop only, small community, no video texture API. A credible
  niche toolkit, not a leafbooru top candidate.
- **Conrod:** unmaintained since 2022; the original maintainer stepped down and
  recommended egui. Exclude.
- **Druid:** explicitly **UNMAINTAINED / discontinued**; successor is Xilem;
  README says it lacks accessibility. Exclude.
- **OrbTk:** last release 2020, last push 2022; Android was "planned" via
  cargo-node, never native. Exclude.

### 3.10 Bindings: imgui-rs, fltk-rs

- **imgui-rs:** FFI bindings to Dear ImGui. Immediate mode, many renderer
  backends, texture IDs make video easy, but no accessibility, no native
  mobile story, and the release is 0.12.0 (2024-05-05). It is a game-tool UI,
  not an app framework. Exclude from the top.
- **fltk-rs:** FFI bindings to FLTK. Small and fast, but limited theming,
  partial IME, no accessibility, no virtual grid, no mobile. Exclude.

### 3.11 Web, webview and app frameworks

- **Dioxus:** a strong app framework with first-class desktop/mobile delivery,
  but desktop and mobile default to a **system webview**. Native Blitz/WGPU is
  experimental. A webview cannot share an mpv wgpu texture; canvas/video
  elements are a different path. Exclude from the mpv-first shortlist.
- **Leptos / Yew / Sycamore:** web frameworks. They are not native UI
  frameworks and need a browser or webview. Exclude.
- **Tauri / Wry:** a webview wrapper with excellent mobile/desktop packaging,
  but the UI is HTML/CSS/JS in WebView2/WKWebView/WebKitGTK/Android WebView.
  No zero-copy mpv, no shader control. Already rejected in `01-DECISIONS.md`.
- **Freya:** a real native framework on Dioxus + Skia, with AccessKit, virtual
  scroll, Android (site + `freya-android`), and optional video integrations.
  It is much more credible than "Dioxus = webview", but its Skia renderer has
  no documented mpv/wgpu texture import. A mid-tier candidate, not top-tier.

### 3.12 GTK4 / Relm4 and Qt

- **GTK4 / Relm4:** excellent Linux-native toolkit: CSS theming, AT-SPI
  accessibility, `GtkListView`/`GtkGridView`, and `GtkGLArea` for libmpv.
  But there is no official Android/iOS, Windows/macOS require bundling GTK,
  and the runtime/packaging is heavy. A Linux-only fallback, not the
  cross-platform mobile path.
- **Qt 6 / cxx-qt / qmetaobject:** the industry-proven media stack (VLC, OBS,
  Jellyfin Media Player, DaVinci Resolve). Qt Quick has real Android/iOS
  targets, QML virtualized views, accessibility and a proven libmpv path.
  The costs are C++/QML, Qt licensing (LGPL/commercial), large runtime
  packaging, and cxx-qt's mobile support is untested. Keep Qt as the
  **control/benchmark**, not the Rust-native goal.

### 3.13 Game engines

- **Bevy UI:** real wgpu renderer, AccessKit, taffy/parley, Android/iOS
  examples. But it is an engine UI: no virtualized waterfall, no app-grade
  text input/IME story, huge build/binary. Exclude.
- **Fyrox UI:** 28+ widgets and a flexible visual-tree styling model, but a
  game-engine UI, OpenGL-default (wgpu backend in 2.0-rc), no mobile evidence,
  no accessibility. Exclude.
- **Godot Rust (gdext):** Godot's Control UI on a full game engine, with
  Android/iOS export and `ImageTexture`. It is a game engine, not a Rust UI
  framework; binary size, engine loop and UI model are wrong for leafbooru.
  Exclude.

### 3.14 New experiments: Ribir, WaterUI, ZNG, Blitz, NSH

- **Ribir:** real retained framework with a wgpu painter and theme system, but
  mobile is "not yet", the published crate is 0.3.0 (2024-08-26), and the repo
  moved to a 0.4 alpha. Watch.
- **WaterUI:** pre-1.0 multi-backend framework with native Apple/GTK4 backends
  and a self-drawn Hydrolysis backend for Android/Windows/Linux; it already
  depends on `wgpu-external-frame 0.4` and has a video component. That is
  architecturally interesting for leafbooru, but 530 stars and 0.5.2 mean it
  is not a production bet yet. Watch.
- **ZNG:** tiny (83 stars) but active, with Android setup and accessibility
  claims; renderer/virtualization details are unverified. Not a top candidate.
- **Blitz / Dioxus Native:** an HTML/CSS renderer on Vello/wgpu with AccessKit
  and a WGPU texture example. It is a renderer, not a widget toolkit; beta.
  Useful as a rendering experiment, not as the app framework.
- **NSH:** a native-shell runtime with native views on iOS/Android/desktop,
  GPUI embedding and GStreamer video on Linux. It is not a pure Rust UI
  framework, its GPUI backend is an embedding path, and its video is not
  libmpv. Exclude from the mpv-first shortlist.

---

## 4. Ranked shortlist for leafbooru

### 4.1 Criteria

The ranking is **risk-adjusted fit for the leafbooru slice**, not a
performance verdict. It uses the same criteria as `06-SHELL-EVALUATION.md`:

| Criterion | Weight | Why |
|---|---:|---|
| External mpv/wgpu frame compositing on Linux/Windows | 25 | Hard requirement for the video slice |
| Text input/caret/IME/clipboard and focus | 15 | Search and settings must be real |
| Virtualized waterfall grid, scroll correctness, hover/click | 15 | Core browsing surface |
| Measured startup/frame pacing/jank/video start/seek | 20 | The actual goal; unmeasured until the probe |
| CPU/GPU/memory and build/binary cost | 10 | Heat/battery and iteration speed |
| Component ecosystem and implementation effort | 5 | Time to a real slice |
| API stability, licensing, packaging, future mobile seam | 10 | Long-term foundation |

No candidate gets a numeric score in this survey. A score without measurements
would be fake precision. The ranks below are a **probe order**.

### 4.2 Ranked probe order

#### Tier 1 — build the same slice now

**1. egui / eframe 0.37 (baseline)**

- **Why first:** the only candidate with a proven wgpu 30 external-texture
  callback, stock text input/IME/caret/clipboard, AccessKit, Android backends,
  and an existing leafbooru shell. It is the lowest-risk way to get a real
  measured baseline and the control for every other candidate.
- **What must be proven:** scroll frame pacing and CPU/heat at 120 Hz with 120
  variable-height tiles; a real waterfall windowing layer; UI polish; Linux IME.
- **Why it may lose:** immediate-mode CPU cost/heat, custom grid work, weaker
  out-of-the-box look, partial accessibility.

**2. gpui-ce 0.3**

- **Why second:** the strongest desktop architecture with a real external
  texture surface (`SurfaceSource::Texture`, wgpu 29), AccessKit, virtual
  lists, text/IME primitives, and documented Android/iOS backends. It is the
  closest public analogue to the Discord Phoenix shape (shared Rust core,
  native-feeling desktop UI, mobile seam later).
- **What must be proven:** the wgpu 29↔30 mpv bridge (copy cost), a hand-built
  Input/caret/IME/focus layer, a variable-height waterfall, and the existing
  shell's P0/P1 defects.
- **Why it may lose:** componentless cost, API churn, wgpu major mismatch.

**3. wgpui 0.4.1**

- **Why third:** the cleanest media architecture in the GPUI family — wgpu 30,
  `WgpuSurface` with `present()`, taffy, AccessKit, native text, virtual lists.
  If it works, it removes the wgpu 29 bridge entirely.
- **What must be proven:** that a 25-star, 0.4 project with an unpublished Kit
  is stable enough for a real app; API churn; desktop-only means Android is a
  separate later shell.
- **Why it may lose:** youth, bus factor, churn; not a foundation yet.

#### Tier 2 — compare if Tier 1 fails or if the measurements are close

**4. iced 0.14 / 0.15-dev**

- Mature retained desktop framework, COSMIC-proven, good text/IME, efficient
  retained tree. Fails Android, accessibility, built-in virtualization and
  the external-texture API; the mpv path is custom shader work. A useful
  retained-performance control.

**5. Slint 1.19**

- Real Android/iOS (Rust), virtualized `ListView`, AccessKit, declarative
  theming, and a real video-editor precedent. The mpv path is GL-texture/FBO
  work per backend, not a documented wgpu import; licensing needs review. The
  best "mobile later" alternative if GPUI-CE's wgpu bridge fails.

**6. Qt 6 via cxx-qt (control, not the Rust-native goal)**

- The proven media stack: Qt Quick + libmpv, Android/iOS, accessibility,
  virtualized views. Heavy C++/QML and Qt licensing/packaging. Use it as the
  "what a mature media stack looks like" benchmark, not as the chosen Rust
  foundation unless the Rust-native options fail the slice.

#### Tier 3 — watch / niche

**7. Freya 0.5** — real native Skia framework, AccessKit, virtual scroll,
Android listed, video integrations. No documented mpv/wgpu texture import;
young. A credible B-tier alternative if Skia video can be solved.

**8. Makepad** — best built-in zero-copy video and Android/iOS, `PortalList`
virtualization. But GStreamer, not mpv; own DSL/renderer; small ecosystem.
Would move up only if the mpv requirement is relaxed or a bridge is proven.

**9. Floem** — Lapce-proven retained framework, wgpu, virtual lists, taffy.
Published release is old (0.2.0, 2024), desktop only, no external texture or
accessibility. Watch the next release.

**10. Xilem / Masonry** — modern Vello/wgpu/AccessKit architecture, but
experimental and no video surface. Watch.

**11. Vizia** — Skia, AccessKit, clean declarative model, desktop only, no
virtual grid or video texture. Watch.

**12. KAS** — AccessKit, virtual list/grid, wgpu; desktop only, small, no video
texture. Niche.

**13. GTK4 / Relm4** — excellent Linux-native fallback; no mobile, heavy
runtime. Only if Linux-only becomes acceptable.

**14. imgui-rs / fltk-rs** — cheap, texture-friendly (imgui), but not
app-grade for text/accessibility/mobile. Not shortlisted.

### 4.3 Why this order and not another

- **egui first is a risk decision, not a performance claim.** It is the only
  candidate with all of: existing shell, wgpu 30, stock text/IME, AccessKit,
  Android, and a proven external-texture callback. It gives the fastest path
  to a measured baseline. If a retained candidate cannot beat it on frame
  pacing/CPU/heat, the port has no case.
- **gpui-ce second is the upside bet.** It has the best architecture and the
  mobile seam, but its video path is wgpu 29 and its components are yours.
  It must beat egui on measurements to justify that cost.
- **wgpui third is the clean-media bet.** If the 25-star risk is acceptable,
  it is architecturally the best match for wgpu 30 + mpv. It is not a
  foundation until it survives the slice.
- **iced and Slint are the credible alternatives** if the GPUI family fails:
  iced for retained desktop performance, Slint for real mobile and
  declarative UI. Neither has a documented zero-copy mpv path.
- **Qt is the control.** It proves what "good" looks like for media, but it is
  not the Rust-native foundation the user wants.

No winner is declared. The probe protocol and the go/no-go gate stay in
`06-SHELL-EVALUATION.md`.

---

## 5. Explicit exclusions

### 5.1 Unusable or dead

| Project | Reason | Evidence |
|---|---|---|
| **Azul** | README: "Azul is NOT usable yet"; the README itself calls the current release 2+ years old, and the newer 0.2.0 tag is a development snapshot; APIs unstable | `fschutt/azul` README, 2026-11-26 |
| **Druid** | "UNMAINTAINED"; project discontinued; successor Xilem; no accessibility | `linebender/druid` README |
| **Conrod** | Original maintainer stepped down; last release 2020; last push 2022 | `pistondevelopers/conrod` README + GitHub |
| **OrbTk** | Last release 2020; last push 2022; Android only "planned" via cargo-node | `redox-os/orbtk` README + GitHub |

### 5.2 Wrong layer for mpv / the app

| Project | Reason |
|---|---|
| **Tauri / Wry** | Webview UI; no zero-copy wgpu/mpv texture; shader control is not there. Already rejected. |
| **Dioxus (default)** | Desktop/mobile default is a system webview; native Blitz is experimental and has no app widget toolkit. |
| **Leptos / Yew / Sycamore** | Web frameworks, not native UI; need a browser/webview. |
| **Blitz / Dioxus Native** | HTML/CSS renderer, beta; no app framework or virtualized waterfall. |
| **NSH** | Native views + GStreamer/AVPlayer, not libmpv; hybrid runtime, not a pure Rust UI framework. |
| **Bevy UI / Fyrox UI / Godot Rust** | Game-engine UI; wrong app model, huge binaries, no virtualized media grid. |

### 5.3 Not a framework, or not mobile-ready

| Project | Reason |
|---|---|
| **gpui-kit** | Component library pinned to `gpui-pre`; hard Linux/Windows surface blocker; cannot share a type graph with gpui-ce. |
| **imgui-rs** | Bindings to Dear ImGui; immediate-mode game-tool UI; no accessibility/mobile. |
| **fltk-rs** | Bindings to FLTK; limited theming/IME/accessibility; no mobile. |
| **gtk-rs / Relm4** | Real toolkit, but no Android/iOS and heavy runtime; Linux-only fallback. |
| **Qt 6 / cxx-qt / qmetaobject** | Technically strongest media stack, but C++/QML + Qt licensing/packaging; control, not the Rust-native goal. |
| **Ribir** | Mobile "not yet"; published release stale; no video surface. |
| **WaterUI** | Pre-1.0, 530 stars, API moves; interesting but not production-ready. |
| **ZNG** | 83 stars, tiny, unverified renderer/virtualization; not a production bet. |

---

## 6. Gaps and unverified claims

These are the claims that need the probe or a source check before they can be
treated as facts. This section is intentionally blunt.

1. **No performance measurements.** No candidate was built or run for this
   survey. All "fast/efficient" statements are architecture arguments.
2. **No mpv zero-copy proof per candidate.** The API existence is verified for
   egui (`PaintCallback`), gpui-ce (`SurfaceSource::Texture`), and wgpui
   (`WgpuSurface`). Actual `mpv-engine` import, frame pacing, and copy cost are
   unverified on this NVIDIA/DRM setup. `mpv-engine`'s export path already
   failed at `gbm_bo_create` in the existing environment; the software fallback
   is not a zero-copy result.
3. **gpui-kit surface blocker is from the earlier audit**, not re-run in this
   survey. The cited `gpui-pre 0.3.14` source and `gpui-pre-wgpu` behavior must
   be re-checked against the exact 0.11.0 lockfile before excluding it for good.
4. **Slint wgpu import is absent.** Only GL texture import and Slint→wgpu
   export are documented. An mpv path through Slint's GL context is plausible
   but unproven, and the Skia/Metal backend would need a different path.
5. **iced external texture is custom work.** The `shader` widget can own a
   wgpu pipeline, but there is no supported external-texture import. The
   mpv/device-sharing path is unverified.
6. **IME on Vizia, KAS, Freya, FLTK and Makepad is not verified end-to-end.**
   egui, iced, Slint, GPUI/GPUI-CE and Qt/GTK have documented or source-level
   IME paths; the smaller frameworks need a live fcitx5/ibus test.
7. **Android was not built or run.** No Android target/device in this
   environment. Android/iOS columns are source claims, not tested artifacts.
   Xilem Android is examples-only; Masonry's Android View backend is "not yet
   generally usable"; Freya Android is website/dep-level; WaterUI is pre-1.0.
8. **Binary sizes and build times are L/M/H estimates**, not measurements.
   The probe must build each candidate and strip the release binary.
9. **Stars/push dates are snapshots.** GitHub API values read 2026-11-26 can
   lag real activity; crates.io dates are release dates, not commit dates.
10. **Some repos have newer unreleased lines than crates.io:** iced 0.15-dev,
    Slint 1.20-dev, gpui-ce 0.4-dev, GPUI 0.2.2 vs Zed main, Makepad 2.0,
    Dioxus 0.8 alpha, Freya 0.6 alpha. Pin exact commits/tags in the probe.
11. **Licensing needs a legal read for Slint and Qt.** Slint's royalty-free
    license is not MIT/Apache; Qt is LGPL/commercial. GTK is LGPL; FLTK is
    LGPL with a static-link exception. Do not treat "crates.io license" as the
    whole packaging story.
12. **NSH's GPUI backend status is contradictory across sources.** nsh.dev
    documents the GPUI backend as available and embedding-oriented; the GPUI
    Kit README (Nov 2026) says its GPUI desktop backend is "in development".
    Do not rely on NSH for this slice.
13. **"Accessibility" is not one thing.** AccessKit on Windows/macOS, AT-SPI on
    Linux, Qt's bridge, and webview DOM accessibility are different quality
    levels. Only a live screen-reader test counts.

---

## 7. Primary sources

All links were retrieved on **2026-11-26**. Release dates are from crates.io
unless a GitHub release is explicitly cited.

### 7.1 Version, license and repository data

- crates.io API, per-crate `/versions` and `/dependencies` endpoints, e.g.
  <https://crates.io/api/v1/crates/egui/versions>,
  <https://crates.io/api/v1/crates/slint/versions>,
  <https://crates.io/api/v1/crates/gpui-ce/versions>.
  Used for all "latest version/date/license/MSRV" cells.
- GitHub API repository metadata, e.g.
  <https://api.github.com/repos/emilk/egui>,
  <https://api.github.com/repos/iced-rs/iced>,
  <https://api.github.com/repos/slint-ui/slint>,
  <https://api.github.com/repos/zed-industries/zed>,
  <https://api.github.com/repos/gpui-ce/gpui-ce>,
  <https://api.github.com/repos/longbridge/gpui-kit>,
  <https://api.github.com/repos/Muktidaya/wgpui>,
  <https://api.github.com/repos/makepad/makepad>,
  <https://api.github.com/repos/fschutt/azul>,
  <https://api.github.com/repos/kas-gui/kas>,
  <https://api.github.com/repos/pistondevelopers/conrod>,
  <https://api.github.com/repos/linebender/druid>,
  <https://api.github.com/repos/redox-os/orbtk>,
  <https://api.github.com/repos/tauri-apps/tauri>,
  <https://api.github.com/repos/DioxusLabs/dioxus>,
  <https://api.github.com/repos/marc2332/freya>,
  <https://api.github.com/repos/Relm4/Relm4>,
  <https://api.github.com/repos/KDAB/cxx-qt>,
  <https://api.github.com/repos/bevyengine/bevy>,
  <https://api.github.com/repos/FyroxEngine/Fyrox>,
  <https://api.github.com/repos/godot-rust/gdext>,
  <https://api.github.com/repos/water-rs/waterui>,
  <https://api.github.com/repos/zng-ui/zng>,
  <https://api.github.com/repos/DioxusLabs/blitz>.
  Used for stars, last push, archived status, license metadata.
- GitHub releases atom feeds, e.g.
  <https://github.com/fschutt/azul/releases.atom>,
  <https://github.com/makepad/makepad/releases.atom>,
  <https://github.com/marc2332/freya/releases.atom>.
  Used for release tags where crates.io and repo differ.

### 7.2 Framework-specific sources

- **egui/eframe:** <https://github.com/emilk/egui/blob/main/README.md>
  (platforms, Android, AccessKit, wgpu/glow);
  <https://docs.rs/eframe/latest/eframe/> (Android feature flags);
  <https://github.com/emilk/egui/blob/main/crates/egui/src/containers/scroll_area.rs>
  (`show_rows` / `show_viewport`);
  <https://github.com/emilk/egui/blob/main/crates/egui-wgpu/src/renderer.rs>
  (`Callback` / `PaintCallback`).
- **iced:** <https://github.com/iced-rs/iced/blob/master/README.md>
  (supported platforms: Windows/macOS/Linux/Web; wgpu + vello-cpu);
  <https://github.com/iced-rs/iced/blob/master/Cargo.toml> (wgpu, vello-cpu,
  no accesskit);
  <https://github.com/iced-rs/iced/blob/master/winit/src/conversion.rs>
  (`Ime::Preedit/Commit` → `InputMethod`);
  <https://github.com/iced-rs/iced/blob/master/widget/src/shader.rs>
  (custom primitives).
- **Slint:** <https://docs.slint.dev/latest/docs/slint/guide/platforms/mobile/general/>
  and <https://docs.slint.dev/latest/docs/slint/guide/platforms/mobile/android/>
  / <https://docs.slint.dev/latest/docs/slint/guide/platforms/mobile/ios/>
  (Android/iOS Rust support);
  <https://docs.slint.dev/latest/docs/slint/reference/std-widgets/views/listview/>
  (visible-only instantiation);
  <https://docs.rs/slint/latest/slint/struct.Image.html>
  (`from_borrowed_gl_2d_rgba_texture`, `to_wgpu_29_texture`,
  `to_wgpu_30_texture`);
  <https://github.com/slint-ui/slint/blob/master/CHANGELOG.md>
  (accessibility entries);
  <https://github.com/slint-ui/slint/discussions/10425> (historical C++ mobile
  status, 2026-01-12; the current mobile docs supersede it).
- **Xilem/Masonry:** <https://github.com/linebender/xilem/blob/main/README.md>
  and `xilem/ARCHITECTURE.md` (Vello/wgpu, AccessKit, Android/mobile goals);
  <https://crates.io/crates/masonry> (Android View backend "not yet generally
  usable");
  <https://github.com/linebender/xilem/blob/main/masonry/src/widgets/mod.rs>
  (`virtual_scroll`).
- **Vizia:** <https://github.com/vizia/vizia/blob/main/README.md>
  (Skia, AccessKit, desktop platforms).
- **Floem:** <https://github.com/lapce/floem/blob/main/README.md>
  (wgpu/vger/vello/Skia/tiny-skia, virtual list, taffy);
  <https://github.com/lapce/floem/blob/main/Cargo.toml> (wgpu 27 in git).
- **GPUI upstream:** <https://github.com/zed-industries/zed/blob/main/crates/gpui/README.md>
  (platforms, Metal, AccessKit);
  <https://github.com/zed-industries/zed/blob/main/crates/gpui_wgpu/Cargo.toml>
  (wgpu metal/gles/vulkan/webgpu);
  <https://github.com/zed-industries/zed/blob/main/Cargo.toml> (`gpui_ios`,
  `gpui_wgpu`, no `gpui_android`).
- **gpui-ce:** <https://docs.rs/gpui-ce/latest/gpui/_documentation/guides/mobile/index.html>
  (Android/iOS builds, text input, safe area);
  <https://docs.rs/gpui-ce/latest/gpui/_documentation/platforms/index.html>
  (iOS Metal, Android wgpu Vulkan/GLES, AccessKit);
  <https://gpui-ce.github.io/> (Apache-2.0, cross-platform).
- **gpui-kit:** <https://github.com/longbridge/gpui-kit/blob/main/README.md>
  (components, virtual lists, AccessKit, desktop + WASM, mobile experimental);
  <https://github.com/longbridge/gpui-kit/blob/main/Cargo.toml>
  (`gpui-pre =0.3.14`, `gpui-fast 0.1.19`).
  Surface blocker: `gpui-pre 0.3.14` `src/elements/surface.rs` (macOS/iOS
  `CVPixelBuffer` only) and `gpui-pre-wgpu 0.3.14` `src/wgpu_renderer.rs`
  ("Surfaces are macOS-only for video playback"), as audited in
  `06-SHELL-EVALUATION.md` on 2026-11-26.
- **wgpui:** <https://github.com/Muktidaya/wgpui/blob/master/README.md>
  (`WgpuSurface`, wgpu 30 + winit, taffy, Pango/DirectWrite/CoreText,
  AccessKit, desktop-only); <https://crates.io/crates/wgpui> (0.4.1,
  2026-11-20; dependencies wgpu 30.0.1, accesskit 0.25.2, taffy 0.15.1).
- **Makepad:** <https://github.com/makepad/makepad/blob/main/README.md>
  (Android/iOS toolchains, GPU renderer);
  <https://github.com/makepad/makepad/blob/main/widgets/core/src/portal_list.rs>
  (visible range/virtual list);
  <https://github.com/makepad/makepad/blob/main/widgets/core/src/text_input.rs>
  (IME/selection/caret);
  <https://github.com/makepad/makepad/blob/main/widgets/families/media/src/video.rs>
  (Linux DMA-BUF/GL, Windows D3D11VA, Android OES zero-copy paths).
- **Azul:** <https://github.com/fschutt/azul/blob/master/README.md>
  ("Azul is NOT usable yet"; WebRender; 2+ year old release).
- **KAS:** <https://github.com/kas-gui/kas/blob/master/README.md>
  (virtual list/grid, AccessKit, wgpu; desktop platforms).
- **Conrod:** <https://github.com/pistondevelopers/conrod/blob/master/README.md>
  (maintainer stepped down; recommends egui).
- **Druid:** <https://github.com/linebender/druid/blob/master/README.md>
  ("UNMAINTAINED"; discontinued; successor Xilem; no accessibility).
- **OrbTk:** <https://github.com/redox-os/orbtk/blob/master/README.md>
  (platforms; Android/iOS "planned"; OrbClient).
- **imgui-rs:** <https://crates.io/crates/imgui> (0.12.0, 2024-05-05;
  renderer backends).
- **fltk-rs:** <https://github.com/fltk-rs/fltk-rs> and
  <https://crates.io/crates/fltk> (1.5.24, 2026-11-22; FLTK wrapper).
- **Dioxus:** <https://github.com/DioxusLabs/dioxus/blob/main/README.md>
  (desktop/mobile, webview, experimental WGPU/Blitz, <5 MB claim);
  <https://dioxuslabs.com/learn/0.7/guides/platforms/> (desktop webview,
  mobile same engine).
- **Leptos:** <https://crates.io/crates/leptos> (0.8.23, 2026-10-31).
- **Yew:** <https://crates.io/crates/yew> (0.23.0, 2026-03-10).
- **Sycamore:** <https://crates.io/crates/sycamore> (0.9.4, 2026-10-06).
- **Tauri/Wry:** <https://github.com/tauri-apps/tauri/blob/dev/README.md>
  (system webview per platform; Android 7+/iOS 9+);
  <https://crates.io/crates/wry> (0.58.2, 2026-11-26).
- **Freya:** <https://freyaui.dev/> (Linux/Windows/macOS/Android/Web; Skia;
  AccessKit; virtual lists; camera/video integrations);
  <https://crates.io/crates/freya> (0.5.4, 2026-11-22;
  `freya-android` target dependency).
- **gtk-rs:** <https://github.com/gtk-rs/gtk4-rs/blob/master/README.md>
  (GDK X11/Wayland/Win32/macOS; GSK OpenGL/Vulkan; GTK 4 bindings).
- **Relm4:** <https://github.com/Relm4/Relm4/blob/main/README.md>
  (GTK4; apps list).
- **cxx-qt:** <https://github.com/KDAB/cxx-qt/blob/main/README.md>
  (CI on Linux/Windows/macOS/WASM; Qt interop).
- **qmetaobject:** <https://crates.io/crates/qmetaobject> (0.2.10,
  2023-11-03; QML/Qt).
- **Qt 6:** <https://doc.qt.io/qt-6/supported-platforms.html>
  (Qt 6.12: Linux/Windows/macOS, Android 9–17, iOS 18+; Qt Quick backends).
- **Bevy:** <https://github.com/bevyengine/bevy/tree/main/examples/mobile>
  (mobile examples); <https://crates.io/crates/bevy> (0.20.1, 2026-10-28);
  `bevy_ui` Cargo (AccessKit, parley, taffy).
- **Fyrox:** <https://github.com/FyroxEngine/Fyrox/blob/master/README.md>
  (desktop/web; 28+ widgets);
  `fyrox-impl/Cargo.toml` (OpenGL default, wgpu backend 2.0-rc).
- **Godot Rust:** <https://github.com/godot-rust/gdext> (0.5.6, 2026-11-22;
  Godot 4 bindings); <https://docs.godotengine.org/en/stable/tutorials/export/exporting_for_android.html>
  and `/exporting_for_ios.html` (export targets).
- **Ribir:** <https://github.com/RibirX/Ribir/blob/master/README.md>
  (wgpu painter, theme system; iOS/Android "not yet"; IME "usable but rough").
- **WaterUI:** <https://github.com/water-rs/waterui/blob/main/README.md>
  (UIKit/AppKit/GTK4 backends; Hydrolysis for Android/Windows/Linux;
  `water run --platform android/ios`; pre-1.0);
  `Cargo.toml` (`wgpu 30`, `wgpu-external-frame 0.4`, `waterui-video`,
  Android API 33).
- **ZNG:** <https://github.com/zng-ui/zng/blob/main/README.md>
  (cross-platform, accessibility claim, Android setup).
- **Blitz:** <https://github.com/DioxusLabs/blitz/blob/main/README.md>
  (beta; Vello/wgpu; AccessKit; WGPU texture example; Android browser builds).
- **NSH:** <https://nsh.dev/docs/gpui/> (GPUI backend, GStreamer/WebKitGTK
  deps, native video); <https://nsh.dev/docs/platforms> (iOS/Android/macOS/
  Windows/Linux/GPUI/Web/TUI).
- **Existing audit:** `06-SHELL-EVALUATION.md` and `AGENT-WORK-REVIEW.md`
  (gpui-kit surface blocker, mpv GBM failure, existing shell defects). These
  are project-local primary sources, not external docs.

### 7.3 Production-app evidence

| App / project | Framework | Link |
|---|---|---|
| Rerun viewer | egui/eframe | <https://github.com/rerun-io/rerun> |
| Zed editor | GPUI | <https://github.com/zed-industries/zed> |
| COSMIC desktop / libcosmic | iced | <https://github.com/pop-os/libcosmic> |
| Halloy IRC | iced | <https://github.com/squidowl/halloy> |
| Lapce editor | Floem | <https://github.com/lapce/lapce> |
| Concat video editor | Slint | <https://slint.dev/showcase> |
| Moly AI | Makepad | <https://github.com/moly-ai/moly-ai> |
| GNOME apps (Files, Builder) | GTK4 | <https://apps.gnome.org/> |
| Jellyfin Media Player | Qt + libmpv | <https://github.com/jellyfin/jellyfin-media-player> |

These links establish that the framework ships in a real app; they do not
establish that the app has leafbooru's exact media/scroll profile. The probe
still decides.

---

## 8. Bottom line

- **Real native frameworks worth the leafbooru probe:** egui/eframe,
  gpui-ce, wgpui, iced, Slint. Freya and Makepad are credible second-tier
  alternatives; Qt is the mature control.
- **Not frameworks, or not the right layer:** gpui-kit (components),
  Dioxus/Tauri/Leptos/Yew/Sycamore (webview/web), gtk-rs/fltk-rs/imgui-rs/
  cxx-qt/qmetaobject (bindings), Bevy/Fyrox/Godot (game engines), Blitz
  (renderer), NSH (native-shell runtime).
- **Dead or unusable:** Azul, Druid, Conrod, OrbTk.
- **No winner.** The next step is the same slice in the top candidates, with
  real measurements. If the retained candidates cannot beat the egui baseline
  on frame pacing, CPU/heat and video start/seek, the Rust port has not
  justified itself yet.
