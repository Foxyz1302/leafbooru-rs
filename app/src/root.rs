//! Top-level application view: navigation, top bar, overlays.
//!
//! Owned by `gpui_kit::open_window`, which already mounts `component::Root`
//! around this view.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::*;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::ActiveTheme;

use crate::detail_view::{DetailEvent, DetailView};
use crate::grid_view::{GridEvent, GridView};
use crate::model::AppModel;
use crate::settings::{SettingsEvent, SettingsView};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Grid,
    Detail,
}

/// Frame-rate sampler for the diagnostics overlay. Counts renders over a
/// 500 ms window; `worst_ms` is the longest gap seen in that window.
struct PerfHud {
    frames: u32,
    window_start: Instant,
    last_render: Instant,
    fps: f32,
    avg_ms: f32,
    worst_ms: f32,
    max_ms: f32,
    p95_ms: f32,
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
            history: Arc::new(Mutex::new(VecDeque::with_capacity(120))),
        }
    }

    fn frame(&mut self) {
        let now = Instant::now();
        let gap_ms = (now - self.last_render).as_secs_f32() * 1000.0;
        self.last_render = now;
        if gap_ms > self.worst_ms && gap_ms < 1000.0 {
            self.worst_ms = gap_ms;
        }
        if gap_ms < 1000.0 {
            let mut history = self.history.lock().unwrap_or_else(|e| e.into_inner());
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
    model: Arc<AppModel>,
    search: Entity<InputState>,
    grid: Entity<GridView>,
    detail: Option<Entity<DetailView>>,
    settings: Option<Entity<SettingsView>>,
    page: Page,
    toast: Option<(String, std::time::Instant)>,
    perf: PerfHud,
    _perf_task: Task<()>,
    /// Floating search bar visible state (hidden while scrolling down).
    bar_visible: bool,
    last_scroll_offset: f32,
    /// Blurred strip of the content behind the search pill.
    pill_backdrop: Option<Arc<RenderImage>>,
    pill_backdrop_key: Option<(u64, i32, usize, u32)>,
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
                GridEvent::Scrolled { offset } => {
                    // Only hide after real downward travel; a startup/layout
                    // event near the top must never remove the search UI.
                    let near_top = *offset < 64.0;
                    let scrolled_down = *offset > this.last_scroll_offset + 4.0;
                    let scrolled_up = *offset < this.last_scroll_offset - 4.0;
                    this.last_scroll_offset = *offset;
                    let next = if near_top || scrolled_up {
                        true
                    } else if scrolled_down {
                        false
                    } else {
                        this.bar_visible
                    };
                    if next != this.bar_visible {
                        this.bar_visible = next;
                        cx.notify();
                    } else if next {
                        cx.notify();
                    }
                }
            },
        ));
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
                    if enabled {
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
            toast: None,
            perf: PerfHud::new(),
            _perf_task: perf_task,
            bar_visible: true,
            last_scroll_offset: 0.0,
            pill_backdrop: None,
            pill_backdrop_key: None,
            _subscriptions: subs,
            detail_sub: None,
            settings_sub: None,
        }
    }

    fn submit_search(&mut self, query: String, cx: &mut Context<Self>) {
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

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    #[allow(dead_code)]
    fn top_bar(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let background = cx.theme().background;
        let foreground = cx.theme().foreground;
        let border = cx.theme().border;
        let primary = cx.theme().primary;
        let primary_foreground = cx.theme().primary_foreground;
        let secondary = cx.theme().secondary;
        let secondary_foreground = cx.theme().secondary_foreground;
        let mobile = gpui_kit::is_mobile();

        let brand = div()
            .px_2()
            .text_size(px(13.))
            .font_weight(FontWeight::BOLD)
            .text_color(foreground)
            .child("leafbooru")
            .into_any_element();
        let search_button = div()
            .id("search-button")
            .flex_none()
            .px_3()
            .py_1()
            .rounded_md()
            .bg(primary)
            .text_color(primary_foreground)
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| {
                let query = this.search.read(cx).value().to_string();
                this.submit_search(query, cx);
            }))
            .child("Search")
            .into_any_element();
        let settings_button = div()
            .id("settings-button")
            .flex_none()
            .px_3()
            .py_1()
            .rounded_md()
            .bg(secondary)
            .text_color(secondary_foreground)
            .cursor_pointer()
            .on_click(cx.listener(|this, _, window, cx| {
                this.open_settings(window, cx);
            }))
            .child("Settings")
            .into_any_element();
        let search = div()
            .flex_1()
            .min_w(px(180.))
            .child(Input::new(&self.search))
            .into_any_element();

        let mut bar = div()
            .id("app-bar")
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .h(px(44.))
            .bg(background)
            .border_b_1()
            .border_color(border);
        if mobile {
            bar = bar.flex_wrap().py_1();
        }
        #[cfg(target_os = "linux")]
        {
            if crate::titlebar::is_client(window) {
                // The app bar doubles as the window titlebar on Linux CSD:
                // brand and a spacer are drag areas, window controls sit on
                // the right. This reclaims the separate 32 px titlebar row.
                bar = bar
                    .child(crate::titlebar::drag_area(
                        cx,
                        "bar-brand",
                        false,
                        44.0,
                        brand,
                    ))
                    .child(search)
                    .child(search_button)
                    .child(settings_button)
                    .child(crate::titlebar::drag_area(
                        cx,
                        "bar-drag",
                        true,
                        44.0,
                        div().into_any_element(),
                    ))
                    .child(crate::titlebar::window_controls(
                        window,
                        window.is_maximized(),
                    ));
            } else {
                bar = bar
                    .child(brand)
                    .child(search)
                    .child(search_button)
                    .child(settings_button);
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            bar = bar
                .child(brand)
                .child(search)
                .child(search_button)
                .child(settings_button);
        }
        bar.into_any_element()
    }

    /// Centred floating search bar. It overlays the grid, so hiding it gives
    /// the content its space back; it reappears on scroll-up or at the top.
    fn search_pill(&self, pill_width: f32, pill_height: f32, cx: &mut Context<Self>) -> AnyElement {
        let foreground = cx.theme().foreground;
        let primary = cx.theme().primary;
        let primary_foreground = cx.theme().primary_foreground;
        let secondary = cx.theme().secondary;
        let secondary_foreground = cx.theme().secondary_foreground;
        let search = Input::new(&self.search)
            .appearance(false)
            .bordered(false);
        let backdrop = self.pill_backdrop.clone();
        let has_backdrop = backdrop.is_some();
        let backdrop_canvas = backdrop.map(|image| {
            canvas(
                |bounds, _window, _cx| bounds,
                move |bounds, _state, window, _cx| {
                    let _ = window.paint_image(
                        bounds,
                        bounds,
                        Corners::default(),
                        image.clone(),
                        0,
                        false,
                    );
                },
            )
            .absolute()
            .inset_0()
            .into_any_element()
        });

        let mut pill = div()
            .id("search-pill")
            .occlude()
            .flex()
            .items_center()
            .gap_2()
            .w(px(pill_width))
            .h(px(pill_height))
            .px_3()
            .rounded_full()
            .overflow_hidden()
            .border_1()
            .border_color(rgba(0xffffff33))
            .text_color(foreground);
        if !has_backdrop {
            // Pre-first-thumbnail fallback: a still pseudo-glass surface.
            pill = pill.bg(linear_gradient(
                180.0,
                linear_color_stop(rgba(0x24242ff2), 0.0),
                linear_color_stop(rgba(0x121218f2), 1.0),
            ));
        }
        pill = pill.children(backdrop_canvas);
        if has_backdrop {
            // Readability tint over the live blurred strip + a soft top sheen.
            pill = pill
                .child(div().absolute().inset_0().bg(rgba(0x0b0b12a8)))
                .child(
                    div().absolute().inset_0().bg(linear_gradient(
                        180.0,
                        linear_color_stop(rgba(0xffffff1f), 0.0),
                        linear_color_stop(rgba(0xffffff00), 0.6),
                    )),
                );
        }
        pill
            .child(
                div()
                    .absolute()
                    .top(px(1.))
                    .left(px(18.))
                    .right(px(18.))
                    .h(px(1.))
                    .bg(rgba(0xffffff40)),
            )
            .child(div().flex_1().min_w(px(120.)).child(search))
            .child(
                div()
                    .id("search-button")
                    .flex_none()
                    .px_3()
                    .py_1()
                    .rounded_full()
                    .bg(primary)
                    .text_color(primary_foreground)
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        let query = this.search.read(cx).value().to_string();
                        this.submit_search(query, cx);
                    }))
                    .child("Search"),
            )
            .child(
                div()
                    .id("settings-button")
                    .flex_none()
                    .px_3()
                    .py_1()
                    .rounded_full()
                    .bg(secondary)
                    .text_color(secondary_foreground)
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_settings(window, cx);
                    }))
                    .child("Settings"),
            )
            .into_any_element()
    }

    fn toast_layer(&self) -> Option<impl IntoElement> {
        let (message, at) = self.toast.as_ref()?;
        if at.elapsed() > std::time::Duration::from_secs(3) {
            return None;
        }
        Some(
            div()
                .absolute()
                .bottom_4()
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
        self.perf.frame();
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
            div()
                .absolute()
                .top_2()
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
                        .child(format!(
                            "{:>5.1} fps   avg {:>4.1} ms",
                            self.perf.fps, self.perf.avg_ms
                        )),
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
        });
        let insets = window.insets().effective();
        let body: AnyElement = match (&self.page, &self.detail) {
            (Page::Detail, Some(detail)) => detail.clone().into_any_element(),
            _ => self.grid.clone().into_any_element(),
        };
        // Linux CSD keeps its slim window-chrome strip (brand/drag/controls);
        // the search bar floats over the content instead of taking a row.
        let chrome: Option<AnyElement> = {
            #[cfg(target_os = "linux")]
            {
                Some(crate::titlebar::compact_bar(window, cx))
            }
            #[cfg(not(target_os = "linux"))]
            {
                None
            }
        };
        let body_width = window.viewport_size().width.as_f32()
            - (insets.left.as_f32() + insets.right.as_f32());
        let pill_width = (body_width * 0.94).min(620.0).max(240.0);
        let pill_height = 46.0;
        let pill_visible = self.page == Page::Grid
            && (self.bar_visible || self.model.post_count() == 0);
        if pill_visible {
            // A content-owned backdrop: composite the tile images under the
            // pill into a small strip and blur it. Recompute only when the
            // content (generation, ~8 px of scroll, count) changes.
            let key = {
                let (generation, offset_key, count) = self.grid.read(cx).backdrop_key(cx);
                (generation, offset_key, count, (pill_width / 4.0) as u32)
            };
            if self.pill_backdrop_key != Some(key) {
                self.pill_backdrop_key = Some(key);
                let pill_x = ((body_width - pill_width) * 0.5).max(0.0);
                let rect = Bounds::new(
                    point(px(pill_x), px(10.)),
                    size(px(pill_width), px(pill_height)),
                );
                const OUT_W: u32 = 256;
                const OUT_H: u32 = 20;
                let pixels = self.grid.read(cx).sample_backdrop(rect, OUT_W, OUT_H, cx);
                let next = pixels
                    .and_then(|rgba| image::RgbaImage::from_raw(OUT_W, OUT_H, rgba))
                    .map(|buffer| {
                        Arc::new(RenderImage::new(smallvec::SmallVec::from_vec(vec![
                            image::Frame::new(buffer),
                        ])))
                    });
                if let Some(previous) = self.pill_backdrop.take() {
                    let _ = window.drop_image(previous);
                }
                self.pill_backdrop = next;
            }
        } else {
            if let Some(previous) = self.pill_backdrop.take() {
                let _ = window.drop_image(previous);
            }
            self.pill_backdrop_key = None;
        }
        let pill: Option<AnyElement> = pill_visible
            .then(|| self.search_pill(pill_width, pill_height, cx));
        let bar_reveal: Option<AnyElement> = (!self.bar_visible
            && self.page == Page::Grid)
            .then(|| {
                div()
                    .id("bar-reveal")
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(6.))
                    .on_mouse_move(cx.listener(|this, _, _, cx| {
                        this.bar_visible = true;
                        cx.notify();
                    }))
                    .into_any_element()
            });
        let settings: AnyElement = self
            .settings
            .clone()
            .map(|view| view.into_any_element())
            .unwrap_or_else(|| div().into_any_element());
        // Desktop Linux draws its own window chrome; the content fills the rest
        // and the search pill overlays it.
        let root = div()
            .id("app-root")
            .size_full()
            .flex()
            .flex_col()
            .bg(cx.theme().background)
            .pt(insets.top)
            .pb(insets.bottom)
            .pl(insets.left)
            .pr(insets.right)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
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
            .children(chrome)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.))
                    .child(body)
                    .children(pill)
                    .children(bar_reveal),
            )
            .child(settings)
            .children(hud)
            .children(self.toast_layer());
        // Invisible resize strips are the last overlay so they win hit-testing;
        // they leave the HUD/toast/controls above them untouched.
        #[cfg(target_os = "linux")]
        let root = root.child(crate::titlebar::resize_edge_zones(window));
        root
    }
}
