//! Video chrome UI: the snapshot/action bridge and the bottom control bar.
//!
//! When the `leaf-widgets/video` feature is enabled this renders the shared
//! `video_chrome` widget; otherwise a plain-div fallback provides the same
//! controls (scrubber, transport, volume, mute, loop, speed).

#![allow(unexpected_cfgs)]

use std::cell::Cell;
use std::rc::Rc;

use gpui::*;

use crate::detail_view::DetailView;

/// Snapshot of the player state the chrome displays. Mirrors
/// `leaf_widgets::video_controls::VideoChromeState`, which is only compiled
/// when the `leaf-widgets/video` feature is on.
struct ChromeSnapshot {
    pub playing: bool,
    pub position: f64,
    pub duration: f64,
    pub volume: u8,
    pub muted: bool,
    pub looping: bool,
    pub speed: f64,
    pub buffering: bool,
    /// Fraction of the media buffered ahead of the play position.
    pub buffered: f32,
}

/// One user interaction from the chrome.
#[cfg_attr(not(feature = "video"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq)]
enum ChromeAction {
    TogglePlay,
    Stop,
    Seek(f64),
    SeekRelative(f64),
    SetVolume(u8),
    ToggleMute,
    ToggleLoop,
    SetSpeed(f64),
    ToggleFullscreen,
}

impl DetailView {
    fn video_chrome_snapshot(&self) -> ChromeSnapshot {
        let (volume, muted, looping) = self.video_prefs();
        let (playing, position, duration, buffering, buffered) =
            match self.video.player.borrow().as_ref() {
                Some(player) => {
                    let duration = player.duration();
                    let ahead = player.buffered_ahead();
                    let buffered = if duration > 0.0 {
                        ((player.position() + ahead) / duration).clamp(0.0, 1.0) as f32
                    } else {
                        0.0
                    };
                    (
                        !player.is_paused(),
                        player.position(),
                        duration,
                        player.is_buffering(),
                        buffered,
                    )
                }
                None => (false, 0.0, 0.0, true, 0.0),
            };
        ChromeSnapshot {
            playing,
            position,
            duration,
            volume,
            muted,
            looping,
            speed: self.video.speed,
            buffering,
            buffered,
        }
    }

    pub(in crate::detail_view) fn video_chrome_layer(
        &self,
        view: Entity<Self>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let _ = cx;
        let state = self.video_chrome_snapshot();

        #[cfg(feature = "video")]
        let chrome = {
            let widget_state = leaf_widgets::video_controls::VideoChromeState {
                playing: state.playing,
                position: state.position,
                duration: state.duration,
                volume: state.volume,
                muted: state.muted,
                looping: state.looping,
                speed: state.speed,
                buffering: state.buffering,
                buffered: state.buffered,
            };
            leaf_widgets::video_controls::video_chrome(&widget_state, move |action, window, cx| {
                let action = widget_action(action);
                let _ = view.update(cx, |this, cx| this.on_video_action(action, window, cx));
            })
        };

        #[cfg(not(feature = "video"))]
        let chrome = self.custom_video_chrome(&state, view, cx);

        div()
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .px_3()
            .pb_2()
            .pt_16()
            .occlude()
            // Video-player scrim: transparent above, dark at the control row,
            // instead of a hard-edged bar floating over the picture.
            .bg(linear_gradient(
                0.0,
                linear_color_stop(rgba(0x000000d9), 0.0),
                linear_color_stop(rgba(0x00000000), 1.0),
            ))
            .child(chrome)
            .into_any_element()
    }

