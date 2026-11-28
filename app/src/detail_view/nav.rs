//! Detail navigation: paging, Back/Esc ordering and index bookkeeping.

use gpui::*;

use super::{DetailEvent, DetailView};

impl DetailView {
    /// Position shown in the app bar: `(current + 1, count)`.
    pub(crate) fn nav_state(&self) -> (usize, usize) {
        let count = self.model.post_count();
        let current = self.pager.current().min(count.saturating_sub(1));
        (current + 1, count)
    }

    /// Whether the viewer's chrome is showing. The app bar follows it, so the
    /// immersive view has no chrome at all.
    pub(crate) fn chrome_visible(&self) -> bool {
        self.chrome
    }

    /// Toggle the facts sheet (the app bar and the bottom pill share it).
    pub(crate) fn toggle_facts(&mut self, cx: &mut Context<Self>) {
        self.sheet_open = !self.sheet_open;
        cx.notify();
    }
    pub(crate) fn page_by(&mut self, delta: i32, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.model.post_count();
        if count == 0 {
            return;
        }
        let current = self.pager.current().min(count - 1) as i64;
        let target = (current + i64::from(delta)).clamp(0, count as i64 - 1) as f32;
        if (target - self.pager.page()).abs() < 0.01 {
            return;
        }
        // `PagerState` has no public animated "settle to page" entry point;
        // `jump_to` is the only way to move without a gesture. Keyboard and
        // chevron paging therefore snaps (drag paging still springs).
        self.pager.jump_to(target);
        self.sync_current(window, cx);
        cx.notify();
    }

    /// Back order: zoom → reset; sheet → close; otherwise close the viewer.
    pub(crate) fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.zoom.is_zoomed() {
            self.zoom.reset();
            self.zoom_animating = false;
            cx.notify();
        } else if self.sheet_open {
            self.sheet_open = false;
            cx.notify();
        } else {
            self.stop_video(window);
            cx.emit(DetailEvent::Close);
        }
    }

    pub(super) fn on_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.to_ascii_lowercase();
        let shift = event.keystroke.modifiers.shift;
        if self.on_video_key(&key, shift, window, cx) {
            return;
        }
        match key.as_str() {
            "escape" | "browserback" | "back" => self.back(window, cx),
            "left" | "arrowleft" | "pageup" => self.page_by(-1, window, cx),
            "right" | "arrowright" | "pagedown" => self.page_by(1, window, cx),
            _ => {}
        }
    }

    /// Called every tick and after programmatic paging. Emits
    /// `IndexChanged` and resets zoom/video when the centre post changes.
    pub(super) fn sync_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.model.post_count();
        if count == 0 {
            return;
        }
        let current = self.pager.current().min(count - 1);
        if current == self.last_current {
            return;
        }
        self.last_current = current;
        self.zoom.reset();
        self.zoom_animating = false;
        self.stop_video(window);
        cx.emit(DetailEvent::IndexChanged(current));
    }
}
