//! Justified-rows layout and the grid's layout-mode switches.
//!
//! Images are packed left-to-right into rows that span the container, and
//! every tile in a row shares one height (like Google Photos). Tiles keep
//! their aspect ratio as width, so a row of mixed aspect ratios fills the
//! width exactly before it is closed. `Waterfall` remains the default.

use gpui::Context;

use super::{Layout, TileLayout, WaterfallGrid};

/// Default row height the packer aims at.
pub(super) const DEFAULT_JUSTIFIED_TARGET: f32 = 220.0;
/// Default cap for a stretched row.
pub(super) const DEFAULT_JUSTIFIED_MAX: f32 = 320.0;
/// Rows never get shorter than this, even if the clamp says so.
const MIN_ROW_HEIGHT: f32 = 100.0;

/// Which packing algorithm a [`WaterfallGrid`] uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GridLayoutMode {
    /// Fixed-width columns, tiles fill the shortest column (the original).
    Waterfall,
    /// Full-width rows of equal height, each tile cropped to its cell.
    Justified,
}

fn sanitized_aspect(aspect: f32) -> f32 {
    if aspect.is_finite() && aspect > 0.0 { aspect } else { 1.0 }
}

fn sanitized_value(value: f32, fallback: f32) -> f32 {
    if value.is_finite() && value > 0.0 { value } else { fallback }
}

/// Row height that makes `sum_aspect` fill `available` width, clamped into
/// `[MIN_ROW_HEIGHT, max_row_height]`. The max is raised to the minimum when
/// a caller supplies a smaller cap, so `f32::clamp` never sees min > max.
fn row_height_for(sum_aspect: f32, available: f32, max_row_height: f32) -> f32 {
    let natural = if sum_aspect > 0.0 { available / sum_aspect } else { max_row_height };
    natural.clamp(MIN_ROW_HEIGHT, max_row_height.max(MIN_ROW_HEIGHT))
}

/// Place one row left-to-right at `y`; returns the next row's top.
fn place_row(aspects: &[f32], start: usize, end: usize, row_height: f32, spacing: f32, y: f32, tiles: &mut Vec<TileLayout>) -> f32 {
    let mut x = 0.0;
    for (index, &aspect) in aspects.iter().enumerate().take(end).skip(start) {
        let width = aspect * row_height;
        tiles.push(TileLayout { index, x, y, width, height: row_height });
        x += width + spacing;
    }
    y + row_height + spacing
}

/// Pack `aspects` into full-width justified rows.
///
/// A row closes as soon as its tiles, rendered at `target_row_height`, would
/// cover the usable width (`container_width - spacing * (count - 1)`). Its
/// height is then `available / sum_aspect`, clamped to `[100, max_row_height]`,
/// and every tile gets `aspect * row_height` of width.
///
/// The last row is incomplete by definition. It stays at `target_row_height`
/// and left-aligned. Pre-stretching a nearly-full trailing row would make it
/// jump every time a page appends items (it stops being the last row), which
/// reads as reordering while scrolling; closed rows are prefix-stable.
pub(crate) fn justified_layout(
    aspects: &[f32], container_width: f32, spacing: f32,
    target_row_height: f32, max_row_height: f32,
) -> Layout {
    let width = container_width.max(0.0);
    let target = sanitized_value(target_row_height, DEFAULT_JUSTIFIED_TARGET);
    let max_height = sanitized_value(max_row_height, DEFAULT_JUSTIFIED_MAX);
    let aspects: Vec<f32> = aspects.iter().copied().map(sanitized_aspect).collect();
    let mut tiles = Vec::with_capacity(aspects.len());
    let mut y = 0.0f32;
    let mut row_start = 0usize;
    let mut sum_aspect = 0.0f32;

    for (index, &aspect) in aspects.iter().enumerate() {
        sum_aspect += aspect;
        let count = index + 1 - row_start;
        let available = (width - spacing * (count - 1) as f32).max(0.0);
        if sum_aspect * target >= available {
            let height = row_height_for(sum_aspect, available, max_height);
            y = place_row(&aspects, row_start, index + 1, height, spacing, y, &mut tiles);
            row_start = index + 1;
            sum_aspect = 0.0;
        }
    }

    if row_start < aspects.len() {
        // The trailing row is incomplete. Keep it at the target height and
        // left-aligned: pre-stretching it would change its geometry on every
        // appended page (the row is no longer trailing once more items
        // arrive), which reads as the grid reflowing while the user scrolls.
        // Closed rows are prefix-stable, so only the final row ever moves.
        let height = target.min(max_height.max(MIN_ROW_HEIGHT));
        y = place_row(&aspects, row_start, aspects.len(), height, spacing, y, &mut tiles);
    }

    // `y` includes the spacing after the last row; content height must not.
    let content_height = if tiles.is_empty() { 0.0 } else { (y - spacing).max(0.0) };
    Layout { tiles, content_height }
}

