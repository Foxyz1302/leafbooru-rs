//! Linux client-side window decorations: titlebar and invisible resize edges.
//!
//! Ported from the legacy shell (`gpui/src/lib.rs`): the drag strip with its
//! 4 px slop, double-click maximize, the minimize/maximize/close group, and the
//! edge/corner resize strips.
//!
//! # gpui-fast 0.1.19 APIs used (verified against the crate source)
//!
//! Window methods (`gpui_fast::window::Window`):
//! - `window_decorations() -> Decorations` — `Decorations::Client { tiling }`
//!   means we own the chrome; `Tiling` tells us which sides the compositor
//!   already manages (don't draw resize strips there).
//! - `window_controls() -> WindowControls` — which controls the platform
//!   supports (`minimize`, `maximize`, `fullscreen`, `window_menu`).
//! - `is_maximized() -> bool` — picks the maximize vs. restore glyph.
//! - `is_resizable() -> bool` — no resize strips on fixed-size windows.
//! - `zoom_window()` — maximize/restore (also used by the double-click).
//! - `minimize_window()`, `remove_window()` — window buttons.
//! - `start_window_move()` — hands the drag to the compositor.
//! - `start_window_resize(ResizeEdge)` — per-edge compositor resize.
//! - `refresh()` — repaint so the maximize glyph updates before ConfigureNotify.
//! - `viewport_size() -> Size<Pixels>` — full-window bounds for the strips.
//!
//! Style/event APIs: `CursorStyle` (with `cursor_style_methods`' `.cursor()`),
//! `MouseButton`, `MouseDownEvent`/`MouseMoveEvent`/`MouseUpEvent`
//! (`click_count`, `position`, `pressed_button`), `on_mouse_down/move/up`,
//! `on_click`, and `ResizeEdge`.
//!
//! The legacy `CursorStyle::from(ResizeEdge)` conversion is gone; [`edge_cursor`]
//! maps the edges explicitly.

use std::cell::Cell;

use gpui::*;

use crate::root::AppRoot;

/// Titlebar height in logical pixels.
const HEIGHT: f32 = 32.0;
/// Drag slop: below this (squared) distance a press stays a click so a
/// double-click can still maximize; above it the compositor takes the move.
const DRAG_SLOP_SQ: f32 = 16.0;

const BAR_BG: u32 = 0x1c1c22;
const BAR_BORDER: u32 = 0x2a2a30;
const TITLE_FG: u32 = 0xdddddd;
const BUTTON_BG: u32 = 0x26262d;
const BUTTON_HOVER: u32 = 0x3a3a44;
const CLOSE_HOVER: u32 = 0xc42b1c;

// Press origin of the titlebar drag gesture. The window is single and the
// gesture lives on the UI thread, so a thread-local avoids threading state
// through `AppRoot` (whose fields other work owns).
thread_local! {
    static DRAG_ORIGIN: Cell<Option<Point<Pixels>>> = Cell::new(None);
}

/// The client-side titlebar row: title on the left, a full-width draggable
/// strip in the middle, window controls on the right.
///
/// Renders an empty element when the window still uses server-side
/// decorations, so the row collapses to zero height.
pub fn titlebar(window: &Window, cx: &mut Context<AppRoot>) -> AnyElement {
    if !matches!(window.window_decorations(), Decorations::Client { .. }) {
        return div().into_any_element();
    }
    let maximized = window.is_maximized();
    div()
        .id("titlebar")
        .flex()
        .items_center()
        .flex_none()
        .w_full()
        .h(px(HEIGHT))
        .px_2()
        .bg(rgb(BAR_BG))
        .border_b_1()
        .border_color(rgb(BAR_BORDER))
        .text_size(px(12.5))
        .text_color(rgb(TITLE_FG))
        .child(
            div()
                .pl_1()
                .pr_3()
                .font_weight(FontWeight::BOLD)
                .child("leafbooru"),
        )
        .child(drag_strip(cx))
        .child(window_controls(window, maximized))
        .into_any_element()
}

