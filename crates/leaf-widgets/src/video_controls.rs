//! Video overlay chrome in the Flutter uosc look: a transport row of glass
//! capsules over a seek band with the times inside it.
//!
//! The chrome is presentation only. It renders [`VideoChromeState`] into a
//! bottom overlay and reports every interaction through [`VideoAction`]; the
//! application owns the player and decides when the chrome auto-hides.
//!
//! The seek band is a plain div plus a canvas paint (no gpui-component
//! `Slider`, no global theme). A drag uses a window-level mouse listener so it
//! keeps updating after leaving the band; the band's own hitbox is captured
//! for the rest of the gesture. The volume bar is a self-contained drag bar.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::*;
use gpui::*;

/// Snapshot of the player state the chrome displays.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VideoChromeState {
    /// Whether playback is running (`false` while paused or stopped).
    pub playing: bool,
    /// Current position in seconds.
    pub position: f64,
    /// Total duration in seconds (`0.0` while unknown).
    pub duration: f64,
    /// Volume in percent.
    pub volume: u8,
    /// Whether audio is muted.
    pub muted: bool,
    /// Whether the file loops at the end.
    pub looping: bool,
    /// Playback speed multiplier.
    pub speed: f64,
    /// Whether mpv is waiting for data.
    pub buffering: bool,
    /// Fraction `0.0..=1.0` of the media buffered ahead of the play position.
    pub buffered: f32,
}

/// One user interaction from the chrome.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum VideoAction {
    /// Play if paused, pause if playing.
    TogglePlay,
    /// Stop playback.
    Stop,
    /// Seek to an absolute position in seconds (scrubber).
    Seek(f64),
    /// Seek by a delta in seconds (-10s/+10s buttons).
    SeekRelative(f64),
    /// Set volume in percent (volume bar).
    SetVolume(u8),
    /// Toggle mute.
    ToggleMute,
    /// Toggle looping.
    ToggleLoop,
    /// Set playback speed.
    SetSpeed(f64),
    /// Toggle fullscreen.
    ToggleFullscreen,
}

type ActionHandler = Rc<dyn Fn(VideoAction, &mut Window, &mut App)>;
type FractionHandler = Rc<dyn Fn(f32, &mut Window, &mut App)>;

/// Height of the uosc seek band.
const BAND_HEIGHT: f32 = 36.0;

const CAPSULE_FILL: u32 = 0x0000008C;
const CAPSULE_BORDER: u32 = 0xFFFFFF1F;
const HOVER_FILL: u32 = 0xFFFFFF1F;
const BAND_FILL: u32 = 0x0E0E12CC;
const BUFFERED_FILL: u32 = 0xFFFFFF4D;
const PLAYED_FILL: u32 = 0xFFB74D66;
const POSITION_LINE: u32 = 0xFFFFFFEB;
const ACTIVE_FILL: u32 = 0xFFB74D33;
const ACCENT: u32 = 0xFFFFB74D;
const TEXT_PRIMARY: u32 = 0xFFFFFFF0;
const TEXT_DIM: u32 = 0xFFFFFFB3;
const TEXT_SHADOW: u32 = 0x000000CC;
const TRACK_BG: u32 = 0xFFFFFF33;
const VOLUME_FILL: u32 = 0xFFFFFFBF;

