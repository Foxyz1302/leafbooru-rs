//! Fullscreen detail viewer: continuous pager, zoom, video, facts sheet.
//!
//! Layout: a black media surface with four absolutely positioned pager slots
//! (anchor-1..anchor+2), a touch canvas that claims raw `TouchDragEvent`s,
//! desktop chrome (top row + bottom facts toggle) and the facts sheet.
//!
//! All media work happens on workers or through GPUI's asset loader; the
//! render path never blocks. Every async result is generation-guarded.
//!
//! Submodules: `media` (worker requests, image cache, slot content),
//! `touch` (pager/pan/pinch/wheel input), `chrome` (top/bottom overlays),
//! `nav` (paging, Back, keys), `sheet` (facts + tags) and `video`.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::*;
use leaf_widgets::{PagerState, ZoomState};

use leafbooru_core::models::Post;

use crate::model::AppModel;

mod chrome;
mod media;
mod nav;
mod sheet;
mod touch;
mod video;

/// Poll interval for pager/zoom springs and video frames.
const TICK_MS: u64 = 8;
/// Idle delay before the chrome hides over a playing video.
const CHROME_HIDE_AFTER: Duration = Duration::from_secs(3);

#[derive(Clone, Debug)]
pub enum DetailEvent {
    Close,
    IndexChanged(usize),
    /// A tag was clicked: run this as a new search.
    Search(String),
}

impl EventEmitter<DetailEvent> for DetailView {}

pub(super) struct MediaResult {
    request: u64,
    id: u64,
    result: Result<PathBuf, String>,
}

pub struct DetailView {
    model: Arc<AppModel>,
    focus: FocusHandle,
    pager: PagerState,
    zoom: ZoomState,
    zoom_animating: bool,
    chrome: bool,
    sheet_open: bool,
    width: f32,
    height: f32,
    /// System bar insets (Android): the artwork runs under the bars and only the
    /// chrome keeps clear of them.
    safe_top: f32,
    safe_bottom: f32,
    /// Measured window-space bounds of the media surface (set in prepaint).
    viewport: Rc<Cell<Bounds<Pixels>>>,
    last_current: usize,
    last_tap: Option<(Instant, Point<Pixels>)>,
    drag: Option<touch::TouchDrag>,

    // Media cache. At most four entries exist at once; eviction drops the GPU
    // image and the asset-loader entry.
    images: HashMap<u64, Arc<RenderImage>>,
    /// Blurred copies of the full image, used to fill the letterbox instead of
    /// flat black (one per cached post at most).
    ambients: HashMap<u64, Arc<RenderImage>>,
    sources: HashMap<u64, Resource>,
    paths: HashMap<u64, PathBuf>,
    errors: HashMap<u64, String>,
    /// Request generation per post id; results for another generation are
    /// discarded.
    pending: HashMap<u64, u64>,
    next_request_gen: u64,
    media_tx: Sender<MediaResult>,
    media_rx: Receiver<MediaResult>,

    // Video letterbox ambient. A video has no decoded full image to blur, so
    // its preview (thumbnail) is fetched instead and blurred into the same
    // `ambients` cache. Kept separate from the full-media request state so a
    // preview failure never surfaces as a media error.
    preview_pending: HashMap<u64, u64>,
    preview_paths: HashMap<u64, PathBuf>,
    preview_sources: HashMap<u64, Resource>,
    /// Decoded previews, kept while the full image is still loading so the
    /// viewer can show the low-res picture immediately.
    preview_images: HashMap<u64, Arc<RenderImage>>,
    preview_failed: HashSet<u64>,
    preview_tx: Sender<MediaResult>,
    preview_rx: Receiver<MediaResult>,
    next_preview_gen: u64,

    timer: Option<Task<()>>,
    running: bool,
    last_tick: Instant,
    video: video::VideoState,
    /// Debounced single-click generation. A second click within the platform's
    /// double-click interval bumps it, cancelling the pending single action.
    click_seq: u64,
    single_click_task: Option<Task<()>>,
    /// When the chrome auto-hides while a video plays.
    chrome_deadline: Option<Instant>,
    /// Last mouse position while the left button is held (pan gesture).
    mouse_drag: Option<Point<Pixels>>,
    /// Timed mouse positions for the release-velocity fling.
    mouse_samples: Vec<(Instant, f32, f32)>,
    /// A mouse press turned into a drag; suppress the click it also emits.
    mouse_dragged: bool,
}

