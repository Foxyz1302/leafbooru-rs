//! Android zero-copy video spike: libmpv -> `AImageReader` Surface -> GPU buffer.
//!
//! This module is compiled only on Android and does nothing unless
//! [`ENABLED`] is true. It is a *probe*, not the production video path:
//! nothing here is wired to a GPUI texture yet. Its only job is to prove on
//! the phone that
//!
//! 1. libmpv can initialise its GLES `gpu` video output against an NDK
//!    `AImageReader` Surface (`--vo=gpu --gpu-context=android --wid=<Surface>`),
//! 2. MediaCodec hardware decoding is selected (`hwdec-current`), and
//! 3. frames arrive in the reader as `AImage`s backed by an `AHardwareBuffer`.
//!
//! How the pieces fit:
//!
//! - `AImageReader_newWithUsage(RGBA_8888, GPU_COLOR_OUTPUT | GPU_SAMPLED_IMAGE)`
//!   creates the GPU-writable queue (plain `AImageReader_new` uses CPU-read
//!   flags and would not work).
//! - `AImageReader_getWindow` -> `ANativeWindow_toSurface` turns the reader's
//!   producer into a Java `Surface`, kept as a JNI **global** reference; mpv's
//!   Android `wid` option is that `Surface` jobject, so the global must outlive
//!   the video output.
//! - `av_jni_set_java_vm` is called before libmpv is initialised. libmpv
//!   0.36's `hwdec_aimagereader.c` asserts that FFmpeg has a `JNIEnv`; without
//!   it the MediaCodec interop aborts. The JVM comes from the process-wide
//!   singleton that the host fills at `nativeStart` via `Env::get_java_vm`.
//! - Frames are drained with `AImageReader_acquireLatestImage` from the app's
//!   existing 8 ms video poll. Acquiring the latest image releases older ones,
//!   so a slow probe never backs the producer up.
//!
//! `hwdec=mediacodec` is the correct request: the `aimagereader` interop is
//! selected automatically for `vo=gpu` + `gpu-context=android`; there is no
//! `aimagereader` hwdec choice.

use std::ffi::{c_int, c_void};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use jni::JavaVM;
use jni::objects::{Global, JObject};
use mpv_engine::Engine;
use ndk::hardware_buffer::HardwareBufferUsage;
use ndk::media::image_reader::{AcquireResult, ImageFormat, ImageReader};
use ndk::native_window::NativeWindow;

/// Master switch for the spike.
///
/// `true` routes every Android video session through the zero-copy probe and
/// leaves the GPUI texture empty (the app shows a black canvas instead of the
/// picture). Flip to `false` to restore the normal software-render path.
/// Off by default: while on, the zero-copy probe owns video playback and the
/// detail canvas is intentionally black (nothing is painted yet). Flip to true,
/// rebuild, open three safe video posts and read `logcat | grep ZEROCOPY_SPIKE`.
pub const ENABLED: bool = false;

/// Default ring size. Three buffers mirrors mpv's own `hwdec_aimagereader`
/// internal reader and leaves headroom for the latest-image acquisition.
const MAX_IMAGES: i32 = 3;
/// Nominal reader size. mpv reconfigures the producer geometry from the
/// decoded video; the acquired `AImage`/`AHardwareBuffer` carry the truth and
/// are what the logs report.
const NOMINAL_WIDTH: i32 = 1920;
const NOMINAL_HEIGHT: i32 = 1080;

// FFmpeg's JNI hand-off, exported by the bundled LGPL `libmpv.so` (verified
// with `nm -D`: `T av_jni_set_java_vm`). It must run before `mpv_initialize`.
#[link(name = "mpv")]
unsafe extern "C" {
    fn av_jni_set_java_vm(vm: *mut c_void, log_ctx: *mut c_void) -> c_int;
}

/// Result of the one-time FFmpeg JVM hand-off (0 on success).
static JVM_HANDOFF: OnceLock<c_int> = OnceLock::new();

/// One probe session: the reader, its Surface, and the frame counters.
///
/// The fields drop in declaration order. `reader` and `_window` are released
/// before `surface`, but both drop only after the caller has stopped mpv (see
/// `VideoPlayer::drop`); mpv's VO holds its own `ANativeWindow` reference
/// obtained from the Surface, so the Surface global must outlive playback.
pub struct SpikeSession {
    reader: ImageReader,
    /// Kept alive alongside the Surface (the Surface itself also holds the
    /// producer). mpv obtains its own reference from the Surface at VO init.
    _window: NativeWindow,
    /// Java `Surface` global reference; its raw pointer is mpv's `wid`.
    /// Never read after creation: held solely to keep the Java object alive
    /// for as long as mpv's video output uses it.
    #[allow(dead_code)]
    surface: Global<JObject<'static>>,
    frames: u64,
    polls: u64,
    acquire_errors: u64,
    last_summary: Instant,
}