/// Bottom overlay: transport capsules over the uosc seek band.
///
/// Auto-hide is the application's job; this element always renders. The app
/// wraps it in its own gradient scrim, so the chrome itself is transparent.
pub fn video_chrome(
    state: &VideoChromeState,
    on_action: impl Fn(VideoAction, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let state = *state;
    let handler: ActionHandler = Rc::new(on_action);
    let played = fraction_of(state.position, state.duration);
    let buffered = state.buffered.clamp(played, 1.0);

    let seek_handler: FractionHandler = {
        let handler = Rc::clone(&handler);
        let duration = state.duration;
        Rc::new(move |fraction, window, cx| {
            handler(VideoAction::Seek(f64::from(fraction) * duration), window, cx)
        })
    };
    let volume_handler: FractionHandler = {
        let handler = Rc::clone(&handler);
        Rc::new(move |fraction, window, cx| {
            let volume = (fraction * 100.0).round().clamp(0.0, 100.0) as u8;
            handler(VideoAction::SetVolume(volume), window, cx)
        })
    };

    let left = capsule()
        .child(btn("video-play", if state.playing { "II" } else { "▶" }, VideoAction::TogglePlay, state.playing, &handler))
        .child(btn("video-back-10", "-10s", VideoAction::SeekRelative(-10.0), false, &handler))
        .child(btn("video-forward-10", "+10s", VideoAction::SeekRelative(10.0), false, &handler))
        .child(btn("video-loop", "Loop", VideoAction::ToggleLoop, state.looping, &handler));

    let volume = slider_element(
        "video-volume",
        f32::from(state.volume.min(100)) / 100.0,
        px(3.),
        rgba(VOLUME_FILL),
        volume_handler,
    )
    .w(px(64.))
    .flex_none();

    let right = capsule()
        .child(volume)
        .child(
            div()
                .flex_none()
                .w(px(36.))
                .text_right()
                .text_size(px(12.))
                .font_features(tabular())
                .text_color(rgba(TEXT_DIM))
                .child(format!("{}%", state.volume)),
        )
        .child(btn("video-mute", if state.muted { "Unmute" } else { "Mute" }, VideoAction::ToggleMute, state.muted, &handler))
        .child(btn("video-speed", format_speed(state.speed), VideoAction::SetSpeed(next_speed(state.speed)), false, &handler))
        .child(btn("video-fullscreen", "Full", VideoAction::ToggleFullscreen, false, &handler));

    let transport = div()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .w_full()
        .child(left)
        .child(right);

    div().flex().flex_col().gap(px(6.)).w_full().pb_1().text_color(rgba(TEXT_PRIMARY))
        .child(transport)
        .when(state.buffering, |el| el.child(buffering_label(buffered)))
        .child(seek_band(state, played, buffered, seek_handler))
        .into_any_element()
}

/// A rounded glass capsule holding transport controls.
fn capsule() -> Div {
    div().flex().flex_none().items_center().gap(px(2.)).p(px(3.)).rounded_full()
        .bg(rgba(CAPSULE_FILL))
        .border_1()
        .border_color(rgba(CAPSULE_BORDER))
}

/// A flat white-text capsule button; hovering fills it with white 12%.
fn btn(
    id: &'static str,
    label: impl Into<SharedString>,
    action: VideoAction,
    active: bool,
    handler: &ActionHandler,
) -> impl IntoElement {
    let handler = Rc::clone(handler);
    div().id(id).flex().flex_none().items_center().justify_center()
        .h(px(28.)).min_w(px(28.)).px(px(5.)).rounded_full()
        .bg(if active { rgba(ACTIVE_FILL) } else { rgba(0x00000000) })
        .text_color(if active { rgba(ACCENT) } else { rgba(TEXT_PRIMARY) })
        .text_size(px(13.)).font_weight(FontWeight::MEDIUM).cursor_pointer()
        .hover(|style| style.bg(rgba(HOVER_FILL)))
        .on_mouse_down(MouseButton::Left, move |_event, window, cx| handler(action, window, cx))
        .child(label.into())
}

/// Small "Buffering… 42%" label shown above the band while mpv waits.
fn buffering_label(buffered: f32) -> impl IntoElement {
    let text = if buffered > 0.0 {
        format!("Buffering…  {:.0}% cached", buffered * 100.0)
    } else {
        "Buffering…".to_owned()
    };
    div().flex().justify_end().px(px(12.)).child(
        div().text_size(px(12.)).font_features(tabular()).text_color(rgba(TEXT_DIM)).child(text),
    )
}

/// The uosc band: buffered span, amber played span, position line, and the
/// elapsed/total times inside it. Clicking or dragging seeks.
fn seek_band(
    state: VideoChromeState,
    played: f32,
    buffered: f32,
    on_seek: FractionHandler,
) -> impl IntoElement {
    let rect: Rc<Cell<Bounds<Pixels>>> = Rc::new(Cell::new(Bounds {
        origin: point(px(0.), px(0.)),
        size: size(px(1.), px(1.)),
    }));
    let dragging = Rc::new(Cell::new(false));
    let hitbox: Rc<Cell<Option<HitboxId>>> = Rc::new(Cell::new(None));

    let (pre_rect, pre_hitbox) = (Rc::clone(&rect), Rc::clone(&hitbox));
    let prepaint = move |bounds: Bounds<Pixels>, window: &mut Window, _: &mut App| {
        pre_rect.set(bounds);
        // The band div's own hitbox is internal to the div, so insert ours to
        // have an id to pass to `capture_pointer`.
        pre_hitbox.set(Some(window.insert_hitbox(bounds, HitboxBehavior::Normal).id));
    };

    let (paint_rect, paint_drag, paint_seek) =
        (Rc::clone(&rect), Rc::clone(&dragging), Rc::clone(&on_seek));
    let paint = move |bounds: Bounds<Pixels>, (), window: &mut Window, _: &mut App| {
        paint_band(bounds, played, buffered, window);
        // Element listeners stop firing once the pointer leaves the band, so
        // watch the window for the rest of the drag.
        let (rect, drag, seek) = (
            Rc::clone(&paint_rect),
            Rc::clone(&paint_drag),
            Rc::clone(&paint_seek),
        );
        window.on_mouse_event(move |event: &MouseMoveEvent, _phase, window, cx| {
            if drag.get() {
                seek(fraction_at(&rect, event.position.x), window, cx);
            }
        });
        let (rect, drag, seek) = (paint_rect, paint_drag, paint_seek);
        window.on_mouse_event(move |event: &MouseUpEvent, _phase, window, cx| {
            if event.button == MouseButton::Left && drag.replace(false) {
                seek(fraction_at(&rect, event.position.x), window, cx);
            }
        });
    };

    let (down_rect, down_drag, down_hitbox, down_seek) = (
        Rc::clone(&rect),
        Rc::clone(&dragging),
        hitbox,
        Rc::clone(&on_seek),
    );
    let (up_rect, up_drag, up_seek) =
        (Rc::clone(&rect), Rc::clone(&dragging), Rc::clone(&on_seek));
    let (out_rect, out_drag, out_seek) = (rect, dragging, on_seek);

    div().id("video-seek-band").relative().h(px(BAND_HEIGHT)).w_full().rounded(px(4.))
        .overflow_hidden().bg(rgba(BAND_FILL)).cursor_pointer()
        .child(canvas(prepaint, paint).absolute().inset_0())
        .child(
            div().absolute().left(px(10.)).top_0().h_full().flex().items_center()
                .child(band_time(format_time(state.position))),
        )
        .child(
            div().absolute().right(px(10.)).top_0().h_full().flex().items_center()
                .child(band_time(format_time(state.duration))),
        )
        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
            down_drag.set(true);
            if let Some(id) = down_hitbox.get() {
                window.capture_pointer(id);
            }
            down_seek(fraction_at(&down_rect, event.position.x), window, cx);
        })
        .on_mouse_up(MouseButton::Left, move |event, window, cx| {
            if up_drag.replace(false) {
                up_seek(fraction_at(&up_rect, event.position.x), window, cx);
            }
        })
        .on_mouse_up_out(MouseButton::Left, move |event, window, cx| {
            if out_drag.replace(false) {
                out_seek(fraction_at(&out_rect, event.position.x), window, cx);
            }
        })
}

