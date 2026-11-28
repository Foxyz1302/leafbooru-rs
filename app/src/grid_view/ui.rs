//! Grid rendering: status bar, tile surface, and the paging footer. This file
//! only builds elements; all state changes happen in the poll tick.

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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_layout(cx);
        self.sync_scroll(cx);
        self.sync_grid_sizing(cx);
        self.sync_frosted(cx);
        let theme = cx.theme().clone();
        let count = self.model.post_count();
        let muted = theme.muted_foreground;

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
        // Status and paging state share the footer: the top row is now the
        // floating search pill's space, so a second bar there would overlap it.
        let status = self.status.clone();
        let mut right = h_flex()
            .flex_none()
            .items_center()
            .gap_2()
            .text_color(if footer_danger { theme.danger } else { muted });
        if self.more_loading {
            right = right.child(Spinner::new());
        }
        if footer_action != FooterAction::None {
            let label = footer_text.clone();
            right = right.child(
                h_flex()
                    .id("grid-footer-action")
                    .cursor_pointer()
                    .on_click(cx.listener(
                        move |this, _, _, cx| match footer_action {
                            FooterAction::Settings => cx.emit(GridEvent::RequestSettings),
                            FooterAction::Retry => {
                                this.more_error = None;
                                this.request_more(cx);
                            }
                            FooterAction::None => {}
                        },
                    ))
                    .child(label),
            );
        } else if !footer_text.is_empty() {
            right = right.child(footer_text);
        }
        let footer = h_flex()
            .id("grid-footer")
            .flex_none()
            .px_3()
            .py_1()
            .gap_3()
            .justify_between()
            .bg(theme.background)
            .border_t_1()
            .border_color(theme.border)
            .text_xs()
            .text_color(muted)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .overflow_hidden()
                    .child(status),
            )
            .child(right)
            .into_any_element();

        let pill_visible = self.bar_visible || count == 0;
        if !pill_visible {
            self.clear_pill_backdrop(window);
        }
        let pill: Option<AnyElement> = pill_visible
            .then(|| self.search_pill(window, cx));
        let reveal: Option<AnyElement> = (!pill_visible).then(|| {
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

        v_flex()
            .relative()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(div().flex_1().min_h(px(0.)).child(body))
            .child(footer)
            .children(pill)
            .children(reveal)
    }
}
