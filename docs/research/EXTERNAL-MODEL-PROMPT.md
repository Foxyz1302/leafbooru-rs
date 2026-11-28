# Prompt for an external (online-only) research model

Copy everything below the line into the model. If the model can browse URLs,
attach the context pack described at the end; otherwise paste the pack after the
prompt. Treat our local research as hypotheses to verify or falsify, not facts.

---

## Role

You are a senior graphics/rendering engineer and GPU performance researcher.
You have no access to the target machine. Research independently, cite primary
sources (public repos, docs.rs/crates.io sources, Khronos/Apple/Microsoft docs,
Flutter/Impeller source, papers), and say when something is unverified.

## Task

Determine the **right architecture** to render Apple-Liquid-Glass-style
materials (blurred backdrop + edge lensing/refraction + subtle chromatic
dispersion + specular rim + adaptive tint) inside a Rust GPUI application on
**Windows, Linux and Android**, such that it scales to many small elements at
120 Hz on a phone. Then give a concrete, code-level implementation plan.

The hard performance constraint: Flutter's `BackdropFilter` per chip takes this
app from 120 fps to 1–5 fps on Android with ~60–100 chips. A design that is
merely "a shader sampling the framebuffer" is not sufficient — explain where the
backdrop texture comes from, when it is refreshed, and what the per-frame GPU
cost and render-pass/tiler behaviour are. Enumerate architectures, including
ones not listed here, and challenge the assumptions below.

## Stack (given; verify public details)

- Rust workspace: `core` (data/cache), `crates/leaf-widgets` (waterfall grid,
  pager, zoom, chips painted via GPUI `canvas`), `crates/leaf-media` (mpv
  software frames → GPUI `DynamicTexture`, BGRA8), `app` (retained GPUI views),
  `android` (JNI host + SurfaceView).
- UI facade: **gpui-kit 0.11.0** with the `gpui-fast` feature →
  **gpui-fast 0.1.19** (library name `gpui`), **gpui-component 0.11.0**,
  **gpui-base 0.11.0**.
- Renderer: **gpui-fast-wgpu 0.1.19** on **wgpu 30.0.1** (Vulkan on Linux and
  Android, DX12 on Windows; GLES fallback on Android). One scene, one main
  render pass; opaque quads depth-tested first, then batched sprites; rounded
  clips are shader masks; `DynamicTexture` exists for video.
- Desktop windowing: gpui-fast-platform / gpui-fast-linux (X11/Wayland) and
  Windows.
- Android: vendored `gpui-mobile` supplies the mobile `Platform` implementation
  on top of gpui-fast-wgpu; plain Activity + SurfaceView; 120 Hz requested.
- Target phone: Xiaomi 2312DRA50G, **Adreno 710**, Android 16, **120 Hz**,
  1220×2712 logical surface; desktop is a normal 60–144 Hz compositor.
- The application is a booru media browser: a scrolling waterfall/justified grid
  of **60–100 visible image tiles**, each with 3–5 small tag/info chips
  (~90×22 px) over the thumbnail, a detail pager of full images, and mpv video
  with a floating transport bar. Dark theme.

## Facts we believe (verify or falsify each)

1. gpui-fast's scene has primitives for quads, paths, shadows, atlas sprites
   (including DynamicTexture and scroll-layer tiles) and no backdrop/filter
   primitive. The swapchain is created as RENDER_ATTACHMENT only in the current
   renderer, so sampling it mid-frame likely requires `COPY_SRC` or an offscreen
   colour target.
2. Per-chip `BackdropFilter` is O(N) offscreen captures/render-target switches;
   on a tile-based Android GPU the pass break/tile flush dominates the blur
   arithmetic. Flutter's own benchmark and its default (frosted chips on desktop,
   off mobile) support this; confirm with Impeller source and flutter#191207.
3. The retired `gpui-ce 0.3.0` contained a real backdrop-filter implementation
   (scene primitive, half-res downsample, separable Gaussian, rounded composite,
   Apache-2.0). Verify what it did and whether porting it to gpui-fast-wgpu is
   the right move, or whether it has the same tiler problem.
4. `sonorahq/gpui` implements backdrop blur with a Gaussian pyramid and mirrors
   a full frame for any backdrop; verify its costs/batching.
5. For a chip sitting on a thumbnail, a **content-owned** backdrop is possible:
   blur the image texture once (small mip/downsample) and sample it in a glass
   shader using the tile's UVs. This needs no framebuffer capture, no pass break,
   and stays correct while scrolling because backdrop and chip move together.
   Verify this reasoning and its limits (video, contain-fit tiles, colour/
   premultiplication, filters like zoom).
6. For glass over arbitrary UI/video (bars, sheets), an invalidation-driven
   shared capture cache (keyed by scene version/dirty regions) could make idle
   cost zero and cost one capture + one pass break only on dirty frames.
   Evaluate this against GPUI's retained scene / window invalidation model.
