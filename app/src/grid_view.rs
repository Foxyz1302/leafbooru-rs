//! Search + thumbnail grid view. Owns the retained `WaterfallGrid`, the
//! thumbnail worker pool, keyset auto-paging and the Sankaku guest cap.
//!
//! All network/disk work happens on workers; the view generation-guards every
//! async result against `AppModel::search_gen()` and only touches the grid
//! from a 50 ms poll tick (never from `render`).

#[cfg(target_os = "android")]
pub(crate) mod avif;
mod items;
mod thumbs;
mod ui;
mod workers;

#[cfg(target_os = "android")]
pub use avif::set_avif_transcoder;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

use gpui::*;
use leaf_widgets::{GridEvent as GridWidgetEvent, GridLayoutMode, WaterfallGrid};

use leafbooru_core::models::SearchQuery;

use crate::model::{AppModel, SourceChoice};

use workers::{
    friendly_more_error, spawn_thumbnail_pool, MoreJob, SearchJob, ThumbQueue, ThumbResult,
};

/// Largest tile side, matching the retired shell's waterfall layout.
const MAX_TILE_EXTENT: f32 = 280.0;
const SPACING: f32 = 6.0;
/// Gutter between the window edges and the tile columns.
const GUTTER: f32 = 12.0;
const THUMB_WORKERS: usize = 4;
const TICK_MS: u64 = 50;
/// Extra tiles requested on each side of the visible band.
const BAND_PREFETCH: usize = 8;
/// How many tiles at the top to start fetching right after a search.
const INITIAL_BAND: usize = 40;
/// Cap on per-tick channel draining so one busy channel cannot stall a frame.
const MAX_DRAIN: usize = 64;

#[derive(Clone, Debug)]
pub enum GridEvent {
    /// Open the fullscreen detail viewer at this post index.
    OpenDetail(usize),
    /// The user asked for the settings panel.
    RequestSettings,
    /// A transient message for the root toast.
    Notify(String),
    /// The floating pill submitted a search.
    Search(String),
}

impl EventEmitter<GridEvent> for GridView {}

/// One-click action offered next to the app bar's status text.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BarAction {
    /// Open the settings panel (also the sign-in flow).
    Settings,
    /// Retry the failed "load more" request.
    Retry,
}

/// What the floating app bar shows about the grid: a short status string, an
/// optional action, and whether a request is in flight.
#[derive(Clone, Debug)]
pub struct BarStatus {
    pub text: String,
    pub action: Option<(String, BarAction)>,
    pub danger: bool,
    pub busy: bool,
}

pub struct GridView {
    model: Arc<AppModel>,
    grid: Entity<WaterfallGrid>,
    focus: FocusHandle,
    /// Kept for the root's contract; the widget owns the real scroll state.
    scroll: ScrollHandle,
    _subscriptions: Vec<Subscription>,

    status: String,
    query: String,
    current_gen: u64,
    search_error: Option<String>,
    searching: bool,

    more_loading: bool,
    more_error: Option<String>,
    guest_capped: bool,

    search_job: Option<SearchJob>,
    more_job: Option<MoreJob>,

    thumb_queue: Arc<ThumbQueue>,
    thumb_rx: Receiver<ThumbResult>,
    thumb_pending: HashSet<u64>,
    thumb_paths: HashMap<u64, PathBuf>,
    thumb_failed: HashSet<u64>,
    last_thumb_error: Option<String>,

    poll_task: Option<Task<()>>,
    poll_running: bool,
    layout: GridLayoutMode,
    /// System bar insets: the content runs under the bars, the scroll content
    /// carries them as first/last-row padding.
    safe_top: f32,
    safe_bottom: f32,
    smooth_scroll: bool,
    drag_scroll: bool,
    frosted: bool,
    /// Startup silent sign-in with stored credentials.
    auth_rx: Option<Receiver<Result<(), String>>>,
    /// Query to run once the startup sign-in finishes (restored session).
    startup_query: Option<String>,
}

/// The layout preference stored in settings.
fn layout_preference(model: &AppModel) -> GridLayoutMode {
    let justified = model
        .settings
        .lock()
        .map(|settings| settings.grid_layout == "justified")
        .unwrap_or(false);
    if justified {
        GridLayoutMode::Justified
    } else {
        GridLayoutMode::Waterfall
    }
}

