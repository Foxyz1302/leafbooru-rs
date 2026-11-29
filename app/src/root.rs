//! Top-level application view: navigation, top bar, overlays.
//!
//! Owned by `gpui_kit::open_window`, which already mounts `component::Root`
//! around this view.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::*;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::ActiveTheme;

use crate::detail_view::{DetailEvent, DetailView};
use crate::grid_view::{GridEvent, GridView};
use crate::model::{format_bytes, AppModel};
use crate::settings::{SettingsEvent, SettingsView};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Grid,
    Detail,
}

/// Frame-rate sampler for the diagnostics overlay.
///
/// The app is idle-driven: it renders when something changed, so the gap between
/// renders is often hundreds of milliseconds while nothing is animating. Counting
/// those as frame times made the HUD read "2 fps / 500 ms" on a still screen (and
/// on the viewer, which only redraws when the picture changes). Gaps longer than
/// `IDLE_GAP_MS` are treated as idle — they reset the window and are not recorded.
struct PerfHud {
    frames: u32,
    window_start: Instant,
    last_render: Instant,
    fps: f32,
    avg_ms: f32,
    worst_ms: f32,
    max_ms: f32,
    p95_ms: f32,
    /// Nothing has repainted recently: the numbers describe animation, not idle.
    idle: bool,
    /// Last ~120 frame gaps for the graph (milliseconds).
    history: Arc<Mutex<VecDeque<f32>>>,
}

impl PerfHud {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            frames: 0,
            window_start: now,
            last_render: now,
            fps: 0.0,
            avg_ms: 0.0,
            worst_ms: 0.0,
            max_ms: 0.0,
            p95_ms: 0.0,
            idle: true,
            history: Arc::new(Mutex::new(VecDeque::with_capacity(120))),
        }
    }

    /// Drop the history so a screen change does not mix the two.
    fn reset(&mut self) {
        self.frames = 0;
        self.window_start = Instant::now();
        self.worst_ms = 0.0;
        self.fps = 0.0;
        self.avg_ms = 0.0;
        self.p95_ms = 0.0;
        self.max_ms = 0.0;
        self.idle = true;
        if let Ok(mut history) = self.history.lock() {
            history.clear();
        }
    }

    fn frame(&mut self) {
        const IDLE_GAP_MS: f32 = 120.0;
        let now = Instant::now();
        let gap_ms = (now - self.last_render).as_secs_f32() * 1000.0;
        self.last_render = now;
        if gap_ms > IDLE_GAP_MS {
            // Not a frame time: the app simply had nothing to redraw.
            self.idle = true;
            self.frames = 0;
            self.window_start = now;
            self.worst_ms = 0.0;
            return;
        }
        self.idle = false;
        if gap_ms > self.worst_ms {
            self.worst_ms = gap_ms;
        }
        if let Ok(mut history) = self.history.lock() {
            history.push_back(gap_ms);
            while history.len() > 120 {
                history.pop_front();
            }
        }
        self.frames += 1;
        let elapsed = now - self.window_start;
        if elapsed >= Duration::from_millis(500) {
            let secs = elapsed.as_secs_f32();
            self.fps = self.frames as f32 / secs;
            self.avg_ms = secs * 1000.0 / self.frames.max(1) as f32;
            self.max_ms = self.worst_ms;
            self.p95_ms = {
                let mut samples: Vec<f32> = self
                    .history
                    .lock()
                    .map(|history| history.iter().copied().collect())
                    .unwrap_or_default();
                samples.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                let index = ((samples.len() as f32 * 0.95) as usize)
                    .min(samples.len().saturating_sub(1));
                samples.get(index).copied().unwrap_or(0.0)
            };
            self.frames = 0;
            self.window_start = now;
            self.worst_ms = 0.0;
        }
    }
}

pub struct AppRoot {
    pub(crate) model: Arc<AppModel>,
    pub(crate) search: Entity<InputState>,
    pub(crate) grid: Entity<GridView>,
    detail: Option<Entity<DetailView>>,
    settings: Option<Entity<SettingsView>>,
    pub(crate) page: Page,
    /// Page the HUD last sampled, so a screen change starts a fresh window.
    perf_page: Page,
    /// Frosted strip behind the app bar, sampled from the grid's tile images.
    pub(crate) bar_backdrop: Option<Arc<gpui::RenderImage>>,
    pub(crate) bar_backdrop_key: Option<(u64, i32, usize, u32)>,
    toast: Option<(String, std::time::Instant)>,
    perf: PerfHud,
    _perf_task: Task<()>,
    _subscriptions: Vec<Subscription>,
    detail_sub: Option<Subscription>,
    settings_sub: Option<Subscription>,
}

