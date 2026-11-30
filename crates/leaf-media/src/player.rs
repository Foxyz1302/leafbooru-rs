//! `VideoPlayer`: libmpv software rendering bridged into a GPUI
//! `DynamicTexture`.
//!
//! Frames take this path:
//!
//! 1. mpv's render-update callback wakes a dedicated render worker (see
//!    [`worker`]); the worker owns mpv's render context and is the only thread
//!    that ever calls `render_sw`.
//! 2. The worker renders the newest frame, converts it to the BGRA8 GPUI
//!    expects and publishes it into a one-slot mailbox, reusing a
//!    two-buffer pool (mpv fills one while the UI uploads the other).
//! 3. The app calls [`VideoPlayer::poll`] from its timer: it drains mpv
//!    events, takes at most one finished frame and uploads it into the
//!    dynamic texture. Decode, scaling and pixel conversion never run on the
//!    UI thread; only the upload does.
//! 4. The app calls [`VideoPlayer::paint`] from its paint phase.
//!
//! No frame is produced unless mpv reports render work (or the render size
//! changed / a paused seek needs a redraw), and the UI drops intermediate
//! frames instead of queueing them. The per-frame render/upload split is
//! exposed through [`VideoStats`].
//!
//! ## Hardware decoding
//!
//! `render_sw` can only read frames from system RAM, so a hardware decoder
//! must copy them back. On Android `hwdec=mediacodec-copy` (mpv manual:
//! "copies video back to system RAM (Android only)") would let MediaCodec
//! decode and mpv copy NV12/YUV into normal frames for the software render
//! context to convert. That mode is measurably *worse* than software decoding
//! on the reference phone, so [`REQUESTED_HWDEC`] is `no` until a zero-copy
//! Surface route exists; the constant exists so it can be A/B'd.
//!
//! The fallback machinery is kept: if the engine cannot even be built with
//! the requested decoder, or mpv reports a playback failure while it is
//! active, the player switches to software decoding (a live `hwdec` property
//! change, like mpv's own Ctrl+h binding) and replays the source once. The
//! active value is visible in [`VideoStats::hwdec`] (`hwdec-current`).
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
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Instant;

use anyhow::{anyhow, Context as _, Result};
use gpui::{point, size, Bounds, DevicePixels, DynamicTexture, Pixels, Size, Window};
use mpv_engine::{Engine, PlaybackEvent};

use crate::swizzle::{contain_bounds, fit_render_size};

mod buffer;
mod stats;
mod worker;

pub use stats::VideoStats;

use worker::{Frame, FrameShared};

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
    shared: &Arc<FrameShared>,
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

    let render_wake = Arc::clone(shared);
    engine
        .attach_sw_render(move || {
            // mpv render thread (and once synchronously here): the callback
            // may only signal, never call libmpv or the UI.
            render_wake.notify_update();
        })
        .context("mpv software render attach failed")?;

    apply_stream_headers(&engine, source);
    let _ = engine.set_muted(muted);
    let _ = engine.set_volume(f64::from(volume.min(100)));

    load_source(&engine, source)?;
    Ok(engine)
}