/// The full-width drag area. A press is remembered; once the pointer has moved
/// past the slop the origin is cleared and the compositor starts the move.
/// A double click toggles maximize instead.
fn drag_strip(cx: &mut Context<AppRoot>) -> AnyElement {
    div()
        .id("titlebar-drag")
        .flex_1()
        .h(px(HEIGHT))
        .min_w(px(32.))
        .cursor(CursorStyle::OpenHand)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|_this, event: &MouseDownEvent, window, _cx| {
                if event.click_count >= 2 {
                    // Do not race an interactive move started by the first press.
                    DRAG_ORIGIN.with(|origin| origin.set(None));
                    window.zoom_window();
                    window.refresh();
                } else {
                    DRAG_ORIGIN.with(|origin| origin.set(Some(event.position)));
                }
            }),
        )
        .on_mouse_move(
            cx.listener(|_this, event: &MouseMoveEvent, window, _cx| {
                // A stale origin must never turn a later hover into a move.
                if event.pressed_button.is_none() {
                    DRAG_ORIGIN.with(|origin| origin.set(None));
                    return;
                }
                let Some(origin) = DRAG_ORIGIN.with(|origin| origin.get()) else {
                    return;
                };
                let dx = (event.position.x - origin.x).as_f32();
                let dy = (event.position.y - origin.y).as_f32();
                if dx * dx + dy * dy >= DRAG_SLOP_SQ {
                    DRAG_ORIGIN.with(|origin| origin.set(None));
                    window.start_window_move();
                }
            }),
        )
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|_this, _: &MouseUpEvent, _window, _cx| {
                DRAG_ORIGIN.with(|origin| origin.set(None));
            }),
        )
        .into_any_element()
}

/// One titlebar button: a fixed hit target with a hover tint. `action` gets the
/// window so minimize/maximize/close need no view state.
fn window_button(
    id: &'static str,
    icon: &'static str,
    hover_bg: Rgba,
    hover_text: Option<Rgba>,
    action: impl Fn(&mut Window) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .flex_none()
        .h(px(HEIGHT - 4.0))
        .w(px(36.0))
        .rounded_md()
        .bg(rgb(BUTTON_BG))
        .text_color(rgb(TITLE_FG))
        .cursor_pointer()
        .hover(move |style| match hover_text {
            Some(color) => style.bg(hover_bg).text_color(color),
            None => style.bg(hover_bg),
        })
        .active(|style| style.opacity(0.85))
        .child(icon)
        .on_click(move |_, window, _| action(window))
        .into_any_element()
}

/// The minimize / maximize-restore / close group. Controls unsupported by the
/// platform are omitted (queried through `Window::window_controls`).
fn window_controls(window: &Window, maximized: bool) -> AnyElement {
    let supported = window.window_controls();
    let mut controls = div()
        .id("window-controls")
        .flex()
        .items_center()
        .gap_1()
        .flex_none();

    if supported.minimize {
        controls = controls.child(window_button(
            "window-minimize",
            "–",
            rgb(BUTTON_HOVER),
            None,
            |window| window.minimize_window(),
        ));
    }
    if supported.maximize {
        let icon = if maximized { "❐" } else { "□" };
        controls = controls.child(window_button(
            "window-maximize",
            icon,
            rgb(BUTTON_HOVER),
            None,
            |window| {
                window.zoom_window();
                // Repaint so the glyph reflects the new state even if the
                // platform's ConfigureNotify arrives a frame later.
                window.refresh();
            },
        ));
    }
    controls = controls.child(window_button(
        "window-close",
        "✕",
        rgb(CLOSE_HOVER),
        Some(rgb(0xffffff)),
        |window| window.remove_window(),
    ));
    controls.into_any_element()
}

