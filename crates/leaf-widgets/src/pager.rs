//! Continuous-coordinate horizontal pager modelled on Flutter's `PageView` /
//! `PageScrollPhysics`.
//!
//! The single source of truth is [`PagerState::page`], a continuous coordinate
//! in `0..=count-1` measured in pages. A drag applies the finger offset from
//! the gesture start to it, the release selects one integer target from the
//! current coordinate plus release velocity, and an interruptible spring
//! settles there. No offset/target pair is ever stored.
use std::time::Duration;
use gpui::{Point, Pixels, SpringConfig, SpringState, point, px};
const AXIS_SLOP: f32 = 4.0; // px before the drag commits to an axis
const VERTICAL_RATIO: f32 = 1.9; // vertical if |dy| > 1.9 * |dx|
const MAX_STEP: f32 = 0.033; // largest spring step (s)
const SETTLE_POS_EPS: f32 = 1e-3;
const SETTLE_VEL_EPS: f32 = 0.01;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PagerPhase {
    Idle,
    Dragging,
    Settling,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DragAxis {
    Undecided,
    Horizontal,
    Vertical,
}
/// One rendered page slot: which item, and its left edge in page-width
/// fractions (`-1.0..=count`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slot {
    pub index: usize,
    pub left: f32,
}
/// The pager's entire retained state. The app owns one inside its detail view
/// and feeds it pointer samples; it never allocates per frame.
pub struct PagerState {
    page: f32,
    count: usize,
    width: f32,
    phase: PagerPhase,
    /// Window scale factor for Flutter's velocity tolerance. Defaults to 1.0;
    /// the app should call [`PagerState::set_scale_factor`] per paint.
    scale_factor: f32,
    start: Point<Pixels>,
    start_page: f32,
    axis: DragAxis,
    target: f32,
    velocity: f32, // pages/s while settling
}
impl Default for PagerState {
    fn default() -> Self {
        Self::new()
    }
}
impl PagerState {
    pub fn new() -> Self {
        Self {
            page: 0.0,
            count: 0,
            width: 0.0,
            phase: PagerPhase::Idle,
            scale_factor: 1.0,
            start: point(px(0.), px(0.)),
            start_page: 0.0,
            axis: DragAxis::Undecided,
            target: 0.0,
            velocity: 0.0,
        }
    }
    pub fn count(&self) -> usize {
        self.count
    }
    pub fn page(&self) -> f32 {
        self.page
    }
    pub fn current(&self) -> usize {
        self.page.round().max(0.0) as usize
    }
    pub fn phase(&self) -> PagerPhase {
        self.phase
    }
    pub fn is_animating(&self) -> bool {
        self.phase == PagerPhase::Settling
    }
    /// Window scale factor (`Window::scale_factor`). Flutter's release
    /// tolerance is `1 / (0.050 * devicePixelRatio)` logical px/s.
    pub fn set_scale_factor(&mut self, scale: f32) {
        self.scale_factor = if scale.is_finite() { scale.max(0.1) } else { 1.0 };
    }
    fn max_page(&self) -> f32 {
        if self.count == 0 { 0.0 } else { (self.count - 1) as f32 }
    }
    fn clamp_page(&self, page: f32) -> f32 {
        if page.is_finite() { page.clamp(0.0, self.max_page()) } else { self.page }
    }
    pub fn set_count(&mut self, count: usize) {
        self.count = count;
        self.page = self.clamp_page(self.page);
        self.target = self.clamp_page(self.target);
        if count <= 1 {
            self.phase = PagerPhase::Idle;
            self.velocity = 0.0;
            self.target = self.page;
        }
    }
    pub fn set_width(&mut self, width: f32) {
        self.width = if width.is_finite() { width.max(0.0) } else { 0.0 };
        // The pointer coordinate space changed: drop the gesture and settle
        // but keep the fractional page (Flutter preserves the page on resize).
        self.phase = PagerPhase::Idle;
        self.axis = DragAxis::Undecided;
        self.velocity = 0.0;
        self.target = self.page;
    }
    /// Stop any in-flight settle and keep the current fractional position.
    pub fn cancel_momentum(&mut self) {
        self.phase = PagerPhase::Idle;
        self.velocity = 0.0;
        self.target = self.page;
        self.axis = DragAxis::Undecided;
    }
    /// Begin (or take over) a gesture. A running settle is dropped at the
    /// currently painted fractional page: nothing needs grabbing because
    /// `page` already is what is on screen.
    pub fn begin_drag(&mut self, pos: Point<Pixels>) {
        self.phase = PagerPhase::Dragging;
        self.start = pos;
        self.start_page = self.page;
        self.axis = DragAxis::Undecided;
        self.velocity = 0.0;
        self.target = self.page;
    }
    /// Apply a move sample; returns true when the page coordinate changed.
    pub fn drag(&mut self, pos: Point<Pixels>) -> bool {
        if self.phase != PagerPhase::Dragging {
            return false;
        }
        let dx = pos.x.as_f32() - self.start.x.as_f32();
        let dy = pos.y.as_f32() - self.start.y.as_f32();
        if self.axis == DragAxis::Undecided {
            if dx.abs() <= AXIS_SLOP && dy.abs() <= AXIS_SLOP {
                return false;
            }
            self.axis = if dy.abs() > VERTICAL_RATIO * dx.abs() {
                DragAxis::Vertical
            } else {
                DragAxis::Horizontal
            };
        }
        if self.axis != DragAxis::Horizontal || self.width <= 0.0 {
            return false;
        }
        // Flutter: pixels -= primaryDelta, anchored at the gesture start so a
        // clamped end cannot accumulate debt against a reversal.
        let next = self.clamp_page(self.start_page - dx / self.width);
        if (next - self.page).abs() > f32::EPSILON {
            self.page = next;
            true
        } else {
            false
        }
    }
    /// Finger lifted. `velocity_x` is px/s (positive = finger moving right).
    /// Returns true when a settle animation starts.
    pub fn end_drag(&mut self, velocity_x: f32) -> bool {
        if self.phase != PagerPhase::Dragging {
            return false;
        }
        if self.count == 0 {
            self.page = 0.0;
            self.phase = PagerPhase::Idle;
            self.velocity = 0.0;
            return false;
        }
        let max = self.max_page();
        let v_scroll = -velocity_x;
        let tol = 1.0 / (0.05 * self.scale_factor);
        let (target, v_pages);
        if self.axis == DragAxis::Vertical {
            // A vertical gesture never moved the page; snap back without
            // carrying horizontal velocity.
            target = self.page.round().clamp(0.0, max);
            v_pages = 0.0;
        } else if (self.page <= 0.0 && v_scroll <= 0.0)
            || (self.page >= max && v_scroll >= 0.0)
        {
            // ClampingScrollPhysics: outward motion at an end does nothing at
            // all, not even a snap back.
            target = self.page;
            v_pages = 0.0;
        } else {
            // _getTargetPixels: nudge by half a page in the release
            // direction, then round (Rust rounds half away from zero, like
            // Dart). At most one page per release.
            let mut p = self.page;
            if v_scroll < -tol {
                p -= 0.5;
            } else if v_scroll > tol {
                p += 0.5;
            }
            target = p.round().clamp(0.0, max);
            v_pages = if self.width > 0.0 { v_scroll / self.width } else { 0.0 };
        }
        self.begin_settle(target, v_pages)
    }
    /// Gesture cancelled: snap back to the nearest page.
    pub fn cancel(&mut self) -> bool {
        if self.count == 0 {
            self.page = 0.0;
            self.phase = PagerPhase::Idle;
            self.velocity = 0.0;
            return false;
        }
        self.axis = DragAxis::Undecided;
        let target = self.page.round().clamp(0.0, self.max_page());
        self.begin_settle(target, 0.0)
    }
    /// Advance any settle animation. Returns true while it still runs.
    pub fn tick(&mut self, dt: Duration) -> bool {
        if self.phase != PagerPhase::Settling {
            return false;
        }
        if reduce_motion() {
            self.page = self.target;
            self.velocity = 0.0;
            self.phase = PagerPhase::Idle;
            return false;
        }
        let dt = dt.as_secs_f32().clamp(0.0, MAX_STEP);
        if dt <= 0.0 {
            return true;
        }
        let next = pager_spring().step(
            SpringState { position: self.page, velocity: self.velocity },
            self.target,
            dt,
        );
        self.page = self.clamp_page(next.position);
        self.velocity = next.velocity;
        if (self.page - self.target).abs() < SETTLE_POS_EPS
            && self.velocity.abs() < SETTLE_VEL_EPS
        {
            self.page = self.target;
            self.velocity = 0.0;
            self.phase = PagerPhase::Idle;
            false
        } else {
            true
        }
    }
    pub fn jump_to(&mut self, page: f32) {
        self.page = self.clamp_page(page);
        self.target = self.page;
        self.velocity = 0.0;
        self.phase = PagerPhase::Idle;
        self.axis = DragAxis::Undecided;
    }
    /// The slots to render: `floor(page) - 1 ..= floor(page) + 2`, clamped to
    /// valid indices. `left` is in page-width fractions (`index - page`).
    pub fn slots(&self) -> impl Iterator<Item = Slot> + '_ {
        let page = self.page;
        let count = self.count as isize;
        let anchor = page.floor() as isize;
        ((anchor - 1)..=(anchor + 2)).filter_map(move |index| {
            (index >= 0 && index < count).then(|| Slot {
                index: index as usize,
                left: index as f32 - page,
            })
        })
    }
    fn begin_settle(&mut self, target: f32, velocity: f32) -> bool {
        let target = self.clamp_page(target);
        self.target = target;
        self.velocity = if velocity.is_finite() { velocity } else { 0.0 };
        if (target - self.page).abs() < SETTLE_POS_EPS || reduce_motion() {
            self.page = target;
            self.velocity = 0.0;
            self.phase = PagerPhase::Idle;
            return false;
        }
        self.phase = PagerPhase::Settling;
        true
    }
}
/// Flutter's default scroll spring: mass 0.5, stiffness 100, damping ratio
/// 1.1 (damping = 2 * 1.1 * sqrt(100 * 0.5) = 15.556).
fn pager_spring() -> SpringConfig {
    SpringConfig::new(100.0, 15.556_35, 0.5)
}
#[cfg(test)]
std::thread_local! {
    static FORCE_REDUCE_MOTION: std::cell::Cell<Option<bool>> =
        const { std::cell::Cell::new(None) };
}
fn reduce_motion() -> bool {
    #[cfg(test)]
    if let Some(forced) = FORCE_REDUCE_MOTION.with(|cell| cell.get()) {
        return forced;
    }
    reduce_motion_from(std::env::var("LEAFBOORU_REDUCE_MOTION").ok().as_deref())
}
fn reduce_motion_from(value: Option<&str>) -> bool {
    value
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "on" | "yes"))
        .unwrap_or(false)
}
#[cfg(test)]
mod tests {
    use super::*;
    fn force(value: Option<bool>) {
        FORCE_REDUCE_MOTION.with(|cell| cell.set(value));
    }
    fn close(a: f32, b: f32) {
        assert!((a - b).abs() < 1e-4, "expected {b}, got {a}");
    }
    fn settle(p: &mut PagerState) {
        for _ in 0..1000 {
            if !p.tick(Duration::from_millis(16)) {
                return;
            }
        }
        panic!("pager did not settle");
    }
    fn ready(count: usize) -> PagerState {
        force(Some(false));
        let mut p = PagerState::new();
        p.set_count(count);
        p.set_width(100.0);
        p
    }
    fn at(x: f32, y: f32) -> Point<Pixels> {
        point(px(x), px(y))
    }
    #[test]
    fn page_clamps_at_both_ends() {
        let mut p = ready(3);
        p.begin_drag(at(0., 0.));
        p.drag(at(500., 0.));
        close(p.page(), 0.0);
        p.drag(at(-500., 0.));
        close(p.page(), 2.0);
        p.drag(at(1000., 0.));
        close(p.page(), 0.0);
    }
    #[test]
    fn release_snaps_by_direction_and_rounds_half_away() {
        let mut p = ready(3);
        p.begin_drag(at(0., 0.));
        assert!(p.drag(at(-10., 0.)));
        close(p.page(), 0.1);
        assert!(p.end_drag(-500.0));
        settle(&mut p);
        close(p.page(), 1.0);
        let mut p = ready(3);
        p.jump_to(0.5);
        p.begin_drag(at(0., 0.));
        assert!(p.end_drag(0.0));
        settle(&mut p);
        close(p.page(), 1.0);
        let mut p = ready(3);
        p.jump_to(0.49);
        p.begin_drag(at(0., 0.));
        assert!(p.end_drag(0.0));
        settle(&mut p);
        close(p.page(), 0.0);
    }
    #[test]
    fn outward_release_at_an_end_is_a_no_op() {
        let mut p = ready(3);
        p.begin_drag(at(0., 0.));
        p.drag(at(20., 0.));
        close(p.page(), 0.0);
        assert!(!p.end_drag(500.0));
        assert_eq!(p.phase(), PagerPhase::Idle);
        p.jump_to(2.0);
        p.begin_drag(at(0., 0.));
        p.drag(at(-20., 0.));
        close(p.page(), 2.0);
        assert!(!p.end_drag(-500.0));
        assert_eq!(p.phase(), PagerPhase::Idle);
    }
    #[test]
    fn a_release_moves_at_most_one_page() {
        let mut p = ready(10);
        p.jump_to(0.1);
        p.begin_drag(at(0., 0.));
        assert!(p.end_drag(-100_000.0));
        settle(&mut p);
        close(p.page(), 1.0);
    }
    #[test]
    fn vertical_gesture_never_changes_page() {
        let mut p = ready(3);
        p.begin_drag(at(0., 0.));
        assert!(!p.drag(at(2., 20.)));
        p.drag(at(-500., 40.));
        close(p.page(), 0.0);
        assert!(!p.end_drag(-2000.0));
        close(p.page(), 0.0);
    }
    #[test]
    fn a_new_drag_interrupts_a_settle_at_the_fractional_page() {
        let mut p = ready(3);
        p.begin_drag(at(0., 0.));
        p.drag(at(-10., 0.));
        assert!(p.end_drag(-500.0));
        assert!(p.is_animating());
        for _ in 0..3 {
            p.tick(Duration::from_millis(16));
        }
        let painted = p.page();
        assert!(painted > 0.0 && painted < 1.0);
        p.begin_drag(at(0., 0.)); // grab: settle stops at `painted`
        assert!(!p.is_animating());
        close(p.page(), painted);
        assert!(p.drag(at(-10., 0.)));
        close(p.page(), (painted + 0.1).min(1.0));
    }
    #[test]
    fn slots_cover_the_anchor_plus_two_and_skip_out_of_range() {
        let mut p = ready(5);
        p.jump_to(1.5);
        let slots: Vec<_> = p.slots().collect();
        let layout: Vec<_> = slots.iter().map(|s| (s.index, s.left)).collect();
        assert_eq!(layout.len(), 4);
        assert_eq!(layout[0].0, 0);
        close(layout[0].1, -1.5);
        assert_eq!(layout[3].0, 3);
        close(layout[3].1, 1.5);
        p.jump_to(0.0);
        let slots: Vec<_> = p.slots().map(|s| (s.index, s.left)).collect();
        assert_eq!(slots.len(), 3);
        assert_eq!(slots[0], (0, 0.0));
        assert_eq!(slots[2].0, 2);
        p.jump_to(4.0);
        let slots: Vec<_> = p.slots().map(|s| (s.index, s.left)).collect();
        assert_eq!(slots.len(), 2);
        assert_eq!(slots[0].0, 3);
        close(slots[0].1, -1.0);
        assert_eq!(slots[1], (4, 0.0));
    }
    #[test]
    fn reduce_motion_commits_without_animating() {
        let mut p = ready(3);
        force(Some(true));
        p.begin_drag(at(0., 0.));
        p.drag(at(-10., 0.));
        assert!(!p.end_drag(-500.0));
        close(p.page(), 1.0);
        assert_eq!(p.phase(), PagerPhase::Idle);
        assert!(reduce_motion_from(Some("1")));
        assert!(reduce_motion_from(Some("TRUE")));
        assert!(reduce_motion_from(Some(" on ")));
        assert!(reduce_motion_from(Some("yes")));
        assert!(!reduce_motion_from(Some("0")));
        assert!(!reduce_motion_from(None));
    }
}
