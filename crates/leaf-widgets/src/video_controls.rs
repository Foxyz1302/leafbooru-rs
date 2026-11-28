//! Video overlay chrome: scrubber, transport, volume, mute, loop, speed and
//! fullscreen.
//!
//! The chrome is presentation only. It renders [`VideoChromeState`] into a
//! bottom overlay and reports every interaction through [`VideoAction`]; the
//! application owns the player and decides when the chrome auto-hides.
//!
//! The scrubber and volume control are self-contained drag bars (a div with
//! mouse-down/move/up listeners) rather than a gpui-component `Slider`: they
//! need no `Entity`, no global theme, and the same code path works for touch
//! (which surfaces as mouse events in GPUI's mobile platforms).

use std::cell::Cell;
use std::rc::Rc;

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

/// Bottom overlay row: scrubber + elapsed/total, play/pause, -10s/+10s,
/// volume, mute, loop, speed, fullscreen.
///
/// Auto-hide is the application's job; this element always renders.
pub fn video_chrome(
    state: &VideoChromeState,
    on_action: impl Fn(VideoAction, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let state = *state;
    let handler: ActionHandler = Rc::new(on_action);

    let played_fraction = if state.duration.is_finite() && state.duration > 0.0 {
        (state.position / state.duration).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };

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

    let play_label = if state.playing { "II" } else { "▶" };
    let speed_label = format_speed(state.speed);

    let scrubber = slider_element(
        "video-scrubber",
        played_fraction,
        px(4.),
        accent(),
        seek_handler,
    )
    .flex_1();

    let time_row = div()
        .flex()
        .items_center()
        .gap_1()
        .child(
            div()
                .flex_none()
                .text_xs()
                .text_color(secondary_text())
                .child(format_time(state.position)),
        )
        .child(scrubber)
        .child(
            div()
                .flex_none()
                .text_xs()
                .text_color(secondary_text())
                .child(format_time(state.duration)),
        )
        .child(action_button(
            "video-speed",
            speed_label,
            VideoAction::SetSpeed(next_speed(state.speed)),
            false,
            &handler,
        ))
        .child(action_button(
            "video-fullscreen",
            "Full",
            VideoAction::ToggleFullscreen,
            false,
            &handler,
        ));

    let controls_row = div()
        .flex()
        .items_center()
        .gap_1()
        .child(action_button(
            "video-play",
            play_label,
            VideoAction::TogglePlay,
            state.playing,
            &handler,
        ))
        .child(action_button(
            "video-back-10",
            "-10s",
            VideoAction::SeekRelative(-10.0),
            false,
            &handler,
        ))
        .child(action_button(
            "video-forward-10",
            "+10s",
            VideoAction::SeekRelative(10.0),
            false,
            &handler,
        ))
        .when(state.buffering, |row| {
            row.child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(secondary_text())
                    .child("Buffering…"),
            )
        })
        .child(div().flex_1())
        .child(
            slider_element(
                "video-volume",
                f32::from(state.volume.min(100)) / 100.0,
                px(3.),
                secondary_text(),
                volume_handler,
            )
            .w(px(64.))
            .flex_none(),
        )
        .child(action_button(
            "video-mute",
            if state.muted { "Unmute" } else { "Mute" },
            VideoAction::ToggleMute,
            state.muted,
            &handler,
        ))
        .child(action_button(
            "video-loop",
            "Loop",
            VideoAction::ToggleLoop,
            state.looping,
            &handler,
        ));

    div()
        .flex()
        .flex_col()
        .gap_1()
        .w_full()
        .p_2()
        .rounded_lg()
        .bg(overlay_bg())
        .text_color(primary_text())
        .child(time_row)
        .child(controls_row)
        .into_any_element()
}

