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
    pub width: u32,
    pub height: u32,
    pub tags: Vec<Tag>,
    pub kind: MediaKind,
    pub score: i32,
    pub preview_url: Option<String>,
    pub sample_url: Option<String>,
    pub file_url: Option<String>,
    pub post_url: Option<String>,
}

impl Post {
    pub fn is_video(&self) -> bool {
        self.kind == MediaKind::Video
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchQuery {
    pub tags: String,
    pub page: u32,
    pub limit: u32,
}

impl SearchQuery {
    pub fn new(tags: impl Into<String>) -> Self {
        Self {
            tags: tags.into(),
            page: 0,
            limit: 24,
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
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page {
    pub posts: Vec<Post>,
    pub page: u32,
    pub has_more: bool,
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
