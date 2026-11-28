//! Detail media: per-slot worker requests, the decoded-image cache, the
//! loading/error states and the absolutely positioned pager slots.
//!
//! Only the slots the pager currently reports are requested (at most four).
//! Results are generation-guarded by the request id stored in `pending`, and
//! images are dropped (`Window::drop_image` + `ImageSource::remove_asset`)
//! as soon as their slot leaves the window so the atlas is never asked to
//! hold more than four full images.

use std::collections::HashSet;
use std::path::PathBuf;

use std::sync::Arc;
use std::time::Duration;

use gpui::*;
use leafbooru_core::models::{MediaVariant, Post};
use leaf_widgets::WaterfallGrid;

use crate::model::format_bytes;

use super::{DetailView, MediaResult};

impl DetailView {
    /// Ask the workers for every slot that has no result yet, then evict
    /// everything the pager no longer shows. Never blocks.
    pub(super) fn ensure_media(
        &mut self,
        slots: &[(usize, f32, Option<Post>)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut active: HashSet<u64> = HashSet::new();
        for (_, _, post) in slots {
            if let Some(post) = post {
                active.insert(post.id);
            }
        }

        for (_, _, post) in slots {
            let Some(post) = post else { continue };
            let id = post.id;
            if self.images.contains_key(&id)
                || self.paths.contains_key(&id)
                || self.errors.contains_key(&id)
                || self.pending.contains_key(&id)
            {
                continue;
            }
            // A streamed video is handed to mpv directly; no download worker.
            if post.is_video() && self.model.media_location(id, MediaVariant::Full).is_some() {
                continue;
            }
            // Restricted/pending posts have no URL at all; retrying cannot help.
            if !post.has_media_urls() {
                self.errors.insert(id, "no media URL for post".to_owned());
                continue;
            }
            let request = self.next_request_gen;
            self.next_request_gen = self.next_request_gen.wrapping_add(1);
            self.pending.insert(id, request);

            let tx = self.media_tx.clone();
            let model = Arc::clone(&self.model);
            let progress_model = Arc::clone(&self.model);
            let is_video = post.is_video();
            std::thread::spawn(move || {
                // The worker cannot touch `DetailView`; it publishes the byte
                // count on the shared model and the detail timer picks it up
                // (see the hook in `drain_previews`).
                let mut report = |done: u64, total: Option<u64>| {
                    progress_model.note_detail_progress(id, done, total);
                };
                let result =
                    model.media_path_with_progress(id, MediaVariant::Full, is_video, &mut report);
                let _ = tx.send(MediaResult { request, id, result });
            });
        }

        let stale_images: Vec<u64> = self
            .images
            .keys()
            .copied()
            .filter(|id| !active.contains(id))
            .collect();
        for id in stale_images {
            if let Some(image) = self.images.remove(&id) {
                let _ = window.drop_image(image);
            }
        }

        // Ambients are cached per post independently of `images`: a video gets
        // one from its decoded preview and has no full image at all.
        let stale_ambients: Vec<u64> = self
            .ambients
            .keys()
            .copied()
            .filter(|id| !active.contains(id))
            .collect();
        for id in stale_ambients {
            if let Some(blur) = self.ambients.remove(&id) {
                let _ = window.drop_image(blur);
            }
        }

        let stale_sources: Vec<u64> = self
            .sources
            .keys()
            .copied()
            .filter(|id| !active.contains(id))
            .collect();
        for id in stale_sources {
            if let Some(source) = self.sources.remove(&id) {
                cx.remove_asset::<ImgResourceLoader>(&source);
            }
        }

        let stale_previews: Vec<u64> = self
            .preview_sources
            .keys()
            .copied()
            .filter(|id| !active.contains(id))
            .collect();
        for id in stale_previews {
            if let Some(source) = self.preview_sources.remove(&id) {
                cx.remove_asset::<ImgResourceLoader>(&source);
            }
        }

        self.paths.retain(|id, _| active.contains(id));
        self.errors.retain(|id, _| active.contains(id));
        self.pending.retain(|id, _| active.contains(id));
        let stale_previews: Vec<u64> = self
            .preview_images
            .keys()
            .copied()
            .filter(|id| !active.contains(id))
            .collect();
        for id in stale_previews {
            if let Some(image) = self.preview_images.remove(&id) {
                let _ = window.drop_image(image);
            }
        }
        self.preview_paths.retain(|id, _| active.contains(id));
        self.preview_pending.retain(|id, _| active.contains(id));
        self.preview_failed.retain(|id| active.contains(id));
        // Drop progress for posts that no longer have a worker in flight, so a
        // stalled bar can never outlive its request.
        self.model
            .retain_detail_progress(|id| self.pending.contains_key(&id));
    }

    /// Feed the asset loader for every path whose image is not decoded yet.
    /// `use_asset` decodes off the UI thread and repaints this view when the
    /// decode finishes.
    pub(super) fn decode_media(
        &mut self,
        slots: &[(usize, f32, Option<Post>)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut todo: Vec<(u64, std::path::PathBuf)> = Vec::new();
        for (_, _, post) in slots {
            let Some(post) = post else { continue };
            if self.images.contains_key(&post.id) || self.errors.contains_key(&post.id) {
                continue;
            }
            if let Some(path) = self.paths.get(&post.id) {
                todo.push((post.id, path.clone()));
            }
        }

        for (id, path) in todo {
            let source = self.sources.entry(id).or_insert_with(|| Resource::from(path));
            match window.use_asset::<ImgResourceLoader>(&*source, &mut *cx) {
                Some(Ok(image)) => {
                    self.images.insert(id, image);
                    // The preview was only the placeholder.
                    if let Some(preview) = self.preview_images.remove(&id) {
                        let _ = window.drop_image(preview);
                    }
                }
                Some(Err(error)) => {
                    self.errors.insert(id, error.to_string());
                    self.paths.remove(&id);
                }
                None => {}
            }
        }
    }

    /// Request the preview (thumbnail) for every video slot that has no
    /// ambient yet. Video posts have no decoded full image to blur, so the
    /// letterbox ambient is built from the preview through the same worker +
    /// `DiskCache` path the grid uses. Never blocks.
    pub(super) fn ensure_previews(&mut self, slots: &[(usize, f32, Option<Post>)]) {
        for (_, _, post) in slots {
            let Some(post) = post else { continue };
            let id = post.id;
            if self.ambients.contains_key(&id)
                || self.preview_paths.contains_key(&id)
                || self.preview_pending.contains_key(&id)
                || self.preview_failed.contains(&id)
            {
                continue;
            }
            // Restricted/pending posts have no preview URL; retrying cannot help.
            if !post.has_media_urls() {
                continue;
            }
            let request = self.next_preview_gen;
            self.next_preview_gen = self.next_preview_gen.wrapping_add(1);
            self.preview_pending.insert(id, request);

            let tx = self.preview_tx.clone();
            let model = Arc::clone(&self.model);
            let is_video = post.is_video();
            std::thread::spawn(move || {
                let result = model.media_path(id, MediaVariant::Thumbnail, is_video);
                // Sankaku previews are AVIF and Android has no dav1d: run the
                // same platform transcode the grid worker uses, or the ambient
                // never appears before the full image.
                #[cfg(target_os = "android")]
                let result = result.and_then(crate::grid_view::avif::transcode_if_needed);
                let _ = tx.send(MediaResult { request, id, result });
            });
        }
    }

    /// Decode each fetched preview and blur it into the shared ambient cache.
    /// `use_asset` decodes off the UI thread; the decoded preview texture is
    /// dropped immediately because only the 64 px blurred copy is kept.
    pub(super) fn decode_previews(
        &mut self,
        slots: &[(usize, f32, Option<Post>)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut todo: Vec<(u64, PathBuf)> = Vec::new();
        for (_, _, post) in slots {
            let Some(post) = post else { continue };
            if self.ambients.contains_key(&post.id)
                || self.preview_failed.contains(&post.id)
                || self.preview_images.contains_key(&post.id)
            {
                continue;
            }
            if let Some(path) = self.preview_paths.get(&post.id) {
                todo.push((post.id, path.clone()));
            }
        }

        for (id, path) in todo {
            let source = self
                .preview_sources
                .entry(id)
                .or_insert_with(|| Resource::from(path));
            match window.use_asset::<ImgResourceLoader>(&*source, &mut *cx) {
                Some(Ok(image)) => {
                    let blurred = WaterfallGrid::blurred_backdrop(&image);
                    // Kept as the placeholder while the full image loads; the
                    // eviction pass drops it with the slot.
                    if let Some(previous) = self.preview_images.insert(id, Arc::clone(&image)) {
                        let _ = window.drop_image(previous);
                    }
                    if let Some(source) = self.preview_sources.remove(&id) {
                        cx.remove_asset::<ImgResourceLoader>(&source);
                    }
                    self.preview_paths.remove(&id);
                    match blurred {
                        Some(blurred) => {
                            if let Some(previous) = self.ambients.insert(id, blurred) {
                                let _ = window.drop_image(previous);
                            }
                        }
                        None => {
                            self.preview_failed.insert(id);
                        }
                    }
                }
                Some(Err(_)) => {
                    // No preview: the letterbox stays flat, never an error view.
                    self.preview_failed.insert(id);
                    self.preview_paths.remove(&id);
                    if let Some(source) = self.preview_sources.remove(&id) {
                        cx.remove_asset::<ImgResourceLoader>(&source);
                    }
                }
                None => {}
            }
        }
    }

    /// Move finished preview fetches into `preview_paths`. Called from the
    /// main timer; generations keep a result from an old slot inert.
    pub(super) fn drain_previews(&mut self, cx: &mut Context<Self>) -> bool {
        let mut changed = false;
        loop {
            let received = match self.preview_rx.try_recv() {
                Ok(message) => message,
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
            };
            if self.preview_pending.get(&received.id) != Some(&received.request) {
                continue;
            }
            self.preview_pending.remove(&received.id);
            match received.result {
                Ok(path) => {
                    self.preview_paths.insert(received.id, path);
                }
                Err(_) => {
                    self.preview_failed.insert(received.id);
                }
            }
            changed = true;
        }
        // Full-image downloads publish progress on `AppModel` (the only handle
        // the worker shares), not on a channel. The detail timer calls this
        // every tick while `pending` is non-empty, so this is the poll point
        // that turns a new byte count into a repaint. No blocking work.
        if self.model.take_detail_progress_update() {
            changed = true;
        }
        if changed {
            cx.notify();
        }
        changed
    }

    /// The element for one pager slot. The caller positions it; this returns
    /// the media, loading or error layer filling it.
    pub(super) fn slot_content(
        &mut self,
        post: &Post,
        is_current: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if post.is_video() {
            // The ambient comes from the preview and can paint before (and
            // without) a video frame, so the letterbox is never flat black.
            let ambient = self.ambient_layer(post.id);
            let content = if !is_current {
                div().size_full().into_any_element()
            } else if self.video.error.is_some() && !self.video_is_active() {
                self.video_error_view(cx)
            } else if self.video_is_active() {
                self.video_canvas()
            } else {
                self.loading_view(post, true)
            };
            return div()
                .size_full()
                .children(ambient)
                .child(content)
                .into_any_element();
        }

        if is_current {
            // Two-tier note: core exposes only the 1600 px `Full` variant, so
            // there is no native file to request at high zoom. The Full image
            // is shown at every scale (`ZoomState::wants_full_res` would gate
            // a native request once the model grows one).
            let viewport = size(px(self.width), px(self.height));
            let contained = contain_size(viewport, post.width, post.height);
            self.zoom.set_bounds(viewport, contained);
        }

        if let Some(image) = self.images.get(&post.id).cloned() {
            // Every slot, not just the current one: during a swipe the incoming
            // post's letterbox was flat black.
            let ambient = self.ambient(post.id, &image, window);
            if is_current && self.zoom.is_zoomed() {
                let bounds = self.zoom.image_bounds();
                return div()
                    .size_full()
                    .children(ambient)
                    .child(
                        img(image)
                            .id(("detail-image", post.id))
                            .absolute()
                            .left(px(bounds.origin.x.as_f32()))
                            .top(px(bounds.origin.y.as_f32()))
                            .w(px(bounds.size.width.as_f32()))
                            .h(px(bounds.size.height.as_f32()))
                            .object_fit(ObjectFit::Fill),
                    )
                    .into_any_element();
            }
            return div()
                .size_full()
                .children(ambient)
                .child(
                    img(image)
                        .id(("detail-image", post.id))
                        .absolute()
                        .inset_0()
                        .size_full()
                        .object_fit(ObjectFit::Contain),
                )
                .into_any_element();
        }

        if let Some(preview) = self.preview_images.get(&post.id).cloned() {
            // Low-res preview at the same aspect: the picture is visible from the
            // first frame and the full image simply replaces it.
            return div()
                .size_full()
                .children(self.ambient_layer(post.id))
                .child(
                    img(preview)
                        .id(("detail-preview", post.id))
                        .absolute()
                        .inset_0()
                        .size_full()
                        .object_fit(ObjectFit::Contain),
                )
                .into_any_element();
        }

        if let Some(error) = self.errors.get(&post.id).cloned() {
            return self.error_view(post, &error, cx);
        }

        // Still loading, but the preview's blur already fills the letterbox.
        div()
            .size_full()
            .children(self.ambient_layer(post.id))
            .child(self.loading_view(post, is_current))
            .into_any_element()
    }

    /// Dimmed, heavily blurred copy of the current image filling the slot, so
    /// the letterbox reads as part of the artwork instead of flat black.
    fn ambient(
        &mut self,
        post_id: u64,
        image: &Arc<RenderImage>,
        window: &mut Window,
    ) -> Option<AnyElement> {
        if !self.ambients.contains_key(&post_id) {
            let blurred = WaterfallGrid::blurred_backdrop(image)?;
            if let Some(previous) = self.ambients.insert(post_id, blurred) {
                let _ = window.drop_image(previous);
            }
        }
        self.ambient_layer(post_id)
    }

    /// Paint the cached blurred copy for `post_id`, if one exists. Shared by
    /// images (built from the decoded full image) and videos (built from the
    /// decoded preview).
    fn ambient_layer(&self, post_id: u64) -> Option<AnyElement> {
        let blurred = self.ambients.get(&post_id).cloned()?;
        let image_size = blurred.size(0);
        let (iw, ih) = (
            image_size.width.0 as f32,
            image_size.height.0 as f32,
        );
        Some(
            div()
                .absolute()
                .inset_0()
                .child(
                    // Cover, never stretch: a squeezed copy of the artwork reads
                    // as a rendering mistake, a cover crop reads as ambience.
                    canvas(
                        |bounds, _window, _cx| bounds,
                        move |bounds, _state, window, _cx| {
                            let bw = bounds.size.width.as_f32();
                            let bh = bounds.size.height.as_f32();
                            if iw <= 0.0 || ih <= 0.0 || bw <= 0.0 || bh <= 0.0 {
                                return;
                            }
                            // Cover, then zoom: the border columns of a
                            // blurred copy keep a band of the image's own edge
                            // colour (the yellow strip on bright artwork).
                            let scale = (bw / iw).max(bh / ih) * 1.35;
                            let (w, h) = (iw * scale, ih * scale);
                            let rect = Bounds::new(
                                point(
                                    bounds.origin.x + px((bw - w) * 0.5),
                                    bounds.origin.y + px((bh - h) * 0.5),
                                ),
                                size(px(w), px(h)),
                            );
                            // Square: the fill runs under the system bars and to
                            // the window edges, so it must not be cut.
                            let _ = window.paint_image(
                                bounds.intersect(&rect),
                                rect,
                                Corners::default(),
                                blurred.clone(),
                                0,
                                false,
                            );
                        },
                    )
                    .absolute()
                    .inset_0(),
                )
                // Dim it below the media: colour, not a second picture.
                .child(div().absolute().inset_0().bg(rgba(0x07070a8c)))
                .into_any_element(),
        )
    }

    fn loading_view(&self, post: &Post, is_current: bool) -> AnyElement {
        let id = post.id;
        let label = if post.is_video() {
            "Preparing video…"
        } else {
            "Loading full image…"
        };
        let progress = self.model.detail_progress(id);
        // A determinate bar only while bytes remain. A disk-cache hit reports
        // `done == total` immediately: the spinner covers the decode instead of
        // flashing a full bar, and an abandoned download cannot leave a stale
        // partial bar once its worker is gone.
        let determinate = progress.and_then(|progress| {
            let total = progress.total.filter(|total| *total > 0)?;
            (progress.done < total).then_some((progress.done, total))
        });
        // Bytes so far, only when no total was announced (a cache hit reports
        // `done == total`, which must keep the plain indeterminate look).
        let unknown_total_bytes = progress
            .filter(|progress| progress.total.is_none())
            .map(|progress| progress.done)
            .filter(|done| *done > 0);

        let mut view = div()
            .id(("detail-loading", id))
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2();
        // Only the centre slot animates: three offscreen spinners would keep
        // the whole view repainting at 20 fps while a page is loading. A
        // determinate bar is static data, so it is drawn on every slot.
        if is_current && determinate.is_none() {
            view = view.child(spinner(("detail-spinner", id), 24.0));
        }
        view = view.child(
            div()
                .text_sm()
                .text_color(rgb(0x9a9aa4))
                .child(label),
        );
        if let Some((done, total)) = determinate {
            let fraction = (done as f32 / total as f32).clamp(0.0, 1.0);
            let percent = (fraction * 100.0).round() as u32;
            view = view
                .child(
                    // Thin determinate bar: a track plus a fraction-width fill.
                    div()
                        .w(px(180.))
                        .h(px(3.))
                        .flex_none()
                        .overflow_hidden()
                        .rounded_full()
                        .bg(rgba(0xffffff1f))
                        .child(
                            div()
                                .h_full()
                                .w(relative(fraction))
                                .rounded_full()
                                .bg(rgb(0x60a5fa)),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(0x8a8a96))
                        .child(format!(
                            "{} / {} · {percent}%",
                            format_bytes(done),
                            format_bytes(total)
                        )),
                );
        } else if let Some(done) = unknown_total_bytes {
            // No `Content-Length`: keep the indeterminate spinner, but show
            // how much has arrived so a slow link still reads as progress.
            view = view.child(
                div()
                    .text_xs()
                    .text_color(rgb(0x8a8a96))
                    .child(format!("{} downloaded", format_bytes(done))),
            );
        }
        view.into_any_element()
    }

    fn error_view(&self, post: &Post, error: &str, cx: &mut Context<Self>) -> AnyElement {
        let id = post.id;
        let missing = !post.has_media_urls() || error.contains("no media URL");
        let message = if missing {
            format!("No media available · post {}", post.source_id)
        } else {
            let kind = if post.is_video() { "Video" } else { "Image" };
            format!("{kind} unavailable · post {} · {error}", post.source_id)
        };
        let mut view = div()
            .id(("detail-error", id))
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .px_4()
            .text_center()
            .child(div().text_sm().text_color(rgb(0xd6d6dc)).child(message));
        if !missing {
            view = view.child(
                div()
                    .id(("detail-retry", id))
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .bg(rgb(0x2563eb))
                    .text_color(rgb(0xffffff))
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(0x3b82f6)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.retry_media(id, window, cx);
                    }))
                    .child("Retry"),
            );
        }
        view.into_any_element()
    }

