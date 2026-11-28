//! Detail chrome: the top navigation row and the bottom facts-sheet toggle.
//! On mobile the header is two rows so both rows sit inside thumb reach.

use gpui::*;

use super::DetailView;

const BOTTOM_BAR: f32 = 44.0;
const VIDEO_BAR: f32 = 118.0;

impl DetailView {
    pub(super) fn header_height(&self) -> f32 {
        // Matches the app bar's strip, so taps in it are not claimed by media.
        crate::top_bar::BAR_SPACE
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

    pub(super) fn chrome_layer(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let (current, count) = self.nav_state();
        let mut nav = div()
            .flex()
            .items_center()
            .gap_2()
            .min_w(px(0.))
            .child(chrome_button("detail-back", "‹ Back", false, cx, |this, window, cx| {
                this.back(window, cx);
            }))
            .child(chrome_button("detail-prev", "‹", false, cx, |this, window, cx| {
                this.page_by(-1, window, cx);
            }))
            .child(chrome_button("detail-next", "›", false, cx, |this, window, cx| {
                this.page_by(1, window, cx);
            }))
            .child(
                div()
                    .flex_none()
                    .px_1()
                    .text_size(px(11.5))
                    .text_color(rgb(0xcfd2da))
                    .child(format!("{current} / {count}")),
            );
        if gpui_kit::is_mobile() {
            // Phones get the chevrons and the count only; "Back" would push the
            // row past the viewport.
            nav = div()
                .flex()
                .items_center()
                .gap_2()
                .min_w(px(0.))
                .child(chrome_button("detail-prev", "‹", false, cx, |this, window, cx| {
                    this.page_by(-1, window, cx);
                }))
                .child(chrome_button("detail-next", "›", false, cx, |this, window, cx| {
                    this.page_by(1, window, cx);
                }))
                .child(
                    div()
                        .flex_none()
                        .px_1()
                        .text_size(px(11.5))
                        .text_color(rgb(0xcfd2da))
                        .child(format!("{current} / {count}")),
                );
        }
        let facts = chrome_button(
            "detail-facts",
            if self.sheet_open { "Hide facts" } else { "Facts" },
            self.sheet_open,
            cx,
            |this, _, cx| this.toggle_facts(cx),
        );
        // The viewer owns the window's top strip: navigation on the left, facts
        // and the window controls on the right, and a drag strip between them.
        // No full-width surface and no bar — the artwork keeps the edges.
        let mut right = div().flex().items_center().gap_2().flex_none().child(facts);
        if !gpui_kit::is_mobile() && crate::titlebar::is_client(window) {
            right = right.child(crate::titlebar::window_controls(
                window,
                window.is_maximized(),
            ));
        }
        let top = div()
            .absolute()
            .top(px(crate::top_bar::BAR_MARGIN + self.safe_top))
            .left_0()
            .right_0()
            .occlude()
            .flex()
            .items_center()
            .gap_3()
            .px_3()
            .child(nav)
            .child(crate::titlebar::drag_area(
                cx,
                "detail-drag",
                true,
                32.0,
                div().into_any_element(),
            ))
            .child(right);

        let bottom = (!self.sheet_open && !self.video_is_active()).then(|| {
            div()
                .absolute()
                .bottom(px(self.safe_bottom))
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

        // The navigation row lives in the app bar now; only the bottom sheet
        // toggle is chrome of its own.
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
