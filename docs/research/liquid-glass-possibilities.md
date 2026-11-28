# Liquid Glass: what it is, what we can reuse, and what to build

Research notes, 2026-11-28. Scope: leafbooru-rs / GPUI on macOS, iOS, Android, Linux.
No Apple platform was available on this machine, so the iOS/macOS integration notes
are design-level, not tested here.

## TL;DR

- Liquid Glass is a system-composited, multi-layer material, not a single blur filter.
  Apple exposes it only through native views (`UIVisualEffectView` + `UIGlassEffect`,
  `NSGlassEffectView`, SwiftUI `.glassEffect`). There is no public CALayer/Metal hook.
- A custom Metal/wgpu view cannot "ask for" the system material. It can host or sit
  next to a native glass view. On macOS 26 this is proven: `NSGlassEffectView.contentView`
  can host GPUI's Metal view. On iOS the analogous composition is unproven and
  constrained by z-order/transparency.
- Our current renderer cannot do per-element backdrop blur: `gpui-fast` 0.1.19 has
  shadow `blur_radius` and focus blur only; `gpui-fast-wgpu` 0.1.19 has no
  backdrop-filter/offscreen path. `crates/leaf-widgets/src/waterfall/overlay.rs`
  documents that the Flutter `BackdropFilter` / `useFrostedTags` path is intentionally
  absent and paints solid alpha-blended chips instead.
- However, the vendored `gpui-ce` 0.3.0 (Apache-2.0) already implements
  `Styled::backdrop_filter` plus a scene plan, backdrop snapshot, 2x downsample,
  separable Gaussian (3 sigma cutoff, max 32 taps/side) and rounded-rect composite
  in `gpui_ce_wgpu`. That is the best code reference for a GPUI port.
- Recommendation: do **not** put glass on every tag chip over the grid. Apple's HIG
  explicitly says not to use Liquid Glass in the content layer and to use it sparingly.
  Use it for floating chrome (bottom bar, video transport, selected controls), with:
  (a) native material on Apple where available, (b) one shared GPU backdrop-blur pass
  for Linux/Android/desktop, (c) optional SDF refraction/rim shader for a few accents.

## 1. What Liquid Glass actually is

Primary sources:

- HIG Materials: https://developer.apple.com/design/human-interface-guidelines/materials
- WWDC25 "Meet Liquid Glass": https://developer.apple.com/videos/play/wwdc2025/219/
- WWDC25 "Build a UIKit app with the new design": https://developer.apple.com/videos/play/wwdc2025/284/
- Adopting Liquid Glass: https://developer.apple.com/documentation/technologyoverviews/adopting-liquid-glass
- Applying Liquid Glass to custom views: https://developer.apple.com/documentation/SwiftUI/Applying-Liquid-Glass-to-custom-views

Apple's own framing:

- "A new digital meta-material that dynamically bends and shapes light"; it behaves
  "more like a lightweight liquid". It is composed of layers that continuously adapt
  to what is behind them (shadow, tint, dynamic range).
- Main optical effect is **lensing**: materials "dynamically bend, shape, and
  concentrate light in real time". Larger glass elements have more pronounced
  lensing/refraction. Elements materialize/dematerialize by modulating light bending,
  not just opacity.
- **Translucency + blur**: background content shines through; regular glass blurs and
  adjusts luminosity to keep text legible. Clear glass is highly translucent for media.
- **Highlights**: a highlights layer responds to geometry and motion; light travels
  around the silhouette on interaction/device motion.
- **Shadows**: opacity adapts to background (stronger over text, weaker over light
  solids); larger glass reads as thicker with deeper shadows.
- **Adaptive light/dark**: small elements (nav/tab bars) can flip light/dark based on
  background; larger elements adapt but do not flip. Each layer adapts independently.
- **Concentric geometry**: controls nest into window/device corners with concentric
  radii; hardware curvature informs control curvature.
- **Morphing**: controls shape-shift and merge; SwiftUI containers/IDs and UIKit
  `UIGlassContainerEffect` make separate glass shapes blend like droplets.
- **Scroll edge effects**: content dissolves/dims under bars; hard style for dense UIs.

HIG rules that matter for a booru grid:

- "**Don't use Liquid Glass in the content layer.**" Use standard materials for content
  backgrounds. The exception is a control with a transient interactive element (slider,
  toggle) that takes on glass while active.
