//! Detail chrome: the top navigation row and the bottom facts-sheet toggle.
//! On mobile the header is two rows so both rows sit inside thumb reach.

use gpui::*;

use super::DetailView;

const DESKTOP_HEADER: f32 = 48.0;
const MOBILE_HEADER: f32 = 92.0;
const BOTTOM_BAR: f32 = 44.0;
const VIDEO_BAR: f32 = 118.0;

impl DetailView {
    pub(super) fn header_height(&self) -> f32 {
        if gpui_kit::is_mobile() {
            MOBILE_HEADER
        } else {
            DESKTOP_HEADER
        }
    }

    /// Vertical space the chrome overlays at the bottom; touch starts there
    /// are left to the chrome instead of being claimed by the media surface.
    pub(super) fn bottom_reserved(&self) -> f32 {
        if self.sheet_open {
            0.0
        } else if self.video_is_active() {
            VIDEO_BAR
        } else {
            BOTTOM_BAR
        }
    }

    pub(super) fn chrome_layer(&self, cx: &mut Context<Self>) -> AnyElement {
        let count = self.model.post_count();
        let current = self.pager.current().min(count.saturating_sub(1));
        let counter = div()
            .px_2()
            .py_1()
            .text_sm()
            .text_color(rgb(0xd8d8e0))
            .child(format!("{} / {}", current + 1, count));

        let back = chrome_button("detail-back", "‹ Back", false, cx, |this, window, cx| {
            this.back(window, cx);
        });
        let prev = chrome_button("detail-prev", "‹ Prev", false, cx, |this, window, cx| {
            this.page_by(-1, window, cx);
        });
        let next = chrome_button("detail-next", "Next ›", false, cx, |this, window, cx| {
            this.page_by(1, window, cx);
        });
        let facts_label = if self.sheet_open { "Hide facts" } else { "Facts" };
        let facts = chrome_button("detail-facts", facts_label, self.sheet_open, cx, |this, _, cx| {
            this.sheet_open = !this.sheet_open;
            cx.notify();
        });

        let header = if gpui_kit::is_mobile() {
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .w_full()
                        .child(back)
                        .child(div().flex_1())
                        .child(counter)
                        .child(facts),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .w_full()
                        .child(div().flex_1().child(prev))
                        .child(div().flex_1().child(next)),
                )
        } else {
            div()
                .flex()
                .items_center()
                .gap_2()
                .w_full()
                .child(back)
                .child(prev)
                .child(next)
                .child(counter)
                .child(div().flex_1())
                .child(facts)
        };

        let top = div()
            .absolute()
            // Below the floating app bar, which owns the window's top strip.
            .top(px(crate::top_bar::BAR_HEIGHT + crate::top_bar::BAR_MARGIN))
            .left_0()
            .right_0()
            .occlude()
            .px_3()
            .pt_2()
            .pb_10()
            // Fade the header into the image instead of a hard black band.
            .bg(linear_gradient(
                180.0,
                linear_color_stop(rgba(0x000000e0), 0.0),
                linear_color_stop(rgba(0x00000000), 1.0),
            ))
            .child(header);

        let bottom = (!self.sheet_open && !self.video_is_active()).then(|| {
            div()
                .absolute()
                .bottom_0()
                .left_0()
                .right_0()
                .occlude()
                .flex()
                .justify_center()
                .pb_2()
                .pt_12()
                .bg(linear_gradient(
                    0.0,
                    linear_color_stop(rgba(0x000000cc), 0.0),
                    linear_color_stop(rgba(0x00000000), 1.0),
                ))
                .child(chrome_button(
                    "detail-facts-bottom",
                    if self.sheet_open { "Hide details" } else { "Details" },
                    self.sheet_open,
                    cx,
                    |this, _, cx| {
                        this.sheet_open = !this.sheet_open;
                        cx.notify();
                    },
                ))
                .into_any_element()
        });

        div()
            .absolute()
            .inset_0()
            .child(top)
            .children(bottom)
            .into_any_element()
    }
}

pub(super) fn chrome_button(
    id: &'static str,
    label: &'static str,
    active: bool,
    cx: &Context<DetailView>,
    handler: impl Fn(&mut DetailView, &mut Window, &mut Context<DetailView>) + 'static,
) -> AnyElement {
    let background = if active { rgb(0x2563eb) } else { rgba(0x1c1c24cc) };
    let hover = if active { rgb(0x3b82f6) } else { rgba(0x2c2c36dd) };
    div()
        .id(id)
        .px_3()
        .py_1()
        .rounded_md()
        .bg(background)
        .text_color(rgb(0xf0f0f4))
        .text_sm()
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            handler(this, window, cx)
        }))
        .child(label)
        .into_any_element()
}
