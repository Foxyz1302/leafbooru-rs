//! UI-agnostic shared core for the minimal leafbooru port.
//! No egui/eframe/wgpu types may appear in this crate.

pub mod cache;
pub mod fixtures;
pub mod layout;
pub mod models;
pub mod net_source;
pub mod source;
pub mod state;

pub use cache::DiskCache;
pub use fixtures::FixtureSource;
pub use layout::{WaterfallLayout, WaterfallTile, contain_size, waterfall_layout};
pub use models::{
    CoreError, MediaData, MediaKind, MediaVariant, Page, Post, PostId, Result, SearchQuery, Tag,
    TagKind,
};
pub use net_source::{BooruKind, HttpBooru, SourceCredentials};
pub use source::BooruSource;
pub use state::AppState;

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{SystemTime, UNIX_EPOCH};


    use super::*;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("leafbooru-{name}-{nanos}"));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn state() -> AppState {
        let root = temp_dir("state");
        AppState::new(
            Arc::new(FixtureSource::new(60)),
            DiskCache::new(root).unwrap(),
        )
    }

    #[test]
    fn fixtures_are_deterministic_and_tagged() {
        let a = FixtureSource::new(30);
        let b = FixtureSource::new(30);
        assert_eq!(a.post(1), b.post(1));
        let post = a.post(1).unwrap();
        assert_eq!(post.id, 1);
        assert!(post.tags.iter().any(|t| t.name == "synthetic"));
        assert_eq!(a.post(0), None);
        assert_eq!(a.post(11).unwrap().kind, MediaKind::Video);
    }

    #[test]
    fn search_filters_and_paginates() {
        let src = FixtureSource::new(60);
        let all = src.search(&SearchQuery::new("").with_limit(10)).unwrap();
        assert_eq!(all.posts.len(), 10);
        assert!(all.has_more);
        let next = src
            .search(&SearchQuery::new("").with_page(1).with_limit(10))
            .unwrap();
        assert_ne!(all.posts[0].id, next.posts[0].id);
        let videos = src.search(&SearchQuery::new("video")).unwrap();
        assert!(videos.posts.iter().all(Post::is_video));
        assert!(videos.posts.len() < 60);
        let none = src
            .search(&SearchQuery::new("no-such-synthetic-tag"))
            .unwrap();
        assert!(none.posts.is_empty());
        assert!(!none.has_more);
    }

    #[test]
    fn generated_png_is_a_real_image() {
        let src = FixtureSource::new(3);
        let png = src
            .media(1, MediaVariant::Thumbnail)
            .unwrap();
        assert_eq!(png.extension, "png");
        assert_eq!(&png.bytes[1..4], b"PNG");
        let image = image::load_from_memory(&png.bytes).unwrap();
        assert_eq!(image.width(), 160);
        let post = src.post(1).unwrap();
        let expected = (160.0 * post.height as f32 / post.width as f32).round() as u32;
        assert_eq!(image.height(), expected);
        assert!((image.width() as f32 / image.height() as f32 - post.width as f32 / post.height as f32).abs() < 0.02);
    }

    #[test]
    fn disk_cache_round_trip_and_safe_keys() {
        let cache = DiskCache::new(temp_dir("cache")).unwrap();
        let key = "fixture/thumb/../weird id?/1.png";
        assert!(cache.get(key).is_none());
        cache.put(key, b"payload").unwrap();
        assert_eq!(cache.get(key).as_deref(), Some(b"payload".as_slice()));
        assert!(cache.path_for(key).file_name().unwrap().to_string_lossy().ends_with(".png"));
        assert!(cache.path_for(key).starts_with(cache.root()));
    }

    #[test]
    fn app_state_search_more_and_selection() {
        let mut s = state();
        s.search("synthetic").unwrap();
        assert_eq!(s.post_count(), 24);
        assert!(s.has_more());
        s.load_more().unwrap();
        assert_eq!(s.post_count(), 48);
        assert_eq!(s.page(), 1);
        s.select(Some(3));
        assert_eq!(s.selected_post().unwrap().id, s.posts()[3].id);
        s.select(Some(usize::MAX));
        assert_eq!(s.selected_index(), None);
        s.search("").unwrap();
        assert_eq!(s.post_count(), 24);
    }

    #[test]
    fn waterfall_packs_mixed_aspects_with_only_spacing() {
        let aspects = [2.0, 1.0, 0.5, 1.777, 3.0, 0.4, 1.2, 0.8, 2.4, 1.6];
        let layout = waterfall_layout(&aspects, 1000.0, 280.0, 4.0);
        assert_eq!(layout.columns, 4);
        let expected_width = (1000.0 - 4.0 * 3.0) / 4.0;
        assert!((layout.tile_width - expected_width).abs() < 0.001);
        for (i, tile) in layout.tiles.iter().enumerate().take(4) {
            assert_eq!(tile.column, i);
            assert_eq!(tile.y, 0.0);
            assert!((tile.height - layout.tile_width / aspects[i]).abs() < 0.001);
        }
        for tile in layout.tiles.iter().skip(4) {
            assert!(tile.y >= 0.0);
            assert!(tile.height.is_finite() && tile.height > 0.0);
        }
        let mut bottoms = vec![0.0f32; layout.columns];
        for tile in &layout.tiles {
            let spacing = if tile.index < layout.columns {
                0.0
            } else {
                4.0
            };
            assert!((tile.y - bottoms[tile.column] - spacing).abs() < 0.001);
            bottoms[tile.column] = tile.y + tile.height;
        }
        assert!((layout.content_height - bottoms.iter().copied().fold(0.0f32, f32::max)).abs() < 0.001);
        let last_right = (layout.columns - 1) as f32 * (layout.tile_width + 4.0) + layout.tile_width;
        assert!((last_right - 1000.0).abs() < 0.001);
    }

    #[test]
    fn waterfall_ties_use_lowest_column_index() {
        let layout = waterfall_layout(&[1.0; 6], 280.0, 140.0, 4.0);
        assert_eq!(layout.columns, 2);
        assert_eq!(layout.tiles[2].column, 0);
        assert_eq!(layout.tiles[3].column, 1);
        assert_eq!(layout.tiles[4].column, 0);
    }

    #[test]
    fn waterfall_handles_extreme_ratios() {
        let layout = waterfall_layout(&[0.02, 100.0, 0.001, 500.0], 600.0, 280.0, 4.0);
        assert_eq!(layout.tiles.len(), 4);
        assert!(layout.content_height.is_finite() && layout.content_height > 0.0);
        for tile in &layout.tiles {
            assert!(tile.height.is_finite() && tile.height > 0.0);
            assert!(tile.y.is_finite() && tile.y >= 0.0);
        }
        let invalid = waterfall_layout(&[-1.0, 0.0, f32::NAN], 600.0, 280.0, 4.0);
        assert!(invalid.tiles.iter().all(|t| t.height.is_finite() && t.height > 0.0));
    }

    #[test]
    fn contain_size_never_stretches() {
        let (w, h) = contain_size(900.0, 400.0, 4.0 / 3.0);
        assert!((w / h - 4.0 / 3.0).abs() < 0.001);
        assert!((h - 400.0).abs() < 0.001);
        let (w, h) = contain_size(900.0, 400.0, 0.5);
        assert!((w / h - 0.5).abs() < 0.001);
        assert!(w <= 900.0 && h <= 400.0);
        assert_eq!(contain_size(0.0, 100.0, 1.0), (0.0, 0.0));
    }

    #[test]
    fn app_state_caches_media() {
        let mut s = state();
        s.search("").unwrap();
        let id = s.posts()[0].id;
        let a = s.thumbnail_bytes(id).unwrap();
        let b = s.thumbnail_bytes(id).unwrap();
        assert_eq!(a, b);
        let path = s.cache().path_for(&format!("fixture/thumb/{id}.png"));
        assert_eq!(std::fs::read(path).unwrap(), a);
        let video_id = s.posts().iter().find(|p| p.is_video()).unwrap().id;
        assert!(s.thumbnail_bytes(video_id).is_ok());
    }
}