    fn on_video_action(
        &mut self,
        action: ChromeAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {        match action {
            ChromeAction::TogglePlay => {
                if let Some(player) = self.video.player.borrow().as_ref() {
                    player.toggle_play();
                }
                self.ensure_timer(window, cx);
            }
            ChromeAction::Stop => {
                if let Some(player) = self.video.player.borrow().as_ref() {
                    player.stop();
                    player.pause();
                }
            }
            ChromeAction::Seek(seconds) => {
                if let Some(player) = self.video.player.borrow().as_ref() {
                    player.seek_absolute(seconds);
                }
            }
            ChromeAction::SeekRelative(delta) => {
                if let Some(player) = self.video.player.borrow().as_ref() {
                    player.seek_relative(delta);
                }
            }
            ChromeAction::SetVolume(volume) => {
                let volume = volume.min(100);
                {
                    let mut settings = self
                        .model
                        .settings
                        .lock()
                        .unwrap_or_else(|error| error.into_inner());
                    settings.video_volume = volume;
                }
                if let Some(player) = self.video.player.borrow().as_ref() {
                    player.set_volume(volume);
                }
                self.model.persist_settings();
            }
            ChromeAction::ToggleMute => {
                let muted = {
                    let mut settings = self
                        .model
                        .settings
                        .lock()
                        .unwrap_or_else(|error| error.into_inner());
                    settings.video_muted = !settings.video_muted;
                    settings.video_muted
                };
                if let Some(player) = self.video.player.borrow().as_ref() {
                    player.set_muted(muted);
                }
                self.model.persist_settings();
            }
            ChromeAction::ToggleLoop => {
                let looping = {
                    let mut settings = self
                        .model
                        .settings
                        .lock()
                        .unwrap_or_else(|error| error.into_inner());
                    settings.video_loop = !settings.video_loop;
                    settings.video_loop
                };
                if let Some(player) = self.video.player.borrow_mut().as_mut() {
                    player.set_looping(looping);
                }
                self.model.persist_settings();
            }
            ChromeAction::SetSpeed(speed) => {
                self.video.speed = speed;
                if let Some(player) = self.video.player.borrow().as_ref() {
                    player.set_speed(speed);
                }
            }
            ChromeAction::ToggleFullscreen => {
                // The detail view is already the full-window media surface;
                // there is nowhere to expand to. Kept as a no-op.
            }
        }
        // Any control interaction shows the chrome and re-arms auto-hide.
        self.show_chrome();
        // Seeks/volume/speed changes while paused still need a poll to
        // surface the resulting frame.
        self.video.wake_ticks = 24;
        self.ensure_timer(window, cx);
        cx.notify();
    }

    /// Playback shortcuts, matching the Flutter viewer's standard keymap where
    /// it does not collide with paging (bare Left/Right page in our viewer).
    /// Returns false when the key is not a playback key.
    pub(in crate::detail_view) fn on_video_key(
        &mut self,
        key: &str,
        shift: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.video_is_active() {
            return false;
        }
        let (volume, _muted, _looping) = self.video_prefs();
        let action = match key {
            "space" | "k" => Some(ChromeAction::TogglePlay),
            "j" => Some(ChromeAction::SeekRelative(-10.0)),
            "l" if shift => Some(ChromeAction::ToggleLoop),
            "l" => Some(ChromeAction::SeekRelative(10.0)),
            "m" => Some(ChromeAction::ToggleMute),
            "arrowup" | "up" => Some(ChromeAction::SetVolume(volume.saturating_add(5).min(100))),
            "arrowdown" | "down" => Some(ChromeAction::SetVolume(volume.saturating_sub(5))),
            "[" => Some(ChromeAction::SetSpeed((self.video.speed - 0.25).max(0.25))),
            "]" => Some(ChromeAction::SetSpeed((self.video.speed + 0.25).min(4.0))),
            "backspace" => Some(ChromeAction::SetSpeed(1.0)),
            "home" => Some(ChromeAction::Seek(0.0)),
            digit if digit.len() == 1 && digit.chars().all(|c| c.is_ascii_digit()) => {
                let duration = self
                    .video
                    .player
                    .borrow()
                    .as_ref()
                    .map(|player| player.duration())
                    .unwrap_or(0.0);
                if duration > 0.0 {
                    let fraction = f64::from(digit.as_bytes()[0] - b'0') / 10.0;
                    Some(ChromeAction::Seek(duration * fraction))
                } else {
                    None
                }
            }
            _ => None,
        };
        if let Some(action) = action {
            self.on_video_action(action, window, cx);
            true
        } else {
            false
        }
    }

    /// Plain-div chrome used when the `leaf-widgets/video` feature is not
    /// enabled. It mirrors the shipped widget closely enough to keep video
    /// usable; the real widget replaces it when the feature lands.
    #[cfg_attr(feature = "video", allow(dead_code))]
    fn custom_video_chrome(
        &self,
        state: &ChromeSnapshot,
        view: Entity<Self>,
        _cx: &mut Context<Self>,
    ) -> AnyElement {
        let button = |id: &'static str, label: String, action: ChromeAction| {
            let view = view.clone();
            div()
                .id(id)
                .flex_none()
                .px_2()
                .py_1()
                .rounded_md()
                .bg(rgb(0x2a2a33))
                .text_color(rgb(0xf0f0f4))
                .text_sm()
                .cursor_pointer()
                .on_click(move |_, window, cx: &mut App| {
                    let _ = view.update(cx, |this, cx| {
                        this.on_video_action(action, window, cx);
                    });
                })
                .child(label)
        };

        let seek = if state.duration > 0.0 {
            (state.position / state.duration).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        let time = format!("{} / {}", fmt_time(state.position), fmt_time(state.duration));

        // The fallback scrubber needs its own rail rect; the real widget
        // supplies one internally.
        let rail: Rc<Cell<Bounds<Pixels>>> = Rc::new(Cell::new(Bounds {
            origin: point(px(0.), px(0.)),
            size: size(px(1.), px(1.)),
        }));
        let rail_prepaint = Rc::clone(&rail);
        let rail_seek = Rc::clone(&rail);
        let duration = state.duration;
        let seek_view = view.clone();
        let scrubber = div()
            .relative()
            .flex_1()
            .h(px(28.))
            .cursor_pointer()
            .on_children_prepainted(move |children, _, _| {
                if let Some(bounds) = children.first() {
                    rail_prepaint.set(*bounds);
                }
            })
            .id("video-seek-fallback")
            .child(
                div()
                    .absolute()
                    .top(px(12.))
                    .left_0()
                    .right_0()
                    .h(px(4.))
                    .rounded_full()
                    .bg(rgb(0x44444c))
                    .child(
                        div()
                            .h_full()
                            .w(relative(seek))
                            .rounded_full()
                            .bg(rgb(0x3b82f6)),
                    ),
            )
            .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                if duration <= 0.0 {
                    return;
                }
                let bounds = rail_seek.get();
                let width = bounds.size.width.as_f32().max(1.0);
                let fraction =
                    ((event.position.x.as_f32() - bounds.origin.x.as_f32()) / width).clamp(0.0, 1.0);
                let _ = seek_view.update(cx, |this, cx| {
                    this.on_video_action(ChromeAction::Seek(f64::from(fraction) * duration), window, cx);
                });
            });

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded_lg()
            .bg(rgba(0x000000aa))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().text_xs().text_color(rgb(0xcccccc)).child(time))
                    .child(scrubber)
                    .child(div().text_xs().text_color(rgb(0xaaaaaa)).child(if state.buffering {
                        "Buffering…"
                    } else {
                        ""
                    })),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(button(
                        "video-play-fallback",
                        if state.playing {
                            "Pause".into()
                        } else {
                            "Play".into()
                        },
                        ChromeAction::TogglePlay,
                    ))
                    .child(button(
                        "video-back-fallback",
                        "-10s".into(),
                        ChromeAction::SeekRelative(-10.0),
                    ))
                    .child(button(
                        "video-forward-fallback",
                        "+10s".into(),
                        ChromeAction::SeekRelative(10.0),
                    ))
                    .child(div().flex_1())
                    .child(button(
                        "video-volume-down-fallback",
                        "Vol−".into(),
                        ChromeAction::SetVolume(state.volume.saturating_sub(10)),
                    ))
                    .child(button(
                        "video-volume-up-fallback",
                        "Vol+".into(),
                        ChromeAction::SetVolume((state.volume + 10).min(100)),
                    ))
                    .child(button(
                        "video-mute-fallback",
                        if state.muted {
                            "Unmute".into()
                        } else {
                            "Mute".into()
                        },
                        ChromeAction::ToggleMute,
                    ))
                    .child(button(
                        "video-loop-fallback",
                        if state.looping {
                            "Loop on".into()
                        } else {
                            "Loop".into()
                        },
                        ChromeAction::ToggleLoop,
                    ))
                    .child(button(
                        "video-speed-fallback",
                        format_speed(state.speed),
                        ChromeAction::SetSpeed(next_speed(state.speed)),
                    )),
            )
            .into_any_element()
    }
}

#[cfg(feature = "video")]
fn widget_action(action: leaf_widgets::video_controls::VideoAction) -> ChromeAction {
    use leaf_widgets::video_controls::VideoAction as V;
    match action {
        V::TogglePlay => ChromeAction::TogglePlay,
        V::Stop => ChromeAction::Stop,
        V::Seek(seconds) => ChromeAction::Seek(seconds),
        V::SeekRelative(delta) => ChromeAction::SeekRelative(delta),
        V::SetVolume(volume) => ChromeAction::SetVolume(volume),
        V::ToggleMute => ChromeAction::ToggleMute,
        V::ToggleLoop => ChromeAction::ToggleLoop,
        V::SetSpeed(speed) => ChromeAction::SetSpeed(speed),
        V::ToggleFullscreen => ChromeAction::ToggleFullscreen,
    }
}

fn fmt_time(seconds: f64) -> String {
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
    format!("{}x", speed)
}
