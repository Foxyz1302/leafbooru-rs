//! Detail input: raw touch drags (claimed from the platform recognizer),
//! zoomed pan, pinch, Ctrl+wheel zoom and desktop clicks.
//!
//! Touch drags are claimed at `Started` with `Window::prevent_default()`, so
//! no platform pan or post-release fling is produced; all motion is applied
//! 1:1 to the pager or the zoom transform.

use std::time::{Duration, Instant};

use gpui::*;

use super::{DetailView, CHROME_HIDE_AFTER};

/// Movement past this many logical px commits a touch to an axis.
const TOUCH_SLOP: f32 = 4.0;
const TAP_SLOP: f32 = 24.0;
const DOUBLE_TAP: Duration = Duration::from_millis(300);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DragMode {
    Undecided,
    Pager,
    Pan,
}

pub(super) struct TouchDrag {
    start: Point<Pixels>,
    last: Point<Pixels>,
    /// Timed local positions for release velocity, shared by the pager (x)
    /// and the zoomed pan fling (x and y).
    samples: Vec<(Instant, f32, f32)>,
    mode: DragMode,
    moved: bool,
}

impl DetailView {
    fn local(&self, position: Point<Pixels>) -> Point<Pixels> {
        position - self.viewport.get().origin
    }

    fn touch_hits_media(&self, local: Point<Pixels>) -> bool {
        let x = local.x.as_f32();
        let y = local.y.as_f32();
        if x < 0.0 || x > self.width || y < 0.0 || y > self.height {
            return false;
        }
        if self.chrome {
            if y < self.header_height() {
                return false;
            }
            let bottom = self.bottom_reserved();
            if bottom > 0.0 && y > self.height - bottom {
                return false;
            }
        }
        if self.sheet_open && y > self.height - self.sheet_height() {
            return false;
        }
        true
    }