impl Drop for GridView {
    fn drop(&mut self) {
        // Wake the pool so its threads exit with the view.
        self.thumb_queue.close();
    }
}

/// The desktop scroll preferences stored in settings.
fn scroll_preferences(model: &AppModel) -> (bool, bool) {
    let settings = model.settings.lock().unwrap_or_else(|e| e.into_inner());
    (settings.smooth_scroll, settings.drag_scroll)
}

fn frosted_preference(model: &AppModel) -> bool {
    model
        .settings
        .lock()
        .map(|settings| settings.frosted_tags)
        .unwrap_or(true)
}

/// Grid sizing preferences: (justified target, justified max, waterfall width).
fn grid_sizing_preference(model: &AppModel) -> (f32, f32, f32) {
    let settings = model.settings.lock().unwrap_or_else(|e| e.into_inner());
    let target = settings.justified_row_height.clamp(140, 360) as f32;
    let max = (target * 1.45).min(420.0);
    let width = settings.waterfall_tile_width.clamp(160, 420) as f32;
    (target, max, width)
}

impl GridView {
    pub fn new(model: Arc<AppModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let grid = cx.new(|cx| WaterfallGrid::new(MAX_TILE_EXTENT, SPACING, cx));
        let thumb_queue = ThumbQueue::new();
        let thumb_rx = spawn_thumbnail_pool(Arc::clone(&model), Arc::clone(&thumb_queue));

        let focus = cx.focus_handle();
        let mut subscriptions = Vec::new();
        subscriptions.push(cx.observe(&grid, |_this, _grid, cx| {
            // Re-render the grid view whenever the widget notifies so the
            // floating pill's backdrop follows smooth scrolling per frame.
            cx.notify();
        }));
        subscriptions.push(cx.subscribe_in(
            &grid,
            window,
            |this, _grid, event: &GridWidgetEvent, window, cx| match event {
                GridWidgetEvent::TileClicked(index) => {
                    cx.emit(GridEvent::OpenDetail(*index));
                }
                GridWidgetEvent::VisibleRangeChanged { first, last } => {
                    this.request_thumb_band(*first, *last, window, cx);
                }
                GridWidgetEvent::NearEnd => this.request_more(cx),
                GridWidgetEvent::Scrolled { .. } => {
                    // Keep the pill's live backdrop in step with every step of
                    // smooth scrolling (the grid notifies per animation frame).
                    cx.notify();
                }
            },
        ));

        let choice = model.choice();
        let query = model.query();
        let layout = layout_preference(&model);
        let (smooth_scroll, drag_scroll) = scroll_preferences(&model);
        let frosted = frosted_preference(&model);
        let mut view = Self {
            model,
            grid,
            focus,
            scroll: ScrollHandle::new(),
            _subscriptions: subscriptions,
            status: String::new(),
            query,
            current_gen: 0,
            search_error: None,
            searching: false,
            more_loading: false,
            more_error: None,
            guest_capped: false,
            search_job: None,
            more_job: None,
            thumb_queue,
            thumb_rx,
            thumb_pending: HashSet::new(),
            thumb_paths: HashMap::new(),
            thumb_failed: HashSet::new(),
            last_thumb_error: None,
            poll_task: None,
            poll_running: false,
            layout,
            safe_top: 0.0,
            safe_bottom: 0.0,
            smooth_scroll,
            drag_scroll,
            frosted,
            auth_rx: None,
            startup_query: None,
        };
        view.current_gen = view.model.search_gen();
        // Apply the stored layout to the widget now. `sync_layout` only reacts
        // to *changes*, so without this a restored "justified" setting stayed
        // waterfall until the user toggled the switch twice.
        let startup_layout = view.layout;
        view.grid
            .update(cx, |grid, cx| grid.set_layout_mode(startup_layout, cx));
        let smooth = view.smooth_scroll;
        let drag = view.drag_scroll;
        view.grid.update(cx, |grid, cx| {
            grid.set_scroll_options(smooth, drag, cx);
            // Reserve the app bar's space inside the scroll content so the first
            // row is not hidden under it at rest (Flutter's sliver-header
            // behaviour); scrolled content still passes under the bar.
            grid.set_top_inset(crate::top_bar::BAR_SPACE, cx);
            grid.set_content_padding(GUTTER, cx);
        });

        let remembered = view.model.query();
        match choice {
            SourceChoice::Fixture => {
                // Fixtures are local; seed the grid like the retired shell.
                view.status = "synthetic fixtures · offline".to_owned();
                view.search(remembered, cx);
            }
            _ if view.model.has_stored_account() => {
                // Restore the saved session silently, then run the remembered
                // search (or leave the grid ready when there is none).
                let (tx, rx) = mpsc::channel();
                let model = Arc::clone(&view.model);
                std::thread::spawn(move || {
                    let _ = tx.send(model.authenticate());
                });
                view.auth_rx = Some(rx);
                view.startup_query = (!remembered.is_empty()).then_some(remembered);
                view.status = format!("Signing in to {}…", choice.label());
                view.ensure_poll(cx);
            }
            _ => {
                if remembered.is_empty() {
                    view.status = format!("{} selected · sign in, then search", choice.label());
                } else {
                    view.search(remembered, cx);
                }
            }
        }
        view
    }