- "**Use Liquid Glass effects sparingly.**" Limit to the most important functional
  elements. Overuse distracts from content.
- Two variants: **regular** (blur + luminosity adjustment, most system components) and
  **clear** (highly translucent, for media; add ~35% dark dimming over bright content).
  Never mix them arbitrarily; never glass-on-glass.
- Accessibility settings (Reduce Transparency, Increase Contrast, Reduce Motion) alter
  the material automatically when using system APIs.

## 2. Native APIs and availability

| API | Platform / minimum | What it gives us |
|---|---|---|
| SwiftUI `.glassEffect(_:in:)` | iOS/iPadOS/macOS/Mac Catalyst/tvOS/visionOS/watchOS 26 | `Glass.regular`/`.clear`/`.identity`, tint, `.interactive()`, any `Shape` |
| `GlassEffectContainer(spacing:)`, `.glassEffectContainer(spacing:)` | same | Groups glass so shapes blend and render efficiently; required for good perf with multiple effects |
| `.glassEffectID(_:in:)`, `.glassEffectTransition(_:)` | same | Morph/materialize between views in a namespace |
| `UIGlassEffect` in `UIVisualEffectView` | iOS/iPadOS/Mac Catalyst/tvOS/visionOS 26 | `tintColor`, `isInteractive`; content goes in `effectView.contentView` |
| `UIGlassContainerEffect` | iOS 26 | Multiple glass views merge/space like one fluid layer; `spacing` |
| `cornerConfiguration = .fixed(_)` / `.containerRelative()` | iOS 26 | Concentric corner radius that adapts to an enclosing glass container |
| `NSGlassEffectView` | macOS 26 (Tahoe) | `contentView`, `cornerRadius`, `tintColor`; AppKit host for glass |
| Standard bars/sheets/buttons | SDK 26 build | Automatic adoption: `UIToolbar`, `UINavigationBar`, `UITabBar`, `UIButton`, sheets, menus, etc. |

Adoption details:

- Building/relinking with the **Xcode 26 / platform 26 SDK** opts the app in; the
  deployment target may remain older. Standard controls adopt automatically.
- Opt-out key: `UIDesignRequiresCompatibility` (Boolean, Info.plist). The AppKit
  analogue is `NSDesignRequiresCompatibility`.
- Guard newer APIs with `#available`; fall back to `UIBlurEffect` /
  `NSVisualEffectView` / SwiftUI `.regularMaterial` on older OS.
- `UIGlassEffect` is not a CALayer filter. The public path is a `UIVisualEffectView`
  whose `effect` is a `UIGlassEffect`; removing it is done by animating `effect = nil`,
  not alpha. `UIGlassContainerEffect.spacing` controls merging.

Can a custom Metal/wgpu view get the system material?

- **No direct API.** Apple's adoption guide says custom-drawn Metal/`CAMetalLayer`
  content is your own pixels; place standard controls/glass views above it, or render
  your own glass. There is no `UIGlassEffect` for arbitrary layers.
- **macOS 26: yes, by hosting.** `1234igor/gpui-liquid-glass` (MIT) installs GPUI's
  existing Metal view as `NSGlassEffectView.contentView`. There is no framebuffer copy,
  CPU readback, or second GPUI pass; the system compositor handles desktop changes.
  This is the strongest proof for our macOS path.
- **iOS 26: plausible but unproven here.** The analogous composition would be a
  `UIVisualEffectView` (`UIGlassEffect`) behind a transparent GPUI `UIView`/`CAMetalLayer`,
  or hosting the GPUI view in the effect view's `contentView`. Caveats: visual-effect
  views sample their backdrop, Metal layers are layer-hosting, and GPUI content drawn
  above the glass must be transparent where the glass should show. Per-chip native
  glass views would also need to track GPUI layout every frame.
- **Practical split:** native glass for full-window chrome / a toolbar / a tab bar;
  custom shader glass for content-adjacent chips. Mixing both in one surface is where
  z-order and compositing bugs live.

Toolchain reality on this machine (Linux):

- No macOS/Xcode, no `/Applications`, no Apple Rust targets. Installed targets are
  `aarch64-linux-android`, `x86_64-linux-android`, `x86_64-unknown-linux-gnu`.
  The repo's iOS path is untested here. Android NDK env vars are unset in this shell.
