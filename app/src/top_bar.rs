//! Floating frosted app bar.
//!
//! One overlay does what three rows used to: the brand, the live status (the old
//! paging footer), the search field (the old pill), settings, and — on a
//! client-decorated window — the titlebar buttons. It is deferred, so it paints
//! over the grid; content scrolls under it and the tile surface gets the full
//! body height back.
//!
//! The backdrop is content-owned: the grid composites the tile images behind
//! the bar into a small blurred strip, so the frost shows real grid content
//! without a framebuffer capture (see `GridView::sample_backdrop`).

use std::sync::Arc;

use gpui::*;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::Input;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme, Icon, Sizable};

use crate::grid_view::{BarAction, BarStatus};
use crate::root::{AppRoot, Page};
use crate::titlebar;

/// Bar height and its distance from the window edges. The bar spans the grid's
/// content box: a floating capsule narrower than the grid left bare background
/// in the top corners, which read as unused space.
pub const BAR_HEIGHT: f32 = 44.0;
pub const BAR_MARGIN: f32 = 12.0;
/// Window corner radius on client-decorated desktops.
pub const WINDOW_RADIUS: f32 = 12.0;
/// Vertical space the bar claims from the scroll content.
pub const BAR_SPACE: f32 = BAR_MARGIN + BAR_HEIGHT + 8.0;
/// Frost sample height, in texels. The width follows the bar so a wide window
/// does not stretch a 128-texel sample into 15 px blocks (which is what made
/// the frost look flat at the edges).
const OUT_H: u32 = 20;
/// Apparent blur, in CSS px; converted to texels for the sample width.
const BLUR_SPAN: f32 = 26.0;

impl AppRoot {
    /// The floating top bar: brand · status · search · settings · window
    /// controls.
    pub(crate) fn top_bar(
        &mut self,
        window: &mut Window,
        insets: Edges<Pixels>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let foreground = theme.foreground;
        let muted = theme.muted_foreground;
        let danger = theme.danger;

        let mobile = gpui_kit::is_mobile();
        // Only desktops can own their chrome; mobile's backend need not answer.
        let client = !mobile && titlebar::is_client(window);
        let safe_top = insets.top.as_f32();
        let available = (window.viewport_size().width - insets.left - insets.right).as_f32();
        let width = (available - BAR_MARGIN * 2.0).max(240.0);
        // A compact, centred capsule: a full-width bar was mostly drag area, and
        // the search never sat in the middle of the window. Above the mobile
        // breakpoint the capsule stops growing.
        let capsule_w = if mobile {
            width
        } else {
            (width * 0.62).clamp(560.0, 1000.0).min(width)
        };
        let capsule_x = insets.left.as_f32() + BAR_MARGIN + ((width - capsule_w) * 0.5).max(0.0);

        self.sync_bar_backdrop(capsule_x, safe_top, capsule_w, window, cx);

        let status = if self.page == Page::Grid {
            Some(self.grid.read(cx).bar_status())
        } else {
            None
        };

        // ---- sections -----------------------------------------------------
        let mut left = div().flex().items_center().gap_2().min_w(px(0.)).overflow_hidden();
        left = left.child(
            div()
                .flex_none()
                .text_size(px(13.))
                .font_weight(FontWeight::BOLD)
                .text_color(foreground)
                .child("leafbooru"),
        );
        if !mobile {
            left = left
                .child(div().flex_none().w(px(1.)).h(px(14.)).bg(rgba(0xffffff1f)))
                .child(status_block(
                    status.clone(),
                    muted,
                    danger,
                    cx,
                ));
        } else if let Some(status) = status.as_ref() {
            if let Some((label, action)) = status.action.clone() {
                left = left.child(action_chip(label, action, cx));
            } else if status.busy {
                left = left.child(Spinner::new().xsmall().color(muted));
            }
        }
        let left: AnyElement = if client {
            // The brand and status double as the way to move the window.
            titlebar::drag_area(cx, "bar-drag", true, BAR_HEIGHT, left.into_any_element())
        } else if mobile {
            left.flex_none().into_any_element()
        } else {
            left.flex_1().into_any_element()
        };

        self.finish_bar(left, capsule_x, safe_top, capsule_w, window, cx)
    }

