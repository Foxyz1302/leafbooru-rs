//! Gelbooru grid for the Android spike.
//!
//! Mirrors the desktop shell's threading contract: the blocking HTTP source
//! runs on a worker thread, thumbnails are fetched there too, and the UI only
//! polls a channel. No network call happens in `render`.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{
    Context, IntoElement, ObjectFit, Render, ScrollHandle, Task, Window, div, img, prelude::*, px,
    rgb,
};
use leafbooru_core::{
    AppState, BooruKind, BooruSource, DiskCache, HttpBooru, Post, PostId, SourceCredentials,
    load_settings,
};

/// Safe-area top inset in logical pixels, published from Java.
pub static INSET_TOP: AtomicI32 = AtomicI32::new(0);
/// Safe-area bottom inset in logical pixels, published from Java.
pub static INSET_BOTTOM: AtomicI32 = AtomicI32::new(0);

/// The query the user asked to test with. Verified against the API: Gelbooru
/// returns `count: 0` for `age:<1month` and for `order:random` (Gold-only),
/// while `sort:date:desc` gives the newest general posts.
const QUERY: &str = "rating:general sort:date:desc";
/// Temporary A/B switch for fps measurements.
const USE_IMAGES: bool = true;
const COLUMNS: usize = 2;
const GAP: f32 = 8.0;

enum GridMsg {
    Posts(Vec<Post>),
    Thumb(PostId, PathBuf),
    ThumbFailed(PostId),
    Status(String),
}

#[derive(Default)]
struct Data {
    posts: Vec<Post>,
    thumbs: HashMap<PostId, PathBuf>,
    failed: HashSet<PostId>,
    status: Option<String>,
}

pub struct LeafApp {
    data: Arc<Mutex<Data>>,
    rx: Receiver<GridMsg>,
    scroll: ScrollHandle,
    poll: Option<Task<()>>,
    poll_active: bool,
    /// Rough UI frame counter (renders per second), shown in the header while
    /// the spike is being tuned.
    frames: u32,
    fps_started: Instant,
    fps: u32,
    last_render: Instant,
    frame_ms_sum: f64,
}

impl LeafApp {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let data = Arc::new(Mutex::new(Data::default()));
        let (tx, rx) = mpsc::channel();
        let worker_data = Arc::clone(&data);
        std::thread::spawn(move || load_page(worker_data, tx));

        let mut app = Self {
            data,
            rx,
            scroll: ScrollHandle::new(),
            poll: None,
            poll_active: false,
            frames: 0,
            fps_started: Instant::now(),
            fps: 0,
            last_render: Instant::now(),
            frame_ms_sum: 0.0,
        };
        app.schedule_poll(cx);
        app
    }

    fn schedule_poll(&mut self, cx: &mut Context<Self>) {
        if self.poll_active {
            return;
        }
        self.poll_active = true;
        self.poll = Some(cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(50))
                        .await;
                    let keep = this
                        .update(cx, |this, cx| this.poll_results(cx))
                        .unwrap_or(false);
                    if !keep {
                        break;
                    }
                }
            },
        ));
    }

    fn poll_results(&mut self, cx: &mut Context<Self>) -> bool {
        let mut changed = false;
        loop {
            match self.rx.try_recv() {
                Ok(GridMsg::Posts(posts)) => {
                    if let Ok(mut data) = self.data.lock() {
                        data.posts = posts;
                    }
                    changed = true;
                }
                Ok(GridMsg::Thumb(id, path)) => {
                    if let Ok(mut data) = self.data.lock() {
                        data.thumbs.insert(id, path);
                    }
                    changed = true;
                }
                Ok(GridMsg::ThumbFailed(id)) => {
                    if let Ok(mut data) = self.data.lock() {
                        data.failed.insert(id);
                    }
                    changed = true;
                }
                Ok(GridMsg::Status(message)) => {
                    if let Ok(mut data) = self.data.lock() {
                        data.status = Some(message);
                    }
                    changed = true;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.poll_active = false;
                    if changed {
                        cx.notify();
                    }
                    return false;
                }
            }
        }
        if changed {
            cx.notify();
        }
        true
    }
}

