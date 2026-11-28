//! `VideoPlayer`: libmpv software rendering bridged into a GPUI
//! `DynamicTexture`.
//!
//! Frames take this path:
//!
//! 1. mpv's software render context signals a frame (callback sets an
//!    `AtomicBool`, polled by the application's timer).
//! 2. The app calls [`VideoPlayer::poll`], which drains mpv events, asks for
//!    at most one frame, converts mpv's tightly packed RGBA8 to BGRA8 and
//!    uploads it into a dynamic texture.
//! 3. The app calls [`VideoPlayer::paint`] from its paint phase.
//!
//! Nothing here blocks longer than one `render_sw` call, and no frame is
//! produced unless mpv reports render work (or the render size changed while
//! a frame is already on screen).
//!
//! ## Hardware decoding
//!
//! `render_sw` can only read frames from system RAM, so the decoder must
//! copy them back. On Android the player therefore requests
//! `hwdec=mediacodec-copy` (mpv manual: "copies video back to system RAM
//! (Android only)"): MediaCodec does the decode, mpv copies NV12/YUV into
//! normal frames, and the software render context converts them to RGB.
//! Desktop keeps `hwdec=no` — the same software path is the only one
//! shipped there, and there is no copy-back decoder worth the swap.
//!
//! The request is not trusted blindly: if the engine cannot even be built
//! with it, or mpv reports a playback failure while it is active, the
//! player switches to software decoding (a live `hwdec` property change,
//! like mpv's own Ctrl+h binding) and replays the source once. The active
//! value is visible in [`VideoStats::hwdec`] (`hwdec-current`).
//!
//! ## Desktop zero-copy
//!
//! mpv-engine's exported-frame backend (DMA-BUF on Linux) would avoid the
//! readback and swizzle, but GPUI exposes no public accessor for the window's
//! wgpu device/queue, so the exported frame cannot be imported from safe
//! public API. This crate therefore ships the software upload path
//! everywhere, including desktop.
//!
//! TODO(gpu-handle): when GPUI grows a public wgpu context accessor, add a
//! desktop-only DMA-BUF import path behind a feature and keep the software
//! path as the fallback (and the only Android path).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::{anyhow, Context as _, Result};
use gpui::{point, size, Bounds, DevicePixels, DynamicTexture, Pixels, Size, Window};
use mpv_engine::{Engine, PlaybackEvent};

use crate::swizzle::{contain_bounds, fit_render_size, rgba_to_bgra};

mod buffer;
mod stats;

pub use stats::VideoStats;

/// Decoder requested at engine creation.
///
/// `mediacodec-copy` is mpv's Android copy-back hardware decoder: MediaCodec
/// decodes and mpv copies each frame back to system RAM, the only shape
/// `render_sw` can consume. It is measurably *worse* than software decoding on
/// this device, which matches media_kit's research (the fast path is zero-copy
/// `hwdec=mediacodec` into a Surface, not copy-back). Keep it one constant so it
/// can be A/B'd, but the default is software until the Surface route exists.
const REQUESTED_HWDEC: &str = "no";

/// What mpv should play.
///
/// Stream URLs are passed to mpv untouched and are never echoed into
/// user-facing error strings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VideoSource {
    /// A local file path.
    Path(PathBuf),
    /// A remote URL streamed by mpv.
    Stream {
        /// The URL. Treat as sensitive: it can carry signed query tokens.
        url: String,
        /// Header name/value pairs the host requires (Referer, auth, …).
        /// Values must not contain commas; mpv joins entries with them.
        headers: Vec<(String, String)>,
    },
}

impl VideoSource {
    fn is_stream(&self) -> bool {
        matches!(self, Self::Stream { .. })
    }
}

