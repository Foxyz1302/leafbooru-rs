//! Waterfall placement, replayed from leafbooru's `waterfall_layout.dart`.
//! Kept in core so tests and any frontend share the same geometry.

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WaterfallTile {
    pub index: usize,
    pub column: usize,
    pub y: f32,
    pub height: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WaterfallLayout {
    pub columns: usize,
    pub tile_width: f32,
    pub tiles: Vec<WaterfallTile>,
    pub content_height: f32,
}

/// First row left-to-right, then the shortest column, lowest index on ties.
/// Only `spacing` separates tiles; no other vertical or horizontal gaps.
pub fn waterfall_layout(
    aspect_ratios: &[f32],
    cross_axis_extent: f32,
    max_tile_extent: f32,
    spacing: f32,
) -> WaterfallLayout {
    let extent = cross_axis_extent.max(0.0);
    let columns = ((extent / (max_tile_extent + spacing)).ceil() as usize).max(1);
    let tile_width = (extent - spacing * (columns as f32 - 1.0)).max(0.0) / columns as f32;
    let mut trailing = vec![0.0f32; columns];
    let mut tiles = Vec::with_capacity(aspect_ratios.len());

    for (index, &aspect) in aspect_ratios.iter().enumerate() {
        let aspect = if aspect.is_finite() && aspect > 0.0 {
            aspect
        } else {
            1.0
        };
        let (column, y) = if index < columns {
            (index, 0.0)
        } else {
            let mut best = 0;
            for c in 1..columns {
                if trailing[c] < trailing[best] - 0.001 {
                    best = c;
                }
            }
            (best, trailing[best] + spacing)
        };
        let height = tile_width / aspect;
        trailing[column] = y + height;
        tiles.push(WaterfallTile {
            index,
            column,
            y,
            height,
        });
    }

    WaterfallLayout {
        columns,
        tile_width,
        tiles,
        content_height: trailing.iter().copied().fold(0.0f32, f32::max),
    }
}

/// Fit `aspect` (width / height) inside the available box without stretching.
/// Returns `(width, height)` of the fitted media box.
pub fn contain_size(available_width: f32, available_height: f32, aspect: f32) -> (f32, f32) {
    let w = available_width.max(0.0);
    let h = available_height.max(0.0);
    let aspect = if aspect.is_finite() && aspect > 0.0 {
        aspect
    } else {
        1.0
    };
    if w <= 0.0 || h <= 0.0 {
        return (0.0, 0.0);
    }
    if w / h > aspect {
        (h * aspect, h)
    } else {
        (w, w / aspect)
    }
}