    // ----------------------------------------------------------------- search

    pub fn search(&mut self, query: String, cx: &mut Context<Self>) {
        let query = query.trim().to_owned();
        self.model.remember_query(&query);
        let choice = self.model.choice();
        let initial = match choice {
            SourceChoice::Sankaku => 1,
            _ => 0,
        };
        let limit = self.model.page_size();

        let generation = self.model.begin_search(&query);
        self.current_gen = generation;
        self.query = query.clone();
        self.searching = true;
        self.search_error = None;
        self.more_loading = false;
        self.more_error = None;
        self.guest_capped = false;
        self.search_job = None;
        self.more_job = None;
        self.thumb_pending.clear();
        self.thumb_paths.clear();
        self.thumb_failed.clear();
        self.last_thumb_error = None;
        self.scroll.set_offset(point(px(0.), px(0.)));
        self.status = format!("Searching {} for “{query}”…", choice.label());

        self.grid.update(cx, |grid, cx| grid.clear(cx));

        let source = self.model.source();
        let (tx, rx) = mpsc::channel();
        self.search_job = Some(SearchJob { rx });
        let worker_query = query.clone();
        std::thread::spawn(move || {
            let q = SearchQuery::new(worker_query.clone())
                .with_page(initial)
                .with_limit(limit);
            let result = source.search(&q).map_err(|err| err.to_string());
            let _ = tx.send((generation, worker_query, result));
        });

        self.ensure_poll(cx);
        cx.notify();
    }

