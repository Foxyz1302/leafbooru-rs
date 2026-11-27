//! Vsync-paced, demand-driven frames for the Android loops.
//!
//! Both loops — [`jni::run_event_loop`](super::jni::run_event_loop) over
//! `android-activity` and the [`host`](super::host) render thread — used to
//! call [`AndroidWindow::request_frame`](super::window::AndroidWindow::request_frame)
//! on every iteration and pace themselves with a sleep, leaving the frame rate
//! to the swapchain: with `Mailbox` presentation a scrolling window was drawn
//! as fast as the CPU could lay it out, most of those frames were dropped by
//! the compositor, and an idle window still cost a wakeup every 500 µs.
//!
//! Now the loop draws only when GPUI asked for a frame *and* a vsync has
//! passed since:
//!
//! 1. GPUI raises demand through `PlatformWindow::frame_waker` /
//!    `schedule_frame` (both forwarded here by `AndroidPlatformWindow`), a
//!    surface swap or a resume raise it through [`resume`], and software
//!    keyboard input raises it from the UI thread through [`wake`].
//! 2. The first demand since the last frame asks the vsync thread to post
//!    one `AChoreographer` frame callback. When it fires, the vsync thread
//!    marks a frame due and wakes the loop's `ALooper`.
//! 3. The loop takes the due frame with [`take_frame`] and ticks GPUI once.
//!    A frame that left the window dirty (an animation, a fling) re-raises
//!    demand from inside the tick, which posts the next callback.
//!
//! Between frames the loop blocks on the looper for as long as
//! [`poll_timeout`] allows; input, main-thread tasks and lifecycle commands
//! all reach the looper through their own file descriptors, so nothing is
//! missed while it sleeps.
//!
//! The choreographer lives on its own thread rather than the loop's looper
//! because `android-activity` treats every looper source it did not register
//! as an error (`Spurious ALOOPER_POLL_CALLBACK`, logged on each delivery —
//! at 60 Hz that is a logcat flood); a plain `ALooper_wake` is the one signal
//! it accepts silently. The hop costs a few microseconds per frame.
//!
//! The pacing itself lives in the platform-neutral, unit-tested
//! [`FramePacer`]; this module is the thread-local instance plus the vsync
//! thread and `ALooper` glue around it. Without a choreographer (no looper
//! available to the vsync thread) the pacer spaces frames by a 60 Hz clock.

