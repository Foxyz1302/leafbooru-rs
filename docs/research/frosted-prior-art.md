# Frosted / backdrop blur prior art (GPUI + wgpu)

Research date: 2026-11-28. Branch `gpui-kit-rebuild`.
Scope: prior art we can cite or reuse for per-element frosted glass, plus the
measured costs in this repo. Read-only; web + local sources only.

**Companion doc:** `docs/research/frosted-gpui-renderer.md` covers the concrete
patch hooks in *this* tree (`gpui-fast 0.1.19` + `gpui-fast-wgpu`). This file
adds the ecosystem prior art, the reusable blur building blocks, and the cost
model. It also corrects one premise: `gpui-ce 0.3.0` — our previous engine —
**already has a real `Styled::blur` / `Styled::backdrop_blur` implementation**
that was dropped in the rebuild. `docs/23`'s “no per-element backdrop blur in
gpui” is true for upstream Zed and `gpui-fast`, not for `gpui-ce`.

---

## 0. Adopt / reject summary

| Item | What it is | Licence | Verdict |
|---|---|---|---|
| **`gpui-ce 0.3.0` filters** (`gpui_ce_render::blur`, `gpui_ce_wgpu::filters`) | Working scene primitive + wgpu split/downsample/2-pass Gaussian/composite for `blur` and `backdrop_blur` | Apache-2.0 | **ADOPT (port)** if we want renderer-level frosted panels. Closest code to us; already written against a sibling GPUI fork. wgpu 29 → needs a small 30 port. |
| **`sonorahq/gpui`** | GPUI fork with `Styled::backdrop_blur`, `Styled::blur`, edge fades, tint/saturation; wgpu + Metal + DirectX | Apache-2.0 | **REFERENCE** for Gaussian pyramid, radius batching, region clipping, no-clear passes. **REJECT as engine** (no Android/mobile crates; full-frame mirror for backdrops). |
| **Zed effect-layer stack** `#63773/#63777/#63778/#63779/#63780/#63781/#63794` | CSS-filter-like layers, backdrop blur, variable blur, drop shadow | Apache-2.0 (Zed) | **REJECT** — all closed unmerged 2026-09-04/05. Code lives in author forks / GPUIX. Cite as upstream status only. |
| **Zed `#54512` / `#59026`** | `BlurRect`/`LensRect` dual-Kawase primitives; DirectX backdrop blur | Apache-2.0 | **REJECT** — closed unmerged; `#54512` moved to `df49b9cd/zed`, `#59026` closed for no staff buy-in. |
| **Upstream window blur** (`WindowBackgroundAppearance::Blurred`, DWM/Mica, Wayland ext-background-effect) | OS-compositor blur behind the whole window | Apache-2.0 | **CITE ONLY** — not per-element; Android has no equivalent system material. |
| **`longbridge/gpui-kit` + `gpui-component` + `gpui-base`** | Component library / base crate | Apache-2.0 (per `LICENSE-APACHE`) | **NO SUPPORT** — no blur/backdrop/glass components found. Only focus-blur and dialog dimming. |
| **`longbridge/gpui-fast`** | The engine we ship | Apache-2.0 | **NO PER-ELEMENT BLUR** — only `WindowBackgroundAppearance::Blurred` mapped to Windows 11 acrylic (`crates/gpui_windows/src/fast/backdrop.rs`). |
| **`vendor/gpui-mobile/src/components/glass/*`** | “Apple Glass” widget set | repo metadata says **AGPL-3.0**; no root `LICENSE` file found | **REJECT as glass** — every widget is a translucent fill/border/shadow; zero shaders, zero blur, zero backdrop capture. Names are marketing only. |
| **`backdrop-blur-wgpu 0.2.0`** | Toolkit-agnostic wgpu backdrop blur: separable Gaussian + dual-Kawase, rounded mask, tint | MIT OR Apache-2.0 | **REFERENCE / port source.** wgpu 29 only; pre-release API; requires an offscreen source. Not a drop-in for wgpu 30. |
| **`dual-kawase-blur 0.1.0`** | GUI-agnostic wgpu dual-Kawase, 5-tap down / 8-tap up, tint, scissor | MIT OR Apache-2.0 | **REFERENCE / possible port source.** wgpu 27; no rounded-rect mask; composite is a full-rect alpha blend. |
| **`bevy_blur_regions 0.5.0`** | Bevy plugin, selective region blur | MIT OR Apache-2.0 | **REFERENCE ONLY** — Bevy 0.14 render-graph integration, not reusable in GPUI. |
| **`egui_bg_layer` / `egui_glass`** | egui glass layers | MIT | **REJECT** — glow/egui-specific. |
| **Flutter per-chip `BackdropFilter`** | `ClipRRect` + `BackdropFilter(sigma 8)` per chip | BSD-3-Clause (Flutter) | **REJECT as mobile default** — Flutter’s own app turns it off on mobile (`settings.dart:36`). Keep our non-blur composition; consider the pre-blurred image surrogate instead. |
| **`luciascarlet/gpui-glass-demo`** | Liquid-glass WGSL demo on GPUI-CE, with perf report | check repo before reuse | **REFERENCE ONLY** — author says not production, not a crate, macOS-only validated. |

---

## 1. Upstream Zed GPUI

### 1.1 Per-element backdrop blur: never merged

Searches for `backdrop_blur` / `LayerFilter` in `zed-industries/zed` and
`zed-industries/gpui` return **no code**. The feature has only ever existed in
closed PRs/forks.