impl AppRoot {
    pub fn new(model: Arc<AppModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Search tags…")
                .default_value(model.query())
        });
        let grid = cx.new(|cx| GridView::new(Arc::clone(&model), window, cx));

        let mut subs = Vec::new();
        subs.push(cx.subscribe_in(
            &grid,
            window,
            |this, _, event: &GridEvent, window, cx| match event {
                GridEvent::OpenDetail(index) => this.open_detail(*index, window, cx),
                GridEvent::RequestSettings => this.open_settings(window, cx),
                GridEvent::Notify(message) => this.toast(message.clone(), cx),
                GridEvent::Search(query) => this.submit_search(query.clone(), cx),
            },
        ));
        // The app bar samples the grid for its frost, so it must repaint on
        // every grid notification — smooth scrolling notifies per frame.
        subs.push(cx.observe(&grid, |_this, _grid, cx| cx.notify()));
        subs.push(cx.subscribe_in(&search, window, |this, state, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                let query = state.read(cx).value().to_string();
                this.submit_search(query, cx);
            }
        }));

        // Keep the diagnostics overlay live while it is enabled. The timer is
        // 2 Hz and only repaints when the setting is on; otherwise the app
        // stays idle-driven.
        let perf_task = cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
            let keep = this
                .update(cx, |this, cx| {
                    let enabled = this
                        .model
                        .settings
                        .lock()
                        .map(|settings| settings.perf_hud)
                        .unwrap_or(false);
                    // Only while something is actually animating: the timer
                    // itself was repainting at 2 Hz and the HUD then measured
                    // those 500 ms gaps as frame times. A live video player is
                    // the exception: its stats change while the app-root frame
                    // graph is idle (frames are painted by the detail view),
                    // so keep the HUD refreshing at 2 Hz until it is closed.
                    // Those gaps are still > `IDLE_GAP_MS`, so the graph is
                    // unaffected.
                    let video_live =
                        this.page == Page::Detail && this.model.has_video_stats();
                    if enabled && (!this.perf.idle || video_live) {
                        cx.notify();
                    }
                    true
                })
                .unwrap_or(false);
            if !keep {
                break;
            }
        });

        Self {
            model,
            search,
            grid,
            detail: None,
            settings: None,
            page: Page::Grid,
            perf_page: Page::Grid,
            bar_backdrop: None,
            bar_backdrop_key: None,
            toast: None,
            perf: PerfHud::new(),
            _perf_task: perf_task,
            _subscriptions: subs,
            detail_sub: None,
            settings_sub: None,
        }
    }

    pub(crate) fn submit_search(&mut self, query: String, cx: &mut Context<Self>) {
        let query = query.trim().to_owned();
        self.grid.update(cx, |grid, cx| grid.search(query, cx));
        cx.notify();
    }

    fn open_detail(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let model = Arc::clone(&self.model);
        let detail = cx.new(|cx| DetailView::new(model, index, window, cx));
        let sub = cx.subscribe_in(
            &detail,
            window,
            |this, _, event: &DetailEvent, window, cx| match event {
                DetailEvent::Close => {
                    this.detail = None;
                    this.detail_sub = None;
                    this.page = Page::Grid;
                    this.focus_handle(cx).focus(window, cx);
                    cx.notify();
                }
                DetailEvent::IndexChanged(_) => {}
                DetailEvent::Search(query) => {
                    this.detail = None;
                    this.detail_sub = None;
                    this.page = Page::Grid;
                    this.search
                        .update(cx, |state, cx| state.set_value(query.clone(), window, cx));
                    this.submit_search(query.clone(), cx);
                }
            },
        );
        self.detail_sub = Some(sub);
        self.detail = Some(detail);
        self.page = Page::Detail;
        cx.notify();
    }

    pub(crate) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.is_some() {
            return;
        }
        let model = Arc::clone(&self.model);
        let view = cx.new(|cx| SettingsView::new(model, window, cx));
        let sub = cx.subscribe_in(
            &view,
            window,
            |this, _, event: &SettingsEvent, _, cx| match event {
                SettingsEvent::Close => {
                    this.settings = None;
                    cx.notify();
                }
                SettingsEvent::SourceChanged(choice) => {
                    let choice = *choice;
                    if let Err(err) = this.model.switch_source(choice) {
                        this.toast(err.to_string(), cx);
                    } else {
                        this.settings = None;
                        this.settings_sub = None;
                        let query = this.model.query();
                        this.grid.update(cx, |grid, cx| grid.search(query, cx));
                    }
                    cx.notify();
                }
                SettingsEvent::SignedIn => {
                    this.toast("Signed in", cx);
                }
            },
        );
        self.settings_sub = Some(sub);
        self.settings = Some(view);
        cx.notify();
    }

    fn toast(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.toast = Some((message.into(), std::time::Instant::now()));
        cx.notify();
    }

    fn focus_handle(&self, cx: &Context<Self>) -> FocusHandle {
        self.grid.read(cx).focus_handle(cx)
    }

    fn toast_layer(&self, bottom: Pixels) -> Option<impl IntoElement> {
        let (message, at) = self.toast.as_ref()?;
        if at.elapsed() > std::time::Duration::from_secs(3) {
            return None;
        }
        Some(
            div()
                .absolute()
                .bottom(bottom)
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .px_4()
                        .py_2()
                        .rounded_lg()
                        .bg(gpui::black())
                        .text_color(gpui::white())
                        .child(message.clone()),
                ),
        )
    }
}

