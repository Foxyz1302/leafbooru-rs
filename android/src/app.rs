//! The spike UI: one scrollable column of tiles.
//!
//! Deliberately minimal — this is the G0/G1 gate that proves GPUI CE renders,
//! scrolls and takes touch input on the device. Real content is wired in after
//! the first on-device run.

use gpui::{
    App, Context, IntoElement, Render, ScrollHandle, Window, div, prelude::*, px, rgb,
};

pub struct LeafApp {
    scroll: ScrollHandle,
}

impl LeafApp {
    pub fn new(_cx: &mut Context<Self>) -> Self {
        Self {
            scroll: ScrollHandle::new(),
        }
    }
}

impl Render for LeafApp {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let tiles = (0..80).map(|index| {
            let color = match index % 6 {
                0 => rgb(0x1f3b5c),
                1 => rgb(0x2b4a33),
                2 => rgb(0x4a2b3c),
                3 => rgb(0x3c3a2b),
                4 => rgb(0x2b2b4a),
                _ => rgb(0x3b1f2b),
            };
            div()
                .h(px(140.0))
                .w_full()
                .rounded_lg()
                .bg(color)
                .px_4()
                .py_3()
                .text_color(rgb(0xe8e8ea))
                .child(format!("tile {index}"))
        });

        div()
            .size_full()
            .bg(rgb(0x121216))
            .text_color(rgb(0xe8e8ea))
            .child(
                div()
                    .id("grid-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(div().flex().flex_col().gap_2().p_3().children(tiles)),
            )
    }
}

/// Unused today; keeps the `App` import meaningful once the window builder
/// moves in here.
#[allow(dead_code)]
pub fn open(_app: &mut App) {}