/// Apply the stream headers both video paths need.
///
/// Same user agent and host headers the HTTP media fetch sends (Gelbooru's CDN
/// 302s to HTML without a same-site Referer; mpv would then retry/fail slowly).
fn apply_stream_headers(engine: &Engine, source: &VideoSource) {
    if let VideoSource::Stream { headers, .. } = source {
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
/// Construct on the UI thread; [`poll`](Self::poll) from the application's
/// timer (it only drains events and uploads), paint from the paint phase, and
/// call [`shutdown`](Self::shutdown) with the window (or just drop it) when
/// the video leaves the screen. Renders happen on the player's own worker
/// thread, so `poll` never decodes or converts pixels.
pub struct VideoPlayer {
    /// Shared with the render worker, which is the only thread that calls
    /// `render_sw`.
    engine: Arc<Engine>,
    /// Worker mailbox and wake state.
    shared: Arc<FrameShared>,
    /// The render worker, joined on shutdown.
    worker: Option<JoinHandle<()>>,
    /// The source, kept so the hardware-decoding fallback can replay it.
    source: VideoSource,
    texture: Option<DynamicTexture>,
    /// Destination size in device pixels, last seen from layout.
    target: Size<DevicePixels>,
    /// Size mpv should render at, derived from `target` and the source size.
    render_size: (u32, u32),
    /// Decoded video dimensions (`dwidth`/`dheight`), once mpv reports them.
    source_size: Option<(u32, u32)>,
    error: Option<String>,
    looping: bool,
    is_stream: bool,
    /// The engine was created asking for hardware decoding
    /// ([`REQUESTED_HWDEC`]).
    hwdec_requested: bool,
    /// The one-shot software-decoding retry already ran; later failures are
    /// reported to the caller instead of retried forever.
    hwdec_fallback_done: bool,
    /// Consecutive failed uploads; the platform can refuse an update while
    /// it still holds staged uploads, so a few retries are normal.
    upload_failures: u32,
    /// Wall time of the last successful upload, in microseconds.
    upload_micros: u64,
    shut_down: bool,
    /// Android zero-copy probe session (see `zerocopy_spike`). `None` for the
    /// normal software-render path; set only when the spike is enabled.
    ///
    /// Declared **last** on purpose: fields drop in declaration order, so the
    /// `engine` above is destroyed (releasing mpv's video output and its
    /// `ANativeWindow` reference) before this session releases the
    /// `AImageReader` and the Java `Surface` global ref.
    #[cfg(target_os = "android")]
    spike: Option<crate::zerocopy_spike::SpikeSession>,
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
        // Android zero-copy probe: entirely separate engine path (vo=gpu into
        // an AImageReader Surface). Inert unless the const is flipped.
        #[cfg(target_os = "android")]
        if crate::zerocopy_spike::ENABLED {
            return Self::new_zerocopy_spike(source, muted, volume, looping);
        }

        let is_stream = source.is_stream();
        let shared = FrameShared::new();
        let mut hwdec_requested = REQUESTED_HWDEC != "no";

        let engine = match build_engine(
            &source,
            muted,
            volume,
            looping,
            REQUESTED_HWDEC,
            &shared,
        ) {
            Ok(engine) => engine,
            Err(err) if hwdec_requested => {
                // The option value itself can be rejected by an mpv built
                // without that hwdec (the `hwdec` choice list is compiled
                // in). Retry soft rather than losing video entirely.
                log::warn!(
                    "mpv failed with hwdec={REQUESTED_HWDEC}, retrying software decoding: {err:#}"
                );
                hwdec_requested = false;
                build_engine(&source, muted, volume, looping, "no", &shared)
                    .context("mpv init failed")?
            }
            Err(err) => return Err(err),
        };
        let engine = Arc::new(engine);
        let worker = worker::spawn(Arc::clone(&engine), Arc::clone(&shared))
            .map_err(|err| anyhow!("video render thread failed: {err}"))?;

        Ok(Self {
            engine,
            shared,
            worker: Some(worker),
            source,
            texture: None,
            target: size(DevicePixels(0), DevicePixels(0)),
            render_size: (0, 0),
            source_size: None,
            error: None,
            looping,
            is_stream,
            hwdec_requested,
            hwdec_fallback_done: false,
            upload_failures: 0,
            upload_micros: 0,
            shut_down: false,
            #[cfg(target_os = "android")]
            spike: None,
        })
    }

    /// Android probe: play through libmpv's GLES `gpu` output into an
    /// `AImageReader` Surface and log the frames that arrive.
    ///
    /// No software render context and no render worker: mpv owns the video
    /// output and writes straight into the reader's `AHardwareBuffer`s. The
    /// GPUI texture stays empty, so the app paints a black canvas; the proof
    /// is in the `ZEROCOPY_SPIKE` logcat lines.
    #[cfg(target_os = "android")]
    fn new_zerocopy_spike(
        source: VideoSource,
        muted: bool,
        volume: u8,
        looping: bool,
    ) -> Result<Self> {
        use crate::zerocopy_spike;

        let is_stream = source.is_stream();
        let (spike, options) = zerocopy_spike::SpikeSession::create()?;
        log::info!("ZEROCOPY_SPIKE mpv options: {options:?}");

        let mut builder = mpv_engine::Engine::builder();
        for (name, value) in &options {
            builder = builder.property(name, value);
        }
        let engine = match builder.build() {
            Ok(engine) => engine,
            Err(err) => {
                // mpv names the rejected option in its diagnostic. Log both
                // the display and debug forms before surfacing the error.
                log::error!("ZEROCOPY_SPIKE mpv init failed: {err}");
                log::error!("ZEROCOPY_SPIKE mpv init debug: {err:?}");
                return Err(anyhow::Error::new(err).context(
                    "mpv zero-copy spike init failed (see the option log above)",
                ));
            }
        };
        zerocopy_spike::log_mpv_state(&engine);

        apply_stream_headers(&engine, &source);
        let _ = engine.set_muted(muted);
        let _ = engine.set_volume(f64::from(volume.min(100)));
        if let Err(err) = load_source(&engine, &source) {
            log::error!("ZEROCOPY_SPIKE load failed: {err}");
            return Err(err);
        }
        log::info!(
            "ZEROCOPY_SPIKE session started ({})",
            if is_stream { "stream" } else { "local file" },
        );

        Ok(Self {
            engine: Arc::new(engine),
            shared: FrameShared::new(),
            worker: None,
            source,
            texture: None,
            target: size(DevicePixels(0), DevicePixels(0)),
            render_size: (0, 0),
            source_size: None,
            error: None,
            looping,
            is_stream,
            hwdec_requested: false,
            hwdec_fallback_done: true,
            upload_failures: 0,
            upload_micros: 0,
            shut_down: false,
            spike: Some(spike),
        })
    }

    /// Drain mpv events and upload at most one finished frame.
    ///
    /// Returns `true` when the visible video changed, so the caller can
    /// schedule a repaint. Playback and render errors are not returned here;
    /// read them with [`take_error`](Self::take_error). The expensive work
    /// (decode, scaling, BGRA conversion) happens on the render worker; this
    /// call only moves the newest finished frame into the dynamic texture.
    pub fn poll(&mut self, window: &mut Window) -> bool {
        // Android zero-copy probe: drain events, then drain the reader. No
        // texture upload, so nothing is redrawn.
        #[cfg(target_os = "android")]
        if self.spike.is_some() {
            let mut failure = None;
            let mut loaded = false;
            for event in self.engine.pump_events() {
                match event {
                    PlaybackEvent::Failed { message, .. } => {
                        // Never log a stream diagnostic verbatim: it can quote
                        // the (possibly signed) URL.
                        failure = Some(if self.is_stream {
                            "video stream unavailable".to_owned()
                        } else {
                            message
                        });
                    }
                    PlaybackEvent::Loaded => loaded = true,
                    _ => {}
                }
            }
            if loaded {
                log::info!("ZEROCOPY_SPIKE file loaded");
            }
            if let Some(message) = failure {
                log::error!("ZEROCOPY_SPIKE playback failed: {message}");
                self.error = Some(message);
            }
            let engine = Arc::clone(&self.engine);
            if let Some(spike) = self.spike.as_mut() {
                spike.poll(&engine);
            }
            return false;
        }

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
                        self.error = Some(self.mask_stream_detail(message));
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
                    self.shared.request_force();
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
                self.error = Some(self.mask_stream_detail(message));
            }
            return false;
        }

        if let Some(message) = self.shared.take_error() {
            self.error = Some(self.mask_stream_detail(message));
        }

        if self.error.is_some() {
            return false;
        }

        // A frame may be waiting even when the source size is still unknown;
        // resolve it before judging whether the frame matches the layout.
        // `dwidth`/`dheight` may not be available at load time, so retry
        // while a frame is waiting instead of on every idle tick.
        if self.source_size.is_none() && self.shared.has_ready() {
            self.resolve_source_size(window);
        }

        // At most one upload per poll: a frame that finished while the UI was
        // busy is superseded by the newer one in the mailbox, not queued.
        let Some(frame) = self.shared.take_frame() else {
            return false;
        };
        let Frame {
            width,
            height,
            data,
        } = frame;

        // A frame rendered for a size the layout has since left: drop it and
        // let the forced re-render at the current size arrive. (Paint would
        // otherwise stretch it.)
        if (width, height) != self.render_size {
            self.shared.recycle(data);
            return false;
        }

        let texture_size = size(DevicePixels(width as i32), DevicePixels(height as i32));
        let bytes_per_row = width * 4;

        let Some(texture) = self.texture else {
            let started = Instant::now();
            return match window.create_dynamic_texture(texture_size, &data, bytes_per_row) {
                Ok(texture) => {
                    self.upload_micros = elapsed_micros(started);
                    self.texture = Some(texture);
                    self.upload_failures = 0;
                    self.shared.recycle(data);
                    true
                }
                Err(err) => {
                    // No dynamic-texture backend: permanent for this window.
                    // Do not retry every tick.
                    self.error = Some(format!("video texture unavailable: {err}"));
                    self.shared.recycle(data);
                    false
                }
            };
        };

        let bounds = Bounds {
            origin: point(DevicePixels(0), DevicePixels(0)),
            size: texture_size,
        };
        let started = Instant::now();
        match window.update_dynamic_texture(texture, bounds, &data, bytes_per_row) {
            Ok(()) => {
                self.upload_micros = elapsed_micros(started);
                self.upload_failures = 0;
                self.shared.recycle(data);
                true
            }
            Err(err) => {
                // The platform may still hold staged uploads from an
                // undrawn frame. Keep the frame for the next poll; give up
                // after about a second of ticks so a real failure does not
                // spin forever.
                self.upload_failures = self.upload_failures.saturating_add(1);
                if self.upload_failures > 120 {
                    self.error = Some(format!("video upload failed: {err}"));
                    self.shared.recycle(data);
                } else {
                    self.shared.requeue(Frame {
                        width,
                        height,
                        data,
                    });
                }
                false
            }
        }
    }

    /// Never let an mpv diagnostic quote a stream's (possibly signed) URL.
    fn mask_stream_detail(&self, message: String) -> String {
        if self.is_stream {
            "video stream unavailable".to_owned()
        } else {
            message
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
    ///
    /// In the Android zero-copy probe this means "the reader delivered at
    /// least one image"; no GPUI texture exists, so painting stays a no-op.
    pub fn has_frame(&self) -> bool {
        #[cfg(target_os = "android")]
        if let Some(spike) = self.spike.as_ref() {
            return spike.frames() > 0;
        }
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
        self.stop_worker();
        if let Some(texture) = self.texture.take() {
            window.remove_dynamic_texture(texture);
        }
        self.engine.detach_render();
        // The `engine` field is dropped before `spike` (declaration order), so
        // mpv has released the video output by the time the reader and the
        // Surface global ref go away.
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
        }
        self.render_size = next;
        // The worker re-renders the current frame at the new size, including
        // while paused (mpv sends no update callback then).
        self.shared.set_size(next);
    }

    /// Stop and join the render worker. The render context must not be
    /// detached while the worker is inside `render_sw`, so callers do this
    /// before [`Engine::detach_render`].
    fn stop_worker(&mut self) {
        self.shared.request_stop();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// Elapsed time since `started` in whole microseconds, saturating.
fn elapsed_micros(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX)
}

impl Drop for VideoPlayer {
    fn drop(&mut self) {
        if self.shut_down {
            return;
        }
        // Join the render worker before the render context goes away: the
        // worker may be inside `render_sw`.
        self.stop_worker();
        self.engine.detach_render();
        // `engine` is declared before `spike`, so mpv is destroyed first (see
        // the field comment).
        let _ = self.engine.stop();
        // Texture removal without a window is supported by the dynamic
        // texture registry.
        if let Some(texture) = self.texture.take() {
            texture.remove();
        }
    }
}

