//! Model -> widget item synchronisation.

use std::collections::HashMap;

use gpui::*;
use leaf_widgets::{TileItem, TileState};

use super::GridView;

impl GridView {
    /// Rebuild the widget's item list from the model, carrying over any tile
    /// state (and decoded image) already attached to the same post id.
    pub(super) fn sync_items(&mut self, cx: &mut Context<Self>) {
        let posts = self.model.posts_snapshot();
        let old: HashMap<u64, TileItem> = self
            .grid
            .read(cx)
            .items()
            .iter()
            .map(|item| (item.id, item.clone()))
            .collect();
        let items: Vec<TileItem> = posts
            .into_iter()
            .map(|post| {
                let aspect = if post.height == 0 {
                    1.0
                } else {
                    post.width as f32 / post.height as f32
                };
                let aspect = if aspect.is_finite() && aspect > 0.0 {
                    aspect
                } else {
                    1.0
                };
                let mut item = old
                    .get(&post.id)
                    .cloned()
                    .unwrap_or_else(|| TileItem::loading(post.id, aspect));
                item.aspect = aspect;
                item.video = post.is_video();
                item.animated = post.extension.as_deref().is_some_and(|extension| {
                    matches!(
                        extension.to_ascii_lowercase().as_str(),
                        "gif" | "webp" | "avif"
                    )
                });
                item.duration_ms = post.duration_ms;
                item.extension = post
                    .extension
                    .as_ref()
                    .filter(|extension| !extension.is_empty())
                    .map(|extension| SharedString::from(extension.to_ascii_uppercase()));
                item.score = Some(post.score as i64);
                item.rating = post
                    .rating
                    .as_deref()
                    .filter(|rating| !rating.is_empty())
                    .map(|rating| SharedString::from(rating.to_ascii_uppercase()));
                item.pixel_size = (post.width > 0 && post.height > 0)
                    .then_some((post.width, post.height));
                if !post.has_media_urls() {
                    item.state = TileState::NoPreview;
                    item.source = None;
                }
                item
            })
            .collect();
        self.grid.update(cx, |grid, cx| grid.set_items(items, cx));
    }
}
