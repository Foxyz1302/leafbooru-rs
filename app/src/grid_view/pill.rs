//! Floating search pill, rendered inside the grid so it paints above the
//! scrolling content (a sibling overlay in `AppRoot` was composited under the
//! grid entity's layer).

use std::sync::Arc;

use gpui::*;
use gpui_kit::component::input::Input;
use gpui_kit::component::ActiveTheme;

use super::{GridEvent, GridView};

const PILL_HEIGHT: f32 = 46.0;
const PILL_TOP: f32 = 10.0;
const OUT_W: u32 = 256;
const OUT_H: u32 = 20;

impl GridView {
    /// Release the blurred pill backdrop when the pill is hidden.
    pub(super) fn clear_pill_backdrop(&mut self, window: &mut Window) {
        if let Some(previous) = self.pill_backdrop.take() {
            let _ = window.drop_image(previous);
        }
        self.pill_backdrop_key = None;
    }

    /// Centred floating search bar with a live, content-owned frosted backdrop.
    pub(super) fn search_pill(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let foreground = cx.theme().foreground;
        let primary = cx.theme().primary;
        let primary_foreground = cx.theme().primary_foreground;
        let secondary = cx.theme().secondary;
        let secondary_foreground = cx.theme().secondary_foreground;

        let body_width = window.viewport_size().width.as_f32();
        let pill_width = (body_width * 0.94).min(620.0).max(240.0);
        let pill_x = ((body_width - pill_width) * 0.5).max(0.0);

        if self.bar_visible {
            // Composite the tile images under the pill into a small strip and
            // blur it. Recompute only when the generation, post count or ~8 px
            // of scroll changed.
            let key = (
                self.model.search_gen(),
                (self.grid.read(cx).scroll_offset() / 8.0).round() as i32,
                self.model.post_count(),
                (pill_width / 4.0) as u32,
            );
            if self.pill_backdrop_key != Some(key) {
                self.pill_backdrop_key = Some(key);
                let rect = Bounds::new(
                    point(px(pill_x), px(PILL_TOP)),
                    size(px(pill_width), px(PILL_HEIGHT)),
                );
                let mut rgba = Vec::new();
                let sampled = self
                    .grid
                    .read(cx)
                    .sample_backdrop(rect, OUT_W, OUT_H, &mut rgba);
                let next = sampled
                    .then(|| image::RgbaImage::from_raw(OUT_W, OUT_H, rgba))
                    .flatten()
                    .map(|buffer| {
                        Arc::new(RenderImage::new(smallvec::SmallVec::from_vec(vec![
                            image::Frame::new(buffer),
                        ])))
                    });
                if let Some(previous) = self.pill_backdrop.take() {
                    let _ = window.drop_image(previous);
                }
                self.pill_backdrop = next;
            }
        } else if let Some(previous) = self.pill_backdrop.take() {
            let _ = window.drop_image(previous);
            self.pill_backdrop_key = None;
        }

        let search = Input::new(&self.search)
            .appearance(false)
            .bordered(false);
        let backdrop = self.pill_backdrop.clone();
        let has_backdrop = backdrop.is_some();
        let backdrop_canvas = backdrop.map(|image| {
            canvas(
                |bounds, _window, _cx| bounds,
                move |bounds, _state, window, _cx| {
                    let _ = window.paint_image(
                        bounds,
                        bounds,
                        Corners::default(),
                        image.clone(),
                        0,
                        false,
                    );
                },
            )
            .absolute()
            .inset_0()
            .into_any_element()
        });

        let mut pill = div()
            .id("search-pill")
            .occlude()
            .flex()
            .items_center()
            .gap_2()
            .w(px(pill_width))
            .h(px(PILL_HEIGHT))
            .px_3()
            .rounded_full()
            .overflow_hidden()
            .border_1()
            .border_color(rgba(0xffffff33))
            .text_color(foreground);
        if !has_backdrop {
            pill = pill.bg(linear_gradient(
                180.0,
                linear_color_stop(rgba(0x24242ff2), 0.0),
                linear_color_stop(rgba(0x121218f2), 1.0),
            ));
        }
        pill = pill.children(backdrop_canvas);
        if has_backdrop {
            pill = pill
                .child(div().absolute().inset_0().bg(rgba(0x0b0b12a8)))
                .child(div().absolute().inset_0().bg(linear_gradient(
                    180.0,
                    linear_color_stop(rgba(0xffffff1f), 0.0),
                    linear_color_stop(rgba(0xffffff00), 0.6),
                )));
        }
        let inner = pill
            .child(
                div()
                    .absolute()
                    .top(px(1.))
                    .left(px(18.))
                    .right(px(18.))
                    .h(px(1.))
                    .bg(rgba(0xffffff40)),
            )
            .child(div().flex_1().min_w(px(120.)).child(search))
            .child(
                div()
                    .id("search-button")
                    .flex_none()
                    .px_3()
                    .py_1()
                    .rounded_full()
                    .bg(primary)
                    .text_color(primary_foreground)
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        let query = this.search.read(cx).value().to_string();
                        cx.emit(GridEvent::Search(query));
                    }))
                    .child("Search"),
            )
            .child(
                div()
                    .id("settings-button")
                    .flex_none()
                    .px_3()
                    .py_1()
                    .rounded_full()
                    .bg(secondary)
                    .text_color(secondary_foreground)
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        let _ = this;
                        cx.emit(GridEvent::RequestSettings);
                    }))
                    .child("Settings"),
            );
        div()
            .absolute()
            .top(px(PILL_TOP))
            .left(px(pill_x))
            .w(px(pill_width))
            .child(inner)
            .into_any_element()
    }
}