impl WaterfallGrid {
    /// Switch between the waterfall and justified-row packers.
    pub fn set_layout_mode(&mut self, mode: GridLayoutMode, cx: &mut Context<Self>) {
        if self.layout_mode == mode { return; }
        self.layout_mode = mode;
        self.layout_dirty = true;
        self.band_dirty = true;
        cx.notify();
    }

    pub fn layout_mode(&self) -> GridLayoutMode { self.layout_mode }

    /// Preferred tile size for the waterfall packer (desktop setting).
    pub fn set_max_tile_extent(&mut self, max_tile_extent: f32) {
        if !max_tile_extent.is_finite() || max_tile_extent <= 0.0 {
            return;
        }
        if (max_tile_extent - self.max_tile_extent).abs() < f32::EPSILON {
            return;
        }
        self.max_tile_extent = max_tile_extent;
        self.layout_dirty = true;
        self.band_dirty = true;
    }

    /// Set the justified packer's preferred and maximum row heights. Out of
    /// range values are ignored. Callers repaint through their own notify.
    pub fn set_justified_targets(&mut self, target_row_height: f32, max_row_height: f32) {
        let target = sanitized_value(target_row_height, DEFAULT_JUSTIFIED_TARGET);
        let max = sanitized_value(max_row_height, DEFAULT_JUSTIFIED_MAX);
        if (target - self.justified_target).abs() < f32::EPSILON
            && (max - self.justified_max).abs() < f32::EPSILON { return; }
        self.justified_target = target;
        self.justified_max = max;
        self.layout_dirty = true;
        self.band_dirty = true;
    }
}

#[cfg(test)]
mod tests {
    use super::super::waterfall_layout;
    use super::{justified_layout, sanitized_aspect, Layout, TileLayout, MIN_ROW_HEIGHT};

    fn rows(layout: &Layout) -> Vec<Vec<&TileLayout>> {
        let mut rows: Vec<Vec<&TileLayout>> = Vec::new();
        for tile in &layout.tiles {
            match rows.last_mut() {
                Some(row) if (row[0].y - tile.y).abs() < 0.01 => row.push(tile),
                _ => rows.push(vec![tile]),
            }
        }
        rows
    }

    fn extent(row: &[&TileLayout], spacing: f32) -> f32 {
        row.iter().map(|tile| tile.width).sum::<f32>() + spacing * (row.len() as f32 - 1.0)
    }

    #[test]
    fn full_rows_fill_the_container() {
        let layout = justified_layout(&[1.0; 10], 1000.0, 4.0, 220.0, 320.0);
        let rows = rows(&layout);
        assert_eq!(rows.len(), 2);
        for row in &rows {
            assert!((extent(row, 4.0) - 1000.0).abs() <= 0.5);
            let height = row[0].height;
            for tile in row { assert!((tile.height - height).abs() < 0.01); }
        }
    }

    #[test]
    fn row_heights_stay_within_bounds() {
        let aspects = [0.5, 2.0, 1.0, 3.0, 0.75, 1.5, 2.5, 1.0, 1.2, 0.8, 4.0];
        let layout = justified_layout(&aspects, 1000.0, 4.0, 220.0, 320.0);
        for tile in &layout.tiles {
            assert!(tile.height >= MIN_ROW_HEIGHT - 0.01, "height {} below min", tile.height);
            assert!(tile.height <= 320.0 + 0.01, "height {} above max", tile.height);
        }
        // Widths follow the row height and the aspect ratio.
        for tile in &layout.tiles {
            let aspect = sanitized_aspect(aspects[tile.index]);
            assert!((tile.width - aspect * tile.height).abs() < 0.01);
        }
    }