impl DetailView {
    /// System bar insets (Android): the viewer draws edge to edge; only the
    /// chrome rows keep clear of the bars.
    pub(crate) fn set_safe_area(&mut self, top: f32, bottom: f32, cx: &mut Context<Self>) {
        if (self.safe_top - top).abs() < 0.5 && (self.safe_bottom - bottom).abs() < 0.5 {
            return;
        }
        self.safe_top = top;
        self.safe_bottom = bottom;
        cx.notify();
    }

    pub fn new(
        model: Arc<AppModel>,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let count = model.post_count();
        let index = index.min(count.saturating_sub(1));
        let mut pager = PagerState::new();
        pager.set_count(count);
        pager.jump_to(index as f32);

        let focus = cx.focus_handle();
        window.focus(&focus, cx);

        let (media_tx, media_rx) = mpsc::channel();
        let (preview_tx, preview_rx) = mpsc::channel();
        Self {
            model,
            focus,
            pager,
            zoom: ZoomState::new(),
            zoom_animating: false,
            chrome: true,
            sheet_open: false,
            width: 0.0,
            height: 0.0,
            safe_top: 0.0,
            safe_bottom: 0.0,
            viewport: Rc::new(Cell::new(Bounds {
                origin: point(px(0.), px(0.)),
                size: size(px(0.), px(0.)),
            })),
            last_current: index,
            last_tap: None,
            drag: None,
            images: HashMap::new(),
            ambients: HashMap::new(),
            sources: HashMap::new(),
            paths: HashMap::new(),
            errors: HashMap::new(),
            pending: HashMap::new(),
            next_request_gen: 1,
            media_tx,
            media_rx,
            preview_pending: HashMap::new(),
            preview_paths: HashMap::new(),
            preview_sources: HashMap::new(),
            preview_images: HashMap::new(),
            preview_failed: HashSet::new(),
            preview_tx,
            preview_rx,
            next_preview_gen: 1,
            timer: None,
            running: false,
            last_tick: Instant::now(),
            video: video::VideoState::default(),
            click_seq: 0,
            single_click_task: None,
            chrome_deadline: None,
            mouse_drag: None,
            mouse_samples: Vec::new(),
            mouse_dragged: false,
        }
    }

    // ------------------------------------------------------------------- timer

    fn needs_timer(&self) -> bool {
        self.pager.is_animating()
            || self.zoom_animating
            || !self.pending.is_empty()
            || !self.preview_pending.is_empty()
            || self.video_is_playing()
    }

    fn ensure_timer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.running {
            return;
        }
        self.running = true;
        self.last_tick = Instant::now();
        self.timer = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(TICK_MS))
                    .await;
                let keep = this
                    .update_in(cx, |this, window, cx| this.tick(window, cx))
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        }));
    }

    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let now = Instant::now();
        let dt = now
            .saturating_duration_since(self.last_tick)
            .min(Duration::from_millis(50));
        self.last_tick = now;

        let changed = self.drain_media(cx);
        let previews_changed = self.drain_previews(cx);
        let pager_moving = self.pager.tick(dt);
        self.sync_current(window, cx);
        let zoom_moving = if self.zoom_animating {
            let moving = self.zoom.tick(dt);
            self.zoom_animating = moving;
            moving
        } else {
            false
        };
        let video_playing = self.poll_video(window, cx);

        // Flutter's viewer chrome hides after 3 s of playing video; a paused
        // video (or an image) keeps it up.
        if self.video_is_active() && video_playing {
            if self.chrome {
                let deadline = *self
                    .chrome_deadline
                    .get_or_insert(now + CHROME_HIDE_AFTER);
                if now >= deadline {
                    self.chrome = false;
                    self.chrome_deadline = None;
                    cx.notify();
                }
            }
        } else {
            self.chrome_deadline = None;
        }

        if changed || previews_changed || pager_moving || zoom_moving {
            cx.notify();
        }

        let keep = pager_moving
            || zoom_moving
            || video_playing
            || self.video.wake_ticks > 0
            || !self.pending.is_empty()
            || !self.preview_pending.is_empty();
        if !keep {
            self.running = false;
        }
        keep
    }

    fn drain_media(&mut self, cx: &mut Context<Self>) -> bool {
        let mut changed = false;
        loop {
            let received = match self.media_rx.try_recv() {
                Ok(message) => message,
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
            };
            if self.pending.get(&received.id) != Some(&received.request) {
                continue;
            }
            self.pending.remove(&received.id);
            match received.result {
                Ok(path) => {
                    self.errors.remove(&received.id);
                    self.paths.insert(received.id, path);
                }
                Err(error) => {
                    self.errors.insert(received.id, error);
                }
            }
            changed = true;
        }
        if changed {
            cx.notify();
        }
        changed
    }
}

