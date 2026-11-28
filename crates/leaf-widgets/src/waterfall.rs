//! Retained waterfall grid.
//!
//! Layout is a private copy of `core::layout::waterfall_layout`. Rendering
//! builds only the prefetched visible band; overlay chips are pre-shaped once
//! per tile and painted with a canvas, so scroll frames do no text layout.

use std::cell::Cell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use gpui::*;

mod overlay;
use overlay::{paint_tile_overlay, tile_overlay_data, TileOverlayData};
mod justified;
pub use justified::GridLayoutMode;

/// How a tile's media is currently doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TileState {
    /// Nothing requested yet (or evicted and due to be re-requested).
    Loading,
    /// A thumbnail is decoded and `TileItem::source` is `Some`.
    Ready,
    /// The source reported a failure; show a retry-able error label.
    Failed,
    /// The post has no preview URL at all.
    NoPreview,
}

/// Which kind a tile tag badge belongs to (mirrors the booru tag groups
/// without making this crate depend on `leafbooru-core`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TileTagKind {
    Artist,
    Copyright,
    Character,
    General,
    Meta,
}

/// One tag badge painted on a tile (Flutter shows up to three).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TileTagBadge {
    pub label: SharedString,
    pub kind: TileTagKind,
}

/// One tile's display model, supplied by the app.
#[derive(Clone)]
pub struct TileItem {
    /// Stable app-side identifier (leafbooru uses `Post::id`).
    pub id: u64,
    /// width / height of the media; invalid values are treated as 1.0.
    pub aspect: f32,
    /// Decoded source once ready; `None` while loading or failed.
    pub source: Option<ImageSource>,
    pub state: TileState,
    pub video: bool,
    pub animated: bool,
    pub duration_ms: Option<u64>,
    /// Upper-case extension shown in the file-type chip (e.g. `WEBP`).
    pub extension: Option<SharedString>,
    pub score: Option<i64>,
    /// `S` / `Q` / `E` rating chip, if the source reports one.
    pub rating: Option<SharedString>,
    pub pixel_size: Option<(u32, u32)>,
    /// Original file size in bytes (top-left info chip).
    pub file_size: Option<u64>,
    /// Tag badges painted bottom-left (AI / copyright / artist).
    pub tags: Vec<TileTagBadge>,
    /// The decoded image's aspect differs from `aspect` (e.g. the API omitted
    /// width/height and the metadata fallback is square). Render with
    /// `ObjectFit::Contain` so the tile letterboxes instead of cropping the
    /// subject. Set once the thumbnail is decoded; does not affect layout.
    pub contain: bool,
}

impl TileItem {
    pub fn loading(id: u64, aspect: f32) -> Self {
        Self { id, aspect, source: None, state: TileState::Loading, video: false, animated: false,
            duration_ms: None, extension: None, score: None, rating: None, pixel_size: None,
            file_size: None, tags: Vec::new(), contain: false }
    }
}

/// Events emitted by the grid.
#[derive(Clone, Debug, PartialEq)]
pub enum GridEvent {
    /// A tile was clicked/tapped. The index is into the item list.
    TileClicked(usize),
    /// The visible band (including prefetch) changed. `last` is exclusive.
    VisibleRangeChanged { first: usize, last: usize },
    /// The scroll position came within the pre-fetch margin of the end.
    NearEnd,
    /// The visible band changed and the scroll offset is now `offset`
    /// (positive, downward). Used by hosts to hide/reveal floating chrome.
    Scrolled { offset: f32 },
}

impl EventEmitter<GridEvent> for WaterfallGrid {}

/// One placed tile in content coordinates. Both layout algorithms fill every
/// field; render, scroll and band code only read these.
#[derive(Clone, Copy)]
struct TileLayout { index: usize, x: f32, y: f32, width: f32, height: f32 }

struct Layout { tiles: Vec<TileLayout>, content_height: f32 }

impl Layout {
    fn empty() -> Self { Self { tiles: Vec::new(), content_height: 0.0 } }
}

/// Colour behind the tiles inside the scroll content (the window background).
const CONTENT_SURFACE: u32 = 0x0a0a0a;
/// Tile corner radius: enough to read as a card, no more.
const TILE_RADIUS: f32 = 6.0;
/// The window's corner radius, so the scroller clips to the window shape.
const WINDOW_CORNER_RADIUS: f32 = 12.0;

/// First row left-to-right, then the shortest column, lowest index on ties.
/// Only `spacing` separates tiles; no other vertical or horizontal gaps.
fn waterfall_layout(aspects: &[f32], cross_axis_extent: f32, max_tile_extent: f32, spacing: f32) -> Layout {
    let extent = cross_axis_extent.max(0.0);
    let max_tile = if max_tile_extent.is_finite() && max_tile_extent > 0.0 { max_tile_extent } else { 1.0 };
    let columns = ((extent / (max_tile + spacing)).ceil() as usize).max(1);
    let tile_width = (extent - spacing * (columns as f32 - 1.0)).max(0.0) / columns as f32;
    let mut trailing = vec![0.0f32; columns];
    let mut tiles = Vec::with_capacity(aspects.len());
    for (index, &aspect) in aspects.iter().enumerate() {
        let aspect = if aspect.is_finite() && aspect > 0.0 { aspect } else { 1.0 };
        let (column, y) = if index < columns {
            (index, 0.0)
        } else {
            let mut best = 0;
            for c in 1..columns {
                if trailing[c] < trailing[best] - 0.001 { best = c; }
            }
            (best, trailing[best] + spacing)
        };
        let height = tile_width / aspect;
        trailing[column] = y + height;
        tiles.push(TileLayout { index, x: column as f32 * (tile_width + spacing), y, width: tile_width, height });
    }
    Layout { tiles, content_height: trailing.iter().copied().fold(0.0f32, f32::max) }
}

