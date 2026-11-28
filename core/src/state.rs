use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use crate::cache::DiskCache;
use crate::models::{
    CoreError, MediaData, MediaLocation, MediaVariant, Page, Post, PostId, Result, SearchQuery,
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
    next_cursor: Option<String>,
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
            limit: 20,
            next_cursor: None,
        }
    }

    pub fn source_id(&self) -> &str {
        self.source.id()
    }

    pub fn source(&self) -> Arc<dyn BooruSource> {
        Arc::clone(&self.source)
    }

    pub fn apply_page(&mut self, query: String, page: Page) {
        self.query = query;
        self.posts = page.posts;
        self.page = page.page;
        self.has_more = page.has_more;
        self.next_cursor = page.next_cursor;
        self.selected = None;
        self.last_error = None;
    }

    /// Append a page fetched by a UI worker. Duplicate IDs are dropped so a
    /// source that ignores paging cannot grow the list with the same posts.
    pub fn apply_more(&mut self, page: Page) {
        let mut known: HashSet<PostId> = self.posts.iter().map(|post| post.id).collect();
        let before = self.posts.len();
        for post in page.posts {
            if known.insert(post.id) {
                self.posts.push(post);
            }
        }
        self.page = page.page;
        self.next_cursor = page.next_cursor;
        self.has_more = page.has_more && self.posts.len() > before;
        self.last_error = None;
    }

    /// Query for the next page, or `None` when the source is exhausted.
    pub fn next_page_query(&self) -> Option<SearchQuery> {
        if !self.has_more {
            return None;
        }
        Some(
            SearchQuery::new(self.query.clone())
                .with_page(self.page + 1)
                .with_limit(self.limit)
                .with_cursor(self.next_cursor.clone()),
        )
    }

    pub fn cache(&self) -> &DiskCache {
        &self.cache
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    /// Set the query without performing a request. Search shells render the
    /// query and page immediately, then fetch the first page on a worker; the
    /// worker's `next_page_query` must already carry this query.
    pub fn set_query(&mut self, query: impl Into<String>) {
        self.query = query.into();
    }

    pub fn page(&self) -> u32 {
        self.page
    }

    pub fn has_more(&self) -> bool {
        self.has_more
    }

    /// Page size the app requests. UI workers that call the source directly
    /// (instead of `search`/`load_more`) must use this for the first page too.
    pub fn page_size(&self) -> u32 {
        self.limit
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

    fn is_video(&self, id: PostId) -> bool {
        self.posts.iter().find(|p| p.id == id).is_some_and(Post::is_video)
    }

    fn key(&self, id: PostId, variant: MediaVariant, extension: &str) -> String {
        format!(
            // v7: Full is the original file again (v6 used the downscaled
            // sample), decoded natively on desktop; Android keeps a screen
            // cap so a 4K original cannot blow up the atlas.
            // v6: full media is decoded to a screen-size tier (like Flutter's
            // ResizeImage for the pager); the native file will be fetched again
            // for zoom.
            // v5: previews are downscaled before caching (see downscale_media).
            // v4: animated posts now fetch the original file, and a cached
            // v3 static sample would shadow it for the same key.
            "v7/{}/{}/{}.{}",
            self.source.id(),
            variant.key_segment(),
            id,
            extension
        )
    }

    fn extensions_or(variant: MediaVariant, is_video: bool) -> &'static [&'static str] {
        if variant == MediaVariant::Full && is_video {
            &["mp4", "webm", "bin"]
        } else {
            &["png", "jpg", "jpeg", "webp", "gif", "avif", "bin"]
        }
    }

    fn normalized_extension(extension: &str) -> &'static str {
        match extension.to_ascii_lowercase().as_str() {
            "png" => "png",
            "jpg" => "jpg",
            "jpeg" => "jpeg",
            "webp" => "webp",
            "gif" => "gif",
            "avif" => "avif",
            "mp4" => "mp4",
            "webm" => "webm",
            _ => "bin",
        }
    }

    fn cached_with(
        &self,
        id: PostId,
        variant: MediaVariant,
        is_video: bool,
    ) -> Option<(MediaData, PathBuf)> {
        for extension in Self::extensions_or(variant, is_video) {
            let key = self.key(id, variant, extension);
            let path = self.cache.path_for(&key);
            if let Some(bytes) = self.cache.get(&key) {
                return Some((
                    MediaData {
                        bytes,
                        extension: (*extension).to_owned(),
                    },
                    path,
                ));
            }
        }
        None
    }

    fn fetch_with_progress(
        &self,
        id: PostId,
        variant: MediaVariant,
        is_video: bool,
        progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> Result<(MediaData, PathBuf)> {
        if let Some(cached) = self.cached_with(id, variant, is_video) {
            // A cache hit is already complete: report it as a finished
            // download so the UI never flashes an empty progress bar.
            let total = cached.0.bytes.len() as u64;
            progress(total, Some(total));
            return Ok(cached);
        }
        let data = self.source.media_with_progress(id, variant, progress)?;
        let extension = Self::normalized_extension(&data.extension);
        // Decode-size policy: sampling a 2-4k preview down to a ~250 px tile
        // without mipmaps is pure texture bandwidth, especially on mobile
        // GPUs. Re-encode oversized static images once, at cache time.
        // The pager samples at most one image per page at screen size. Like
        // Flutter's ResizeImage in the reference app (the native file is only
        // decoded by the zoom view), cap the display tier instead of uploading
        // and sampling 4K textures every frame. A zoom mode will fetch the
        // native file through a separate request.
        let max_dim = match variant {
            MediaVariant::Thumbnail => 512,
            // Detail media: desktop shows the native file (zoom needs it);
            // Android caps the texture so a 4K original cannot exhaust the
            // atlas on a phone.
            MediaVariant::Full if cfg!(target_os = "android") => 1600,
            MediaVariant::Full => u32::MAX,
        };
        let bytes = downscale_media(data.bytes, extension, max_dim);
        let key = self.key(id, variant, extension);
        let path = self.cache.put(&key, &bytes)?;
        Ok((
            MediaData {
                bytes,
                extension: extension.to_owned(),
            },
            path,
        ))
    }

    fn fetch_with(
        &self,
        id: PostId,
        variant: MediaVariant,
        is_video: bool,
    ) -> Result<(MediaData, PathBuf)> {
        self.fetch_with_progress(id, variant, is_video, &mut |_, _| {})
    }

    fn fetch(&self, id: PostId, variant: MediaVariant) -> Result<(MediaData, PathBuf)> {
        self.fetch_with(id, variant, self.is_video(id))
    }

    /// Fetch and cache a variant when the caller already knows whether the
    /// post is a video. Used by shell-side workers that do not own the post
    /// list (an empty worker `AppState` would otherwise miss video MP4s).
    pub fn media_path(
        &self,
        id: PostId,
        variant: MediaVariant,
        is_video: bool,
    ) -> Result<PathBuf> {
        Ok(self.fetch_with(id, variant, is_video)?.1)
    }

    /// Like [`AppState::media_path`], but reports download progress as
    /// `(downloaded_bytes, total_bytes)`. A disk-cache hit reports the
    /// complete size immediately; otherwise the source streams the body.
    pub fn media_path_with_progress(
        &self,
        id: PostId,
        variant: MediaVariant,
        is_video: bool,
        progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> Result<PathBuf> {
        Ok(self
            .fetch_with_progress(id, variant, is_video, progress)?
            .1)
    }

    pub fn thumbnail_bytes(&self, id: PostId) -> Result<Vec<u8>> {
        Ok(self.fetch(id, MediaVariant::Thumbnail)?.0.bytes)
    }

    pub fn full_bytes(&self, id: PostId) -> Result<Vec<u8>> {
        Ok(self.fetch(id, MediaVariant::Full)?.0.bytes)
    }

    pub fn thumbnail_path(&self, id: PostId) -> Result<PathBuf> {
        Ok(self.fetch(id, MediaVariant::Thumbnail)?.1)
    }

    pub fn full_path(&self, id: PostId) -> Result<PathBuf> {
        Ok(self.fetch(id, MediaVariant::Full)?.1)
    }

    /// Direct stream location for a variant, when the source remembers one.
    /// The player can then stream the URL instead of downloading it whole.
    pub fn media_location(&self, id: PostId, variant: MediaVariant) -> Option<MediaLocation> {
        self.source.media_location(id, variant)
    }

    /// Materialise media on disk and return its path. Used for video:
    /// libmpv needs a filesystem path rather than an in-memory buffer.
    pub fn media_file(&self, id: PostId, variant: MediaVariant) -> Result<PathBuf> {
        Ok(self.fetch(id, variant)?.1)
    }

    pub fn clear(&mut self) {
        self.posts.clear();
        self.selected = None;
        self.has_more = false;
        self.page = 0;
        self.next_cursor = None;
    }

    fn load_page(&mut self, page: u32) -> Result<()> {
        let q = SearchQuery::new(self.query.clone())
            .with_page(page)
            .with_limit(self.limit)
            .with_cursor(if page == 0 {
                None
            } else {
                self.next_cursor.clone()
            });
        let result = self.source.search(&q)?;
        if page == 0 {
            let query = self.query.clone();
            self.apply_page(query, result);
        } else {
            self.apply_more(result);
        }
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


/// Shrink oversized static images before they are cached.
///
/// Only JPEG and PNG are re-encoded; animated formats (GIF/WebP/AVIF) and
/// videos are left byte-for-byte intact. Failures return the original bytes,
/// so this can never lose media.
fn downscale_media(bytes: Vec<u8>, extension: &str, max_dim: u32) -> Vec<u8> {
    let is_png = matches!(extension, "png");
    if !is_png && !matches!(extension, "jpg" | "jpeg") {
        return bytes;
    }
    let Ok(image) = image::load_from_memory(&bytes) else {
        return bytes;
    };
    let (width, height) = (image.width(), image.height());
    if width <= max_dim && height <= max_dim {
        return bytes;
    }
    let scale = max_dim as f32 / width.max(height) as f32;
    let new_width = ((width as f32 * scale).round() as u32).max(1);
    let new_height = ((height as f32 * scale).round() as u32).max(1);
    let resized = image.resize_exact(new_width, new_height, image::imageops::FilterType::Triangle);
    let mut out = std::io::Cursor::new(Vec::new());
    let encoded = if is_png {
        resized.write_to(&mut out, image::ImageFormat::Png).is_ok()
    } else {
        let rgb = resized.to_rgb8();
        rgb.write_to(&mut out, image::ImageFormat::Jpeg).is_ok()
    };
    if encoded { out.into_inner() } else { bytes }
}

#[cfg(test)]
mod downscale_tests {
    use super::downscale_media;

    #[test]
    fn oversized_png_is_shrunk_and_keeps_aspect() {
        let image = image::RgbImage::from_fn(1000, 500, |x, y| {
            image::Rgb([(x % 255) as u8, (y % 255) as u8, 10])
        });
        let mut bytes = Vec::new();
        image
            .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
            .expect("encode");
        let shrunk = downscale_media(bytes, "png", 512);
        let decoded = image::load_from_memory(&shrunk).expect("decode");
        assert_eq!(decoded.width(), 512);
        assert_eq!(decoded.height(), 256);
    }

    #[test]
    fn animated_formats_are_never_reencoded() {
        let bytes = b"GIF89a-not-really".to_vec();
        assert_eq!(downscale_media(bytes.clone(), "gif", 64), bytes);
    }
}
