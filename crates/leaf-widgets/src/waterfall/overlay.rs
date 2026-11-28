//! Pre-shaped tile overlay chips.
//!
//! Ported from `leafbooru/lib/search_view.dart` (the `_InfoChip` /
//! `_TagBadge` tile stack): a top-left row of info chips, an optional
//! top-right duration chip, and bottom-left tag badges. Every line is shaped
//! once per tile into [`TileOverlayData`]; scroll frames only paint cached
//! quads and shaped lines.
//!
//! gpui has no per-element backdrop blur, so Flutter's optional
//! `BackdropFilter` path is intentionally absent. The solid
//! `Color.alphaBlend(...)` fills below are the non-blurred composition, which
//! is what Flutter itself paints when `useFrostedTags` is off.

use std::sync::Arc;

use gpui::*;

use super::{TileItem, TileTagKind};

/// Longest side of the pre-blurred tile thumbnail. 48 px keeps the upscale to
/// ~6x (a 32 px source made the chip fill visibly faceted), still near Flutter's
/// sigma 8 after the blur below, at ~9 KB per tile.
const BLUR_MAX_SIDE: u32 = 48;

const TILE_OVERLAY_FONT_SIZE: f32 = 10.0;
const TILE_OVERLAY_LINE_HEIGHT: f32 = 14.0;

/// Flutter `_InfoChip` / `_TagBadge` padding: `EdgeInsets.symmetric(h: 5, v: 2)`.
const CHIP_PAD_X: f32 = 5.0;
const CHIP_PAD_Y: f32 = 2.0;
/// `BorderRadius.circular(6)` and `.paddingAll(4)` around both groups.
const CHIP_RADIUS: f32 = 6.0;
const EDGE: f32 = 4.0;
/// The top row is `.row(spacing: 2)`; the badge `Wrap` uses `spacing: 4`.
const INFO_GAP: f32 = 2.0;
const BADGE_GAP: f32 = 4.0;
const BADGE_RUN_GAP: f32 = 4.0;

/// `Color.alphaBlend(Colors.white.withValues(alpha: 0.06), black 0.45)`.
const INFO_FILL: u32 = 0x1e1e1e7b;
/// `Colors.black.withValues(alpha: 0.45)`, the base of every tag badge.
const BADGE_BASE_FILL: u32 = 0x00000073;
/// `Colors.white70` — slightly brighter because the frosted surface is busier
/// than the original solid fill.
const INFO_TEXT_COLOR: u32 = 0xffffffee;
/// Tag colours (`getTagColor` in the Flutter app).
const ARTIST_COLOR: u32 = 0xffb4ab;
const COPYRIGHT_COLOR: u32 = 0x8e24aa;
const CHARACTER_COLOR: u32 = 0x43a047;
const GENERAL_COLOR: u32 = 0x1e88e5;
const META_COLOR: u32 = 0xffa000;

#[derive(Clone)]
pub(super) struct TileBadgePaint {
    line: ShapedLine,
    /// Opaque `0xRRGGBB` tag colour, the source for the text and the
    /// fill/border tints mixed at paint time.
    hex: u32,
    max_width: f32,
}

/// Everything a tile overlay needs, shaped once per tile instead of on every
/// scroll frame.
pub(super) struct TileOverlayData {
    /// Top-left chips: file size, resolution tier, extension (in that order).
    pub(super) info: Vec<ShapedLine>,
    /// Top-right duration chip, with its video/GIF marker baked in.
    pub(super) duration: Option<ShapedLine>,
    /// Bottom-left tag badges, in the order supplied by the app.
    pub(super) badges: Vec<TileBadgePaint>,
    /// Tiny blurred copy of the tile's thumbnail, sampled behind the chips.
    /// `None` when frosted chips are off or the tile has no decoded image.
    pub(super) blurred: Option<Arc<RenderImage>>,
    /// Average luminance (0..1) of the blurred copy; drives the tint alpha.
    pub(super) luminance: f32,
    /// Tile width this overlay was shaped for; a resize reshapes it so chips
    /// ellipsize to the available width instead of being cut mid-glyph.
    pub(super) tile_width: f32,
}

