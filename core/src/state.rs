use std::path::PathBuf;
use std::sync::Arc;

use crate::cache::DiskCache;
use crate::models::{
    CoreError, MediaData, MediaVariant, Page, Post, PostId, Result, SearchQuery,
};
use crate::source::BooruSource;

/// UI-agnostic application state: query, paging, selection and cached
/// media access. All calls are synchronous and local.
pub struct AppState {
    source: Arc<dyn BooruSource>,
    cache: DiskCache,
    query: String,
    page: u32,
    posts: Vec<Post>,
    has_more: bool,
    selected: Option<usize>,
    last_error: Option<String>,
    limit: u32,
}

impl AppState {
    pub fn new(source: Arc<dyn BooruSource>, cache: DiskCache) -> Self {
        Self {
            source,
            cache,
            query: String::new(),
            page: 0,
            posts: Vec::new(),
            has_more: false,
            selected: None,
            last_error: None,
            limit: 24,
        }
    }

    pub fn source_id(&self) -> &str {
        self.source.id()
    }

    pub fn cache(&self) -> &DiskCache {
        &self.cache
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn page(&self) -> u32 {
        self.page
    }

    pub fn has_more(&self) -> bool {
        self.has_more
    }

    pub fn posts(&self) -> &[Post] {
        &self.posts
    }

    pub fn post_count(&self) -> usize {
        self.posts.len()
    }

    pub fn selected_index(&self) -> Option<usize> {
        self.selected
    }

    pub fn selected_post(&self) -> Option<&Post> {
        self.selected.and_then(|i| self.posts.get(i))
    }

    pub fn select(&mut self, index: Option<usize>) {
        self.selected = index.filter(|i| *i < self.posts.len());
    }

    pub fn take_error(&mut self) -> Option<String> {
        self.last_error.take()
    }

    pub fn set_error(&mut self, message: impl Into<String>) {
        self.last_error = Some(message.into());
    }

    fn key(&self, id: PostId, variant: MediaVariant) -> String {
        let is_video = self
            .posts
            .iter()
            .find(|p| p.id == id)
            .is_some_and(Post::is_video);
        let ext = if is_video { "mp4" } else { "png" };
        format!(
            "{}/{}/{}.{}",
            self.source.id(),
            variant.key_segment(),
            id,
            ext
        )
    }

    fn fetch(&self, id: PostId, variant: MediaVariant) -> Result<MediaData> {
        let key = self.key(id, variant);
        if let Some(bytes) = self.cache.get(&key) {
            return Ok(MediaData {
                bytes,
                extension: if variant == MediaVariant::Full {
                    "png".to_owned()
                } else {
                    "png".to_owned()
                },
            });
        }
        let data = self.source.media(id, variant)?;
        self.cache.put(&key, &data.bytes)?;
        Ok(data)
    }

    pub fn thumbnail_bytes(&self, id: PostId) -> Result<Vec<u8>> {
        Ok(self.fetch(id, MediaVariant::Thumbnail)?.bytes)
    }

    pub fn full_bytes(&self, id: PostId) -> Result<Vec<u8>> {
        Ok(self.fetch(id, MediaVariant::Full)?.bytes)
    }

    pub fn thumbnail_path(&self, id: PostId) -> Result<PathBuf> {
        let key = self.key(id, MediaVariant::Thumbnail);
        let path = self.cache.path_for(&key);
        if !path.exists() {
            self.fetch(id, MediaVariant::Thumbnail)?;
        }
        Ok(path)
    }

    pub fn full_path(&self, id: PostId) -> Result<PathBuf> {
        let key = self.key(id, MediaVariant::Full);
        let path = self.cache.path_for(&key);
        if !path.exists() {
            self.fetch(id, MediaVariant::Full)?;
        }
        Ok(path)
    }

    /// Materialise media on disk and return its path. Used for video:
    /// libmpv needs a filesystem path rather than an in-memory buffer.
    pub fn media_file(&self, id: PostId, variant: MediaVariant) -> Result<PathBuf> {
        let key = self.key(id, variant);
        let path = self.cache.path_for(&key);
        if !path.exists() {
            let data = self.source.media(id, variant)?;
            self.cache.put(&key, &data.bytes)?;
        }
        Ok(path)
    }

    pub fn clear(&mut self) {
        self.posts.clear();
        self.selected = None;
        self.has_more = false;
        self.page = 0;
    }

    fn load_page(&mut self, page: u32) -> Result<()> {
        let q = SearchQuery::new(self.query.clone())
            .with_page(page)
            .with_limit(self.limit);
        let Page {
            posts,
            has_more,
            page: actual,
        } = self.source.search(&q)?;
        if page == 0 {
            self.posts.clear();
            self.selected = None;
        }
        self.posts.extend(posts);
        self.page = actual;
        self.has_more = has_more;
        self.last_error = None;
        Ok(())
    }

    pub fn search(&mut self, query: impl Into<String>) -> Result<()> {
        self.query = query.into();
        self.clear();
        self.load_page(0)
    }

    pub fn load_more(&mut self) -> Result<()> {
        if !self.has_more {
            return Ok(());
        }
        self.load_page(self.page + 1)
    }

    pub fn video_path(&self, id: PostId) -> Result<PathBuf> {
        let post = self
            .posts
            .iter()
            .find(|p| p.id == id)
            .ok_or(CoreError::NoSuchPost { id })?;
        if !post.is_video() {
            return Err(CoreError::Source(format!("post {id} is not a video")));
        }
        self.media_file(id, MediaVariant::Full)
    }
}
