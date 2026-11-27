use std::io;

#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("source error: {0}")]
    Source(String),
    #[error("no such post: {id}")]
    NoSuchPost { id: PostId },
    #[error("io error: {0}")]
    Io(#[from] io::Error),
    #[error("image error: {0}")]
    Image(#[from] image::ImageError),
    #[error("config error: {0}")]
    Config(String),
}

pub type Result<T> = std::result::Result<T, CoreError>;
pub type PostId = u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Image,
    Video,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TagKind {
    Artist,
    Copyright,
    Character,
    General,
    Meta,
}

impl TagKind {
    pub fn group_order() -> [Self; 5] {
        [
            Self::Artist,
            Self::Copyright,
            Self::Character,
            Self::General,
            Self::Meta,
        ]
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tag {
    pub name: String,
    pub kind: TagKind,
    pub count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Post {
    pub id: PostId,
    /// The source's opaque post identifier. Some sources (Sankaku) use
    /// alphanumeric IDs; `id` is a stable internal key and must not be
    /// displayed as the source ID.
    pub source_id: String,
    pub width: u32,
    pub height: u32,
    pub tags: Vec<Tag>,
    pub kind: MediaKind,
    pub score: i32,
    pub preview_url: Option<String>,
    pub sample_url: Option<String>,
    pub file_url: Option<String>,
    pub post_url: Option<String>,
    /// Source rating marker (`"s"`, `"q"`, `"e"`), verbatim from the API.
    pub rating: Option<String>,
    /// File size in bytes.
    pub file_size: Option<u64>,
    /// Video duration in **milliseconds**. Stored as an integer rather than
    /// `f64` seconds so `Post` keeps `Eq` (and every dependent derive/assert);
    /// divide by 1000 for seconds. `None` for images and unknown values.
    pub duration_ms: Option<u64>,
    /// ISO-8601 / RFC3339 UTC timestamp. Sources that return unix seconds
    /// (Sankaku `{"s": ...}`, Gelbooru `change`) are normalized here.
    pub created_at: Option<String>,
    /// Uploader/author account name.
    pub uploader: Option<String>,
    /// Upstream `source` URL (Pixiv, Twitter, ...), never a computed post URL.
    pub source_url: Option<String>,
    /// Lowercased file extension without a leading dot (e.g. `"png"`).
    pub extension: Option<String>,
    /// Sankaku parent post ID; `None` on sources that do not report one.
    pub parent_id: Option<String>,
    /// Sankaku child-post flag; `None` when unknown.
    pub has_children: Option<bool>,
}

impl Post {
    pub fn is_video(&self) -> bool {
        self.kind == MediaKind::Video
    }

    /// Some sources return posts with no preview, sample or file URL (for
    /// example restricted or pending Sankaku posts). Such posts cannot be
    /// fetched and must render a placeholder, not a network error.
    pub fn has_media_urls(&self) -> bool {
        self.preview_url.is_some() || self.sample_url.is_some() || self.file_url.is_some()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchQuery {
    pub tags: String,
    pub page: u32,
    pub limit: u32,
    /// Opaque source cursor for keyset pagination (Sankaku). Ignored by
    /// page-numbered sources (Gelbooru). Sankaku's API ignores `page` and
    /// repeats the first page unless this cursor is sent back.
    pub cursor: Option<String>,
}

impl SearchQuery {
    pub fn new(tags: impl Into<String>) -> Self {
        Self {
            tags: tags.into(),
            page: 0,
            limit: 20,
            cursor: None,
        }
    }

    pub fn with_page(mut self, page: u32) -> Self {
        self.page = page;
        self
    }

    pub fn with_limit(mut self, limit: u32) -> Self {
        self.limit = limit.max(1);
        self
    }

    pub fn with_cursor(mut self, cursor: Option<String>) -> Self {
        self.cursor = cursor.filter(|c| !c.is_empty());
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page {
    pub posts: Vec<Post>,
    pub page: u32,
    pub has_more: bool,
    /// Cursor for the next page, when the source uses keyset pagination.
    pub next_cursor: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MediaVariant {
    Thumbnail,
    Full,
}

impl MediaVariant {
    pub fn key_segment(self) -> &'static str {
        match self {
            Self::Thumbnail => "thumb",
            Self::Full => "full",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaData {
    pub bytes: Vec<u8>,
    pub extension: String,
}

/// A directly playable media URL plus the headers its host requires.
///
/// Video shells hand this to the player so it can stream instead of
/// downloading the whole file first. Headers may contain credentials; never
/// log them or include them in error strings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaLocation {
    pub url: String,
    /// Header name/value pairs the player must send (no secrets logged).
    pub headers: Vec<(String, String)>,
}