/// `_formatBytes` from Flutter: `B`, then `KB`/`MB` with one decimal, `GB`
/// with two.
fn format_bytes(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = KB * 1024;
    const GB: u64 = MB * 1024;
    if bytes < KB {
        format!("{bytes} B")
    } else if bytes < MB {
        format!("{:.1} KB", bytes as f64 / KB as f64)
    } else if bytes < GB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else {
        format!("{:.2} GB", bytes as f64 / GB as f64)
    }
}

/// `formatHumanReadableResolution`: tier from the short side. Zero dimensions
/// are Flutter's `Unknown`.
fn human_readable_resolution(width: u32, height: u32) -> String {
    if width == 0 || height == 0 {
        return "Unknown".to_owned();
    }
    match width.min(height) {
        4320.. => "8K".to_owned(),
        2160.. => "4K".to_owned(),
        1440.. => "2K".to_owned(),
        short => format!("{short}p"),
    }
}

/// `formatCompactDuration`: `M:SS`, or `H:MM:SS` from one hour up.
fn compact_duration(ms: u64) -> String {
    let total = ms / 1000;
    let (hours, minutes, seconds) = (total / 3600, (total % 3600) / 60, total % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

fn tag_color_hex(kind: TileTagKind) -> u32 {
    match kind {
        TileTagKind::Artist => ARTIST_COLOR,
        TileTagKind::Copyright => COPYRIGHT_COLOR,
        TileTagKind::Character => CHARACTER_COLOR,
        TileTagKind::General => GENERAL_COLOR,
        TileTagKind::Meta => META_COLOR,
    }
}

/// Badge widths from the Flutter `_TagBadge(maxWidth: ...)` calls. Flutter
/// only shows AI (`meta`), copyright and artist on a tile; character and
/// general are capped at the copyright width for safety.
fn tag_max_width(kind: TileTagKind) -> f32 {
    match kind {
        TileTagKind::Meta => 80.0,
        TileTagKind::Copyright | TileTagKind::Character | TileTagKind::General => 100.0,
        TileTagKind::Artist => 130.0,
    }
}

fn with_alpha(hex: u32, alpha: u8) -> Rgba {
    rgba((hex << 8) | alpha as u32)
}

/// Mix a tag colour toward white for text on the frosted surface. The raw tag
/// colours (purple, green, amber) sit too close to the blurred thumbnail's
/// luminance to stay readable; the tag identity is still carried by the tint.
fn lightened_tag_rgba(hex: u32) -> Rgba {
    let mix = |channel: u32| {
        let value = (hex >> channel) & 0xff;
        (value as f32 + (0xff - value) as f32 * 0.55).round() as u32
    };
    rgba((mix(16) << 24) | (mix(8) << 16) | (mix(0) << 8) | 0xff)
}

/// Shapes one chip label once, so scroll frames only paint the cached line.
fn shape_tile_line(
    text: &str,
    color: Rgba,
    weight: FontWeight,
    font: &Font,
    window: &Window,
) -> ShapedLine {
    let mut font = font.clone();
    font.weight = weight;
    let run = TextRun { len: text.len(), font, color: color.into(), ..Default::default() };
    window
        .text_system()
        .shape_line(SharedString::from(text), px(TILE_OVERLAY_FONT_SIZE), &[run], None)
}

/// Shapes a badge label, trimming with an ellipsis until the chip (label plus
/// horizontal padding) fits in `max_width` — Flutter's `TextOverflow.ellipsis`
/// inside a max-width `Container`.
fn shape_tile_line_fitted(
    text: &str,
    color: Rgba,
    weight: FontWeight,
    max_width: f32,
    font: &Font,
    window: &Window,
) -> ShapedLine {
    let mut line = shape_tile_line(text, color, weight, font, window);
    if line.width().as_f32() + CHIP_PAD_X * 2.0 <= max_width {
        return line;
    }
    let mut chars: Vec<char> = text.chars().collect();
    while chars.len() > 1 {
        chars.pop();
        let mut candidate: String = chars.iter().collect();
        candidate.push('…');
        line = shape_tile_line(&candidate, color, weight, font, window);
        if line.width().as_f32() + CHIP_PAD_X * 2.0 <= max_width {
            return line;
        }
    }
    line
}

/// Badge labels use the semibold weight used by Flutter's tile badges.
fn shape_tile_badge_line(
    text: &str,
    color: Rgba,
    max_width: f32,
    font: &Font,
    window: &Window,
) -> ShapedLine {
    shape_tile_line_fitted(
        text,
        color,
        FontWeight::SEMIBOLD,
        max_width,
        font,
        window,
    )
}

/// Reflected index: the blur treats the image as if it continued past its
/// edges. Clamping (the obvious implementation) drags every border pixel
/// towards one colour, which reads as "the blur gives up at the edges" —
/// visible on the frosted chips, the app bar and the detail's ambient fill.
#[inline]
fn reflect(index: i32, length: i32) -> i32 {
    if length <= 1 {
        return 0;
    }
    let period = 2 * (length - 1);
    let mut index = index.rem_euclid(period);
    if index >= length {
        index = period - index;
    }
    index
}

/// In-place separable box blur (RGBA8, reflected edges), used on the tiny
/// thumbnail copy. Two passes at radius 1 are enough at 48 px; bilinear
/// upscaling supplies the rest of the softness.
pub(super) fn box_blur_rgba(bytes: &mut [u8], width: u32, height: u32, radius: i32) {
    if radius <= 0 || width == 0 || height == 0 {
        return;
    }
    let w = width as i32;
    let h = height as i32;
    let mut scratch = vec![0u8; bytes.len()];
    // Horizontal pass: bytes -> scratch.
    for y in 0..h {
        for x in 0..w {
            let (mut r, mut g, mut b, mut a, mut n) = (0u32, 0u32, 0u32, 0u32, 0u32);
            for dx in -radius..=radius {
                let sx = reflect(x + dx, w);
                let i = ((y * w + sx) * 4) as usize;
                r += bytes[i] as u32;
                g += bytes[i + 1] as u32;
                b += bytes[i + 2] as u32;
                a += bytes[i + 3] as u32;
                n += 1;
            }
            let i = ((y * w + x) * 4) as usize;
            scratch[i] = (r / n) as u8;
            scratch[i + 1] = (g / n) as u8;
            scratch[i + 2] = (b / n) as u8;
            scratch[i + 3] = (a / n) as u8;
        }
    }
    // Vertical pass: scratch -> bytes.
    for y in 0..h {
        for x in 0..w {
            let (mut r, mut g, mut b, mut a, mut n) = (0u32, 0u32, 0u32, 0u32, 0u32);
            for dy in -radius..=radius {
                let sy = reflect(y + dy, h);
                let i = ((sy * w + x) * 4) as usize;
                r += scratch[i] as u32;
                g += scratch[i + 1] as u32;
                b += scratch[i + 2] as u32;
                a += scratch[i + 3] as u32;
                n += 1;
            }
            let i = ((y * w + x) * 4) as usize;
            bytes[i] = (r / n) as u8;
            bytes[i + 1] = (g / n) as u8;
            bytes[i + 2] = (b / n) as u8;
            bytes[i + 3] = (a / n) as u8;
        }
    }
}

/// Build the small blurred copy of a decoded tile image. Returns the render
/// image plus its average luminance, or `None` when there is nothing usable.
fn blurred_thumbnail(source: &RenderImage) -> Option<(Arc<RenderImage>, f32)> {
    let size = source.size(0);
    let (source_w, source_h) = (size.width.0, size.height.0);
    if source_w <= 0 || source_h <= 0 {
        return None;
    }
    let (source_w, source_h) = (source_w as u32, source_h as u32);
    let bytes = source.as_bytes(0)?;
    if bytes.len() < (source_w as usize * source_h as usize * 4) {
        return None;
    }

    let scale = (BLUR_MAX_SIDE as f32 / source_w.max(source_h) as f32).min(1.0);
    let width = ((source_w as f32 * scale).round() as u32).max(1);
    let height = ((source_h as f32 * scale).round() as u32).max(1);
    let mut out = vec![0u8; (width * height * 4) as usize];

    // Area-average downsample (box filter over each destination cell).
    for y in 0..height {
        let y0 = y * source_h / height;
        let y1 = (((y + 1) * source_h / height).max(y0 + 1)).min(source_h);
        for x in 0..width {
            let x0 = x * source_w / width;
            let x1 = (((x + 1) * source_w / width).max(x0 + 1)).min(source_w);
            let (mut r, mut g, mut b, mut a, mut n) = (0u64, 0u64, 0u64, 0u64, 0u64);
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let i = ((sy * source_w + sx) * 4) as usize;
                    r += bytes[i] as u64;
                    g += bytes[i + 1] as u64;
                    b += bytes[i + 2] as u64;
                    a += bytes[i + 3] as u64;
                    n += 1;
                }
            }
            let n = n.max(1);
            let i = ((y * width + x) * 4) as usize;
            out[i] = (r / n) as u8;
            out[i + 1] = (g / n) as u8;
            out[i + 2] = (b / n) as u8;
            out[i + 3] = (a / n) as u8;
        }
    }

    for _ in 0..3 {
        box_blur_rgba(&mut out, width, height, 3);
    }

    let mut luminance = 0.0f32;
    for pixel in out.chunks_exact(4) {
        luminance += 0.2126 * (pixel[0] as f32 / 255.0)
            + 0.7152 * (pixel[1] as f32 / 255.0)
            + 0.0722 * (pixel[2] as f32 / 255.0);
    }
    luminance /= (width * height).max(1) as f32;

    let buffer = image::RgbaImage::from_raw(width, height, out)?;
    let frame = image::Frame::new(buffer);
    let render = Arc::new(RenderImage::new(smallvec::SmallVec::from_vec(vec![frame])));
    Some((render, luminance.clamp(0.0, 1.0)))
}

