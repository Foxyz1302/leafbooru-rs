//! Settings panel: source selection, credentials, video preferences, cache
//! and diagnostics.
//!
//! Persistence policy:
//! - Video settings (volume / mute / loop) are written to the shared
//!   [`AppModel::settings`] immediately; the file is debounced by 500 ms while
//!   the volume slider is dragged and written synchronously on release or on
//!   a mute/loop toggle.
//! - Account text edits are also debounced ~500 ms and written straight into
//!   the stored account, never touching the live credentials (so typing does
//!   not silently end a session). `Sign in` is the only path that calls
//!   [`AppModel::set_account`].
//! - Cache size walks happen on a capped `std::thread` and are polled from a
//!   foreground timer; the UI thread never blocks on the filesystem.
//!
//! This file owns the public controller. The sections live in child modules
//! and only reach into this state: `source_cards`, `credentials`,
//! `video_prefs` and `cache`.

mod cache;
mod credentials;
mod source_cards;
mod video_prefs;

use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::Duration;

use gpui::*;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme, Theme};
use leafbooru_core::config::{config_path, StoredSettings};

use crate::model::{AppModel, SourceChoice};

/// Shared debounce for both video and account persistence.
const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingsEvent {
    Close,
    SourceChanged(SourceChoice),
    SignedIn,
}

impl EventEmitter<SettingsEvent> for SettingsView {}

