use crate::models::{
    MediaData, MediaLocation, MediaVariant, Page, PostId, Result, SearchQuery,
};

/// A source of search results and media bytes. The rest of the app is
/// UI-agnostic: implementations may be local fixtures, an HTTP API, or a
/// database; no egui/eframe types are involved.
pub trait BooruSource: Send + Sync {
    /// Stable identifier, used as part of disk-cache keys.
    fn id(&self) -> &str;

    fn search(&self, query: &SearchQuery) -> Result<Page>;

    fn media(&self, id: PostId, variant: MediaVariant) -> Result<MediaData>;

    /// A URL the player can stream directly, when the source has one. The
    /// default is `None`: callers then materialise the media via [`media`].
    fn media_location(&self, _id: PostId, _variant: MediaVariant) -> Option<MediaLocation> {
        None
    }

    /// Fetch media while reporting download progress as
    /// `(downloaded_bytes, total_bytes)`, where `total_bytes` is `None` when
    /// the source cannot determine the final size. The default implementation
    /// performs the ordinary fetch and reports the finished size once.
    fn media_with_progress(
        &self,
        id: PostId,
        variant: MediaVariant,
        progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> Result<MediaData> {
        let data = self.media(id, variant)?;
        progress(data.bytes.len() as u64, Some(data.bytes.len() as u64));
        Ok(data)
    }
}