/// A 28px-tall drag bar with a visible track `track_height` tall.
///
/// The caller sizes it (`flex_1()` for the scrubber, a fixed width for the
/// volume bar). `on_fraction` receives a clamped `0.0..=1.0` position.
fn slider_element(
    id: &'static str,
    fraction: f32,
    track_height: Pixels,
    fill: Hsla,
    on_fraction: FractionHandler,
) -> Stateful<Div> {
    let fraction = fraction.clamp(0.0, 1.0);
    let track_rect: Rc<Cell<Bounds<Pixels>>> = Rc::new(Cell::new(Bounds {
        origin: point(px(0.), px(0.)),
        size: size(px(1.), px(1.)),
    }));
    let dragging: Rc<Cell<bool>> = Rc::new(Cell::new(false));

    let track_inset = (28.0 - f32::from(track_height)) / 2.0;

    let track = div()
        .absolute()
        .top(px(track_inset))
        .left(px(0.))
        .right(px(0.))
        .h(track_height)
        .bg(track_bg())
        .rounded_full()
        .child(
            div()
                .h_full()
                .w(relative(fraction))
                .bg(fill)
                .rounded_full(),
        );

    let prepaint_rect = Rc::clone(&track_rect);

    let down_rect = Rc::clone(&track_rect);
    let down_dragging = Rc::clone(&dragging);
    let down_fraction = Rc::clone(&on_fraction);

    let move_rect = Rc::clone(&track_rect);
    let move_dragging = Rc::clone(&dragging);
    let move_fraction = Rc::clone(&on_fraction);

    let up_rect = Rc::clone(&track_rect);
    let up_dragging = Rc::clone(&dragging);
    let up_fraction = Rc::clone(&on_fraction);

    let out_rect = Rc::clone(&track_rect);
    let out_dragging = Rc::clone(&dragging);
    let out_fraction = Rc::clone(&on_fraction);

    div()
        .relative()
        .flex()
        .items_center()
        .h(px(28.))
        // Track is the only child, so its prepainted bounds give the bar's
        // inner rect: origin plus full inner width.
        .on_children_prepainted(move |children, _, _| {
            if let Some(bounds) = children.first() {
                prepaint_rect.set(*bounds);
            }
        })
        .child(track)
        .id(id)
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
            down_dragging.set(true);
            let fraction = fraction_at(&down_rect, event.position.x);
            down_fraction(fraction, window, cx);
        })
        .on_mouse_move(move |event, window, cx| {
            if move_dragging.get() {
                let fraction = fraction_at(&move_rect, event.position.x);
                move_fraction(fraction, window, cx);
            }
        })
        .on_mouse_up(MouseButton::Left, move |event, window, cx| {
            if up_dragging.replace(false) {
                let fraction = fraction_at(&up_rect, event.position.x);
                up_fraction(fraction, window, cx);
            }
        })
        .on_mouse_up_out(MouseButton::Left, move |event, window, cx| {
            if out_dragging.replace(false) {
                let fraction = fraction_at(&out_rect, event.position.x);
                out_fraction(fraction, window, cx);
            }
        })
}

fn fraction_at(rect: &Cell<Bounds<Pixels>>, x: Pixels) -> f32 {
    let bounds = rect.get();
    let width = f32::from(bounds.size.width).max(1.0);
    ((f32::from(x) - f32::from(bounds.origin.x)) / width).clamp(0.0, 1.0)
}

fn action_button(
    id: &'static str,
    label: impl Into<SharedString>,
    action: VideoAction,
    active: bool,
    handler: &ActionHandler,
) -> impl IntoElement {
    let handler = Rc::clone(handler);
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .h(px(30.))
        .min_w(px(30.))
        .px_2()
        .rounded_md()
        .bg(if active { accent() } else { button_bg() })
        .text_color(if active {
            button_active_text()
        } else {
            primary_text()
        })
        .text_sm()
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, move |_event, window, cx| {
            handler(action, window, cx)
        })
        .child(label.into())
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

fn overlay_bg() -> Hsla {
    hsla(0.0, 0.0, 0.0, 0.62)
}

fn primary_text() -> Hsla {
    hsla(0.0, 0.0, 1.0, 0.94)
}

fn secondary_text() -> Hsla {
    hsla(0.0, 0.0, 1.0, 0.68)
}

fn track_bg() -> Hsla {
    hsla(0.0, 0.0, 1.0, 0.20)
}

fn button_bg() -> Hsla {
    hsla(0.0, 0.0, 1.0, 0.10)
}

fn button_active_text() -> Hsla {
    hsla(0.0, 0.0, 0.08, 0.96)
}

fn accent() -> Hsla {
    hsla(0.58, 0.82, 0.62, 0.98)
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
