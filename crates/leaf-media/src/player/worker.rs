//! Off-thread video rendering: the thread that owns mpv's render context.
//!
//! mpv's render API is single-threaded — exactly one thread may call the
//! `mpv_render_*` functions at a time (mpv's `render.h`, "Threading"), and the
//! render thread must not wait on a thread that is inside other libmpv calls.
//! This module gives that thread its own render loop: it sits on mpv's update
//! callback (coalesced to a flag), calls `render_sw`, converts the pixels and
//! publishes the newest finished frame into a one-slot mailbox.
//!
//! The UI thread never renders: it takes the published frame, uploads it into
//! the GPUI dynamic texture, and recycles the buffer. A two-buffer pool lets
//! mpv render into one while the UI uploads the other; frames that finish
//! before the UI picks up the previous one are dropped (the mailbox keeps only
//! the newest), never queued.
//!
//! The worker touches nothing but this module's condvar and mailbox. It never
//! calls a non-render libmpv function and never waits on the UI thread, which
//! is what mpv's threading contract requires.

use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Instant;

use mpv_engine::{Engine, RenderPixelFormat};


/// One finished frame, tightly packed BGRA8, ready for upload.
pub(crate) struct Frame {
    /// Frame width in pixels.
    pub width: u32,
    /// Frame height in pixels.
    pub height: u32,
    /// `width * height * 4` bytes, BGRA order.
    pub data: Vec<u8>,
}

/// Work the worker must not lose, plus the frame mailbox.
struct State {
    /// Render size requested by the UI thread; `(0, 0)` until layout runs.
    size: (u32, u32),
    /// mpv's update callback fired since the last render.
    request: bool,
    /// Re-render the current frame even without new mpv work (resize, a seek
    /// while paused, a forced redraw).
    force: bool,
    /// Newest finished frame waiting for the UI thread.
    ready: Option<Frame>,
    /// Textures the worker may render into again; capped at two.
    idle: Vec<Vec<u8>>,
    /// First render failure, taken by the UI thread.
    error: Option<String>,
    /// Wall time of the last completed render (decode + scale + conversion).
    render_micros: u64,
    /// At least one real frame has been published. Forced redraws before the
    /// first frame would upload mpv's empty buffer, so they wait for mpv.
    rendered_any: bool,
    /// Teardown requested; the worker exits.
    stop: bool,
    /// A render failure already parked the worker; wait for teardown without
    /// spinning on further callbacks.
    fatal: bool,
}

/// Shared between the UI thread (mailbox owner), the worker (producer) and
/// mpv's update callback (wake signal only).
pub(crate) struct FrameShared {
    state: Mutex<State>,
    wakeup: Condvar,
}

impl FrameShared {
    /// A mailbox with no frame, no target size and no error.
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State {
                size: (0, 0),
                request: false,
                force: false,
                ready: None,
                idle: Vec::new(),
                error: None,
                render_micros: 0,
                rendered_any: false,
                stop: false,
                fatal: false,
            }),
            wakeup: Condvar::new(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn wait<'a>(&self, guard: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
        self.wakeup
            .wait(guard)
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Copy of the callback-safe wake: mpv has new render work. Called from
    /// mpv's render thread (and once synchronously at attach), so it may only
    /// set the flag — never call into mpv or the UI.
    pub(crate) fn notify_update(&self) {
        let mut state = self.lock();
        state.request = true;
        drop(state);
        self.wakeup.notify_one();
    }

    /// Ask for the current frame to be rendered again even if mpv reports no
    /// new work (layout resize, a paused seek's redraw).
    pub(crate) fn request_force(&self) {
        let mut state = self.lock();
        state.force = true;
        drop(state);
        self.wakeup.notify_one();
    }

    /// Set the size mpv should render at. A change invalidates the frame on
    /// screen, so the current frame is re-rendered at the new size.
    pub(crate) fn set_size(&self, size: (u32, u32)) {
        let mut state = self.lock();
        if state.size == size {
            return;
        }
        state.size = size;
        if size.0 >= 2 && size.1 >= 2 {
            state.force = true;
        }
        drop(state);
        self.wakeup.notify_one();
    }

    /// Take the newest finished frame, if any.
    pub(crate) fn take_frame(&self) -> Option<Frame> {
        self.lock().ready.take()
    }

    /// Whether a frame is waiting (checked before resolving the source size,
    /// which costs an mpv property read).
    pub(crate) fn has_ready(&self) -> bool {
        self.lock().ready.is_some()
    }

    /// Return a buffer for reuse, keeping the pool at two entries.
    pub(crate) fn recycle(&self, data: Vec<u8>) {
        let mut state = self.lock();
        if state.idle.len() < 2 {
            state.idle.push(data);
        }
    }

    /// Put an un-uploaded frame back for a retry (a platform that refused an
    /// update because it still holds staged uploads). A newer frame wins.
    pub(crate) fn requeue(&self, frame: Frame) {
        let mut state = self.lock();
        if state.ready.is_some() {
            if state.idle.len() < 2 {
                state.idle.push(frame.data);
            }
        } else {
            state.ready = Some(frame);
        }
    }

    /// Take the first render error, if any.
    pub(crate) fn take_error(&self) -> Option<String> {
        self.lock().error.take()
    }

    /// Duration of the last completed render in microseconds (`0` until one
    /// has happened).
    pub(crate) fn render_micros(&self) -> u64 {
        self.lock().render_micros
    }

    /// Stop the worker; the next [`spawn`] join returns once the in-flight
    /// render has finished.
    pub(crate) fn request_stop(&self) {
        let mut state = self.lock();
        state.stop = true;
        drop(state);
        self.wakeup.notify_all();
    }

    /// Block until there is something to render. `None` means teardown.
    fn next_job(&self) -> Option<Job> {
        let mut state = self.lock();
        loop {
            if state.stop {
                return None;
            }
            if !state.fatal {
                // A forced redraw before the first real frame would upload
                // mpv's still-empty buffer (black over the loading spinner),
                // so forces only act once a frame has been produced.
                let force = state.force && state.rendered_any;
                if state.request || force {
                    state.request = false;
                    state.force = false;
                    let (width, height) = state.size;
                    // Before layout there is nothing to render at; the wake
                    // is dropped and `set_size` forces again once it knows.
                    if width >= 2 && height >= 2 {
                        return Some(Job { width, height });
                    }
                }
            }
            state = self.wait(state);
        }
    }

    fn take_idle(&self) -> Vec<u8> {
        self.lock().idle.pop().unwrap_or_default()
    }

    /// Publish a finished frame. An older un-uploaded frame is superseded and
    /// its buffer recycled — the mailbox never queues.
    fn publish(&self, frame: Frame, micros: u64) {
        let mut state = self.lock();
        state.render_micros = micros;
        state.rendered_any = true;
        if let Some(old) = state.ready.replace(frame) {
            if state.idle.len() < 2 {
                state.idle.push(old.data);
            }
        }
    }

    /// Record the first render failure; later frames are not produced.
    fn fail(&self, message: String) {
        let mut state = self.lock();
        state.fatal = true;
        if state.error.is_none() {
            state.error = Some(message);
        }
    }
}