    #[test]
    fn trailing_row_stays_at_target_height() {
        // Five unit tiles fill row one; the trailing 3:1 tile keeps the target
        // height (no pre-stretch), so appending cannot move it.
        let layout = justified_layout(&[1.0, 1.0, 1.0, 1.0, 1.0, 3.0], 1000.0, 4.0, 220.0, 320.0);
        let rows = rows(&layout);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].len(), 1);
        assert!((rows[1][0].height - 220.0).abs() < 0.01);
        assert!((rows[1][0].width - 660.0).abs() < 0.01);
        assert_eq!(rows[1][0].x, 0.0);
    }

    #[test]
    fn short_last_row_keeps_target_height_and_left_aligns() {
        // The trailing 2:1 tile covers only 440 px at target (< 60%).
        let layout = justified_layout(&[1.0, 1.0, 1.0, 1.0, 1.0, 2.0], 1000.0, 4.0, 220.0, 320.0);
        let rows = rows(&layout);
        assert_eq!(rows.len(), 2);
        assert!((rows[1][0].height - 220.0).abs() < 0.01);
        assert!((rows[1][0].width - 440.0).abs() < 0.01);
        assert_eq!(rows[1][0].x, 0.0);
        assert!((rows[1][0].y - (196.8 + 4.0)).abs() < 0.01);
    }

    #[test]
    fn invalid_aspects_are_treated_as_one() {
        let layout = justified_layout(&[0.0, -1.0, f32::NAN, f32::INFINITY], 600.0, 4.0, 220.0, 320.0);
        assert_eq!(layout.tiles.len(), 4);
        for tile in &layout.tiles {
            assert!(tile.width.is_finite() && tile.width > 0.0);
            assert!(tile.height.is_finite() && tile.height > 0.0);
            assert!(tile.x.is_finite() && tile.y.is_finite());
        }
        // First three fit one row at the same height; the fourth trails.
        assert!((layout.tiles[0].height - layout.tiles[2].height).abs() < 0.01);
        assert!(layout.tiles[3].y > layout.tiles[2].y);
    }

    #[test]
    fn content_height_excludes_trailing_spacing() {
        let layout = justified_layout(&[1.0; 10], 1000.0, 4.0, 220.0, 320.0);
        let last = layout.tiles.last().unwrap();
        assert!((layout.content_height - (last.y + last.height)).abs() < 0.01);
    }

    #[test]
    fn waterfall_columns_and_width_follow_extent() {
        let layout = waterfall_layout(&[1.0; 4], 1000.0, 280.0, 4.0);
        let tile_width = (1000.0 - 12.0) / 4.0;
        assert_eq!(layout.tiles[0].x, 0.0);
        assert_eq!(layout.tiles[0].y, 0.0);
        assert!((layout.tiles[0].width - tile_width).abs() < 0.01);
        assert!((layout.tiles[0].height - tile_width).abs() < 0.01);
        assert!((layout.tiles[3].x - (1000.0 - tile_width)).abs() < 0.01);
    }

    #[test]
    fn waterfall_invalid_aspects_fall_back_to_one() {
        let layout = waterfall_layout(&[0.0, -1.0, f32::NAN], 600.0, 280.0, 4.0);
        for tile in &layout.tiles { assert!((tile.height - tile.width).abs() < 0.01); }
    }

    #[test]
    fn waterfall_shortest_column_wins_and_ties_use_lowest_index() {
        let layout = waterfall_layout(&[0.5, 2.0, 2.0], 500.0, 280.0, 4.0);
        // The third tile picks the shorter column (the one holding tile 1).
        assert_eq!(layout.tiles[2].x, layout.tiles[1].x);
        assert!(layout.tiles[2].y > layout.tiles[1].y);
        let layout = waterfall_layout(&[1.0, 1.0, 1.0], 500.0, 280.0, 4.0);
        assert_eq!(layout.tiles[2].x, layout.tiles[0].x);
    }

    #[test]
    fn waterfall_narrow_extent_uses_one_column() {
        let layout = waterfall_layout(&[1.0, 2.0], 100.0, 280.0, 4.0);
        assert_eq!(layout.tiles[1].x, 0.0);
        assert!((layout.tiles[1].width - layout.tiles[0].width).abs() < 0.01);
        assert!(layout.content_height > layout.tiles[0].height);
    }
}