- Therefore we cannot compile or validate `UIGlassEffect`, `NSGlassEffectView`, or
  SwiftUI availability here. Treat all Apple-specific work as a separate spike on a Mac.

## 3. Open-source reimplementations worth porting

Licenses checked from each repo's `LICENSE` on 2026-11-28.

| Repo | License | Technique | Portable parts / caveats |
|---|---|---|---|
| https://github.com/1234igor/gpui-liquid-glass | MIT (vendored GPUI Apache-2.0) | GPUI fork; macOS Metal. Samples current drawable to a private texture; 2-pass 17-tap separable Gaussian; SDF rounded-rect normal; lens displacement; rim/tint; `NSGlassEffectView` full-window path | **Best GPUI reference.** MSL shader math + scene-primitive integration + coalescing identical surfaces. macOS-only; fork is GPUI 0.2.2, not gpui-fast 0.1.19. Perf: M4 Pro 120 Hz, component glass median 8.340 ms vs 8.343 ms no-glass; 24 surfaces over moving tiles 16.663 vs 16.707 ms. Callback intervals, not GPU times. |
| https://github.com/Kyant0/AndroidLiquidGlass | Apache-2.0 | Compose Multiplatform; AGSL `RuntimeShader` + `RenderEffect`; SDF rounded rect; `circleMap` edge refraction; optional 7-tap chromatic dispersion; gradient-based highlight | AGSL shader bodies translate directly to WGSL. `RenderEffect`/AGSL wrappers are Android-only (API 31 blur, API 33 shader). Android-first; iOS/skiko path is fallback. |
| https://github.com/iyinchao/liquid-glass-studio | MIT | WebGL2 + WebGPU; multipass Gaussian blur; SDF shapes with smooth-min merge; refraction, dispersion, glare, dark edge, contours; live editable | **Best full WGSL reference.** `src/shaders-wgsl/fragment-main.wgsl`, `fragment-bg*.wgsl`, `lib/sdf.wgsl`. Includes merge/morph and continuous (squircle) corners. Web pipeline is not portable, shader math is. |
| https://github.com/heonny/egui-glass | MIT | Rust + wgpu custom pipeline; static or `LiveBackdrop` offscreen render; SDF bevel/refraction, Gaussian frost, tint, thin bevel highlight | Closest **architecture** to GPUI: render page to a texture, glass samples it. Full/Balanced/Performance resolutions. egui-specific API; no Android/iOS. |
| https://github.com/ziuus/liquid-glass | MIT | Rust + wgpu/WGSL; Snell refraction through plano-convex heightfield; Cauchy RGB dispersion; Schlick Fresnel; directional specular; bounded quads; contact shadow | `glass-core/src/renderer/glass.wgsl` is nearly drop-in math. Samples a wallpaper texture, not a live scene; Linux/Wayland focus. |
| https://github.com/sdegenaar/liquid_glass_widgets | MIT | Flutter/Impeller; precomputed geometry texture (normal.xy, height, alpha); paraxial/spherical lens; chromatic split; luminance-weighted frost; rim shade/light; multi-pass | Strong reference for geometry-texture pipeline and quality tiers (`premium` vs `standard`). Flutter-specific capture; shader GLSL can be translated. |
| https://github.com/LerSent001/orb | MIT (plus `TOOLCRAFT_LICENSE.md`, MIT) | WebGPU WGSL + MSL + SKSL; SDF shell refraction, spectral separation, two edge lights; fluid/orb presets | WGSL/MSL/SKSL all in one repo, useful for cross-backend parity. It is an orb/fluid generator, not a panel material; heavy. Check extra notice. |
| https://github.com/shuding/liquid-glass | MIT | SVG `feDisplacementMap`; CPU-generated displacement map from rounded-rect SDF; `backdrop-filter` for blur/tint | Simple, copy-paste, but DOM only; CPU map generation; no real lens/light adaptation; blur is tiny (0.25 px). Good conceptual reference, not a renderer. |
| https://github.com/rdev/liquid-glass-react | MIT | React; SVG displacement + `backdrop-filter`; chromatic aberration, saturation, elasticity/mouse response | 6.8k stars but Safari/Firefox only partially support displacement. DOM-only; no platform material; no morph containers. |
| https://github.com/Jacquesqwq/LiquidGlassShader | MIT | GLSL fragment shader; SDF + refraction | Small, readable; verifies the basic math. |
| https://github.com/OverShifted/LiquidGlass | MIT | OpenGL GLSL shader | Basic refraction/blur; portable GLSL. |
| https://github.com/chrisbanes/haze | Apache-2.0 | Compose Multiplatform; source capture + blur/glass renderers; AGSL on Android; Android 17 native backdrop (experimental) | Not a shader donor, but the best **cross-platform capture/performance** reference. |
| Flutter Kyant ports: `xiaomanjun233/liquid-glass-flutter`, `losewayy/flutter_liquid_glasses` | Apache-2.0 | Flutter/Impeller; SDF refraction, dispersion, highlights, flexible controls | Useful Flutter-side comparison; same caveat as Kyant. |