    /// Wrap a left section in the glass bar with the search field, settings and
    /// window controls.
    fn finish_bar(
        &mut self,
        left: AnyElement,
        capsule_x: f32,
        safe_top: f32,
        capsule_w: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let foreground = theme.foreground;
        let muted = theme.muted_foreground;
        let mobile = gpui_kit::is_mobile();
        let client = !mobile && titlebar::is_client(window);

        let backdrop = self.bar_backdrop.clone();
        let corners = px(BAR_HEIGHT * 0.5);
        let backdrop_canvas = backdrop.map(|image| {
            canvas(
                |bounds, _window, _cx| bounds,
                move |bounds, _state, window, _cx| {
                    let radii = Corners {
                        top_left: corners,
                        top_right: corners,
                        bottom_right: corners,
                        bottom_left: corners,
                    };
                    let _ = window.paint_image(bounds, bounds, radii, image.clone(), 0, false);
                },
            )
            .absolute()
            .inset_0()
            .into_any_element()
        });

        let field_width = if mobile {
            None
        } else {
            Some((capsule_w * 0.38).clamp(200.0, 360.0))
        };
        let mut field = div()
            .flex()
            .items_center()
            .min_w(px(0.))
            .overflow_hidden()
            .h(px(32.))
            .px_2()
            .rounded_full()
            .bg(rgba(0xffffff10));
        field = match field_width {
            Some(w) => field.flex_none().w(px(w)),
            None => field.flex_1(),
        };
        field = field.child(
            Input::new(&self.search)
                .appearance(false)
                .bordered(false)
                .cleanable(true)
                .text_color(foreground)
                .prefix(glyph("bar-search-glyph", IconName::Search, 14.0, muted))
                .flex_1(),
        );

        let settings = icon_button("bar-settings", cx, |this, window, cx| {
            this.open_settings(window, cx)
        })
        .child(glyph("bar-settings-glyph", IconName::Settings, 15.0, muted))
        .into_any_element();

        let mut bar = div()
            .id("top-bar")
            .occlude()
            .absolute()
            .top(px(safe_top + BAR_MARGIN))
            // Pinned to both edges rather than given a width: the layout engine
            // then sizes it from the real parent width, so a stale viewport
            // size cannot push the controls off the window.
            .left(px(capsule_x))
            .w(px(capsule_w))
            .h(px(BAR_HEIGHT))
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .rounded_full()
            // One hairline and a soft shadow instead of a bevel: the surface
            // itself is the frost, everything else only separates it from the
            // grid.
            .border_1()
            .border_color(rgba(0xffffff1f))
            .shadow_md()
            .text_color(foreground);
        let has_frost = self.bar_backdrop.is_some();
        bar = if has_frost {
            // Opaque under the frost. The frost is inset by the border and cut by
            // the capsule's radius, and a translucent base let the raw grid show
            // through that rim as a bright sliver at each end.
            bar.bg(rgb(0x0b0b12))
        } else {
            bar.bg(rgb(0x15151b))
        };
        bar = bar.children(backdrop_canvas);
        bar = bar
            // Light tint only: the blurred grid colours should read through the
            // glass. The old full-strength tint plus a sheen gradient is what
            // made the bar look like an inert dark slab.
            .child(div().absolute().inset_0().rounded_full().bg(rgba(0x0a0a11_3d)))
            .child(left)
            .child(field);
        if mobile {
            // No Enter key on a phone keyboard, so the bar carries the action.
            let submit = icon_button("bar-search-go", cx, |this, window, cx| {
                let query = this.search.read(cx).value().to_string();
                this.submit_search(query, cx);
                let _ = window;
            })
            .child(glyph("bar-search-go-glyph", IconName::Search, 16.0, muted))
            .into_any_element();
            bar = bar.child(submit).child(settings);
        } else {
            // Both side groups take the same slack, so the field sits in the
            // middle of the capsule — and the capsule is centred in the window.
            let mut right = div()
                .flex()
                .flex_1()
                .items_center()
                .justify_end()
                .gap_2()
                .child(settings);
            if client {
                right = right
                    .child(div().flex_none().w(px(1.)).h(px(18.)).bg(rgba(0xffffff1f)))
                    .child(titlebar::window_controls(window, window.is_maximized()));
            }
            right = right.child(div().w(px(1.)));
            bar = bar.child(right);
        }
        bar.into_any_element()
    }