pub struct SettingsView {
    model: Arc<AppModel>,
    /// Locally selected source. `AppRoot` switches the model and closes this
    /// panel on `SourceChanged`, but the highlight follows the click until
    /// then.
    choice: SourceChoice,
    paste: Entity<InputState>,
    gelbooru_user: Entity<InputState>,
    gelbooru_key: Entity<InputState>,
    sankaku_user: Entity<InputState>,
    sankaku_key: Entity<InputState>,
    paste_hint: Option<(String, bool)>,
    auth_error: Option<String>,
    signing_in: bool,
    auth_rx: Option<Receiver<Result<(), String>>>,
    auth_task: Option<Task<()>>,
    volume: Entity<SliderState>,
    justified_height: Entity<SliderState>,
    tile_width: Entity<SliderState>,
    /// System bar insets: the scrim is full bleed, only the panel is inset.
    safe_top: f32,
    safe_bottom: f32,
    cache_size: Option<(u64, bool)>,
    cache_status: Option<String>,
    clearing: bool,
    clear_armed: bool,
    cache_rx: Option<Receiver<cache::CacheMsg>>,
    cache_task: Option<Task<()>>,
    /// Replaced (and therefore cancelled) on every debounce tick.
    save_task: Option<Task<()>>,
    account_save_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl SettingsView {
    /// System bar insets: the scrim is full bleed, the panel is not.
    pub(crate) fn set_safe_area(&mut self, top: f32, bottom: f32, cx: &mut Context<Self>) {
        if (self.safe_top - top).abs() < 0.5 && (self.safe_bottom - bottom).abs() < 0.5 {
            return;
        }
        self.safe_top = top;
        self.safe_bottom = bottom;
        cx.notify();
    }

    pub fn new(model: Arc<AppModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let settings = model
            .settings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let choice = model.choice();

        let paste = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Paste API URL or &api_key=…&user_id=…")
        });
        let gelbooru_user = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("User ID (numbers)")
                .default_value(settings.gelbooru.user.clone())
        });
        let gelbooru_key = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("API key")
                .masked(true)
                .default_value(settings.gelbooru.key.clone())
        });
        let sankaku_user = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("username or email")
                .default_value(settings.sankaku.user.clone())
        });
        let sankaku_key = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("password")
                .masked(true)
                .default_value(settings.sankaku.key.clone())
        });
        let volume = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(100.0)
                .step(1.0)
                .default_value(settings.video_volume.min(100) as f32)
        });

        let justified_height = cx.new(|_| {
            SliderState::new()
                .min(140.0)
                .max(360.0)
                .step(10.0)
                .default_value(settings.justified_row_height.clamp(140, 360) as f32)
        });
        let tile_width = cx.new(|_| {
            SliderState::new()
                .min(160.0)
                .max(420.0)
                .step(10.0)
                .default_value(settings.waterfall_tile_width.clamp(160, 420) as f32)
        });

        let mut this = Self {
            model,
            choice,
            paste,
            gelbooru_user,
            gelbooru_key,
            sankaku_user,
            sankaku_key,
            paste_hint: None,
            auth_error: None,
            signing_in: false,
            auth_rx: None,
            auth_task: None,
            volume,
            justified_height,
            tile_width,
            safe_top: 0.0,
            safe_bottom: 0.0,
            cache_size: None,
            cache_status: None,
            clearing: false,
            clear_armed: false,
            cache_rx: None,
            cache_task: None,
            save_task: None,
            account_save_task: None,
            _subscriptions: Vec::new(),
        };

        let mut subscriptions = this.credential_subscriptions(window, cx);
        subscriptions.extend(this.video_subscriptions(window, cx));
        subscriptions.extend(this.layout_subscriptions(window, cx));
        this._subscriptions = subscriptions;
        this.start_cache_scan(window, cx);
        this
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        // Flush anything the debounce has not written yet.
        self.capture_account(cx);
        self.model.persist_settings();
        self.clear_armed = false;
        cx.emit(SettingsEvent::Close);
    }

    fn layout_subscriptions(&self, window: &Window, cx: &mut Context<Self>) -> Vec<Subscription> {
        let mut subscriptions = Vec::new();
        subscriptions.push(cx.subscribe_in(
            &self.justified_height,
            window,
            |this, _state, event: &SliderEvent, _, cx| {
                let (value, released) = match event {
                    SliderEvent::Change(value) => (value, false),
                    SliderEvent::Release(value) => (value, true),
                };
                let height = value.start().round().clamp(140.0, 360.0) as u32;
                {
                    let mut settings = this
                        .model
                        .settings
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    settings.justified_row_height = height;
                }
                if released {
                    this.model.persist_settings();
                }
                cx.notify();
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &self.tile_width,
            window,
            |this, _state, event: &SliderEvent, _, cx| {
                let (value, released) = match event {
                    SliderEvent::Change(value) => (value, false),
                    SliderEvent::Release(value) => (value, true),
                };
                let width = value.start().round().clamp(160.0, 420.0) as u32;
                {
                    let mut settings = this
                        .model
                        .settings
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    settings.waterfall_tile_width = width;
                }
                if released {
                    this.model.persist_settings();
                }
                cx.notify();
            },
        ));
        subscriptions
    }

    fn diagnostics_section(
        &self,
        theme: &Theme,
        settings: &StoredSettings,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let justified = settings.grid_layout == "justified";
        let layout_switch = Switch::new("grid-layout")
            .checked(justified)
            .accessibility_label("Justified rows")
            .on_change(cx.listener(|this, checked: &bool, _, cx| {
                let checked = *checked;
                {
                    let mut settings = this
                        .model
                        .settings
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    settings.grid_layout = if checked { "justified" } else { "waterfall" }.to_owned();
                }
                this.model.persist_settings();
                cx.notify();
            }));
        let smooth_switch = Switch::new("smooth-scroll")
            .checked(settings.smooth_scroll)
            .accessibility_label("Smooth wheel scrolling")
            .on_change(cx.listener(|this, checked: &bool, _, cx| {
                let checked = *checked;
                {
                    let mut settings = this
                        .model
                        .settings
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    settings.smooth_scroll = checked;
                }
                this.model.persist_settings();
                cx.notify();
            }));
        let drag_switch = Switch::new("drag-scroll")
            .checked(settings.drag_scroll)
            .accessibility_label("Drag to scroll")
            .on_change(cx.listener(|this, checked: &bool, _, cx| {
                let checked = *checked;
                {
                    let mut settings = this
                        .model
                        .settings
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    settings.drag_scroll = checked;
                }
                this.model.persist_settings();
                cx.notify();
            }));
        let frosted_switch = Switch::new("frosted-tags")
            .checked(settings.frosted_tags)
            .accessibility_label("Frosted chips")
            .on_change(cx.listener(|this, checked: &bool, _, cx| {
                let checked = *checked;
                {
                    let mut settings = this
                        .model
                        .settings
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    settings.frosted_tags = checked;
                }
                this.model.persist_settings();
                cx.notify();
            }));
        let perf_hud = settings.perf_hud;
        let switch = Switch::new("perf-hud")
            .checked(perf_hud)
            .accessibility_label("Performance HUD")
            .on_change(cx.listener(|this, checked: &bool, _, cx| {
                let checked = *checked;
                {
                    let mut settings = this
                        .model
                        .settings
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    settings.perf_hud = checked;
                }
                this.model.persist_settings();
                cx.notify();
            }));

        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_heading("LAYOUT", theme.muted_foreground))
            .child(toggle_row(
                "Justified rows",
                "Full-width rows with equal heights (waterfall when off).",
                layout_switch,
                theme,
            ))
            .child(toggle_row(
                "Smooth wheel scrolling",
                "Ease mouse-wheel scrolling instead of applying it instantly.",
                smooth_switch,
                theme,
            ))
            .child(toggle_row(
                "Drag to scroll",
                "Hold left mouse button and drag the grid.",
                drag_switch,
                theme,
            ))
            .child(toggle_row(
                "Frosted chips",
                "Blur the thumbnail behind tag chips (no per-chip framebuffer cost).",
                frosted_switch,
                theme,
            ))
            .child(section_heading("SIZING", theme.muted_foreground))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .child(div().text_sm().child("Justified row height"))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(format!("{} px", settings.justified_row_height)),
                            ),
                    )
                    .child(Slider::new(&self.justified_height).w_full()),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .child(div().text_sm().child("Waterfall tile width"))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(format!("{} px", settings.waterfall_tile_width)),
                            ),
                    )
                    .child(Slider::new(&self.tile_width).w_full()),
            )
            .child(section_heading("DIAGNOSTICS", theme.muted_foreground))
            .child(toggle_row(
                "Performance HUD",
                "UI frame pacing, video mode and per-frame work.",
                switch,
                theme,
            ))
    }
}