/// Create an mpv engine, attach the software render context and start
/// `source`. `hwdec` is the decoder mode requested at initialization.
///
/// The render context must exist before the load: loading first would make
/// mpv fail video-output init and drop the video track.
fn build_engine(
    source: &VideoSource,
    muted: bool,
    volume: u8,
    looping: bool,
    hwdec: &str,
    wake: &Arc<AtomicBool>,
) -> Result<Engine> {
    // Properties apply in call order, so the explicit `hwdec` overrides
    // `Engine::video`'s `auto-safe` default.
    let engine = Engine::video()
        .property("hwdec", hwdec)
        .property("vo", "libmpv")
        .property("keep-open", "always")
        .property("loop-file", if looping { "inf" } else { "no" })
        // Network streams: a real cache makes start-up, stalls and the
        // loop seek cheap (loop-file is implemented as a seek; without a
        // seekable cache mpv refetches the stream at every loop point).
        .property("cache", "yes")
        // `render_sw` blocks until the frame's target display time unless this
        // is 0 (docs/21-MPV-ANDROID-EXPERIMENT.md §4.1 step 6): with the UI
        // timer driving frames, that blocking would stall the render thread.
        .property("video-timing-offset", "0")
        .property("cache-secs", "10")
        .property("demuxer-max-bytes", "150MiB")
        .property("cache-pause", "yes")
        .property("cache-pause-wait", "2")
        // Enter buffering before the first frame instead of starting on
        // an empty cache and immediately underrunning.
        .property("cache-pause-initial", "yes")
        .build()
        .context("mpv init failed")?;

    let render_wake = Arc::clone(wake);
    engine
        .attach_sw_render(move || {
            render_wake.store(true, Ordering::Release);
        })
        .context("mpv software render attach failed")?;

    if let VideoSource::Stream { headers, .. } = source {
        // Same user agent and host headers the HTTP media fetch sends
        // (Gelbooru's CDN 302s to HTML without a same-site Referer; mpv
        // would then retry/fail slowly).
        let _ = engine.set_property("user-agent", "Leafbooru/0.1");
        let fields = headers
            .iter()
            .filter(|(name, value)| !name.contains(',') && !value.contains(','))
            .map(|(name, value)| format!("{name}: {value}"))
            .collect::<Vec<_>>()
            .join(",");
        if !fields.is_empty() {
            let _ = engine.set_property("http-header-fields", fields);
        }
    }
    let _ = engine.set_muted(muted);
    let _ = engine.set_volume(f64::from(volume.min(100)));

    load_source(&engine, source)?;
    Ok(engine)
}

/// Issue the `loadfile` for `source`, mapping a stream failure to copy that
/// never carries the (possibly signed) URL.
fn load_source(engine: &Engine, source: &VideoSource) -> Result<()> {
    match source {
        VideoSource::Path(path) => engine
            .load(&path.to_string_lossy())
            .with_context(|| format!("mpv load failed: {}", path.display())),
        VideoSource::Stream { url, .. } => engine
            .load(url)
            .map_err(|_| anyhow!("video stream unavailable")),
    }
}

/// One live mpv session plus the dynamic texture showing its frames.
///
/// Construct on the UI thread, poll from the application's timer, paint from
/// the paint phase, and call [`shutdown`](Self::shutdown) with the window (or
/// just drop it) when the video leaves the screen.
pub struct VideoPlayer {
    engine: Engine,
    /// The source, kept so the hardware-decoding fallback can replay it.
    source: VideoSource,
    /// Render-update callback signal. The callback runs on mpv's render
    /// thread, so it may only touch this flag; [`poll`](Self::poll) drains
    /// real work on the UI thread.
    wake: Arc<AtomicBool>,
    texture: Option<DynamicTexture>,
    /// Destination size in device pixels, last seen from layout.
    target: Size<DevicePixels>,
    /// Size mpv should render at, derived from `target` and the source size.
    render_size: (u32, u32),
    /// Decoded video dimensions (`dwidth`/`dheight`), once mpv reports them.
    source_size: Option<(u32, u32)>,
    /// Reused RGBA/ BGRA scratch buffer, resized by `render_sw`.
    buffer: Vec<u8>,
    error: Option<String>,
    looping: bool,
    is_stream: bool,
    /// The engine was created asking for hardware decoding
    /// ([`REQUESTED_HWDEC`]).
    hwdec_requested: bool,
    /// The one-shot software-decoding retry already ran; later failures are
    /// reported to the caller instead of retried forever.
    hwdec_fallback_done: bool,
    /// mpv reported render work that has not been pulled yet.
    frame_pending: bool,
    /// Consecutive failed uploads; the platform can refuse an update while
    /// it still holds staged uploads, so a few retries are normal.
    upload_failures: u32,
    shut_down: bool,
}

