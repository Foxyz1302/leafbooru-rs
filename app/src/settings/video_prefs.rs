//! Video preferences: volume slider, mute/loop switches and their debounce.

use std::sync::Arc;

use gpui::*;
use gpui_kit::component::slider::{Slider, SliderEvent};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::Theme;
use leafbooru_core::config::StoredSettings;

use super::{section_heading, toggle_row, SettingsView, SAVE_DEBOUNCE};

impl SettingsView {
    pub(super) fn video_subscriptions(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<Subscription> {
        let mut subscriptions = Vec::new();
        subscriptions.push(cx.subscribe_in(
            &self.volume,
            window,
            |this, _state, event: &SliderEvent, window, cx| {
                this.on_volume_event(event, window, cx);
            },
        ));
        subscriptions
    }

    fn on_volume_event(
        &mut self,
        event: &SliderEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let (value, released) = match event {
            SliderEvent::Change(value) => (value, false),
            SliderEvent::Release(value) => (value, true),
        };
        let percent = value.start().round().clamp(0.0, 100.0) as u8;
        {
            let mut settings = self
                .model
                .settings
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            settings.video_volume = percent;
        }
        if released {
            self.save_task = None;
            self.model.persist_settings();
        } else {
            self.schedule_save(window, cx);
        }
        cx.notify();
    }

    fn schedule_save(&mut self, window: &Window, cx: &mut Context<Self>) {
        let model = Arc::clone(&self.model);
        self.save_task = Some(cx.spawn_in(window, async move |_this, cx| {
            cx.background_executor().timer(SAVE_DEBOUNCE).await;
            model.persist_settings();
        }));
    }

    pub(super) fn video_section(
        &self,
        theme: &Theme,
        settings: &StoredSettings,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let volume = settings.video_volume.min(100);
        let muted = settings.video_muted;
        let looping = settings.video_loop;

        let mute_switch = Switch::new("video-muted")
            .checked(muted)
            .accessibility_label("Mute")
            .on_change(cx.listener(|this, checked: &bool, _, cx| {
                let checked = *checked;
                {
                    let mut settings = this
                        .model
                        .settings
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    settings.video_muted = checked;
                }
                this.model.persist_settings();
                cx.notify();
            }));

        let loop_switch = Switch::new("video-loop")
            .checked(looping)
            .accessibility_label("Loop")
            .on_change(cx.listener(|this, checked: &bool, _, cx| {
                let checked = *checked;
                {
                    let mut settings = this
                        .model
                        .settings
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    settings.video_loop = checked;
                }
                this.model.persist_settings();
                cx.notify();
            }));

        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(section_heading("VIDEO", theme.muted_foreground))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(theme.foreground)
                                    .child("Volume"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(format!("{volume}%")),
                            ),
                    )
                    .child(Slider::new(&self.volume).w_full()),
            )
            .child(toggle_row(
                "Mute",
                "Silence media playback.",
                mute_switch,
                theme,
            ))
            .child(toggle_row(
                "Loop",
                "Restart video clips when they end.",
                loop_switch,
                theme,
            ))
    }
}
