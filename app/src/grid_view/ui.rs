//! Grid rendering: status bar, tile surface, and the paging footer. This file
//! only builds elements; all state changes happen in the poll tick.

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};

use super::{GridEvent, GridView};

#[derive(Clone, Copy, PartialEq, Eq)]
enum FooterAction {
    None,
    Settings,
    Retry,
}

impl GridView {
    fn footer(&self) -> (String, FooterAction, bool) {
        if self.more_loading {
            ("Loading more…".to_owned(), FooterAction::None, false)
        } else if self.guest_capped {
            (
                "Guest limit · 200 posts · Sign in".to_owned(),
                FooterAction::Settings,
                true,
            )
        } else if self.more_error.is_some() {
            (
                "Could not load more · Retry".to_owned(),
                FooterAction::Retry,
                true,
            )
        } else if self.model.has_more() {
            ("Scroll for more".to_owned(), FooterAction::None, false)
        } else {
            (
                format!("End of results · {} posts", self.model.post_count()),
                FooterAction::None,
                false,
            )
        }
    }
}

impl Render for GridView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_layout(cx);
        self.sync_scroll(cx);
        self.sync_grid_sizing(cx);
        self.sync_frosted(cx);
        let theme = cx.theme().clone();
        let count = self.model.post_count();
        let muted = theme.muted_foreground;

        let status_bar = h_flex()
            .flex_none()
            .px_3()
            .py_1()
            .gap_2()
            .bg(theme.background)
            .border_b_1()
            .border_color(theme.border)
            .text_sm()
            .text_color(muted)
            .child(self.status.clone())
            .when(self.searching && count == 0, |row| row.child(Spinner::new()));

        let body: AnyElement = if count > 0 {
            self.grid.clone().into_any_element()
        } else if self.searching {
            v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .gap_2()
                .text_color(muted)
                .child(Spinner::new())
                .child("Searching…")
                .into_any_element()
        } else if let Some(err) = self.search_error.clone() {
            v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .gap_2()
                .text_color(theme.danger)
                .child(err)
                .child(
                    div()
                        .id("grid-retry-search")
                        .px_3()
                        .py_1()
                        .rounded_md()
                        .bg(theme.secondary)
                        .text_color(theme.secondary_foreground)
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            let query = this.query.clone();
                            this.search(query, cx);
                        }))
                        .child("Retry"),
                )
                .into_any_element()
        } else {
            v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .text_color(muted)
                .child(self.status.clone())
                .into_any_element()
        };

        let (footer_text, footer_action, footer_danger) = self.footer();
        let footer: AnyElement = if footer_text.is_empty() {
            div().into_any_element()
        } else {
            let mut row = h_flex()
                .id("grid-footer")
                .flex_none()
                .px_3()
                .py_2()
                .justify_center()
                .gap_2()
                .bg(theme.background)
                .border_t_1()
                .border_color(theme.border)
                .text_sm()
                .text_color(if footer_danger {
                    theme.danger
                } else {
                    muted
                });
            if self.more_loading {
                row = row.child(Spinner::new());
            }
            row = row.child(footer_text);
            if footer_action != FooterAction::None {
                row = row.cursor_pointer().on_click(cx.listener(
                    move |this, _, _, cx| match footer_action {
                        FooterAction::Settings => cx.emit(GridEvent::RequestSettings),
                        FooterAction::Retry => {
                            this.more_error = None;
                            this.request_more(cx);
                        }
                        FooterAction::None => {}
                    },
                ));
            }
            row.into_any_element()
        };

        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(status_bar)
            .child(div().flex_1().min_h(px(0.)).child(body))
            .child(footer)
    }
}