pub struct WaterfallGrid {
    items: Vec<TileItem>,
    by_id: HashMap<u64, usize>,
    layout: Layout,
    scroll: ScrollHandle,
    viewport: Size<Pixels>,
    content_width: f32,
    /// Blank space above the first tile inside the scroll content, so floating
    /// chrome (the app bar) does not hide the first row at rest. Scrolled
    /// content still passes under the chrome.
    top_inset: f32,
    /// Horizontal gutter between the viewport edges and the tile columns.
    content_padding: f32,
    /// Room below the last row for the system bars, inside the scroll content.
    bottom_inset: f32,
    visible: Range<usize>,
    last_offset: f32,
    layout_dirty: bool,
    band_dirty: bool,
    near_end_sent: bool,
    max_tile_extent: f32,
    spacing: f32,
    layout_mode: GridLayoutMode,
    justified_target: f32,
    justified_max: f32,
    /// Eased wheel scrolling (desktop option).
    smooth_scroll: bool,
    /// Left-button drag scrolls the grid (desktop option).
    drag_scroll: bool,
    /// Target offset in positive, downward pixels for the smooth animation.
    scroll_target: f32,
    scroll_running: bool,
    scroll_task: Option<Task<()>>,
    /// Instant of the previous easing step, so each step can use its real
    /// elapsed time instead of assuming a fixed 8 ms timer.
    scroll_step_at: Option<Instant>,
    /// (start y, start offset) while a mouse drag is in progress.
    drag_start: Option<(f32, f32)>,
    /// Recent (time, y) drag samples for release velocity.
    drag_samples: Vec<(Instant, f32)>,
    /// Post-release drag momentum, in positive-offset px/s.
    inertia: f32,
    /// A drag turned into movement; the following click must not open a post.
    drag_moved: bool,
    prefetch_px: f32,
    near_end_px: f32,
    /// Scroller size measured during prepaint, consumed by the next render.
    measured: Rc<Cell<(f32, f32)>>,
    loaded: HashMap<u64, Arc<RenderImage>>,
    lru: VecDeque<u64>,
    image_limit: usize,
    pending_images: HashMap<u64, Resource>,
    overlays: HashMap<u64, Arc<TileOverlayData>>,
    /// Frosted chips: a blurred copy of each tile thumbnail behind the chips.
    frosted: bool,
    /// Rebuild every overlay on the next render (dropping blurred atlas
    /// images with the window, which owns their GPU tiles).
    overlays_dirty: bool,
}

impl WaterfallGrid {
    pub fn new(max_tile_extent: f32, spacing: f32, cx: &mut Context<Self>) -> Self {
        let _ = cx;
        Self { items: Vec::new(), by_id: HashMap::new(), layout: Layout::empty(), scroll: ScrollHandle::new(),
            viewport: size(px(0.), px(0.)), content_width: 0.0, top_inset: 0.0, content_padding: 0.0, bottom_inset: 0.0, visible: 0..0, last_offset: 0.0,
            layout_dirty: false, band_dirty: false, near_end_sent: false, max_tile_extent, spacing,
            layout_mode: GridLayoutMode::Waterfall,
            justified_target: justified::DEFAULT_JUSTIFIED_TARGET,
            justified_max: justified::DEFAULT_JUSTIFIED_MAX,
            smooth_scroll: true,
            drag_scroll: false,
            scroll_target: 0.0,
            scroll_running: false,
            scroll_task: None,
            scroll_step_at: None,
            drag_start: None,
            drag_samples: Vec::new(),
            inertia: 0.0,
            drag_moved: false,
            prefetch_px: 200.0, near_end_px: 800.0, measured: Rc::new(Cell::new((0.0, 0.0))),
            loaded: HashMap::new(), lru: VecDeque::new(), image_limit: 80,
            pending_images: HashMap::new(), overlays: HashMap::new(),
            frosted: true, overlays_dirty: false }
    }

    /// Replace the whole item list (new search) or extend it (next page).
    ///
    /// Appending (the new list starts with the old ids in the same order)
    /// preserves the scroll offset and in-flight loads; replacing resets the
    /// viewport so a new search starts at the top.
    pub fn set_items(&mut self, items: Vec<TileItem>, cx: &mut Context<Self>) {
        let appending = !self.items.is_empty()
            && items.len() >= self.items.len()
            && self
                .items
                .iter()
                .zip(items.iter())
                .all(|(old, new)| old.id == new.id);
        if appending {
            let kept: HashSet<u64> = items.iter().map(|item| item.id).collect();
            let dropped: Vec<u64> = self
                .pending_images
                .keys()
                .copied()
                .filter(|id| !kept.contains(id))
                .collect();
            for id in dropped {
                if let Some(resource) = self.pending_images.remove(&id) {
                    cx.remove_asset::<ImgResourceLoader>(&resource);
                }
            }
        } else {
            for resource in self.pending_images.values() {
                cx.remove_asset::<ImgResourceLoader>(&resource);
            }
            self.pending_images.clear();
            self.visible = 0..0;
            self.last_offset = 0.0;
            self.scroll.set_offset(point(px(0.), px(0.)));
            self.cancel_scroll_anim();
        }
        self.items = items;
        self.by_id = self
            .items
            .iter()
            .enumerate()
            .map(|(i, item)| (item.id, i))
            .collect();
        // Overlays depend on tags/aspects and on the decoded thumbnail; rebuild
        // them on the next render, where their blurred atlas images can be
        // dropped with the window.
        self.overlays_dirty = true;
        self.layout = Layout::empty();
        self.layout_dirty = true;
        self.band_dirty = true;
        // More items mean a new end: allow NearEnd to fire again.
        self.near_end_sent = false;
        cx.notify();
    }

    /// Remove everything (source switch, new search).
    pub fn clear(&mut self, cx: &mut Context<Self>) { self.set_items(Vec::new(), cx); }
    pub fn item_count(&self) -> usize { self.items.len() }
    pub fn items(&self) -> &[TileItem] { &self.items }
    pub fn scroll_offset(&self) -> f32 { (-self.scroll.offset().y.as_f32()).max(0.0) }
    pub fn viewport_height(&self) -> f32 { f32::from(self.viewport.height) }
    pub fn content_height(&self) -> f32 { self.layout.content_height }
    pub fn visible_range(&self) -> Range<usize> { self.visible.clone() }