7. Native compositor materials (DWM/Mica, Linux compositor blur, Android
   `RenderEffect`) only blur behind the whole window, not per-chip; verify.

## Questions to answer

1. **Architecture enumeration.** List every viable way to obtain the glass
   backdrop in this stack and app: content-owned blur pyramids/mips; shared
   per-frame capture; dirty-region capture cache; reuse of GPUI scroll-layer tile
   textures; offscreen whole-scene composition with a glass pass; compute-shader
   glass over a downsampled scene; multi-layer/subpass/framebuffer-fetch
   approaches on Vulkan; native overlay views; pre-baked assets for static
   content; LOD/hybrid. Add anything we missed (temporal reuse, checkerboard
   updates, per-tile layer textures, render graph transients, etc.). State where
   each is possible in GPUI without forking, with a small fork, or not at all.
2. **Cost model.** For each option give per-frame cost as a function of chip
   count, chip pixels, screen pixels, captures, bytes moved, render passes and
   render-target switches/pass breaks. Explain Adreno tiler behaviour and which
   costs are bandwidth vs fill vs resolve/flush. State assumptions.
3. **Refresh/invalidation.** Formalize "only update when something under it
   changes": how to detect dirtiness in GPUI/retained rendering, what a cache key
   looks like, how scrolling and video behave, and when content-owned data makes
   invalidation unnecessary. Include correctness (one-frame lag, tearing,
   motion) and fallbacks.
4. **Shader vs source.** Show what the glass fragment shader actually needs
   (SDF normal, refracted UV, dispersion taps, rim, tint, premultiplied alpha,
   rounded clip) and how many texture samples per chip pixel; compare to the
   cost of obtaining the backdrop. Cite open WGSL/AGSL/MSL implementations with
   licenses (e.g. liquid-glass-studio, AndroidLiquidGlass, egui-glass,
   liquid_glass_widgets, haze, gpui-liquid-glass).
5. **Apple reference.** What parts of Apple's Liquid Glass matter at 90×22 px and
   in a scrolling content layer? What is the minimum fidelity for "Apple-like"
   without copying assets/trade dress? Include the HIG guidance on glass in the
   content layer.
6. **Platform differences.** Vulkan (Linux/Android), DX12 (Windows), GLES
   fallback: surface usage/copy capabilities, subpass/input attachments,
   framebuffer fetch, resolve/store actions, and how to keep one code path.
   Note where Android differs fundamentally from desktop.
7. **gpui-fast integration.** Read the public sources of gpui-fast 0.1.19 and
   gpui-fast-wgpu 0.1.19 (crates.io/docs.rs, and longbridge/gpui-kit or
   longbridge/gpui-fast if public). Identify exact integration points for the
   recommended approach, with a minimal diff shape (scene primitive, renderer
   pass/cut, bind groups, shader, public Window API) and the smallest possible
   fork. Say if a non-fork solution exists.
8. **Recommendation.** A decision matrix across fidelity, cost, complexity,
   risk, and platform coverage; a phased plan with effort; what to measure
   first; and the experiments that would falsify your recommendation. Assume
   the team can fork the renderer if justified, and that Android 120 Hz is a
   hard gate.

## Output format

- Architecture options with the cost model and a clear verdict per option.
- A recommended design: where the backdrop comes from, refresh policy, shader
  math, pass structure, and fallbacks per OS/GPU.
- Code-level integration plan for gpui-fast/gpui-fast-wgpu with file-level
  pointers and estimated LOC.
- Measurement plan with concrete counters and pass/fail thresholds.
- Risks, unknowns, licensing notes, and citations.

---

## Context pack to attach or link (do not include secrets)

If the model can browse, publish only this material as a public gist/repo and
give it the URL; otherwise paste it after the prompt:

- `Cargo.toml` / `app/Cargo.toml` / `crates/leaf-widgets/Cargo.toml`
  (versions tell it the exact stack).
- `crates/leaf-widgets/src/waterfall.rs` and `waterfall/overlay.rs` (how chips
  are painted today, how images are decoded/stored).
- `app/src/detail_view/chrome.rs` and `detail_view/video/chrome_ui.rs` (floating
  chrome placement).
- `docs/23-REBUILD-NOTES.md` (measured perf history) and
  `docs/research/*.md` (our hypotheses — labelled as such).
- A short architecture diagram/description of the app; screenshots only if they
  contain no third-party media.
- Public links: docs.rs/crates.io pages for gpui-fast 0.1.19 and
  gpui-fast-wgpu 0.1.19; longbridge/gpui-kit; zed-industries/zed GPUI;
  sonorahq/gpui; the open glass implementations.

Do **not** publish: vendored `gpui-mobile` (metadata says AGPL), `vendor/mpv-engine`
unless its license is verified, binaries/`.so`, `target/`, config files,
credentials, or any booru media/screenshots. Keep our code's MIT/Apache notices.
