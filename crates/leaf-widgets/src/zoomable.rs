//! Pinch / pan / double-tap zoom state for detail media.
//!
//! Geometry follows the Flutter reference: `scale` is relative to the
//! contained (fit) size, so 1.0 is rest, and `tx`/`ty` are a translation in
//! logical pixels from the centred resting place. Pan is clamped to the image
//! overflow per axis with no rubber band.
use std::time::Duration;
use gpui::{Bounds, Point, Pixels, Size, point, px, size};
const MIN_SCALE: f32 = 1.0;
const MAX_SCALE: f32 = 5.0;
const DOUBLE_TAP_SCALE: f32 = 2.5;
const ZOOM_DURATION: f32 = 0.2;
const MAX_STEP: f32 = 0.033;
const ZOOMED_EPS: f32 = 1.001;
/// Release velocity below this (logical px/s) is not a fling.
const FLING_MIN_VELOCITY: f32 = 60.0;
/// A pan speed below this (logical px/s) has settled.
const FLING_STOP_VELOCITY: f32 = 12.0;
/// Exponential decay rate for the release fling (1/s). At 4/s a 2000 px/s
/// fling is down to the stop threshold in ~0.5 s: a short, one-shot coast.
const PAN_FRICTION: f32 = 4.0;
struct ZoomAnim {
    from_scale: f32,
    from_tx: f32,
    from_ty: f32,
    to_scale: f32,
    to_tx: f32,
    to_ty: f32,
    elapsed: f32,
}
/// A release-velocity pan coast: translation advances at a decaying velocity
/// until it is slow or hits a clamp edge.
#[derive(Clone, Copy)]
struct PanInertia {
    vx: f32,
    vy: f32,
}
#[derive(Clone, Copy)]
struct PinchAnchor {
    #[allow(dead_code)] // part of the gesture snapshot; not needed by the pure update
    scale: f32,
    #[allow(dead_code)]
    tx: f32,
    #[allow(dead_code)]
    ty: f32,
    /// Content-local pixel under the gesture's focal point.
    point: Point<f32>,
}
/// The zoom transform and its animation state. The app owns one inside its
/// detail view and renders the media rect from `image_bounds()`.
pub struct ZoomState {
    scale: f32,
    tx: f32,
    ty: f32,
    viewport: Size<Pixels>,
    /// Size of the media at scale 1.0 (contained in the viewport).
    content: Size<Pixels>,
    anim: Option<ZoomAnim>,
    pinch: Option<PinchAnchor>,
    inertia: Option<PanInertia>,
}
impl Default for ZoomState {
    fn default() -> Self {
        Self::new()
    }
}
impl ZoomState {
    pub fn new() -> Self {
        Self {
            scale: 1.0,
            tx: 0.0,
            ty: 0.0,
            viewport: size(px(0.), px(0.)),
            content: size(px(0.), px(0.)),
            anim: None,
            pinch: None,
            inertia: None,
        }
    }
    pub fn scale(&self) -> f32 {
        self.scale
    }
    /// True when the media is zoomed in enough that vertical drags should pan
    /// instead of dismiss, and horizontal drags should pan instead of page.
    pub fn is_zoomed(&self) -> bool {
        self.scale > 1.001
    }
    /// True when the full native-resolution tier should be shown.
    pub fn wants_full_res(&self) -> bool {
        self.scale > 1.1
    }
    pub fn set_bounds(&mut self, viewport: Size<Pixels>, contained: Size<Pixels>) {
        self.viewport = size(px(viewport.width.as_f32().max(0.0)), px(viewport.height.as_f32().max(0.0)));
        self.content = size(px(contained.width.as_f32().max(0.0)), px(contained.height.as_f32().max(0.0)));
        self.pinch = None;
        if (self.scale - 1.0).abs() < 1e-6 {
            self.scale = 1.0;
            self.tx = 0.0;
            self.ty = 0.0;
        }
        self.clamp_translation();
    }
    /// The media rect inside the viewport at the current scale/translation.
    pub fn image_bounds(&self) -> Bounds<Pixels> {
        let viewport_width = self.viewport.width.as_f32();
        let viewport_height = self.viewport.height.as_f32();
        let width = self.content.width.as_f32() * self.scale;
        let height = self.content.height.as_f32() * self.scale;
        let x = (viewport_width - width) * 0.5 + self.tx;
        let y = (viewport_height - height) * 0.5 + self.ty;
        Bounds::new(point(px(x), px(y)), size(px(width), px(height)))
    }
    pub fn reset(&mut self) {
        self.scale = 1.0;
        self.tx = 0.0;
        self.ty = 0.0;
        self.anim = None;
        self.pinch = None;
        self.inertia = None;
    }
    /// Stop a release-velocity pan without moving anything (a new gesture is
    /// taking over).
    pub fn stop_pan(&mut self) {
        self.inertia = None;
    }
    /// A two-finger gesture began around `center` (window-local).
    pub fn begin_pinch(&mut self, center: Point<Pixels>) {
        if self.scale <= 0.0 {
            return;
        }
        self.anim = None;
        self.inertia = None;
        let (origin_x, origin_y) = self.image_origin();
        let point = point(
            (center.x.as_f32() - origin_x) / self.scale,
            (center.y.as_f32() - origin_y) / self.scale,
        );
        self.pinch = Some(PinchAnchor {
            scale: self.scale,
            tx: self.tx,
            ty: self.ty,
            point,
        });
    }
    /// Relative scale factor since the previous sample (1.02 = 2 % larger).
    pub fn pinch(&mut self, center: Point<Pixels>, factor: f32) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        if self.pinch.is_none() {
            self.begin_pinch(center);
        }
        let Some(anchor) = self.pinch else {
            return;
        };
        let new_scale = (self.scale * factor).clamp(MIN_SCALE, MAX_SCALE);
        self.anim = None;
        // Keep the content point that was under the focal point at gesture
        // start under the current focal point. This is the centre-based focal
        // anchor written in content coordinates; for a stationary focal point
        // it is algebraically `t' = (F - vpc)(1 - k) + t·k` with vpc the
        // viewport centre. It additionally follows a moving two-finger
        // centroid, which the reference's focal term intends.
        let viewport_width = self.viewport.width.as_f32();
        let viewport_height = self.viewport.height.as_f32();
        let width = self.content.width.as_f32() * new_scale;
        let height = self.content.height.as_f32() * new_scale;
        self.scale = new_scale;
        self.tx = center.x.as_f32() - anchor.point.x * new_scale - (viewport_width - width) * 0.5;
        self.ty = center.y.as_f32() - anchor.point.y * new_scale - (viewport_height - height) * 0.5;
        self.clamp_translation();
    }
    pub fn end_pinch(&mut self) {
        self.pinch = None;
        if self.scale <= ZOOMED_EPS {
            self.reset();
        } else {
            self.scale = self.scale.clamp(MIN_SCALE, MAX_SCALE);
            self.clamp_translation();
        }
    }
    /// One-finger pan while zoomed. Returns false when the requested axis
    /// cannot move (hand the gesture back to the pager).
    pub fn pan(&mut self, delta: Point<Pixels>) -> bool {
        let dx = delta.x.as_f32();
        let dy = delta.y.as_f32();
        if !dx.is_finite() || !dy.is_finite() || (dx == 0.0 && dy == 0.0) {
            return false;
        }
        self.anim = None;
        self.inertia = None;
        let mut moved = false;
        let mut blocked = false;
        if dx != 0.0 {
            if self.can_pan_x() {
                self.tx += dx;
                moved = true;
            } else {
                blocked = true;
            }
        }
        if dy != 0.0 {
            if self.can_pan_y() {
                self.ty += dy;
                moved = true;
            } else {
                blocked = true;
            }
        }
        self.clamp_translation();
        moved && !blocked
    }
    pub fn can_pan_x(&self) -> bool {
        self.content.width.as_f32() * self.scale > self.viewport.width.as_f32()
    }
    pub fn can_pan_y(&self) -> bool {
        self.content.height.as_f32() * self.scale > self.viewport.height.as_f32()
    }
    /// Double tap: toggle between 1.0 and 2.5 around `at`, animated.
    /// Returns true when the state changed.
    pub fn double_tap(&mut self, at: Point<Pixels>) -> bool {
        let (to_scale, mut to_tx, mut to_ty) = if self.scale > ZOOMED_EPS {
            (MIN_SCALE, 0.0, 0.0)
        } else {
            let to_scale = DOUBLE_TAP_SCALE.clamp(MIN_SCALE, MAX_SCALE);
            let k = to_scale / self.scale;
            let vpc_x = self.viewport.width.as_f32() * 0.5;
            let vpc_y = self.viewport.height.as_f32() * 0.5;
            (
                to_scale,
                (at.x.as_f32() - vpc_x) * (1.0 - k) + self.tx * k,
                (at.y.as_f32() - vpc_y) * (1.0 - k) + self.ty * k,
            )
        };
        (to_tx, to_ty) = self.clamp_at(to_scale, to_tx, to_ty);
        if (to_scale - self.scale).abs() < f32::EPSILON
            && (to_tx - self.tx).abs() < 1e-6
            && (to_ty - self.ty).abs() < 1e-6
        {
            return false;
        }
        self.pinch = None;
        self.inertia = None;
        if reduce_motion() {
            self.scale = to_scale;
            self.tx = to_tx;
            self.ty = to_ty;
            self.clamp_translation();
            self.anim = None;
        } else {
            self.anim = Some(ZoomAnim {
                from_scale: self.scale,
                from_tx: self.tx,
                from_ty: self.ty,
                to_scale,
                to_tx,
                to_ty,
                elapsed: 0.0,
            });
        }
        true
    }
    /// Pointer released with velocity `velocity` (logical px/s, positive =
    /// right/down). Continues the pan with a decaying velocity, clamped to the
    /// same per-axis bounds as `pan`. Returns true when a coast starts.
    pub fn fling(&mut self, velocity: Point<Pixels>) -> bool {
        if !self.is_zoomed() || reduce_motion() {
            self.inertia = None;
            return false;
        }
        let mut vx = velocity.x.as_f32();
        let mut vy = velocity.y.as_f32();
        if !vx.is_finite() || !vy.is_finite() {
            self.inertia = None;
            return false;
        }
        // A component that cannot pan, or that is already flush with the edge
        // in its direction, contributes nothing.
        if !self.can_pan_x() || self.at_x_edge(vx) {
            vx = 0.0;
        }
        if !self.can_pan_y() || self.at_y_edge(vy) {
            vy = 0.0;
        }
        if vx.hypot(vy) < FLING_MIN_VELOCITY {
            self.inertia = None;
            return false;
        }
        self.anim = None;
        self.pinch = None;
        self.inertia = Some(PanInertia { vx, vy });
        true
    }
    fn max_tx(&self) -> f32 {
        ((self.content.width.as_f32() * self.scale - self.viewport.width.as_f32()) * 0.5).max(0.0)
    }
    fn max_ty(&self) -> f32 {
        ((self.content.height.as_f32() * self.scale - self.viewport.height.as_f32()) * 0.5).max(0.0)
    }
    fn at_x_edge(&self, vx: f32) -> bool {
        let max = self.max_tx();
        max <= 0.0 || (vx > 0.0 && self.tx >= max - 0.5) || (vx < 0.0 && self.tx <= -max + 0.5)
    }
    fn at_y_edge(&self, vy: f32) -> bool {
        let max = self.max_ty();
        max <= 0.0 || (vy > 0.0 && self.ty >= max - 0.5) || (vy < 0.0 && self.ty <= -max + 0.5)
    }
    /// Advance any animation. Returns true while it still runs.
    pub fn tick(&mut self, dt: Duration) -> bool {
        if self.anim.is_some() {
            return self.tick_zoom(dt);
        }
        self.tick_inertia(dt)
    }
    fn tick_zoom(&mut self, dt: Duration) -> bool {
        let Some(anim) = self.anim.as_ref() else {
            return false;
        };
        if reduce_motion() {
            let (scale, tx, ty) = (anim.to_scale, anim.to_tx, anim.to_ty);
            self.scale = scale;
            self.tx = tx;
            self.ty = ty;
            self.clamp_translation();
            self.anim = None;
            return false;
        }
        let step = dt.as_secs_f32().clamp(0.0, MAX_STEP);
        let Some(anim) = self.anim.as_mut() else {
            return false;
        };
        anim.elapsed += step;
        let t = (anim.elapsed / ZOOM_DURATION).clamp(0.0, 1.0);
        let eased = ease_out_quint(t);
        self.scale = lerp(anim.from_scale, anim.to_scale, eased);
        self.tx = lerp(anim.from_tx, anim.to_tx, eased);
        self.ty = lerp(anim.from_ty, anim.to_ty, eased);
        if t >= 1.0 {
            self.scale = anim.to_scale;
            self.tx = anim.to_tx;
            self.ty = anim.to_ty;
            self.anim = None;
            self.clamp_translation();
            false
        } else {
            true
        }
    }
    fn tick_inertia(&mut self, dt: Duration) -> bool {
        let Some(mut inertia) = self.inertia else {
            return false;
        };
        if reduce_motion() {
            self.inertia = None;
            return false;
        }
        let step = dt.as_secs_f32().clamp(0.0, MAX_STEP);
        if step <= 0.0 {
            return true;
        }
        let dx = inertia.vx * step;
        let dy = inertia.vy * step;
        let (tx, ty) = self.clamp_at(self.scale, self.tx + dx, self.ty + dy);
        // Hitting a bound kills that component, so the coast settles instead
        // of pushing against the edge for the rest of the decay.
        if (tx - (self.tx + dx)).abs() > 0.01 {
            inertia.vx = 0.0;
        }
        if (ty - (self.ty + dy)).abs() > 0.01 {
            inertia.vy = 0.0;
        }
        self.tx = tx;
        self.ty = ty;
        let decay = (-PAN_FRICTION * step).exp();
        inertia.vx *= decay;
        inertia.vy *= decay;
        if inertia.vx.abs() < FLING_STOP_VELOCITY && inertia.vy.abs() < FLING_STOP_VELOCITY {
            self.inertia = None;
            return false;
        }
        self.inertia = Some(inertia);
        true
    }
    fn image_origin(&self) -> (f32, f32) {
        let width = self.content.width.as_f32() * self.scale;
        let height = self.content.height.as_f32() * self.scale;
        (
            (self.viewport.width.as_f32() - width) * 0.5 + self.tx,
            (self.viewport.height.as_f32() - height) * 0.5 + self.ty,
        )
    }
    /// Translation that keeps `contained * scale` centred plus `tx`/`ty`,
    /// clamped to the per-axis overflow.
    fn clamp_at(&self, scale: f32, tx: f32, ty: f32) -> (f32, f32) {
        let half_x =
            ((self.content.width.as_f32() * scale - self.viewport.width.as_f32()) * 0.5).max(0.0);
        let half_y =
            ((self.content.height.as_f32() * scale - self.viewport.height.as_f32()) * 0.5).max(0.0);
        let tx = if half_x == 0.0 { 0.0 } else { tx.clamp(-half_x, half_x) };
        let ty = if half_y == 0.0 { 0.0 } else { ty.clamp(-half_y, half_y) };
        (tx, ty)
    }
    fn clamp_translation(&mut self) {
        let (tx, ty) = self.clamp_at(self.scale, self.tx, self.ty);
        self.tx = tx;
        self.ty = ty;
    }
}
fn lerp(from: f32, to: f32, t: f32) -> f32 {
    from + (to - from) * t
}
fn ease_out_quint(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(5)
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
    std::env::var("LEAFBOORU_REDUCE_MOTION")
        .map(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "on" | "yes"
            )
        })
        .unwrap_or(false)
}
#[cfg(test)]
mod tests {
    use super::*;
    fn force_reduce_motion(value: Option<bool>) {
        FORCE_REDUCE_MOTION.with(|cell| cell.set(value));
    }
    fn assert_close(a: f32, b: f32) {
        assert!((a - b).abs() < 1e-3, "expected {b}, got {a}");
    }
    fn run_animation(zoom: &mut ZoomState) {
        for _ in 0..1000 {
            if !zoom.tick(Duration::from_millis(16)) {
                return;
            }
        }
        panic!("zoom animation did not finish");
    }
    fn zoom_state(viewport: (f32, f32), content: (f32, f32)) -> ZoomState {
        force_reduce_motion(Some(false));
        let mut zoom = ZoomState::new();
        zoom.set_bounds(size(px(viewport.0), px(viewport.1)), size(px(content.0), px(content.1)));
        zoom
    }
    /// The content-local point under a screen point, using the resting rect.
    fn content_point(zoom: &ZoomState, at: (f32, f32)) -> (f32, f32) {
        let bounds = zoom.image_bounds();
        (
            (at.0 - bounds.origin.x.as_f32()) / zoom.scale(),
            (at.1 - bounds.origin.y.as_f32()) / zoom.scale(),
        )
    }
    fn screen_point(zoom: &ZoomState, content: (f32, f32)) -> (f32, f32) {
        let bounds = zoom.image_bounds();
        (
            bounds.origin.x.as_f32() + content.0 * zoom.scale(),
            bounds.origin.y.as_f32() + content.1 * zoom.scale(),
        )
    }
    #[test]
    fn pinch_keeps_the_point_under_the_fingers_fixed() {
        let mut zoom = zoom_state((800.0, 600.0), (400.0, 300.0));
        let focal = (350.0, 280.0);
        let anchored = content_point(&zoom, focal);
        assert_close(anchored.0, 150.0);
        assert_close(anchored.1, 130.0);
        zoom.begin_pinch(point(px(focal.0), px(focal.1)));
        zoom.pinch(point(px(focal.0), px(focal.1)), 2.5);
        zoom.end_pinch();
        assert_close(zoom.scale(), 2.5);
        let after = screen_point(&zoom, anchored);
        assert_close(after.0, focal.0);
        assert_close(after.1, focal.1);
    }
    #[test]
    fn pinch_scale_is_clamped() {
        let mut zoom = zoom_state((800.0, 600.0), (200.0, 150.0));
        zoom.begin_pinch(point(px(400.0), px(300.0)));
        zoom.pinch(point(px(400.0), px(300.0)), 0.1);
        assert_close(zoom.scale(), 1.0);
        zoom.pinch(point(px(400.0), px(300.0)), 100.0);
        assert_close(zoom.scale(), 5.0);
    }
    #[test]
    fn pan_clamps_to_the_overflow_per_axis() {
        let mut zoom = zoom_state((800.0, 600.0), (400.0, 300.0));
        zoom.begin_pinch(point(px(400.0), px(300.0)));
        zoom.pinch(point(px(400.0), px(300.0)), 2.5);
        zoom.end_pinch();
        assert_close(zoom.image_bounds().origin.x.as_f32(), -100.0);
        assert!(zoom.pan(point(px(10_000.0), px(0.0))));
        assert_close(zoom.image_bounds().origin.x.as_f32(), 0.0);
        assert!(zoom.pan(point(px(-10_000.0), px(0.0))));
        assert_close(zoom.image_bounds().origin.x.as_f32(), -200.0);
        assert!(zoom.pan(point(px(0.0), px(10_000.0))));
        assert_close(zoom.image_bounds().origin.y.as_f32(), 0.0);
        assert!(zoom.pan(point(px(0.0), px(-10_000.0))));
        assert_close(zoom.image_bounds().origin.y.as_f32(), -150.0);
    }
    #[test]
    fn pan_reports_a_blocked_axis_for_handoff() {
        let mut zoom = zoom_state((800.0, 600.0), (800.0, 300.0));
        zoom.begin_pinch(point(px(400.0), px(300.0)));
        zoom.pinch(point(px(400.0), px(300.0)), 2.0);
        zoom.end_pinch();
        assert!(zoom.can_pan_x());
        assert!(!zoom.can_pan_y());
        assert!(!zoom.pan(point(px(0.0), px(10.0))));
        assert!(zoom.pan(point(px(10.0), px(0.0))));
        let mut identity = zoom_state((800.0, 600.0), (400.0, 300.0));
        assert!(!identity.can_pan_x());
        assert!(!identity.can_pan_y());
        assert!(!identity.pan(point(px(10.0), px(0.0))));
    }
    #[test]
    fn double_tap_toggles_and_anchors_at_the_tap() {
        let mut zoom = zoom_state((800.0, 600.0), (400.0, 300.0));
        let tap = (350.0, 280.0);
        let anchored = content_point(&zoom, tap);
        assert!(zoom.double_tap(point(px(tap.0), px(tap.1))));
        assert!(zoom.tick(Duration::from_millis(16)));
        run_animation(&mut zoom);
        assert_close(zoom.scale(), 2.5);
        assert!(zoom.is_zoomed());
        assert!(zoom.wants_full_res());
        let after = screen_point(&zoom, anchored);
        assert_close(after.0, tap.0);
        assert_close(after.1, tap.1);
        assert!(zoom.double_tap(point(px(100.0), px(100.0))));
        run_animation(&mut zoom);
        assert_close(zoom.scale(), 1.0);
        assert_close(zoom.image_bounds().origin.x.as_f32(), 200.0);
        assert_close(zoom.image_bounds().origin.y.as_f32(), 150.0);
        assert!(!zoom.is_zoomed());
        assert!(!zoom.wants_full_res());
    }
    #[test]
    fn reduce_motion_jumps_to_the_target() {
        let mut zoom = zoom_state((800.0, 600.0), (400.0, 300.0));
        let tap = (350.0, 280.0);
        let anchored = content_point(&zoom, tap);
        force_reduce_motion(Some(true));
        assert!(zoom.double_tap(point(px(tap.0), px(tap.1))));
        assert_close(zoom.scale(), 2.5);
        assert!(!zoom.tick(Duration::from_millis(16)));
        let after = screen_point(&zoom, anchored);
        assert_close(after.0, tap.0);
        assert_close(after.1, tap.1);
    }
    #[test]
    fn end_pinch_below_rest_resets_to_identity() {
        let mut zoom = zoom_state((800.0, 600.0), (400.0, 300.0));
        zoom.begin_pinch(point(px(400.0), px(300.0)));
        zoom.pinch(point(px(400.0), px(300.0)), 1.0005);
        zoom.end_pinch();
        assert_close(zoom.scale(), 1.0);
    }
    #[test]
    fn a_tiny_release_velocity_does_not_fling() {
        let mut zoom = zoom_state((800.0, 600.0), (400.0, 300.0));
        zoom.begin_pinch(point(px(400.0), px(300.0)));
        zoom.pinch(point(px(400.0), px(300.0)), 2.5);
        zoom.end_pinch();
        assert!(!zoom.fling(point(px(5.0), px(1.0))));
        // At rest there is nothing to pan and no coast may start.
        let mut identity = zoom_state((800.0, 600.0), (400.0, 300.0));
        assert!(!identity.fling(point(px(2000.0), px(0.0))));
    }
    #[test]
    fn fling_coasts_then_settles_at_the_clamp() {
        let mut zoom = zoom_state((800.0, 600.0), (400.0, 300.0));
        zoom.begin_pinch(point(px(400.0), px(300.0)));
        zoom.pinch(point(px(400.0), px(300.0)), 2.5);
        zoom.end_pinch();
        // Content is 1000 x 750 in an 800 x 600 viewport: max translation 100
        // on each axis, so the resting rect starts at -100.
        assert_close(zoom.image_bounds().origin.x.as_f32(), -100.0);
        assert!(zoom.fling(point(px(2000.0), px(0.0))));
        let mut steps = 0;
        while zoom.tick(Duration::from_millis(8)) {
            steps += 1;
            assert!(steps < 1000, "fling did not settle");
        }
        // Flinging right stops flush with the left viewport edge.
        assert_close(zoom.image_bounds().origin.x.as_f32(), 0.0);
        assert!(!zoom.tick(Duration::from_millis(8)));
    }
    #[test]
    fn fling_stops_at_a_wall_and_leaves_the_other_axis() {
        let mut zoom = zoom_state((800.0, 600.0), (400.0, 300.0));
        zoom.begin_pinch(point(px(400.0), px(300.0)));
        zoom.pinch(point(px(400.0), px(300.0)), 2.5);
        zoom.end_pinch();
        // Down-left at 2000 px/s traverses ~500 px, far past both 100/75 px
        // overflow bounds, so each axis stops flush with its clamp.
        assert!(zoom.fling(point(px(-2000.0), px(2000.0))));
        let mut steps = 0;
        while zoom.tick(Duration::from_millis(8)) {
            steps += 1;
            assert!(steps < 1000, "fling did not settle");
        }
        let bounds = zoom.image_bounds();
        assert_close(bounds.origin.x.as_f32(), -200.0);
        assert_close(bounds.origin.y.as_f32(), 0.0);
    }
    #[test]
    fn stop_pan_ends_a_coast_without_moving_further() {
        let mut zoom = zoom_state((800.0, 600.0), (400.0, 300.0));
        zoom.begin_pinch(point(px(400.0), px(300.0)));
        zoom.pinch(point(px(400.0), px(300.0)), 2.5);
        zoom.end_pinch();
        assert!(zoom.fling(point(px(-2000.0), px(0.0))));
        assert!(zoom.tick(Duration::from_millis(8)));
        zoom.stop_pan();
        let coasted = zoom.image_bounds().origin.x.as_f32();
        assert!(!zoom.tick(Duration::from_millis(8)));
        assert_close(zoom.image_bounds().origin.x.as_f32(), coasted);
    }
}