    /// Patch a tile's non-image fields (state, score, duration, …) by id.
    pub fn update_item(&mut self, id: u64, f: impl FnOnce(&mut TileItem), cx: &mut Context<Self>) {
        let Some(&index) = self.by_id.get(&id) else { return };
        let before = self.items[index].aspect;
        f(&mut self.items[index]);
        if self.items[index].aspect != before { self.layout_dirty = true; self.band_dirty = true; }
        cx.notify();
    }

    /// Attach a decoded thumbnail by path. Loads the `Arc<RenderImage>` through
    /// the window, so eviction can call `Window::drop_image` later.
    pub fn set_item_image(&mut self, id: u64, path: &std::path::Path, window: &mut Window, cx: &mut Context<Self>) {
        let ImageSource::Resource(resource) = ImageSource::from(path) else { return };
        self.pending_images.remove(&id);
        // `use_asset` asserts a paint/prepaint frame and subscribes
        // `current_view`; this is callable from event handlers, so start the
        // load without a subscription. `retry_pending` re-checks it in render.
        match window.get_asset::<ImgResourceLoader>(&resource, cx) {
            Some(Ok(arc)) => {
                // The stored `Render(Arc)` keeps the pixels alive; drop the
                // path-keyed cache entry so it holds no second copy.
                cx.remove_asset::<ImgResourceLoader>(&resource);
                self.store_loaded(id, arc, window);
                self.enforce_image_limit(window);
                cx.notify();
            }
            Some(Err(_)) => {
                cx.remove_asset::<ImgResourceLoader>(&resource);
                self.set_failed(id, window);
                cx.notify();
            }
            None => {
                // Still decoding: `retry_pending` picks it up from render,
                // where it also subscribes the grid to the completion notify.
                self.pending_images.insert(id, resource);
                cx.notify();
            }
        }
    }

    pub fn scroll_to_index(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(tile) = self.layout.tiles.get(index) else { return };
        // Land the tile just below the floating chrome, not under it.
        let y = (tile.y - self.top_inset).max(0.0);
        self.scroll.set_offset(point(px(0.), px(-y)));
        self.cancel_scroll_anim();
        self.last_offset = y;
        self.band_dirty = true;
        cx.notify();
    }

    /// Sample the content behind `rect` (viewport coordinates, origin at the
    /// scroller's top-left) into a `width`×`height` RGBA image composed from the
    /// tile images, then blur it. Used by floating chrome as a content-owned
    /// frosted backdrop: no framebuffer capture, no render-pass break.
    ///
    /// Returns false when no decoded tile intersects the rect.
    pub fn sample_backdrop(
        &self,
        rect: Bounds<Pixels>,
        width: u32,
        height: u32,
        blur_radius: u32,
        out: &mut Vec<u8>,
    ) -> bool {
        out.clear();
        if width == 0 || height == 0 || rect.size.width <= px(0.) || rect.size.height <= px(0.) {
            return false;
        }
        out.resize((width * height * 4) as usize, 0);
        // Gaps between tiles / before images decode: app background.
        for pixel in out.chunks_exact_mut(4) {
            pixel.copy_from_slice(&[0x10, 0x10, 0x16, 0xff]);
        }

        let offset = self.positive_offset();
        // Tile coordinates start at the padded content box.
        let content_left = rect.origin.x.as_f32() - self.content_padding;
        let content_top = offset + rect.origin.y.as_f32();
        let content_right = content_left + rect.size.width.as_f32();
        let content_bottom = content_top + rect.size.height.as_f32();
        let mut sampled = false;

        for index in self.visible.clone() {
            let Some(tile) = self.layout.tiles.get(index) else {
                continue;
            };
            let Some(item) = self.items.get(tile.index) else {
                continue;
            };
            let Some(ImageSource::Render(image)) = item.source.as_ref() else {
                continue;
            };
            let tile_left = tile.x;
            let tile_top = tile.y;
            let tile_right = tile.x + tile.width;
            let tile_bottom = tile.y + tile.height;
            let left = tile_left.max(content_left);
            let top = tile_top.max(content_top);
            let right = tile_right.min(content_right);
            let bottom = tile_bottom.min(content_bottom);
            if right <= left || bottom <= top {
                continue;
            }

            let image_size = image.size(0);
            let (image_w, image_h) =
                (image_size.width.0 as f32, image_size.height.0 as f32);
            if image_w <= 0.0 || image_h <= 0.0 {
                continue;
            }
            let Some(bytes) = image.as_bytes(0) else {
                continue;
            };
            // The tile displays the image with cover semantics.
            let scale = (tile.width / image_w).max(tile.height / image_h);
            let drawn_w = image_w * scale;
            let drawn_h = image_h * scale;
            let draw_x = (tile.width - drawn_w) * 0.5;
            let draw_y = (tile.height - drawn_h) * 0.5;

            let out_scale_x = width as f32 / rect.size.width.as_f32();
            let out_scale_y = height as f32 / rect.size.height.as_f32();
            let out_left = ((left - content_left) * out_scale_x).floor().max(0.0) as u32;
            let out_top = ((top - content_top) * out_scale_y).floor().max(0.0) as u32;
            let out_right = (((right - content_left) * out_scale_x).ceil() as u32)
                .min(width);
            let out_bottom = (((bottom - content_top) * out_scale_y).ceil() as u32)
                .min(height);
            if out_right <= out_left || out_bottom <= out_top {
                continue;
            }
            sampled = true;

            for out_y in out_top..out_bottom {
                let content_y = content_top
                    + (out_y as f32 + 0.5) / out_scale_y;
                let local_y = content_y - tile_top - draw_y;
                let image_y = (local_y / drawn_h * image_h) as i32;
                if image_y < 0 || image_y >= image_h as i32 {
                    continue;
                }
                for out_x in out_left..out_right {
                    let content_x =
                        content_left + (out_x as f32 + 0.5) / out_scale_x;
                    let local_x = content_x - tile_left - draw_x;
                    let image_x = (local_x / drawn_w * image_w) as i32;
                    if image_x < 0 || image_x >= image_w as i32 {
                        continue;
                    }
                    let source_index =
                        ((image_y as usize * image_w as usize) + image_x as usize) * 4;
                    if source_index + 3 >= bytes.len() {
                        continue;
                    }
                    let target = ((out_y * width + out_x) * 4) as usize;
                    out[target..target + 4]
                        .copy_from_slice(&bytes[source_index..source_index + 4]);
                }
            }
        }

        if sampled && blur_radius > 0 {
            // Two box passes convolve to a triangular kernel, which reads far
            // smoother than one box at the same radius.
            overlay::box_blur_rgba(out, width, height, blur_radius as i32);
            overlay::box_blur_rgba(out, width, height, blur_radius as i32);
        }
        sampled
    }