impl Render for SettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let mobile = gpui_kit::is_mobile();
        let settings = self
            .model
            .settings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let horizontal = px(if mobile { 12. } else { 20. });

        let close_button = div()
            .id("settings-close")
            .flex()
            .items_center()
            .justify_center()
            .w(px(40.))
            .h(px(40.))
            .rounded_md()
            .bg(theme.secondary)
            .text_color(theme.secondary_foreground)
            .cursor_pointer()
            .hover(|style| style.bg(theme.secondary_hover))
            .child("×")
            .on_click(cx.listener(|this, _, _, cx| this.close(cx)));

        let header = div()
            .flex_none()
            .flex()
            .items_start()
            .justify_between()
            .gap_3()
            .px(horizontal)
            .pt_4()
            .pb_3()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_xl()
                            .font_weight(FontWeight::BOLD)
                            .text_color(theme.foreground)
                            .child("Settings"),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("Choose a source and sign in — changes save automatically."),
                    ),
            )
            .child(close_button);

        let content = div()
            .id("settings-content")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_4()
            .px(horizontal)
            .pb_4()
            .child(self.source_section(&theme, cx))
            .child(self.account_section(&theme, mobile, cx))
            .child(self.video_section(&theme, &settings, cx))
            .child(self.cache_section(&theme, cx))
            .child(self.diagnostics_section(&theme, &settings, cx));

        let footer = div()
            .flex_none()
            .px(horizontal)
            .py_3()
            .border_t_1()
            .border_color(theme.border)
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(format!(
                "Config: {} · credentials are stored in plain text (0600)",
                config_path().display()
            ));

        let panel = div()
            .id("settings-card")
            .flex()
            .flex_col()
            .w_full()
            .max_w(px(560.))
            .max_h(relative(0.82))
            .rounded_lg()
            .bg(theme.background)
            .border_1()
            .border_color(theme.border)
            .overflow_hidden()
            // Clicks inside the card must not reach the scrim's close handler.
            .on_click(cx.listener(|_, _, _, cx| {
                cx.stop_propagation();
            }))
            .child(header)
            .child(content)
            .child(footer);

        div()
            .id("settings-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            // Block hitboxes behind the modal (grid scroller, tiles).
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            // The scrim covers the whole window; only the panel keeps clear of
            // the system bars.
            .px(px(if mobile { 8. } else { 16. }))
            .pt(px(self.safe_top + if mobile { 8. } else { 16. }))
            .pb(px(self.safe_bottom + if mobile { 8. } else { 16. }))
            .bg(rgba(0x000000a0))
            .on_click(cx.listener(|this, _, _, cx| this.close(cx)))
            .child(panel)
    }
}

// ---- small element builders -----------------------------------------

fn section_heading(label: &'static str, color: Hsla) -> impl IntoElement {
    div()
        .text_xs()
        .font_weight(FontWeight::BOLD)
        .text_color(color)
        .child(label)
}

fn text_field(
    label: &'static str,
    input: &Entity<InputState>,
    label_color: Hsla,
) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .flex_1()
        .min_w(px(0.))
        .child(div().text_xs().text_color(label_color).child(label))
        .child(Input::new(input).w_full().min_h(px(40.)))
}

fn toggle_row(
    title: &'static str,
    description: &'static str,
    switch: impl IntoElement,
    theme: &Theme,
) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .min_h(px(44.))
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .flex_1()
                .min_w(px(0.))
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.foreground)
                        .child(title),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(description),
                ),
        )
        .child(switch)
}