impl VideoPlayer {
    /// Open `source` and start playing at `volume` / `muted` with `looping`.
    ///
    /// The software render context is attached *before* the load: loading
    /// first would make mpv fail video-output init and drop the video track.
    ///
    /// If the engine cannot be created with the requested hardware decoder,
    /// it is created again with `hwdec=no`, so a platform where
    /// `mediacodec-copy` is unavailable still plays.
    pub fn new(source: VideoSource, muted: bool, volume: u8, looping: bool) -> Result<Self> {
        let is_stream = source.is_stream();
        let wake = Arc::new(AtomicBool::new(false));
        let mut hwdec_requested = REQUESTED_HWDEC != "no";

        let engine = match build_engine(&source, muted, volume, looping, REQUESTED_HWDEC, &wake) {
            Ok(engine) => engine,
            Err(err) if hwdec_requested => {
                // The option value itself can be rejected by an mpv built
                // without that hwdec (the `hwdec` choice list is compiled
                // in). Retry soft rather than losing video entirely.
                log::warn!(
                    "mpv failed with hwdec={REQUESTED_HWDEC}, retrying software decoding: {err:#}"
                );
                hwdec_requested = false;
                build_engine(&source, muted, volume, looping, "no", &wake)
                    .context("mpv init failed")?
            }
            Err(err) => return Err(err),
        };

        Ok(Self {
            engine,
            source,
            wake,
            texture: None,
            target: size(DevicePixels(0), DevicePixels(0)),
            render_size: (0, 0),
            source_size: None,
            buffer: Vec::new(),
            error: None,
            looping,
            is_stream,
            hwdec_requested,
            hwdec_fallback_done: false,
            frame_pending: false,
            upload_failures: 0,
            shut_down: false,
        })
    }

    /// Drain mpv events and, if a frame is pending, render and upload it.
    ///
    /// Returns `true` when the visible video changed, so the caller can
    /// schedule a repaint. Playback errors are not returned here; read them
    /// with [`take_error`](Self::take_error). Never blocks longer than one
    /// software render.
    pub fn poll(&mut self, window: &mut Window) -> bool {
        // The callback only signals; the queue is drained on the UI thread.
        self.wake.swap(false, Ordering::Acquire);

        // Held until the drain below: a hardware-decoder failure is only
        // acted on once every queued event has been processed.
        let mut hardware_failure: Option<String> = None;

        for event in self.engine.pump_events() {
            match event {
                PlaybackEvent::Failed { message, .. } => {
                    if self.hwdec_requested && !self.hwdec_fallback_done {
                        // Do not surface the error yet: retry with the
                        // software decoder first (see below).
                        hardware_failure = Some(message);
                    } else {
                        // mpv's diagnostic can quote the stream URL; never
                        // let it reach the UI for a stream.
                        self.error = Some(if self.is_stream {
                            "video stream unavailable".to_owned()
                        } else {
                            message
                        });
                        self.frame_pending = false;
                    }
                }
                PlaybackEvent::Ended { .. } => {
                    // `loop-file=inf` makes mpv loop natively; a stray Ended
                    // while looping must not pause the video.
                    if !self.looping {
                        let _ = self.engine.set_paused(true);
                    }
                }
                PlaybackEvent::PlaybackRestart => {
                    // A seek completed while paused produces no update
                    // callback; force the current frame through so the
                    // scrubber's target is what is on screen.
                    self.resolve_source_size(window);
                    self.frame_pending = true;
                }
                PlaybackEvent::Loaded => {
                    self.resolve_source_size(window);
                }
                // Property changes are polled by the chrome, not observed
                // here; `Shutdown` needs no player action.
                PlaybackEvent::PropertyChanged { .. } | PlaybackEvent::Shutdown => {}
                _ => {}
            }
        }

        if let Some(message) = hardware_failure {
            self.hwdec_fallback_done = true;
            // The diagnostic is developer-facing only; for a stream it can
            // quote the signed URL, so do not log it there.
            if self.is_stream {
                log::warn!("hardware decoding failed, retrying with software decoding");
            } else {
                log::warn!(
                    "hardware decoding failed, retrying with software decoding: {message}"
                );
            }
            if !self.switch_to_software_decoding() {
                self.error = Some(if self.is_stream {
                    "video stream unavailable".to_owned()
                } else {
                    message
                });
                self.frame_pending = false;
            }
            return false;
        }

        if self.error.is_some() {
            self.frame_pending = false;
            return false;
        }

        if self.engine.render_update() {
            self.frame_pending = true;
        }
        if !self.frame_pending {
            return false;
        }

        // `dwidth`/`dheight` may not be available at load time; retry while
        // a frame is pending so the no-upscale cap takes effect as soon as
        // mpv reports the decoded size (not on every idle tick).
        if self.source_size.is_none() {
            self.resolve_source_size(window);
        }

        // Layout may not have run yet. Keep the frame pending so the first
        // poll after `set_target_size` draws it.
        if self.render_size.0 < 2 || self.render_size.1 < 2 {
            return false;
        }

        self.frame_pending = false;
        let (width, height) = self.render_size;
        if let Err(err) = self
            .engine
            .render_sw(width as i32, height as i32, &mut self.buffer)
        {
            self.error = Some(if self.is_stream {
                "video stream unavailable".to_owned()
            } else {
                format!("video render failed: {err}")
            });
            return false;
        }

        let expected = width as usize * height as usize * 4;
        if self.buffer.len() != expected {
            return false;
        }
        rgba_to_bgra(&mut self.buffer);

        let texture_size = size(DevicePixels(width as i32), DevicePixels(height as i32));
        let bytes_per_row = width * 4;

        let Some(texture) = self.texture else {
            return match window.create_dynamic_texture(texture_size, &self.buffer, bytes_per_row) {
                Ok(texture) => {
                    self.texture = Some(texture);
                    self.upload_failures = 0;
                    true
                }
                Err(err) => {
                    // No dynamic-texture backend: permanent for this window.
                    // Do not retry every tick.
                    self.error = Some(format!("video texture unavailable: {err}"));
                    false
                }
            };
        };

        let bounds = Bounds {
            origin: point(DevicePixels(0), DevicePixels(0)),
            size: texture_size,
        };
        match window.update_dynamic_texture(texture, bounds, &self.buffer, bytes_per_row) {
            Ok(()) => {
                self.upload_failures = 0;
                true
            }
            Err(err) => {
                // The platform may still hold staged uploads from an
                // undrawn frame. Keep the texture and retry next poll; give
                // up after about a second of ticks so a real failure does
                // not spin forever.
                self.upload_failures = self.upload_failures.saturating_add(1);
                if self.upload_failures > 120 {
                    self.error = Some(format!("video upload failed: {err}"));
                    self.frame_pending = false;
                } else {
                    self.frame_pending = true;
                }
                false
            }
        }
    }