fn load_page(data: Arc<Mutex<Data>>, tx: mpsc::Sender<GridMsg>) {
    let status = |message: String| {
        if let Ok(mut data) = data.lock() {
            data.status = Some(message.clone());
        }
        let _ = tx.send(GridMsg::Status(message));
    };

    let settings = load_settings();
    let credentials = Arc::new(Mutex::new(SourceCredentials {
        user: settings.gelbooru.user.clone(),
        key: settings.gelbooru.key.clone(),
        logged_in: false,
    }));
    if settings.gelbooru.key.trim().is_empty() {
        status("No Gelbooru credentials: copy config.json into the app files dir".into());
        return;
    }

    let cache_dir = std::env::var_os("LEAFBOORU_CACHE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("leafbooru-android-cache"));
    let cache = match DiskCache::new(&cache_dir) {
        Ok(cache) => cache,
        Err(err) => {
            status(format!("cache: {err}"));
            return;
        }
    };

    let http = match HttpBooru::new(BooruKind::Gelbooru, credentials) {
        Ok(http) => Arc::new(http),
        Err(err) => {
            status(format!("client: {err}"));
            return;
        }
    };
    let source: Arc<dyn BooruSource> = http;
    let mut state = AppState::new(source, cache);

    match state.search(QUERY) {
        Ok(()) => {}
        Err(err) => {
            status(format!("search: {err}"));
            return;
        }
    }
    let posts = state.posts().to_vec();
    if posts.is_empty() {
        status(format!("no results for {QUERY}"));
    }
    let _ = tx.send(GridMsg::Posts(posts.clone()));

    for post in posts {
        match state.thumbnail_path(post.id) {
            Ok(path) => {
                let _ = tx.send(GridMsg::Thumb(post.id, path));
            }
            Err(_) => {
                let _ = tx.send(GridMsg::ThumbFailed(post.id));
            }
        }
    }
}

impl Render for LeafApp {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        self.frames += 1;
        let now = Instant::now();
        let delta = now.duration_since(self.last_render);
        self.last_render = now;
        if delta < Duration::from_millis(500) {
            self.frame_ms_sum += delta.as_secs_f64() * 1000.0;
        }
        if self.fps_started.elapsed() >= Duration::from_secs(2) {
            self.fps = self.frames / 2;
            let avg_ms = if self.frames > 0 {
                self.frame_ms_sum / f64::from(self.frames)
            } else {
                0.0
            };
            self.frames = 0;
            self.frame_ms_sum = 0.0;
            self.fps_started = Instant::now();
            log::info!(
                "ui fps={} avg_frame={:.1}ms scroll_y={:.1} active={} viewport={:?}",
                self.fps,
                avg_ms,
                self.scroll.offset().y.as_f32(),
                window.is_window_active(),
                window.viewport_size()
            );
        }

        let top = INSET_TOP.load(Ordering::Relaxed).max(0) as f32;
        let bottom = INSET_BOTTOM.load(Ordering::Relaxed).max(0) as f32;

        let (posts, thumbs, failed, status) = {
            let data = self.data.lock().ok();
            data.as_deref()
                .map(|data| {
                    (
                        data.posts.clone(),
                        data.thumbs.clone(),
                        data.failed.clone(),
                        data.status.clone(),
                    )
                })
                .unwrap_or_default()
        };
        let total = posts.len();

        let viewport = window.viewport_size().width.as_f32();
        let tile_width = ((viewport - GAP * (COLUMNS as f32 + 1.0)) / COLUMNS as f32).max(64.0);

        let tiles = posts.into_iter().map(|post| {
            let aspect = if post.width == 0 {
                1.0
            } else {
                post.height as f32 / post.width as f32
            };
            let tile_height = (tile_width * aspect).clamp(80.0, tile_width * 2.5);
            let path = thumbs.get(&post.id).cloned();
            let is_failed = failed.contains(&post.id);

            let body: gpui::AnyElement = match path {
                Some(path) if USE_IMAGES => img(path)
                    .w_full()
                    .h_full()
                    .object_fit(ObjectFit::Cover)
                    .into_any_element(),
                None if is_failed => div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_sm()
                    .text_color(rgb(0x777777))
                    .child("no preview")
                    .into_any_element(),
                _ => div()
                    .size_full()
                    .bg(rgb(0x1c1c22))
                    .into_any_element(),
            };

            div()
                .w(px(tile_width))
                .h(px(tile_height))
                .rounded_lg()
                .overflow_hidden()
                .bg(rgb(0x1c1c22))
                .child(body)
                .into_any_element()
        });

        let header = match status {
            Some(status) => format!("Gelbooru · {status}"),
            None => format!("Gelbooru · {total} posts · {} fps", self.fps),
        };

        div()
            .size_full()
            .bg(rgb(0x121216))
            .text_color(rgb(0xe8e8ea))
            .flex()
            .flex_col()
            .pt(px(top))
            .pb(px(bottom))
            .child(
                div()
                    .px_3()
                    .py_2()
                    .text_sm()
                    .text_color(rgb(0x9a9aa4))
                    .child(header),
            )
            .child(
                div()
                    .id("grid-scroll")
                    .flex_1()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(GAP))
                            .px(px(GAP))
                            .pb(px(GAP))
                            .children(tiles),
                    ),
            )
    }
}