impl Render for AppRoot {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.page != self.perf_page {
            self.perf_page = self.page;
            self.perf.reset();
        }
        self.perf.frame();
        let insets = window.insets().effective();
        let hud_enabled = self
            .model
            .settings
            .lock()
            .map(|settings| settings.perf_hud)
            .unwrap_or(false);
        let hud = hud_enabled.then(|| {
            let history = Arc::clone(&self.perf.history);
            let graph = canvas(
                |bounds, _window, _cx| bounds,
                move |bounds, _state, window, _cx| {
                    let Ok(history) = history.lock() else {
                        return;
                    };
                    let width = bounds.size.width.as_f32();
                    let height = bounds.size.height.as_f32();
                    if width <= 0.0 || height <= 0.0 {
                        return;
                    }
                    // 60 fps and 30 fps reference lines on a 40 ms scale.
                    for (ms, color) in [(16.7f32, 0x4ade8055u32), (33.3, 0xef444455)] {
                        let y = bounds.origin.y
                            + px(height * (1.0 - (ms / 40.0).clamp(0.0, 1.0)));
                        window.paint_quad(fill(
                            Bounds::new(point(bounds.origin.x, y), size(bounds.size.width, px(1.))),
                            rgba(color),
                        ));
                    }
                    let count = history.len().max(1) as f32;
                    let bar_width = width / count;
                    for (index, ms) in history.iter().enumerate() {
                        let fraction = (ms / 40.0).clamp(0.0, 1.0);
                        let bar_height = (height * fraction).max(0.5);
                        let x = bounds.origin.x + px(index as f32 * bar_width);
                        let y = bounds.origin.y + bounds.size.height - px(bar_height);
                        let color = if *ms <= 16.7 {
                            rgba(0x4ade80cc)
                        } else if *ms <= 33.3 {
                            rgba(0xfacc15cc)
                        } else {
                            rgba(0xef4444cc)
                        };
                        window.paint_quad(fill(
                            Bounds::new(
                                point(x, y),
                                size(px((bar_width - 0.5).max(0.5)), px(bar_height)),
                            ),
                            color,
                        ));
                    }
                },
            )
            .size_full();
            // Live video stats, when a player is open. Filled by the detail
            // view via `AppModel::set_video_stats` (see the TODO there); the
            // block is absent wherever no player has published a snapshot.
            // Gated on the detail page so a closed viewer cannot leave stale
            // numbers on the grid.
            let video_stats = if self.page == Page::Detail {
                self.model.video_stats()
            } else {
                None
            };
            let video_block: Option<AnyElement> = video_stats.map(|stats| {
                let fps = match stats.effective_fps() {
                    Some(fps) => format!("{fps:>5.1} fps"),
                    None => "-- fps".to_owned(),
                };
                let resolution = if stats.width > 0 && stats.height > 0 {
                    format!("  {}x{}", stats.width, stats.height)
                } else {
                    String::new()
                };
                let codec = stats.codec.as_deref().unwrap_or("codec ?");
                let codec_line = match stats.pixel_format.as_deref() {
                    Some(pixel) if !pixel.is_empty() => format!("{codec} · {pixel}"),
                    _ => codec.to_owned(),
                };
                let decoder = if stats.is_hardware_decoding() {
                    format!("hw {}", stats.hwdec.as_deref().unwrap_or("?"))
                } else {
                    "sw".to_owned()
                };
                let mut decoder_line = format!(
                    "{decoder} · drop {}+{}",
                    stats.frame_drops, stats.decoder_drops
                );
                if let Some(bitrate) = stats.bitrate {
                    decoder_line.push_str(&format!(" · {:.1} Mb/s", bitrate / 1_000_000.0));
                }
                let cache_line = {
                    let mut line = String::new();
                    if let Some(secs) = stats.cache_ahead_secs.filter(|secs| *secs > 0.0) {
                        line.push_str(&format!("cache {secs:.1}s"));
                    }
                    if let Some(percent) = stats.cache_percent {
                        if !line.is_empty() {
                            line.push(' ');
                        }
                        line.push_str(&format!("{percent}%"));
                    }
                    if stats.buffering {
                        if !line.is_empty() {
                            line.push_str(" · ");
                        }
                        line.push_str("buffering");
                    }
                    (!line.is_empty()).then_some(line)
                };
                let mut block = div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .text_xs()
                    .text_color(gpui::rgb(0xbfe3ff))
                    .child(format!("video {fps}{resolution}"))
                    .child(codec_line)
                    .child(decoder_line);
                // Where the frame time goes: the worker does decode + swscale,
                // the UI thread only uploads. A spike means one of them is the
                // wall, and which one decides between a software and a zero-copy
                // path.
                if let (Some(render), Some(upload)) = (stats.render_ms, stats.upload_ms) {
                    block = block.child(format!("frame {render:.1} ms · upload {upload:.1} ms"));
                }
                if let Some(line) = cache_line {
                    block = block.child(line);
                }
                block.into_any_element()
            });
            // Thumbnail throughput, on the grid page only: the detail viewer
            // does not run the thumbnail pool and must not show stale numbers.
            let thumb_block: Option<AnyElement> = if self.page == Page::Grid {
                let stats = self.model.thumb_stats();
                (stats.completed > 0 || stats.pending > 0).then(|| {
                    let block = div()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .text_xs()
                        .text_color(gpui::rgb(0xe6d9b8))
                        .child(format!(
                            "thumbs {} · {}",
                            stats.completed,
                            format_bytes(stats.bytes)
                        ));
                    let mut second = format!("{:.0} ms avg", stats.avg_ms);
                    if stats.pending > 0 {
                        second.push_str(&format!(" · {} queued", stats.pending));
                    }
                    block.child(second).into_any_element()
                })
            } else {
                None
            };
            div()
                .absolute()
                .top(insets.top
                    + px(crate::top_bar::BAR_HEIGHT
                        + crate::top_bar::BAR_MARGIN
                        + 8.0))
                .right_2()
                .w(px(210.))
                .flex()
                .flex_col()
                .gap_1()
                .p_2()
                .rounded_md()
                .bg(gpui::rgba(0x000000c8))
                .border_1()
                .border_color(gpui::rgba(0xffffff1a))
                .child(div().h(px(56.)).w_full().child(graph))
                .child(
                    div()
                        .text_xs()
                        .text_color(gpui::rgb(0xd8f5d0))
                        .child(if self.perf.idle {
                            "idle · nothing animating".to_owned()
                        } else {
                            format!(
                                "{:>5.1} fps   avg {:>4.1} ms",
                                self.perf.fps, self.perf.avg_ms
                            )
                        }),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(gpui::rgb(0xa8d8b0))
                        .child(format!(
                            "p95 {:>4.1}   max {:>4.1} ms",
                            self.perf.p95_ms, self.perf.max_ms
                        )),
                )
                .children(video_block)
                .children(thumb_block)
        });
        {
            use std::sync::atomic::{AtomicBool, Ordering};
            static ONCE: AtomicBool = AtomicBool::new(false);
            if !ONCE.swap(true, Ordering::Relaxed) {
                log::debug!(
                    "app insets top={:?} bottom={:?} left={:?} right={:?} mobile={} viewport={:?}",
                    insets.top, insets.bottom, insets.left, insets.right,
                    gpui_kit::is_mobile(), window.viewport_size()
                );
            }
        }
        // Android draws edge to edge; the bars are handed to the page views so
        // the content can run under them while keeping the first/last rows clear.
        self.grid.update(cx, |grid, cx| {
            grid.set_safe_area(insets.top.as_f32(), insets.bottom.as_f32(), cx);
        });
        if let Some(detail) = self.detail.clone() {
            detail.update(cx, |detail, cx| {
                detail.set_safe_area(insets.top.as_f32(), insets.bottom.as_f32(), cx);
            });
        }
        if let Some(settings) = self.settings.clone() {
            settings.update(cx, |settings, cx| {
                settings.set_safe_area(insets.top.as_f32(), insets.bottom.as_f32(), cx);
            });
        }
        let body: AnyElement = match (&self.page, &self.detail) {
            (Page::Detail, Some(detail)) => detail.clone().into_any_element(),
            _ => self.grid.clone().into_any_element(),
        };
        // The app bar floats over the content: title, status, search, settings
        // and (on a client-decorated window) the titlebar buttons in one row.
        // On the detail page it follows the viewer's chrome, so hiding the
        // chrome gives the artwork the whole window.
        // The detail viewer is not the app shell: it carries its own row, so a
        // full-width bar over artwork would be chrome for chrome's sake.
        let bar_visible = self.page != Page::Detail;
        if !bar_visible {
            // Release the frost while the bar is away.
            if let Some(previous) = self.bar_backdrop.take() {
                let _ = window.drop_image(previous);
            }
            self.bar_backdrop_key = None;
        }
        let top_bar = bar_visible.then(|| self.top_bar(window, insets, cx));
        // Modal layer, painted in the main tree last so it sits above the page,
        // the HUD and the toast. It must not be a `deferred` draw: on Android a
        // deferred draw that owns this scrollable panel painted its rows twice,
        // the stale copy and the fresh one at slightly different safe-area
        // offsets (the deferred mount was the only structural difference from
        // the inline, absolute detail sheet, which paints correctly). While it
        // is up, the app bar is mounted inline just before it rather than
        // deferred, so the bar still shows (dimmed) under the scrim and no
        // deferred draw can land on top of the modal.
        let settings_open = self.settings.is_some();
        let settings: Option<AnyElement> = self
            .settings
            .clone()
            .map(|view| view.into_any_element());
        let (bar_inline, bar_deferred): (Option<AnyElement>, Option<AnyElement>) =
            if settings_open {
                (top_bar.map(|bar| bar.into_any_element()), None)
            } else {
                (
                    None,
                    top_bar.map(deferred).map(|bar| bar.into_any_element()),
                )
            };
        // Client-side decorations: the window is an alpha surface, so this
        // rounded background *is* the window shape. Nothing else may paint the
        // corners: the grid clips its scroll container, and the detail paints
        // its ambient fill rounded.
        #[cfg(target_os = "linux")]
        let window_radius = px(crate::top_bar::WINDOW_RADIUS);
        #[cfg(not(target_os = "linux"))]
        let window_radius = px(0.);
        let root = div()
            .id("app-root")
            .size_full()
            .rounded(window_radius)
            .bg(cx.theme().background)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                // Android: the soft keyboard's search key and hardware Enter both
                // arrive as Return through the JNI host, and the input's Enter
                // binding does not fire there — submit from the root instead.
                if cfg!(target_os = "android") && event.keystroke.key == "enter" {
                    let query = this.search.read(cx).value().to_string();
                    this.submit_search(query, cx);
                    return;
                }
                // Fallback for Back/Escape when the focused view did not consume
                // it (Android Back arrives as Escape through the JNI host).
                if event.keystroke.key != "escape" {
                    return;
                }
                if this.settings.is_some() {
                    this.settings = None;
                    this.settings_sub = None;
                    cx.notify();
                } else if this.detail.is_some() {
                    this.detail = None;
                    this.detail_sub = None;
                    this.page = Page::Grid;
                    cx.notify();
                }
            }));
        let root = root
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .child(body),
            )
            .children(hud)
            .children(self.toast_layer(insets.bottom + px(16.)))
            // While the settings modal is up the bar is painted here, under the
            // scrim; otherwise it stays deferred so no grid paint can land on
            // the glass.
            .children(bar_inline)
            .children(settings)
            .children(bar_deferred);
        // The component's window frame: shadow, rounded clip and the resize
        // band, plus `set_client_corner_radii` so the compositor treats the
        // corners as transparent. It passes through unchanged on server
        // decorations.
        gpui_kit::component::window_border()
            // No shadow gutter: the surface is the window. A gutter only shows
            // the desktop through the shadow, which reads as a fat frame.
            .shadow_size(px(0.))
            .child(root)
            .into_any_element()
    }
}
