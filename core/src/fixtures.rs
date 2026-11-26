use std::path::{Path, PathBuf};

use image::codecs::png::PngEncoder;
use image::{ColorType, ImageBuffer, ImageEncoder, Rgba};

use crate::models::{
    CoreError, MediaData, MediaKind, MediaVariant, Page, Post, PostId, Result, SearchQuery, Tag,
    TagKind,
};
use crate::source::BooruSource;

const VOCAB: &[&str] = &[
    "synthetic", "fixture", "gradient", "grid", "checker", "stripe", "diagonal", "blue",
    "green", "amber", "violet", "fixture-test", "placeholder", "pattern", "tile",
];

fn next_rand(seed: &mut u64) -> u64 {
    *seed = seed
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    *seed >> 33
}

/// Deterministic local source. Every thumbnail, image and video is
/// synthetic; nothing is ever fetched from a network.
pub struct FixtureSource {
    posts: Vec<Post>,
    video_path: Option<PathBuf>,
}

impl FixtureSource {
    pub fn new(count: u32) -> Self {
        let mut seed = 0x5eed_1234_5678_9abc;
        let posts = (1..=count.max(1))
            .map(|id| {
                let kind = if id % 11 == 0 {
                    MediaKind::Video
                } else {
                    MediaKind::Image
                };
                let mut tags = vec![
                    Tag {
                        name: "synthetic".to_owned(),
                        kind: TagKind::Meta,
                        count: 1000,
                    },
                    Tag {
                        name: "fixture".to_owned(),
                        kind: TagKind::Meta,
                        count: 900,
                    },
                    Tag {
                        name: format!("artist_{:02}", id % 7),
                        kind: TagKind::Artist,
                        count: 200,
                    },
                    Tag {
                        name: format!("series_{:02}", id % 5),
                        kind: TagKind::Copyright,
                        count: 150,
                    },
                    Tag {
                        name: format!("character_{:02}", id % 9),
                        kind: TagKind::Character,
                        count: 120,
                    },
                ];
                for _ in 0..2 {
                    tags.push(Tag {
                        name: VOCAB[(next_rand(&mut seed) as usize) % VOCAB.len()].to_owned(),
                        kind: TagKind::General,
                        count: 500,
                    });
                }
                if kind == MediaKind::Video {
                    tags.push(Tag {
                        name: "video".to_owned(),
                        kind: TagKind::Meta,
                        count: 80,
                    });
                }
                let (width, height) = if kind == MediaKind::Video {
                    (640, 360)
                } else {
                    (640, [360, 480, 640, 800][(id as usize) % 4])
                };
                Post {
                    id: id as PostId,
                    source_id: id.to_string(),
                    width,
                    height,
                    tags,
                    kind,
                    score: (next_rand(&mut seed) % 1000) as i32,
                    preview_url: None,
                    sample_url: None,
                    file_url: None,
                    post_url: None,
                    rating: Some("s".to_owned()),
                    file_size: Some(12_345),
                    duration_ms: (kind == MediaKind::Video).then_some(3_000),
                    created_at: Some("2026-01-01T00:00:00Z".to_owned()),
                    uploader: Some("fixture".to_owned()),
                    source_url: None,
                    extension: Some(if kind == MediaKind::Video {
                        "mp4".to_owned()
                    } else {
                        "png".to_owned()
                    }),
                    parent_id: None,
                    has_children: None,
                }
            })
            .collect();
        Self {
            posts,
            video_path: None,
        }
    }

    /// Path to a locally generated synthetic video clip. Set explicitly
    /// or discovered at `LEAFBOORU_FIXTURES/clip.mp4`.
    pub fn with_video_path(mut self, path: impl AsRef<Path>) -> Self {
        self.video_path = Some(path.as_ref().to_path_buf());
        self
    }

    pub fn discover_video_path(self) -> Self {
        if self.video_path.is_some() {
            return self;
        }
        let from_env = std::env::var_os("LEAFBOORU_FIXTURES").map(PathBuf::from);
        let from_workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .map(|p| p.join("fixtures").join("clip.mp4"));
        self.with_video_path(
            from_env
                .map(|p| p.join("clip.mp4"))
                .or(from_workspace)
                .unwrap_or_default(),
        )
    }