    fn retry_media(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        // Removing the pending entry makes any in-flight result for the old
        // generation unroutable; the next render requests a fresh one.
        self.pending.remove(&id);
        self.errors.remove(&id);
        self.paths.remove(&id);
        if let Some(source) = self.sources.remove(&id) {
            cx.remove_asset::<ImgResourceLoader>(&source);
        }
        if let Some(image) = self.images.remove(&id) {
            let _ = window.drop_image(image);
        }
        if let Some(blur) = self.ambients.remove(&id) {
            let _ = window.drop_image(blur);
        }
        if self.video.post == Some(id) {
            self.stop_video(window);
            self.video.error = None;
        }
        cx.notify();
    }
}

/// The image rectangle for `width`/`height` contained in `viewport`.
pub(super) fn contain_size(viewport: Size<Pixels>, width: u32, height: u32) -> Size<Pixels> {
    if width == 0 || height == 0 {
        return viewport;
    }
    let scale = (viewport.width.as_f32() / width as f32)
        .min(viewport.height.as_f32() / height as f32);
    size(px(width as f32 * scale), px(height as f32 * scale))
}

/// Three pulsing dots, driven by one 20 fps animation.
pub(super) fn spinner(id: impl Into<ElementId>, size: f32) -> AnyElement {
    let dot = (size * 0.28).clamp(4.0, 8.0);
    let gap = (size * 0.18).max(2.0);
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(gap))
        .h(px(size))
        .with_animation(
            id,
            Animation::new(Duration::from_millis(1000))
                .repeat_synced()
                .with_max_fps(20.0),
            move |_, delta| {
                let dots: Vec<AnyElement> = (0..3)
                    .map(|index| {
                        let phase = (delta + index as f32 / 3.0) % 1.0;
                        let wave = 0.5 - 0.5 * (phase * std::f32::consts::TAU).cos();
                        div()
                            .size(px(dot))
                            .rounded_full()
                            .bg(rgba(0xbbbbbb44 + (0xbb * wave as u32)))
                            .into_any_element()
                    })
                    .collect();
                div()
                    .flex()
                    .items_center()
                    .gap(px(gap))
                    .h(px(size))
                    .children(dots)
            },
        )
        .into_any_element()
}
