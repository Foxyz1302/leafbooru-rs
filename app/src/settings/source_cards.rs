//! Source selection cards.

use gpui::*;
use gpui_kit::component::Theme;

use crate::model::SourceChoice;

use super::{section_heading, SettingsEvent, SettingsView};

impl SettingsView {
    pub(super) fn source_section(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let mut section = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_heading("SOURCE", theme.muted_foreground));

        for choice in [
            SourceChoice::Fixture,
            SourceChoice::Gelbooru,
            SourceChoice::Sankaku,
        ] {
            let selected = self.choice == choice;
            let bg = if selected {
                theme.secondary
            } else {
                theme.muted
            };
            let hover_bg = if selected {
                theme.secondary
            } else {
                theme.secondary_hover
            };
            let border = if selected {
                theme.primary
            } else {
                theme.border
            };
            let desc_color = if selected {
                theme.foreground
            } else {
                theme.muted_foreground
            };

            section = section.child(
                div()
                    .id(format!("source-card-{}", choice.label()))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px_3()
                    .py_2()
                    .min_h(px(52.))
                    .rounded_md()
                    .bg(bg)
                    .border_1()
                    .border_color(border)
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover_bg))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::BOLD)
                            .text_color(theme.foreground)
                            .child(choice.label()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(desc_color)
                            .child(choice.description()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.choice != choice {
                            this.choice = choice;
                            this.auth_error = None;
                            cx.notify();
                            // `AppRoot` switches the source and closes this
                            // panel on success.
                            cx.emit(SettingsEvent::SourceChanged(choice));
                        }
                    })),
            );
        }
        section
    }
}