impl SpikeSession {
    /// Create the reader and Surface, install the JVM, and return the mpv
    /// options that engage the GLES zero-copy path.
    pub fn create() -> Result<(Self, Vec<(String, String)>)> {
        let vm = JavaVM::singleton()
            .map_err(|err| anyhow!("JavaVM singleton unavailable: {err}"))?;
        let handoff = *JVM_HANDOFF.get_or_init(|| {
            // SAFETY: `get_raw` is the process JVM captured by the host in
            // `nativeStart`; FFmpeg stores it process-wide. `log_ctx` is
            // optional and unused.
            let rc = unsafe {
                av_jni_set_java_vm(vm.get_raw().cast(), std::ptr::null_mut())
            };
            log::info!("ZEROCOPY_SPIKE av_jni_set_java_vm -> {rc} (0 = ok)");
            rc
        });
        if handoff != 0 {
            log::warn!("ZEROCOPY_SPIKE av_jni_set_java_vm returned {handoff}");
        }

        let reader = ImageReader::new_with_usage(
            NOMINAL_WIDTH,
            NOMINAL_HEIGHT,
            ImageFormat::RGBA_8888,
            HardwareBufferUsage::GPU_COLOR_OUTPUT | HardwareBufferUsage::GPU_SAMPLED_IMAGE,
            MAX_IMAGES,
        )
        .map_err(|err| anyhow!("AImageReader_newWithUsage failed: {err}"))?;
        log::info!(
            "ZEROCOPY_SPIKE reader created: {}x{} format={:?} max_images={} (GPU_COLOR_OUTPUT|GPU_SAMPLED_IMAGE)",
            reader.width().unwrap_or(-1),
            reader.height().unwrap_or(-1),
            reader.format().ok(),
            reader.max_images().unwrap_or(-1),
        );

        let window = reader
            .window()
            .map_err(|err| anyhow!("AImageReader_getWindow failed: {err}"))?;
        let surface = vm
            .attach_current_thread(|env| -> jni::errors::Result<Global<JObject<'static>>> {
                // SAFETY: `env` is the attached JNI environment and `window`
                // is a live ANativeWindow owned by the reader. The returned
                // jobject is a local `android.view.Surface` reference.
                let raw = unsafe { window.to_surface(env.get_raw().cast()) };
                if raw.is_null() {
                    return Err(jni::errors::Error::NullPtr("ANativeWindow_toSurface"));
                }
                // SAFETY: `raw` is a valid local reference just returned by
                // the JNI call above.
                let local = unsafe { JObject::from_raw(&*env, raw) };
                env.new_global_ref(local)
            })
            .map_err(|err| anyhow!("ANativeWindow_toSurface/global ref failed: {err}"))?;
        let wid = surface.as_obj().as_raw() as i64;
        log::info!("ZEROCOPY_SPIKE Surface global ref = {wid:#x} (mpv wid)");

        let options = vec![
            ("vo".to_owned(), "gpu".to_owned()),
            ("gpu-context".to_owned(), "android".to_owned()),
            // `gpu-context=android` is the GLES/EGL backend; pin the API so a
            // future rebuild with Vulkan cannot silently choose `gpu-next`.
            ("gpu-api".to_owned(), "opengl".to_owned()),
            // The `aimagereader` interop is selected automatically by mpv for
            // this vo/gpu-context combination.
            ("hwdec".to_owned(), "mediacodec".to_owned()),
            ("wid".to_owned(), wid.to_string()),
            ("keep-open".to_owned(), "yes".to_owned()),
            ("ao".to_owned(), "opensles".to_owned()),
            // We drive the reader from the 8 ms poll, not from mpv's frame
            // clock; never let the VO block on a target display time.
            ("video-timing-offset".to_owned(), "0".to_owned()),
            ("cache".to_owned(), "yes".to_owned()),
            ("cache-secs".to_owned(), "10".to_owned()),
            ("demuxer-max-bytes".to_owned(), "150MiB".to_owned()),
        ];

