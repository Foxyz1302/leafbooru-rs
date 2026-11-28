//! Worker plumbing for the search grid: the shared request/result types for
//! searches, pages and thumbnails, plus the prioritised thumbnail pool. All
//! blocking network/disk work runs here.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Condvar, Mutex};

use leafbooru_core::models::{MediaVariant, Page};

#[cfg(target_os = "android")]
use super::avif;
use super::THUMB_WORKERS;
use crate::model::AppModel;

pub(super) struct ThumbRequest {
    pub(super) generation: u64,
    pub(super) id: u64,
    pub(super) is_video: bool,
}

pub(super) struct ThumbResult {
    pub(super) generation: u64,
    pub(super) id: u64,
    pub(super) path: Result<PathBuf, String>,
}

pub(super) struct SearchJob {
    pub(super) rx: Receiver<(u64, String, Result<Page, String>)>,
}

pub(super) struct MoreJob {
    pub(super) rx: Receiver<(u64, Result<Page, String>)>,
}

struct QueueState {
    requests: VecDeque<ThumbRequest>,
    closed: bool,
}

/// Shared, cancellable request queue. The grid drains it on every visible-band
/// change so stale offscreen requests never block the tiles the user is
/// looking at (a plain mpsc FIFO did exactly that while scrolling).
pub(super) struct ThumbQueue {
    state: Mutex<QueueState>,
    wake: Condvar,
}

impl ThumbQueue {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(QueueState {
                requests: VecDeque::new(),
                closed: false,
            }),
            wake: Condvar::new(),
        })
    }

    /// Append in the given order. Callers pass the visible band nearest-first.
    pub(super) fn push_all(&self, requests: impl IntoIterator<Item = ThumbRequest>) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed {
            return;
        }
        state.requests.extend(requests);
        drop(state);
        self.wake.notify_all();
    }

    /// Block until a request is available, or return `None` once closed.
    fn take(&self) -> Option<ThumbRequest> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(request) = state.requests.pop_front() {
                return Some(request);
            }
            if state.closed {
                return None;
            }
            state = self.wake.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Drop every queued (not yet started) request and return them, so the
    /// caller can unmark their ids as pending and request them again later.
    pub(super) fn drain(&self) -> Vec<ThumbRequest> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.requests.drain(..).collect()
    }

    pub(super) fn close(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.closed = true;
        state.requests.clear();
        drop(state);
        self.wake.notify_all();
    }
}

/// Spawn the fixed thumbnail pool over `queue`; results arrive at the returned
/// receiver. Workers exit when the queue is closed (the view drops).
pub(super) fn spawn_thumbnail_pool(
    model: Arc<AppModel>,
    queue: Arc<ThumbQueue>,
) -> Receiver<ThumbResult> {
    let (thumb_res_tx, thumb_rx) = mpsc::channel::<ThumbResult>();
    for _ in 0..THUMB_WORKERS {
        let queue = Arc::clone(&queue);
        let results = thumb_res_tx.clone();
        let worker_model = Arc::clone(&model);
        std::thread::spawn(move || {
            while let Some(request) = queue.take() {
                let path =
                    worker_model.media_path(request.id, MediaVariant::Thumbnail, request.is_video);
                // Android has no native AVIF decoder in the Rust image crate
                // (dav1d is desktop-only). The platform can decode AVIF from
                // Android 12; swap the path for a cached JPEG sidecar (PNG
                // only when the preview has alpha).
                #[cfg(target_os = "android")]
                let path = path.and_then(avif::transcode_if_needed);
                if results
                    .send(ThumbResult {
                        generation: request.generation,
                        id: request.id,
                        path,
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
    }
    drop(thumb_res_tx);
    thumb_rx
}

/// Translate the Sankaku browsing-limit responses into an actionable message.
pub(super) fn friendly_more_error(error: &str) -> String {
    if error.contains("browsing limit")
        || error.contains("HTTP 408")
        || error.contains("HTTP 429")
    {
        "Browsing limit reached · sign in or retry later".to_owned()
    } else {
        error.to_owned()
    }
}