/// Invisible hit strips for resizing a client-decorated window. Returns an
/// empty element when the window is not resizable, uses server decorations, or
/// is tiled on every side. Tiled sides (and corners touching them) are skipped;
/// the right strip is 4 px wide so it does not steal the grid scrollbar.
pub fn resize_edge_zones(window: &Window) -> AnyElement {
    if !window.is_resizable() {
        return div().into_any_element();
    }
    let Decorations::Client { tiling } = window.window_decorations() else {
        return div().into_any_element();
    };
    if tiling.top && tiling.bottom && tiling.left && tiling.right {
        return div().into_any_element();
    }

    const SIDE: f32 = 6.0;
    const RIGHT: f32 = 4.0;
    const CORNER: f32 = 10.0;
    let size = window.viewport_size();
    let width = size.width.as_f32();
    let height = size.height.as_f32();

    let mut zones: Vec<AnyElement> = Vec::new();
    let mut push = |id: &'static str, edge: ResizeEdge, x: f32, y: f32, w: f32, h: f32| {
        zones.push(
            div()
                .id(id)
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(w))
                .h(px(h))
                .cursor(edge_cursor(edge))
                .on_mouse_down(MouseButton::Left, move |_, window, _| {
                    window.start_window_resize(edge);
                })
                .into_any_element(),
        );
    };

    if !tiling.top {
        push("resize-top", ResizeEdge::Top, 0.0, 0.0, width, SIDE);
    }
    if !tiling.bottom {
        let y = (height - SIDE).max(0.0);
        push("resize-bottom", ResizeEdge::Bottom, 0.0, y, width, SIDE);
    }
    if !tiling.left {
        push("resize-left", ResizeEdge::Left, 0.0, 0.0, SIDE, height);
    }
    if !tiling.right {
        let x = (width - RIGHT).max(0.0);
        push("resize-right", ResizeEdge::Right, x, 0.0, RIGHT, height);
    }
    // Corners are pushed last so they win hit-testing over the edge strips.
    if !tiling.top && !tiling.left {
        push("resize-top-left", ResizeEdge::TopLeft, 0.0, 0.0, CORNER, CORNER);
    }
    if !tiling.top && !tiling.right {
        let x = (width - CORNER).max(0.0);
        push("resize-top-right", ResizeEdge::TopRight, x, 0.0, CORNER, CORNER);
    }
    if !tiling.bottom && !tiling.left {
        let y = (height - CORNER).max(0.0);
        push("resize-bottom-left", ResizeEdge::BottomLeft, 0.0, y, CORNER, CORNER);
    }
    if !tiling.bottom && !tiling.right {
        let x = (width - CORNER).max(0.0);
        let y = (height - CORNER).max(0.0);
        push(
            "resize-bottom-right",
            ResizeEdge::BottomRight,
            x,
            y,
            CORNER,
            CORNER,
        );
    }

    div()
        .id("resize-edges")
        .absolute()
        .inset_0()
        .children(zones)
        .into_any_element()
}

/// Cursor for a resize edge. `ResizeEdge` no longer converts into `CursorStyle`
/// in gpui-fast, so map it explicitly (`nwse`/`nesw` naming follows the CSS
/// cursor values documented on `CursorStyle`).
fn edge_cursor(edge: ResizeEdge) -> CursorStyle {
    match edge {
        ResizeEdge::Top => CursorStyle::ResizeUp,
        ResizeEdge::Bottom => CursorStyle::ResizeDown,
        ResizeEdge::Left => CursorStyle::ResizeLeft,
        ResizeEdge::Right => CursorStyle::ResizeRight,
        ResizeEdge::TopLeft => CursorStyle::ResizeUpRightDownLeft,
        ResizeEdge::TopRight => CursorStyle::ResizeUpLeftDownRight,
        ResizeEdge::BottomLeft => CursorStyle::ResizeUpLeftDownRight,
        ResizeEdge::BottomRight => CursorStyle::ResizeUpRightDownLeft,
    }
}