Avoid or verify before copying:

- `martin65536/liquid-glass-webgl` is **AGPL-3.0** (not MIT/Apache).
- `ybouane/liquidglass` and `BarredEwe/LiquidGlass` have **no license** (all rights reserved).
- `Mortd3kay/liquid-glass-android` is Apache-2.0 despite GitHub's `NOASSERTION` label.
- `Kyant0/GlassExplorer` explores iOS 26 **private** glass APIs; do not use private APIs.

Portable math (the part we actually need in WGSL):

1. Rounded-rect SDF + analytic/forward-difference gradient = surface normal.
2. Edge mask `edge = saturate(1 - (-sdf)/bevel)`; lens displacement
   `uv -= normal * amount * smoothstep(0,1,edge)` (sign depends on convention).
3. Sepia-free blur: 2x downsample, separable Gaussian, radius→sigma ~0.5,
   3-sigma cutoff; 17-33 taps total for quality.
4. Chromatic dispersion: sample R/G/B at slightly different displacement offsets
   (or 7 spectral taps); keep to 1-2 px unless the element is large.
5. Specular rim: `pow(edge, 5..6) * (0.5 + 0.5*dot(normal, light_dir))`; opposite
   dark rim; interaction energy adds a small glow.
6. Tint/luminosity: sample average luminance (mip) under the element; use fitted
   color matrices or a luminance-preserving tint; regular glass adjusts luma,
   clear glass stays neutral.
7. Shape merge/morph: smooth-min union of SDFs + spring-animated bounds/radius;
   materialize by animating blur/alpha/scale, not just opacity.

## 4. Cross-platform glass equivalents

### Android 12+ / Compose

- `RenderEffect.createBlurEffect(radiusX, radiusY, TileMode)` is **API 31 (Android 12)**;
  apply via `View.setRenderEffect` or `RenderNode.setRenderEffect`. It blurs the
  view's **own content**, not the backdrop. To blur what is behind, capture the
  backdrop into a `RenderNode`/graphics layer first.
- `RenderEffect.createRuntimeShaderEffect(RuntimeShader, uniformName)` is **API 33
  (Android 13)**; AGSL is the shader language. `createChainEffect` composes blur +
  color filter + shader.
- Kyant's Backdrop uses exactly this: `LayerBackdrop` capture + AGSL lens shader +
  `RenderEffect` chain. Haze does source capture with `hazeSource` and replays it into
  an offscreen layer for effects; on Android 17 (full SDK 37.2) it can optionally use a
  native window backdrop, but that is experimental and flag-gated.
- Performance evidence (Haze docs, Pixel devices):
  - 9 Glass surfaces on Pixel 6: `Balanced` used ~21% less CPU frame time at P90 than
    `Quality`.
  - Pixel 8a, 60 Hz, changing background: P90 frame-deadline headroom ~8.2 ms
    (`Balanced`), ~9.1 ms (`Performance`), ~7.2 ms (`Quality`).
  - Each active full-screen shared source added ~25-33 MiB peak GPU memory.
  These are 60 Hz numbers; a 120 Hz phone has 8.33 ms total, so budget carefully.

### Flutter

- `BackdropFilter` applies an `ImageFilter` (usually `ImageFilter.blur(sigmaX, sigmaY)`)
  to already-painted content, clipped by its ancestor. Flutter's own docs call it
  "relatively expensive, especially if the filter is non-local, such as a blur".