struct Job {
    width: u32,
    height: u32,
}

/// Spawn the render worker. It owns every `render_sw` call from here on.
pub(crate) fn spawn(
    engine: Arc<Engine>,
    shared: Arc<FrameShared>,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("leaf-video-render".to_owned())
        .spawn(move || run(engine, shared))
}

fn run(engine: Arc<Engine>, shared: Arc<FrameShared>) {
    loop {
        let Some(job) = shared.next_job() else {
            return;
        };
        let mut buffer = shared.take_idle();
        let started = Instant::now();
        // `bgr0` writes GPUI's DynamicTexture byte order directly, so the
        // worker does no swizzle pass at all.
        let result = engine.render_sw_with(
            job.width as i32,
            job.height as i32,
            RenderPixelFormat::Bgra,
            &mut buffer,
        );
        match result {
            Ok(()) => {
                let expected = job.width as usize * job.height as usize * 4;
                if buffer.len() != expected {
                    // No render backend yet (render_sw no-ops) or an
                    // unexpected frame size: nothing to publish.
                    shared.recycle(buffer);
                    continue;
                }
                let micros = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
                shared.publish(
                    Frame {
                        width: job.width,
                        height: job.height,
                        data: buffer,
                    },
                    micros,
                );
            }
            Err(err) => shared.fail(format!("video render failed: {err}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(value: u8) -> Frame {
        Frame {
            width: 2,
            height: 2,
            data: vec![value; 16],
        }
    }

    #[test]
    fn stop_ends_the_job_loop_without_blocking() {
        let shared = FrameShared::new();
        shared.request_stop();
        assert!(shared.next_job().is_none());
    }

    #[test]
    fn publish_keeps_only_the_newest_frame() {
        let shared = FrameShared::new();
        shared.publish(frame(1), 500);
        shared.publish(frame(2), 700);

        assert!(shared.has_ready());
        assert_eq!(shared.render_micros(), 700);
        let newest = shared.take_frame().expect("a frame is ready");
        assert_eq!(newest.data[0], 2, "the older frame was superseded");
        assert!(!shared.has_ready());
        // The superseded buffer went back to the pool.
        assert_eq!(shared.take_idle().len(), 16);
    }

    #[test]
    fn requeue_never_replaces_a_newer_frame() {
        let shared = FrameShared::new();
        shared.publish(frame(2), 0);
        shared.requeue(frame(1));
        assert_eq!(shared.take_frame().expect("newer frame").data[0], 2);
        // The requeued buffer is recyclable instead.
        assert_eq!(shared.take_idle().len(), 16);
    }

    #[test]
    fn idle_pool_stays_bounded() {
        let shared = FrameShared::new();
        for _ in 0..5 {
            shared.recycle(vec![0; 16]);
        }
        assert!(shared.lock().idle.len() <= 2);
    }
}