        Ok((
            Self {
                reader,
                _window: window,
                surface,
                frames: 0,
                polls: 0,
                acquire_errors: 0,
                last_summary: Instant::now(),
            },
            options,
        ))
    }

    /// Frames acquired from the reader so far.
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// Drain the newest image (if any) and log what it is.
    ///
    /// Called from the app's 8 ms video poll. `acquireLatestImage` is
    /// non-blocking and returns `NO_BUFFER_AVAILABLE` when the producer has
    /// not finished a frame.
    pub fn poll(&mut self, engine: &Engine) {
        self.polls = self.polls.saturating_add(1);

        match self.reader.acquire_latest_image() {
            Ok(AcquireResult::Image(image)) => {
                self.frames = self.frames.saturating_add(1);
                if self.frames <= 3 || self.frames % 60 == 0 {
                    let width = image.width().unwrap_or(-1);
                    let height = image.height().unwrap_or(-1);
                    let format = image
                        .format()
                        .map(|format| format!("{format:?}"))
                        .unwrap_or_else(|err| format!("<{err}>"));
                    match image.hardware_buffer() {
                        Ok(buffer) => {
                            let desc = buffer.describe();
                            log::info!(
                                "ZEROCOPY_SPIKE frame #{} image={}x{} format={} hwbuf=yes \
                                 buffer={}x{}x{} format={:?} usage={:#x} stride={}",
                                self.frames,
                                width,
                                height,
                                format,
                                desc.width,
                                desc.height,
                                desc.layers,
                                desc.format,
                                desc.usage.bits(),
                                desc.stride,
                            );
                        }
                        Err(err) => log::warn!(
                            "ZEROCOPY_SPIKE frame #{} image={}x{} format={} hwbuf=NO ({err})",
                            self.frames,
                            width,
                            height,
                            format,
                        ),
                    }
                }
                // `image` is dropped here: AImage_delete returns the buffer to
                // the reader, which is what keeps the producer flowing.
            }
            Ok(AcquireResult::NoBufferAvailable) => {}
            Ok(AcquireResult::MaxImagesAcquired) => {
                if self.polls % 120 == 0 {
                    log::warn!(
                        "ZEROCOPY_SPIKE frame ring full (all {} images acquired)",
                        MAX_IMAGES
                    );
                }
            }
            Err(err) => {
                self.acquire_errors = self.acquire_errors.saturating_add(1);
                if self.acquire_errors <= 3 || self.acquire_errors % 120 == 0 {
                    log::warn!(
                        "ZEROCOPY_SPIKE acquire_latest_image failed (#{}): {err}",
                        self.acquire_errors,
                    );
                }
            }
        }

        if self.last_summary.elapsed() >= Duration::from_secs(1) {
            self.last_summary = Instant::now();
            let text = |name: &str| {
                engine
                    .get_property::<String>(name)
                    .unwrap_or_else(|err| format!("<{err}>"))
            };
            let fps = engine.get_property::<f64>("estimated-vf-fps").ok();
            log::info!(
                "ZEROCOPY_SPIKE 1s frames={} polls={} hwdec-current={} \
                 hwdec-interop={} vo-configured={} estimated-vf-fps={} acquire-errors={}",
                self.frames,
                self.polls,
                text("hwdec-current"),
                text("hwdec-interop"),
                text("vo-configured"),
                fps.map(|fps| format!("{fps:.1}"))
                    .unwrap_or_else(|| "<none>".to_owned()),
                self.acquire_errors,
            );
        }
    }
}

/// Log the effective mpv values once a session is built, including every
/// option whose read-back differs from what was requested.
pub fn log_mpv_state(engine: &Engine) {
    let text = |name: &str| {
        engine
            .get_property::<String>(name)
            .unwrap_or_else(|err| format!("<{err}>"))
    };
    let wid = engine
        .get_property::<i64>("wid")
        .map(|wid| format!("{wid:#x}"))
        .unwrap_or_else(|err| format!("<{err}>"));
    log::info!(
        "ZEROCOPY_SPIKE mpv state: vo={} gpu-context={} gpu-api={} hwdec={} \
         hwdec-current={} hwdec-interop={} wid={} ao={} video-format={}",
        text("vo"),
        text("gpu-context"),
        text("gpu-api"),
        text("hwdec"),
        text("hwdec-current"),
        text("hwdec-interop"),
        wid,
        text("ao"),
        text("video-format"),
    );
}