    /// A small, heavily blurred copy of a decoded image, for use as an ambient
    /// backdrop behind letterboxed media. Cheap: ~48 px on its long side, built
    /// once per image, never per frame.
    pub fn blurred_backdrop(image: &Arc<RenderImage>) -> Option<Arc<RenderImage>> {
        let size = image.size(0);
        let (w, h) = (size.width.0 as u32, size.height.0 as u32);
        if w == 0 || h == 0 {
            return None;
        }
        let bytes = image.as_bytes(0)?;
        if bytes.len() < (w as usize * h as usize * 4) {
            return None;
        }
        let long = 64u32;
        let (ow, oh) = if w >= h {
            (long, ((h * long) / w).max(1))
        } else {
            (((w * long) / h).max(1), long)
        };
        let mut out = vec![0u8; (ow * oh * 4) as usize];
        for oy in 0..oh {
            let sy0 = oy * h / oh;
            let sy1 = (((oy + 1) * h) / oh).max(sy0 + 1).min(h);
            for ox in 0..ow {
                let sx0 = ox * w / ow;
                let sx1 = (((ox + 1) * w) / ow).max(sx0 + 1).min(w);
                let (mut r, mut g, mut b, mut a, mut n) = (0u32, 0u32, 0u32, 0u32, 0u32);
                for sy in sy0..sy1 {
                    for sx in sx0..sx1 {
                        let i = ((sy * w + sx) * 4) as usize;
                        r += bytes[i] as u32;
                        g += bytes[i + 1] as u32;
                        b += bytes[i + 2] as u32;
                        a += bytes[i + 3] as u32;
                        n += 1;
                    }
                }
                let n = n.max(1);
                let i = ((oy * ow + ox) * 4) as usize;
                out[i] = (r / n) as u8;
                out[i + 1] = (g / n) as u8;
                out[i + 2] = (b / n) as u8;
                out[i + 3] = (a / n) as u8;
            }
        }
        for _ in 0..3 {
            overlay::box_blur_rgba(&mut out, ow, oh, 6);
        }
        let buffer = image::RgbaImage::from_raw(ow, oh, out)?;
        Some(Arc::new(RenderImage::new(smallvec::SmallVec::from_vec(
            vec![image::Frame::new(buffer)],
        ))))
    }

    /// Blank space above the first tile, inside the scroll content. Use it for
    /// floating chrome that would otherwise cover the first row at rest.
    pub fn set_top_inset(&mut self, inset: f32, cx: &mut Context<Self>) {
        let inset = inset.max(0.0);
        if (self.top_inset - inset).abs() < 0.5 {
            return;
        }
        self.top_inset = inset;
        self.layout_dirty = true;
        self.band_dirty = true;
        cx.notify();
    }

    /// Horizontal gutter between the viewport edges and the tile columns.
    pub fn set_content_padding(&mut self, padding: f32, cx: &mut Context<Self>) {
        let padding = padding.max(0.0);
        if (self.content_padding - padding).abs() < 0.5 {
            return;
        }
        self.content_padding = padding;
        self.layout_dirty = true;
        self.band_dirty = true;
        cx.notify();
    }

    /// Room below the last row for the system bars (Android nav bar / gesture
    /// area). The content still scrolls under it.
    pub fn set_bottom_inset(&mut self, inset: f32, cx: &mut Context<Self>) {
        let inset = inset.max(0.0);
        if (self.bottom_inset - inset).abs() < 0.5 {
            return;
        }
        self.bottom_inset = inset;
        self.layout_dirty = true;
        self.band_dirty = true;
        cx.notify();
    }

    /// Enable/disable the blurred backdrop behind tile chips.
    pub fn set_frosted(&mut self, frosted: bool, cx: &mut Context<Self>) {
        if self.frosted == frosted {
            return;
        }
        self.frosted = frosted;
        self.overlays_dirty = true;
        cx.notify();
    }

    /// Drop one cached overlay, releasing its blurred atlas image.
    fn drop_overlay(&mut self, id: u64, window: &mut Window) {
        if let Some(data) = self.overlays.remove(&id) {
            if let Some(blur) = data.blurred.clone() {
                let _ = window.drop_image(blur);
            }
        }
    }

    fn store_loaded(&mut self, id: u64, arc: Arc<RenderImage>, window: &mut Window) {
        // The chip overlay embeds a blurred copy of the image, so it must be
        // rebuilt when the source changes.
        self.drop_overlay(id, window);
        if let Some(index) = self.by_id.get(&id).copied() {
            if let Some(item) = self.items.get_mut(index) {
                let decoded = arc.size(0);
                let dw = decoded.width.0 as f32;
                let dh = decoded.height.0 as f32;
                if dw > 0.0 && dh > 0.0 && item.aspect.is_finite() && item.aspect > 0.0 {
                    let ratio = (dw / dh) / item.aspect;
                    item.contain = (ratio - 1.0).abs() > 0.04;
                }
                item.source = Some(ImageSource::Render(arc.clone()));
                item.state = TileState::Ready;
            }
        }
        if let Some(position) = self.lru.iter().position(|&entry| entry == id) { self.lru.remove(position); }
        self.lru.push_back(id);
        if let Some(previous) = self.loaded.insert(id, arc.clone()) {
            // A re-request of the same id replaces the old atlas image.
            if !Arc::ptr_eq(&previous, &arc) { let _ = window.drop_image(previous); }
        }
        self.band_dirty = true;
    }