| PR | Title | Status | Notes |
|---|---|---|---|
| [#63773](https://github.com/zed-industries/zed/pull/63773) | `gpui: add effect layers to the scene, style and window` | **closed**, 2026-09-04, unmerged | Core of the stack. `LayerEffects { blur, color_matrix, backdrop_blur, backdrop_matrix, mask, blend_mode, clips }`; `LayerBegin`/`LayerEnd` scene batches; `BlurPlan` = two Gaussian passes on a shrunk texture. |
| [#63777](https://github.com/zed-industries/zed/pull/63777) | `gpui_apple: render effect layers with Metal` | **closed** unmerged | Offscreen texture pool, premask pass, two Gaussian passes, composite. |
| [#63778](https://github.com/zed-industries/zed/pull/63778) | `gpui_wgpu: render effect layers with wgpu` | **closed** unmerged | `wgpu_effects.rs` + `shaders_effects.wgsl`; same passes. WebGPU needs `COPY_SRC` on the canvas; WebGL falls back to straight paint. |
| [#63779](https://github.com/zed-industries/zed/pull/63779) | `gpui_windows: render effect layers with DirectX 11` | **closed** unmerged | |
| [#63780](https://github.com/zed-industries/zed/pull/63780) | `gpui: variable blur for a masked backdrop` | **closed** unmerged | Two-axis variable sigma, `VARIABLE_BLUR_RADIUS_CAP = 96` taps. |
| [#63781](https://github.com/zed-industries/zed/pull/63781) | `gpui: drop-shadow on effect layers` | **closed** unmerged | |
| [#63794](https://github.com/zed-industries/zed/pull/63794) | `gpui: clip a rounded overflow box through an effect layer` | **closed** unmerged | |

The stack’s own description says it was built for **GPUIX**, a React renderer
by `@remorses`, and split into reviewable PRs. All were closed within ~24 h;
no review discussion is visible (only CLA-bot comments). Treat this as “no
staff buy-in / not accepted upstream”, not as “rejected on technical merit”.

Earlier, independent attempts:

| PR | Title | Status | Why it matters |
|---|---|---|---|
| [#54512](https://github.com/zed-industries/zed/pull/54512) | `Add BlurRect and LensRect rendering primitives` | **closed** 2026-04-22, unmerged | Dual-Kawase backdrop (`BlurRect`) + Liquid-Glass refraction (`LensRect`); WGPU snapshot → downsample/upsample → composite, Metal port, DirectX stub. Author moved it to `df49b9cd/zed`. |
| [#59026](https://github.com/zed-industries/zed/pull/59026) | `gpui: Add DirectX backdrop blur primitive` | **closed** 2026-06-11, unmerged | Framebuffer snapshot + Kawase pyramid, rounded-rect composite. Closed explicitly for no staff buy-in and single-backend implementation. |
| [#58833](https://github.com/zed-industries/zed/pull/58833) | `gpui: Add glass content rendering for translucent surfaces` | **closed** 2026-11-19, unmerged | Different problem: preserves destination alpha on AA edges over a system-glass window; adds `Styled::glass(bool)` and a Windows/macOS quad pipeline. Useful if we ever compose over a translucent window, not for in-window chips. |

### 1.2 Window-level blur that *is* upstream

These are real, but they blur the OS desktop behind the window; they do not
blur in-window content.

* macOS: `WindowBackgroundAppearance::Blurred` = `NSVisualEffectView`.
  macOS 27 broke `Selection` material (no `CABackdropLayer`); fixed by
  [#65361](https://github.com/zed-industries/zed/pull/65361) using
  `UnderWindowBackground` (merged 2026-10-09).
* Windows: DWM backdrop API + `MicaBackdrop`/`MicaAltBackdrop`
  ([#41842](https://github.com/zed-industries/zed/pull/41842), merged
  2025-11-18). `gpui-fast` additionally maps `Blurred` to Windows 11 acrylic
  (`DWMSBT_TRANSIENTWINDOW`).
* Linux/Wayland: KDE blur protocol replaced by `ext-background-effect-v1`
  ([#53746](https://github.com/zed-industries/zed/pull/53746), merged
  2026-10-30). X11 still has no blur
  ([#14590](https://github.com/zed-industries/zed/issues/14590), open).
* Open bugs: Windows acrylic broken on some Win11 builds
  ([#67282](https://github.com/zed-industries/zed/issues/67282)); blur not
  applied when launched without a file/folder
  ([#49087](https://github.com/zed-industries/zed/issues/49087)); About modal
  over-exposed under translucent themes
  ([#62634](https://github.com/zed-industries/zed/issues/62634)); window
  background appearance not applied at creation
  ([#63134](https://github.com/zed-industries/zed/pull/63134), open).

### 1.3 Verdict

**ADOPT:** nothing from upstream for per-element glass.
**CITE:** the closed effect-layer stack as evidence that upstream has no
accepted backdrop-filter primitive; window-level blur as a separate feature.

---

## 2. Longbridge forks and the vendored mobile backend

### 2.1 `longbridge/gpui-kit` / `gpui-component` / `gpui-base`

* `gpui-component` now redirects to `longbridge/gpui-kit`; components live in
  `gpui-kit/crates/component`, base behaviour in `crates/base`.
* Code search for `glass`, `frosted`, `acrylic`, `vibrancy` finds no component.
  `blur` hits are focus-blur (`on_blur`), box-shadow `blur_radius`, and dialog
  backdrop dimming. No `backdrop_blur`, no `LayerFilter`.
* `gpui-base 0.11.0` (registry) has the same: dialog backdrops are just
  elements; no blur.
* **Verdict: no glass implementation to adopt.** Their “glass” is not even a
  translucent-material helper; it is ordinary fills/borders.

### 2.2 `longbridge/gpui-fast` (our engine)

* No `backdrop_blur`, `paint_backdrop`, `BackdropBlur`, `LayerFilter`,
  `FilterBoundary`, or `blur_and_composite` in the source.
* Only window background:
  `crates/gpui_windows/src/fast/backdrop.rs` implements
  `WindowBackgroundAppearance::Blurred` as Windows 11 acrylic
  (`DwmSetWindowAttribute(DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_TRANSIENTWINDOW)`),
  falling back to the legacy accent policy before build 22621.
* The scene has `Primitive::{Shadow, Quad, Path, Underline, Mono/Subpixel/PolychromeSprite, Surface, NativeView}` and `StartLayer/EndLayer` clips, but no filter/backdrop primitive.
* **Verdict: per-element glass would be a new renderer feature, not a config
  flip.** See `frosted-gpui-renderer.md` for the exact hooks.

### 2.3 `vendor/gpui-mobile/src/components/glass/*` — what it actually does

The module doc says “Frosted translucent panels, vibrancy, SF-style controls”
and the type is called `panel(dark)`, but the implementation is:

```rust
// panel.rs
div().rounded(px(13.0)).bg(hsla(0.,0.,1.,0.06)).border_1()...
```

Every file in the directory is the same pattern:

| File | What it draws |
|---|---|
| `panel.rs` | translucent HSLA fill + 1 px border + radius; `separator` = 0.5 px line |
| `buttons.rs` | `hsla(...,0.18)` fill, tinted text; capsule = solid `rgb(BLUE)` or 1 px outline |
| `hero_card.rs` | linear-gradient background + translucent overlay panel |
| `notification.rs` | `panel()` + icon square + text |
| `search_bar.rs` | translucent fill + border + emoji icon |
| `segmented_control.rs` | translucent track + brighter active segment |
| `settings_list.rs` | rows, `toggle` = solid green/gray track + white thumb |
| `slider.rs` | rounded track/fill/thumb |
| `tab_bar.rs` | translucent bar + top border |

There is **no shader, no texture sample, no offscreen pass, no backdrop
capture, no blur pipeline** anywhere in `components/`. “Frosted glass” here
means “semi-transparent fill with a border”.

Licence: repo metadata says **AGPL-3.0**; the root `LICENSE` path returned
404. If any of this code is redistributed, confirm the licence first. The
visual pattern is trivial and independently reproducible; do not copy AGPL
source into a permissively licensed crate without checking.

**Verdict: REJECT as a glass implementation.** Keep only the layout/visual
recipe, and reimplement it in our own code if needed.

---

## 3. Other GPUI projects / forks with real blur

### 3.1 `gpui-ce 0.3.0` — the most directly reusable code (Apache-2.0)

This is the engine our previous tree used (`docs/14`, `docs/17`, `docs/18`).
It is in the local registry:

```
~/.cargo/registry/src/index.crates.io-*/gpui-ce-0.3.0/
~/.cargo/registry/src/index.crates.io-*/gpui_ce_render-0.3.0/
~/.cargo/registry/src/index.crates.io-*/gpui_ce_wgpu-0.3.0/
```

It has the real API:

* `Styled::blur(radius)` — CSS `filter: blur()`, isolates the element’s
  subtree, blurs it, composites it back.
* `Styled::backdrop_blur(radius)` — CSS `backdrop-filter: blur()`.
* `Styled::backdrop_filter(vec![Filter::Blur(..)])`.
* `Window::paint_backdrop_filter(bounds, radii, smoothing, filters)`.
* `Filter::Blur(Pixels)` → `ScaledFilter::Blur(ScaledPixels)`.

Implementation (`gpui_ce_wgpu/src/wgpu_renderer/filters.rs` +
`gpui_ce_render/src/blur.rs`):

1. Scene gets a `BackdropFilter` primitive; `ScenePlan` emits
   `PrimitiveBatch::BackdropFilters`.
2. At draw time, if the current target is the root target, the blur samples
   **the current target directly** — no full-screen offscreen copy. If inside
   an isolated opacity/filter group that inherits the backdrop, it snapshots
   the parent layers into `backdrop_snapshot_texture` (full-size); a content
   filter stops inheritance.
3. `blur_and_composite`:
   * one downsample pass at **half resolution** (`DOWNSAMPLE_FACTOR = 2`;
     `downsampled_dimension = ceil(w/2)`),
   * horizontal Gaussian at half-res,
   * vertical Gaussian at half-res,
   * composite with rounded-rect SDF and `LoadOp::Load` into the target.
4. Kernel: `sigma = radius * 0.5`, cutoff `3σ`, sample count `ceil(3σ)`
   clamped to **32 samples per side**, and sample spacing grows for larger
   radii instead of truncating the kernel.
5. Scissor: `ScissorRectangle::for_blurred_bounds(bounds, 3σ, w, h)` in
   half-res coordinates, so the passes only shade the chip plus its kernel
   margin.
6. Each pass currently uses `LoadOp::Clear` even though the scissor writes
   every needed texel. At 1220×2712 the two half-res targets are
   `610×1356×4 = 3.31 MB` each, so a single chip pays **three full-target
   clears ≈ 9.9 MB** plus the composite. Sonorahq explicitly removed these
   clears (“skip its clears”); the same patch applies here.
7. Backdrop filters are batched consecutively in the plan, but the renderer
   still runs one `blur_and_composite` per filter and reopens the main pass
   after each batch. There is no shared blur for same-radius chips.

**Verdict: ADOPT (port).** It is the shortest path to real frosted panels in
a GPUI fork, and it is the same architecture we already measured. Porting to
`gpui-fast-wgpu` (wgpu 30) is still a real patch: scene primitive, plan batch,
style/styled setters, pipeline layout, two targets, three shader stages,
composite. But it is far less speculative than writing from scratch.

### 3.2 `sonorahq/gpui` — production-quality independent implementation

Repo: <https://github.com/sonorahq/gpui> (Apache-2.0, standalone GPUI
workspace, no mobile crates). README advertises “optional blur, backdrop
blur and edge masks”; added 2026-08-15, with later perf/quality work.

API:

* `Styled::blur(Pixels)` — element subtree as a layer.
* `Styled::backdrop_blur(Pixels)` — **pixels are sigma**, not radius.
* `backdrop_tint` (mix towards colour + alpha) and `backdrop_saturation`
  (added 2026-11-27).
* `fade_edges` / `fade_sides`; layer scale/translate; `GPUI_FILTERS=0`
  disables filters.

Algorithm (`crates/gpui/src/scene.rs`):

* `GAUSSIAN_SIGMA = 4.0` scaled px: sigma ≤ 4 runs as a full-resolution
  separable Gaussian (2 passes, reach `3σ`).
* Larger sigma runs a **Gaussian pyramid**, not classic dual Kawase (the
  README still says “Dual Kawase”; the code was replaced in PR #57):
  * `BLUR_LEVELS = 6`; `levels = clamp(floor(log2(sigma / 2)), 1, 6)`.
  * Downsample passes (bilinear 4-tap box, variance `1.25`), then a
    separable Gaussian at the deepest level, then upsample passes (4
    diagonal bilinear taps + box, variance `1/6 + 1/4`).
  * `Pyramid::for_sigma` subtracts the variance added by down/up passes and
    solves for the deepest-level sigma.
  * PR #57 replaced dual Kawase because it produced square/diamond/pixelated
    wide blurs; the Gaussian pyramid keeps the falloff round.
* Backdrop batching: same-radius backdrops batch together; a different
  radius starts a new batch. PR #11 clips the blur to the batch’s region
  instead of the whole frame. PR #68 separates radii; PR #81 adds tint.
* Edge handling: every tap is weighted by how much falls inside the frame;
  wgpu/Metal render an overscan past the right/bottom edge so an edge bar
  blurs real content rather than a stretched border row (PR #57).

Cost architecture (from `wgpu_renderer.rs`):

* `filtered = !(backdrops.is_empty() && effects.is_empty())`.
* `mirrored = (filtered && !backdrops.is_empty()) || overscanned`: **any
  backdrop routes the whole frame through `FilterTarget::Frame`** (an
  offscreen texture), because a backdrop must sample what was painted under
  it. This is the cost difference vs `gpui-ce`: full-frame store + read,
  then the region-clipped blur passes. On mobile that is ~13.2 MB extra
  store/read at 1220×2712.
* Targets: `Backdrop`, `Frame`, `Level(n)` (halved n times), `Scratch`,
  `Spread(n)`; allocated on first use and freed when idle.
* Pipelines: `backdrop_punch` + `backdrops` composite implements
  `dst = mix(dst, blurred, k)`, preserving a see-through window’s alpha.

**Verdict: REFERENCE, not engine.** Steal the Gaussian-pyramid math,
radius batching, edge weighting, and “no clears” idea. Do **not** swap our
engine for it: no Android platform, and the full-frame mirror is the wrong
trade on Adreno.

### 3.3 Other projects

* `remorses/gpuix` (Apache-2.0): React/Bun bindings for GPUI. Uses macOS
  window vibrancy (`windowBackground: 'blurred'`), not per-element blur.
  The effect-layer stack was built for it but is not upstream.
* `luciascarlet/gpui-glass-demo`: GPUI-CE Liquid Glass experiment. Real WGSL
  blur/refraction/reflection crates (`crates/gpui-glass`), but the author
  explicitly says it is not production and not a crate, and only validates
  macOS. Useful for visual equations; not a dependency.
* `Muktidaya/wgpui`: GPUI-CE 0.3.3 fork, Apache-2.0; no blur/backdrop
  primitive found. Not relevant.
* `polachok/helix-gpui`: Helix frontend; no blur work. Not relevant.
* `Glass-HQ/gpui`: no evidence of a glass implementation; README is stock
  GPUI. Not relevant.

---

## 4. Reusable wgpu blur crates / techniques

### 4.1 Crates

| Crate | Version / wgpu | Algorithm | What it gives you | Licence | Verdict |
|---|---|---|---|---|---|
| `backdrop-blur-wgpu` | 0.2.0 / **wgpu 29** | Separable Gaussian for radius < 16 px; dual-Kawase (max 6 levels) for ≥ 16 px | Host hands `SourceView { view, size, color_space }`; crate owns ping-pong scratch, rounded-rect mask, tint, retention cache | MIT OR Apache-2.0 | **REFERENCE**; port shaders/algorithm. API is pre-release and wgpu 29. |
| `backdrop-blur-core` | 0.2.0 | Shared types/thresholds, no GPU | `KAWASE_THRESHOLD_PX = 16`, `MAX_KAWASE_LEVELS = 6`, `sigma ≈ radius/3`, `resolve_kawase_levels` | MIT OR Apache-2.0 | **REFERENCE** for constants. |
| `dual-kawase-blur` | 0.1.0 / **wgpu 27** | 5-tap downsample, 8-tap tent upsample; default 3 passes | Zero per-frame alloc; tint, grain, scissor, animation; `OffscreenBackdrop` when target lacks `COPY_SRC` | MIT OR Apache-2.0 | **REFERENCE**; claims ~0.15–0.25 ms for a 24 px blur on modern desktop GPUs. Not drop-in. |
| `bevy_blur_regions` | 0.5.0 / Bevy 0.14 | Dual-Kawase regions driven by UI nodes | Selective screen-region blur | MIT OR Apache-2.0 | REJECT for us; cite architecture only. |
| `egui_bg_layer` / `egui_glass` | egui | Glow/egui shader layers | — | MIT | REJECT. |
| `libblur` | current | CPU image blur | — | check | REJECT for per-frame UI. |

Version mismatch is the headline: our stack pins **wgpu 30.0.1**, while the
two usable crates target 27/29. Neither is a dependency we can add today;
both are small enough to port (a few WGSL files + a bind group layout).

### 4.2 Techniques worth copying

1. **Two-pass separable Gaussian** for small radii (σ ≤ ~4–8 px), with
   linear-sampling tap pairing (the “lerp hack”): a 1D kernel of 2N+1 taps
   becomes N bilinear samples. Impeller uses this and caps the kernel at 50
   taps.
2. **Downsample before blurring** for larger radii. Two patterns:
   * gpui-ce: one 2× downsample, then two Gaussian passes; 32 taps/side max,
     spacing grows for large radii.
   * Impeller: `CalculateScale(sigma)` = 1.0 for σ ≤ 4, else `4/σ` rounded to
     a power of two, floor 1/16; then down + Y + X.
3. **Gaussian pyramid** (sonorahq) instead of pure dual Kawase: downsample N
   times, separable Gaussian at the deepest level, upsample back. Keeps wide
   blurs round and avoids Kawase’s square/diamond artifacts.
4. **Scissor the blur to the target region + 3σ**. This is what makes small
   rounded regions cheap: the vertex/fragment work scales with chip area,
   not screen area.
5. **Skip the clears.** All three blur passes write every texel inside the
   same scissor; `LoadOp::Load` is valid and saves 3 × half-res target writes
   per blur.
6. **Batch / group by radius.** Same-radius backdrops can share one blur
   (Flutter `BackdropGroup`, sonorahq batching). Different radii need
   separate passes or a variable-blur shader.
7. **Premultiply before averaging.** GPUI’s frame clear is transparent; a
   straight-alpha average produces dark halos at chip edges. Flutter/Impeller
   handles premultiplied alpha explicitly.
8. **Round-rect composite with SDF**, not a separate stencil/clip pass. Both
   gpui-ce and gpui-fast already have SDF corner math in shaders.
9. **Capture from the current target, not a full offscreen frame**, when the
   renderer can split the pass and read the attachment. `gpui-ce` does this at
   the root; `sonorahq` mirrors the whole frame. The former is the mobile-
   friendly choice.

### 4.3 Cost shape for a small rounded region

For a chip `w×h` with sigma `s` and kernel reach `3s`:

* Full-res pixels touched: `(w+6s)(h+6s)`.
* Half-res downsample: ~1/4 of that, one pass.
* Two half-res Gaussian passes: ~1/2 of that, `2 × taps` samples per texel.
* Composite: one full-res scissored quad, plus the rounded mask.
* Fixed costs dominate for chips: per pass overhead, per-blur target
  clear/load, and the main-pass reopen (`LoadOp::Load` of the target).

A 150×40 chip with σ=8 device px touches `(150+48)(40+48) ≈ 17.4k` full-res
px; the blur math is negligible. The 9.9 MB of clears and the pass breaks are
what cost milliseconds.

---

## 5. Measured costs in this repo

Phone: Xiaomi 2312DRA50G, Adreno 710, 1220×2712, 120 Hz. Emulator: API 36
x86_64, GTX 1080 via gfxstream. Target size `1220×2712×4 = 13.2 MB`.

### 5.1 docs/18 — current best numbers (`android-renderer-perf`)

| Scene | GPU | present | fps / shaded |
|---|---|---|---|
| Full grid with images | 13.6 ms | 11.5 ms | ~70 fps |
| Grid, image tiles skipped | 8.7 ms | 6.7 ms | ~106 fps |
| Skip-scene clear + present | — | 0.6 ms | 120 fps |
| **After root-background fold** | **7.1 ms** | **0.7–2.6 ms** | **120 fps** |
| Detail while paging, before | 13.3–43 ms | 11.6 ms | shaded 5.4–7.9 Mpx |
| Detail while paging, after | **4.7–7.4 ms** | **0.9–3.0 ms** | shaded 1.7–3.0 Mpx |
| Idle detail, preview under full image | 22.6 ms | — | shaded 4.30 Mpx (img 4.22) |

Root-fold side effects: shaded 6.15 → **3.13 Mpx** (img 2.54, quads 0.59),
overdraw **0.94×**. Emulator: shaded 3.02 → 0.64 Mpx, GPU 0.3 → 0.1 ms.
Page-background fold: present **15 ms / 40 fps → 7.3 ms / 56 fps**.
Opacity layers removed: **~33 fps scroll** baseline before the fix.

### 5.2 docs/17 — opacity/filter pass model (gpui-ce, not gpui-fast)

> **Scope correction:** this model is for `gpui-ce 0.3.0`; `gpui-fast` does
> not create per-element opacity targets (see `frosted-gpui-renderer.md`
> §0). Use these numbers for “what a viewport-sized offscreen costs”, not as
> the current tree’s baseline.

* `N` opacity/filter groups → **`3N + 2` render passes**, `N+2` full-screen
  clears, `N+1` full-screen composites.
* 13.2 MB BGRA target; one group clear + composite ≈ 53 MB of traffic →
  **2.6–5.3 ms per group** at 15–30 GB/s.
* Three spinner dots: **8–16 ms/frame**.
* Ten concurrent thumbnail fades: **26–53 ms** before other work.
* Whole-scene offscreen + blit: ~40 MB → **1.5–2.7 ms**.
* Static grid with no opacity/filter: 1 pass, 1 clear, 0 composites.

These are order-of-magnitude, explicitly “unverified”; docs/18 later
confirmed the opacity diagnosis by removing the layers.

### 5.3 docs/14 + docs/15 — present-bound at full resolution

* 1220×2712: present **26 ms**, ~66 frames/2 s (**33 fps**).
* 610×1356: present **1–2 ms**, ~230 frames/2 s (**115 fps**).
  Quartering pixels cut present ~17× → fill/present-bound, not a fixed
  compositor cadence.
* 4× MSAA → 1× for paths: **no change**. Mailbox present: **no change**.
  Swapchain latency 1 vs 2: **no change**.
* Any `path()`/SVG in the tree allocates a full-res 4× MSAA intermediate
  (1220×2712) on Adreno; the grid’s rounded quads are quads, so this is not
  normally active.
* CPU during a 30 ms frame ~4 ms; the render thread is blocked in
  acquire/present or GPU completion.

### 5.4 What this implies for blur

Use the 13.2 MB full-target traffic as the unit:

* **Full-frame offscreen capture + composite** (sonorahq-style, or Flutter
  ungrouped): one extra store + read + write ≈ 40 MB → **1.5–2.7 ms** by the
  docs/17 model, before any blur samples. On a 7.1 ms GPU frame that alone
  consumes the ~1.2 ms headroom to 8.33 ms.
* **Per-chip gpui-ce blur**: 3 half-res clears ≈ **9.9 MB** + main-pass
  `LoadOp::Load` (up to 13.2 MB) + composite. At 15–30 GB/s that is
  **~0.8–1.5 ms per chip**; 60–72 chips is **50–100 ms**. Flutter’s
  independent Windows measurement (36 ungrouped panels, sigma 15) is
  **12.4 ms p50 raster** ≈ 0.34 ms/panel on an RTX 4070 — same shape, faster
  GPU.
* **Remove the clears + avoid the pass reopen**: blur work becomes
  region-bound (~17k px/chip) and the fixed cost is the pass count. Even
  then, 4 passes × 60 chips = 240 passes is a lot; batching/grouping is
  required for a chip-dense grid.
* **One shared full-frame blur** (Flutter `BackdropGroup`): 0.83 Mpx at
  half-res × 2 axes × up to 64 samples ≈ 53 M texture samples. Flutter’s
  grouped desktop number is **4.16 ms p50** on an RTX 4070; Adreno 710 will
  be substantially worse. Not viable at 120 fps.
* **Pre-blurred image surrogate** (existing `frosted-gpui-renderer.md` §5a):
  ~0.2 Mpx extra sampling + 4–16 KB per tile, estimated **0.05–0.1 ms**,
  no renderer change, works inside scroll-layer tiles. This remains the
  cheapest path for chips.

### 5.5 Flutter baseline recorded in this repo

None. `docs/02-STACK-LANDSCAPE.md` only notes “BackdropFilter blur slower on
Windows (flutter/flutter#191207)”. No local FPS/A-B number for Flutter’s
frosted chips was recorded; the implementation default is the strongest
signal (§6.3).

---

## 6. Flutter’s frosted chips and `BackdropFilter` implementation

### 6.1 The app code

`/mnt/torrents/G_drive_backup/.Projects/SoyDev/Flutter/leafbooru/lib/search_view.dart`

* `_TagBadge.build` (~1287): `useBlur = settings.useFrostedTags.value`;
  builds a container with `Color.alphaBlend(color 0.12, black 0.45)` fill,
  1 px border, radius 6; if blur is on, wraps it in
  `ClipRRect(radius 6, child: BackdropFilter(filter: ui.ImageFilter.blur(sigmaX: 8, sigmaY: 8), child: container))`.
* `_InfoChip.build` (~1320): same pattern, white 0.06 over black 0.45.
* There is **one BackdropFilter per chip**, not one per tile or screen.
  A tile can have 5–6 chips; a 2-column screenful 60–72 chips.
* `settings.dart:36`: `useFrostedTags = _persistedSignal(..., !_isMobilePlatform)`.
  **Frosted tags default ON on desktop, OFF on mobile.** The toggle is
  exposed in settings (`search_view.dart:614`).
* The app already comments on the cost of blurred shadows: “a blurred shadow
  is an offscreen pass per label, a few per tile, every frame of a scroll”.

### 6.2 Engine path (Flutter/Impeller)

* `BackdropFilterLayer` (`engine/src/flutter/flow/layers/backdrop_filter_layer.cc`):
  * `Preroll` calls `AutoPrerollSaveLayerState::Create(context, true, bool{filter})`
    and sets `renderable_state_flags = kSaveLayerRenderFlags`.
  * `Paint` calls `state_stack.save().applyBackdropFilter(paint_bounds(), filter, blend_mode, backdrop_id)` then paints children.
  * `Diff` adds a **readback region** for the filter target/input; “Backdrop
    filter paints everywhere in cull rect”.
* `MutatorContext::applyBackdropFilter` pushes onto the layer state stack.
* Impeller `Canvas::SaveLayer` with a backdrop:
  * determines a subpass coverage (`subpass_coverage`), clamps to max render
    pass attachment size;
  * `FlipBackdrop(...)` captures the current pass into a texture; if a
    `backdrop_id` is shared by multiple filters, the texture is cached and
    the shared filter is `RenderToSnapshot` once;
  * can use framebuffer fetch on devices that support it and when this is
    the last backdrop in the onscreen pass (`should_use_onscreen`);
  * wraps the captured texture as `FilterInput`.
  (See `impeller/display_list/canvas.cc` around `L1880–L2000`, e.g. the
  `ae9b586f34a8` revision linked in flutter/flutter#191207.)
* `GaussianBlurFilterContents` is a **three-pass** process:
  1. downsample (only for large sigma),
  2. Y-direction Gaussian,
  3. X-direction Gaussian.
  * `CalculateScale(sigma)`: `1.0` for `sigma <= 4`; else `4/sigma` rounded
    to the nearest `1/2^n`, clamped to at least `1/16`.
  * `kGaussianBlurMaxKernelSize = 50`; the “lerp hack” roughly halves the
    sample count.
  * Bounded blur treats out-of-bounds as transparent black and cannot reuse
    mipmaps; unbounded blur can.
  * Sigma is clamped to 500.
* Important semantics: without an explicit clip, the affected region is the
  **entire screen** (Flutter docs). `ClipRRect` is what makes each chip’s
  blur child-sized. `BackdropGroup` + `BackdropFilter.grouped` can share one
  capture/blur, but **bounded blur prevents grouping** (documented and
  measured).

### 6.3 Cost and regressions

Flutter docs call `BackdropFilter` “relatively expensive”, especially for a
non-local filter like blur, and recommend `ImageFiltered` when only one
widget is being blurred.

Measured, flutter/flutter
[#191207](https://github.com/flutter/flutter/issues/191207) (open, Windows,
Impeller, 36 frosted panels, sigma 15, 2442×1380):

| Case | raster p50 | p95 | over budget |
|---|---|---|---|
| scroll, ungrouped, unbounded | **12.41 ms** | 15.58 ms | 4/239 |
| scroll, grouped, unbounded | **4.16 ms** | 4.47 ms | 0/239 |
| scroll, grouped, bounded | **9.76 ms** | 12.54 ms | 0/239 |

Other numbers from the same thread: a real app on Windows/RTX 4070 moved from
Skia 1.67 ms p50 to Impeller 5.65 ms p50; one `ImageFiltered` blur around an
80% opacity 180×53 thumbnail cost ~1 ms/frame; a frame had ~26
`RenderPassGLES::EncodeCommandsInReactor` and ~5 `canvas.saveLayer`.

Historical Android/Impeller reports:

* [#109858](https://github.com/flutter/flutter/issues/109858) (2022):
  SkiaPerf raster regression for the BackdropFilter family after an engine
  roll; closed same day.
* [#126353](https://github.com/flutter/flutter/issues/126353) (2023):
  Impeller blur BackdropFilter degradation; closed as fixed on master.
* [#149989](https://github.com/flutter/flutter/issues/149989) (2024):
  multiple BackdropFilters performed worse on Impeller than Skia; fixed via
  engine PR #53760 (shared backdrop grouping), closed 2024-09-18.
* [#161297](https://github.com/flutter/flutter/issues/161297) (2025): iOS
  Impeller BackdropFilter worse than Skia; closed 2025-01-29.
* The only open performance issue found in this search is the Windows one
  above.

### 6.4 Sigma/radius parity

Flutter `ImageFilter.blur(sigmaX: 8)` is a Gaussian **standard deviation of
8 logical px**. `gpui-ce`’s `Styled::backdrop_blur(radius)` converts
`sigma = radius * 0.5`, so the visual match is **`backdrop_blur(16.)`**.
`sonorahq`’s `backdrop_blur(Pixels)` takes **sigma** directly, so it would be
`backdrop_blur(8.)`. This is load-bearing for Flutter parity; do not copy a
number without checking the unit.

---

## 7. Recommendation

### 7.1 What to reuse

1. **`gpui-ce 0.3.0` filter code (Apache-2.0) — primary port source.**
   `gpui_ce_render::blur` + `gpui_ce_wgpu::filters` + the style/scene/window
   plumbing already implement `blur` and `backdrop_blur` with a top-level
   in-place capture, half-res downsample, 2-pass Gaussian, 3σ scissor, and
   rounded composite. It is the same code family as our old measurements and
   is already in the local registry. Port it to `gpui-fast-wgpu` (wgpu 30)
   behind a feature flag rather than designing a new primitive from zero.
2. **Sonorahq’s Gaussian pyramid** for σ > ~8 px, if we ever blur large
   panels. Use its variance budget and radius batching; do not copy its
   full-frame mirror.
3. **Pre-blurred thumbnail surrogate** for chips (existing
   `frosted-gpui-renderer.md` §5a). It is the only option that is cheap,
   works inside scroll-layer tiles, and needs no renderer fork.
4. **Flutter’s non-blur composition** as the fallback: the app’s
   `Color.alphaBlend(color 0.12, black 0.45)` fill + 1 px border + radius 6 is
   exactly what Flutter paints when `useFrostedTags` is off, and our
   `crates/leaf-widgets/src/waterfall/overlay.rs` already matches it.

### 7.2 What to patch

If true frosted panels are required (settings sheet, search bar, tab bar, a
few large surfaces):

* Port the `gpui-ce` primitive and passes into `gpui-fast-wgpu` +
  `vendor/gpui-mobile`'s Android/iOS wgpu path.
* **Replace the three `LoadOp::Clear` passes with `LoadOp::Load`** (same
  scissor writes every needed texel). This removes ~9.9 MB of half-res
  traffic per blur.
* Keep one backdrop cut at end-of-scene where possible; each mid-scene cut
  costs a full-target `LoadOp::Load` on a tiler.
* Batch same-radius backdrops; consider one shared capture for many chips
  (Flutter `BackdropGroup` shape) instead of one 4-pass sequence per chip.
* Premultiply before averaging; composite with the existing rounded-rect SDF.
* Gate on `surface_caps.usages.contains(COPY_SRC)` if using a copy path;
  fall back to the tint when absent (GLES/WebGL).
* Desktop default on, Android default off, mirroring
  `useFrostedTags = !_isMobilePlatform`. Expose the setting and keep the
  current solid chips as the guaranteed path.

### 7.3 What to avoid

* **Do not ship per-chip `BackdropFilter` on mobile.** Flutter itself
  defaults it off on mobile, and the measured cost is ~0.3–1 ms per chip
  before pass overhead. 60–72 chips cannot fit an 8.33 ms frame.
* **Do not route the whole frame through an offscreen texture for a few
  small chips.** That is the sonorahq/Flutter-ungrouped shape and costs
  1.5–2.7 ms of pure traffic on this phone, before blur.
* **Do not use the vendored `gpui-mobile` “glass” widgets as evidence of
  blur support.** They are translucent fills; calling them frosted is
  misleading in a design doc.
* **Do not add `backdrop-blur-wgpu` / `dual-kawase-blur` as dependencies
  today.** wgpu 27/29 vs our 30.0.1; both need host-owned offscreen sources;
  `dual-kawase-blur` has no rounded-rect mask.
* **Do not treat Zed’s closed effect-layer stack as available upstream.**
  It was never merged; any use is a fork/port, with the maintenance cost
  that implies.
* **Do not use pure dual Kawase for wide radii.** Sonorahq replaced it
  because it goes square/diamond; use a Gaussian at the deepest pyramid
  level.

### 7.4 Prior art to cite in the design doc

1. Zed effect-layer stack — closed, unmerged:
   [#63773](https://github.com/zed-industries/zed/pull/63773),
   [#63777](https://github.com/zed-industries/zed/pull/63777),
   [#63778](https://github.com/zed-industries/zed/pull/63778),
   [#63779](https://github.com/zed-industries/zed/pull/63779),
   [#63780](https://github.com/zed-industries/zed/pull/63780).
   Use it to justify “no upstream primitive; this is a fork feature”.
2. `gpui-ce 0.3.0` — our own prior implementation, Apache-2.0:
   `gpui_ce_render/src/blur.rs`, `gpui_ce_wgpu/src/wgpu_renderer/filters.rs`.
3. `sonorahq/gpui` — independent production fork, Apache-2.0:
   <https://github.com/sonorahq/gpui>. Cite the Gaussian pyramid and
   radius-batched, region-clipped design.
4. Flutter/Impeller — `BackdropFilterLayer` →
   `applyBackdropFilter` → `Canvas::SaveLayer`/`FlipBackdrop` →
   `GaussianBlurFilterContents` (3-pass, downsample scale, 50-tap cap).
   Cite `engine/src/flutter/flow/layers/backdrop_filter_layer.cc`,
   `engine/src/flutter/impeller/display_list/canvas.cc`,
   `engine/src/flutter/impeller/entity/contents/filters/gaussian_blur_filter_contents.*`.
5. Flutter cost evidence — [#191207](https://github.com/flutter/flutter/issues/191207)
   (open; grouped vs ungrouped vs bounded numbers), plus the historical
   Android/Impeller reports above. Cite Flutter’s own
   `useFrostedTags = !_isMobilePlatform` default as product evidence.
6. Marius Bjørge, “Dual Kawase blur”, SIGGRAPH 2015 — the baseline
   bandwidth-efficient algorithm that both crates implement; cite it as the
   starting point, then explain why we prefer a Gaussian at the deepest
   pyramid level for wide radii.
7. `backdrop-blur-wgpu` / `dual-kawase-blur` — MIT/Apache-2.0 reference
   implementations with concrete thresholds (`KAWASE_THRESHOLD_PX = 16`,
   max 6 levels, 5-tap down / 8-tap up, ~0.15–0.25 ms desktop for 24 px).

### 7.5 Recommended decision for this branch

* Keep the current non-blur chips as the default on Android.
* Add the **pre-blurred thumbnail surrogate** as the opt-in “frosted tags”
  visual on desktop and, if it measures well, mobile. This satisfies the
  Flutter parity goal without a renderer fork.
* Do **not** start the `gpui-fast-wgpu` backdrop-filter port for chips.
  Reserve it for large surfaces only, and only after the pre-blurred path is
  measured; if it is pursued, start from `gpui-ce`’s code, not from a new
  design.

---

## 8. Source index

Local:

* `docs/14-ANDROID-FPS-RESEARCH.md` — 4× MSAA path, present-bound analysis.
* `docs/15-ANDROID-FPS-ROUND2.md` — 1220×2712 vs 610×1356 present A/B.
* `docs/17-IMPELLER-SKIA-VULKAN.md` — Impeller vs gpui-ce pass model.
* `docs/18-ANDROID-PERF-FINDINGS.md` — GPU/present/shaded numbers.
* `docs/23-REBUILD-NOTES.md` — current stack and known limits.
* `docs/research/frosted-gpui-renderer.md` — patch hooks in this tree.
* `crates/leaf-widgets/src/waterfall/overlay.rs` — current chip fallback.
* `vendor/gpui-mobile/src/components/glass/*` — fake glass widgets.
* `~/.cargo/registry/src/index.crates.io-*/gpui-ce-0.3.0/src/{style.rs,styled.rs,scene.rs,scene/plan.rs,window.rs}`.
* `~/.cargo/registry/src/index.crates.io-*/gpui_ce_render-0.3.0/src/blur.rs`.
* `~/.cargo/registry/src/index.crates.io-*/gpui_ce_wgpu-0.3.0/src/wgpu_renderer/{filters.rs,frame.rs,resources.rs}`.

Web:

* <https://github.com/sonorahq/gpui>
* <https://github.com/zed-industries/zed/pull/63773>
* <https://github.com/zed-industries/zed/pull/54512>
* <https://github.com/zed-industries/zed/pull/59026>
* <https://github.com/zed-industries/zed/pull/41842>
* <https://github.com/zed-industries/zed/pull/53746>
* <https://github.com/zed-industries/zed/pull/65361>
* <https://github.com/flutter/flutter/issues/191207>
* <https://github.com/flutter/flutter/issues/149989>
* <https://github.com/flutter/flutter/issues/126353>
* <https://github.com/flutter/flutter/issues/109858>
* <https://github.com/flutter/flutter/issues/161297>
* <https://api.flutter.dev/flutter/widgets/BackdropFilter-class.html>
* <https://github.com/abdu-benayad/backdrop-blur> (README via crates.io; GitHub returns 404 as of this date)
* <https://github.com/skirazavr/dual-kawase-blur>
* <https://github.com/atbentley/bevy_blur_regions>
* <https://github.com/luciascarlet/gpui-glass-demo>
