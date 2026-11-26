use crate::models::{MediaData, MediaVariant, Page, PostId, Result, SearchQuery};

/// A source of search results and media bytes. The rest of the app is
/// UI-agnostic: implementations may be local fixtures, an HTTP API, or a
/// database; no egui/eframe types are involved.
pub trait BooruSource: Send + Sync {
    /// Stable identifier, used as part of disk-cache keys.
    fn id(&self) -> &str;

    fn search(&self, query: &SearchQuery) -> Result<Page>;

    fn media(&self, id: PostId, variant: MediaVariant) -> Result<MediaData>;
}