/// Draw the band's spans. Times are child elements so they can be shadowed.
fn paint_band(bounds: Bounds<Pixels>, played: f32, buffered: f32, window: &mut Window) {
    let w = f32::from(bounds.size.width);
    let h = bounds.size.height;
    if w <= 0.0 {
        return;
    }
    let played_x = (played.clamp(0.0, 1.0) * w).clamp(0.0, w);
    let buffered_x = (buffered.clamp(0.0, 1.0) * w).clamp(played_x, w);
    let span = |from: f32, to: f32| Bounds {
        origin: point(bounds.origin.x + px(from), bounds.origin.y),
        size: size(px((to - from).max(0.0)), h),
    };
    if buffered_x > played_x {
        window.paint_quad(fill(span(played_x, buffered_x), rgba(BUFFERED_FILL)));
    }
    if played_x > 0.0 {
        window.paint_quad(fill(span(0.0, played_x), rgba(PLAYED_FILL)));
    }
    let line_x = (played_x - 1.0).clamp(0.0, (w - 2.0).max(0.0));
    window.paint_quad(fill(
        Bounds { origin: point(bounds.origin.x + px(line_x), bounds.origin.y), size: size(px(2.0), h) },
        rgba(POSITION_LINE),
    ));
}

/// A time label with a 1px dark shadow, 14px tabular figures.
fn band_time(text: String) -> impl IntoElement {
    let text: SharedString = text.into();
    let shadow = text.clone();
    div().relative().text_size(px(14.)).font_weight(FontWeight::MEDIUM).font_features(tabular())
        .child(
            div().absolute().top(px(1.)).left(px(1.)).text_color(rgba(TEXT_SHADOW)).child(shadow),
        )
        .child(div().text_color(rgba(TEXT_PRIMARY)).child(text))
}