use std::{
    cell::RefCell,
    ptr,
    sync::{
        OnceLock,
        atomic::{AtomicBool, AtomicPtr, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use crate::frame_pacer::FramePacer;
use ndk::looper::ForeignLooper;
use parking_lot::Mutex;

/// Longest the loop blocks with nothing due; a missed wakeup costs at most
/// this much latency instead of a frozen app.
const IDLE_POLL_CAP: Duration = Duration::from_secs(1);

/// The display refresh rate the pacer assumes (60 Hz until a host reports
/// otherwise). A frame slower than the refresh interval stops waiting for
/// vsyncs, and the clock fallback spaces frames by it. On a 120 Hz panel the
/// stock 60 Hz constant makes every frame take at least one 8.3 ms vsync to
/// be handed over, halving the achievable rate.
static REFRESH_MILLIHZ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(60_000);

/// Report the panel refresh rate (e.g. 120.0). Call before the render thread
/// installs its pacer; the Android host reads it from the WindowManager.
pub fn set_refresh_rate(hz: f32) {
    if hz.is_finite() && hz >= 1.0 && hz <= 1000.0 {
        REFRESH_MILLIHZ.store((hz * 1000.0).round() as u32, Ordering::Relaxed);
    }
}

pub(crate) fn refresh_interval() -> Duration {
    let milli_hz = REFRESH_MILLIHZ.load(Ordering::Relaxed).max(1) as f64;
    Duration::from_secs_f64(1000.0 / milli_hz)
}

thread_local! {
    /// The loop thread's pacer, installed by [`install`].
    static PACER: RefCell<Option<FramePacer>> = const { RefCell::new(None) };
}

/// The loop thread's `ALooper`, for [`wake`] from other threads.
static MAIN_LOOPER: Mutex<Option<ForeignLooper>> = Mutex::new(None);

/// The vsync thread's `ALooper`; null while it has no choreographer.
static VSYNC_LOOPER: AtomicPtr<ndk_sys::ALooper> = AtomicPtr::new(ptr::null_mut());

/// The vsync thread, spawned once per process; `true` if it found a
/// choreographer.
static VSYNC_THREAD: OnceLock<bool> = OnceLock::new();

/// The loop asked the vsync thread to post a frame callback.
static POST_REQUESTED: AtomicBool = AtomicBool::new(false);

/// A frame callback fired and its frame has not been handed to the pacer yet.
static FRAME_DUE: AtomicBool = AtomicBool::new(false);

/// Demand raised from a thread that is not the loop thread; the loop turns it
/// into [`schedule_frame`] on its next iteration.
static OFF_THREAD_DEMAND: AtomicBool = AtomicBool::new(false);

/// A frame was requested since the last one was taken. Used to pipeline the
/// next vsync callback while the current frame draws.
static DEMAND: AtomicBool = AtomicBool::new(false);

/// Clear state owned by a NativeActivity event-loop entry before its Activity
/// session is replaced. The vsync worker is process-lived; its pending demand
/// and the loop-thread pacer are entry-scoped.
pub(crate) fn reset_native_session() {
    let old_looper = MAIN_LOOPER.lock().take();
    drop(old_looper);
    POST_REQUESTED.store(false, Ordering::Release);
    FRAME_DUE.store(false, Ordering::Release);
    OFF_THREAD_DEMAND.store(false, Ordering::Release);
    PACER.with(|slot| *slot.borrow_mut() = None);
}

/// Installs the pacer on the calling thread, which must own an `ALooper`
/// (`android-activity`'s native thread, or the host render thread after
/// `ALooper_prepare`). Idempotent; spawns the vsync thread on first use.
pub(crate) fn install() {
    let looper = ForeignLooper::for_thread();
    let old_looper = std::mem::replace(&mut *MAIN_LOOPER.lock(), looper);
    drop(old_looper);

    let has_choreographer = *VSYNC_THREAD.get_or_init(spawn_vsync_thread);
    PACER.with(|slot| {
        if slot.borrow().is_some() {
            return;
        }
        let pacer = if has_choreographer {
            FramePacer::with_vsync(
                Box::new(|| {
                    POST_REQUESTED.store(true, Ordering::Release);
                    wake_vsync_looper();
                }),
                refresh_interval(),
            )
        } else {
            log::warn!("frame_source: no AChoreographer available; pacing by clock");
            FramePacer::with_clock(refresh_interval())
        };
        *slot.borrow_mut() = Some(pacer);
    });
}

/// Starts the vsync thread and waits until it reports whether it has a
/// choreographer, so the caller can pick the pacer to match.
fn spawn_vsync_thread() -> bool {
    let (ready_tx, ready_rx) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("gpui-vsync".into())
        .spawn(move || vsync_thread(ready_tx));
    match spawned {
        Ok(_) => ready_rx.recv().unwrap_or(false),
        Err(err) => {
            log::warn!("frame_source: could not spawn the vsync thread: {err}");
            false
        }
    }
}

fn vsync_thread(ready: mpsc::Sender<bool>) {
    // SAFETY: called once on this fresh thread; `AChoreographer_getInstance`
    // needs the looper to exist first and returns null otherwise.
    let (looper, choreographer) = unsafe {
        let looper = ndk_sys::ALooper_prepare(0);
        let choreographer = if looper.is_null() {
            ptr::null_mut()
        } else {
            ndk_sys::AChoreographer_getInstance()
        };
        (looper, choreographer)
    };
    if choreographer.is_null() {
        let _ = ready.send(false);
        return;
    }
    VSYNC_LOOPER.store(looper, Ordering::Release);
    let _ = ready.send(true);

    loop {
        if POST_REQUESTED.swap(false, Ordering::AcqRel) {
            // SAFETY: the choreographer belongs to this thread and lives as
            // long as it; the callback takes no data pointer.
            unsafe {
                ndk_sys::AChoreographer_postFrameCallback(
                    choreographer,
                    Some(on_vsync),
                    ptr::null_mut(),
                )
            };
        }
        // Returns on the frame callback (delivered through this looper) and on
        // a wake from `POST_REQUESTED`.
        // SAFETY: called only from the thread that owns this looper.
        unsafe { ndk_sys::ALooper_pollOnce(-1, ptr::null_mut(), ptr::null_mut(), ptr::null_mut()) };
    }
}

unsafe extern "C" fn on_vsync(
    _frame_time_nanos: std::os::raw::c_long,
    _data: *mut std::ffi::c_void,
) {
    FRAME_DUE.store(true, Ordering::Release);
    wake_main_looper();
}

fn wake_vsync_looper() {
    // The process-lived vsync worker owns this looper for its entire lifetime.
    let looper = VSYNC_LOOPER.load(Ordering::Acquire);
    if !looper.is_null() {
        // SAFETY: ALooper_wake is safe from any thread; this looper is retained
        // by the process-lived worker and is never reset by native-session teardown.
        unsafe { ndk_sys::ALooper_wake(looper) };
    }
}

fn wake_main_looper() {
    // Clone the acquired reference while synchronized, then call the NDK after
    // unlocking. A concurrent reset may release the slot but not this clone.
    let looper = MAIN_LOOPER.lock().clone();
    if let Some(looper) = looper {
        looper.wake();
    }
}

/// Runs `f` on the loop thread's pacer after handing it any vsync the vsync
/// thread reported since the last call.
fn with_pacer<R>(f: impl FnOnce(&FramePacer) -> R) -> Option<R> {
    PACER.with(|slot| {
        let slot = slot.borrow();
        let pacer = slot.as_ref()?;
        if FRAME_DUE.swap(false, Ordering::AcqRel) {
            pacer.on_vsync();
        }
        Some(f(pacer))
    })
}

/// Asks for a frame at the next vsync. On the loop thread this posts the
/// callback (once); from any other thread it records the demand and wakes the
/// loop so it can post.
pub(crate) fn schedule_frame() {
    DEMAND.store(true, Ordering::Release);
    if with_pacer(|pacer| pacer.schedule(Instant::now())).is_none() {
        OFF_THREAD_DEMAND.store(true, Ordering::Release);
        wake();
    }
}

/// Re-posts the vsync callback after a surface swap or a resume: a callback
/// posted before the app went to the background may never fire.
pub(crate) fn resume() {
    if with_pacer(|pacer| pacer.resume(Instant::now())).is_none() {
        schedule_frame();
    }
}

/// Whether the loop should tick GPUI now. Call once per loop iteration,
/// only while the window can draw; a frame left untaken stays due.
pub(crate) fn take_frame() -> bool {
    if OFF_THREAD_DEMAND.swap(false, Ordering::AcqRel) {
        schedule_frame();
    }
    with_pacer(|pacer| {
        let taken = pacer.take_frame(Instant::now());
        if taken && DEMAND.swap(false, Ordering::AcqRel) {
            pacer.pipeline();
        }
        taken
    })
    .unwrap_or(false)
}

/// How long the loop may block on its looper: zero with a frame due, up to
/// the next delayed dispatcher task or the fallback frame otherwise, and
/// never more than [`IDLE_POLL_CAP`]. `can_draw` is whether the loop would
/// take a frame right now; while the window is inactive a due frame stays
/// owed but must not keep the loop awake.
pub(crate) fn poll_timeout(next_delayed_task: Option<Instant>, can_draw: bool) -> Duration {
    let now = Instant::now();
    let mut timeout = IDLE_POLL_CAP;
    if let Some(due) = next_delayed_task {
        timeout = timeout.min(due.saturating_duration_since(now));
    }
    if can_draw {
        if let Some(Some(frame)) = with_pacer(|pacer| pacer.poll_timeout(now)) {
            timeout = timeout.min(frame);
        }
    }
    // The loops hand this to `ALooper_pollOnce` in whole milliseconds; round
    // up so a sub-millisecond remainder does not become a zero-timeout spin.
    Duration::from_millis(timeout.as_micros().div_ceil(1000) as u64)
}

/// Wakes the loop from any thread so it notices work that arrived outside
/// the looper's file descriptors (`TEXT_INPUT_DIRTY`, [`schedule_frame`]
/// from another thread). A no-op before [`install`].
pub(crate) fn wake() {
    wake_main_looper();
}