    fn set_failed(&mut self, id: u64, window: &mut Window) {
        self.drop_overlay(id, window);
        if let Some(index) = self.by_id.get(&id).copied() {
            if let Some(item) = self.items.get_mut(index) { item.source = None; item.state = TileState::Failed; }
        }
        self.band_dirty = true;
    }

    /// LRU-bounded GPU atlas: evicted tiles go back to `Loading` so the app can
    /// re-request them. Only call with a `Window`, so the atlas is freed.
    ///
    /// Tiles currently inside the prefetched visible band are never evicted:
    /// once more than `image_limit` thumbnails are resident, a plain LRU would
    /// drop images the user is looking at, which shows up as tiles randomly
    /// reverting to "Loading…" while scrolling. The cap is therefore soft —
    /// it is exceeded while the visible band itself is larger than the limit.
    fn enforce_image_limit(&mut self, window: &mut Window) {
        if self.loaded.len() <= self.image_limit {
            return;
        }
        let protected: HashSet<u64> = self
            .visible
            .clone()
            .filter_map(|index| self.items.get(index))
            .map(|item| item.id)
            .collect();
        let mut attempts = self.lru.len();
        while self.loaded.len() > self.image_limit && attempts > 0 {
            attempts -= 1;
            let Some(id) = self.lru.pop_front() else { break };
            if protected.contains(&id) {
                // Still on screen; keep it and look at the next-oldest.
                self.lru.push_back(id);
                continue;
            }
            if let Some(arc) = self.loaded.remove(&id) {
                self.drop_overlay(id, window);
                if let Some(index) = self.by_id.get(&id).copied() {
                    if let Some(item) = self.items.get_mut(index) { item.source = None; item.state = TileState::Loading; }
                }
                let _ = window.drop_image(arc);
            }
        }
    }

    fn retry_pending(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_images.is_empty() { return; }
        for index in self.visible.clone() {
            let Some(id) = self.items.get(index).map(|item| item.id) else { continue };
            let Some(resource) = self.pending_images.get(&id).cloned() else { continue };
            match window.use_asset::<ImgResourceLoader>(&resource, cx) {
                Some(Ok(arc)) => {
                    self.pending_images.remove(&id);
                    cx.remove_asset::<ImgResourceLoader>(&resource);
                    self.store_loaded(id, arc, window);
                }
                Some(Err(_)) => {
                    self.pending_images.remove(&id);
                    cx.remove_asset::<ImgResourceLoader>(&resource);
                    self.set_failed(id, window);
                }
                None => {}
            }
        }
    }

    fn refresh_visible(&mut self, offset: f32, cx: &mut Context<Self>) {
        self.last_offset = offset;
        let viewport_height = f32::from(self.viewport.height).max(0.0);
        let tiles = &self.layout.tiles;
        let (first, last) = if tiles.is_empty() || viewport_height <= 0.0 {
            (0, 0)
        } else {
            // Tiles are in index order and their y is non-decreasing.
            let top = (offset - self.prefetch_px).max(0.0);
            let bottom = offset + viewport_height + self.prefetch_px;
            let mut first = 0;
            while first < tiles.len() && tiles[first].y + tiles[first].height < top { first += 1; }
            let mut last = first;
            while last < tiles.len() && tiles[last].y <= bottom { last += 1; }
            (first, last)
        };
        if self.visible.start != first || self.visible.end != last {
            self.visible = first..last;
            cx.emit(GridEvent::VisibleRangeChanged { first, last });
        }
        // The offset can change within the same band; hosts use this to reveal
        // or hide floating chrome while scrolling.
        cx.emit(GridEvent::Scrolled { offset });
        let remaining = self.layout.content_height - (offset + viewport_height);
        if remaining <= self.near_end_px {
            if !self.near_end_sent { self.near_end_sent = true; cx.emit(GridEvent::NearEnd); }
        } else if remaining > self.near_end_px * 2.0 {
            self.near_end_sent = false;
        }
    }
    /// Configure the desktop scroll feel. Grid preferences are applied by the
    /// app on startup and whenever the setting changes.
    pub fn set_scroll_options(&mut self, smooth: bool, drag: bool, cx: &mut Context<Self>) {
        if self.smooth_scroll == smooth && self.drag_scroll == drag {
            return;
        }
        self.smooth_scroll = smooth;
        self.drag_scroll = drag;
        self.drag_start = None;
        self.drag_moved = false;
        if !smooth {
            self.cancel_scroll_anim();
        } else if !self.scroll_running {
            // The built-in scroller may have moved the offset while smooth
            // scrolling was off; resume from what is on screen. Never touch
            // an animation that is already running.
            self.scroll_target = self.positive_offset();
        }
        cx.notify();
    }

    fn positive_offset(&self) -> f32 {
        (-self.scroll.offset().y.as_f32()).max(0.0)
    }

    fn max_positive_offset(&self) -> f32 {
        (self.layout.content_height - self.viewport.height.as_f32()).max(0.0)
    }

    /// The real scroll limit as the scroller computed it (falls back to the
    /// content math while the first layout pass has not run yet).
    fn scroll_limit(&self) -> f32 {
        let handle_limit = (-self.scroll.max_offset().y.as_f32()).max(0.0);
        if handle_limit > 0.5 {
            handle_limit
        } else {
            self.max_positive_offset()
        }
    }