    /// Draw the latest frame into `bounds`, letterboxed to the frame's aspect
    /// ratio. Must be called from the paint phase.
    pub fn paint(&self, window: &mut Window, bounds: Bounds<Pixels>) {
        let Some(texture) = self.texture else {
            return;
        };
        let (width, height) = self.render_size;
        if width < 2 || height < 2 {
            return;
        }
        let fitted = contain_bounds(bounds, width as f32, height as f32);
        let _ = window.paint_dynamic_texture(fitted, texture);
    }

    /// Seed the decoded size from the post metadata. Without it the first frames
    /// render at the slot's aspect with black bars baked into the texture, which
    /// then covers the letterbox ambient instead of letting it show.
    pub fn set_source_hint(&mut self, width: u32, height: u32, window: &mut Window) {
        if self.source_size.is_some() || width == 0 || height == 0 {
            return;
        }
        self.source_size = Some((width, height));
        self.recompute_render_size(window);
    }

    /// Tell the player the destination size in device pixels.
    ///
    /// The render size changes only when this (or the decoded source size)
    /// changes; otherwise frames keep flowing at the old size. A resize while
    /// a frame is on screen re-renders it, so a paused video does not go
    /// blank.
    pub fn set_target_size(&mut self, window: &mut Window, target_size: Size<DevicePixels>) {
        let width = target_size.width.0.max(0);
        let height = target_size.height.0.max(0);
        let target = size(DevicePixels(width), DevicePixels(height));
        if self.target == target {
            return;
        }
        self.target = target;
        self.recompute_render_size(window);
    }

    /// Whether a frame has been uploaded and can be painted.
    pub fn has_frame(&self) -> bool {
        self.texture.is_some()
    }

    /// Resume playback.
    pub fn play(&self) {
        let _ = self.engine.set_paused(false);
    }

    /// Pause playback, keeping the current frame on screen.
    pub fn pause(&self) {
        let _ = self.engine.set_paused(true);
    }

    /// Toggle pause, using mpv's own state so external pauses are respected.
    pub fn toggle_play(&self) {
        let _ = self.engine.set_paused(!self.is_paused());
    }

    /// Seek to an absolute position in seconds.
    pub fn seek_absolute(&self, secs: f64) {
        let _ = self.engine.seek_absolute(secs.max(0.0));
    }

    /// Seek by a delta in seconds.
    pub fn seek_relative(&self, secs: f64) {
        let _ = self.engine.seek_relative(secs);
    }

    /// Set volume in percent (values above 100 are clamped).
    pub fn set_volume(&self, volume: u8) {
        let _ = self.engine.set_volume(f64::from(volume.min(100)));
    }