/// Builds the overlay for `item` exactly once; `waterfall.rs` caches the result
/// per item id.
pub(super) fn tile_overlay_data(
    item: &TileItem,
    frosted: bool,
    tile_width: f32,
    window: &Window,
) -> TileOverlayData {
    let font = window.text_style().font();
    let info_color = rgba(INFO_TEXT_COLOR);
    let body = FontWeight::default();
    let content_width = (tile_width - EDGE * 2.0).max(0.0);

    let mut info = Vec::with_capacity(3);
    let mut texts: Vec<String> = Vec::with_capacity(3);
    if let Some(file_size) = item.file_size {
        texts.push(format_bytes(file_size));
    }
    if let Some((width, height)) = item.pixel_size {
        texts.push(human_readable_resolution(width, height));
    }
    if let Some(extension) = item.extension.as_ref() {
        let extension = extension.trim();
        if !extension.is_empty() {
            texts.push(extension.to_uppercase());
        }
    }
    let mut used = 0.0f32;
    for text in texts {
        let remaining = content_width - used;
        if remaining <= CHIP_PAD_X * 2.0 {
            break;
        }
        let line = shape_tile_line_fitted(&text, info_color, body, remaining, &font, window);
        let natural = line.width().as_f32() + CHIP_PAD_X * 2.0;
        if natural <= CHIP_PAD_X * 2.0 {
            break;
        }
        info.push(line);
        used += natural + INFO_GAP;
    }

    let duration = item.duration_ms.map(|duration| {
        let marker = if item.video {
            "▶ "
        } else if item.animated {
            "GIF "
        } else {
            ""
        };
        let text = format!("{marker}{}", compact_duration(duration));
        shape_tile_line_fitted(&text, info_color, body, content_width, &font, window)
    });

    let badges = item
        .tags
        .iter()
        .filter(|badge| !badge.label.is_empty())
        .filter_map(|badge| {
            let hex = tag_color_hex(badge.kind);
            let max_width = tag_max_width(badge.kind).min(content_width);
            if max_width < 24.0 {
                return None;
            }
            let text_color = if frosted {
                lightened_tag_rgba(hex)
            } else {
                with_alpha(hex, 0xff)
            };
            Some(TileBadgePaint {
                line: shape_tile_badge_line(
                    &badge.label,
                    text_color,
                    max_width,
                    &font,
                    window,
                ),
                hex,
                max_width,
            })
        })
        .collect();

    let (blurred, luminance) = if frosted {
        item.source
            .as_ref()
            .and_then(|source| match source {
                ImageSource::Render(image) => blurred_thumbnail(image),
                _ => None,
            })
            .map(|(image, luminance)| (Some(image), luminance))
            .unwrap_or((None, 0.5))
    } else {
        (None, 0.5)
    };

    TileOverlayData {
        info,
        duration,
        badges,
        blurred,
        luminance,
        tile_width,
    }
}

