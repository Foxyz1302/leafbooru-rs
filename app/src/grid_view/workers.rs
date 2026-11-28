//! Worker plumbing for the search grid: the shared request/result types for
//! searches, pages and thumbnails, plus the thumbnail thread pool and its
//! error-message helper. All blocking network/disk work runs here.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use leafbooru_core::models::{MediaVariant, Page};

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

/// Spawn the fixed thumbnail pool. Workers share one request receiver and send
/// `ThumbResult`s back; they exit when the view drops the request sender.
pub(super) fn spawn_thumbnail_pool(
    model: Arc<AppModel>,
) -> (Sender<ThumbRequest>, Receiver<ThumbResult>) {
    let (thumb_tx, thumb_req_rx) = mpsc::channel::<ThumbRequest>();
    let (thumb_res_tx, thumb_rx) = mpsc::channel::<ThumbResult>();
    let requests = Arc::new(Mutex::new(thumb_req_rx));
    for _ in 0..THUMB_WORKERS {
        let requests = Arc::clone(&requests);
        let results = thumb_res_tx.clone();
        let worker_model = Arc::clone(&model);
        std::thread::spawn(move || loop {
            // Hold the receive lock only until a request arrives; the fetch
            // itself runs unlocked so the workers overlap.
            let request = match requests.lock() {
                Ok(guard) => guard.recv(),
                Err(_) => break,
            };
            let Ok(request) = request else { break };
            let path =
                worker_model.media_path(request.id, MediaVariant::Thumbnail, request.is_video);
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
        });
    }
    drop(thumb_res_tx);
    (thumb_tx, thumb_rx)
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
