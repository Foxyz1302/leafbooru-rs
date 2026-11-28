//! Pre-shaped tile overlay, ported from the application's grid painter.

use gpui::*;

use super::TileItem;

const TILE_OVERLAY_FONT_SIZE: f32 = 10.0;
const TILE_OVERLAY_LINE_HEIGHT: f32 = 14.0;

#[derive(Clone)]
struct TileBadgePaint { line: ShapedLine, background: Rgba, border: Rgba, max_width: f32 }

#[derive(Clone)]
pub(super) struct TileOverlayData { info: Option<ShapedLine>, duration: Option<ShapedLine>, badges: Vec<TileBadgePaint> }

/// `M:SS`, or `H:MM:SS` for videos an hour or longer.
fn compact_duration(ms: u64) -> String {
    let total = ms / 1000;
    let (hours, minutes, seconds) = (total / 3600, (total % 3600) / 60, total % 60);
    if hours > 0 { format!("{hours}:{minutes:02}:{seconds:02}") } else { format!("{minutes}:{seconds:02}") }
}

/// Commercial video tier from the short side.
fn human_readable_resolution(width: u32, height: u32) -> String {
    match width.min(height) {
        4320.. => "8K".to_owned(),
        2160.. => "4K".to_owned(),
        1440.. => "2K".to_owned(),
        short => format!("{short}p"),
    }
}

/// Shapes one chip label once, so scroll frames only paint the cached line.
fn shape_tile_line(text: &str, color: Rgba, font: &Font, window: &Window) -> ShapedLine {
    let run = TextRun { len: text.len(), font: font.clone(), color: color.into(), ..Default::default() };
    window.text_system().shape_line(SharedString::from(text), px(TILE_OVERLAY_FONT_SIZE), &[run], None)
}

/// Shapes a badge label, trimming with an ellipsis until its chip (label plus
/// 10px horizontal padding) fits in `max_width`.
fn shape_tile_badge_line(text: &str, color: Rgba, max_width: f32, font: &Font, window: &Window) -> ShapedLine {
    let mut line = shape_tile_line(text, color, font, window);
    if line.width().as_f32() + 10.0 <= max_width { return line; }
    let mut chars: Vec<char> = text.chars().collect();
    while chars.len() > 1 {
        chars.pop();
        let mut candidate: String = chars.iter().collect();
        candidate.push('…');
        line = shape_tile_line(&candidate, color, font, window);
        if line.width().as_f32() + 10.0 <= max_width { return line; }
    }
    line
}

fn tile_badge(text: &str, color: Rgba, background: Rgba, border: Rgba, max_width: f32, font: &Font, window: &Window) -> TileBadgePaint {
    TileBadgePaint { line: shape_tile_badge_line(text, color, max_width, font, window), background, border, max_width }
}

/// Everything a tile overlay needs, shaped once per tile instead of on every
/// scroll frame.
pub(super) fn tile_overlay_data(item: &TileItem, window: &Window) -> TileOverlayData {
    let font = window.text_style().font();
    let text_color = rgba(0xffffffb3);
    let mut info_parts: Vec<String> = Vec::new();
    if let Some((width, height)) = item.pixel_size {
        if width > 0 && height > 0 { info_parts.push(human_readable_resolution(width, height)); }
    }
    if let Some(extension) = item.extension.as_ref() {
        if !extension.is_empty() { info_parts.push(extension.to_string()); }
    }
    let info = (!info_parts.is_empty())
        .then(|| shape_tile_line(&info_parts.join(" · "), text_color, &font, window));
    let duration = item.duration_ms.map(|duration| {
        let marker = if item.video { "▶ " } else if item.animated { "GIF " } else { "" };
        shape_tile_line(&format!("{marker}{}", compact_duration(duration)), text_color, &font, window)
    });
    let mut badges = Vec::with_capacity(2);
    if let Some(score) = item.score {
        badges.push(tile_badge(&format!("★ {score}"), rgba(0x34d399), rgba(0x06130e84), rgba(0x34d39959), 90.0, &font, window));
    }
    if let Some(rating) = item.rating.as_ref() {
        badges.push(tile_badge(rating.as_ref(), rgba(0xa855f7), rgba(0x140a1e84), rgba(0xa855f759), 80.0, &font, window));
    }
    TileOverlayData { info, duration, badges }
}