impl Render for DetailView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.model.post_count();
        self.pager.set_count(count);

        let fallback = window.viewport_size();
        let measured = self.viewport.get();
        let width = if measured.size.width.as_f32() > 1.0 {
            measured.size.width.as_f32()
        } else {
            fallback.width.as_f32()
        };
        let height = if measured.size.height.as_f32() > 1.0 {
            measured.size.height.as_f32()
        } else {
            fallback.height.as_f32()
        };
        if self.width <= 0.0 || (self.width - width).abs() > 0.5 {
            self.width = width;
            self.pager.set_width(width);
        }
        self.height = height;
        self.pager.set_scale_factor(window.scale_factor());

        let current = self.pager.current().min(count.saturating_sub(1));
        let options: Vec<(usize, f32, Option<Post>)> = self
            .pager
            .slots()
            .map(|slot| (slot.index, slot.left, self.model.post_at(slot.index)))
            .collect();
        self.ensure_media(&options, window, cx);
        self.decode_media(&options, window, cx);
        self.ensure_previews(&options);
        self.decode_previews(&options, window, cx);

        let current_post = self.model.post_at(current);
        self.sync_video(current_post.as_ref(), window, cx);

        let mut slot_elements: Vec<AnyElement> = Vec::with_capacity(options.len());
        for (index, left, post) in &options {
            let Some(post) = post else { continue };
            let content = self.slot_content(post, *index == current, window, cx);
            slot_elements.push(
                div()
                    .absolute()
                    .left(px(left * self.width))
                    .top(px(0.0))
                    .w(px(self.width))
                    .h(px(self.height))
                    .overflow_hidden()
                    .child(content)
                    .into_any_element(),
            );
        }

        let measured_cell = Rc::clone(&self.viewport);
        let touch_view = cx.entity();
        let touch_canvas = canvas(
            move |bounds, window, _| {
                if measured_cell.replace(bounds).size != bounds.size {
                    // The first layout pass ran with the window fallback.
                    // Schedule one more frame so the pager and zoom use the
                    // real media-surface size.
                    window.request_animation_frame();
                }
            },
            move |bounds, (), window, _cx| {
                let view = touch_view.clone();
                window.on_mouse_event(move |event: &TouchDragEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    let _ = view.update(cx, |this, cx| {
                        this.on_touch_drag(event, bounds, window, cx);
                    });
                });
            },
        )
        .absolute()
        .inset_0()
        .size_full();

        let media = div()
            .id("detail-media")
            .absolute()
            .inset_0()
            .overflow_hidden()
            .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                this.on_media_click(event, window, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, _cx| {
                    this.on_mouse_down(event);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, window, cx| {
                    this.on_mouse_up(event, window, cx);
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                this.on_mouse_move(event, cx);
            }))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| {
                this.on_wheel(event, window, cx);
            }))
            .on_pinch(cx.listener(|this, event: &PinchEvent, window, cx| {
                this.on_pinch(event, window, cx);
            }))
            .child(touch_canvas)
            .children(slot_elements);

        let view = cx.entity();
        let mut root = div()
            .relative()
            .size_full()
            .text_color(rgb(0xf4f4f8))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.on_key(event, window, cx);
            }))
            .on_back_gesture(cx.listener(|this, event: &BackGestureEvent, window, cx| {
                if event.phase == BackGesturePhase::Committed {
                    this.back(window, cx);
                }
            }))
            .child(media);

        if count == 0 {
            root = root.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .child("No posts to show")
                    .child(chrome::chrome_button(
                        "detail-empty-back",
                        "Back",
                        false,
                        cx,
                        |this, window, cx| this.back(window, cx),
                    )),
            );
        }

        if self.chrome {
            root = root.child(self.chrome_layer(window, cx));
            if self.video_is_active() {
                root = root.child(self.video_chrome_layer(view.clone(), cx));
            }
        }

        if self.sheet_open {
            if let Some(post) = current_post.as_ref() {
                root = root.child(self.facts_sheet(post, cx));
            }
        }

        if self.needs_timer() {
            self.ensure_timer(window, cx);
        }

        root
    }
}