    /// Stop wheel easing and drag momentum, keeping the painted position as
    /// the new target. Called after every direct offset write so a restart
    /// resumes from what is actually on screen.
    fn cancel_scroll_anim(&mut self) {
        self.scroll_running = false;
        self.scroll_task = None;
        self.scroll_step_at = None;
        self.inertia = 0.0;
        self.scroll_target = self.positive_offset();
    }

    fn on_wheel(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Touch pans and input while the option is off belong to the built-in
        // scroller: leave propagation alone so it can pan and run Android's
        // post-release momentum. Only pointer wheel input is eased.
        if !self.smooth_scroll || event.source != ScrollSource::Pointer {
            self.cancel_scroll_anim();
            cx.notify();
            return;
        }
        let delta = event.delta.pixel_delta(window.line_height());
        let dy = if delta.y.as_f32() != 0.0 { delta.y.as_f32() } else { delta.x.as_f32() };
        if !dy.is_finite() || dy == 0.0 {
            return;
        }
        // This listener is registered on the scroll content child, which is
        // painted (and registered) after the scroll container itself. Bubble
        // listeners run in reverse registration order, so this handler fires
        // before the container's built-in wheel handler; stopping propagation
        // keeps the built-in from jumping the offset underneath the eased
        // target. `prevent_default` cannot do this: the built-in handler only
        // checks the dispatch phase and its hitbox.
        cx.stop_propagation();
        self.inertia = 0.0;
        let current = self.positive_offset();
        let limit = self.scroll_limit();
        // Accumulate on the pending target while an animation is running, so
        // a fast spin adds every notch to the destination instead of each
        // event replacing the previous one.
        self.scroll_target =
            accumulate_scroll_target(current, self.scroll_target, self.scroll_running, dy, limit);
        self.ensure_scroll_anim(cx);
        cx.notify();
    }

    fn ensure_scroll_anim(&mut self, cx: &mut Context<Self>) {
        if self.scroll_running {
            return;
        }
        self.scroll_running = true;
        self.scroll_step_at = None;
        self.scroll_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(8))
                    .await;
                let keep = this
                    .update(cx, |this, cx| this.step_scroll(cx))
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        }));
    }

    /// One animation step: post-release drag momentum first, then the eased
    /// wheel target. Returns true while still animating.
    fn step_scroll(&mut self, cx: &mut Context<Self>) -> bool {
        const MIN_INERTIA: f32 = 30.0;
        const MAX_INERTIA: f32 = 8000.0;
        const RESPONSE_SECONDS: f32 = 0.018;
        const MAX_WHEEL_SPEED: f32 = 18_000.0;
        let now = Instant::now();
        // Real elapsed time keeps the feel identical when the 8 ms timer is
        // late (busy frames, suspended laptops).
        let dt = match self.scroll_step_at {
            Some(at) => now
                .saturating_duration_since(at)
                .as_secs_f32()
                .clamp(0.001, 0.05),
            None => 0.008,
        };
        self.scroll_step_at = Some(now);
        let limit = self.scroll_limit();
        let current = self.positive_offset();

        if self.inertia.abs() >= MIN_INERTIA {
            let next = (current + self.inertia * dt).clamp(0.0, limit);
            let hit_end = (next <= 0.0 && self.inertia < 0.0)
                || (next >= limit && self.inertia > 0.0);
            self.scroll.set_offset(point(px(0.), px(-next)));
            // iOS UIScrollView "normal" deceleration: 0.998 per millisecond.
            self.inertia *= 0.998f32.powf(dt * 1000.0);
            self.inertia = self.inertia.clamp(-MAX_INERTIA, MAX_INERTIA);
            if hit_end {
                self.inertia = 0.0;
            }
            self.scroll_target = next;
            // Force a band refresh so paging can trigger while coasting.
            self.band_dirty = true;
            cx.notify();
            if self.inertia.abs() < MIN_INERTIA {
                self.scroll_running = false;
                self.scroll_step_at = None;
                return false;
            }
            return true;
        }

        let target = self.scroll_target.clamp(0.0, limit);
        let remaining = target - current;
        if remaining.abs() < 0.5 {
            self.scroll.set_offset(point(px(0.), px(-target)));
            self.scroll_target = target;
            self.scroll_running = false;
            self.scroll_step_at = None;
            self.band_dirty = true;
            cx.notify();
            return false;
        }
        // Frame-rate-independent exponential approach: each step covers
        // `1 - exp(-dt / tau)` of the remaining distance, with a speed cap so
        // a huge wheel spin stays readable. Large pending distances therefore
        // move proportionally faster instead of being overwritten.
        let alpha = 1.0 - (-dt / RESPONSE_SECONDS).exp();
        let max_step = MAX_WHEEL_SPEED * dt;
        let step = (remaining * alpha).clamp(-max_step, max_step);
        let next = current + step;
        self.scroll.set_offset(point(px(0.), px(-next.max(0.0))));
        // Keep the band fresh so NearEnd/paging fires during the whole glide.
        self.band_dirty = true;
        cx.notify();
        true
    }

    fn on_drag_down(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        self.drag_moved = false;
        if !self.drag_scroll || event.button != MouseButton::Left {
            return;
        }
        // A new press grabs the view: stop any easing/coast.
        self.cancel_scroll_anim();
        let y = event.position.y.as_f32();
        self.drag_start = Some((y, self.positive_offset()));
        self.drag_samples.clear();
        self.drag_samples.push((Instant::now(), y));
        cx.notify();
    }

    fn on_drag_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if !event.dragging() {
            return;
        }
        let Some((start_y, start_offset)) = self.drag_start else {
            return;
        };
        let y = event.position.y.as_f32();
        let dy = y - start_y;
        if dy.abs() > 3.0 {
            self.drag_moved = true;
        }
        let now = Instant::now();
        self.drag_samples.push((now, y));
        let cutoff = now - Duration::from_millis(120);
        while self.drag_samples.len() > 2 && self.drag_samples[1].0 < cutoff {
            self.drag_samples.remove(0);
        }
        // Clamp against the scroller's real limit; while dragging, also force
        // the band refresh so NearEnd/paging keeps working near the bottom.
        let next = (start_offset - dy).clamp(0.0, self.scroll_limit());
        self.scroll.set_offset(point(px(0.), px(-next)));
        self.scroll_target = next;
        self.band_dirty = true;
        cx.notify();
    }

    fn on_drag_up(&mut self, cx: &mut Context<Self>) {
        self.drag_start = None;
        if !self.drag_moved || self.drag_samples.len() < 2 {
            self.drag_samples.clear();
            return;
        }
        // Release velocity from the last ~120 ms of pointer movement.
        let last = *self.drag_samples.last().expect("non-empty");
        let first = self.drag_samples[0];
        let dt = last.0.saturating_duration_since(first.0).as_secs_f32();
        if dt > 0.001 {
            let velocity = -(last.1 - first.1) / dt; // positive offset units/s
            if velocity.is_finite() {
                self.inertia = velocity.clamp(-8000.0, 8000.0);
            }
        }
        self.drag_samples.clear();
        if self.inertia.abs() >= 30.0 {
            self.scroll_target = self.positive_offset();
            self.ensure_scroll_anim(cx);
        } else {
            self.inertia = 0.0;
        }
        cx.notify();
    }
}

