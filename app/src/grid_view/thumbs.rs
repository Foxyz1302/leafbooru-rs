//! Visible-band thumbnail scheduling and result polling.

use std::sync::mpsc::TryRecvError;

use gpui::*;
use leaf_widgets::TileState;

use super::workers::ThumbRequest;
use super::{GridView, BAND_PREFETCH, MAX_DRAIN};

impl GridView {
    /// Ask the worker pool for thumbnails covering the visible band.
    ///
    /// Tiles whose image was evicted from the GPU atlas still have a cached
    /// path, so they are re-attached locally instead of being requested again
    /// (the worker pool would skip them as already-known and they would stay
    /// "Loading…" forever).
    pub(super) fn request_thumb_band(
        &mut self,
        first: usize,
        last: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if first > last {
            return;
        }
        // Cancel requests queued for an older band: the user is looking at a
        // different slice now and FIFO workers would otherwise finish dozens
        // of stale thumbnails first. In-flight requests (already popped) are
        // left alone; their results still populate the cache.
        for stale in self.thumb_queue.drain() {
            if stale.generation == self.current_gen {
                self.thumb_pending.remove(&stale.id);
                self.model.note_thumb_cancelled(stale.generation, stale.id);
            }
        }
        let count = self.model.post_count();
        if count == 0 {
            return;
        }
        let first = first.saturating_sub(BAND_PREFETCH);
        let last = last.saturating_add(BAND_PREFETCH).min(count - 1);
        let mut needed = Vec::new();
        let mut restore = Vec::new();
        for index in first..=last {
            let Some(post) = self.model.post_at(index) else {
                continue;
            };
            let id = post.id;
            if self.thumb_pending.contains(&id) || self.thumb_failed.contains(&id) {
                continue;
            }
            if let Some(path) = self.thumb_paths.get(&id).cloned() {
                let evicted = self
                    .grid
                    .read(cx)
                    .items()
                    .get(index)
                    .is_some_and(|item| item.state == TileState::Loading && item.source.is_none());
                if evicted {
                    restore.push((id, path));
                }
                continue;
            }
            // Posts without any media URL are marked NoPreview in sync_items.
            if !post.has_media_urls() {
                continue;
            }
            self.thumb_pending.insert(id);
            self.model.note_thumb_requested(self.current_gen, id);
            needed.push((id, post.is_video()));
        }
        for (id, path) in restore {
            self.grid
                .update(cx, |grid, cx| grid.set_item_image(id, &path, window, cx));
        }
        if needed.is_empty() {
            return;
        }
        let generation = self.current_gen;
        let requests: Vec<ThumbRequest> = needed
            .into_iter()
            .map(|(id, is_video)| ThumbRequest {
                generation,
                id,
                is_video,
            })
            .collect();
        self.thumb_queue.push_all(requests);
        self.ensure_poll(cx);
    }

    pub(super) fn poll_thumbs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let generation = self.current_gen;
        let current_gen = self.model.search_gen();
        let mut changed = false;
        for _ in 0..MAX_DRAIN {
            match self.thumb_rx.try_recv() {
                Ok(result) => {
                    if result.generation != generation || result.generation != current_gen {
                        continue;
                    }
                    self.thumb_pending.remove(&result.id);
                    match result.path {
                        Ok(path) => {
                            // HUD counters: cache file size + request-to-ready
                            // latency (the path is a local cache file by now).
                            let bytes = std::fs::metadata(&path)
                                .map(|meta| meta.len())
                                .unwrap_or(0);
                            self.model
                                .note_thumb_loaded(result.generation, result.id, bytes);
                            self.thumb_paths.insert(result.id, path.clone());
                            self.grid.update(cx, |grid, cx| {
                                grid.set_item_image(result.id, &path, window, cx)
                            });
                        }
                        Err(err) => {
                            self.model
                                .note_thumb_failed(result.generation, result.id);
                            self.thumb_failed.insert(result.id);
                            self.grid.update(cx, |grid, cx| {
                                grid.update_item(
                                    result.id,
                                    |item| item.state = TileState::Failed,
                                    cx,
                                )
                            });
                            if self.last_thumb_error.as_deref() != Some(err.as_str()) {
                                self.last_thumb_error = Some(err.clone());
                                cx.emit(super::GridEvent::Notify(format!(
                                    "Thumbnail failed: {err}"
                                )));
                            }
                        }
                    }
                    changed = true;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    // Workers are gone (panicked or the view is dropping); stop
                    // the poll loop from spinning on a permanently empty queue.
                    self.thumb_pending.clear();
                    break;
                }
            }
        }
        if changed {
            cx.notify();
        }
    }
}
