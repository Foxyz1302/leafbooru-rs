# 10 — GPUI ecosystem patterns

Research, 2026-11-27, against gpui-ce 0.3.0. Read-only survey of real GPUI projects and the retained-rendering internals, for leafbooru's spinner/grid/video problems.

## Projects surveyed

| Project | Pin | Relevance |
|---|---|---|
| zed-industries/zed, zed-industries/gpui | upstream | `uniform_list`/`list`, retained views, scene-level timed SVG animations, `Animation::with_steps` (not in gpui-ce 0.3). |
| gpui-ce/gpui-ce | 0.3.0 | Our framework: retained entity children, per-view Taffy islands, text measurement reuse, `uniform_list`/`list`, DMA-BUF surfaces. |
| longbridge/gpui-kit | 0.11 / gpui-pre 0.3.14 | `Spinner`, `Skeleton`, `Shimmer`, `ProgressCircle` — each uses plain `with_animation`, no fps cap. |
| longbridge/gpui-fast | 0.1.19 fork | Retained layout + cached scroll layers. README: spinner 5.91 ms/85% CPU → 0.73 ms/11% after retained layout. |
| 66HEX/frame | gpui-ce rev | FFmpeg GUI; stable `ImageId`/content-version patch (GPL app code, do not copy), `uniform_list`, keyed transitions. |
| dspo/manox-app | gpui-pre 0.3.9 | Shared 30 fps tick clock + cached child entities for spinners; issue #320/PR #321 document per-spinner timer blowups. |
| hummingbird-player | gpui-unofficial 1.28 | Apache-2.0 custom `UniformGrid` (visible rows only, `on_visible_range`). |
| sonorahq/sonora | own fork | Spinner + spring settle, `Skeleton`, `uniform_list`. |
| tobi/disktree | gpui-pre/gpui-kit | Requests animation frames only while a transition runs; zero idle frames. |
| cijiugechu/gpui-video-player | gpui 0.2/pre 0.3.9 | Custom video Element; requests frames only while playing/new frame; drains to latest. |
| samuelcolvin/spread | gpui 0.2.2 | Visible rows only, no giant spacer. |
| iFence/Lumia | gpui-kit 0.11 | Off-thread large-image decode, `img(RenderImage)`. |

## Verified facts that shaped our fixes

- **`with_max_fps` is per animation element.** Each capped animation owns a `1/fps` timer and notifies independently of vsync; two indicators produced ~2 renders per display frame (38 fps on 75 Hz). No surveyed project caps spinners this way. Use uncapped `repeat_synced()` + `request_animation_frame`, which coalesces to one render per display frame. Public issues confirm the same (manox #320, sheprd #897, vrc-photon #135, bandoyer/zed #2).
- **Retained entity children are real.** gpui-ce docs/concepts/retained-rendering.md: an `Entity`/`AnyView` child keeps its output between frames when bounds/content mask/text direction are unchanged; per-view Taffy islands keep layout nodes, and unchanged text keeps its measurement. A dirty child still dirties ancestors (Root re-renders), but the child's heavy subtree is replayed.
- **Text shaping is cached** (`TextKey`, `LineLayoutCache`), but `.truncate()` bypasses the cached-size fast path. Pre-truncate labels once and render plain `SharedString`s.
- **Animated `Img` needs an id, an active window and !reduce_motion, and it requests an animation frame on every layout pass.** Keep grid previews static; animate only detail.
- **gpui-ce matches retained layout nodes by position.** A filtered visible-tiles vector shifts indices while scrolling, so Taffy cannot inherit the previous nodes. gpui-fast solves this with element-path keys; gpui-ce 0.3 does not.
- **gpui-ce has a `profiler` feature** (`DebugFrameOverlayMode`, `frame_duration_snapshot`, `DrawPhases`) that the product HUD does not yet use.

## Recommendations (ranked)

1. **Build overlays only when attached.** Gate the whole overlay construction (tag scan, `format!`, chips), not just the final `.into_any_element()`. Our implementation now precomputes per-post overlay data and one info line.
2. **Get per-frame O(n) work out of render.** `update_thumbnails` runs on every render (aspects vec, `has_urls` map, two tile scans, LRU). Move it to scroll/visible-band changes, page arrivals and thumbnail completions.
3. **Extract the grid into `Entity<GridView>`** (biggest structural win). Keep the progress bar absolute so it does not shift/resize the cached grid. This stops spinner/video/HUD ticks from rebuilding the tile tree. Similarly, isolate the detail/video view and notify only it.
4. **Cache per-post overlay data** (done) and render plain `SharedString`s; avoid `.truncate()` and per-frame formatting. If needed, paint chips with `paint_quad` + cached `ShapedLine`s.
5. **Video:** keep DMA-BUF `SurfaceSource::Texture`; pace from display frames (request-animation-frame while playing, stop when paused/hidden); add dropped-frame counters. Do not copy Frame's GPL patch; `gpui-video-player` (MIT) is the pattern reference.
6. **Indicators:** keep uncapped display-frame animations; if a cap is ever needed use one shared clock, not per-spinner `with_max_fps`. Gate loops on visible/active window and reduce motion.
7. **Profiling:** enable gpui-ce's `profiler` feature in development; the current HUD measures frame interval, not draw/layout phases.

## Bottom line

The 38 fps indicators were the per-animation timers, already fixed. The remaining scroll cost is element construction + positional layout invalidation in the grid, not text shaping. The durable fix is retained child views for the grid/detail, not more animation tuning.