- Multiple filters can share one backdrop capture and one blur pass via `BackdropKey` /
  `BackdropGroup` / `BackdropFilter.grouped`; identical filter configs collapse.
  `ImageFiltered` is much cheaper when only the widget's own content needs blur.
- The Flutter reference's `useFrostedTags` (BackdropFilter, sigma 8) is **not in this
  repo**. `crates/leaf-widgets/src/waterfall/overlay.rs` explicitly omits it because
  GPUI has no per-element backdrop blur, and paints the non-blurred composition that
  Flutter itself paints when `useFrostedTags` is off. So we are already at the
  "frosted off" baseline; adding glass is new renderer work, not a flag flip.
- Cost intuition: sigma 8 over a small chip (tens of px) is cheap; one filter per chip
  over a scrolling grid multiplies capture/blur passes. Group chips under one backdrop
  key / one shared snapshot. Full-screen sigma 8 at 120 Hz on a midrange phone is the
  risky case.

## 5. Tiered design we could offer

### (a) OS-native material where available

- **macOS 26+**: `NSGlassEffectView` for full-window background / chrome. Proven pattern:
  host GPUI's Metal view as `contentView`; no copy, system compositor. Component chips
  would be native `NSGlassEffectView` siblings, positioned over GPUI content.
- **iOS 26+**: `UIVisualEffectView(effect: UIGlassEffect())`; group multiple with
  `UIGlassContainerEffect`. Standard bars/tab bars adopt automatically if we ever use
  native controls.
- Fallback: `UIBlurEffect` / `NSVisualEffectView` / SwiftUI `.regularMaterial`.
- Fidelity: exact system material; adapts to accessibility, appearance, motion.
- Effort: M for macOS full-window (one integration + z-order); L for per-chip native
  overlays (layout sync, transparency, touch). iOS blocked until a Mac/device is available.
- Risk: medium on macOS (compositing/transparency), high on iOS (unproven with Metal).
- 120 Hz: system-composited; likely fine for one/few surfaces. Many small native glass
  views over scrolling content is exactly what Apple says to group in a container.
- Scrolling grid: yes for a full-window/bar overlay; per-chip tracking is the hard part.

### (b) GPU backdrop blur + tint (renderer primitive)

- **Our baseline for Linux/Android/desktop.** One full-frame (or union-of-bounds)
  backdrop snapshot per frame after the grid; 2x downsample; separable Gaussian;
  rounded-rect composite with tint, saturation, border/rim; optional inner shadow.
- Reference implementation: `gpui-ce` 0.3.0 `gpui_ce_wgpu/src/wgpu_renderer/filters.rs`
  + `gpui_ce_render/src/blur.rs` (downsample 2, radius→sigma 0.5, 3σ cutoff, max 32
  taps/side, scissor to blurred bounds). Port to `gpui-fast-wgpu` (Android/Linux) and
  to GPUI's macOS Metal renderer. `gpui-liquid-glass` has the Metal glass pass and
  `NSGlassEffectView` integration, but its fork is older than gpui-fast.
- Important: this is a **renderer project**, not a widget property. `gpui-fast` 0.1.19
  has no `backdrop_filter`; `gpui-fast-wgpu` has no offscreen/filter path. GPUI-CE's
  scene plan + snapshot + blur passes are the blueprint.
- Fidelity: medium (regular-material feel; no true lensing or adaptive highlights).
- Effort: M-L (one offscreen target, blur pipelines, scene ordering, clipping, cache).
- Risk: medium (correct backdrop ordering, transparency, color space, backend parity).
- 120 Hz: small chips / a single bar are fine if one snapshot is shared; full-screen
  blur at high radius is the expensive case. Use quality tiers and cap radius.
- Scrolling grid: yes, because the snapshot is taken from the current frame; this is
  the key difference from static-wallpaper implementations (`egui-glass` static mode,
  `ziuus` wallpaper mode).

### (c) "Liquid" extras: refraction, rim, dispersion, morph

- Add a per-element shader pass on top of (b): SDF normal, bevel lens displacement,
  chromatic split, specular rim, dark rim, interaction glow, smooth-min merge for
  morphing groups. Donor code: `iyinchao` WGSL, `Kyant0` AGSL, `gpui-liquid-glass`
  MSL, `ziuus` WGSL.