    fn poll_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(job) = self.search_job.take() else {
            return;
        };
        match job.rx.try_recv() {
            Ok((generation, query, result)) => {
                // A newer search owns `searching`/`status`; drop stale work.
                if generation != self.model.search_gen() || generation != self.current_gen {
                    return;
                }
                self.searching = false;
                let source = self.model.choice().label();
                match result {
                    Ok(page) => {
                        let count = page.posts.len();
                        let page_no = page.page;
                        if !self.model.apply_page(generation, query.clone(), page) {
                            return;
                        }
                        self.sync_items(cx);
                        self.status = if count == 0 {
                            format!("No safe posts · {source} · “{query}”")
                        } else {
                            format!(
                                "{count} posts · {source} · page {} · “{query}”",
                                page_no + 1
                            )
                        };
                        let now = self.model.post_count();
                        if now > 0 {
                            self.grid.update(cx, |grid, cx| grid.scroll_to_index(0, cx));
                            let last = now.min(INITIAL_BAND).saturating_sub(1);
                            self.request_thumb_band(0, last, window, cx);
                        }
                    }
                    Err(err) => {
                        let message = format!("Search failed · {source}: {err}");
                        self.status = message.clone();
                        self.search_error = Some(message);
                    }
                }
                cx.notify();
            }
            Err(TryRecvError::Empty) => {
                self.search_job = Some(job);
            }
            Err(TryRecvError::Disconnected) => {
                self.searching = false;
                let message = "Search failed · the request worker stopped".to_owned();
                self.status = message.clone();
                self.search_error = Some(message);
                cx.notify();
            }
        }
    }

    // ------------------------------------------------------------ auto-paging

    fn request_more(&mut self, cx: &mut Context<Self>) {
        if self.more_loading || self.searching || self.more_error.is_some() {
            return;
        }
        if self.guest_capped || self.model.at_guest_limit() {
            let newly_capped = !self.guest_capped;
            self.guest_capped = true;
            if newly_capped {
                self.status =
                    "Guest browsing limit reached · sign in to keep browsing".to_owned();
                cx.emit(GridEvent::Notify(
                    "Guest limit reached · sign in to keep browsing".to_owned(),
                ));
                cx.notify();
            }
            return;
        }
        let Some(query) = self.model.next_page_query() else {
            return;
        };
        let generation = self.model.search_gen();
        if generation != self.current_gen {
            return;
        }
        let source = self.model.source();
        let (tx, rx) = mpsc::channel();
        self.more_job = Some(MoreJob { rx });
        self.more_loading = true;
        self.status = format!(
            "Loading more · {} · “{}”",
            self.model.choice().label(),
            self.query
        );
        std::thread::spawn(move || {
            let result = source.search(&query).map_err(|err| err.to_string());
            let _ = tx.send((generation, result));
        });
        self.ensure_poll(cx);
        cx.notify();
    }

    fn poll_more(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(job) = self.more_job.take() else {
            return;
        };
        match job.rx.try_recv() {
            Ok((generation, result)) => {
                if generation != self.model.search_gen() || generation != self.current_gen {
                    return;
                }
                self.more_loading = false;
                match result {
                    Ok(page) => {
                        self.more_error = None;
                        let page_no = page.page;
                        let Some(appended) = self.model.apply_more(generation, page) else {
                            return;
                        };
                        self.sync_items(cx);
                        let count = self.model.post_count();
                        self.status = format!(
                            "{count} posts · {} · page {} · “{}”",
                            self.model.choice().label(),
                            page_no + 1,
                            self.query
                        );
                        if appended > 0 {
                            let first = count.saturating_sub(appended + BAND_PREFETCH);
                            let last = count.saturating_sub(1);
                            self.request_thumb_band(first, last, window, cx);
                        }
                        if self.model.at_guest_limit() {
                            self.guest_capped = true;
                            self.status =
                                "Guest browsing limit reached · sign in to keep browsing"
                                    .to_owned();
                        }
                        cx.notify();
                    }
                    Err(err) => {
                        let message = friendly_more_error(&err);
                        self.more_error = Some(message.clone());
                        self.status = message;
                        cx.notify();
                    }
                }
            }
            Err(TryRecvError::Empty) => {
                self.more_job = Some(job);
            }
            Err(TryRecvError::Disconnected) => {
                self.more_loading = false;
            }
        }
    }

    // ----------------------------------------------------------- poll plumbing

    /// Start the 50 ms poll loop if it is not already running. Every worker
    /// result (search, paging, thumbnails) is delivered through this tick, so
    /// `render` never does more than build elements.
    fn ensure_poll(&mut self, cx: &mut Context<Self>) {        if self.poll_running {
            return;
        }
        self.poll_running = true;
        self.poll_task = Some(cx.spawn(async move |this, cx| {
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
            let _ = this.update(cx, |this, _cx| this.poll_running = false);
        }));
    }

    /// Apply a layout preference changed in Settings without a new search.
    pub(super) fn sync_layout(&mut self, cx: &mut Context<Self>) {
        let preference = layout_preference(&self.model);
        if preference != self.layout {
            self.layout = preference;
            self.grid
                .update(cx, |grid, cx| grid.set_layout_mode(preference, cx));
        }
    }

    /// Poll the startup sign-in worker. Returns true while it is still running.
    fn poll_auth(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(rx) = self.auth_rx.take() else {
            return false;
        };
        match rx.try_recv() {
            Ok(Ok(())) => {
                self.status = format!("Signed in · {}", self.model.choice().label());
                if let Some(query) = self.startup_query.take() {
                    self.search(query, cx);
                } else {
                    cx.notify();
                }
                false
            }
            Ok(Err(err)) => {
                self.status = format!(
                    "Not signed in · {} · {err}",
                    self.model.choice().label()
                );
                if let Some(query) = self.startup_query.take() {
                    // Search anonymously rather than leaving the grid empty.
                    self.search(query, cx);
                } else {
                    cx.notify();
                }
                false
            }
            Err(TryRecvError::Empty) => {
                self.auth_rx = Some(rx);
                true
            }
            Err(TryRecvError::Disconnected) => false,
        }
    }

    /// Apply a scroll-feel preference changed in Settings.
    pub(super) fn sync_scroll(&mut self, cx: &mut Context<Self>) {
        let (smooth, drag) = scroll_preferences(&self.model);
        if smooth != self.smooth_scroll || drag != self.drag_scroll {
            self.smooth_scroll = smooth;
            self.drag_scroll = drag;
            self.grid
                .update(cx, |grid, cx| grid.set_scroll_options(smooth, drag, cx));
        }
    }

    /// Apply size preferences without a relayout storm: the widget setters are
    /// no-ops when the value did not change.
    pub(super) fn sync_grid_sizing(&mut self, cx: &mut Context<Self>) {
        let (target, max, width) = grid_sizing_preference(&self.model);
        self.grid.update(cx, |grid, cx| {
            grid.set_justified_targets(target, max);
            grid.set_max_tile_extent(width);
            let _ = cx;
        });
    }

    /// System bar insets (Android). The grid draws edge to edge; the bars are
    /// honoured inside the scroll content, like a sliver header/footer.
    pub fn set_safe_area(&mut self, top: f32, bottom: f32, cx: &mut Context<Self>) {
        if (self.safe_top - top).abs() < 0.5 && (self.safe_bottom - bottom).abs() < 0.5 {
            return;
        }
        self.safe_top = top;
        self.safe_bottom = bottom;
        self.grid.update(cx, |grid, cx| {
            grid.set_top_inset(crate::top_bar::BAR_SPACE + top, cx);
            grid.set_bottom_inset(bottom, cx);
        });
    }

    /// Apply a frosted-chips preference changed in Settings.
    pub(super) fn sync_frosted(&mut self, cx: &mut Context<Self>) {
        let frosted = frosted_preference(&self.model);
        if frosted != self.frosted {
            self.frosted = frosted;
            self.grid.update(cx, |grid, cx| grid.set_frosted(frosted, cx));
        }
    }

    /// Scroll offset of the tile surface, in px from the content top. The app
    /// bar keys its frosted backdrop on this.
    pub fn scroll_offset(&self, cx: &App) -> f32 {
        self.grid.read(cx).scroll_offset()
    }

    /// Composite the tile images behind `rect` (grid-viewport coordinates)
    /// into a small blurred RGBA strip for the floating app bar.
    pub fn sample_backdrop(
        &self,
        rect: Bounds<Pixels>,
        width: u32,
        height: u32,
        blur_radius: u32,
        cx: &App,
    ) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        let sampled = self
            .grid
            .read(cx)
            .sample_backdrop(rect, width, height, blur_radius, &mut out);
        sampled.then_some(out)
    }

    /// Short, single-line summary for the app bar — the paging footer this
    /// replaced had a whole row; the bar only gets a section.
    pub fn bar_status(&self) -> BarStatus {
        if let Some(error) = self.more_error.as_deref() {
            return BarStatus {
                text: error.to_owned(),
                action: Some(("Retry".to_owned(), BarAction::Retry)),
                danger: true,
                busy: false,
            };
        }
        if self.guest_capped {
            return BarStatus {
                text: format!("Guest limit · {} posts", self.model.post_count()),
                action: Some(("Sign in".to_owned(), BarAction::Settings)),
                danger: true,
                busy: false,
            };
        }
        if self.searching {
            return BarStatus {
                text: "Searching…".to_owned(),
                action: None,
                danger: false,
                busy: true,
            };
        }
        let mut text = format!(
            "{} · {} posts",
            self.model.choice().label(),
            self.model.post_count()
        );
        if !self.query.is_empty() {
            text.push_str(" · “");
            text.push_str(&self.query);
            text.push('”');
        }
        BarStatus {
            text,
            action: None,
            danger: false,
            busy: self.more_loading,
        }
    }

    /// Perform the app bar's status action.
    pub fn bar_action(&mut self, action: BarAction, cx: &mut Context<Self>) {
        match action {
            BarAction::Settings => cx.emit(GridEvent::RequestSettings),
            BarAction::Retry => {
                self.more_error = None;
                self.request_more(cx);
            }
        }
    }

    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let auth_pending = self.poll_auth(cx);
        self.poll_search(window, cx);
        self.poll_more(window, cx);
        self.poll_thumbs(window, cx);
        auth_pending
            || self.search_job.is_some()
            || self.more_job.is_some()
            || !self.thumb_pending.is_empty()
    }

    // ------------------------------------------------------------- contract

    pub fn scroll_handle(&self) -> ScrollHandle {
        self.scroll.clone()
    }

    /// Root passes its own `Context<AppRoot>` here; `&App` accepts both that
    /// (via `Deref`) and the literal `Context<GridView>`.
    pub fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}