/// A quad collected during layout so all backgrounds go down before any text.
struct PendingQuad {
    bounds: Bounds<Pixels>,
    fill: Rgba,
    border: Option<Rgba>,
}

impl PendingQuad {
    fn new(bounds: Bounds<Pixels>, fill: Rgba, border: Option<Rgba>) -> Self {
        Self { bounds, fill, border }
    }
}

/// Paints the cached chips into `bounds`. Quads go down first (info chip fill,
/// then for each badge the black base, the tag tint and the border), then the
/// pre-shaped lines, so a scroll frame does no text layout.
pub(super) fn paint_tile_overlay(
    data: &TileOverlayData,
    bounds: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let (tile_left, tile_top) = (bounds.origin.x.as_f32(), bounds.origin.y.as_f32());
    let (tile_w, tile_h) = (bounds.size.width.as_f32(), bounds.size.height.as_f32());
    if tile_w <= 0.0 || tile_h <= 0.0 {
        return;
    }

    let content_left = tile_left + EDGE;
    let content_right = tile_left + tile_w - EDGE;
    let content_width = (content_right - content_left).max(0.0);
    let chip_height = TILE_OVERLAY_LINE_HEIGHT + CHIP_PAD_Y * 2.0;
    let frosted = data.blurred.is_some();
    // Brighter thumbnails need a darker glass so white text stays legible, but
    // keep the fill light enough that the blurred image reads through it.
    let glass_alpha = (0x22u32 as f32 + data.luminance * 0x55u32 as f32) as u32;
    let info_fill = if frosted {
        rgba(glass_alpha & 0xff)
    } else {
        rgba(INFO_FILL)
    };
    let badge_fill = if frosted {
        rgba(glass_alpha & 0xff)
    } else {
        rgba(BADGE_BASE_FILL)
    };
    let mut chips: Vec<Bounds<Pixels>> = Vec::with_capacity(4 + data.badges.len());
    let mut quads: Vec<PendingQuad> = Vec::with_capacity(4 + data.badges.len() * 3);
    let mut texts: Vec<(&ShapedLine, Point<Pixels>, Bounds<Pixels>)> = Vec::new();

    // Top-left info row.
    let row_top = tile_top + EDGE;
    let mut x = content_left;
    for line in &data.info {
        let natural = line.width().as_f32() + CHIP_PAD_X * 2.0;
        let width = natural.min(content_right - x);
        if width <= 0.0 {
            break;
        }
        let chip = Bounds::new(point(px(x), px(row_top)), size(px(width), px(chip_height)));
        chips.push(chip);
        quads.push(PendingQuad::new(
            chip,
            info_fill,
            frosted.then_some(rgba(0xffffff24)),
        ));
        texts.push((line, point(px(x + CHIP_PAD_X), px(row_top + CHIP_PAD_Y)), chip));
        x += natural + INFO_GAP;
    }

    // Top-right duration chip (Flutter puts a `Spacer` before it).
    if let Some(line) = data.duration.as_ref() {
        let natural = line.width().as_f32() + CHIP_PAD_X * 2.0;
        let width = natural.min(content_width);
        let left = content_right - width;
        let chip = Bounds::new(point(px(left), px(row_top)), size(px(width), px(chip_height)));
        chips.push(chip);
        quads.push(PendingQuad::new(
            chip,
            info_fill,
            frosted.then_some(rgba(0xffffff24)),
        ));
        texts.push((line, point(px(left + CHIP_PAD_X), px(row_top + CHIP_PAD_Y)), chip));
    }

    // Bottom-left tag badges. Flutter wraps them with `spacing: 4`, the Wrap
    // is bottom-left aligned, so extra runs stack upward.
    if !data.badges.is_empty() {
        let widths: Vec<f32> = data
            .badges
            .iter()
            .map(|badge| {
                (badge.line.width().as_f32() + CHIP_PAD_X * 2.0)
                    .min(badge.max_width)
                    .min(content_width)
            })
            .collect();
        let mut rows: Vec<Vec<usize>> = Vec::new();
        let mut row: Vec<usize> = Vec::new();
        let mut row_width = 0.0;
        for (index, width) in widths.iter().copied().enumerate() {
            if !row.is_empty() && row_width + BADGE_GAP + width > content_width {
                rows.push(std::mem::take(&mut row));
                row_width = 0.0;
            }
            if !row.is_empty() {
                row_width += BADGE_GAP;
            }
            row_width += width;
            row.push(index);
        }
        if !row.is_empty() {
            rows.push(row);
        }

        let bottom = tile_top + tile_h - EDGE - chip_height;
        for (run, indices) in rows.iter().enumerate() {
            let top = bottom - run as f32 * (chip_height + BADGE_RUN_GAP);
            if top < tile_top {
                break; // No room left; the tile clips the rest anyway.
            }
            let mut x = content_left;
            for &index in indices {
                let width = widths[index];
                let badge = &data.badges[index];
                let chip = Bounds::new(point(px(x), px(top)), size(px(width), px(chip_height)));
                chips.push(chip);
                quads.push(PendingQuad::new(chip, badge_fill, None));
                // `alphaBlend(tag 0.12, black 0.45)` as a tint over the base.
                quads.push(PendingQuad::new(
                    chip,
                    with_alpha(badge.hex, if frosted { 0x14 } else { 0x1f }),
                    None,
                ));
                // Frosted badges use a neutral glass edge: a coloured border on
                // top of the specular rim read as two fighting outlines. The
                // tag colour stays in the text and the subtle tint.
                let border = if frosted {
                    Some(rgba(0xffffff26))
                } else {
                    Some(with_alpha(badge.hex, 0x59))
                };
                quads.push(PendingQuad::new(chip, Rgba::default(), border));
                texts.push((&badge.line, point(px(x + CHIP_PAD_X), px(top + CHIP_PAD_Y)), chip));
                x += width + BADGE_GAP;
            }
        }
    }

    // Frosted backgrounds first: the tiny blurred thumbnail is painted with the
    // tile as its `image_bounds`, so each chip receives exactly the part of the
    // blur that lies under it and moves with the tile while scrolling.
    if let Some(blur) = data.blurred.as_ref() {
        for chip in &chips {
            let mask = ContentMask { bounds: *chip };
            let corners = Corners {
                top_left: px(CHIP_RADIUS),
                top_right: px(CHIP_RADIUS),
                bottom_right: px(CHIP_RADIUS),
                bottom_left: px(CHIP_RADIUS),
            };
            let _ = window.with_content_mask(Some(mask), |window| {
                let _ = window.paint_image(*chip, bounds, corners, blur.clone(), 0, false);
            });
        }
    }

    for quad in &quads {
        let mut paint = fill(quad.bounds, quad.fill).corner_radii(px(CHIP_RADIUS));
        if let Some(border) = quad.border {
            paint = paint.border_widths(px(1.0)).border_color(border);
        }
        window.paint_quad(paint);
    }
    for (line, origin, clip) in texts {
        paint_tile_line(line, origin, clip, window, cx);
    }
}

