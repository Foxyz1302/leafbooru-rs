//! Grid rendering: the tile surface and its empty/error states. This file only
//! builds elements; all state changes happen in the poll tick.
//!
//! Status and paging live in the floating app bar (`crate::top_bar`), so the
//! grid gets the whole body height — the old footer row is gone.

use gpui::*;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme, v_flex};

use super::GridView;

impl Render for GridView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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

        // No background of its own: the window's rounded surface is behind.
        div()
            .relative()
            .size_full()
            .text_color(theme.foreground)
            .child(body)
    }
}