/// A 28px-tall drag bar with a visible track `track_height` tall.
///
/// The caller sizes it (`flex_1()` for a scrubber, a fixed width for the
/// volume bar). `on_fraction` receives a clamped `0.0..=1.0` position.
fn slider_element(
    id: &'static str,
    fraction: f32,
    track_height: Pixels,
    fill: Rgba,
    on_fraction: FractionHandler,
) -> Stateful<Div> {
    let fraction = fraction.clamp(0.0, 1.0);
    let rect: Rc<Cell<Bounds<Pixels>>> = Rc::new(Cell::new(Bounds {
        origin: point(px(0.), px(0.)),
        size: size(px(1.), px(1.)),
    }));
    let dragging = Rc::new(Cell::new(false));
    let inset = (28.0 - f32::from(track_height)) / 2.0;

    let track = div().absolute().top(px(inset)).left(px(0.)).right(px(0.)).h(track_height)
        .bg(rgba(TRACK_BG)).rounded_full()
        .child(div().h_full().w(relative(fraction)).bg(fill).rounded_full());

    let (pre_rect, down_rect) = (Rc::clone(&rect), Rc::clone(&rect));
    let (move_rect, up_rect) = (Rc::clone(&rect), Rc::clone(&rect));
    let out_rect = rect;
    let (down_drag, move_drag) = (Rc::clone(&dragging), Rc::clone(&dragging));
    let (up_drag, out_drag) = (Rc::clone(&dragging), dragging);
    let (down_fn, move_fn) = (Rc::clone(&on_fraction), Rc::clone(&on_fraction));
    let (up_fn, out_fn) = (Rc::clone(&on_fraction), on_fraction);

    div().relative().flex().items_center().h(px(28.))
        // Track is the only child, so its prepainted bounds give the bar's
        // inner rect: origin plus full inner width.
        .on_children_prepainted(move |children, _, _| {
            if let Some(bounds) = children.first() {
                pre_rect.set(*bounds);
            }
        })
        .child(track).id(id).cursor_pointer()
        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
            down_drag.set(true);
            down_fn(fraction_at(&down_rect, event.position.x), window, cx);
        })
        .on_mouse_move(move |event, window, cx| {
            if move_drag.get() {
                move_fn(fraction_at(&move_rect, event.position.x), window, cx);
            }
        })
        .on_mouse_up(MouseButton::Left, move |event, window, cx| {
            if up_drag.replace(false) {
                up_fn(fraction_at(&up_rect, event.position.x), window, cx);
            }
        })
        .on_mouse_up_out(MouseButton::Left, move |event, window, cx| {
            if out_drag.replace(false) {
                out_fn(fraction_at(&out_rect, event.position.x), window, cx);
            }
        })
}

fn fraction_at(rect: &Cell<Bounds<Pixels>>, x: Pixels) -> f32 {
    let bounds = rect.get();
    let width = f32::from(bounds.size.width).max(1.0);
    ((f32::from(x) - f32::from(bounds.origin.x)) / width).clamp(0.0, 1.0)
}

fn fraction_of(position: f64, duration: f64) -> f32 {
    if duration.is_finite() && duration > 0.0 {
        (position / duration).clamp(0.0, 1.0) as f32
    } else {
        0.0
    }
}

fn format_time(seconds: f64) -> String {
    if !seconds.is_finite() || seconds <= 0.0 {
        return "0:00".to_owned();
    }
    let total = seconds.round() as u64;
    let hours = total / 3600;
    let minutes = (total % 3600) / 60;
    let secs = total % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes}:{secs:02}")
    }
}

fn next_speed(current: f64) -> f64 {
    const SPEEDS: [f64; 6] = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];
    SPEEDS
        .iter()
        .copied()
        .find(|speed| *speed > current + 0.001)
        .unwrap_or(SPEEDS[0])
}

fn format_speed(speed: f64) -> String {
    if !speed.is_finite() || speed <= 0.0 {
        return "1x".to_owned();
    }
    let text = format!("{speed}");
    format!("{text}x")
}

fn tabular() -> FontFeatures {
    FontFeatures(Arc::new(vec![("tnum".to_owned(), 1)]))
}

#[cfg(test)]
mod tests {
    // Explicit imports: `use super::*` would also pull in gpui's `test`
    // attribute macro, shadowing the built-in one.
    use super::{format_speed, format_time, next_speed};

    #[test]
    fn formats_short_and_long_times() {
        assert_eq!(format_time(0.0), "0:00");
        assert_eq!(format_time(-3.0), "0:00");
        assert_eq!(format_time(9.4), "0:09");
        assert_eq!(format_time(65.0), "1:05");
        assert_eq!(format_time(3725.0), "1:02:05");
    }

    #[test]
    fn speed_cycles_and_wraps() {
        assert_eq!(next_speed(1.0), 1.25);
        assert_eq!(next_speed(1.9), 2.0);
        assert_eq!(next_speed(2.0), 0.5);
        assert_eq!(next_speed(0.1), 0.5);
    }

    #[test]
    fn formats_speeds_without_trailing_noise() {
        assert_eq!(format_speed(1.0), "1x");
        assert_eq!(format_speed(1.5), "1.5x");
        assert_eq!(format_speed(0.75), "0.75x");
        assert_eq!(format_speed(f64::NAN), "1x");
    }
}