/// Paints one cached line, clipped to its chip, with no lookup or shaping.
fn paint_tile_line(
    line: &ShapedLine,
    origin: Point<Pixels>,
    clip: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let mask = ContentMask { bounds: clip };
    let _ = window.with_content_mask(Some(mask), |window| {
        line.paint(origin, px(TILE_OVERLAY_LINE_HEIGHT), TextAlign::Left, None, window, cx)
    });
}

#[cfg(test)]
mod tests {
    // Explicit imports: `use super::*` would also pull in gpui's `test`
    // attribute macro through the parent's glob, shadowing `#[test]`.
    use super::{
        ARTIST_COLOR, CHARACTER_COLOR, COPYRIGHT_COLOR, GENERAL_COLOR, META_COLOR,
        compact_duration, format_bytes, human_readable_resolution, tag_color_hex, tag_max_width,
        with_alpha,
    };
    use crate::waterfall::TileTagKind;

    #[test]
    fn format_bytes_matches_flutter() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1023), "1023 B");
        assert_eq!(format_bytes(1024), "1.0 KB");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(1024 * 1024 - 1), "1024.0 KB");
        assert_eq!(format_bytes(1024 * 1024), "1.0 MB");
        assert_eq!(format_bytes(3 * 1024 * 1024 / 2), "1.5 MB");
        assert_eq!(format_bytes(1024 * 1024 * 1024), "1.00 GB");
        assert_eq!(format_bytes(5 * 1024 * 1024 * 1024 / 2), "2.50 GB");
    }

    #[test]
    fn resolution_uses_short_side() {
        assert_eq!(human_readable_resolution(1920, 1080), "1080p");
        assert_eq!(human_readable_resolution(1080, 1920), "1080p");
        assert_eq!(human_readable_resolution(2560, 1440), "2K");
        assert_eq!(human_readable_resolution(1440, 2560), "2K");
        assert_eq!(human_readable_resolution(3840, 2160), "4K");
        assert_eq!(human_readable_resolution(2160, 3840), "4K");
        assert_eq!(human_readable_resolution(7680, 4320), "8K");
        assert_eq!(human_readable_resolution(360, 640), "360p");
        assert_eq!(human_readable_resolution(0, 1080), "Unknown");
    }

    #[test]
    fn duration_matches_flutter() {
        assert_eq!(compact_duration(0), "0:00");
        assert_eq!(compact_duration(45_000), "0:45");
        assert_eq!(compact_duration(314_000), "5:14");
        assert_eq!(compact_duration(3_723_000), "1:02:03");
    }

    #[test]
    fn tag_colors_match_flutter() {
        assert_eq!(tag_color_hex(TileTagKind::Artist), ARTIST_COLOR);
        assert_eq!(tag_color_hex(TileTagKind::Copyright), COPYRIGHT_COLOR);
        assert_eq!(tag_color_hex(TileTagKind::Character), CHARACTER_COLOR);
        assert_eq!(tag_color_hex(TileTagKind::General), GENERAL_COLOR);
        assert_eq!(tag_color_hex(TileTagKind::Meta), META_COLOR);
        assert_eq!(u32::from(with_alpha(ARTIST_COLOR, 0xff)), 0xffb4abff);
        assert_eq!(u32::from(with_alpha(ARTIST_COLOR, 0x59)), 0xffb4ab59);
    }

    #[test]
    fn badge_widths_match_flutter() {
        assert_eq!(tag_max_width(TileTagKind::Meta), 80.0);
        assert_eq!(tag_max_width(TileTagKind::Copyright), 100.0);
        assert_eq!(tag_max_width(TileTagKind::Artist), 130.0);
    }
}