    pub fn len(&self) -> usize {
        self.posts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.posts.is_empty()
    }

    pub fn post(&self, id: PostId) -> Option<&Post> {
        self.posts.iter().find(|p| p.id == id)
    }

    fn render_png(&self, post: &Post, variant: MediaVariant) -> Result<MediaData> {
        let (w, h) = match variant {
            MediaVariant::Thumbnail => {
                let width = 160u32;
                let height = ((width as f32 * post.height as f32 / post.width.max(1) as f32).round()
                    as u32)
                    .max(1);
                (width, height)
            }
            MediaVariant::Full => (post.width.max(1), post.height.max(1)),
        };
        let seed = (post.id.wrapping_mul(2654435761)) as u32;
        let r = (seed & 0xff) as u8;
        let g = ((seed >> 8) & 0xff) as u8;
        let b = ((seed >> 16) & 0xff) as u8;
        let band = (seed % 7) as u32 + 2;
        let img: ImageBuffer<Rgba<u8>, Vec<u8>> = ImageBuffer::from_fn(w, h, |x, y| {
            let diag = (x + y) % band == 0;
            let checker = ((x / 16 + y / 16) % 2) == 0;
            let edge = x < 2 || y < 2 || x + 2 >= w || y + 2 >= h;
            let shade = if edge { 255 } else if diag { 40 } else if checker { 0 } else { 160 };
            Rgba([
                r.saturating_add(shade),
                g.saturating_add(shade),
                b.saturating_add(shade),
                255,
            ])
        });
        let mut bytes = Vec::with_capacity((w * h * 4) as usize / 4);
        PngEncoder::new(&mut bytes).write_image(img.as_raw(), w, h, ColorType::Rgba8.into())?;
        Ok(MediaData {
            bytes,
            extension: "png".to_owned(),
        })
    }
}

impl BooruSource for FixtureSource {
    fn id(&self) -> &str {
        "fixture"
    }

    fn search(&self, query: &SearchQuery) -> Result<Page> {
        let tokens: Vec<String> = query
            .tags
            .split_whitespace()
            .map(str::to_ascii_lowercase)
            .collect();
        let matched: Vec<Post> = self
            .posts
            .iter()
            .filter(|p| {
                tokens.iter().all(|t| {
                    p.tags
                        .iter()
                        .any(|tag| tag.name.eq_ignore_ascii_case(t) || tag.name.contains(t))
                })
            })
            .cloned()
            .collect();
        let start = (query.page as usize).saturating_mul(query.limit as usize);
        let posts: Vec<Post> = matched
            .iter()
            .skip(start)
            .take(query.limit as usize)
            .cloned()
            .collect();
        Ok(Page {
            has_more: start + posts.len() < matched.len(),
            posts,
            page: query.page,
            next_cursor: None,
        })
    }

    fn media(&self, id: PostId, variant: MediaVariant) -> Result<MediaData> {
        let post = self
            .post(id)
            .ok_or(CoreError::NoSuchPost { id })?;
        if post.kind == MediaKind::Video && variant == MediaVariant::Full {
            let path = self.video_path.as_ref().ok_or_else(|| {
                CoreError::Source("no synthetic video path configured".to_owned())
            })?;
            let bytes = std::fs::read(path)?;
            return Ok(MediaData {
                bytes,
                extension: "mp4".to_owned(),
            });
        }
        self.render_png(post, variant)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_posts_carry_synthetic_metadata() {
        let source = FixtureSource::new(11);

        let image = source.post(1).expect("image fixture");
        assert_eq!(image.rating.as_deref(), Some("s"));
        assert_eq!(image.file_size, Some(12_345));
        assert_eq!(image.duration_ms, None);
        assert_eq!(image.created_at.as_deref(), Some("2026-01-01T00:00:00Z"));
        assert_eq!(image.uploader.as_deref(), Some("fixture"));
        assert_eq!(image.source_url, None);
        assert_eq!(image.extension.as_deref(), Some("png"));
        assert_eq!(image.parent_id, None);
        assert_eq!(image.has_children, None);

        // id % 11 == 0 is the video fixture.
        let video = source.post(11).expect("video fixture");
        assert!(video.is_video());
        assert_eq!(video.duration_ms, Some(3_000));
        assert_eq!(video.extension.as_deref(), Some("mp4"));
    }
}