/// Paints the cached chips into `bounds`. Quads go down first, then the
/// pre-shaped lines, so a scroll frame does no text layout.
pub(super) fn paint_tile_overlay(data: &TileOverlayData, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
    const EDGE: f32 = 4.0;
    const GAP: f32 = 4.0;
    const CHIP_PAD_X: f32 = 4.0;
    const CHIP_PAD_Y: f32 = 3.0;
    const BADGE_PAD_X: f32 = 5.0;
    const BADGE_PAD_Y: f32 = 2.0;
    let (tile_left, tile_top) = (bounds.origin.x.as_f32(), bounds.origin.y.as_f32());
    let (tile_w, tile_h) = (bounds.size.width.as_f32(), bounds.size.height.as_f32());
    if tile_w <= 0.0 || tile_h <= 0.0 { return; }
    let chip_h = TILE_OVERLAY_LINE_HEIGHT + CHIP_PAD_Y * 2.0;
    let top = tile_top + EDGE;
    let max_chip_w = (tile_w - EDGE * 2.0).max(0.0);
    let chip = |left: f32, width: f32| Bounds::new(point(px(left), px(top)), size(px(width), px(chip_h)));
    let info_bounds = data.info.as_ref().map(|info| {
        let width = (info.width().as_f32() + CHIP_PAD_X * 2.0).min(max_chip_w);
        let bounds = chip(tile_left + EDGE, width);
        window.paint_quad(fill(bounds, rgba(0x00000073)).corner_radii(px(4.0)));
        bounds
    });
    let duration_bounds = data.duration.as_ref().map(|duration| {
        let width = (duration.width().as_f32() + CHIP_PAD_X * 2.0).min(max_chip_w);
        let bounds = chip(tile_left + tile_w - EDGE - width, width);
        window.paint_quad(fill(bounds, rgba(0x00000073)).corner_radii(px(4.0)));
        bounds
    });
    let badge_h = TILE_OVERLAY_LINE_HEIGHT + BADGE_PAD_Y * 2.0;
    let badge_top = tile_top + tile_h - EDGE - badge_h;
    let right_limit = tile_left + tile_w - EDGE;
    let mut badge_x = tile_left + EDGE;
    let mut badge_text = Vec::with_capacity(data.badges.len());
    for badge in &data.badges {
        let width = (badge.line.width().as_f32() + BADGE_PAD_X * 2.0).min(badge.max_width);
        if badge_x + width > right_limit { break; }
        let bounds = Bounds::new(point(px(badge_x), px(badge_top)), size(px(width), px(badge_h)));
        window.paint_quad(fill(bounds, badge.background).corner_radii(px(6.0))
            .border_widths(px(1.0)).border_color(badge.border));
        badge_text.push((&badge.line, point(px(badge_x + BADGE_PAD_X), px(badge_top + BADGE_PAD_Y)), bounds));
        badge_x += width + GAP;
    }
    if let (Some(info), Some(bounds)) = (&data.info, info_bounds) {
        paint_tile_line(info, point(px(tile_left + EDGE + CHIP_PAD_X), px(top + CHIP_PAD_Y)), bounds, window, cx);
    }
    if let (Some(duration), Some(bounds)) = (&data.duration, duration_bounds) {
        paint_tile_line(duration, point(px(bounds.origin.x.as_f32() + CHIP_PAD_X), px(top + CHIP_PAD_Y)), bounds, window, cx);
    }
    for (line, origin, clip) in badge_text { paint_tile_line(line, origin, clip, window, cx); }
}

/// Paints one cached line, clipped to its chip, with no lookup or shaping.
fn paint_tile_line(line: &ShapedLine, origin: Point<Pixels>, clip: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
    let mask = ContentMask { bounds: clip };
    let _ = window.with_content_mask(Some(mask), |window| {
        line.paint(origin, px(TILE_OVERLAY_LINE_HEIGHT), TextAlign::Left, None, window, cx)
    });
}