    /// Re-composite the frost whenever the content behind the bar moved.
    fn sync_bar_backdrop(
        &mut self,
        bar_x: f32,
        safe_top: f32,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.page != Page::Grid {
            if let Some(previous) = self.bar_backdrop.take() {
                let _ = window.drop_image(previous);
                self.bar_backdrop_key = None;
            }
            return;
        }
        let key = (
            self.model.search_gen(),
            (self.grid.read(cx).scroll_offset(cx) * 2.0).round() as i32,
            self.model.post_count(),
            (width / 4.0) as u32,
        );
        if self.bar_backdrop_key == Some(key) {
            return;
        }
        self.bar_backdrop_key = Some(key);
        // The grid spans the window content box, so the bar's window rect is
        // also its rect in grid-viewport coordinates.
        let rect = Bounds::new(
            point(px(bar_x + 1.0), px(safe_top + BAR_MARGIN + 1.0)),
            size(px(width - 2.0), px(BAR_HEIGHT - 2.0)),
        );
        let out_w = ((width / 4.0) as u32).clamp(96, 320);
        let texel = (width / out_w as f32).max(1.0);
        let radius = ((BLUR_SPAN / texel).round() as u32).clamp(2, 6);
        let sampled = self
            .grid
            .read(cx)
            .sample_backdrop(rect, out_w, OUT_H, radius, cx);
        let next = sampled
            .and_then(|rgba| image::RgbaImage::from_raw(out_w, OUT_H, rgba))
            .map(|buffer| {
                Arc::new(RenderImage::new(smallvec::SmallVec::from_vec(vec![
                    image::Frame::new(buffer),
                ])))
            });
        if let Some(previous) = self.bar_backdrop.take() {
            let _ = window.drop_image(previous);
        }
        self.bar_backdrop = next;
    }
}

/// Status text with a spinner while a request is running.
fn status_block(
    status: Option<BarStatus>,
    muted: Hsla,
    danger: Hsla,
    cx: &mut Context<AppRoot>,
) -> AnyElement {
    let Some(status) = status else {
        return div().flex_1().into_any_element();
    };
    let mut row = div()
        .flex()
        .flex_1()
        .min_w(px(0.))
        .items_center()
        .gap_2()
        .overflow_hidden();
    if status.busy {
        row = row.child(Spinner::new().xsmall().color(muted));
    }
    row = row.child(
        div()
            .flex_1()
            .min_w(px(0.))
            .overflow_hidden()
            .text_ellipsis()
            .text_size(px(11.5))
            .text_color(if status.danger { danger } else { muted })
            .child(status.text),
    );
    if let Some((label, action)) = status.action {
        row = row.child(action_chip(label, action, cx));
    }
    row.into_any_element()
}

/// Small translucent pill for "Retry" / "Sign in".
fn action_chip(label: String, action: BarAction, cx: &mut Context<AppRoot>) -> AnyElement {
    div()
        .id("bar-action")
        .flex_none()
        .flex()
        .items_center()
        .h(px(22.))
        .px_2()
        .rounded_full()
        .bg(rgba(0xffffff1f))
        .text_size(px(11.))
        .cursor_pointer()
        .hover(|style| style.bg(rgba(0xffffff2e)))
        .active(|style| style.opacity(0.8))
        .on_click(cx.listener(move |this, _, window, cx| match action {
            BarAction::Settings => this.open_settings(window, cx),
            BarAction::Retry => {
                this.grid.update(cx, |grid, cx| grid.bar_action(action, cx));
                cx.notify();
            }
        }))
        .child(label)
        .into_any_element()
}

/// An icon wrapped in its own id, so sibling icons do not collide on the
/// stateless-component identity gpui keys them by (the second one would not
/// paint).
fn glyph(id: &'static str, icon: IconName, size: f32, color: Hsla) -> AnyElement {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .flex_none()
        .child(
            Icon::new(icon)
                .w(px(size))
                .h(px(size))
                .text_color(color),
        )
        .into_any_element()
}

/// A borderless icon button sized for the bar's glass. Returns the styled div so
/// the caller can add the icon it wants.
fn icon_button(
    id: &'static str,
    cx: &mut Context<AppRoot>,
    on_click: impl Fn(&mut AppRoot, &mut Window, &mut Context<AppRoot>) + 'static,
 ) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .flex_none()
        .w(px(28.))
        .h(px(28.))
        .rounded_full()
        .cursor_pointer()
        .hover(|style| style.bg(rgba(0xffffff16)))
        .active(|style| style.opacity(0.8))
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
}
