//! Video posts: the player session, the 8 ms poll (driven by the view's main
//! timer), the canvas that paints frames, and the chrome bar.
//!
//! The player lives in an `Rc<RefCell<Option<VideoPlayer>>>` because the
//! canvas paint callback is `'static` and must share ownership with the view.
//! Only the centre post is ever mounted; leaving the page shuts it down.

#![allow(unexpected_cfgs)]

use std::cell::RefCell;
use std::rc::Rc;

use gpui::*;
use leafbooru_core::models::{MediaVariant, Post};
use leaf_media::{VideoPlayer, VideoSource};

use super::DetailView;

mod chrome_ui;

pub(super) struct VideoState {
    pub player: Rc<RefCell<Option<VideoPlayer>>>,
    /// Post id this session belongs to (`None` when stopped).
    pub post: Option<u64>,
    pub error: Option<String>,
    pub speed: f64,
    /// Ticks to keep polling after a seek while paused, so the target frame
    /// is rendered even though playback is not running.
    pub wake_ticks: u32,
}

impl Default for VideoState {
    fn default() -> Self {
        Self {
            player: Rc::new(RefCell::new(None)),
            post: None,
            error: None,
            speed: 1.0,
            wake_ticks: 0,
        }
    }
}

impl DetailView {
    pub(super) fn video_is_active(&self) -> bool {
        self.video.player.borrow().is_some()
    }

    pub(super) fn video_is_playing(&self) -> bool {
        self.video.wake_ticks > 0
            || self
                .video
                .player
                .borrow()
                .as_ref()
                .is_some_and(|player| !player.is_paused())
    }

    /// Start/stop playback to match the centre post. Called from render; all
    /// player construction is local (mpv load is asynchronous).
    pub(super) fn sync_video(
        &mut self,
        post: Option<&Post>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = post.filter(|post| post.is_video()).map(|post| post.id);
        let Some(id) = current else {
            if self.video.post.is_some() {
                self.stop_video(window);
            }
            return;
        };

        if self.video.post != Some(id) {
            self.stop_video(window);
            self.video.post = Some(id);
            self.video.error = None;
            self.video.speed = 1.0;
        }
        if self.video.player.borrow().is_some() || self.video.error.is_some() {
            return;
        }

        let source = if let Some(location) = self.model.media_location(id, MediaVariant::Full) {
            VideoSource::Stream {
                url: location.url,
                headers: location.headers,
            }
        } else if let Some(path) = self.paths.get(&id).cloned() {
            VideoSource::Path(path)
        } else {
            // The worker is still downloading the file; render shows the
            // loading state and the next render retries.
            return;
        };

        let (volume, muted, looping) = self.video_prefs();
        // The post being opened carries its dimensions; the render target can be
        // shaped like the video before mpv reports `dwidth`/`dheight`.
        let hinted = post.map(|post| (post.width, post.height));
        match VideoPlayer::new(source, muted, volume, looping) {
            Ok(mut player) => {
                // Video-shaped render target from the first frame (the texture
                // must not bake letterbox bars over the ambient).
                if let Some((width, height)) = hinted {
                    player.set_source_hint(width, height, window);
                }
                player.set_speed(self.video.speed);
                *self.video.player.borrow_mut() = Some(player);
                cx.notify();
            }
            Err(error) => {
                self.video.error = Some(error.to_string());
                cx.notify();
            }
        }
    }

    pub(super) fn stop_video(&mut self, window: &mut Window) {
        let player = self.video.player.borrow_mut().take();
        if let Some(player) = player {
            player.shutdown(window);
        }
        self.video.post = None;
        self.model.set_video_stats(None);
    }

    /// Drain mpv events and upload a pending frame. Returns whether playback
    /// is running, so the caller's timer knows to keep ticking.
    pub(super) fn poll_video(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let mut redraw = false;
        let mut playing = false;
        let mut error = None;
        if self.video.wake_ticks > 0 {
            self.video.wake_ticks -= 1;
        }
        {
            let mut guard = self.video.player.borrow_mut();
            if let Some(player) = guard.as_mut() {
                redraw = player.poll(window);
                playing = !player.is_paused();
                error = player.take_error();
                // Published for the debug HUD (fps, resolution, codec, decoder).
                self.model.set_video_stats(Some(player.stats()));
            }
        }
        if redraw {
            cx.notify();
        }
        if let Some(error) = error {
            self.video.error = Some(error);
            self.stop_video(window);
            cx.notify();
        }
        playing
    }

    /// Full-viewport canvas that paints the current frame.
    pub(super) fn video_canvas(&mut self) -> AnyElement {
        let prepaint_player = Rc::clone(&self.video.player);
        let paint_player = Rc::clone(&self.video.player);
        let canvas = canvas(
            move |bounds, window, _cx| {
                if let Some(player) = prepaint_player.borrow_mut().as_mut() {
                    let scale = window.scale_factor();
                    player.set_target_size(window, bounds.size.to_device_pixels(scale));
                }
            },
            move |bounds, (), window, _cx| {
                if let Some(player) = paint_player.borrow().as_ref() {
                    player.paint(window, bounds);
                }
            },
        )
        .absolute()
        .inset_0()
        .size_full();

        let has_frame = self
            .video
            .player
            .borrow()
            .as_ref()
            .is_some_and(|player| player.has_frame());
        if has_frame {
            return canvas.into_any_element();
        }

        div()
            .size_full()
            .child(canvas)
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .child(super::media::spinner("detail-video-spinner", 24.0))
                    .child(div().text_sm().text_color(rgb(0xbbbbbb)).child("Buffering…")),
            )
            .into_any_element()
    }

    pub(super) fn video_error_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let error = self.video.error.clone().unwrap_or_default();
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .px_4()
            .text_center()
            .child(div().text_sm().child("Video unavailable"))
            .child(div().text_xs().text_color(rgb(0x9a9aa4)).child(error))
            .child(
                div()
                    .id("detail-video-retry")
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .bg(rgb(0x2563eb))
                    .text_color(rgb(0xffffff))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.stop_video(window);
                        this.video.error = None;
                        cx.notify();
                    }))
                    .child("Retry"),
            )
            .into_any_element()
    }

    fn video_prefs(&self) -> (u8, bool, bool) {
        let settings = self
            .model
            .settings
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        (
            settings.video_volume.min(100),
            settings.video_muted,
            settings.video_loop,
        )
    }
}