    pub(super) fn on_media_click(
        &mut self,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let local = self.local(event.position());
        if event.click_count() >= 2 {
            // Cancel the pending single-click action: the platform delivers a
            // click_count==1 event before the double, which used to page the
            // viewer and only then zoom.
            self.click_seq = self.click_seq.wrapping_add(1);
            self.single_click_task = None;
            if self.zoom.double_tap(local) {
                self.zoom_animating = true;
                self.ensure_timer(window, cx);
            }
            cx.notify();
            return;
        }
        if self.mouse_dragged {
            // The press became a pan; its release is not a tap.
            self.mouse_dragged = false;
            return;
        }
        // Debounce the single click below the platform's double-click
        // interval (400 ms) so a double never triggers both actions.
        self.click_seq = self.click_seq.wrapping_add(1);
        let seq = self.click_seq;
        self.single_click_task = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(260))
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.click_seq == seq {
                    this.tap_action(local, window, cx);
                    cx.notify();
                }
            });
        }));
    }

    /// Chrome becomes visible and re-arms its auto-hide countdown.
    pub(super) fn show_chrome(&mut self) {
        self.chrome = true;
        self.chrome_deadline = self
            .video_is_active()
            .then(|| Instant::now() + CHROME_HIDE_AFTER);
    }

    pub(super) fn toggle_chrome(&mut self) {
        if self.chrome {
            self.chrome = false;
            self.chrome_deadline = None;
        } else {
            self.show_chrome();
        }
    }

    fn tap_action(&mut self, _local: Point<Pixels>, _window: &mut Window, cx: &mut Context<Self>) {
        // A tap toggles the chrome everywhere: the edge thirds used to page and
        // that fought the toggle (tap to hide the chrome, then tap near an edge
        // and the post changed instead). Paging is the swipe (touch) and the
        // wheel/chevrons (desktop).
        self.toggle_chrome();
        cx.notify();
    }

    pub(super) fn on_wheel(
        &mut self,
        event: &ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dy = match event.delta {
            ScrollDelta::Pixels(delta) => delta.y.as_f32(),
            ScrollDelta::Lines(delta) => delta.y * 24.0,
        };
        if event.modifiers.shift {
            // Shift+wheel pages instead of zooming.
            if dy.abs() > 0.0 {
                self.page_by(if dy > 0.0 { -1 } else { 1 }, window, cx);
                cx.stop_propagation();
            }
            return;
        }
        let factor = (dy / 300.0).exp();
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let center = self.local(event.position);
        // Plain wheel (and Ctrl/Cmd+wheel) zooms around the cursor. Each notch
        // is a complete pinch so ZoomState clamps and settles around it.
        self.zoom.begin_pinch(center);
        self.zoom.pinch(center, factor);
        self.zoom.end_pinch();
        self.zoom_animating = true;
        self.ensure_timer(window, cx);
        cx.stop_propagation();
        cx.notify();
    }

    // ------------------------------------------------------------ mouse drag

    pub(super) fn on_mouse_down(&mut self, event: &MouseDownEvent) {
        if event.button == MouseButton::Left {
            self.mouse_drag = Some(event.position);
            self.mouse_dragged = false;
            // A new press stops any release coast immediately.
            self.zoom.stop_pan();
            self.mouse_samples.clear();
            self.mouse_samples.push((
                Instant::now(),
                event.position.x.as_f32(),
                event.position.y.as_f32(),
            ));
        }
    }

    pub(super) fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        cx: &mut Context<Self>,
    ) {
        if !event.dragging() {
            return;
        }
        let Some(last) = self.mouse_drag else { return };
        let delta = event.position - last;
        if delta.x.as_f32().abs() + delta.y.as_f32().abs() > 2.0 {
            self.mouse_dragged = true;
        }
        self.mouse_drag = Some(event.position);
        self.mouse_samples.push((
            Instant::now(),
            event.position.x.as_f32(),
            event.position.y.as_f32(),
        ));
        if self.mouse_samples.len() > 20 {
            self.mouse_samples.remove(0);
        }
        if self.mouse_dragged && self.zoom.is_zoomed() && self.zoom.pan(delta) {
            cx.notify();
        }
    }

    pub(super) fn on_mouse_up(
        &mut self,
        _event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dragged = self.mouse_dragged;
        self.mouse_drag = None;
        if !dragged || !self.zoom.is_zoomed() {
            self.mouse_samples.clear();
            return;
        }
        let (vx, vy) = touch_velocity(&self.mouse_samples);
        self.mouse_samples.clear();
        if self.zoom.fling(point(px(vx), px(vy))) {
            self.zoom_animating = true;
            self.ensure_timer(window, cx);
            cx.notify();
        }
    }

    pub(super) fn on_pinch(
        &mut self,
        event: &PinchEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let center = self.local(event.position);
        if event.phase == TouchPhase::Started {
            // A pinch supersedes an in-flight single-finger gesture and stops
            // any pager settle.
            self.drag = None;
            self.pager.cancel_momentum();
        }
        match event.phase {
            TouchPhase::Started => self.zoom.begin_pinch(center),
            TouchPhase::Moved => self.zoom.pinch(center, 1.0 + event.delta),
            TouchPhase::Ended | TouchPhase::Cancelled => self.zoom.end_pinch(),
        }
        self.zoom_animating = true;
        self.ensure_timer(window, cx);
        cx.notify();
    }

    pub(super) fn on_touch_drag(
        &mut self,
        event: &TouchDragEvent,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let local = event.position - bounds.origin;
        match event.phase {
            TouchPhase::Started => {
                if !self.touch_hits_media(local) {
                    return;
                }
                // Claim the touch: no platform pan and no post-release fling.
                window.prevent_default();
                let start = event.start_position - bounds.origin;
                let mode = if self.zoom.is_zoomed() {
                    // A touch-down stops any in-flight pager settle or pan
                    // coast even though a zoomed gesture starts undecided.
                    self.pager.cancel_momentum();
                    self.zoom.stop_pan();
                    DragMode::Undecided
                } else {
                    self.pager.begin_drag(start);
                    DragMode::Pager
                };
                self.drag = Some(TouchDrag {
                    start,
                    last: start,
                    samples: vec![(Instant::now(), start.x.as_f32(), start.y.as_f32())],
                    mode,
                    moved: false,
                });
                cx.notify();
            }
            TouchPhase::Moved => {
                let Some(mut drag) = self.drag.take() else {
                    return;
                };
                self.advance_touch(&mut drag, local);
                self.drag = Some(drag);
                cx.notify();
            }
            TouchPhase::Ended => {
                let Some(mut drag) = self.drag.take() else {
                    return;
                };
                self.finish_touch(&mut drag, local, window, cx);
                cx.notify();
            }
            TouchPhase::Cancelled => {
                if let Some(drag) = self.drag.take() {
                    if drag.mode == DragMode::Pager {
                        self.pager.cancel();
                        self.ensure_timer(window, cx);
                    }
                }
                cx.notify();
            }
        }
    }

    /// Whether the zoomed image cannot move further in `dx`'s direction
    /// (it is flush with that viewport edge).
    fn zoom_at_edge(&self, dx: f32) -> bool {
        let bounds = self.zoom.image_bounds();
        let left = bounds.origin.x.as_f32();
        let right = left + bounds.size.width.as_f32();
        if dx > 0.0 {
            left >= -0.5
        } else {
            right <= self.width + 0.5
        }
    }

    fn advance_touch(&mut self, drag: &mut TouchDrag, position: Point<Pixels>) {
        let travel = position - drag.start;
        if !drag.moved && travel.magnitude() > f64::from(TOUCH_SLOP) {
            drag.moved = true;
        }
        drag.samples.push((Instant::now(), position.x.as_f32(), position.y.as_f32()));
        if drag.samples.len() > 20 {
            drag.samples.remove(0);
        }

        if drag.mode == DragMode::Undecided && drag.moved {
            let horizontal = travel.x.abs() >= travel.y.abs();
            if horizontal {
                if self.zoom.can_pan_x() {
                    drag.mode = DragMode::Pan;
                } else {
                    // The image cannot move on x: hand the gesture to the
                    // pager from the last position (pre-handoff travel has
                    // already been consumed by the pan).
                    self.pager.begin_drag(drag.last);
                    drag.mode = DragMode::Pager;
                }
            } else if self.zoom.can_pan_y() {
                drag.mode = DragMode::Pan;
            }
        }

        match drag.mode {
            DragMode::Pager => {
                self.pager.drag(position);
            }
            DragMode::Pan => {
                let delta = position - drag.last;
                let horizontal = delta.x.abs() >= delta.y.abs();
                if horizontal && delta.x.as_f32() != 0.0 && self.zoom_at_edge(delta.x.as_f32()) {
                    // The image is already flush with the edge in the drag
                    // direction: hand this axis to the pager for the rest of
                    // the gesture.
                    self.pager.begin_drag(drag.last);
                    drag.mode = DragMode::Pager;
                    self.pager.drag(position);
                } else {
                    let _ = self.zoom.pan(delta);
                }
            }
            DragMode::Undecided => {}
        }
        drag.last = position;
    }

    fn finish_touch(
        &mut self,
        drag: &mut TouchDrag,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        drag.samples.push((Instant::now(), position.x.as_f32(), position.y.as_f32()));
        let (velocity_x, velocity_y) = touch_velocity(&drag.samples);

        match drag.mode {
            DragMode::Pager if drag.moved => {
                if self.pager.end_drag(velocity_x) {
                    self.ensure_timer(window, cx);
                }
            }
            DragMode::Pager => {
                // A tap that never moved: no page change, treat as chrome /
                // third-page tap. `begin_drag` stopped any settle already.
                let _ = self.pager.end_drag(0.0);
                self.buffer_tap(drag.start, window, cx);
            }
            DragMode::Pan => {
                // Continue the pan with the release velocity; it decays and
                // clamps exactly like `ZoomState::pan`.
                if self.zoom.fling(point(px(velocity_x), px(velocity_y))) {
                    self.zoom_animating = true;
                    self.ensure_timer(window, cx);
                }
            }
            DragMode::Undecided => {
                if !drag.moved {
                    self.buffer_tap(drag.start, window, cx);
                }
            }
        }
    }

    fn buffer_tap(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let now = Instant::now();
        let double = self.last_tap.is_some_and(|(time, position)| {
            now.duration_since(time) <= DOUBLE_TAP
                && (at - position).magnitude() <= f64::from(TAP_SLOP)
        });
        if double {
            self.last_tap = None;
            if self.zoom.double_tap(at) {
                self.zoom_animating = true;
                self.ensure_timer(window, cx);
            }
        } else {
            self.last_tap = Some((now, at));
            if self.zoom.is_zoomed() {
                self.chrome = !self.chrome;
            } else {
                self.tap_action(at, window, cx);
            }
            cx.notify();
        }
    }
}

fn touch_velocity(samples: &[(Instant, f32, f32)]) -> (f32, f32) {
    let Some((last_time, last_x, last_y)) = samples.last().copied() else {
        return (0.0, 0.0);
    };
    let horizon = Duration::from_millis(100);
    let mut first = (last_time, last_x, last_y);
    for (time, x, y) in samples.iter().rev() {
        if last_time.duration_since(*time) <= horizon {
            first = (*time, *x, *y);
        } else {
            break;
        }
    }
    let dt = last_time.duration_since(first.0).as_secs_f32();
    if dt <= 0.001 {
        return (0.0, 0.0);
    }
    (
        ((last_x - first.1) / dt).clamp(-8000.0, 8000.0),
        ((last_y - first.2) / dt).clamp(-8000.0, 8000.0),
    )
}