/// Fold one wheel step into the eased target.
///
/// `dy` is the raw pixel delta from [`ScrollDelta::pixel_delta`]: negative
/// when the wheel scrolls the content down. Offsets here are positive
/// downward. While an animation is running its pending target is the base,
/// so a fast spin adds every notch to the destination instead of each event
/// replacing the previous one. When the user reverses direction, the pending
/// travel is discarded so the view stops and turns around immediately
/// instead of finishing the old glide first.
fn accumulate_scroll_target(current: f32, target: f32, running: bool, dy: f32, limit: f32) -> f32 {
    let movement = -dy;
    let pending = target - current;
    let base = if running && pending * movement >= 0.0 { target } else { current };
    (base - dy).clamp(0.0, limit.max(0.0))
}

impl Render for WaterfallGrid {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Consume the size measured during the previous prepaint; a change
        // forces one relayout, and the prepaint listener requests that frame.
        let (measured_width, measured_height) = self.measured.get();
        let layout_width = (measured_width - self.content_padding * 2.0).max(0.0);
        if measured_width > 0.0 && (layout_width - self.content_width).abs() > 0.5 {
            self.content_width = layout_width;
            self.viewport.width = px(measured_width);
            self.layout_dirty = true;
            self.band_dirty = true;
        }
        if measured_height > 0.0 && (measured_height - f32::from(self.viewport.height)).abs() > 0.5 {
            self.viewport.height = px(measured_height);
            self.band_dirty = true;
        }
        let layout_recomputed = if self.layout_dirty && self.content_width > 0.0 {
            let aspects: Vec<f32> = self.items.iter().map(|item| item.aspect).collect();
            let mut layout = match self.layout_mode {
                GridLayoutMode::Waterfall => waterfall_layout(&aspects, self.content_width, self.max_tile_extent, self.spacing),
                GridLayoutMode::Justified => justified::justified_layout(&aspects, self.content_width, self.spacing, self.justified_target, self.justified_max),
            };
            if self.top_inset > 0.0 {
                for tile in &mut layout.tiles {
                    tile.y += self.top_inset;
                }
                layout.content_height += self.top_inset;
            }
            // A matching gutter under the last row, so the grid does not sit
            // flush against the window edge, plus the system bar inset: the
            // content scrolls under the bars but can always clear them.
            layout.content_height += self.content_padding + self.bottom_inset;
            self.layout = layout;
            self.layout_dirty = false;
            self.band_dirty = true;
            true
        } else {
            false
        };
        let offset = (-self.scroll.offset().y.as_f32()).max(0.0);
        let band_changed =
            layout_recomputed || self.band_dirty || (offset - self.last_offset).abs() > 16.0;
        if band_changed {
            self.band_dirty = false;
            self.refresh_visible(offset, cx);
        }
        self.retry_pending(window, cx);
        if self.loaded.len() > self.image_limit { self.enforce_image_limit(window); }

        // Rebuild every overlay when the frosted setting or the item list
        // changed; dropping them here releases their blurred atlas images.
        if self.overlays_dirty {
            self.overlays_dirty = false;
            for (_, data) in self.overlays.drain() {
                if let Some(blur) = data.blurred.clone() {
                    let _ = window.drop_image(blur);
                }
            }
        }
        // Keep overlay caches (and their blurred copies) for a window around
        // the visible band; prune the rest so scrolling cannot grow the atlas.
        if layout_recomputed || band_changed {
            let visible = self.visible.clone();
            let keep_lo = visible.start.saturating_sub(64);
            let keep_hi = (visible.end + 64).min(self.items.len());
            let stale: Vec<u64> = self
                .overlays
                .keys()
                .copied()
                .filter(|id| match self.by_id.get(id) {
                    Some(&index) => index < keep_lo || index >= keep_hi,
                    None => true,
                })
                .collect();
            for id in stale {
                self.drop_overlay(id, window);
            }
        }