    /// Mute or unmute.
    pub fn set_muted(&self, muted: bool) {
        let _ = self.engine.set_muted(muted);
    }

    /// Loop the current file forever, or stop at the end.
    pub fn set_looping(&mut self, looping: bool) {
        self.looping = looping;
        let _ = self
            .engine
            .set_property("loop-file", if looping { "inf" } else { "no" });
    }

    /// Playback speed multiplier (`1.0` = normal).
    pub fn set_speed(&self, speed: f64) {
        if speed > 0.0 && speed.is_finite() {
            let _ = self.engine.set_speed(speed);
        }
    }

    /// Stop playback and unload the file. The last frame stays on screen.
    pub fn stop(&self) {
        let _ = self.engine.stop();
    }

    /// Current position in seconds (`0.0` when unknown).
    pub fn position(&self) -> f64 {
        self.engine.position().unwrap_or(0.0)
    }

    /// Total duration in seconds (`0.0` while unknown, e.g. live streams).
    pub fn duration(&self) -> f64 {
        self.engine.duration().unwrap_or(0.0)
    }

    /// Whether mpv is paused.
    pub fn is_paused(&self) -> bool {
        self.engine.is_paused()
    }

    /// Take the last playback/rendering error, if any.
    ///
    /// The first failure on a hardware-decoding session is not reported: the
    /// player retries once with software decoding instead (see
    /// [`switch_to_software_decoding`](Self::switch_to_software_decoding)).
    /// Stream URLs are never included.
    pub fn take_error(&mut self) -> Option<String> {
        self.error.take()
    }

    /// Release the GPU texture and mpv. The window is needed to free the
    /// dynamic texture through its renderer.
    pub fn shutdown(mut self, window: &mut Window) {
        self.shut_down = true;
        if let Some(texture) = self.texture.take() {
            window.remove_dynamic_texture(texture);
        }
        self.engine.detach_render();
        let _ = self.engine.stop();
    }

    /// Recover from a hardware-decoder failure by switching to software
    /// decoding and replaying the source.
    ///
    /// `hwdec` is a live mpv property (mpv's own Ctrl+h binding cycles it),
    /// so the render context and dynamic texture survive — only the video
    /// decoder is rebuilt. A failure normally ends the file and
    /// `keep-open=always` holds the last frame, so the source is reloaded;
    /// when playback had progressed, the reload resumes at the last
    /// position instead of restarting from zero.
    ///
    /// Returns `false` when the property change or the reload was rejected;
    /// the caller then reports the original failure.
    fn switch_to_software_decoding(&mut self) -> bool {
        if self.engine.set_property("hwdec", "no").is_err() {
            return false;
        }
        let resume = self.position();
        if load_source(&self.engine, &self.source).is_err() {
            return false;
        }
        if resume > 0.5 {
            let _ = self.engine.seek_absolute(resume);
        }
        self.error = None;
        // Do not force a render here: mpv reports the next real frame
        // through `render_update`, whereas an immediate `render_sw` would
        // upload the previous (or an undrawn, zeroed) buffer.
        true
    }

    /// Resolve the decoded video size once mpv knows it. A later change of
    /// render size recreates the texture on the next poll.
    fn resolve_source_size(&mut self, window: &mut Window) {
        if self.source_size.is_some() {
            return;
        }
        let width = self.engine.get_property::<i64>("dwidth").unwrap_or(0);
        let height = self.engine.get_property::<i64>("dheight").unwrap_or(0);
        if width > 0 && height > 0 {
            self.source_size = Some((width as u32, height as u32));
            self.recompute_render_size(window);
        }
    }

    fn recompute_render_size(&mut self, window: &mut Window) {
        let destination = (
            self.target.width.0.max(0) as u32,
            self.target.height.0.max(0) as u32,
        );
        let next = fit_render_size(destination, self.source_size);
        if next == self.render_size {
            return;
        }
        if let Some(texture) = self.texture.take() {
            window.remove_dynamic_texture(texture);
            // A paused player gets no update callback, so ask for a
            // re-render of the current frame at the new size.
            self.frame_pending = true;
        }
        self.render_size = next;
    }
}

impl Drop for VideoPlayer {
    fn drop(&mut self) {
        if self.shut_down {
            return;
        }
        // Texture removal without a window is supported by the dynamic
        // texture registry; the render context must be dropped before the
        // mpv core, which `detach_render` does.
        self.engine.detach_render();
        let _ = self.engine.stop();
        if let Some(texture) = self.texture.take() {
            texture.remove();
        }
    }
}

