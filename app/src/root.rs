//! Top-level application view: navigation, top bar, overlays.
//!
//! Owned by `gpui_kit::open_window`, which already mounts `component::Root`
//! around this view.

use std::sync::Arc;

use gpui::prelude::FluentBuilder;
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

pub struct AppRoot {
    model: Arc<AppModel>,
    search: Entity<InputState>,
    grid: Entity<GridView>,
    detail: Option<Entity<DetailView>>,
    settings: Option<Entity<SettingsView>>,
    page: Page,
    toast: Option<(String, std::time::Instant)>,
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
            },
        ));
        subs.push(cx.subscribe_in(&search, window, |this, state, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                let query = state.read(cx).value().to_string();
                this.submit_search(query, cx);
            }
        }));

        Self {
            model,
            search,
            grid,
            detail: None,
            settings: None,
            page: Page::Grid,
            toast: None,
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

    fn top_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let background = cx.theme().background;
        let foreground = cx.theme().foreground;
        let border = cx.theme().border;
        let primary = cx.theme().primary;
        let primary_foreground = cx.theme().primary_foreground;
        let secondary = cx.theme().secondary;
        let secondary_foreground = cx.theme().secondary_foreground;
        let mobile = gpui_kit::is_mobile();
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .bg(background)
            .border_b_1()
            .border_color(border)
            .child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::BOLD)
                    .text_color(foreground)
                    .child("leafbooru"),
            )
            .child(div().flex_1().min_w(px(160.)).child(Input::new(&self.search)))
            .child(
                div()
                    .id("search-button")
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
                    .child("Search"),
            )
            .child(
                div()
                    .id("settings-button")
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .bg(secondary)
                    .text_color(secondary_foreground)
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_settings(window, cx);
                    }))
                    .child("Settings"),
            )
            .when(mobile, |bar| bar.flex_col())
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
        let insets = window.insets().effective();
        let body: AnyElement = match (&self.page, &self.detail) {
            (Page::Detail, Some(detail)) => detail.clone().into_any_element(),
            _ => self.grid.clone().into_any_element(),
        };
        // The detail viewer is fullscreen: its own chrome replaces the search
        // bar. The sheet/toast hosts below still overlay it.
        let top_bar: Option<AnyElement> = if self.page == Page::Detail {
            None
        } else {
            Some(self.top_bar(cx).into_any_element())
        };
        let settings: AnyElement = self
            .settings
            .clone()
            .map(|view| view.into_any_element())
            .unwrap_or_else(|| div().into_any_element());
        div()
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
            }))
            .children(top_bar)
            .child(div().flex_1().min_h(px(0.)).child(body))
            .child(settings)
            .children(self.toast_layer())
    }
}