- Fidelity: high for a known shape/background, but still an approximation. Apple's
  material is scene-adaptive and size-adaptive; a shader cannot match its multi-layer
  light model exactly.
- Effort: L (custom material primitive/pipeline per backend + tuning).
- Risk: medium-high (shader divergence Metal/wgpu, color management, noisy refraction
  over a busy image grid, accessibility).
- 120 Hz: bounded by glass area; 17-33 taps over a few small chips is fine; full-screen
  lensing at 120 Hz on midrange is not.
- Scrolling grid: yes technically, but refraction over high-frequency thumbnails looks
  busy and hurts text legibility. Use blur + tiny refraction for text; reserve stronger
  lensing for media/play controls.

Summary table:

| Tier | Fidelity | Effort | Risk | 120 Hz phone | Scrolling grid |
|---|---|---|---|---|---|
| (a) native | exact | M (macOS), L (iOS/chips) | medium/high | good if grouped | yes for overlay; per-chip hard |
| (b) blur+tint | medium | M-L | medium | good for small areas, risky full-screen | yes |
| (c) liquid shader | high-ish | L | med-high | small areas only | yes but visually noisy |

## 6. Licensing / patent caution

- Apple HIG text, images, and sample code are © Apple. Do not copy HIG artwork or
  assets into the app or repo; link to it instead.
- "Liquid Glass" is Apple's marketing term/trademark. Use a neutral name ("glass",
  "frosted glass") in product/UI/docs; do not imply Apple affiliation or ship an
  "iOS 26 clone" branding.
- No specific Apple patent was identified in this pass. Generic translucent blur/rim
  effects are unlikely to be actionable; a pixel-identical clone marketed as Apple's
  design raises design-patent/trade-dress risk. Clean-room from public descriptions
  and your own captures; do not extract Apple binaries, private APIs, or SDK assets.
- `UIGlassEffect`/`NSGlassEffectView` are Apple-platform APIs; Apple's SDK license does
  not let us ship them on Android/Linux. Those platforms need our own shader.
- OSS: MIT/Apache-2.0 require preserving copyright/license notices; Apache also has a
  patent grant and NOTICE obligations. AGPL (e.g. `martin65536`) is not compatible with
  a closed app unless we comply with AGPL. No-license repos are all-rights-reserved.
  Check `LerSent001/orb`'s extra `TOOLCRAFT_LICENSE.md` before reuse.

## 7. Recommendation and sequence

1. **Design first:** keep the image grid and tag chips in the content layer. Use glass
   only for floating chrome (bottom bar, video transport, filter/selection controls),
   matching Apple's "sparingly" and "not in the content layer" guidance. One glass bar
   or one container beats ten per-chip filters.
2. **Tier (b) first on Linux/Android:** add a single shared backdrop snapshot + blur +
   tint primitive to the GPUI renderer. Port the `gpui-ce` filter machinery into
   `gpui-fast-wgpu`; use `gpui-liquid-glass`/`iyinchao` for the composite shader. Spike
   with 1 vs 8 chips over a scrolling grid at 120 Hz before committing.
3. **Tier (a) on macOS when available:** integrate `NSGlassEffectView` for full-window
   chrome using the proven `contentView` pattern. Do not attempt a macOS per-chip native
   overlay until the full-window path is stable.
4. **Tier (c) only as an accent:** port SDF refraction/rim from `iyinchao` WGSL or
   `Kyant0` AGSL for a few controls, behind a `GlassQuality` enum. Keep a cheap
   blur-only path for large surfaces and low-end devices.
5. **iOS:** park until a Mac + iOS 26 device is available. The design is ready; the
   compositing experiment (transparent GPUI surface + `UIVisualEffectView`) is the
   first thing to test.
6. **Fallbacks:** respect reduced transparency/contrast; if glass is unavailable, use
   the current solid alpha chips (already implemented). Never make legibility depend
   on the shader.

Key files in this repo:

- `crates/leaf-widgets/src/waterfall/overlay.rs` — current solid chips; documents the
  missing backdrop blur.
- `crates/leaf-widgets/src/video_controls.rs` — "glass capsule" is a solid fill today.
- `vendor/gpui-ce` (0.3.0) — backdrop filter reference, but not the active renderer.
- `gpui-fast` 0.1.19 / `gpui-fast-wgpu` 0.1.19 — active desktop/Android stack; no
  backdrop filter yet.