        // Shape each visible overlay once per tile width; scroll frames only
        // paint. A relayout/resize reshapes so chips ellipsize to fit.
        let visible = self.visible.clone();
        for index in visible.clone() {
            let Some(tile) = self.layout.tiles.get(index) else {
                continue;
            };
            let Some(item) = self.items.get(tile.index) else {
                continue;
            };
            let width = tile.width;
            let needs = match self.overlays.get(&item.id) {
                Some(data) => (data.tile_width - width).abs() > 1.0,
                None => true,
            };
            if !needs {
                continue;
            }
            let id = item.id;
            if let Some(old) = self.overlays.remove(&id) {
                if let Some(blur) = old.blurred.clone() {
                    let _ = window.drop_image(blur);
                }
            }
            let data = Arc::new(tile_overlay_data(item, self.frosted, width, window));
            self.overlays.insert(id, data);
        }
        let content_height = self.layout.content_height.max(0.0);
        let measured = self.measured.clone();
        let tiles = visible.filter_map(|index| {
            let tile = self.layout.tiles.get(index)?;
            let index = tile.index;
            let item = self.items.get(index)?;
            let id = item.id;
            let x = tile.x;
            let body: AnyElement = if let Some(source) = item.source.clone() {
                // No element id: grid previews stay static even for animated
                // sources (an animated Img would request a frame forever).
                img(source)
                    .id(("tile-image", id))
                    .size_full()
                    .object_fit(if item.contain {
                        ObjectFit::Contain
                    } else {
                        ObjectFit::Cover
                    })
                    .into_any_element()
            } else {
                let label: SharedString = match item.state {
                    TileState::Failed => format!("Image unavailable · post {id}").into(),
                    TileState::NoPreview => "No preview".into(),
                    _ => "Loading…".into(),
                };
                div().size_full().flex().items_center().justify_center().text_sm()
                    .text_color(rgb(0x888888)).child(label).into_any_element()
            };
            let overlay = self.overlays.get(&id).cloned().map(|data| {
                canvas(
                    |_bounds, _window, _cx| (),
                    move |bounds, (), window, cx| paint_tile_overlay(&data, bounds, window, cx),
                ).absolute().inset_0().into_any_element()
            });
            #[allow(unused_mut)]
            // Absolute children are placed from the padding box, so the gutter
            // is added to the tile's own x rather than to the content div.
            let mut tile_element = div().id(format!("tile-{id}")).absolute()
                .left(px(x + self.content_padding)).top(px(tile.y))
                .w(px(tile.width)).h(px(tile.height))
                .overflow_hidden().rounded(px(TILE_RADIUS));
            #[cfg(not(target_os = "android"))]
            {
                tile_element = tile_element.bg(rgb(0x2b2b2b));
            }
            Some(tile_element
                .child(body)
                .children(overlay)
                .child(div().id(format!("tile-hit-{id}")).absolute().inset_0().cursor_pointer()
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        if this.drag_moved {
                            // The press was a drag-scroll, not a tap on the post.
                            return;
                        }
                        cx.emit(GridEvent::TileClicked(index));
                    })))
                .into_any_element())
        });
        div()
            .size_full()
            .on_children_prepainted(move |bounds, window, _cx| {
                let Some(bounds) = bounds.first() else { return };
                let size = (bounds.size.width.as_f32(), bounds.size.height.as_f32());
                let previous = measured.get();
                if (size.0 - previous.0).abs() > 0.5 || (size.1 - previous.1).abs() > 0.5 {
                    measured.set(size);
                    window.request_animation_frame();
                }
            })
            .child(div()
                .id("waterfall-scroll")
                .size_full()
                // Rounded to the window corner: the scroll layer composites its
                // own pixels, and this is the clip it says inside.
                .rounded(px(WINDOW_CORNER_RADIUS))
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &MouseDownEvent, _, cx| {
                        this.on_drag_down(event, cx);
                    }),
                )
                .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                    this.on_drag_move(event, cx);
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseUpEvent, _, cx| {
                        this.on_drag_up(cx);
                    }),
                )
                // The wheel listener lives on the content child: children are
                // painted after their scroll container, and bubble listeners
                // run in reverse registration order, so this runs before the
                // container's built-in wheel handler and can pre-empt it.
                // Touch pans are left to the built-in scroller.
                // The content owns its surface colour: the scroll layer
                // composites these pixels, so anything it does not paint shows
                // the window behind it (the inset band and the tile gaps did).
                .child(div().id("waterfall-content").relative().w_full().h(px(content_height))
                    .bg(rgb(CONTENT_SURFACE))
                    .on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| {
                        this.on_wheel(event, window, cx);
                    }))
                    .children(tiles)))
    }
}

#[cfg(test)]
mod scroll_tests {
    use super::accumulate_scroll_target;

    #[test]
    fn fast_wheel_notches_accumulate_on_the_target() {
        let limit = 10_000.0;
        // One downward notch (dy negative) from rest at 100.
        let mut target = accumulate_scroll_target(100.0, 0.0, false, -40.0, limit);
        assert_eq!(target, 140.0);
        // While an animation is running, later notches add to the pending
        // destination even though the painted offset has barely moved.
        target = accumulate_scroll_target(112.0, target, true, -40.0, limit);
        target = accumulate_scroll_target(124.0, target, true, -40.0, limit);
        assert_eq!(target, 220.0);
        // The painted offset at event time must not replace the target.
        target = accumulate_scroll_target(0.0, target, true, -40.0, limit);
        assert_eq!(target, 260.0);
    }

    #[test]
    fn wheel_target_clamps_at_both_ends() {
        assert_eq!(accumulate_scroll_target(0.0, 0.0, false, 120.0, 500.0), 0.0);
        assert_eq!(accumulate_scroll_target(480.0, 480.0, false, -120.0, 500.0), 500.0);
        // A running target past the end clamps too.
        assert_eq!(accumulate_scroll_target(500.0, 500.0, true, -120.0, 500.0), 500.0);
        // A stale target from before a layout shrink is clamped by the limit.
        assert_eq!(accumulate_scroll_target(100.0, 9_000.0, true, -10.0, 800.0), 800.0);
        // Degenerate sizes never produce a negative limit.
        assert_eq!(accumulate_scroll_target(0.0, 0.0, false, -50.0, -20.0), 0.0);
    }

    #[test]
    fn reversing_direction_discards_pending_travel() {
        let limit = 1_000.0;
        let target = accumulate_scroll_target(400.0, 0.0, false, -100.0, limit);
        assert_eq!(target, 500.0);
        // Wheeling back up while 100 px of downward travel is pending stops
        // the glide and turns around from the painted position.
        assert_eq!(accumulate_scroll_target(400.0, target, true, 30.0, limit), 370.0);
        // Same-direction input still accumulates.
        assert_eq!(accumulate_scroll_target(400.0, target, true, -30.0, limit), 530.0);
    }
}
