use std::any::Any;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use std::ops::Range;

use gpui::{
    Animation, AnimationExt, App, Bounds, ClipboardItem, ColorExt as _, ContentMask, Context,
    ElementInputHandler, EntityInputHandler, FocusHandle, Focusable as _, Font, ImageSource,
    IntoElement, KeyDownEvent, ObjectFit, PaintQuad, Pixels, Point, Render, ScrollHandle,
    ShapedLine, SpringAnimation, Subscription, SurfaceSource, Task, TextAlign, TextRun,
    UTF16Selection, Window, WindowOptions, canvas, div, ease_out_quint, img, millis, point,
    prelude::*, px, rgb, rgb_to_hsla, rgba, size, spring, surface, utf16_to_utf8_offset,
    utf8_to_utf16_offset,
};
use gpui_ce_elements::editable_text::{
    EditableTextState, StringStorage, TextChanged,
    actions::{DEFAULT_INPUT_CONTEXT, default_bindings},
    text_input,
};
use gpui_ce_wgpu::WgpuContextHandle;
use leafbooru_core::{
    AppState, BooruKind, BooruSource, DiskCache, FixtureSource, HttpBooru, MediaLocation,
    MediaVariant, Page as ResultPage, Post, PostId, SearchQuery, SourceCredentials,
    StoredAccount, StoredSettings, TagKind, config_path, load_settings, save_settings,
    waterfall_layout, SOURCE_FIXTURE, SOURCE_GELBOORU, SOURCE_SANKAKU,
};
#[cfg(not(target_os = "android"))]
use mpv_engine::{Engine, ExportOptions, PlaybackEvent};
#[cfg(not(target_os = "android"))]
use wgpu_external_frame::dma_buf::{DmaBufFormat, DmaBufFrame, DmaBufImporter, DmaBufPlane};

const SPACING: f32 = 4.0;
const MAX_TILE_EXTENT: f32 = 280.0;
const PREFETCH: usize = 5;
const THUMBNAIL_LIMIT: usize = 80;
const THUMB_WORKERS: usize = 4;
const TOAST_LIFETIME: Duration = Duration::from_millis(3000);
const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);

gpui::actions!(leafbooru, [Back]);

/// Safe-area insets in logical pixels. GPUI reports the Android status-bar /
/// keyboard insets on the window; desktop keeps the historical zero padding.
fn window_safe_area(window: &Window) -> (f32, f32, f32, f32) {
    #[cfg(target_os = "android")]
    {
        let insets = window.insets().effective();
        (
            insets.top.as_f32(),
            insets.bottom.as_f32(),
            insets.left.as_f32(),
            insets.right.as_f32(),
        )
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = window;
        (0.0, 0.0, 0.0, 0.0)
    }
}

/// The Android detail chrome is two stacked rows (row 2 may wrap on a narrow
/// portrait window), so a touch in the top ~110 logical px may have started on
/// a button and must not be claimed by the pager. This is measured in the
/// detail box's local coordinates, i.e. *below* the status-bar inset.
#[cfg(target_os = "android")]
const ANDROID_CHROME_GUARD: f32 = 110.0;

/// A claimed touch that moved less than this (logical px) is a tap.
#[cfg(target_os = "android")]
const PAGER_TAP_SLOP: f32 = 8.0;

/// The first movement past this decides horizontal vs vertical.
#[cfg(target_os = "android")]
const PAGER_AXIS_SLOP: f32 = 4.0;

/// A gesture whose vertical travel exceeds this multiple of its horizontal
/// travel is vertical: it keeps the claim but must not move the page.
#[cfg(target_os = "android")]
const PAGER_VERTICAL_RATIO: f32 = 1.9;

/// Ballistic integration step. The page coordinate is written on every step
/// and the view is notified; the host still paces presentation by vsync.
#[cfg(target_os = "android")]
const PAGER_STEP: Duration = Duration::from_millis(8);

/// Slots in the rendered strip: `floor(page) - 1 ..= floor(page) + 2`. That
/// covers the visible pair plus one page of margin on each side, which is also
/// the furthest a single release can target (±0.5 then rounded).
#[cfg(target_os = "android")]
const PAGER_SLOTS: usize = 4;

/// Android detail pager, modelled on Flutter's `PageView`/`PageScrollPhysics`.
///
/// `page` is the only source of truth: a continuous coordinate over the result
/// set (0.0..=n-1). Drags apply incremental pixel deltas to it, the strip is
/// anchored on `floor(page)`, and the release only computes a target integer
/// from the current coordinate and the release velocity.
#[cfg(target_os = "android")]
#[derive(Default)]
struct Pager {
    page: f32,
    state: PagerState,
    /// Logical px per page at the width the coordinate was last rebased to.
    width: f32,
    /// Release-velocity samples for the current gesture.
    velocity: gpui_mobile::momentum::VelocityTracker,
    drag: Option<PagerDrag>,
    ballistic: Option<Ballistic>,
    /// Spring velocity in page units per second while ballistic.
    velocity_pages: f32,
    /// Invalidates a ballistic timer when a new gesture/selection starts.
    epoch: u64,
    /// `self.detail` when the gesture began. If another path changes the post
    /// before the ballistic settles, the ballistic must not commit.
    anchor_post: Option<usize>,
}

#[cfg(target_os = "android")]
#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum PagerState {
    #[default]
    Idle,
    Dragging,
    Ballistic,
}

#[cfg(target_os = "android")]
#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum PagerAxis {
    #[default]
    Undecided,
    Horizontal,
    Vertical,
}

#[cfg(target_os = "android")]
struct PagerDrag {
    last_x: f32,
    last_y: f32,
    start_x: f32,
    start_y: f32,
    horizontal: f32,
    vertical: f32,
    axis: PagerAxis,
    /// A release animation was running when this touch went down. The
    /// animation keeps running until the finger actually moves past the tap
    /// slop; a stray zero-length contact must not cancel the fling.
    was_ballistic: bool,
}

#[cfg(target_os = "android")]
struct Ballistic {
    /// Integer page target.
    target: f32,
    /// Last integration time, so `step` gets real elapsed seconds.
    clock: Instant,
}

/// Flutter's default scroll spring: mass 0.5, stiffness 100, damping ratio 1.1
/// (damping = 2 * 1.1 * sqrt(100 * 0.5)).
#[cfg(target_os = "android")]
fn pager_spring() -> gpui::SpringConfig {
    spring(100.0, 15.556, 0.5)
}

/// A 270° arc over a faint full ring. GPUI rasterizes it as an alpha mask and
/// tints it with the element's `text_color`, so the two stroke opacities keep
/// their contrast after tinting.
/// Three pulsing dots. One animation drives all three phases, so there is no
/// rotation to alias at 75/144 Hz and no per-dot timer. `id` must be unique and
/// stable per call site.
///
/// Each visible spinner schedules display frames, and every animation frame
/// re-renders the whole Root view. Keep spinners few and small; never put one
/// in every tile. Under reduce motion the repeating animation rests at its
/// start progress, which still draws three legible dots.
fn spinner(id: &'static str, size: f32, color: gpui::Rgba) -> gpui::AnyElement {
    let dot = (size * 0.28).clamp(4.0, 8.0);
    let gap = (size * 0.18).max(2.0);
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(gap))
        .h(px(size))
        .with_animation(
            id,
            // 20 fps is plenty for the pulse and keeps a visible spinner from
            // re-rendering the root at display rate (docs/08).
            Animation::new(millis(1000))
                .repeat_synced()
                .with_max_fps(20.0),
            move |_, delta| {
                let dots: Vec<gpui::AnyElement> = (0..3)
                    .map(|index| {
                        let phase = (delta + index as f32 / 3.0) % 1.0;
                        let wave = 0.5 - 0.5 * (phase * std::f32::consts::TAU).cos();
                        // Fold the pulse into the colour alpha. Element
                        // `.opacity()` would give every dot a full-viewport
                        // offscreen layer in gpui-ce; a colour costs nothing.
                        let pulse = color.opacity(0.25 + 0.75 * wave);
                        div()
                            .size(px(dot))
                            .rounded_full()
                            .bg(pulse)
                            .into_any_element()
                    })
                    .collect();
                div()
                    .flex()
                    .items_center()
                    .gap(px(gap))
                    .h(px(size))
                    .children(dots)
            },
        )
        .into_any_element()
}

/// An overflow fade that only softens the requested vertical edges.
fn vertical_overflow_fade(top: f32, bottom: f32) -> gpui::Edges<gpui::AbsoluteLength> {
    gpui::Edges {
        top: px(top).into(),
        right: px(0.0).into(),
        bottom: px(bottom).into(),
        left: px(0.0).into(),
    }
}

/// Indeterminate 2 px progress bar for the grid. Only the inner runner
/// animates, so per-frame layout stays inside the bar. A repeating animation
/// rests at its start progress, which would park the runner off-screen, so
/// reduce motion gets a static visible segment instead.
fn grid_progress_bar(reduce_motion: bool) -> gpui::AnyElement {
    let runner: gpui::AnyElement = if reduce_motion {
        div()
            .id("grid-progress-runner")
            .absolute()
            .top_0()
            .left_0()
            .h_full()
            .w(gpui::relative(0.35))
            .bg(rgb(0x3b82f6))
            .into_any_element()
    } else {
        div()
            .id("grid-progress-runner")
            .absolute()
            .top_0()
            .h_full()
            .bg(rgb(0x3b82f6))
            .with_animation(
                "grid-progress-runner-anim",
                // Display-frame driven; see the spinner note above.
                Animation::new(millis(1100)).repeat_synced(),
                |runner, delta| {
                    // The head grows toward the middle of the bar, then
                    // shrinks again as it reaches the far edge.
                    let width = 0.15 + 0.35 * (1.0 - (2.0 * delta - 1.0).abs());
                    let left = -0.25 + 1.25 * delta;
                    runner.w(gpui::relative(width)).left(gpui::relative(left))
                },
            )
            .into_any_element()
    };
    div()
        .id("grid-progress")
        .relative()
        .w_full()
        .h(px(2.0))
        .flex_none()
        .overflow_hidden()
        .bg(rgb(0x1f2937))
        .child(runner)
        .into_any_element()
}

fn status_has_error(status: &str) -> bool {
    status.contains("failed")
        || status.contains("unavailable")
        || status.contains("rejected")
        || status.contains("error")
        || status.contains("not saved")
}

/// Working resolution for UI-thread software video rendering. Keeps aspect,
/// never upscales, caps at 1080p-ish.
fn software_render_size(width: u32, height: u32) -> (u32, u32) {
    const MAX_WIDTH: f32 = 1920.0;
    const MAX_HEIGHT: f32 = 1080.0;
    let width = width.max(1) as f32;
    let height = height.max(1) as f32;
    let scale = (MAX_WIDTH / width).min(MAX_HEIGHT / height).min(1.0);
    (
        ((width * scale).round() as u32).max(1),
        ((height * scale).round() as u32).max(1),
    )
}

/// Configure mpv for one input and queue its load. Streams send the same user
/// agent and host headers as the HTTP media fetch; paths behave as before.
/// Header values stay comma-free: mpv joins entries with commas. Errors never
/// include the URL or header text.
#[cfg(not(target_os = "android"))]
fn load_video_input(engine: &Engine, input: &VideoInput) -> Result<(), String> {
    match input {
        VideoInput::Path(path) => engine
            .load_when_ready(&path.to_string_lossy())
            .map_err(|err| format!("mpv load failed: {err}")),
        VideoInput::Stream(location) => {
            engine
                .set_property("user-agent", "Leafbooru/0.1")
                .map_err(|err| format!("mpv user-agent failed: {err}"))?;
            let fields = location
                .headers
                .iter()
                .map(|(name, value)| format!("{name}: {value}"))
                .collect::<Vec<_>>()
                .join(",");
            if !fields.is_empty() {
                engine
                    .set_property("http-header-fields", fields)
                    .map_err(|err| format!("mpv headers failed: {err}"))?;
            }
            engine
                .load_when_ready(&location.url)
                .map_err(|err| format!("mpv load failed: {err}"))
        }
    }
}

/// Diagnostic kill switch for the per-tile info/tag overlays. Run with
/// `LEAFBOORU_NO_TILE_OVERLAYS=1` to compare grid scroll cost.
fn tile_overlays_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("LEAFBOORU_NO_TILE_OVERLAYS").is_none())
}

fn avg_ms(previous: f32, sample: f32) -> f32 {
    if previous <= 0.0 {
        sample
    } else {
        previous * 0.8 + sample * 0.2
    }
}

fn friendly_more_error(error: &str) -> String {
    if error.contains("browsing limit")
        || error.contains("HTTP 408")
        || error.contains("HTTP 429")
    {
        // Sankaku advertises browsing-limit-post: 200 to anonymous clients and
        // answers later pages with 408. Retrying immediately just repeats it.
        "Browsing limit reached · sign in or retry later".to_owned()
    } else {
        error.to_owned()
    }
}

fn human_file_size(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    if bytes as f64 >= MB {
        format!("{:.1} MB", bytes as f64 / MB)
    } else {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    }
}

fn format_duration(ms: u64) -> String {
    let total = ms / 1000;
    format!("{:02}:{:02}", total / 60, total % 60)
}

/// Byte count with the unit that fits: B, one-decimal KB/MB, two-decimal GB.
/// Matches the Flutter tile chips and the detail progress line; the detail
/// facts keep using [`human_file_size`].
fn human_file_size_compact(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let value = bytes as f64;
    if value < KB {
        format!("{bytes} B")
    } else if value < MB {
        format!("{:.1} KB", value / KB)
    } else if value < GB {
        format!("{:.1} MB", value / MB)
    } else {
        format!("{:.2} GB", value / GB)
    }
}

/// Commercial video tier from the short side, so landscape and portrait share
/// a label: 8K / 4K / 2K / `{short}p`.
fn human_readable_resolution(width: u32, height: u32) -> String {
    let short = width.min(height);
    if short >= 4320 {
        "8K".to_owned()
    } else if short >= 2160 {
        "4K".to_owned()
    } else if short >= 1440 {
        "2K".to_owned()
    } else {
        format!("{short}p")
    }
}

/// Uppercase extension for the tile chip. Prefers the parsed post extension
/// and otherwise reads the file URL's path with its query/fragment stripped.
fn tile_extension(post: &Post) -> Option<String> {
    if let Some(extension) = post
        .extension
        .as_deref()
        .map(str::trim)
        .filter(|extension| !extension.is_empty())
    {
        return Some(extension.to_ascii_uppercase());
    }
    let url = post.file_url.as_deref()?;
    let path = url.split(['?', '#']).next().unwrap_or("");
    let file_name = path.rsplit('/').next().unwrap_or("");
    let (_, extension) = file_name.rsplit_once('.')?;
    if extension.is_empty() {
        None
    } else {
        Some(extension.to_ascii_uppercase())
    }
}

/// Compact media duration: `H:MM:SS` when the video is an hour or longer,
/// otherwise `M:SS`.
fn compact_duration(ms: u64) -> String {
    let total = ms / 1000;
    let hours = total / 3600;
    let minutes = (total % 3600) / 60;
    let seconds = total % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

const TILE_OVERLAY_FONT_SIZE: f32 = 10.0;
const TILE_OVERLAY_LINE_HEIGHT: f32 = 14.0;

/// A tag badge reduced to a shaped line and its chip colors. The glyph color
/// lives in the line's run, so it is not stored separately.
#[derive(Clone)]
struct TileBadgePaint {
    line: ShapedLine,
    background: gpui::Rgba,
    border: gpui::Rgba,
    max_width: f32,
}

#[derive(Clone)]
struct TileOverlayData {
    info: ShapedLine,
    duration: Option<ShapedLine>,
    badges: Vec<TileBadgePaint>,
}

fn ellipsize(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out = String::with_capacity(max_chars * 4);
    for ch in text.chars().take(max_chars) {
        out.push(ch);
    }
    out.push('…');
    out
}

/// Shapes one chip label once, so scroll frames only paint the cached line.
fn shape_tile_line(text: &str, color: gpui::Rgba, font: &Font, window: &Window) -> ShapedLine {
    let run = TextRun {
        len: text.len(),
        font: font.clone(),
        color: rgb_to_hsla(color),
        ..Default::default()
    };
    window.text_system().shape_line(
        gpui::SharedString::from(text),
        px(TILE_OVERLAY_FONT_SIZE),
        &[run],
    )
}

/// Shapes a badge label and trims it, with an ellipsis, until its chip
/// (`line.width() + 10px` of horizontal padding) fits in `max_width`.
fn shape_tile_badge_line(
    text: &str,
    color: gpui::Rgba,
    max_width: f32,
    font: &Font,
    window: &Window,
) -> ShapedLine {
    let mut line = shape_tile_line(text, color, font, window);
    if line.width().as_f32() + 10.0 <= max_width {
        return line;
    }
    let mut chars: Vec<char> = text.chars().collect();
    while chars.len() > 1 {
        chars.pop();
        let mut candidate: String = chars.iter().collect();
        candidate.push('…');
        line = shape_tile_line(&candidate, color, font, window);
        if line.width().as_f32() + 10.0 <= max_width {
            return line;
        }
    }
    line
}

/// Everything a tile overlay needs, shaped once per post instead of on every
/// scroll/animation frame.
fn tile_overlay_data(post: &Post, window: &Window) -> TileOverlayData {
    let font = window.text_style().font();
    let text_color = rgba(0xffffffb3);
    let extension = tile_extension(post);
    let mut info_parts: Vec<String> = Vec::new();
    if let Some(size) = post.file_size {
        info_parts.push(human_file_size_compact(size));
    }
    if post.width > 0 && post.height > 0 {
        info_parts.push(human_readable_resolution(post.width, post.height));
    }
    if let Some(extension) = extension.as_ref() {
        info_parts.push(extension.clone());
    }
    let info = shape_tile_line(&info_parts.join(" · "), text_color, &font, window);
    let duration = post.duration_ms.map(|duration| {
        let marker = if post.is_video() {
            "▶ "
        } else if extension.as_deref().is_some_and(|extension| {
            extension.eq_ignore_ascii_case("GIF") || extension.eq_ignore_ascii_case("WEBP")
        }) {
            "GIF "
        } else {
            ""
        };
        shape_tile_line(
            &format!("{marker}{}", compact_duration(duration)),
            text_color,
            &font,
            window,
        )
    });

    let mut ai = false;
    let mut copyright: Option<String> = None;
    let mut artist: Option<(String, u32)> = None;
    let mut artist_extra = 0usize;
    for tag in &post.tags {
        if !ai
            && (tag.name.eq_ignore_ascii_case("ai-created")
                || tag.name.eq_ignore_ascii_case("ai_created"))
        {
            ai = true;
        }
        match tag.kind {
            TagKind::Copyright if copyright.is_none() => copyright = Some(tag.name.clone()),
            TagKind::Artist if artist.is_none() => artist = Some((tag.name.clone(), tag.count)),
            TagKind::Artist => artist_extra += 1,
            _ => {}
        }
    }
    let copyright = copyright.map(|name| ellipsize(&name, 16));
    let artist = artist.map(|(name, count)| {
        let suffix = if artist_extra > 0 {
            format!(" +{artist_extra}")
        } else {
            String::new()
        };
        ellipsize(&format!("{name}{suffix} {count}"), 20)
    });

    let mut badges = Vec::with_capacity(3);
    if ai {
        let color = rgba(0xf59e0b);
        badges.push(TileBadgePaint {
            line: shape_tile_badge_line("AI", color, 80.0, &font, window),
            background: rgba(0x1d130184),
            border: rgba(0xf59e0b59),
            max_width: 80.0,
        });
    }
    if let Some(name) = copyright {
        let color = rgba(0xa855f7);
        badges.push(TileBadgePaint {
            line: shape_tile_badge_line(&name, color, 100.0, &font, window),
            background: rgba(0x140a1e84),
            border: rgba(0xa855f759),
            max_width: 100.0,
        });
    }
    if let Some(name) = artist {
        let color = rgba(0xef4444);
        badges.push(TileBadgePaint {
            line: shape_tile_badge_line(&name, color, 130.0, &font, window),
            background: rgba(0x1d080884),
            border: rgba(0xef444459),
            max_width: 130.0,
        });
    }
    TileOverlayData {
        info,
        duration,
        badges,
    }
}

fn debug_tiles_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("LEAFBOORU_DEBUG_TILES").is_some())
}

/// Paints the cached chips into `bounds`, the tile's inner rect in logical
/// pixels. Quads go down first, then the pre-shaped lines, so a scroll frame
/// does no text layout and allocates no element tree for the overlay.
fn paint_tile_overlay(
    data: &TileOverlayData,
    bounds: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    const EDGE: f32 = 4.0;
    const GAP: f32 = 4.0;
    const CHIP_PAD_X: f32 = 4.0;
    const CHIP_PAD_Y: f32 = 3.0;
    const BADGE_PAD_X: f32 = 5.0;
    const BADGE_PAD_Y: f32 = 2.0;

    let tile_left = bounds.origin.x.as_f32();
    let tile_top = bounds.origin.y.as_f32();
    let tile_w = bounds.size.width.as_f32();
    let tile_h = bounds.size.height.as_f32();
    if tile_w <= 0.0 || tile_h <= 0.0 {
        return;
    }

    let chip_h = TILE_OVERLAY_LINE_HEIGHT + CHIP_PAD_Y * 2.0;
    let top = tile_top + EDGE;
    let max_chip_w = (tile_w - EDGE * 2.0).max(0.0);

    let info_w = (data.info.width().as_f32() + CHIP_PAD_X * 2.0).min(max_chip_w);
    let info_bounds = Bounds::new(
        point(px(tile_left + EDGE), px(top)),
        size(px(info_w), px(chip_h)),
    );
    window.paint_quad(
        PaintQuad::new(info_bounds)
            .corner_radii(px(4.0))
            .background(rgba(0x00000073)),
    );

    let duration_bounds = data.duration.as_ref().map(|duration| {
        let width = (duration.width().as_f32() + CHIP_PAD_X * 2.0).min(max_chip_w);
        let left = tile_left + tile_w - EDGE - width;
        let bounds = Bounds::new(
            point(px(left), px(top)),
            size(px(width), px(chip_h)),
        );
        window.paint_quad(
            PaintQuad::new(bounds)
                .corner_radii(px(4.0))
                .background(rgba(0x00000073)),
        );
        bounds
    });

    let badge_h = TILE_OVERLAY_LINE_HEIGHT + BADGE_PAD_Y * 2.0;
    let badge_top = tile_top + tile_h - EDGE - badge_h;
    let right_limit = tile_left + tile_w - EDGE;
    let mut badge_x = tile_left + EDGE;
    let mut badge_text = Vec::with_capacity(data.badges.len());
    for badge in &data.badges {
        let width = (badge.line.width().as_f32() + BADGE_PAD_X * 2.0).min(badge.max_width);
        if badge_x + width > right_limit {
            break;
        }
        let bounds = Bounds::new(
            point(px(badge_x), px(badge_top)),
            size(px(width), px(badge_h)),
        );
        window.paint_quad(
            PaintQuad::new(bounds)
                .corner_radii(px(6.0))
                .background(badge.background)
                .border_widths(px(1.0))
                .border_color(badge.border),
        );
        badge_text.push((
            &badge.line,
            point(px(badge_x + BADGE_PAD_X), px(badge_top + BADGE_PAD_Y)),
            bounds,
        ));
        badge_x += width + GAP;
    }

    paint_tile_line(
        &data.info,
        point(px(tile_left + EDGE + CHIP_PAD_X), px(top + CHIP_PAD_Y)),
        info_bounds,
        window,
        cx,
    );
    if let (Some(duration), Some(bounds)) = (&data.duration, duration_bounds) {
        paint_tile_line(
            duration,
            point(
                px(bounds.origin.x.as_f32() + CHIP_PAD_X),
                px(top + CHIP_PAD_Y),
            ),
            bounds,
            window,
            cx,
        );
    }
    for (line, origin, clip) in badge_text {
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
    let mask = ContentMask {
        bounds: clip,
        fade_out: Default::default(),
    };
    let _ = window.with_content_mask(Some(mask), |window| {
        line.paint(
            origin,
            px(TILE_OVERLAY_LINE_HEIGHT),
            TextAlign::Left,
            None,
            window,
            cx,
        )
    });
}

/// The detail page's loading state: the grid thumbnail as a dim preview with
/// either a determinate byte-progress bar or the spinner, plus the pending
/// label. Never fetches anything; progress arrives from the 50 ms poller.
fn detail_loading_view(
    pending_label: &'static str,
    preview_path: Option<PathBuf>,
    progress: Option<(u64, Option<u64>)>,
    preview_opacity: f32,
    spinner_id: &'static str,
) -> gpui::AnyElement {
    let mut view = div()
        .id("detail-loading")
        .relative()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_2();
    if let Some(path) = preview_path {
        let image = img(path)
            .absolute()
            .inset_0()
            .size_full()
            .object_fit(ObjectFit::Contain);
        // Element opacity gives the image a viewport-sized offscreen layer in
        // gpui-ce; omit the style entirely when full brightness is wanted
        // (Android always passes 1.0).
        let image = if preview_opacity < 1.0 {
            image.opacity(preview_opacity)
        } else {
            image
        };
        view = view.child(image);
    }
    match progress {
        Some((downloaded, Some(total))) if total > 0 => {
            let fraction = (downloaded as f32 / total as f32).clamp(0.0, 1.0);
            view = view
                .child(
                    div()
                        .w(px(180.0))
                        .h(px(6.0))
                        .rounded_full()
                        .overflow_hidden()
                        .bg(rgb(0x3a3a3a))
                        .child(
                            div()
                                .h_full()
                                .w(gpui::relative(fraction))
                                .rounded_full()
                                .bg(rgb(0x2563eb)),
                        ),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(0xbbbbbb))
                        .child(format!(
                            "{} / {}",
                            human_file_size_compact(downloaded),
                            human_file_size_compact(total)
                        )),
                )
                .child(div().text_sm().child(pending_label));
        }
        _ => {
            view = view
                .child(spinner(spinner_id, 24.0, rgb(0xbbbbbb)))
                .child(pending_label);
        }
    }
    view.into_any_element()
}

fn rating_label(rating: &str) -> String {
    match rating.to_ascii_lowercase().as_str() {
        "s" => "safe".to_owned(),
        "q" => "questionable".to_owned(),
        "e" => "explicit".to_owned(),
        other => other.to_owned(),
    }
}

fn tag_group_label(kind: TagKind) -> &'static str {
    match kind {
        TagKind::Artist => "Artist",
        TagKind::Copyright => "Copyright",
        TagKind::Character => "Character",
        TagKind::General => "General",
        TagKind::Meta => "Meta",
    }
}

/// Compact fact chips for the detail panel. Empty or unknown fields are
/// skipped; the source URL is shown as text, never opened.
fn detail_facts(post: &Post) -> Vec<String> {
    let mut facts = vec![
        format!("{} × {}", post.width, post.height),
        if post.is_video() { "video" } else { "image" }.to_owned(),
    ];
    if let Some(rating) = post.rating.as_deref().filter(|value| !value.is_empty()) {
        facts.push(format!("rating {}", rating_label(rating)));
    }
    facts.push(format!("score {}", post.score));
    if let Some(size) = post.file_size {
        facts.push(human_file_size(size));
    }
    if let Some(duration) = post.duration_ms {
        facts.push(format_duration(duration));
    }
    if let Some(uploader) = post.uploader.as_deref().filter(|value| !value.is_empty()) {
        facts.push(format!("by {uploader}"));
    }
    if let Some(created) = post.created_at.as_deref() {
        let date: String = created.chars().take(10).collect();
        if !date.is_empty() {
            facts.push(date);
        }
    }
    if let Some(extension) = post.extension.as_deref().filter(|value| !value.is_empty()) {
        facts.push(extension.to_owned());
    }
    if let Some(url) = post.source_url.as_deref().filter(|value| !value.is_empty()) {
        facts.push(format!("source: {url}"));
    }
    facts.push(format!("id {}", post.source_id));
    facts
}

/// Append thumbnail failures for diagnosis. Logs the source post ID and the
/// error only — never tags, URLs or media bytes.
fn log_thumb_error(source: &str, source_id: &str, error: &str) {
    let path = std::env::temp_dir().join("leafbooru-thumb-errors.log");
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{source} post {source_id}: {error}");
    }
}

/// Stable animation id for full media. The path is hashed so a retry of the
/// same post fades in again instead of reusing the previous animation phase.
fn detail_media_animation_id(post_id: PostId, path: &std::path::Path) -> gpui::ElementId {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut hasher);
    gpui::ElementId::NamedInteger(
        "detail-media".into(),
        post_id ^ hasher.finish().rotate_left(17),
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Grid,
    Detail,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SourceChoice {
    Fixture,
    Gelbooru,
    Sankaku,
}

impl SourceChoice {
    fn kind(self) -> Option<BooruKind> {
        match self {
            Self::Fixture => None,
            Self::Gelbooru => Some(BooruKind::Gelbooru),
            Self::Sankaku => Some(BooruKind::Sankaku),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Fixture => "Fixtures",
            Self::Gelbooru => "Gelbooru",
            Self::Sankaku => "Sankaku",
        }
    }

    /// Key used in `StoredSettings` and `HttpBooru::kind().id()`.
    fn stored(self) -> &'static str {
        match self {
            Self::Fixture => SOURCE_FIXTURE,
            Self::Gelbooru => SOURCE_GELBOORU,
            Self::Sankaku => SOURCE_SANKAKU,
        }
    }

    fn from_stored(source: &str) -> Self {
        match source {
            SOURCE_GELBOORU => Self::Gelbooru,
            SOURCE_SANKAKU => Self::Sankaku,
            _ => Self::Fixture,
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::Fixture => "Offline synthetic fixtures",
            Self::Gelbooru => "Gelbooru · paste API link",
            Self::Sankaku => "Sankaku · username/email + password",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ToastKind {
    Success,
    Info,
    Error,
}

struct Toast {
    text: String,
    kind: ToastKind,
    until: Instant,
}

/// Inline feedback for the Gelbooru paste box. Never contains the API key.
struct PasteHint {
    text: String,
    success: bool,
}

struct TextField {
    focus: FocusHandle,
    text: String,
    hint: &'static str,
    masked: bool,
    cursor: usize,
    anchor: usize,
    marked: Option<Range<usize>>,
}

impl TextField {
    fn new(cx: &mut Context<Root>, hint: &'static str) -> Self {
        Self {
            focus: cx.focus_handle(),
            text: String::new(),
            hint,
            masked: false,
            cursor: 0,
            anchor: 0,
            marked: None,
        }
    }

    fn masked(mut self) -> Self {
        self.masked = true;
        self
    }

    /// Programmatic replacement; the caret moves to the end of the new text.
    fn set_text(&mut self, text: &str) {
        self.text = text.to_owned();
        self.cursor = self.text.len();
        self.anchor = self.cursor;
        self.marked = None;
    }

    fn selected_range(&self) -> Range<usize> {
        self.anchor.min(self.cursor)..self.anchor.max(self.cursor)
    }

    fn mask_text(text: &str, masked: bool) -> String {
        if masked {
            "•".repeat(text.chars().count())
        } else {
            text.to_owned()
        }
    }

    fn move_cursor(&mut self, delta: i8, select: bool) {
        let next = if delta < 0 {
            self.text[..self.cursor]
                .char_indices()
                .last()
                .map(|(index, _)| index)
                .unwrap_or(0)
        } else {
            self.text[self.cursor..]
                .chars()
                .next()
                .map(|ch| self.cursor + ch.len_utf8())
                .unwrap_or(self.text.len())
        };
        self.cursor = next;
        if !select {
            self.anchor = next;
        }
    }

    fn move_word(&mut self, delta: i8, select: bool) {
        let mut position = self.cursor;
        if delta < 0 {
            while position > 0 {
                let previous = self.text[..position]
                    .char_indices()
                    .last()
                    .map(|(index, _)| index)
                    .unwrap_or(0);
                let ch = self.text[previous..position].chars().next().unwrap_or(' ');
                if !ch.is_whitespace() {
                    break;
                }
                position = previous;
            }
            while position > 0 {
                let previous = self.text[..position]
                    .char_indices()
                    .last()
                    .map(|(index, _)| index)
                    .unwrap_or(0);
                let ch = self.text[previous..position].chars().next().unwrap_or(' ');
                if ch.is_whitespace() {
                    break;
                }
                position = previous;
            }
        } else {
            while position < self.text.len() {
                let ch = self.text[position..].chars().next().unwrap_or(' ');
                if !ch.is_whitespace() {
                    break;
                }
                position += ch.len_utf8();
            }
            while position < self.text.len() {
                let ch = self.text[position..].chars().next().unwrap_or(' ');
                if ch.is_whitespace() {
                    break;
                }
                position += ch.len_utf8();
            }
        }
        self.cursor = position;
        if !select {
            self.anchor = position;
        }
    }

    fn selected_text(&self) -> String {
        self.text[self.selected_range()].to_owned()
    }

    fn insert(&mut self, text: &str) {
        let selection = self.selected_range();
        self.replace(selection, text);
    }

    fn delete_selection(&mut self) {
        let selection = self.selected_range();
        if selection.start != selection.end {
            self.text.replace_range(selection.clone(), "");
            self.cursor = selection.start;
            self.anchor = self.cursor;
            self.marked = None;
        }
    }

    fn delete_word_back(&mut self) {
        let selection = self.selected_range();
        if selection.start != selection.end {
            self.delete_selection();
            return;
        }
        let mut position = self.cursor;
        while position > 0 {
            let previous = self.text[..position]
                .char_indices()
                .last()
                .map(|(index, _)| index)
                .unwrap_or(0);
            let ch = self.text[previous..position].chars().next().unwrap_or(' ');
            if !ch.is_whitespace() {
                break;
            }
            position = previous;
        }
        while position > 0 {
            let previous = self.text[..position]
                .char_indices()
                .last()
                .map(|(index, _)| index)
                .unwrap_or(0);
            let ch = self.text[previous..position].chars().next().unwrap_or(' ');
            if ch.is_whitespace() {
                break;
            }
            position = previous;
        }
        self.text.replace_range(position..self.cursor, "");
        self.cursor = position;
        self.anchor = position;
        self.marked = None;
    }

    fn delete_word_forward(&mut self) {
        let selection = self.selected_range();
        if selection.start != selection.end {
            self.delete_selection();
            return;
        }
        let mut position = self.cursor;
        while position < self.text.len() {
            let ch = self.text[position..].chars().next().unwrap_or(' ');
            if !ch.is_whitespace() {
                break;
            }
            position += ch.len_utf8();
        }
        while position < self.text.len() {
            let ch = self.text[position..].chars().next().unwrap_or(' ');
            if ch.is_whitespace() {
                break;
            }
            position += ch.len_utf8();
        }
        self.text.replace_range(self.cursor..position, "");
        self.anchor = self.cursor;
        self.marked = None;
    }

    fn backspace(&mut self) {
        let selection = self.selected_range();
        if selection.start != selection.end {
            self.text.replace_range(selection.clone(), "");
            self.cursor = selection.start;
        } else if self.cursor > 0 {
            let start = self.text[..self.cursor]
                .char_indices()
                .last()
                .map(|(index, _)| index)
                .unwrap_or(0);
            self.text.replace_range(start..self.cursor, "");
            self.cursor = start;
        }
        self.anchor = self.cursor;
        self.marked = None;
    }

    fn delete_forward(&mut self) {
        let selection = self.selected_range();
        if selection.start != selection.end {
            self.text.replace_range(selection.clone(), "");
            self.cursor = selection.start;
        } else if self.cursor < self.text.len() {
            let end = self.text[self.cursor..]
                .chars()
                .next()
                .map(|ch| self.cursor + ch.len_utf8())
                .unwrap_or(self.text.len());
            self.text.replace_range(self.cursor..end, "");
        }
        self.anchor = self.cursor;
        self.marked = None;
    }

    fn replace(&mut self, range: Range<usize>, text: &str) {
        self.text.replace_range(range.clone(), text);
        self.cursor = range.start + text.len();
        self.anchor = self.cursor;
        self.marked = None;
    }

    fn view(&self, window: &mut Window, cx: &mut Context<Root>) -> gpui::AnyElement {
        let focused = self.focus.is_focused(window);
        let text_color = if self.text.is_empty() {
            rgb(0x888888)
        } else {
            rgb(0xdddddd)
        };
        let cursor = self.cursor.min(self.text.len());
        let selection = self.selected_range();
        let focus = self.focus.clone();
        let view = cx.entity();
        let mut content = div().flex().items_center().overflow_hidden().whitespace_nowrap();
        if self.text.is_empty() {
            content = content.child(
                div()
                    .text_color(text_color)
                    .whitespace_nowrap()
                    .child(self.hint),
            );
        } else if selection.start != selection.end {
            content = content
                .child(
                    div()
                        .text_color(text_color)
                        .whitespace_nowrap()
                        .child(Self::mask_text(
                            &self.text[..selection.start],
                            self.masked,
                        )),
                )
                .child(
                    div()
                        .bg(rgb(0x264f78))
                        .text_color(rgb(0xffffff))
                        .whitespace_nowrap()
                        .child(Self::mask_text(
                            &self.text[selection.clone()],
                            self.masked,
                        )),
                )
                .child(
                    div()
                        .text_color(text_color)
                        .whitespace_nowrap()
                        .child(Self::mask_text(
                            &self.text[selection.end..],
                            self.masked,
                        )),
                );
        } else {
            content = content
                .child(
                    div()
                        .text_color(text_color)
                        .whitespace_nowrap()
                        .child(Self::mask_text(
                            &self.text[..cursor],
                            self.masked,
                        )),
                )
                .child(div().w(px(1.0)).h(px(18.0)).bg(if focused {
                    rgb(0xdddddd)
                } else {
                    rgb(0x2a2a2a)
                }))
                .child(
                    div()
                        .text_color(text_color)
                        .whitespace_nowrap()
                        .child(Self::mask_text(
                            &self.text[cursor..],
                            self.masked,
                        )),
                );
        }
        div()
            .id(self.hint)
            .relative()
            .track_focus(&self.focus)
            .w_full()
            .h(px(32.0))
            .px_2()
            .rounded_md()
            .bg(rgb(0x2a2a2a))
            .border_1()
            .border_color(if focused { rgb(0x6ea8ff) } else { rgb(0x555555) })
            .child(content)
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, cx| {
                        window.handle_input(
                            &focus,
                            ElementInputHandler::new(bounds, view.clone()),
                            cx,
                        );
                    },
                )
                .absolute()
                .inset_0(),
            )
            .into_any_element()
    }

}

#[cfg(not(target_os = "android"))]
#[derive(Clone, Copy, PartialEq, Eq)]
enum VideoMode {
    Export,
    Software,
}

/// What mpv should play. HTTP sources stream their URL directly; fixtures and
/// any source without a remembered URL use a downloaded local file.
#[cfg(not(target_os = "android"))]
#[derive(Clone)]
enum VideoInput {
    Path(PathBuf),
    Stream(MediaLocation),
}

#[cfg(not(target_os = "android"))]
struct VideoSession {
    engine: Arc<Engine>,
    mode: VideoMode,
    source: Option<SurfaceSource>,
    /// Decoded video size in pixels; the software texture matches it.
    size: (u32, u32),
    /// GPU texture reused for every software-rendered frame.
    texture: Option<wgpu::Texture>,
    importer: Option<DmaBufImporter>,
    started: Instant,
    /// Stream URL or prepared file, reused when falling back from export to
    /// software.
    input: VideoInput,
    /// Software frames presented, also drives the periodic status line.
    frame_no: u64,
    /// mpv reported render work that has not been pulled yet. The software
    /// branch only calls `render_sw` and the export branch only calls
    /// `acquire_frame` while this is set (or before the first frame).
    frame_pending: bool,
    /// A paused software load may not signal its first frame; seek to 0 once
    /// after a grace period to force mpv to decode one.
    startup_nudged: bool,
    /// Render-update callbacks/wakes seen, for the performance overlay.
    update_hits: u64,
    /// Smoothed time spent producing/importing one frame, in milliseconds.
    work_ms: f32,
    buffer: Vec<u8>,
}

struct ThumbRequest {
    generation: u64,
    source: Arc<dyn BooruSource>,
    id: PostId,
}

struct ThumbResult {
    generation: u64,
    id: PostId,
    path: leafbooru_core::Result<PathBuf>,
}

fn media_cache_root() -> PathBuf {
    // `LEAFBOORU_CACHE_DIR` on Android; `$XDG_CACHE_HOME/leafbooru/media` on
    // desktop, never tmpfs (see `docs/22-MEMORY-AND-CACHE.md`).
    leafbooru_core::media_cache_dir()
}

pub struct Root {
    state: AppState,
    source_choice: SourceChoice,
    credentials: Arc<Mutex<SourceCredentials>>,
    http: Option<Arc<HttpBooru>>,
    query: gpui::Entity<EditableTextState>,
    user: gpui::Entity<EditableTextState>,
    key: TextField,
    /// Focus target for the root view. Escape/Android Back is delivered only
    /// along the focus path; with no text field or tile focused, nothing was
    /// reachable. The shell focuses this whenever a Back-closable overlay or
    /// the detail page becomes active.
    back_focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
    page: Page,
    detail: Option<usize>,
    /// Bumped whenever the open detail post changes. Media results from an
    /// older generation are discarded.
    detail_gen: u64,
    /// Post whose full media is currently being fetched.
    detail_request: Option<PostId>,
    detail_ready: Option<(PostId, PathBuf)>,
    detail_error: Option<(PostId, String)>,
    /// Last byte progress copied from the worker's shared cell for display.
    detail_progress: Option<(u64, Option<u64>)>,
    /// Written by the detail fetch worker, read by `poll_detail`. Held here so
    /// the display copy can be refreshed without re-rendering every chunk.
    detail_progress_shared: Option<Arc<Mutex<(u64, Option<u64>)>>>,
    /// Stream URL remembered for the open video post; set instead of starting
    /// a download worker when the source exposes a playable location.
    detail_stream: Option<(PostId, MediaLocation)>,
    detail_job: Option<Receiver<(PostId, leafbooru_core::Result<PathBuf>)>>,
    detail_timer: Option<Task<()>>,
    detail_poll_active: bool,
    detail_scroll: ScrollHandle,
    /// Android-only continuous page pager for the detail view.
    #[cfg(target_os = "android")]
    pager: Pager,
    /// Drives the pager's release spring; dropped to interrupt it.
    #[cfg(target_os = "android")]
    pager_timer: Option<Task<()>>,
    scroll: ScrollHandle,
    /// Pointer position of the last left press on the custom titlebar. The
    /// compositor move starts only once the pointer passes a small drag
    /// threshold; a double-click therefore never begins an interactive move
    /// (doing both made the compositor quick-tile the window while it was
    /// being dragged, which looked like "fullscreen in the upper half").
    #[cfg(target_os = "linux")]
    titlebar_press: Option<Point<Pixels>>,
    last_width: f32,
    layout: leafbooru_core::WaterfallLayout,
    layout_aspects: Vec<f32>,
    visible: HashSet<PostId>,
    lru: VecDeque<PostId>,
    thumb_tx: mpsc::Sender<ThumbRequest>,
    thumb_rx: Receiver<ThumbResult>,
    thumb_gen: u64,
    thumb_paths: HashMap<PostId, PathBuf>,
    thumb_pending: HashSet<PostId>,
    thumb_failed: HashSet<PostId>,
    thumb_no_preview: HashSet<PostId>,
    tile_overlays: HashMap<PostId, Arc<TileOverlayData>>,
    thumb_timer: Option<Task<()>>,
    thumb_poll_active: bool,
    more_job: Option<(u64, Receiver<leafbooru_core::Result<ResultPage>>)>,
    more_timer: Option<Task<()>>,
    more_loading: bool,
    /// Last page-fetch failure; blocks auto-retry until the user asks again.
    more_error: Option<String>,
    /// Unauthenticated Sankaku browsing limit reached; stop auto-paging.
    guest_capped: bool,
    /// Bumped on every search and source switch. In-flight page/thumbnail
    /// results from an older generation are discarded.
    search_gen: u64,
    status: String,
    settings: StoredSettings,
    settings_open: bool,
    /// Bumped each time the settings modal opens so its entrance animation
    /// restarts instead of reusing the previous element's phase.
    settings_gen: u64,
    settings_scroll: ScrollHandle,
    /// Gelbooru-only unmasked paste box; parsed into the account fields.
    paste: gpui::Entity<EditableTextState>,
    paste_hint: Option<PasteHint>,
    /// Last paste text that successfully produced credentials, so retyping the
    /// same link does not re-toast on every keystroke.
    last_parsed_paste: String,
    toast: Option<Toast>,
    toast_gen: u64,
    /// True for the brief exit animation before `toast` is cleared.
    toast_leaving: bool,
    toast_timer: Option<Task<()>>,
    sign_in_job: Option<(u64, Receiver<(u64, Result<(), String>)>)>,
    sign_in_timer: Option<Task<()>>,
    sign_in_gen: u64,
    /// Mirrors `sign_in_gen` across threads so a deferred sign-out cleanup
    /// can tell whether a newer auth attempt has started.
    auth_epoch: Arc<AtomicU64>,
    sign_in_silent: bool,
    signing_in: bool,
    signing_started: Option<Instant>,
    save_timer: Option<Task<()>>,
    save_gen: u64,
    // Performance overlay (Settings → Diagnostics).
    perf_last_render: Instant,
    perf_window_start: Instant,
    perf_frames: u32,
    perf_ui_fps: f32,
    perf_frame_ms: f32,
    perf_video_frames_seen: u64,
    perf_video_fps: f32,
    perf_timer: Option<Task<()>>,
    perf_timer_active: bool,
    chrome: bool,
    /// Bottom facts/tags sheet on the detail page. Persists across ←/→ so the
    /// panel stays open while browsing; starts closed on the first open.
    sheet_open: bool,
    /// While closing, the sheet keeps its content mounted until the spring
    /// finishes; after that the expensive tag/fact tree is not built at all.
    sheet_visible_until: Option<Instant>,
    sheet_hide_timer: Option<Task<()>>,
    options_open: bool,
    hwdec: String,
    forced_software: bool,
    #[cfg(not(target_os = "android"))]
    video: Option<VideoSession>,
    /// Set by mpv's wakeup/render callbacks (never from the mpv threads
    /// directly) so the 60 Hz timer knows when there is something to do.
    wake: Arc<AtomicBool>,
    timer: Option<Task<()>>,
    search_job: Option<Receiver<leafbooru_core::Result<ResultPage>>>,
    search_query: String,
    search_timer: Option<Task<()>>,
    searching: bool,
}

impl Root {
    fn new(cx: &mut Context<Self>) -> Self {
        // Reduce-motion override for accessibility testing and users who
        // prefer no motion. Animations then render their static end state.
        let reduce_motion = std::env::var("LEAFBOORU_REDUCE_MOTION")
            .ok()
            .is_some_and(|value| {
                matches!(
                    value.trim().to_ascii_lowercase().as_str(),
                    "1" | "true" | "on" | "yes"
                )
            });
        if reduce_motion {
            cx.set_reduce_motion(true);
        }
        let cache_root = media_cache_root();
        let settings = load_settings();
        let source_choice = SourceChoice::from_stored(&settings.source);
        let stored_account = match source_choice {
            SourceChoice::Fixture => StoredAccount::default(),
            _ => settings.account(source_choice.stored()).clone(),
        };
        let credentials = Arc::new(Mutex::new(SourceCredentials {
            user: stored_account.user.clone(),
            key: stored_account.key.clone(),
            logged_in: false,
        }));
        let initial_query = if !settings.query.trim().is_empty() {
            settings.query.clone()
        } else if source_choice == SourceChoice::Fixture {
            "synthetic".to_owned()
        } else {
            String::new()
        };
        let cache = DiskCache::new(&cache_root).expect("cache directory");
        let (mut state, http, status) = match source_choice.kind() {
            Some(kind) => match HttpBooru::new(kind, Arc::clone(&credentials)) {
                Ok(http) => {
                    let http = Arc::new(http);
                    let source: Arc<dyn BooruSource> = http.clone();
                    let status = if !stored_account.user.trim().is_empty()
                        && !stored_account.key.trim().is_empty()
                    {
                        format!("{} · restoring session…", kind.name())
                    } else {
                        format!("{} selected · sign in, then search", kind.name())
                    };
                    (AppState::new(source, cache), Some(http), status)
                }
                Err(err) => {
                    let source = Arc::new(FixtureSource::new(180).discover_video_path());
                    (AppState::new(source, cache), None, err.to_string())
                }
            },
            None => {
                let source = Arc::new(FixtureSource::new(180).discover_video_path());
                (
                    AppState::new(source, cache),
                    None,
                    "synthetic fixtures · offline".to_owned(),
                )
            }
        };
        if source_choice == SourceChoice::Fixture {
            // Fixtures are generated locally and search synchronously; seeding
            // the grid is instant and is not a network request.
            state.search(initial_query.clone()).ok();
        }
        let query = cx.new(|cx| EditableTextState::new(StringStorage::from(initial_query), cx));
        let user = cx.new(|cx| {
            EditableTextState::new(StringStorage::from(stored_account.user.clone()), cx)
        });
        let paste = cx.new(|cx| EditableTextState::new(StringStorage::default(), cx));
        let mut key = TextField::new(cx, "API key / password").masked();
        key.set_text(&stored_account.key);
        let subscriptions = vec![
            cx.subscribe(&query, |_, _, _: &TextChanged, cx| cx.notify()),
            cx.subscribe(&user, |this, _, _: &TextChanged, cx| {
                this.schedule_save(cx);
                cx.notify();
            }),
            cx.subscribe(&paste, |this, _, _: &TextChanged, cx| {
                this.on_paste_changed(cx);
            }),
        ];
        let (thumb_tx, thumb_req_rx) = mpsc::channel::<ThumbRequest>();
        let (thumb_res_tx, thumb_rx) = mpsc::channel::<ThumbResult>();
        let thumb_req_rx = Arc::new(Mutex::new(thumb_req_rx));
        for _ in 0..THUMB_WORKERS {
            let requests = Arc::clone(&thumb_req_rx);
            let results = thumb_res_tx.clone();
            let worker_root = cache_root.clone();
            std::thread::spawn(move || {
                let cache = DiskCache::new(&worker_root).expect("cache directory");
                loop {
                    // Hold the receive lock only until a request arrives; the
                    // fetch itself runs unlocked so several workers overlap.
                    let request = match requests.lock() {
                        Ok(guard) => guard.recv(),
                        Err(_) => break,
                    };
                    let Ok(request) = request else { break };
                    // Thumbnail fetching only needs the source and the cache,
                    // so a lightweight state per request keeps network work
                    // off render.
                    let state = AppState::new(request.source, cache.clone());
                    let path = state.thumbnail_path(request.id);
                    let result = ThumbResult {
                        generation: request.generation,
                        id: request.id,
                        path,
                    };
                    if results.send(result).is_err() {
                        break;
                    }
                }
            });
        }
        drop(thumb_res_tx);
        let back_focus = cx.focus_handle();
        let mut root = Self {
            state,
            source_choice,
            credentials,
            http,
            query,
            user,
            key,
            back_focus,
            paste,
            paste_hint: None,
            last_parsed_paste: String::new(),
            settings,
            settings_scroll: ScrollHandle::new(),
            toast: None,
            toast_gen: 0,
            toast_leaving: false,
            toast_timer: None,
            sign_in_job: None,
            sign_in_timer: None,
            sign_in_gen: 0,
            auth_epoch: Arc::new(AtomicU64::new(0)),
            sign_in_silent: false,
            signing_in: false,
            signing_started: None,
            save_timer: None,
            save_gen: 0,
            perf_last_render: Instant::now(),
            perf_window_start: Instant::now(),
            perf_frames: 0,
            perf_ui_fps: 0.0,
            perf_frame_ms: 0.0,
            perf_video_frames_seen: 0,
            perf_video_fps: 0.0,
            perf_timer: None,
            perf_timer_active: false,
            _subscriptions: subscriptions,
            page: Page::Grid,
            detail: None,
            detail_gen: 0,
            detail_request: None,
            detail_ready: None,
            detail_error: None,
            detail_progress: None,
            detail_progress_shared: None,
            detail_stream: None,
            detail_job: None,
            detail_timer: None,
            detail_poll_active: false,
            detail_scroll: ScrollHandle::new(),
            #[cfg(target_os = "android")]
            pager: Pager::default(),
            #[cfg(target_os = "android")]
            pager_timer: None,
            scroll: ScrollHandle::new(),
            #[cfg(target_os = "linux")]
            titlebar_press: None,
            last_width: 0.0,
            layout: waterfall_layout(&[], 0.0, MAX_TILE_EXTENT, SPACING),
            layout_aspects: Vec::new(),
            visible: HashSet::new(),
            lru: VecDeque::new(),
            thumb_tx,
            thumb_rx,
            thumb_gen: 0,
            thumb_paths: HashMap::new(),
            thumb_pending: HashSet::new(),
            thumb_failed: HashSet::new(),
            thumb_no_preview: HashSet::new(),
            tile_overlays: HashMap::new(),
            thumb_timer: None,
            thumb_poll_active: false,
            more_job: None,
            more_timer: None,
            more_loading: false,
            more_error: None,
            guest_capped: false,
            search_gen: 0,
            status,
            settings_open: false,
            settings_gen: 0,
            chrome: true,
            sheet_open: false,
            sheet_visible_until: None,
            sheet_hide_timer: None,
            options_open: false,
            hwdec: "default".to_owned(),
            forced_software: false,
            #[cfg(not(target_os = "android"))]
            video: None,
            wake: Arc::new(AtomicBool::new(false)),
            timer: None,
            search_job: None,
            search_query: String::new(),
            search_timer: None,
            searching: false,
        };
        // Escape is bound to the Back action. The root element's `on_action`
        // covers the focused case, but with no focus GPUI dispatches actions
        // only from the root node (the root element is its child), so this
        // global listener is the no-focus fallback. Action dispatch stops
        // propagation before global listeners run, so a press handled by the
        // element cannot also be handled here.
        let weak_view = cx.weak_entity();
        App::on_action(cx, move |_: &Back, cx: &mut App| {
            let Some(window) = cx.active_window() else {
                return;
            };
            let weak_view = weak_view.clone();
            cx.defer(move |cx| {
                let _ = cx.update_window(window, move |_, window, cx| {
                    let _ = weak_view.update(cx, |root, cx| root.handle_back(window, cx));
                });
            });
        });
        root.maybe_restore_auth(cx);
        if root.settings.perf_hud {
            root.start_perf_timer(cx);
        }
        root
    }

    /// Discard per-source thumbnail bookkeeping. Results from the previous
    /// generation are ignored when they arrive.
    fn reset_thumbnails(&mut self) {
        self.thumb_gen = self.thumb_gen.wrapping_add(1);
        self.thumb_paths.clear();
        self.thumb_pending.clear();
        self.thumb_failed.clear();
        self.thumb_no_preview.clear();
        self.tile_overlays.clear();
        self.thumb_poll_active = false;
    }

    fn switch_source(&mut self, choice: SourceChoice, cx: &mut Context<Self>) {
        if choice == self.source_choice {
            return;
        }
        // Keep whatever was typed for the source being left behind.
        self.capture_account(cx);
        self.source_choice = choice;
        self.settings.source = choice.stored().to_owned();

        // A sign-in from the previous source must not finish into this one.
        self.bump_auth_epoch();
        self.sign_in_job = None;
        self.sign_in_timer = None;
        self.signing_in = false;
        self.signing_started = None;

        // Swap the per-source account into a fresh credentials handle. Old
        // workers keep the old handle, so their late results cannot mark the
        // newly selected source as authenticated.
        let account = match choice {
            SourceChoice::Fixture => StoredAccount::default(),
            _ => self.settings.account(choice.stored()).clone(),
        };
        self.credentials = Arc::new(Mutex::new(SourceCredentials {
            user: account.user.clone(),
            key: account.key.clone(),
            logged_in: false,
        }));
        self.set_account_fields(&account.user, &account.key, cx);
        self.paste.update(cx, |state, cx| state.emplace("", cx));
        self.paste_hint = None;
        self.last_parsed_paste.clear();

        self.forced_software = false;
        #[cfg(not(target_os = "android"))]
        self.stop_video();
        self.search_job = None;
        self.search_timer = None;
        self.searching = false;
        self.search_gen = self.search_gen.wrapping_add(1);
        self.more_job = None;
        self.more_timer = None;
        self.more_loading = false;
        self.more_error = None;
        self.guest_capped = false;
        let cache = DiskCache::new(media_cache_root())
            .expect("cache directory");
        if let Some(kind) = choice.kind() {
            match HttpBooru::new(kind, Arc::clone(&self.credentials)) {
                Ok(http) => {
                    let http = Arc::new(http);
                    let source: Arc<dyn BooruSource> = http.clone();
                    self.state = AppState::new(source, cache);
                    self.http = Some(http);
                    let stored_query = self.settings.query.clone();
                    self.query
                        .update(cx, |state, cx| state.emplace(&stored_query, cx));
                    self.status = format!("{} selected · sign in, then search", kind.name());
                }
                Err(err) => {
                    let source = Arc::new(FixtureSource::new(180).discover_video_path());
                    self.state = AppState::new(source, cache);
                    self.http = None;
                    self.status = err.to_string();
                }
            }
        } else {
            let source = Arc::new(FixtureSource::new(180).discover_video_path());
            self.state = AppState::new(source, cache);
            self.query
                .update(cx, |state, cx| state.emplace("synthetic", cx));
            self.http = None;
            self.status = "synthetic fixtures · offline".to_owned();
        }
        self.page = Page::Grid;
        self.detail = None;
        self.visible.clear();
        self.lru.clear();
        self.reset_thumbnails();
        self.scroll.set_offset(gpui::point(px(0.0), px(0.0)));
        self.show_toast(
            format!("Source switched to {}", choice.label()),
            ToastKind::Info,
            cx,
        );
        self.persist_settings(cx);
        if !account.user.trim().is_empty()
            && !account.key.trim().is_empty()
            && choice.kind().is_some()
        {
            self.begin_auth(true, cx);
        }
        cx.notify();
    }

    fn do_search(&mut self, cx: &mut Context<Self>) {
        let query = self.query.read(cx).as_str().trim().to_owned();
        let source_label = self.source_choice.label().to_owned();
        // Only submitted queries are remembered; typing in the field is not.
        self.settings.query = query.clone();
        self.forced_software = false;
        #[cfg(not(target_os = "android"))]
        self.stop_video();
        self.detail = None;
        self.page = Page::Grid;
        self.reset_detail_media();
        // Flutter clears the list on submit; keeping stale results makes a slow
        // search look unresponsive and lets old tiles be clicked.
        self.state.clear();
        self.visible.clear();
        self.lru.clear();
        self.reset_thumbnails();
        self.search_query = query.clone();
        self.searching = true;
        self.status = format!("Searching {source_label} for “{query}”…");
        self.search_job = None;
        self.search_timer = None;
        self.search_gen = self.search_gen.wrapping_add(1);
        self.more_job = None;
        self.more_timer = None;
        self.more_loading = false;
        self.more_error = None;
        self.guest_capped = false;

        let limit = self.state.page_size();
        let source = self.state.source();
        let (tx, rx) = mpsc::channel();
        self.search_job = Some(rx);
        std::thread::spawn(move || {
            let result = source.search(&SearchQuery::new(query).with_limit(limit));
            let _ = tx.send(result);
        });

        self.search_timer = Some(cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(50))
                        .await;
                    let done = this
                        .update(cx, |this, cx| this.poll_search(cx))
                        .unwrap_or(true);
                    if done {
                        break;
                    }
                }
            },
        ));
        self.capture_account(cx);
        self.persist_settings(cx);
        cx.notify();
    }

    fn poll_search(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(rx) = self.search_job.take() else {
            self.searching = false;
            return true;
        };
        match rx.try_recv() {
            Ok(result) => {
                self.searching = false;
                let source = self.source_choice.label().to_owned();
                let query = self.search_query.clone();
                match result {
                    Ok(page) => {
                        let count = page.posts.len();
                        self.state.apply_page(query.clone(), page);
                        self.status = if count == 0 {
                            format!("No safe posts · {source} · “{query}”")
                        } else {
                            format!(
                                "{count} posts · {source} · page {} · “{query}”",
                                self.state.page() + 1
                            )
                        };
                        self.page = Page::Grid;
                        self.detail = None;
                        self.visible.clear();
                        self.lru.clear();
                        self.reset_thumbnails();
                        self.scroll.set_offset(gpui::point(px(0.0), px(0.0)));
                    }
                    Err(err) => {
                        self.status = format!("Search failed · {source}: {err}");
                    }
                }
                cx.notify();
                true
            }
            Err(TryRecvError::Empty) => {
                self.search_job = Some(rx);
                false
            }
            Err(TryRecvError::Disconnected) => {
                self.searching = false;
                self.status = "Search failed · the request worker stopped".to_owned();
                cx.notify();
                true
            }
        }
    }

    /// Sankaku advertises a 200-post browsing limit to anonymous clients and
    /// answers later keyset pages with HTTP 408. Stop before hitting it.
    fn at_guest_limit(&self) -> bool {
        const GUEST_POST_LIMIT: usize = 200;
        self.source_choice == SourceChoice::Sankaku
            && self
                .http
                .as_ref()
                .is_some_and(|http| !http.is_authenticated())
            && self.state.post_count() >= GUEST_POST_LIMIT
    }

    /// Fetch the next page on a worker thread; never block render.
    fn request_more(&mut self, cx: &mut Context<Self>) {
        if self.more_loading || self.searching || self.more_error.is_some() {
            return;
        }
        if self.guest_capped || self.at_guest_limit() {
            let newly_capped = !self.guest_capped;
            self.guest_capped = true;
            if newly_capped {
                self.status =
                    "Guest browsing limit reached · sign in to keep browsing".to_owned();
                self.show_toast(
                    "Guest limit reached · sign in to keep browsing",
                    ToastKind::Info,
                    cx,
                );
                cx.notify();
            }
            return;
        }
        let Some(query) = self.state.next_page_query() else {
            return;
        };
        let source = self.state.source();
        let (tx, rx) = mpsc::channel();
        self.more_job = Some((self.search_gen, rx));
        self.more_loading = true;
        cx.notify();
        std::thread::spawn(move || {
            let _ = tx.send(source.search(&query));
        });
        self.more_timer = Some(cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(50))
                        .await;
                    let done = this
                        .update(cx, |this, cx| this.poll_more(cx))
                        .unwrap_or(true);
                    if done {
                        break;
                    }
                }
            },
        ));
    }

    fn poll_more(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((generation, rx)) = self.more_job.take() else {
            self.more_loading = false;
            return true;
        };
        if generation != self.search_gen {
            // A new search or source switch happened while this page was in
            // flight; its posts belong to the old source and must be dropped.
            self.more_loading = false;
            return true;
        }
        match rx.try_recv() {
            Ok(Ok(page)) => {
                self.more_loading = false;
                self.more_error = None;
                self.state.apply_more(page);
                self.status = format!(
                    "{} posts · {} · page {} · “{}”",
                    self.state.post_count(),
                    self.source_choice.label(),
                    self.state.page() + 1,
                    self.search_query
                );
                cx.notify();
                true
            }
            Ok(Err(err)) => {
                self.more_loading = false;
                let message = friendly_more_error(&err.to_string());
                self.more_error = Some(message.clone());
                self.status = message;
                cx.notify();
                true
            }
            Err(TryRecvError::Empty) => {
                self.more_job = Some((generation, rx));
                false
            }
            Err(TryRecvError::Disconnected) => {
                self.more_loading = false;
                true
            }
        }
    }

    fn start_thumb_poll(&mut self, cx: &mut Context<Self>) {
        if self.thumb_poll_active {
            return;
        }
        self.thumb_poll_active = true;
        self.thumb_timer = Some(cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(50))
                        .await;
                    let keep = this
                        .update(cx, |this, cx| this.poll_thumbs(cx))
                        .unwrap_or(false);
                    if !keep {
                        break;
                    }
                }
            },
        ));
    }

    fn poll_thumbs(&mut self, cx: &mut Context<Self>) -> bool {
        let mut changed = false;
        loop {
            match self.thumb_rx.try_recv() {
                Ok(result) => {
                    if result.generation != self.thumb_gen {
                        continue;
                    }
                    self.thumb_pending.remove(&result.id);
                    match result.path {
                        Ok(path) => {
                            self.thumb_paths.insert(result.id, path);
                        }
                        Err(err) => {
                            self.thumb_failed.insert(result.id);
                            let source_id = self
                                .state
                                .posts()
                                .iter()
                                .find(|post| post.id == result.id)
                                .map(|post| post.source_id.clone())
                                .unwrap_or_default();
                            log_thumb_error(
                                self.source_choice.label(),
                                &source_id,
                                &err.to_string(),
                            );
                            self.status = err.to_string();
                        }
                    }
                    changed = true;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break,
            }
        }
        if changed {
            cx.notify();
        }
        if self.thumb_pending.is_empty() {
            self.thumb_poll_active = false;
            return false;
        }
        true
    }

    /// Open/close the detail sheet. Closing keeps the content mounted for the
    /// spring's duration, then drops it so the tag/fact tree is not rebuilt on
    /// every frame while closed (it is the most expensive part of the detail).
    fn set_sheet_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if open {
            self.sheet_open = true;
            self.sheet_visible_until = None;
            cx.notify();
            return;
        }
        if !self.sheet_open && self.sheet_visible_until.is_none() {
            return;
        }
        self.sheet_open = false;
        self.sheet_visible_until = Some(Instant::now() + Duration::from_millis(350));
        self.sheet_hide_timer = Some(cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                cx.background_executor()
                    .timer(Duration::from_millis(380))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if !this.sheet_open {
                        this.sheet_visible_until = None;
                        cx.notify();
                    }
                });
            },
        ));
        cx.notify();
    }

    fn select_detail(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.state.post_count() {
            return;
        }
        self.detail = Some(index);
        #[cfg(target_os = "android")]
        self.reset_pager_to(index);
        self.forced_software = false;
        self.chrome = true;
        self.options_open = false;
        self.reset_detail_media();
        cx.notify();
    }

    /// Leave the detail page and bring the post that was open back into view.
    /// The post ID is captured before closing: indices shift as pages stream in.
    fn close_detail(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(not(target_os = "android"))]
        let _ = &window;
        #[cfg(target_os = "android")]
        {
            // Kill any recognizer fling (detail pager or the details sheet)
            // before the grid is the scroll target again; otherwise the
            // remaining momentum scrolls the grid after Back.
            window.cancel_touch_momentum();
            self.reset_pager_to(0);
        }
        let post_id = self
            .detail
            .and_then(|index| self.state.posts().get(index))
            .map(|post| post.id);
        self.page = Page::Grid;
        self.forced_software = false;
        self.reset_detail_media();
        self.detail = None;
        if let Some(id) = post_id {
            let tile = self
                .layout
                .tiles
                .iter()
                .find(|tile| {
                    self.state
                        .posts()
                        .get(tile.index)
                        .map(|post| post.id)
                        == Some(id)
                })
                .copied();
            if let Some(tile) = tile {
                let max_offset = self.scroll.max_offset().y.as_f32().max(0.0);
                let offset = tile.y.clamp(0.0, max_offset);
                self.scroll.set_offset(gpui::point(px(0.0), px(-offset)));
            }
        }
        cx.notify();
    }

    /// Begin (or take over) a pager gesture. `page` is already the painted
    /// coordinate, so stopping a release spring needs no offset grabbing: the
    /// new drag simply continues from where the page is.
    #[cfg(target_os = "android")]
    fn pager_begin(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let was_ballistic = self.pager.ballistic.is_some();
        if !was_ballistic {
            self.pager.epoch = self.pager.epoch.wrapping_add(1);
            self.pager.state = PagerState::Dragging;
            self.pager.velocity_pages = 0.0;
            self.pager_timer = None;
        }
        self.pager.velocity.reset();
        let x = at.x.as_f32();
        let y = at.y.as_f32();
        self.pager.velocity.record(x, y);
        self.pager.drag = Some(PagerDrag {
            last_x: x,
            last_y: y,
            start_x: x,
            start_y: y,
            horizontal: 0.0,
            vertical: 0.0,
            axis: PagerAxis::Undecided,
            was_ballistic,
        });
        self.pager.anchor_post = self.detail;
        if !was_ballistic {
            cx.notify();
        }
    }

    /// Apply an incremental finger delta to the page coordinate.
    #[cfg(target_os = "android")]
    fn pager_move(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(drag) = self.pager.drag.as_mut() else {
            return;
        };
        let x = at.x.as_f32();
        let y = at.y.as_f32();
        let dx = x - drag.last_x;
        let dy = y - drag.last_y;
        drag.last_x = x;
        drag.last_y = y;
        drag.horizontal += dx;
        drag.vertical += dy;
        self.pager.velocity.record(x, y);
        if drag.was_ballistic {
            let moved = drag.horizontal.abs().max(drag.vertical.abs());
            if moved <= PAGER_TAP_SLOP {
                return;
            }
            // The finger really moved: stop the release animation and
            // continue from the painted page coordinate. Do *not* snap to the
            // nearest integer here: grabbing a fling at page 3.4 and rounding
            // to 3 or 4 is a visible jump ("jumpy at high speed"). The
            // fractional position is what is on screen, so the drag and the
            // release target are computed from it, exactly like Flutter.
            drag.was_ballistic = false;
            self.pager.epoch = self.pager.epoch.wrapping_add(1);
            self.pager.ballistic = None;
            self.pager.velocity_pages = 0.0;
            self.pager_timer = None;
            self.pager.state = PagerState::Dragging;
        }
        if drag.axis == PagerAxis::Undecided {
            let ax = drag.horizontal.abs();
            let ay = drag.vertical.abs();
            if ax > PAGER_AXIS_SLOP || ay > PAGER_AXIS_SLOP {
                drag.axis = if ay > PAGER_VERTICAL_RATIO * ax {
                    PagerAxis::Vertical
                } else {
                    PagerAxis::Horizontal
                };
            }
        }
        if drag.axis == PagerAxis::Vertical || dx == 0.0 || self.pager.width <= 0.0 {
            return;
        }
        let count = self.state.post_count();
        if count <= 1 {
            return;
        }
        let max = (count - 1) as f32;
        // Flutter: pixels -= primaryDelta; incremental and clamped every event
        // so a clamped end never accumulates a debt against the reversal.
        let next = (self.pager.page - dx / self.pager.width).clamp(0.0, max);
        if next != self.pager.page {
            self.pager.page = next;
            cx.notify();
        }
    }

    /// Release: Flutter `PageScrollPhysics._getTargetPixels` plus a spring
    /// started with the release velocity.
    #[cfg(target_os = "android")]
    fn pager_end(
        &mut self,
        at: Point<Pixels>,
        cancelled: bool,
        scale: f32,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.pager.drag.take() else {
            return;
        };
        let count = self.state.post_count();
        if count == 0 {
            self.pager.state = PagerState::Idle;
            return;
        }
        let max = (count - 1) as f32;
        let moved = ((at.x.as_f32() - drag.start_x).powi(2)
            + (at.y.as_f32() - drag.start_y).powi(2))
        .sqrt();
        // A claimed touch never becomes a platform tap; reproduce the old
        // media tap (toggle chrome) when the finger barely moved. A zero-length
        // contact that arrived while a release animation was running is noise
        // (some platforms echo an extra up): it must neither cancel the fling
        // nor toggle the chrome.
        if moved <= PAGER_TAP_SLOP {
            if drag.was_ballistic {
                return;
            }
            if !cancelled {
                self.chrome = !self.chrome;
                self.pager.page = self.pager.page.round().clamp(0.0, max);
                self.pager.state = PagerState::Idle;
                cx.notify();
            }
            return;
        }

        let v_finger = self.pager.velocity.velocity().0;
        let v_scroll = -v_finger;
        let tol = 1.0 / (0.05 * scale.max(0.1));
        let at_start = self.pager.page <= 0.0 && v_scroll <= 0.0;
        let at_end = self.pager.page >= max && v_scroll >= 0.0;
        let target = if cancelled || drag.axis == PagerAxis::Vertical {
            // A cancel never uses velocity; a vertical gesture only snaps back
            // to the nearest page.
            self.pager.page.round().clamp(0.0, max)
        } else if at_start || at_end {
            // ClampingScrollPhysics: outward motion at an end does nothing.
            self.pager.page
        } else {
            let mut p = self.pager.page;
            if v_scroll < -tol {
                p -= 0.5;
            } else if v_scroll > tol {
                p += 0.5;
            }
            p.round().clamp(0.0, max)
        };
        self.pager.state = PagerState::Idle;
        self.pager.velocity_pages = 0.0;
        if (target - self.pager.page).abs() < 1e-3 {
            self.pager.page = target;
            self.commit_pager_page(target, cx);
            return;
        }
        if cx.reduce_motion() {
            self.pager.page = target;
            self.commit_pager_page(target, cx);
            return;
        }
        let v_pages = if self.pager.width > 0.0 {
            v_scroll / self.pager.width
        } else {
            0.0
        };
        self.start_pager_ballistic(target, v_pages, cx);
    }

    /// Start the release spring in page units, stepped by a timer.
    #[cfg(target_os = "android")]
    fn start_pager_ballistic(&mut self, target: f32, velocity_pages: f32, cx: &mut Context<Self>) {
        self.pager.epoch = self.pager.epoch.wrapping_add(1);
        let epoch = self.pager.epoch;
        self.pager.state = PagerState::Ballistic;
        self.pager.ballistic = Some(Ballistic {
            target,
            clock: Instant::now(),
        });
        self.pager.velocity_pages = velocity_pages;
        self.pager_timer = Some(cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                loop {
                    cx.background_executor().timer(PAGER_STEP).await;
                    let keep = this
                        .update(cx, |this, cx| this.step_pager_ballistic(epoch, cx))
                        .unwrap_or(false);
                    if !keep {
                        break;
                    }
                }
            },
        ));
        cx.notify();
    }

    /// One spring step. Writes `page` (the render reads it) and notifies.
    #[cfg(target_os = "android")]
    fn step_pager_ballistic(&mut self, epoch: u64, cx: &mut Context<Self>) -> bool {
        if self.pager.epoch != epoch || self.pager.state != PagerState::Ballistic {
            return false;
        }
        let Some(ballistic) = self.pager.ballistic.as_ref() else {
            return false;
        };
        let target = ballistic.target;
        let now = Instant::now();
        let dt = (now - ballistic.clock).as_secs_f32().min(0.033);
        if let Some(ballistic) = self.pager.ballistic.as_mut() {
            ballistic.clock = now;
        }
        if dt <= 0.0 {
            return true;
        }
        let max = self.state.post_count().saturating_sub(1) as f32;
        let next = pager_spring().step(
            gpui::SpringState {
                position: self.pager.page,
                velocity: self.pager.velocity_pages,
            },
            target,
            dt,
        );
        self.pager.page = next.position.clamp(0.0, max);
        self.pager.velocity_pages = next.velocity;
        let settled = (self.pager.page - target).abs() < 1e-3
            && self.pager.velocity_pages.abs() < 0.01;
        if settled {
            self.pager.page = target.clamp(0.0, max);
            self.pager.state = PagerState::Idle;
            self.pager.ballistic = None;
            self.pager.velocity_pages = 0.0;
            self.commit_pager_page(target.clamp(0.0, max), cx);
            false
        } else {
            cx.notify();
            true
        }
    }

    /// Finish a page transition: make the settled coordinate the selected post.
    #[cfg(target_os = "android")]
    fn commit_pager_page(&mut self, target: f32, cx: &mut Context<Self>) {
        if self.page != Page::Detail {
            return;
        }
        let count = self.state.post_count();
        if count == 0 {
            return;
        }
        let index = (target.round() as isize).clamp(0, count as isize - 1) as usize;
        // Keyboard/Back/another path changed the post mid-flight; never commit
        // the stale page, just match the new selection.
        if self.detail != self.pager.anchor_post {
            self.pager.page = self.detail.map_or(0.0, |index| index as f32);
            self.pager.state = PagerState::Idle;
            self.pager.ballistic = None;
            self.pager.velocity_pages = 0.0;
            cx.notify();
            return;
        }
        self.pager.page = index as f32;
        self.pager.state = PagerState::Idle;
        self.pager.ballistic = None;
        self.pager.velocity_pages = 0.0;
        if self.detail != Some(index) {
            self.select_detail(index, cx);
        } else {
            cx.notify();
        }
    }

    /// Reset the pager to the selected post (selection change, close, or a new
    /// result set). Drops any drag, ballistic and their timer.
    #[cfg(target_os = "android")]
    fn reset_pager_to(&mut self, index: usize) {
        let width = self.pager.width;
        let epoch = self.pager.epoch.wrapping_add(1);
        self.pager = Pager {
            page: index as f32,
            state: PagerState::Idle,
            width,
            velocity: Default::default(),
            drag: None,
            ballistic: None,
            velocity_pages: 0.0,
            epoch,
            anchor_post: self.detail,
        };
        self.pager_timer = None;
    }

    #[cfg(not(target_os = "android"))]
    fn stop_video(&mut self) {
        self.video = None;
        self.timer = None;
    }

    /// Poll mpv for new render work and events at display rate. The timer
    /// never repaints on its own: a frame, an mpv event, or (while the first
    /// frame is still pending) a slow safety-net tick is the only reason to
    /// notify, so a paused video leaves the rest of the UI to its own
    /// animations at full speed.
    #[cfg(not(target_os = "android"))]
    fn spawn_video_timer(&mut self, cx: &mut Context<Self>) {
        self.timer = Some(cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
            let mut ticks = 0u32;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(8))
                    .await;
                ticks = ticks.wrapping_add(1);
                // Before the first frame is presented, poll slowly for the
                // startup nudge / export fallback even if nothing animates.
                let startup_poll = ticks % 8 == 0;
                let alive = this
                    .update(cx, move |this, cx| {
                        // Read the detail post before borrowing the session:
                        // a stream failure is reported through `detail_error`.
                        let detail_post = this.detail_post_id();
                        let Some(video) = this.video.as_mut() else {
                            return false;
                        };
                        let stream_input = matches!(&video.input, VideoInput::Stream(_));
                        let mut changed = video.engine.render_update();
                        if changed {
                            video.frame_pending = true;
                            video.update_hits = video.update_hits.saturating_add(1);
                        }
                        // The callbacks only set this flag; drain the event
                        // queue here, on the UI thread. A wake can also mean
                        // "a new export frame was published".
                        if this.wake.swap(false, Ordering::Acquire) {
                            video.update_hits = video.update_hits.saturating_add(1);
                            for event in video.engine.pump_events() {
                                match event {
                                    PlaybackEvent::Failed { message, .. } => {
                                        if stream_input {
                                            // mpv's message can echo the URL;
                                            // keep it out of the UI and show
                                            // Retry instead. Never loop
                                            // automatically.
                                            this.status =
                                                "playback failed: video stream unavailable"
                                                    .to_owned();
                                            if let Some(id) = detail_post {
                                                this.detail_error = Some((
                                                    id,
                                                    "video stream unavailable".to_owned(),
                                                ));
                                            }
                                        } else {
                                            this.status =
                                                format!("playback failed: {message}");
                                        }
                                        changed = true;
                                    }
                                    PlaybackEvent::Ended { .. } => {
                                        // mpv loops natively with
                                        // loop-file=inf; a stray Ended while
                                        // looping must not pause the video.
                                        if !this.settings.video_loop {
                                            let _ = video.engine.set_paused(true);
                                            this.status = "playback ended".to_owned();
                                            changed = true;
                                        }
                                    }
                                    PlaybackEvent::Loaded => {
                                        this.status = "video loaded".to_owned();
                                        changed = true;
                                    }
                                    _ => changed = true,
                                }
                            }
                            if video.mode == VideoMode::Export {
                                video.frame_pending = true;
                                changed = true;
                            }
                        }
                        let startup = video.source.is_none();
                        if changed || (startup && startup_poll) {
                            cx.notify();
                        }
                        true
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        }));
    }

    /// Mirror the persisted playback preferences onto a fresh mpv session.
    /// `volume`, `mute` and `loop-file` are session properties, so they are
    /// applied before playback starts; failures are reported in the status
    /// line without aborting the session.
    #[cfg(not(target_os = "android"))]
    fn apply_video_settings(&mut self, engine: &Engine) {
        let volume = self.settings.video_volume.min(100) as f64;
        let muted = self.settings.video_muted;
        let looping = self.settings.video_loop;
        let mut errors = Vec::new();
        if let Err(err) = engine.set_property("volume", volume) {
            errors.push(format!("volume: {err}"));
        }
        if let Err(err) = engine.set_property("mute", muted) {
            errors.push(format!("mute: {err}"));
        }
        if let Err(err) = engine.set_property("loop-file", if looping { "inf" } else { "no" }) {
            errors.push(format!("loop-file: {err}"));
        }
        if !errors.is_empty() {
            self.status = format!("mpv settings: {}", errors.join(" · "));
        }
    }

    /// Surface a failed stream as a Retry-able detail error. The message is
    /// deliberately short and never includes the URL or header text.
    #[cfg(not(target_os = "android"))]
    fn fail_stream_input(&mut self) {
        if let Some(id) = self.detail_post_id() {
            self.detail_error = Some((id, "video stream unavailable".to_owned()));
        }
    }

    #[cfg(not(target_os = "android"))]
    fn start_video(&mut self, input: VideoInput, width: u32, height: u32, cx: &mut Context<Self>) {
        // Export at display-useful size; a 4K source costs extra GPU copy and
        // sampling for pixels the window cannot show.
        let (width, height) = software_render_size(width, height);
        if self.forced_software {
            self.start_software_video(input, width, height, cx);
            return;
        }
        // A previous session's callbacks must not look like work for this one.
        self.wake.store(false, Ordering::Release);
        let engine = match Engine::video().build() {
            Ok(engine) => Arc::new(engine),
            Err(err) => {
                self.status = format!("mpv init failed: {err}");
                return;
            }
        };
        let wake = Arc::clone(&self.wake);
        engine.set_wakeup_callback(move || wake.store(true, Ordering::Release));
        let wake = Arc::clone(&self.wake);
        if let Err(err) = engine.attach_exported_render(
            ExportOptions::new(width.max(1), height.max(1)),
            move || wake.store(true, Ordering::Release),
        ) {
            self.status = format!("mpv exported render unavailable: {err}");
            self.forced_software = true;
            self.start_software_video(input, width, height, cx);
            return;
        }
        // Pause before the queued load so audio does not start over the
        // buffering spinner; the first presented frame unpauses.
        if let Err(err) = engine.set_paused(true) {
            self.status = format!("mpv pause failed: {err}");
        }
        if let Err(err) = load_video_input(&engine, &input) {
            self.status = err;
            // A stream that cannot even be queued has no session to wait on;
            // surface it as a Retry-able error instead of a stuck spinner.
            if matches!(&input, VideoInput::Stream(_)) {
                self.fail_stream_input();
                return;
            }
        }
        self.apply_video_settings(&engine);
        self.video = Some(VideoSession {
            engine,
            mode: VideoMode::Export,
            source: None,
            size: (width.max(1), height.max(1)),
            texture: None,
            importer: None,
            started: Instant::now(),
            input,
            frame_no: 0,
            frame_pending: false,
            startup_nudged: false,
            update_hits: 0,
            work_ms: 0.0,
            buffer: Vec::new(),
        });
        self.spawn_video_timer(cx);
    }

    #[cfg(not(target_os = "android"))]
    fn start_software_video(
        &mut self,
        input: VideoInput,
        width: u32,
        height: u32,
        cx: &mut Context<Self>,
    ) {
        // mpv's software renderer and the CPU→GPU upload run on the UI thread;
        // cap the working resolution so 4K sources stay affordable.
        let (width, height) = software_render_size(width, height);
        self.wake.store(false, Ordering::Release);
        let engine = match Engine::video().build() {
            Ok(engine) => Arc::new(engine),
            Err(err) => {
                self.status = format!("mpv init failed: {err}");
                return;
            }
        };
        let wake = Arc::clone(&self.wake);
        engine.set_wakeup_callback(move || wake.store(true, Ordering::Release));
        // The software backend is polled with `render_update` on the timer;
        // its attach callback has no additional work to signal.
        if let Err(err) = engine.attach_sw_render(|| {}) {
            self.status = format!("mpv software render unavailable: {err}");
            return;
        }
        // Pause before the queued load so audio waits for the first frame.
        if let Err(err) = engine.set_paused(true) {
            self.status = format!("mpv pause failed: {err}");
        }
        if let Err(err) = load_video_input(&engine, &input) {
            self.status = err;
            if matches!(&input, VideoInput::Stream(_)) {
                self.fail_stream_input();
                return;
            }
        }
        self.status = format!(
            "software readback · {}x{} · starting…",
            width, height
        );
        self.apply_video_settings(&engine);
        self.video = Some(VideoSession {
            engine,
            mode: VideoMode::Software,
            source: None,
            size: (width.max(1), height.max(1)),
            texture: None,
            importer: None,
            started: Instant::now(),
            input,
            frame_no: 0,
            frame_pending: false,
            startup_nudged: false,
            update_hits: 0,
            work_ms: 0.0,
            buffer: Vec::new(),
        });
        self.spawn_video_timer(cx);
    }

    /// Pull at most one frame. Events are drained by the timer, and the
    /// engine is only touched while a frame is pending (or the first frame
    /// is still missing), so redrawing unrelated animations never re-renders
    /// or uploads an unchanged video frame.
    #[cfg(not(target_os = "android"))]
    fn poll_video(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(video) = self.video.as_mut() else {
            return;
        };
        let startup = video.source.is_none();
        if !video.frame_pending && !startup {
            return;
        }
        if video.mode == VideoMode::Export {
            if startup && video.started.elapsed().as_secs() >= 2 {
                let input = video.input.clone();
                let (width, height) = video.size;
                self.forced_software = true;
                self.video = None;
                self.start_software_video(input, width, height, cx);
                return;
            }
            let Some(frame) = video.engine.acquire_frame().ok().flatten() else {
                // A wake can be just an event; wait for the next frame wake.
                video.frame_pending = false;
                return;
            };
            video.frame_pending = false;
            let first_frame = video.source.is_none();
            let (width, height) = (frame.width(), frame.height());
            let fd = match frame.dma_buf_fd().try_clone_to_owned() {
                Ok(fd) => fd,
                Err(_) => return,
            };
            let fourcc = frame.fourcc();
            let format = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                DmaBufFormat::from_fourcc(fourcc)
            })) {
                Ok(format) => format,
                Err(_) => {
                    self.status = "unsupported dmabuf format".to_owned();
                    return;
                }
            };
            let dmabuf = DmaBufFrame::new(
                width,
                height,
                format,
                frame.modifier(),
                vec![DmaBufPlane {
                    fd,
                    offset: frame.plane_offset(),
                    stride: frame.stride(),
                }],
                None,
            );
            if video.importer.is_none() {
                let Some(context) = WgpuContextHandle::from_window(window) else {
                    return;
                };
                let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
                let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::HighPerformance,
                    ..Default::default()
                }));
                let adapter = match adapter {
                    Ok(adapter) => adapter,
                    Err(_) => {
                        self.status = "no wgpu adapter for dmabuf import".to_owned();
                        return;
                    }
                };
                video.importer = Some(DmaBufImporter::new(context.device(), context.queue(), &adapter));
            }
            let importer = video.importer.as_ref().unwrap();
            let work_start = Instant::now();
            let texture = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                importer.copy_to_texture(dmabuf)
            })) {
                Ok(texture) => Arc::new(texture) as Arc<dyn Any + Send + Sync>,
                Err(_) => {
                    self.status = "dmabuf import failed".to_owned();
                    return;
                }
            };
            let work_ms = work_start.elapsed().as_secs_f32() * 1000.0;
            video.work_ms = avg_ms(video.work_ms, work_ms);
            video.frame_no = video.frame_no.saturating_add(1);
            video.size = (width, height);
            video.source = Some(SurfaceSource::Texture {
                texture,
                size: gpui::size(gpui::DevicePixels(width as i32), gpui::DevicePixels(height as i32)),
            });
            if first_frame {
                // The frame is on screen; let the audio track start now.
                if let Err(err) = video.engine.set_paused(false) {
                    self.status = err.to_string();
                }
            }
        } else if video.mode == VideoMode::Software {
            let (width, height) = video.size;
            if width == 0 || height == 0 {
                return;
            }
            if video.frame_no == 0 && !video.frame_pending {
                // A paused load can leave mpv with no first frame to signal.
                // A seek after a grace period forces a decode + update; retry
                // until it lands, giving up only after a few seconds.
                if !video.startup_nudged
                    && video.started.elapsed() >= Duration::from_millis(800)
                {
                    match video.engine.seek_absolute(0.0) {
                        Ok(()) => video.startup_nudged = true,
                        Err(err) => {
                            self.status = err.to_string();
                            if video.started.elapsed() >= Duration::from_secs(3) {
                                video.startup_nudged = true;
                            }
                        }
                    }
                }
                return;
            }
            let Some(context) = WgpuContextHandle::from_window(window) else {
                return;
            };
            let recreate = video.texture.as_ref().is_none_or(|texture| {
                texture.width() != width || texture.height() != height
            });
            if recreate {
                video.texture = Some(context.device().create_texture(&wgpu::TextureDescriptor {
                    label: Some("leafbooru-software-video"),
                    size: wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    // GPUI-ce presents to UNORM swapchain targets and its surface
                    // shader samples raw values (no sRGB decode), which is also
                    // what the dmabuf import path uses. An *Srgb texture would be
                    // decoded by the sampler and render the video too dark.
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING
                        | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                }));
            }
            // Clear before drawing: `render_update` obligated this frame, and
            // a failed draw must not retry on every unrelated animation.
            video.frame_pending = false;
            let work_start = Instant::now();
            if let Err(err) = video.engine.render_sw(width as i32, height as i32, &mut video.buffer) {
                self.status = format!("mpv software render failed: {err}");
                return;
            }
            if video.buffer.len() != width as usize * height as usize * 4 {
                return;
            }
            let first_frame = video.frame_no == 0;
            let texture = video.texture.as_ref().expect("software texture was just created");
            // Single-buffered on purpose: the write is queued on the same
            // device queue GPUI submits on, so a render pass samples either
            // the whole previous frame or the whole new one, never a tear.
            context.queue().write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &video.buffer,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(width * 4),
                    rows_per_image: Some(height),
                },
                wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
            );
            let work_ms = work_start.elapsed().as_secs_f32() * 1000.0;
            video.work_ms = avg_ms(video.work_ms, work_ms);
            video.frame_no += 1;
            video.source = Some(SurfaceSource::Texture {
                texture: Arc::new(texture.clone()) as Arc<dyn Any + Send + Sync>,
                size: gpui::size(
                    gpui::DevicePixels(width as i32),
                    gpui::DevicePixels(height as i32),
                ),
            });
            if first_frame {
                // The frame is on screen; let the audio track start now.
                if let Err(err) = video.engine.set_paused(false) {
                    self.status = err.to_string();
                }
            }
            if video.frame_no % 24 == 0 {
                self.status = format!("software readback · {} frames", video.frame_no);
            }
        }
    }

    fn update_thumbnails(
        &mut self,
        width: f32,
        viewport_height: f32,
        cx: &mut Context<Self>,
    ) {
        let aspects: Vec<f32> = self
            .state
            .posts()
            .iter()
            .map(|post| post.width as f32 / post.height.max(1) as f32)
            .collect();
        if (self.last_width - width).abs() > 0.5
            || self.layout_aspects.len() != aspects.len()
            || self
                .layout_aspects
                .iter()
                .zip(aspects.iter())
                .any(|(old, new)| (old - new).abs() > 0.0001)
        {
            self.layout = waterfall_layout(&aspects, width, MAX_TILE_EXTENT, SPACING);
            self.layout_aspects = aspects;
            self.last_width = width;
        }
        let max_offset = self.scroll.max_offset().y.as_f32().max(0.0);
        let offset = (-self.scroll.offset().y.as_f32()).clamp(0.0, max_offset);
        let visible: Vec<PostId> = self
            .layout
            .tiles
            .iter()
            .filter(|tile| {
                tile.y + tile.height >= offset - 200.0
                    && tile.y <= offset + viewport_height + 200.0
            })
            .filter_map(|tile| self.state.posts().get(tile.index).map(|post| post.id))
            .collect();
        let near_end = self
            .layout
            .tiles
            .iter()
            .any(|tile| tile.index + PREFETCH >= self.layout.tiles.len()
                && tile.y + tile.height >= offset - 200.0
                && tile.y <= offset + viewport_height + 200.0);

        let mut needed = Vec::new();
        let has_urls: HashMap<PostId, bool> = self
            .state
            .posts()
            .iter()
            .map(|post| (post.id, post.has_media_urls()))
            .collect();
        for id in &visible {
            if let Some(position) = self.lru.iter().position(|known| known == id) {
                self.lru.remove(position);
            }
            self.lru.push_back(*id);
            if !has_urls.get(id).copied().unwrap_or(true) {
                self.thumb_no_preview.insert(*id);
                continue;
            }
            if !self.thumb_paths.contains_key(id)
                && !self.thumb_pending.contains(id)
                && !self.thumb_failed.contains(id)
            {
                needed.push(*id);
            }
        }
        if !needed.is_empty() {
            let source = self.state.source();
            for id in needed {
                self.thumb_pending.insert(id);
                let _ = self.thumb_tx.send(ThumbRequest {
                    generation: self.thumb_gen,
                    source: Arc::clone(&source),
                    id,
                });
            }
            self.start_thumb_poll(cx);
        }

        self.visible = visible.into_iter().collect();
        while self.lru.len() > THUMBNAIL_LIMIT {
            if let Some(id) = self.lru.pop_front() {
                if !self.visible.contains(&id) {
                    if let Some(path) = self.thumb_paths.remove(&id) {
                        ImageSource::from(path).remove_asset(cx);
                    }
                    self.thumb_failed.remove(&id);
                    self.thumb_no_preview.remove(&id);
                }
            }
        }
        if near_end && self.page == Page::Grid && self.state.has_more() {
            self.request_more(cx);
        }
    }

    /// Top-center transient feedback, painted above the body and the modal.
    fn toast_banner(&self, top_offset: f32) -> Option<gpui::AnyElement> {
        let toast = self.toast.as_ref()?;
        let (background, border, text) = match toast.kind {
            ToastKind::Success => (rgb(0x173b25), rgb(0x22c55e), rgb(0xd1fae5)),
            ToastKind::Error => (rgb(0x3b1d1d), rgb(0xef4444), rgb(0xfecaca)),
            ToastKind::Info => (rgb(0x2b2b2b), rgb(0x666666), rgb(0xdddddd)),
        };
        let card = div()
            .px_3()
            .py_2()
            .rounded_md()
            .bg(background)
            .border_1()
            .border_color(border)
            .text_sm()
            .text_color(text)
            .child(toast.text.clone());
        let card: gpui::AnyElement = if self.toast_leaving {
            card.with_animation(
                ("toast-exit", self.toast_gen),
                Animation::new(millis(150)).with_easing(ease_out_quint()),
                |card, delta| card.opacity(1.0 - delta),
            )
            .into_any_element()
        } else {
            card.with_animation(
                ("toast-enter", self.toast_gen),
                Animation::new(millis(180)).with_easing(ease_out_quint()),
                |card, delta| card.opacity(delta).mt(px(-6.0 * (1.0 - delta))),
            )
            .into_any_element()
        };
        Some(
            div()
                .id("toast")
                .absolute()
                .top(px(64.0 + top_offset))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(card)
                .into_any_element(),
        )
    }

    fn settings_modal(
        &mut self,
        viewport_width: f32,
        viewport_height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        // The modal is mounted outside the safe-area padding so its scrim can
        // cover the status-bar band. The card re-applies the same insets here,
        // so it stays centred inside the safe area and above the keyboard.
        let (top, bottom, left, right) = window_safe_area(window);
        let usable_width = (viewport_width - left - right).max(160.0);
        let usable_height = (viewport_height - top - bottom).max(160.0);
        let card_width = (usable_width - 32.0).min(560.0).max(160.0);
        let card_max_height = (usable_height * 0.8).max(200.0);

        let header = div()
            .flex_none()
            .flex()
            .items_start()
            .justify_between()
            .gap_3()
            .px_5()
            .pt_4()
            .pb_3()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_xl()
                            .font_weight(gpui::FontWeight::BOLD)
                            .child("Settings"),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(0x999999))
                            .child("Choose a source and sign in — changes save automatically."),
                    ),
            )
            .child(
                div()
                    .id("settings-close")
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .bg(rgb(0x333333))
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(0x4a4a4a)))
                    .transitions(|transitions| transitions.bg(millis(120)))
                    .active(|style| style.opacity(0.85))
                    .child("Close")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_settings(window, cx);
                    })),
            );

        let mut source_section = div().flex().flex_col().gap_2().child(
            div()
                .text_xs()
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(rgb(0x8a8a8a))
                .child("SOURCE"),
        );
        for choice in [
            SourceChoice::Fixture,
            SourceChoice::Gelbooru,
            SourceChoice::Sankaku,
        ] {
            let selected = self.source_choice == choice;
            source_section = source_section.child(
                div()
                    .id(format!("source-card-{}", choice.label()))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .bg(if selected { rgb(0x1b2c45) } else { rgb(0x262626) })
                    .border_1()
                    .border_color(if selected { rgb(0x3b82f6) } else { rgb(0x3a3a3a) })
                    .cursor_pointer()
                    .hover(move |style| {
                        if selected {
                            style
                        } else {
                            style.bg(rgb(0x2f2f2f))
                        }
                    })
                    .transitions(|transitions| {
                        transitions.bg(millis(160)).border_color(millis(160))
                    })
                    .active(|style| style.opacity(0.85))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::BOLD)
                            .child(choice.label()),
                    )
                    .child(
                        div()
                            .id(format!("source-desc-{}", choice.label()))
                            .text_xs()
                            .text_color(if selected { rgb(0xbfdbfe) } else { rgb(0x999999) })
                            .transitions(|transitions| transitions.text_color(millis(160)))
                            .child(choice.description()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.source_choice != choice {
                            this.switch_source(choice, cx);
                        }
                    })),
            );
        }

        let signing_in = self.signing_in;
        let signed_in = self
            .http
            .as_ref()
            .is_some_and(|http| http.is_authenticated());
        let state_text = if self.signing_in {
            let dots = self
                .signing_started
                .map(|started| (started.elapsed().as_millis() / 300 % 4) as usize)
                .unwrap_or(0);
            format!("Signing in{}", ".".repeat(dots + 1))
        } else if signed_in {
            "Signed in".to_owned()
        } else {
            "Not signed in".to_owned()
        };
        let state_color = if self.signing_in {
            rgb(0x60a5fa)
        } else if signed_in {
            rgb(0x4ade80)
        } else {
            rgb(0x999999)
        };

        let mut state_line = div()
            .flex()
            .items_center()
            .gap_1()
            .text_sm()
            .text_color(state_color);
        if self.signing_in {
            state_line = state_line.child(spinner("spinner-settings-auth", 12.0, rgb(0x60a5fa)));
        }
        let state_line = state_line.child(state_text);

        let actions = div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_end()
            .gap_2()
            .child(state_line)
            .child(
                div()
                    .id("sign-in")
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .bg(if self.signing_in {
                        rgb(0x2f4a33)
                    } else {
                        rgb(0x2563eb)
                    })
                    .cursor_pointer()
                    .hover(move |style| {
                        if signing_in {
                            style.bg(rgb(0x3d5f43))
                        } else {
                            style.bg(rgb(0x3b82f6))
                        }
                    })
                    .transitions(|transitions| transitions.bg(millis(120)))
                    .active(|style| style.opacity(0.85))
                    .child(if self.signing_in {
                        "Signing in…"
                    } else {
                        "Sign in"
                    })
                    .on_click(cx.listener(|this, _, _, cx| this.sign_in(cx))),
            )
            .child(
                div()
                    .id("sign-out")
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .bg(rgb(0x7f2f2f))
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(0x9f3f3f)))
                    .transitions(|transitions| transitions.bg(millis(120)))
                    .active(|style| style.opacity(0.85))
                    .child("Sign out")
                    .on_click(cx.listener(|this, _, _, cx| this.sign_out(cx))),
            );

        let mut account_section = div().flex().flex_col().gap_3().child(
            div()
                .text_xs()
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(rgb(0x8a8a8a))
                .child("ACCOUNT"),
        );

        match self.source_choice {
            SourceChoice::Fixture => {
                account_section = account_section.child(
                    div()
                        .text_sm()
                        .text_color(rgb(0x999999))
                        .child("Fixtures are generated offline; no account is needed."),
                );
            }
            SourceChoice::Gelbooru => {
                let key_field = self.key.view(window, cx);
                let paste_hint = self.paste_hint.as_ref().map(|hint| {
                    div()
                        .text_xs()
                        .text_color(if hint.success {
                            rgb(0x4ade80)
                        } else {
                            rgb(0xa3a3a3)
                        })
                        .child(hint.text.clone())
                });
                account_section = account_section
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(0xa3a3a3))
                                    .child("Paste API link"),
                            )
                            .child(
                                text_input("gelbooru-paste")
                                    .state(self.paste.downgrade())
                                    .placeholder("Paste API URL or &api_key=…&user_id=…")
                                    .placeholder_color(rgb(0x888888))
                                    .caret_color(gpui::rgb_to_hsla(rgb(0xdddddd)))
                                    .caret_blink_interval_500ms()
                                    .w_full()
                                    .h(px(32.0))
                                    .min_h_auto()
                                    .max_h_auto()
                                    .whitespace_nowrap()
                                    .px_2()
                                    .rounded_md()
                                    .bg(rgb(0x2a2a2a))
                                    .border_1()
                                    .border_color(rgb(0x555555)),
                            )
                            .children(paste_hint),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(0xa3a3a3))
                                    .child("User ID"),
                            )
                            .child(
                                text_input("user")
                                    .state(self.user.downgrade())
                                    .placeholder("User ID (numbers)")
                                    .placeholder_color(rgb(0x888888))
                                    .caret_color(gpui::rgb_to_hsla(rgb(0xdddddd)))
                                    .caret_blink_interval_500ms()
                                    .w_full()
                                    .h(px(32.0))
                                    .min_h_auto()
                                    .max_h_auto()
                                    .whitespace_nowrap()
                                    .px_2()
                                    .rounded_md()
                                    .bg(rgb(0x2a2a2a))
                                    .border_1()
                                    .border_color(rgb(0x555555)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(0xa3a3a3))
                                    .child("API key"),
                            )
                            .child(
                                div()
                                    .id("key-field")
                                    .w_full()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        window.focus(&this.key.focus, cx);
                                    }))
                                    .child(key_field),
                            ),
                    )
                    .child(actions);
            }
            SourceChoice::Sankaku => {
                let key_field = self.key.view(window, cx);
                account_section = account_section
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(0xa3a3a3))
                                    .child("Username or email"),
                            )
                            .child(
                                text_input("user")
                                    .state(self.user.downgrade())
                                    .placeholder("username or email")
                                    .placeholder_color(rgb(0x888888))
                                    .caret_color(gpui::rgb_to_hsla(rgb(0xdddddd)))
                                    .caret_blink_interval_500ms()
                                    .w_full()
                                    .h(px(32.0))
                                    .min_h_auto()
                                    .max_h_auto()
                                    .whitespace_nowrap()
                                    .px_2()
                                    .rounded_md()
                                    .bg(rgb(0x2a2a2a))
                                    .border_1()
                                    .border_color(rgb(0x555555)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(0xa3a3a3))
                                    .child("Password"),
                            )
                            .child(
                                div()
                                    .id("key-field")
                                    .w_full()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        window.focus(&this.key.focus, cx);
                                    }))
                                    .child(key_field),
                            ),
                    )
                    .child(actions);
            }
        }

        let perf_enabled = self.settings.perf_hud;
        let diagnostics_section = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_xs()
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(rgb(0x8a8a8a))
                    .child("DIAGNOSTICS"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .bg(rgb(0x262626))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(div().text_sm().child("Performance overlay"))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(0x999999))
                                    .child(
                                        "UI frame rate, video mode and per-frame work, media queue.",
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("perf-toggle")
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .bg(if perf_enabled {
                                rgb(0x2563eb)
                            } else {
                                rgb(0x3a3a3a)
                            })
                            .cursor_pointer()
                            .hover(|style| style.bg(rgb(0x4a4a4a)))
                            .transitions(|transitions| transitions.bg(millis(120)))
                            .child(if perf_enabled { "On" } else { "Off" })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.settings.perf_hud = !this.settings.perf_hud;
                                this.persist_settings(cx);
                                if this.settings.perf_hud {
                                    this.start_perf_timer(cx);
                                }
                                cx.notify();
                            })),
                    ),
            );

        let content = div()
            .id("settings-content")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            // Content scrolls under the card header and footer.
            .overflow_fade(vertical_overflow_fade(10.0, 10.0))
            .track_scroll(&self.settings_scroll)
            .flex()
            .flex_col()
            .gap_4()
            .px_5()
            .pb_4()
            .child(source_section)
            .child(account_section)
            .child(diagnostics_section);

        let footer = div()
            .flex_none()
            .px_5()
            .py_3()
            .border_t(px(1.0))
            .border_color(rgb(0x333333))
            .text_xs()
            .text_color(rgb(0x888888))
            .child(format!(
                "Settings file: {} · credentials are stored privately (0600)",
                config_path().display()
            ));

        let card = div()
            .id("settings-card")
            .flex()
            .flex_col()
            .w(px(card_width))
            .max_h(px(card_max_height))
            .rounded_lg()
            .bg(rgb(0x1e1e1e))
            .border_1()
            .border_color(rgb(0x3f3f3f))
            .overflow_hidden()
            .on_click(cx.listener(|_, _, _, cx| cx.stop_propagation()))
            .child(header)
            .child(content)
            .child(footer)
            .with_animation(
                ("settings-card", self.settings_gen),
                Animation::new(millis(170)).with_easing(ease_out_quint()),
                |card, delta| {
                    // GPUI divs have no scale transform, so the entrance is a
                    // short fade plus an 8 px rise instead of a scale.
                    card.opacity(delta).mt(px(8.0 * (1.0 - delta)))
                },
            );

        div()
            .id("settings-backdrop")
            .absolute()
            .inset_0()
            // Full-screen blocker: hitboxes behind it (the grid's scroller,
            // tiles, detail media) are neither hovered nor scrollable. Without
            // this, touch pans/scrolls reached the grid through the modal.
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            // Position the card inside the safe area while the scrim's own
            // background still covers the full window.
            .pt(px(top))
            .pb(px(bottom))
            .pl(px(left))
            .pr(px(right))
            .bg(rgba(0x0000008c))
            .on_click(cx.listener(|this, _, window, cx| {
                this.close_settings(window, cx);
            }))
            .child(card)
            .with_animation(
                ("settings-backdrop", self.settings_gen),
                Animation::new(millis(170)).with_easing(ease_out_quint()),
                |backdrop, delta| backdrop.bg(rgba((0x8c as f32 * delta) as u32)),
            )
            .into_any_element()
    }

    fn record_perf_render(&mut self) {
        let now = Instant::now();
        let dt = now.duration_since(self.perf_last_render).as_secs_f32();
        self.perf_last_render = now;
        self.perf_frames = self.perf_frames.saturating_add(1);
        if dt > 0.0 {
            let ms = dt * 1000.0;
            self.perf_frame_ms = if self.perf_frame_ms <= 0.0 {
                ms
            } else {
                self.perf_frame_ms * 0.9 + ms * 0.1
            };
        }
    }

    fn sample_perf_window(&mut self) {
        let now = Instant::now();
        let dt = now.duration_since(self.perf_window_start).as_secs_f32();
        if dt > 0.0 {
            self.perf_ui_fps = self.perf_frames as f32 / dt;
            #[cfg(not(target_os = "android"))]
            {
                let frames = self.video.as_ref().map(|video| video.frame_no).unwrap_or(0);
                let delta = frames.saturating_sub(self.perf_video_frames_seen);
                self.perf_video_fps = if self.video.is_some() {
                    delta as f32 / dt
                } else {
                    0.0
                };
                self.perf_video_frames_seen = frames;
            }
            #[cfg(target_os = "android")]
            {
                self.perf_video_fps = 0.0;
                self.perf_video_frames_seen = 0;
            }
        }
        self.perf_frames = 0;
        self.perf_window_start = now;
    }

    fn start_perf_timer(&mut self, cx: &mut Context<Self>) {
        if self.perf_timer_active {
            return;
        }
        self.perf_timer_active = true;
        self.perf_timer = Some(cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(500))
                        .await;
                    let keep = this
                        .update(cx, |this, cx| {
                            if !this.settings.perf_hud {
                                this.perf_timer_active = false;
                                return false;
                            }
                            this.sample_perf_window();
                            cx.notify();
                            true
                        })
                        .unwrap_or(false);
                    if !keep {
                        break;
                    }
                }
            },
        ));
    }

    fn perf_hud(&self) -> Option<gpui::AnyElement> {
        if !self.settings.perf_hud {
            return None;
        }
        let mut lines = vec![if self.perf_ui_fps < 3.0 {
            format!("UI idle · last {:.1} ms", self.perf_frame_ms)
        } else {
            format!("UI {:.0} fps · {:.1} ms", self.perf_ui_fps, self.perf_frame_ms)
        }];
        #[cfg(not(target_os = "android"))]
        if let Some(video) = &self.video {
            let mode = match video.mode {
                VideoMode::Export => "GPU",
                VideoMode::Software => "SW",
            };
            let source_fps = video
                .engine
                .get_property::<f64>("container-fps")
                .ok()
                .filter(|fps| fps.is_finite() && *fps > 0.0);
            let source = source_fps
                .map(|fps| format!(" · src {fps:.2} fps"))
                .unwrap_or_default();
            lines.push(format!(
                "VIDEO {:.1} fps{source} · {mode} {}×{} · {:.1} ms · {} f · {} upd",
                self.perf_video_fps,
                video.size.0,
                video.size.1,
                video.work_ms,
                video.frame_no,
                video.update_hits
            ));
        }
        lines.push(format!(
            "MEDIA {} tiles · {} thumbs pending · paging {}",
            self.visible.len(),
            self.thumb_pending.len(),
            if self.more_loading { "yes" } else { "no" }
        ));
        let top = if self.page == Page::Detail { 8.0 } else { 56.0 };
        Some(
            div()
                .id("perf-hud")
                .absolute()
                .top(px(top))
                .right(px(8.0))
                .px_2()
                .py_1()
                .rounded_md()
                .bg(rgba(0x000000cc))
                .text_xs()
                .text_color(rgb(0x9ae6b4))
                .flex()
                .flex_col()
                .gap_1()
                .children(lines)
                .into_any_element(),
        )
    }

    fn render_root(&mut self, window: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        #[cfg(target_os = "android")]
        {
            static LOGGED: std::sync::atomic::AtomicBool =
                std::sync::atomic::AtomicBool::new(false);
            if !LOGGED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                log::info!(
                    "android viewport={:?} scale={}",
                    window.viewport_size(),
                    window.scale_factor()
                );
            }
        }
        self.record_perf_render();
        let available = window.viewport_size();
        let window_width = available.width.as_f32();
        let window_height = available.height.as_f32();
        let width = (window_width - 24.0).max(120.0);
        let viewport_height = (window_height - 120.0).max(120.0);
        let detail_mode = self.page == Page::Detail;
        if !detail_mode {
            self.update_thumbnails(width, viewport_height, cx);
        }
        #[cfg(not(target_os = "android"))]
        self.poll_video(window, cx);

        #[cfg(target_os = "linux")]
        let client_decorations =
            matches!(window.window_decorations(), gpui::Decorations::Client { .. });

        let top = if detail_mode {
            None
        } else {
            #[allow(unused_mut)]
            let mut top_row = div()
                    .id("top")
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .bg(rgb(0x1b1b1b))
                    .child(div().text_xl().font_weight(gpui::FontWeight::BOLD).child("Leafbooru"))
                    .child(
                        text_input("query")
                            .state(self.query.downgrade())
                            .placeholder("Search tags…")
                            .placeholder_color(rgb(0x888888))
                            .caret_color(gpui::rgb_to_hsla(rgb(0xdddddd)))
                            .caret_blink_interval_500ms()
                            .w(px(360.0))
                            .h(px(30.0))
                            .min_h_auto()
                            .max_h_auto()
                            .whitespace_nowrap()
                            .px_2()
                            .rounded_md()
                            .bg(rgb(0x2a2a2a))
                            .border_1()
                            .border_color(rgb(0x555555)),
                    )
                    .child(
                        div()
                            .id("search-button")
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .bg(rgb(0x2563eb))
                            .cursor_pointer()
                            .hover(|style| style.bg(rgb(0x3b82f6)))
                            .transitions(|transitions| transitions.bg(millis(120)))
                            .active(|style| style.opacity(0.85))
                            .child("Search")
                            .on_click(cx.listener(|this, _, _, cx| this.do_search(cx))),
                    )
                    .child({
                        let source = self.source_choice.label();
                        let (text, color) = match self.source_choice {
                            SourceChoice::Fixture => {
                                (format!("{source} · offline"), rgb(0x888888))
                            }
                            _ if self.signing_in => {
                                (format!("{source} · signing in…"), rgb(0x60a5fa))
                            }
                            _ if self
                                .http
                                .as_ref()
                                .is_some_and(|http| http.is_authenticated()) =>
                            {
                                (format!("{source} · signed in"), rgb(0x4ade80))
                            }
                            _ => (format!("{source} · not signed in"), rgb(0xf59e0b)),
                        };
                        div()
                            .id("source-badge")
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .bg(rgb(0x2a2a2a))
                            .text_sm()
                            .text_color(color)
                            .cursor_pointer()
                            .hover(|style| style.bg(rgb(0x3a3a3a)))
                            .transitions(|transitions| {
                                transitions.bg(millis(120)).text_color(millis(200))
                            })
                            .active(|style| style.opacity(0.85))
                            .child(text)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.settings_open = true;
                                this.settings_gen = this.settings_gen.wrapping_add(1);
                                // Back must work while the modal is open even
                                // though it has no focused text field yet.
                                window.focus(&this.back_focus, cx);
                                cx.notify();
                            }))
                    })
                    .child(
                        div()
                            .id("settings-toggle")
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .bg(rgb(0x333333))
                            .cursor_pointer()
                            .hover(|style| style.bg(rgb(0x4a4a4a)))
                            .transitions(|transitions| transitions.bg(millis(120)))
                            .active(|style| style.opacity(0.85))
                            .child("Settings")
                            .on_click(cx.listener(|this, _, window, cx| {
                                if this.settings_open {
                                    this.close_settings(window, cx);
                                } else {
                                    this.settings_open = true;
                                    this.settings_gen = this.settings_gen.wrapping_add(1);
                                    this.settings_scroll
                                        .set_offset(gpui::point(px(0.0), px(0.0)));
                                    // Keep Back reachable with the modal open.
                                    window.focus(&this.back_focus, cx);
                                    cx.notify();
                                }
                            })),
                    );
            // Android portrait is ~508 logical px: title + 360 px search
            // field + Search + source badge + Settings cannot share one line.
            // Wrapping moves Search/badge/Settings onto a second row so every
            // control stays reachable; desktop keeps the single row.
            #[cfg(target_os = "android")]
            {
                top_row = top_row.flex_wrap();
            }
            #[cfg(target_os = "linux")]
            if client_decorations {
                top_row = top_row
                    .child(
                        div()
                            .id("titlebar-drag")
                            .flex_1()
                            .min_w(px(32.0))
                            .h(px(32.0))
                            .on_mouse_down(gpui::MouseButton::Left, cx.listener(
                                |this, event: &gpui::MouseDownEvent, window, cx| {
                                    if event.click_count >= 2 {
                                        // Double-click toggles maximize/restore. It must not
                                        // race an interactive move started by the first press.
                                        this.titlebar_press = None;
                                        window.zoom_window();
                                        window.refresh();
                                    } else {
                                        this.titlebar_press = Some(event.position);
                                    }
                                    cx.notify();
                                },
                            ))
                            .on_mouse_move(cx.listener(
                                |this, event: &gpui::MouseMoveEvent, window, _cx| {
                                let Some(origin) = this.titlebar_press else {
                                    return;
                                };
                                let dx = (event.position.x - origin.x).as_f32();
                                let dy = (event.position.y - origin.y).as_f32();
                                // ~4 px of slop separates a click from a drag. Below it the
                                // press stays a click (so a double-click can maximize);
                                // above it the compositor takes over the move as usual.
                                if dx * dx + dy * dy >= 16.0 {
                                    this.titlebar_press = None;
                                    window.start_window_move();
                                }
                            }))
                            .on_mouse_up(gpui::MouseButton::Left, cx.listener(
                                |this, _: &gpui::MouseUpEvent, _, _| {
                                    this.titlebar_press = None;
                                },
                            )),
                    )
                    .child(window_controls(window));
            }
            Some(top_row.into_any_element())
        };

        let status_is_error = status_has_error(&self.status);
        let status_bar = if detail_mode {
            None
        } else {
            Some(
                div()
                    .id("status-bar")
                    .w_full()
                    .px_3()
                    .py_1()
                    .bg(rgb(0x181818))
                    .text_sm()
                    .text_color(if status_is_error {
                        rgb(0xf87171)
                    } else {
                        rgb(0xaaaaaa)
                    })
                    .child(self.status.clone())
                    .into_any_element(),
            )
        };

        let body = if detail_mode {
            self.detail_view(window, window_width, window_height, cx)
        } else {
            self.grid_view(width, viewport_height, window, cx)
        };
        // Invisible 4-6 px hit strips along the client-decorated edges. They sit
        // above the body but below window-level overlays (settings/toast) so
        // clicking a modal control near the window border still reaches it.
        #[cfg(target_os = "linux")]
        let resize_edges = resize_edge_zones(window);
        #[cfg(not(target_os = "linux"))]
        let resize_edges: Option<gpui::AnyElement> = None;
        let progress_bar = (!detail_mode && (self.searching || self.more_loading))
            .then(|| grid_progress_bar(cx.reduce_motion()));

        let root = div()
            .id("root")
            .relative()
            .flex()
            .flex_col()
            .size_full();
        // Android folds the page background into the swapchain clear; painting
        // it here too is a full-screen SDF quad (~2.6 Mpx of overdraw).
        #[cfg(not(target_os = "android"))]
        let root = root.bg(if detail_mode {
            rgb(0x000000)
        } else {
            rgb(0x141414)
        });
        let mut root = root.text_color(rgb(0xdddddd))
            // Keep a real focus target on the root so Escape/Back and the
            // Back action are on the focus dispatch path when no field is
            // focused.
            .track_focus(&self.back_focus)
            .on_key_down(cx.listener(Self::handle_key_down))
            // Escape/Back also runs as a real action so it fires when the
            // root key listener is not on the focus dispatch path. The global
            // fallback in `Root::new` covers the no-focus case.
            .on_action(cx.listener(Self::handle_back_action))
            // Enter must win over the text input's own handler (the Android
            // IME consumes it before the bubble phase). Escape/Back is handled
            // by the shared `handle_back` path above.
            .capture_key_down(cx.listener(Self::handle_capture_key_down));

        if detail_mode {
            root = root.child(body);
        } else {
            root = root
                .children(top)
                .children(status_bar)
                .children(progress_bar)
                .child(body);
        }
        if let Some(hud) = self.perf_hud() {
            root = root.child(hud);
        }
        if let Some(edges) = resize_edges {
            root = root.child(edges);
        }
        root.into_any_element()
    }

    /// Capture-phase Enter submit for the grid search box.
    ///
    /// The Android soft keyboard routes Enter into the focused text input,
    /// whose own key handler consumes it before the root's bubble-phase
    /// listener sees it. Capturing at the root runs first: it submits the
    /// search and stops propagation so the input cannot insert anything.
    /// Escape (Android Back) is left to `handle_key_down`.
    fn handle_capture_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key != "enter"
            || self.page != Page::Grid
            || self.settings_open
        {
            return;
        }
        if self
            .query
            .read(cx)
            .focus_handle(cx)
            .contains_focused(window, cx)
        {
            self.do_search(cx);
            cx.stop_propagation();
        }
    }

    /// Escape/Android Back, shared by the key listener and the `Back` action.
    ///
    /// Settings first, then the detail sheet, then leaving the detail page.
    /// This is the single implementation so the action path and the plain key
    /// path can never drift; each key press reaches exactly one of them
    /// (actions stop key propagation when they are handled).
    fn handle_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_open {
            self.close_settings(window, cx);
        } else if self.page == Page::Detail {
            // First Back dismisses the open details sheet; a second one leaves
            // the detail page. Keep the root focused after either so the next
            // Back still has a dispatch target.
            if self.sheet_open
                || self
                    .sheet_visible_until
                    .is_some_and(|until| Instant::now() < until)
            {
                self.set_sheet_open(false, cx);
            } else {
                self.close_detail(window, cx);
            }
            window.focus(&self.back_focus, cx);
        }
    }

    /// Window-action handler for the `Back` action bound to Escape.
    fn handle_back_action(
        &mut self,
        _: &Back,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.handle_back(window, cx);
    }

    /// Keyboard navigation shared by the grid and the fullscreen detail page.
    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        if key == "escape" {
            self.handle_back(window, cx);
            return;
        }
        if self.page == Page::Detail {
            // The detail page is fullscreen and renders no text fields (the
            // grid search box is gone), so navigation keys are unambiguous.
            match key {
                "d" => {
                    let open = self.sheet_open;
                    self.set_sheet_open(!open, cx);
                    return;
                }
                "left" => {
                    if let Some(index) = self.detail {
                        if index > 0 {
                            self.select_detail(index - 1, cx);
                            window.focus(&self.back_focus, cx);
                        }
                    }
                    return;
                }
                "right" => {
                    if let Some(index) = self.detail {
                        if index + 1 < self.state.post_count() {
                            self.select_detail(index + 1, cx);
                            window.focus(&self.back_focus, cx);
                        }
                    }
                    return;
                }
                _ => {}
            }
            if key == "enter" {
                // No search field exists on the detail page; ignore Enter so a
                // stale focus handle cannot re-run the previous search.
                return;
            }
        }
        if key != "enter" {
            let select = event.keystroke.modifiers.shift;
            // Alt is the readline/emacs word-motion modifier; treat it like
            // Ctrl in the hand-rolled masked field so alt+arrow and
            // alt+backspace match the crate's text inputs.
            let control = event.keystroke.modifiers.control || event.keystroke.modifiers.alt;
            if let Some(field) = self.active_field_mut(window) {
                let mut mutated = false;
                if control {
                    match key {
                        "a" => {
                            field.anchor = 0;
                            field.cursor = field.text.len();
                        }
                        "c" => {
                            let text = if field.selected_range().is_empty() {
                                field.text.clone()
                            } else {
                                field.selected_text()
                            };
                            if !text.is_empty() {
                                cx.write_to_clipboard(ClipboardItem::new_string(text));
                            }
                        }
                        "x" => {
                            let text = field.selected_text();
                            if !text.is_empty() {
                                cx.write_to_clipboard(ClipboardItem::new_string(text));
                                field.delete_selection();
                                mutated = true;
                            }
                        }
                        "v" => {
                            if let Some(item) = cx.read_from_clipboard() {
                                if let Some(text) = item.text() {
                                    field.insert(&text);
                                    mutated = true;
                                }
                            }
                        }
                        "left" => field.move_word(-1, select),
                        "right" => field.move_word(1, select),
                        "backspace" => {
                            field.delete_word_back();
                            mutated = true;
                        }
                        "delete" => {
                            field.delete_word_forward();
                            mutated = true;
                        }
                        "home" | "end" => {
                            field.cursor = if key == "home" { 0 } else { field.text.len() };
                            if !select {
                                field.anchor = field.cursor;
                            }
                        }
                        _ => return,
                    }
                } else {
                    match key {
                        "backspace" => {
                            field.backspace();
                            mutated = true;
                        }
                        "delete" => {
                            field.delete_forward();
                            mutated = true;
                        }
                        "left" => field.move_cursor(-1, select),
                        "right" => field.move_cursor(1, select),
                        "home" => {
                            field.cursor = 0;
                            if !select {
                                field.anchor = 0;
                            }
                        }
                        "end" => {
                            field.cursor = field.text.len();
                            if !select {
                                field.anchor = field.cursor;
                            }
                        }
                        _ => return,
                    }
                }
                cx.notify();
                if mutated {
                    self.schedule_save(cx);
                }
            }
            return;
        }
        if self
            .query
            .read(cx)
            .focus_handle(cx)
            .contains_focused(window, cx)
        {
            self.do_search(cx);
        } else if self
            .user
            .read(cx)
            .focus_handle(cx)
            .contains_focused(window, cx)
            || self
                .paste
                .read(cx)
                .focus_handle(cx)
                .contains_focused(window, cx)
            || self.key.focus.contains_focused(window, cx)
        {
            self.sign_in(cx);
        }
    }

    fn grid_view(
        &mut self,
        width: f32,
        viewport_height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        if self.state.post_count() == 0 {
            if self.searching {
                return div()
                    .id("empty-grid")
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .size_full()
                    .text_color(rgb(0xaaaaaa))
                    .child(spinner("spinner-grid-search", 22.0, rgb(0x3b82f6)))
                    .child("Searching…")
                    .into_any_element();
            }
            let message = format!(
                "No posts · {} · “{}”",
                self.source_choice.label(),
                self.state.query()
            );
            return div()
                .id("empty-grid")
                .flex()
                .items_center()
                .justify_center()
                .size_full()
                .text_color(rgb(0xaaaaaa))
                .child(message)
                .into_any_element();
        }
        let show_overlays = tile_overlays_enabled();
        if show_overlays {
            for post in self.state.posts() {
                if self.visible.contains(&post.id) {
                    self.tile_overlays
                        .entry(post.id)
                        .or_insert_with(|| Arc::new(tile_overlay_data(post, window)));
                }
            }
        }
        let tiles: Vec<gpui::AnyElement> = self
            .layout
            .tiles
            .iter()
            .filter_map(|tile| {
                let index = tile.index;
                let column = tile.column;
                let y = tile.y;
                let height = tile.height;
                let tile_width = self.layout.tile_width;
                let post = self.state.posts().get(index)?;
                let id = post.id;
                let source_id = post.source_id.clone();
                if !self.visible.contains(&id) {
                    return None;
                }
                let x = column as f32 * (tile_width + SPACING);
                let image: gpui::AnyElement = if let Some(path) = self.thumb_paths.get(&id) {
                    // Deliberately no id: grid previews stay static even if a
                    // preview happens to be animated. Animated Img elements
                    // request a frame on every layout pass, which would force
                    // the whole grid to re-render forever.
                    let image = img(path.clone())
                        .size_full()
                        .object_fit(ObjectFit::Cover)
                        .with_loading(|| {
                            div()
                                .size_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child("Loading…")
                                .into_any_element()
                        })
                        .with_fallback({
                            let source_id = source_id.clone();
                            move || {
                                div()
                                    .size_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(format!("Image unavailable · post {source_id}"))
                                    .into_any_element()
                            }
                        });
                    // Element opacity allocates a viewport-sized offscreen
                    // layer in gpui-ce, so Android shows the thumbnail
                    // immediately instead of fading it in.
                    #[cfg(target_os = "android")]
                    {
                        image.into_any_element()
                    }
                    #[cfg(not(target_os = "android"))]
                    {
                        image
                            .with_animation(
                                ("thumb-in", id),
                                Animation::new(millis(150)).with_easing(ease_out_quint()),
                                |image, delta| image.opacity(delta),
                            )
                            .into_any_element()
                    }
                } else if self.thumb_no_preview.contains(&id) {
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_sm()
                        .text_color(rgb(0x888888))
                        .child("No preview")
                        .into_any_element()
                } else if self.thumb_failed.contains(&id) {
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(format!("Image unavailable · post {source_id}"))
                        .into_any_element()
                } else {
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_sm()
                        .text_color(rgb(0x888888))
                        .child("Loading…")
                        .into_any_element()
                };
                let debug_label = debug_tiles_enabled().then(|| {
                    div()
                        .id(format!("tile-label-{id}"))
                        .absolute()
                        .top(px(2.0))
                        .left(px(2.0))
                        .px_1()
                        .rounded_sm()
                        .bg(rgba(0x000000cc))
                        .text_xs()
                        .child(format!("{index}:{source_id}"))
                        .into_any_element()
                });
                // Flutter-style overlays: chips along the top, tag badges along
                // the bottom. Canvas paint reuses pre-shaped lines, so the
                // per-frame overlay cost is quads and glyphs, not text layout.
                let overlay = if show_overlays {
                    self.tile_overlays.get(&id).cloned().map(|data| {
                        div()
                            .id(format!("tile-overlay-{id}"))
                            .absolute()
                            .inset_0()
                            .child(
                                canvas(
                                    move |_bounds, _window, _cx| (),
                                    move |bounds, (), window, cx| {
                                        paint_tile_overlay(&data, bounds, window, cx);
                                    },
                                )
                                .absolute()
                                .inset_0(),
                            )
                            .into_any_element()
                    })
                } else {
                    None
                };
                let tile = div()
                        .id(format!("tile-{id}"))
                        .absolute()
                        .left(px(x))
                        .top(px(y))
                        .w(px(tile_width))
                        .h(px(height))
                        .overflow_hidden()
                        .rounded_sm();
                // Android: the tile background underneath a full-bleed image
                // is pure overdraw (it costs a full extra solid fill per
                // tile). The clear colour shows through any gaps.
                #[cfg(not(target_os = "android"))]
                let tile = tile.bg(rgb(0x2b2b2b));
                Some(
                    tile
                        .border_2()
                        .border_color(rgba(0x00000000))
                        .cursor_pointer()
                        .hover(|style| style.border_color(rgb(0x6ea8ff)))
                        // The click layer is a transparent overlay, so dim the
                        // tile itself for press feedback; hit-testing reports
                        // the tile as hovered while its overlay is pressed.
                        .active(|style| style.opacity(0.85))
                        .child(image)
                        .children(overlay)
                        .children(debug_label)
                        .child(
                            div()
                                .id(format!("tile-hit-{id}"))
                                .absolute()
                                .inset_0()
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.select_detail(index, cx);
                                    this.page = Page::Detail;
                                    // The tile click moved input off the grid;
                                    // keep the root focus target so Back and
                                    // the detail navigation keys work.
                                    window.focus(&this.back_focus, cx);
                                    cx.notify();
                                })),
                        )
                        .into_any_element(),
                )
            })
            .collect();
        let footer_height = 34.0;
        let footer_text = if self.more_loading {
            "Loading more…".to_owned()
        } else if self.guest_capped {
            "Guest limit · 200 posts · Sign in".to_owned()
        } else if self.more_error.is_some() {
            "Could not load more · Retry".to_owned()
        } else if self.state.has_more() {
            "Scroll for more".to_owned()
        } else {
            format!("End of results · {} posts", self.state.post_count())
        };
        let footer_action = self.guest_capped || self.more_error.is_some();
        let footer_content: gpui::AnyElement = if self.more_loading {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(spinner("spinner-grid-more", 12.0, rgb(0x888888)))
                .child(footer_text)
                .into_any_element()
        } else {
            footer_text.into_any_element()
        };
        let mut footer = div()
            .id("grid-footer")
            .absolute()
            .top(px(self.layout.content_height + 10.0))
            .left_0()
            .w(px(width))
            .h(px(footer_height))
            .flex()
            .items_center()
            .justify_center()
            .text_sm()
            .text_color(if self.more_error.is_some() || self.guest_capped {
                rgb(0xf87171)
            } else {
                rgb(0x888888)
            })
            .child(footer_content);
        if footer_action {
            footer = footer
                .cursor_pointer()
                .hover(|style| style.text_color(rgb(0xdddddd)))
                .on_click(cx.listener(|this, _, window, cx| {
                    if this.guest_capped {
                        this.settings_open = true;
                        this.settings_gen = this.settings_gen.wrapping_add(1);
                        this.settings_scroll
                            .set_offset(gpui::point(px(0.0), px(0.0)));
                        // Keep Back reachable with the modal open.
                        window.focus(&this.back_focus, cx);
                    } else {
                        this.more_error = None;
                        this.request_more(cx);
                    }
                    cx.notify();
                }));
        }
        let footer = footer.into_any_element();
        let content_height =
            (self.layout.content_height + footer_height + 20.0).max(viewport_height);
        let mut children = Vec::with_capacity(tiles.len() + 3);
        children.push(
            div()
                .id("grid-spacer")
                .w(px(width))
                .h(px(content_height))
                .into_any_element(),
        );
        children.extend(tiles);
        children.push(footer);
        div()
            .id("grid")
            .relative()
            .w_full()
            .h_full()
            .overflow_y_scroll()
            .overflow_fade(vertical_overflow_fade(0.0, 10.0))
            .track_scroll(&self.scroll)
            .children(children)
            .into_any_element()
    }

    fn detail_post_id(&self) -> Option<PostId> {
        self.detail
            .and_then(|index| self.state.posts().get(index))
            .map(|post| post.id)
    }

    /// Drop all full-media bookkeeping for the previous detail post. Dropping
    /// the receiver makes any in-flight worker result unroutable, and the
    /// generation bump rejects results that were already queued.
    fn reset_detail_media(&mut self) {
        self.detail_gen = self.detail_gen.wrapping_add(1);
        self.detail_request = None;
        self.detail_ready = None;
        self.detail_error = None;
        self.detail_progress = None;
        self.detail_progress_shared = None;
        self.detail_stream = None;
        self.detail_job = None;
        self.detail_timer = None;
        self.detail_poll_active = false;
        #[cfg(not(target_os = "android"))]
        self.stop_video();
    }

    /// Fetch the full media file on a worker thread. The worker builds its own
    /// `AppState` from the source and cache root because it does not own the
    /// post list; `media_path_with_progress` lets it tell videos from images
    /// and stream byte progress into the shared cell the poller reads.
    fn load_detail_media(&mut self, post: &Post, cx: &mut Context<Self>) {
        self.reset_detail_media();
        let id = post.id;
        let is_video = post.is_video();
        // An HTTP source can hand the player the URL directly: no download
        // worker, no byte progress. Fixtures and sources without a remembered
        // URL fall through to the existing worker path.
        if is_video {
            if let Some(location) = self.state.media_location(id, MediaVariant::Full) {
                self.detail_stream = Some((id, location));
                cx.notify();
                return;
            }
        }
        self.detail_request = Some(id);
        let source = self.state.source();
        let cache_root = media_cache_root();
        let progress = Arc::new(Mutex::new((0u64, None)));
        self.detail_progress_shared = Some(progress.clone());
        let (tx, rx) = mpsc::channel();
        self.detail_job = Some(rx);
        std::thread::spawn(move || {
            let result = DiskCache::new(&cache_root).and_then(|cache| {
                let state = AppState::new(source, cache);
                state.media_path_with_progress(
                    id,
                    MediaVariant::Full,
                    is_video,
                    &mut |downloaded, total| {
                        // A poisoned lock only loses a display update; the
                        // result still arrives through the channel.
                        if let Ok(mut cell) = progress.lock() {
                            *cell = (downloaded, total);
                        }
                    },
                )
            });
            let _ = tx.send((id, result));
        });
        self.start_detail_poll(cx);
    }

    /// Start a fetch only when the open post has no request, result or error
    /// recorded for its ID.
    fn ensure_detail_media(&mut self, post: &Post, cx: &mut Context<Self>) {
        let id = post.id;
        let known = self.detail_request == Some(id)
            || self
                .detail_ready
                .as_ref()
                .is_some_and(|(ready_id, _)| *ready_id == id)
            || self
                .detail_error
                .as_ref()
                .is_some_and(|(error_id, _)| *error_id == id)
            || self
                .detail_stream
                .as_ref()
                .is_some_and(|(stream_id, _)| *stream_id == id);
        if !known {
            self.load_detail_media(post, cx);
        }
    }

    fn retry_detail_media(&mut self, id: PostId, cx: &mut Context<Self>) {
        let Some(post) = self
            .state
            .posts()
            .iter()
            .find(|post| post.id == id)
            .cloned()
        else {
            return;
        };
        self.load_detail_media(&post, cx);
        cx.notify();
    }

    fn start_detail_poll(&mut self, cx: &mut Context<Self>) {
        if self.detail_poll_active {
            return;
        }
        self.detail_poll_active = true;
        let generation = self.detail_gen;
        self.detail_timer = Some(cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(50))
                        .await;
                    let keep = this
                        .update(cx, |this, cx| {
                            // A stale poller must not touch the new request's
                            // state; only its own generation may finalize.
                            if this.detail_gen != generation {
                                return false;
                            }
                            let keep = this.poll_detail(cx);
                            if !keep {
                                this.detail_poll_active = false;
                            }
                            keep
                        })
                        .unwrap_or(false);
                    if !keep {
                        break;
                    }
                }
            },
        ));
    }

    /// Copy the worker's latest byte counts into the display field, notifying
    /// only when they changed.
    fn sync_detail_progress(&mut self, cx: &mut Context<Self>) {
        let Some(shared) = self.detail_progress_shared.as_ref() else {
            return;
        };
        let Ok(cell) = shared.lock() else {
            return;
        };
        let value = *cell;
        drop(cell);
        if self.detail_progress != Some(value) {
            self.detail_progress = Some(value);
            cx.notify();
        }
    }

    fn poll_detail(&mut self, cx: &mut Context<Self>) -> bool {
        self.sync_detail_progress(cx);
        let received = match self.detail_job.as_ref() {
            Some(rx) => rx.try_recv(),
            None => {
                self.detail_progress = None;
                self.detail_progress_shared = None;
                self.detail_poll_active = false;
                return false;
            }
        };
        match received {
            Ok((id, result)) => {
                self.detail_job = None;
                self.detail_progress = None;
                self.detail_progress_shared = None;
                if self.detail_request != Some(id) || self.detail_post_id() != Some(id) {
                    self.detail_request = None;
                    return false;
                }
                self.detail_request = None;
                match result {
                    Ok(path) => {
                        self.detail_ready = Some((id, path));
                        self.detail_error = None;
                    }
                    Err(err) => {
                        self.detail_ready = None;
                        self.detail_error = Some((id, err.to_string()));
                    }
                }
                cx.notify();
                false
            }
            Err(TryRecvError::Empty) => true,
            Err(TryRecvError::Disconnected) => {
                self.detail_job = None;
                self.detail_progress = None;
                self.detail_progress_shared = None;
                if let Some(id) = self.detail_request.take() {
                    self.detail_error =
                        Some((id, "the media worker stopped".to_owned()));
                }
                cx.notify();
                false
            }
        }
    }

    fn detail_view(
        &mut self,
        window: &mut Window,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let Some(index) = self.detail else {
            self.page = Page::Grid;
            return div().id("detail-empty").into_any_element();
        };
        let Some(post) = self.state.posts().get(index).cloned() else {
            self.page = Page::Grid;
            return div().id("detail-empty").into_any_element();
        };
        // Element `.opacity()` on a large image creates a viewport-sized
        // offscreen layer in gpui-ce. Android therefore skips detail media
        // fades and keeps the loading preview fully visible; desktop keeps
        // the existing dim preview.
        #[cfg(target_os = "android")]
        let detail_preview_opacity = 1.0;
        #[cfg(not(target_os = "android"))]
        let detail_preview_opacity = 0.4;
        self.ensure_detail_media(&post, cx);
        // Start the player once its input is known: a streamed URL first,
        // otherwise the fully downloaded file. A recorded error wins so a
        // failed stream does not restart on every render.
        let input_failed = self
            .detail_error
            .as_ref()
            .is_some_and(|(error_id, _)| *error_id == post.id);
        #[cfg(not(target_os = "android"))]
        if post.is_video() && self.video.is_none() && !input_failed {
            if let Some((stream_id, location)) = self.detail_stream.clone() {
                if stream_id == post.id {
                    self.start_video(VideoInput::Stream(location), post.width, post.height, cx);
                }
            } else if let Some((ready_id, path)) = self.detail_ready.clone() {
                if ready_id == post.id {
                    self.start_video(VideoInput::Path(path), post.width, post.height, cx);
                }
            }
        }
        let width = width.max(160.0);
        let height = height.max(160.0);
        // Details sheet: ~45% of the window, clamped to a comfortable range.
        let sheet_height = (height * 0.45).clamp(260.0, 520.0).min(height);
        let sheet_open_top = height - sheet_height;
        let sheet_closed_top = height;
        let sheet_target = if self.sheet_open { 1.0 } else { 0.0 };
        let ready_media_key = self
            .detail_ready
            .as_ref()
            .filter(|(ready_id, _)| *ready_id == post.id)
            .map(|(_, path)| detail_media_animation_id(post.id, path));
        let pending_label = if post.is_video() {
            "Preparing video…"
        } else {
            "Loading full image…"
        };
        // The loaded grid thumbnail doubles as the loading preview, and the
        // poller's last byte count drives the determinate bar.
        let loading_preview = self.thumb_paths.get(&post.id).cloned();
        let loading_progress = self.detail_progress;
        let media: gpui::AnyElement = if let Some((_, error)) = self
            .detail_error
            .as_ref()
            .filter(|(error_id, _)| *error_id == post.id)
        {
            let error = error.clone();
            let media_id = post.id;
            let source_id = post.source_id.clone();
            let kind = if post.is_video() { "Video" } else { "Image" };
            div()
                .id("detail-error")
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .px_4()
                .text_center()
                .child(format!("{kind} unavailable · post {source_id} · {error}"))
                .child(
                    div()
                        .id("detail-retry")
                        .px_3()
                        .py_1()
                        .rounded_md()
                        .bg(rgb(0x2563eb))
                        .cursor_pointer()
                        .hover(|style| style.bg(rgb(0x3b82f6)))
                        .child("Retry")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.retry_detail_media(media_id, cx);
                        })),
                )
                .into_any_element()
        } else if post.is_video() {
            #[cfg(target_os = "android")]
            {
                div()
                    .id("video-unsupported")
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .px_4()
                    .text_center()
                    .text_color(rgb(0x9a9aa4))
                    .child("Video playback is not available on Android yet")
                    .into_any_element()
            }
            #[cfg(not(target_os = "android"))]
            {
                let video = self.video.as_ref();
                if let Some(source) = video.and_then(|video| video.source.clone()) {
                    let element = div()
                        .id("video-surface")
                        .size_full()
                        .child(surface(source).size_full().object_fit(ObjectFit::Contain));
                    match ready_media_key.clone() {
                        Some(key) => element
                            .with_animation(
                                key,
                                Animation::new(millis(200)).with_easing(ease_out_quint()),
                                |element, delta| element.opacity(delta),
                            )
                            .into_any_element(),
                        None => element.into_any_element(),
                    }
                } else if video.is_some() {
                    // The engine session exists but has not presented its first
                    // frame yet.
                    div()
                        .id("video-buffering")
                        .size_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .child(spinner("spinner-detail-buffering", 24.0, rgb(0xbbbbbb)))
                        .child("Buffering…")
                        .into_any_element()
                } else {
                    detail_loading_view(
                        pending_label,
                        loading_preview.clone(),
                        loading_progress,
                        0.4,
                        "spinner-detail-video",
                    )
                }
            }
        } else if let Some((_, path)) = self
            .detail_ready
            .as_ref()
            .filter(|(ready_id, _)| *ready_id == post.id)
        {
            let path = path.clone();
            let post_id = post.source_id.clone();
            // The preview and the full image cover the same rect. Keeping the
            // preview after the full image has decoded doubles the textured
            // fill for the whole session (measured shaded=4.30 Mpx for a
            // single page, ~22 ms GPU at idle clocks on Adreno 710). Drop it
            // once the decoded image is available; keep it while loading.
            let loading_preview = if window
                .use_asset::<gpui::ImgResourceLoader>(
                    &gpui::Resource::Path(path.clone().into()),
                    &mut *cx,
                )
                .is_some()
            {
                None
            } else {
                loading_preview
            };
            let still = div()
                .id("still")
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .children(loading_preview.map(|preview| {
                    let preview = img(preview)
                        .absolute()
                        .inset_0()
                        .size_full()
                        .object_fit(ObjectFit::Contain);
                    // Element opacity would allocate a viewport-sized layer;
                    // Android shows the preview at full opacity instead.
                    #[cfg(target_os = "android")]
                    {
                        preview.into_any_element()
                    }
                    #[cfg(not(target_os = "android"))]
                    {
                        preview.opacity(0.85).into_any_element()
                    }
                }))
                .child(
                    img(path.clone())
                        // Required for animated GIF/WebP frame state.
                        .id(("detail-img", post.id))
                        .size_full()
                        .object_fit(ObjectFit::Contain)
                        // The thumbnail preview stays visible while a large
                        // GIF decodes its frames.
                        .with_loading(|| div().size_full().into_any_element())
                        .with_fallback(move || {
                            div()
                                .size_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(format!("Image unavailable · post {post_id}"))
                                .into_any_element()
                        }),
                );
            // Element opacity on the still would create a viewport-sized
            // offscreen layer per frame in gpui-ce. Android shows the media
            // immediately; desktop keeps the 200 ms fade.
            #[cfg(target_os = "android")]
            {
                still.into_any_element()
            }
            #[cfg(not(target_os = "android"))]
            {
                still
                    .with_animation(
                        detail_media_animation_id(post.id, &path),
                        Animation::new(millis(200)).with_easing(ease_out_quint()),
                        |element, delta| element.opacity(delta),
                    )
                    .into_any_element()
            }
        } else {
            detail_loading_view(
                pending_label,
                loading_preview,
                loading_progress,
                detail_preview_opacity,
                "spinner-detail-still",
            )
        };
        #[cfg(not(target_os = "android"))]
        let controls = if self.chrome && post.is_video() {
            fn seek_fraction(hitbox: &gpui::Hitbox, position: Point<Pixels>) -> f32 {
                let width = hitbox.bounds.size.width.as_f32().max(1.0);
                let origin = hitbox.bounds.origin.x.as_f32();
                ((position.x.as_f32() - origin) / width).clamp(0.0, 1.0)
            }
            fn seek_to_fraction(this: &mut Root, fraction: f32) {
                let Some(video) = this.video.as_ref() else {
                    return;
                };
                let duration = video.engine.duration().unwrap_or(0.0);
                if duration > 0.0 {
                    if let Err(err) = video.engine.seek_absolute(duration * fraction as f64) {
                        this.status = err.to_string();
                    }
                }
            }
            fn volume_percent(hitbox: &gpui::Hitbox, position: Point<Pixels>) -> u8 {
                (seek_fraction(hitbox, position) * 100.0).round() as u8
            }
            fn apply_volume(this: &mut Root, percent: u8) {
                let percent = percent.min(100);
                this.settings.video_volume = percent;
                if let Some(video) = this.video.as_ref() {
                    if let Err(err) = video.engine.set_property("volume", percent as f64) {
                        this.status = err.to_string();
                    }
                }
            }
            let position = self
                .video
                .as_ref()
                .and_then(|video| video.engine.position())
                .unwrap_or(0.0);
            let duration = self
                .video
                .as_ref()
                .and_then(|video| video.engine.duration())
                .unwrap_or(0.0);
            let speed = self
                .video
                .as_ref()
                .and_then(|video| video.engine.speed())
                .unwrap_or(1.0);
            // Volume/mute/loop are mirrored into the persisted settings, so
            // the UI reads the settings rather than querying mpv.
            let volume = self.settings.video_volume.min(100);
            let muted = self.settings.video_muted;
            let looping = self.settings.video_loop;
            let progress = if duration > 0.0 {
                (position / duration).clamp(0.0, 1.0) as f32
            } else {
                0.0
            };
            let fmt_time = |secs: f64| -> String {
                let secs = if secs.is_finite() && secs > 0.0 {
                    secs
                } else {
                    0.0
                };
                let total = secs as u64;
                format!("{:02}:{:02}", total / 60, total % 60)
            };
            let seek_view = cx.entity();
            let volume_view = cx.entity();

            div()
                .id("controls")
                .w_full()
                .flex()
                .flex_col()
                .gap_1()
                .px_2()
                .py_1()
                .bg(rgba(0x00000099))
                // Keep control clicks from reaching the media-box handler
                // that toggles chrome; otherwise pressing Play hides the bar.
                .on_click(cx.listener(|_, _, _, cx| cx.stop_propagation()))
                .child(
                    div()
                        .id("seek-row")
                        .w_full()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().id("seek-elapsed").text_sm().child(fmt_time(position)))
                        .child(
                            div()
                                .id("seek-bar")
                                .flex_1()
                                .h(px(16.0))
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .child(
                                    div()
                                        .id("seek-track")
                                        .relative()
                                        .w_full()
                                        .h(px(6.0))
                                        .rounded_full()
                                        .bg(rgb(0x4a4a4a))
                                        .child(
                                            div()
                                                .id("seek-fill")
                                                .absolute()
                                                .top_0()
                                                .left_0()
                                                .h_full()
                                                .w(gpui::relative(progress))
                                                .rounded_full()
                                                .bg(rgb(0x2563eb)),
                                        ),
                                )
                                .on_mouse_down_all({
                                    let view = seek_view.clone();
                                    move |event, phase, hitbox, window, cx| {
                                        if phase == gpui::DispatchPhase::Bubble
                                            && event.button == gpui::MouseButton::Left
                                            && hitbox.contains(&event.position)
                                        {
                                            window.capture_pointer(hitbox.id);
                                            cx.stop_propagation();
                                            let fraction = seek_fraction(hitbox, event.position);
                                            view.update(cx, |this, cx| {
                                                seek_to_fraction(this, fraction);
                                                cx.notify();
                                            });
                                        }
                                    }
                                })
                                .on_mouse_move_all({
                                    let view = seek_view.clone();
                                    move |event, phase, hitbox, window, cx| {
                                        if phase == gpui::DispatchPhase::Bubble
                                            && event.dragging()
                                            && (hitbox.is_hovered(window)
                                                || window.captured_hitbox() == Some(hitbox.id))
                                        {
                                            let fraction = seek_fraction(hitbox, event.position);
                                            view.update(cx, |this, cx| {
                                                seek_to_fraction(this, fraction);
                                                cx.notify();
                                            });
                                        }
                                    }
                                })
                                .on_mouse_up_all({
                                    let view = seek_view.clone();
                                    move |event, phase, hitbox, window, cx| {
                                        if phase == gpui::DispatchPhase::Bubble
                                            && event.button == gpui::MouseButton::Left
                                            && (hitbox.contains(&event.position)
                                                || window.captured_hitbox() == Some(hitbox.id))
                                        {
                                            cx.stop_propagation();
                                            let fraction = seek_fraction(hitbox, event.position);
                                            view.update(cx, |this, cx| {
                                                seek_to_fraction(this, fraction);
                                                cx.notify();
                                            });
                                        }
                                    }
                                }),
                        )
                        .child(div().id("seek-total").text_sm().child(fmt_time(duration))),
                )
                .child(
                    div()
                        .id("transport")
                        .w_full()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .id("seek-back")
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .bg(rgb(0x3a3a3a))
                                .cursor_pointer()
                                .hover(|style| style.bg(rgb(0x4a4a4a)))
                                .transitions(|transitions| transitions.bg(millis(120)))
                                .active(|style| style.opacity(0.85))
                                .child("-10s")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(video) = &this.video {
                                        let target = (position - 10.0).max(0.0);
                                        if let Err(err) = video.engine.seek_absolute(target) {
                                            this.status = err.to_string();
                                        }
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .id("play-toggle")
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .bg(rgb(0x2563eb))
                                .cursor_pointer()
                                .hover(|style| style.bg(rgb(0x3b82f6)))
                                .transitions(|transitions| transitions.bg(millis(120)))
                                .active(|style| style.opacity(0.85))
                                .child("Play / Pause")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(video) = &this.video {
                                        let paused = video.engine.is_paused();
                                        if let Err(err) = video.engine.set_paused(!paused) {
                                            this.status = err.to_string();
                                        }
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .id("seek-forward")
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .bg(rgb(0x3a3a3a))
                                .cursor_pointer()
                                .hover(|style| style.bg(rgb(0x4a4a4a)))
                                .transitions(|transitions| transitions.bg(millis(120)))
                                .active(|style| style.opacity(0.85))
                                .child("+10s")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(video) = &this.video {
                                        let target = if duration > 0.0 {
                                            (position + 10.0).min(duration)
                                        } else {
                                            position + 10.0
                                        };
                                        if let Err(err) = video.engine.seek_absolute(target) {
                                            this.status = err.to_string();
                                        }
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .id("stop")
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .bg(rgb(0x7f2f2f))
                                .cursor_pointer()
                                .hover(|style| style.bg(rgb(0x9f3f3f)))
                                .transitions(|transitions| transitions.bg(millis(120)))
                                .active(|style| style.opacity(0.85))
                                .child("Stop")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(video) = &this.video {
                                        let _ = video.engine.stop();
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .id("volume-row")
                                .flex_none()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(
                                    div()
                                        .id("volume-label")
                                        .w(px(36.0))
                                        .text_sm()
                                        .child(format!("{volume}%")),
                                )
                                .child(
                                    div()
                                        .id("volume-bar")
                                        .w(px(96.0))
                                        .h(px(16.0))
                                        .flex()
                                        .items_center()
                                        .cursor_pointer()
                                        .child(
                                            div()
                                                .id("volume-track")
                                                .relative()
                                                .w_full()
                                                .h(px(6.0))
                                                .rounded_full()
                                                .bg(rgb(0x4a4a4a))
                                                .child(
                                                    div()
                                                        .id("volume-fill")
                                                        .absolute()
                                                        .top_0()
                                                        .left_0()
                                                        .h_full()
                                                        .w(gpui::relative(volume as f32 / 100.0))
                                                        .rounded_full()
                                                        .bg(rgb(0x2563eb)),
                                                ),
                                        )
                                        .on_mouse_down_all({
                                            let view = volume_view.clone();
                                            move |event, phase, hitbox, window, cx| {
                                                if phase == gpui::DispatchPhase::Bubble
                                                    && event.button == gpui::MouseButton::Left
                                                    && hitbox.contains(&event.position)
                                                {
                                                    window.capture_pointer(hitbox.id);
                                                    cx.stop_propagation();
                                                    let percent =
                                                        volume_percent(hitbox, event.position);
                                                    view.update(cx, |this, cx| {
                                                        apply_volume(this, percent);
                                                        cx.notify();
                                                    });
                                                }
                                            }
                                        })
                                        .on_mouse_move_all({
                                            let view = volume_view.clone();
                                            move |event, phase, hitbox, window, cx| {
                                                if phase == gpui::DispatchPhase::Bubble
                                                    && event.dragging()
                                                    && (hitbox.is_hovered(window)
                                                        || window.captured_hitbox()
                                                            == Some(hitbox.id))
                                                {
                                                    let percent =
                                                        volume_percent(hitbox, event.position);
                                                    view.update(cx, |this, cx| {
                                                        apply_volume(this, percent);
                                                        cx.notify();
                                                    });
                                                }
                                            }
                                        })
                                        .on_mouse_up_all({
                                            let view = volume_view.clone();
                                            move |event, phase, hitbox, window, cx| {
                                                if phase == gpui::DispatchPhase::Bubble
                                                    && event.button == gpui::MouseButton::Left
                                                    && (hitbox.contains(&event.position)
                                                        || window.captured_hitbox()
                                                            == Some(hitbox.id))
                                                {
                                                    cx.stop_propagation();
                                                    let percent =
                                                        volume_percent(hitbox, event.position);
                                                    view.update(cx, |this, cx| {
                                                        apply_volume(this, percent);
                                                        this.persist_settings(cx);
                                                        cx.notify();
                                                    });
                                                }
                                            }
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .id("mute-toggle")
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .bg(if muted { rgb(0x2563eb) } else { rgb(0x3a3a3a) })
                                .cursor_pointer()
                                .hover(move |style| {
                                    if muted {
                                        style.bg(rgb(0x3b82f6))
                                    } else {
                                        style.bg(rgb(0x4a4a4a))
                                    }
                                })
                                .transitions(|transitions| transitions.bg(millis(120)))
                                .active(|style| style.opacity(0.85))
                                .child(if muted { "Unmute" } else { "Mute" })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let muted = !this.settings.video_muted;
                                    this.settings.video_muted = muted;
                                    if let Some(video) = this.video.as_ref() {
                                        if let Err(err) = video.engine.set_property("mute", muted) {
                                            this.status = err.to_string();
                                        }
                                    }
                                    this.persist_settings(cx);
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .id("loop-toggle")
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .bg(if looping {
                                    rgb(0x2563eb)
                                } else {
                                    rgb(0x3a3a3a)
                                })
                                .cursor_pointer()
                                .hover(move |style| {
                                    if looping {
                                        style.bg(rgb(0x3b82f6))
                                    } else {
                                        style.bg(rgb(0x4a4a4a))
                                    }
                                })
                                .transitions(|transitions| transitions.bg(millis(120)))
                                .active(|style| style.opacity(0.85))
                                .child("Loop")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let looping = !this.settings.video_loop;
                                    this.settings.video_loop = looping;
                                    if let Some(video) = this.video.as_ref() {
                                        let value = if looping { "inf" } else { "no" };
                                        if let Err(err) =
                                            video.engine.set_property("loop-file", value)
                                        {
                                            this.status = err.to_string();
                                        }
                                    }
                                    this.persist_settings(cx);
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .id("speed-row")
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(div().text_sm().child("Speed"))
                                .children([0.5_f64, 1.0, 1.5, 2.0].into_iter().map(|rate| {
                                    let selected = (speed - rate).abs() < 0.01;
                                    div()
                                        .id(format!("speed-{rate}"))
                                        .px_2()
                                        .py_1()
                                        .rounded_md()
                                        .bg(if selected {
                                            rgb(0x2563eb)
                                        } else {
                                            rgb(0x3a3a3a)
                                        })
                                        .cursor_pointer()
                                        .hover(move |style| {
                                            if selected {
                                                style.bg(rgb(0x3b82f6))
                                            } else {
                                                style.bg(rgb(0x4a4a4a))
                                            }
                                        })
                                        .transitions(|transitions| transitions.bg(millis(120)))
                                        .active(|style| style.opacity(0.85))
                                        .child(format!("{rate}x"))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(video) = &this.video {
                                                if let Err(err) = video.engine.set_speed(rate) {
                                                    this.status = err.to_string();
                                                }
                                            }
                                            cx.notify();
                                        }))
                                })),
                        )
                        .child(
                            div()
                                .id("options-toggle")
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .bg(rgb(0x3a3a3a))
                                .cursor_pointer()
                                .hover(|style| style.bg(rgb(0x4a4a4a)))
                                .transitions(|transitions| transitions.bg(millis(120)))
                                .active(|style| style.opacity(0.85))
                                .child("Playback options")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.options_open = !this.options_open;
                                    cx.notify();
                                })),
                        ),
                )
        } else {
            div().id("controls-hidden")
        };
        #[cfg(target_os = "android")]
        let controls = div().id("controls-hidden");
        #[cfg(not(target_os = "android"))]
        let options = if self.options_open && post.is_video() && self.chrome {
            div()
                .id("options-panel")
                .flex()
                .gap_2()
                .child("hwdec")
                .children(["default", "auto-safe", "no"].into_iter().map(|choice| {
                    let selected = self.hwdec == choice;
                    div()
                        .id(format!("hwdec-{choice}"))
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .bg(if selected { rgb(0x2563eb) } else { rgb(0x3a3a3a) })
                        .cursor_pointer()
                        .hover(move |style| {
                            if selected {
                                style.bg(rgb(0x3b82f6))
                            } else {
                                style.bg(rgb(0x4a4a4a))
                            }
                        })
                        .transitions(|transitions| transitions.bg(millis(120)))
                        .active(|style| style.opacity(0.85))
                        .child(choice)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.hwdec = choice.to_owned();
                            if let Some(video) = &this.video {
                                let value = if choice == "default" { "no" } else { choice };
                                if let Err(err) = video.engine.set_property("hwdec", value) {
                                    this.status = err.to_string();
                                }
                            }
                            cx.notify();
                        }))
                }))
        } else {
            div().id("options-hidden")
        };
        #[cfg(target_os = "android")]
        let options = div().id("options-hidden");

        let sheet_visible = self.sheet_open
            || self
                .sheet_visible_until
                .is_some_and(|until| Instant::now() < until);
        // While the sheet is closed (and its spring has settled) its tag/fact
        // tree is not built at all; it would otherwise rebuild on every frame
        // of an unrelated animation (video, spinner).
        let sheet_content: Option<gpui::AnyElement> = if sheet_visible {
            let mut grouped: Vec<gpui::AnyElement> = Vec::new();
        for kind in TagKind::group_order() {
            let tags: Vec<String> = post
                .tags
                .iter()
                .filter(|tag| tag.kind == kind)
                .map(|tag| tag.name.clone())
                .collect();
            if tags.is_empty() {
                continue;
            }
            let color = match kind {
                TagKind::Artist => rgb(0xef4444),
                TagKind::Copyright => rgb(0xa855f7),
                TagKind::Character => rgb(0x22c55e),
                TagKind::General => rgb(0x3b82f6),
                TagKind::Meta => rgb(0xf59e0b),
            };
            let label = tag_group_label(kind);
            grouped.push(
                div()
                    .id(format!("tags-{label}"))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_xs().text_color(color).child(label))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_1()
                            .children(tags.into_iter().map(|name| {
                                let query_tag = name.clone();
                                div()
                                    .id(format!("tag-{name}"))
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .bg(rgb(0x2a2a2a))
                                    .text_color(color)
                                    .cursor_pointer()
                                    .hover(|style| style.bg(rgb(0x3a3a3a)))
                                    .transitions(|transitions| transitions.bg(millis(120)))
                                    .child(format!("#{name}"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.query
                                            .update(cx, |state, cx| state.emplace(&query_tag, cx));
                                        this.do_search(cx);
                                    }))
                            })),
                    )
                    .into_any_element(),
            );
        }

        let facts_row = div()
            .id("facts")
            .flex()
            .flex_wrap()
            .gap_1()
            .text_xs()
            .children(detail_facts(&post).into_iter().map(|fact| {
                div()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(rgb(0x242424))
                    .text_color(rgb(0xbbbbbb))
                    .child(fact)
            }));

            Some(
                div()
                    .id("sheet-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .overflow_fade(vertical_overflow_fade(0.0, 10.0))
                    .track_scroll(&self.detail_scroll)
                    .flex()
                    .flex_col()
                    .gap_2()
                    .px_4()
                    .pb_4()
                    .child(facts_row)
                    .children(grouped)
                    .into_any_element(),
            )
        } else {
            None
        };

        // Video controls (and the playback options above them) overlay the
        // bottom edge of the media instead of taking layout space.
        #[cfg(not(target_os = "android"))]
        let bottom_overlay = if self.chrome && post.is_video() {
            div()
                .id("bottom-overlay")
                .absolute()
                .bottom_0()
                .left_0()
                .w_full()
                .flex()
                .flex_col()
                .on_click(cx.listener(|_, _, _, cx| cx.stop_propagation()))
                .child(options)
                .child(controls)
        } else {
            div().id("bottom-overlay-hidden")
        };
        #[cfg(target_os = "android")]
        let bottom_overlay = div().id("bottom-overlay-hidden");

        let source_label = self.source_choice.label();
        let (source_text, source_color) = match self.source_choice {
            SourceChoice::Fixture => (format!("{source_label} · offline"), rgb(0x888888)),
            _ if self.signing_in => (format!("{source_label} · signing in…"), rgb(0x60a5fa)),
            _ if self
                .http
                .as_ref()
                .is_some_and(|http| http.is_authenticated()) =>
            {
                (format!("{source_label} · signed in"), rgb(0x4ade80))
            }
            _ => (format!("{source_label} · not signed in"), rgb(0xf59e0b)),
        };
        // The grid status bar is hidden in fullscreen detail; surface engine
        // errors in the top chrome so failures are not silent.
        let detail_hint = if status_has_error(&self.status) {
            div()
                .text_xs()
                .text_color(rgb(0xf87171))
                .max_w(px(420.0))
                .overflow_hidden()
                .whitespace_nowrap()
                .child(self.status.clone())
        } else {
            // Android has no arrow keys; advertise the gesture instead.
            let hint = if cfg!(target_os = "android") {
                "swipe ←/→ to browse"
            } else {
                "click image to hide · ←/→ browse"
            };
            div()
                .text_xs()
                .text_color(rgb(0x777777))
                .child(hint)
        };

        // Translucent top chrome. It floats above the media and is only built
        // while `chrome` is true.
        let top_chrome = self.chrome.then(|| {
            let back = div()
                .id("back")
                .px_2()
                .py_1()
                .rounded_md()
                .bg(rgb(0x333333))
                .cursor_pointer()
                .hover(|style| style.bg(rgb(0x4a4a4a)))
                .transitions(|transitions| transitions.bg(millis(120)))
                .active(|style| style.opacity(0.85))
                .child("← Back")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.close_detail(window, cx);
                    window.focus(&this.back_focus, cx);
                }))
                .into_any_element();
            let prev = div()
                .id("prev")
                .px_2()
                .py_1()
                .rounded_md()
                .bg(rgb(0x333333))
                .cursor_pointer()
                .hover(|style| style.bg(rgb(0x4a4a4a)))
                .transitions(|transitions| transitions.bg(millis(120)))
                .active(|style| style.opacity(0.85))
                .child("← Prev")
                .on_click(cx.listener(move |this, _, window, cx| {
                    if index > 0 {
                        this.select_detail(index - 1, cx);
                        window.focus(&this.back_focus, cx);
                    }
                }))
                .into_any_element();
            let next = div()
                .id("next")
                .px_2()
                .py_1()
                .rounded_md()
                .bg(rgb(0x333333))
                .cursor_pointer()
                .hover(|style| style.bg(rgb(0x4a4a4a)))
                .transitions(|transitions| transitions.bg(millis(120)))
                .active(|style| style.opacity(0.85))
                .child("Next →")
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.select_detail(index + 1, cx);
                    window.focus(&this.back_focus, cx);
                }))
                .into_any_element();
            let counter = div()
                .text_sm()
                .text_color(rgb(0xcccccc))
                .child(format!("{} of {}", index + 1, self.state.post_count()))
                .into_any_element();
            let post_chip = div()
                .text_sm()
                .text_color(rgb(0x888888))
                .child(format!("Post {}", post.source_id))
                .into_any_element();
            let source_chip = div()
                .text_sm()
                .text_color(source_color)
                .child(source_text)
                .into_any_element();
            let details_toggle = div()
                .id("details-toggle")
                .px_2()
                .py_1()
                .rounded_md()
                .bg(if self.sheet_open {
                    rgb(0x2563eb)
                } else {
                    rgb(0x333333)
                })
                .cursor_pointer()
                .hover(|style| {
                    if self.sheet_open {
                        style.bg(rgb(0x3b82f6))
                    } else {
                        style.bg(rgb(0x4a4a4a))
                    }
                })
                .transitions(|transitions| transitions.bg(millis(120)))
                .active(|style| style.opacity(0.85))
                .child(if self.sheet_open {
                    "Hide details"
                } else {
                    "Details"
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    let open = this.sheet_open;
                    this.set_sheet_open(!open, cx);
                }))
                .into_any_element();

            // Desktop: one fixed 48 px row, unchanged.
            #[cfg(not(target_os = "android"))]
            let chrome = div()
                .id("detail-chrome")
                .absolute()
                .top_0()
                .left_0()
                .w_full()
                .h(px(48.0))
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .bg(rgba(0x000000b3))
                .child(back)
                .child(prev)
                .child(next)
                .child(counter)
                .child(post_chip)
                .child(source_chip)
                .child(div().flex_1())
                .child(details_toggle)
                .child(detail_hint);
            // Android portrait: two stacked rows instead of one clipped line.
            // Row 1 keeps every button (Back/Prev/Next/Details) within ~430 px;
            // row 2 carries the post/source/hint text and may wrap further.
            #[cfg(target_os = "android")]
            let chrome = div()
                .id("detail-chrome")
                .absolute()
                .top_0()
                .left_0()
                .w_full()
                .flex()
                .flex_col()
                .gap_1()
                .px_3()
                .py_2()
                .bg(rgba(0x000000b3))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(back)
                        .child(prev)
                        .child(next)
                        .child(counter)
                        .child(div().flex_1())
                        .child(details_toggle),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(post_chip)
                        .child(source_chip)
                        .child(detail_hint),
                );
            chrome.into_any_element()
        });

        // Facts + grouped clickable tags in a bottom sheet. It is always in the
        // tree so the spring keeps its velocity; when closed it rests fully
        // below the window edge.
        let sheet = div()
            .id("detail-sheet-card")
            .absolute()
            .left_0()
            .w_full()
            .h(px(sheet_height))
            .rounded_t_lg()
            .bg(rgba(0x000000d9))
            .border_t(px(1.0))
            .border_color(rgb(0x3a3a3a))
            .overflow_hidden()
            .flex()
            .flex_col()
            .on_click(cx.listener(|_, _, _, cx| cx.stop_propagation()))
            .child(
                div()
                    .id("sheet-handle-row")
                    .relative()
                    .w_full()
                    .h(px(30.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .child(
                        div()
                            .id("sheet-handle")
                            .w(px(46.0))
                            .h(px(4.0))
                            .rounded_full()
                            .bg(rgb(0x777777)),
                    )
                    .child(
                        div()
                            .id("sheet-close")
                            .absolute()
                            .right(px(14.0))
                            .top(px(6.0))
                            .px_2()
                            .rounded_md()
                            .text_color(rgb(0xaaaaaa))
                            .cursor_pointer()
                            .hover(|style| style.bg(rgb(0x333333)))
                            // U+2304 ("⌄") is missing from the Android system
                            // font fallback; U+00D7 is always available.
                            .child("×")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_sheet_open(false, cx);
                                cx.stop_propagation();
                            })),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        let open = this.sheet_open;
                        this.set_sheet_open(!open, cx);
                        cx.stop_propagation();
                    })),
            )
            .children(sheet_content)
            .with_spring(
                "detail-sheet",
                SpringAnimation::new(spring(320., 30., 1.)).to(sheet_target),
                move |element, position| {
                    element.top(px(
                        sheet_closed_top + (sheet_open_top - sheet_closed_top) * position,
                    ))
                },
            );

        let media_box = div()
            .id("media-box")
            .relative()
            .size_full()
            .child(media)
            .child(bottom_overlay)
            .on_click(cx.listener(|this, _, _, cx| {
                this.chrome = !this.chrome;
                cx.notify();
            }));

        #[cfg(not(target_os = "android"))]
        let media_area = div()
            .id("media")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .child(media_box)
            .into_any_element();

        // Android: Flutter-style pager. `page` is one continuous coordinate;
        // the strip is anchored on floor(page) and shows four slots so a drag
        // or ballistic can pass through more than one page. Neighbours are the
        // already-decoded grid thumbnails; the selected post's slot holds the
        // real media (loading view or image).
        #[cfg(target_os = "android")]
        let media_area = {
            // Flutter's applyViewportDimension: keep the page, drop gestures
            // whose pointer coordinates belong to the old width, go idle.
            if (self.pager.width - width).abs() > 0.5 {
                self.pager.width = width;
                self.pager.state = PagerState::Idle;
                self.pager.drag = None;
                self.pager.ballistic = None;
                self.pager.velocity_pages = 0.0;
                self.pager.epoch = self.pager.epoch.wrapping_add(1);
                self.pager_timer = None;
            }
            let count = self.state.post_count().max(1);
            let max = (count - 1) as f32;
            let page = self.pager.page.clamp(0.0, max);
            self.pager.page = page;
            let anchor = (page.floor() as usize).min(count - 1);
            let first = anchor as isize - 1;
            let last = anchor as isize + 2;
            let detail_index = self.detail;
            let mut media_box = Some(media_box);
            let mut slots: Vec<gpui::AnyElement> = Vec::with_capacity(PAGER_SLOTS);
            for slot in first..=last {
                let content: gpui::AnyElement = if slot < 0 || slot as usize >= count {
                    div().size_full().bg(rgb(0x000000)).into_any_element()
                } else {
                    let slot = slot as usize;
                    if detail_index == Some(slot) {
                        match media_box.take() {
                            Some(media_box) => media_box.into_any_element(),
                            None => div().size_full().bg(rgb(0x000000)).into_any_element(),
                        }
                    } else {
                        let thumb = self
                            .state
                            .posts()
                            .get(slot)
                            .and_then(|post| self.thumb_paths.get(&post.id).cloned());
                        match thumb {
                            Some(path) => img(path)
                                .size_full()
                                .object_fit(ObjectFit::Contain)
                                .into_any_element(),
                            None => div().size_full().bg(rgb(0x000000)).into_any_element(),
                        }
                    }
                };
                slots.push(
                    div()
                        .relative()
                        .flex_none()
                        .w(px(width))
                        .h_full()
                        .child(content)
                        .into_any_element(),
                );
            }
            let left = (first as f32 - page) * width;
            let strip = div()
                .absolute()
                .top_0()
                .h_full()
                .w(px(width * PAGER_SLOTS as f32))
                .left(px(left))
                .flex()
                .children(slots);

            // Touch coordinates are window coordinates, but this subtree is
            // laid out inside the safe-area padding: the detail box's local
            // origin is (left inset, top inset). The chrome and sheet bounds
            // below are local, so convert the touch's y before comparing.
            let (inset_top, _, _, _) = window_safe_area(&*window);
            let chrome_visible = self.chrome;
            let sheet_visible =
                self.sheet_open || self.sheet_visible_until.is_some();
            let swipe_top = if chrome_visible { ANDROID_CHROME_GUARD } else { 0.0 };
            let swipe_bottom = if sheet_visible { sheet_open_top } else { height };
            // Claim the touch at down time (capture phase). A claimed touch is
            // never a tap/pan and never starts platform momentum; raw positions
            // drive `page` and the explicit Ended runs the release math.
            // The media error view's Retry button lives inside the media
            // rectangle; claiming every touch there would swallow it. When the
            // current post is in an error state, leave input to the element
            // tree (paging is disabled until the post loads).
            let pager_blocked = self
                .detail_error
                .as_ref()
                .is_some_and(|(error_id, _)| Some(*error_id) == self.detail_post_id());
            let view = cx.entity();
            let pager_capture = gpui::canvas(
                |_, _, _| {},
                move |_, _, window, _cx| {
                    let scale = window.scale_factor();
                    window.on_mouse_event(
                        move |event: &gpui::TouchDragEvent,
                              phase: gpui::DispatchPhase,
                              window: &mut Window,
                              cx: &mut gpui::App| {
                            if phase != gpui::DispatchPhase::Capture {
                                return;
                            }
                            let start_y = event.start_position.y.as_f32();
                            let local_y = start_y - inset_top;
                            let in_media = local_y >= swipe_top && local_y < swipe_bottom;
                            match event.phase {
                                gpui::TouchPhase::Started => {
                                    log::info!(
                                        "pager touch y={start_y:.1} local={local_y:.1} inset={inset_top:.1} media=[{swipe_top:.0},{swipe_bottom:.0}) chrome={chrome_visible} sheet={sheet_visible} blocked={pager_blocked} claim={}",
                                        in_media && !pager_blocked
                                    );
                                    if !in_media || pager_blocked {
                                        return;
                                    }
                                    // Claim: no synthetic tap, no pan, no fling.
                                    window.prevent_default();
                                    // Defensive: a details-sheet fling from a
                                    // previous touch must not survive this one.
                                    window.cancel_touch_momentum();
                                    let _ = view.update(cx, |this, cx| {
                                        this.pager_begin(event.position, cx);
                                    });
                                }
                                gpui::TouchPhase::Moved => {
                                    let _ = view.update(cx, |this, cx| {
                                        this.pager_move(event.position, cx);
                                    });
                                }
                                gpui::TouchPhase::Ended => {
                                    let _ = view.update(cx, |this, cx| {
                                        this.pager_end(event.position, false, scale, cx);
                                    });
                                }
                                gpui::TouchPhase::Cancelled => {
                                    let _ = view.update(cx, |this, cx| {
                                        this.pager_end(event.position, true, scale, cx);
                                    });
                                }
                            }
                        },
                    );
                },
            );
            div()
                .id("media")
                .absolute()
                .inset_0()
                .overflow_hidden()
                .child(pager_capture.absolute().inset_0())
                .child(strip)
                .into_any_element()
        };

        let detail = div()
            .id("detail")
            // Full-window blocker. The grid is not rendered in detail mode,
            // but stale hitboxes/listeners from the previous frame must not
            // receive vertical pans either; descendants (top chrome, media
            // click layer, details sheet scroller) stay in front of this box.
            .occlude()
            .relative()
            .w(px(width))
            .h(px(height))
            .overflow_hidden();
        // Android: the detail background comes from the swapchain clear.
        #[cfg(not(target_os = "android"))]
        let detail = detail.bg(rgb(0x000000));
        detail
            .child(media_area)
            .children(top_chrome)
            .child(sheet)
            .into_any_element()
    }

    fn active_field(&self, window: &Window) -> Option<&TextField> {
        self.key.focus.is_focused(window).then_some(&self.key)
    }

    fn active_field_mut(&mut self, window: &Window) -> Option<&mut TextField> {
        self.key
            .focus
            .is_focused(window)
            .then_some(&mut self.key)
    }

    /// Show a transient banner near the top of the window. A new toast
    /// replaces the previous one and restarts the dismissal timer.
    fn show_toast(&mut self, text: impl Into<String>, kind: ToastKind, cx: &mut Context<Self>) {
        let until = Instant::now() + TOAST_LIFETIME;
        self.toast_gen = self.toast_gen.wrapping_add(1);
        let generation = self.toast_gen;
        self.toast = Some(Toast {
            text: text.into(),
            kind,
            until,
        });
        // A new toast cancels any exit animation left over from the previous
        // one and starts a fresh entrance.
        self.toast_leaving = false;
        let delay = self
            .toast
            .as_ref()
            .map(|toast| toast.until.saturating_duration_since(Instant::now()))
            .unwrap_or_default();
        self.toast_timer = Some(cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                cx.background_executor().timer(delay).await;
                let still_current = this
                    .update(cx, |this, cx| {
                        if this.toast_gen == generation {
                            this.toast_leaving = true;
                            cx.notify();
                            true
                        } else {
                            false
                        }
                    })
                    .unwrap_or(false);
                if !still_current {
                    return;
                }
                // Give the exit animation time to play, then drop the toast.
                cx.background_executor()
                    .timer(Duration::from_millis(160))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if this.toast_gen == generation {
                        this.toast = None;
                        this.toast_leaving = false;
                        cx.notify();
                    }
                });
            },
        ));
        cx.notify();
    }

    /// Parse the Gelbooru paste box and copy `user_id`/`api_key` into the
    /// masked account fields. The key itself never leaves the paste box or
    /// the masked field.
    fn on_paste_changed(&mut self, cx: &mut Context<Self>) {
        let text = self.paste.read(cx).as_str().trim().to_owned();
        if text.is_empty() {
            // Clearing the box right after a successful parse must keep the
            // confirmation hint; source switches clear `last_parsed_paste`
            // first so they do clear it.
            if self.last_parsed_paste.is_empty() {
                self.paste_hint = None;
            }
            cx.notify();
            return;
        }
        match SourceCredentials::from_gelbooru_paste(&text) {
            Some(credentials) => {
                let user_changed = self.user.read(cx).as_str() != credentials.user.as_str();
                if user_changed {
                    let user = credentials.user.clone();
                    self.user.update(cx, |state, cx| state.emplace(&user, cx));
                }
                if self.key.text != credentials.key {
                    self.key.set_text(&credentials.key);
                }
                self.paste_hint = Some(PasteHint {
                    text: format!("Parsed user_id {} and API key", credentials.user),
                    success: true,
                });
                if self.last_parsed_paste != text {
                    self.last_parsed_paste = text;
                    self.show_toast("Gelbooru API link parsed", ToastKind::Success, cx);
                }
                self.schedule_save(cx);
                // Clear the unmasked paste box once the values are in the
                // masked fields; the hint above keeps the confirmation.
                self.paste.update(cx, |state, cx| state.emplace("", cx));
                cx.notify();
            }
            None => {
                let mentions_fields =
                    text.contains("api_key") || text.contains("user_id");
                self.paste_hint = mentions_fields.then(|| PasteHint {
                    text: "Could not read both user_id and api_key from that text".to_owned(),
                    success: false,
                });
                cx.notify();
            }
        }
    }

    /// Copy the visible account fields into the stored account for the
    /// current source. Fixtures have no account, and `StoredSettings` maps
    /// unknown sources to the Gelbooru slot, so they must be skipped.
    fn capture_account(&mut self, cx: &Context<Self>) {
        if self.source_choice == SourceChoice::Fixture {
            return;
        }
        let user = self.user.read(cx).as_str().to_owned();
        let key = self.key.text.clone();
        let account = self.settings.account_mut(self.source_choice.stored());
        account.user = user;
        account.key = key;
    }

    fn set_account_fields(&mut self, user: &str, key: &str, cx: &mut Context<Self>) {
        self.user.update(cx, |state, cx| state.emplace(user, cx));
        self.key.set_text(key);
    }

    /// Write settings to disk. The toast on failure carries only the I/O
    /// error, never any credential value.
    fn persist_settings(&mut self, cx: &mut Context<Self>) {
        self.settings.source = self.source_choice.stored().to_owned();
        if let Err(err) = save_settings(&self.settings) {
            let message = format!("Settings not saved · {err}");
            self.status = message.clone();
            self.show_toast(message, ToastKind::Error, cx);
        }
    }

    /// Coalesce credential edits into one write roughly 500 ms after typing
    /// stops.
    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        self.save_gen = self.save_gen.wrapping_add(1);
        let generation = self.save_gen;
        self.save_timer = Some(cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                cx.background_executor().timer(SAVE_DEBOUNCE).await;
                let _ = this.update(cx, |this, cx| {
                    if this.save_gen != generation {
                        return;
                    }
                    this.capture_account(cx);
                    this.persist_settings(cx);
                });
            },
        ));
    }

    fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.settings_open {
            return;
        }
        self.capture_account(cx);
        self.persist_settings(cx);
        self.settings_open = false;
        // Remove focus from the now-hidden account fields so typing cannot
        // reach the masked key field while the modal is closed.
        window.blur(cx);
        // ...but keep a focus target so Escape/Back still reaches the root.
        window.focus(&self.back_focus, cx);
        cx.notify();
    }

    /// Restore a stored session once at startup, off the UI thread. Failures
    /// are informational rather than errors.
    fn maybe_restore_auth(&mut self, cx: &mut Context<Self>) {
        if self.source_choice.kind().is_none() {
            return;
        }
        let account = self.settings.account(self.source_choice.stored());
        if account.user.trim().is_empty() || account.key.trim().is_empty() {
            return;
        }
        self.begin_auth(true, cx);
    }

    fn begin_auth(&mut self, silent: bool, cx: &mut Context<Self>) {
        if self.signing_in {
            return;
        }
        let Some(kind) = self.source_choice.kind() else {
            return;
        };
        if !silent {
            let user = self.user.read(cx).as_str().to_owned();
            let key = self.key.text.clone();
            if let Ok(mut credentials) = self.credentials.lock() {
                credentials.user = user;
                credentials.key = key;
                credentials.logged_in = false;
            }
        }
        let http = match self.http.clone() {
            Some(http) => http,
            None => match HttpBooru::new(kind, Arc::clone(&self.credentials)) {
                Ok(http) => {
                    let http = Arc::new(http);
                    self.http = Some(http.clone());
                    http
                }
                Err(err) => {
                    self.status = err.to_string();
                    self.show_toast(format!("Sign-in failed · {err}"), ToastKind::Error, cx);
                    return;
                }
            },
        };
        self.bump_auth_epoch();
        let generation = self.sign_in_gen;
        self.sign_in_silent = silent;
        self.signing_in = true;
        self.signing_started = Some(Instant::now());
        self.status = if silent {
            format!("Restoring {} session…", kind.name())
        } else {
            format!("Signing in to {}…", kind.name())
        };
        let (tx, rx) = mpsc::channel();
        self.sign_in_job = Some((generation, rx));
        std::thread::spawn(move || {
            let result = http.authenticate().map_err(|err| err.to_string());
            let _ = tx.send((generation, result));
        });
        self.sign_in_timer = Some(cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(50))
                        .await;
                    let done = this
                        .update(cx, |this, cx| this.poll_sign_in(cx))
                        .unwrap_or(true);
                    if done {
                        break;
                    }
                }
            },
        ));
        cx.notify();
    }

    fn poll_sign_in(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((job_generation, rx)) = self.sign_in_job.take() else {
            self.signing_in = false;
            self.signing_started = None;
            return true;
        };
        if job_generation != self.sign_in_gen {
            self.signing_in = false;
            self.signing_started = None;
            return true;
        }
        match rx.try_recv() {
            Ok((generation, result)) => {
                if generation != self.sign_in_gen {
                    self.signing_in = false;
                    self.signing_started = None;
                    return true;
                }
                self.signing_in = false;
                self.signing_started = None;
                let silent = self.sign_in_silent;
                let label = self.source_choice.label();
                match result {
                    Ok(()) => {
                        // A guest browsing limit and thumbnails that failed
                        // under it should be retried now that the account is
                        // authenticated.
                        self.guest_capped = false;
                        self.more_error = None;
                        self.thumb_failed.clear();
                        self.capture_account(cx);
                        self.status = format!("Signed in to {label}");
                        self.show_toast(
                            format!("Signed in to {label}"),
                            ToastKind::Success,
                            cx,
                        );
                        self.persist_settings(cx);
                    }
                    Err(err) => {
                        // Make sure a failed attempt (or a late success from
                        // an older attempt) does not leave the source looking
                        // authenticated.
                        if let Some(http) = &self.http {
                            http.deauthenticate();
                        }
                        if silent {
                            // A failed silent restore is not an alarm.
                            self.status = "Not signed in · sign in".to_owned();
                            self.show_toast(
                                format!("Not signed in to {label}"),
                                ToastKind::Info,
                                cx,
                            );
                        } else {
                            self.status = format!("Sign-in failed · {err}");
                            self.show_toast(
                                format!("Sign-in failed · {err}"),
                                ToastKind::Error,
                                cx,
                            );
                        }
                    }
                }
                cx.notify();
                true
            }
            Err(TryRecvError::Empty) => {
                self.sign_in_job = Some((job_generation, rx));
                // Keep the animated "Signing in…" text moving.
                cx.notify();
                false
            }
            Err(TryRecvError::Disconnected) => {
                self.signing_in = false;
                self.signing_started = None;
                self.status = "Sign-in failed · the request worker stopped".to_owned();
                self.show_toast("Sign-in failed · worker stopped", ToastKind::Error, cx);
                cx.notify();
                true
            }
        }
    }

    fn sign_in(&mut self, cx: &mut Context<Self>) {
        if self.signing_in {
            return;
        }
        if self.source_choice.kind().is_none() {
            self.show_toast("Fixtures need no sign-in", ToastKind::Info, cx);
            return;
        }
        // A failed sign-in keeps the typed values in the fields; the stored
        // file is only rewritten after success (or by the edit debounce).
        self.capture_account(cx);
        self.begin_auth(false, cx);
    }

    fn sign_out(&mut self, cx: &mut Context<Self>) {
        let Some(kind) = self.source_choice.kind() else {
            self.show_toast("Fixtures need no sign-in", ToastKind::Info, cx);
            return;
        };
        // Cancel any in-flight restore/sign-in first.
        let pending_auth = self.sign_in_job.take();
        self.sign_in_timer = None;
        self.signing_in = false;
        self.signing_started = None;
        self.bump_auth_epoch();
        if let Some(http) = &self.http {
            http.deauthenticate();
        }
        // Gelbooru attaches user_id/api_key whenever they are present, so the
        // shared credentials must be cleared too, not just the login flag.
        if let Ok(mut credentials) = self.credentials.lock() {
            credentials.user.clear();
            credentials.key.clear();
            credentials.logged_in = false;
        }
        *self.settings.account_mut(self.source_choice.stored()) = StoredAccount::default();
        self.set_account_fields("", "", cx);
        self.paste.update(cx, |state, cx| state.emplace("", cx));
        self.paste_hint = None;
        self.last_parsed_paste.clear();
        self.status = format!("Signed out of {}", kind.name());
        self.show_toast(
            format!("Signed out of {}", kind.name()),
            ToastKind::Info,
            cx,
        );
        self.persist_settings(cx);
        // A worker that was already authenticating still finishes; wait for
        // its result and clear whatever session it established. The epoch
        // check keeps a newer sign-in from being clobbered.
        if let Some((_, rx)) = pending_auth {
            if let Some(http) = self.http.clone() {
                let sign_out_epoch = self.auth_epoch.load(Ordering::SeqCst);
                let epoch = Arc::clone(&self.auth_epoch);
                std::thread::spawn(move || {
                    let _ = rx.recv();
                    if epoch.load(Ordering::SeqCst) == sign_out_epoch {
                        http.deauthenticate();
                    }
                });
            }
        }
    }

    /// Bump both the UI generation and its cross-thread mirror.
    fn bump_auth_epoch(&mut self) {
        self.sign_in_gen = self.sign_in_gen.wrapping_add(1);
        self.auth_epoch.fetch_add(1, Ordering::SeqCst);
    }
}

impl EntityInputHandler for Root {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let field = self.active_field_mut(window)?;
        let len = utf8_to_utf16_offset(&field.text, field.text.len());
        let start = range.start.min(len);
        let end = range.end.min(len).max(start);
        *adjusted_range = Some(start..end);
        let start = utf16_to_utf8_offset(&field.text, start);
        let end = utf16_to_utf8_offset(&field.text, end);
        Some(field.text[start..end].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let field = self.active_field_mut(window)?;
        let range = field.selected_range();
        Some(UTF16Selection {
            range: utf8_to_utf16_offset(&field.text, range.start)
                ..utf8_to_utf16_offset(&field.text, range.end),
            reversed: field.anchor > field.cursor,
        })
    }

    fn marked_text_range(
        &self,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        let field = self.active_field(window)?;
        let range = field.marked.clone()?;
        Some(
            utf8_to_utf16_offset(&field.text, range.start)
                ..utf8_to_utf16_offset(&field.text, range.end),
        )
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(field) = self.active_field_mut(window) {
            field.marked = None;
            cx.notify();
        }
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(field) = self.active_field_mut(window) else {
            return;
        };
        let len = utf8_to_utf16_offset(&field.text, field.text.len());
        let range = range.unwrap_or_else(|| {
            let selected = field.selected_range();
            utf8_to_utf16_offset(&field.text, selected.start)
                ..utf8_to_utf16_offset(&field.text, selected.end)
        });
        let start = range.start.min(len);
        let end = range.end.min(len).max(start);
        let start = utf16_to_utf8_offset(&field.text, start);
        let end = utf16_to_utf8_offset(&field.text, end);
        field.replace(start..end, text);
        cx.notify();
        self.schedule_save(cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
        _new_selected_range: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(field) = self.active_field_mut(window) else {
            return;
        };
        let len = utf8_to_utf16_offset(&field.text, field.text.len());
        let range = range.unwrap_or_else(|| {
            let selected = field.selected_range();
            utf8_to_utf16_offset(&field.text, selected.start)
                ..utf8_to_utf16_offset(&field.text, selected.end)
        });
        let start = range.start.min(len);
        let end = range.end.min(len).max(start);
        let start = utf16_to_utf8_offset(&field.text, start);
        let end = utf16_to_utf8_offset(&field.text, end);
        field.replace(start..end, new_text);
        field.marked = Some(field.cursor - new_text.len()..field.cursor);
        cx.notify();
        self.schedule_save(cx);
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(field) = self.active_field_mut(window) else {
            return;
        };
        let len = utf8_to_utf16_offset(&field.text, field.text.len());
        let start = range_utf16.start.min(len);
        let end = range_utf16.end.min(len).max(start);
        field.anchor = utf16_to_utf8_offset(&field.text, start);
        field.cursor = utf16_to_utf8_offset(&field.text, end);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(element_bounds)
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let field = self.active_field_mut(window)?;
        Some(utf8_to_utf16_offset(&field.text, field.text.len()))
    }

    fn text_length_utf16(
        &mut self,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let field = self.active_field_mut(window)?;
        Some(utf8_to_utf16_offset(&field.text, field.text.len()))
    }

    fn accepts_text_input(&self, window: &mut Window, _cx: &mut Context<Self>) -> bool {
        self.key.focus.is_focused(window)
    }
}

impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(target_os = "android")]
        {
            // Fold the page background into the swapchain clear instead of
            // painting a full-window quad through the primitive shader (that
            // quad alone measured ~7 ms of GPU time on Adreno).
            let background = if self.page == Page::Detail {
                [0.0, 0.0, 0.0, 1.0]
            } else {
                [0x14 as f32 / 255.0, 0x14 as f32 / 255.0, 0x14 as f32 / 255.0, 1.0]
            };
            gpui_ce_wgpu::set_clear_color(background);
        }
        let available = window.viewport_size();
        let (top, bottom, left, right) = window_safe_area(window);
        // Paint the insets with the page's own background so the status bar
        // does not sit on a black band above the app. Android folds this into
        // the renderer's clear colour instead (see the top of this fn).
        #[cfg(not(target_os = "android"))]
        let background = if self.page == Page::Detail {
            rgb(0x000000)
        } else {
            rgb(0x181818)
        };

        // Content stays inside the safe area. Full-window overlays (the
        // settings scrim) are siblings of this padded layer so they can cover
        // the status-bar band; the settings card re-applies the same insets
        // inside its scrim.
        let content = div()
            .size_full()
            .pt(px(top))
            .pb(px(bottom))
            .pl(px(left))
            .pr(px(right))
            .child(self.render_root(window, cx));

        let settings = if self.settings_open {
            self.settings_modal(
                available.width.as_f32(),
                available.height.as_f32(),
                window,
                cx,
            )
        } else {
            div().id("settings-hidden").into_any_element()
        };
        // The toast is window-level too; adding the top inset keeps it at the
        // same visual height it had inside the padded content.
        let toast = self.toast_banner(top);

        let root = div()
            .relative()
            .size_full()
            // The settings card and toast are now siblings of `render_root`,
            // so keep the root's text colour for the text they don't colour
            // themselves.
            .text_color(rgb(0xdddddd));
        // Android folds the page background into the renderer's clear colour
        // (see the clear-colour call at the top of this fn); painting it as a
        // full-window quad cost ~7 ms of GPU time on Adreno.
        #[cfg(not(target_os = "android"))]
        let root = root.bg(background);
        root.child(content)
            .child(settings)
            .children(toast)
            .into_any_element()
    }
}

/// One client-side titlebar button: a fixed 32 px tall hit target with a
/// hover tint. `action` receives the window so minimize/maximize/close need no
/// view state.
#[cfg(target_os = "linux")]
fn window_button(
    id: &'static str,
    icon: &'static str,
    hover_bg: gpui::Rgba,
    hover_text: Option<gpui::Rgba>,
    action: impl Fn(&mut Window) + 'static,
) -> gpui::AnyElement {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .flex_none()
        .h(px(32.0))
        .w(px(36.0))
        .rounded_md()
        .bg(rgb(0x2a2a2a))
        .text_color(rgb(0xdddddd))
        .cursor_pointer()
        .hover(move |style| {
            let style = style.bg(hover_bg);
            match hover_text {
                Some(color) => style.text_color(color),
                None => style,
            }
        })
        .transitions(|transitions| transitions.bg(millis(120)))
        .active(|style| style.opacity(0.85))
        .child(icon)
        .on_click(move |_, window, _| action(window))
        .into_any_element()
}

/// The minimize / maximize-restore / close group drawn at the far right of the
/// top bar. Hidden entirely unless the window actually uses client-side
/// decorations (see the caller), and per-button hidden when the platform says
/// the control is unsupported.
#[cfg(target_os = "linux")]
fn window_controls(window: &Window) -> gpui::AnyElement {
    let supported = window.window_controls();
    let maximized = window.is_maximized();
    let mut controls = div()
        .id("window-controls")
        .flex()
        .items_center()
        .gap_1()
        .flex_none();
    if supported.minimize {
        controls = controls.child(window_button(
            "window-minimize",
            "–",
            rgb(0x3a3a3a),
            None,
            |window| window.minimize_window(),
        ));
    }
    if supported.maximize {
        let icon = if maximized { "❐" } else { "□" };
        controls = controls.child(window_button(
            "window-maximize",
            icon,
            rgb(0x3a3a3a),
            None,
            |window| {
                window.zoom_window();
                // Force a frame so the icon reflects the new state even if the
                // platform's ConfigureNotify arrives a frame later.
                window.refresh();
            },
        ));
    }
    controls = controls.child(window_button(
        "window-close",
        "✕",
        rgb(0xc42b1c),
        Some(rgb(0xffffff)),
        |window| window.remove_window(),
    ));
    controls.into_any_element()
}

/// Invisible hit strips for resizing a client-decorated window. Returns `None`
/// under server-side decorations, when the window is not resizable, or when all
/// four edges are tiled. Tiled sides (and corners touching them) are skipped,
/// and the right strip is 4 px wide so it does not steal the grid scrollbar.
#[cfg(target_os = "linux")]
fn resize_edge_zones(window: &Window) -> Option<gpui::AnyElement> {
    if !window.is_resizable() {
        return None;
    }
    let gpui::Decorations::Client { tiling } = window.window_decorations() else {
        return None;
    };
    if tiling.top && tiling.bottom && tiling.left && tiling.right {
        return None;
    }

    const SIDE: f32 = 6.0;
    const RIGHT: f32 = 4.0;
    const CORNER: f32 = 10.0;
    let size = window.viewport_size();
    let width = size.width.as_f32();
    let height = size.height.as_f32();

    let mut zones: Vec<gpui::AnyElement> = Vec::new();
    let mut push = |id: &'static str, edge: gpui::ResizeEdge, x: f32, y: f32, w: f32, h: f32| {
        zones.push(
            div()
                .id(id)
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(w))
                .h(px(h))
                .cursor(gpui::CursorStyle::from(edge))
                .on_mouse_down(gpui::MouseButton::Left, move |_, window, _| {
                    window.start_window_resize(edge);
                })
                .into_any_element(),
        );
    };

    if !tiling.top {
        push("resize-top", gpui::ResizeEdge::Top, 0.0, 0.0, width, SIDE);
    }
    if !tiling.bottom {
        let y = (height - SIDE).max(0.0);
        push("resize-bottom", gpui::ResizeEdge::Bottom, 0.0, y, width, SIDE);
    }
    if !tiling.left {
        push("resize-left", gpui::ResizeEdge::Left, 0.0, 0.0, SIDE, height);
    }
    if !tiling.right {
        let x = (width - RIGHT).max(0.0);
        push("resize-right", gpui::ResizeEdge::Right, x, 0.0, RIGHT, height);
    }
    // Corners are pushed last so they win hit-testing over the edge strips.
    if !tiling.top && !tiling.left {
        push(
            "resize-top-left",
            gpui::ResizeEdge::TopLeft,
            0.0,
            0.0,
            CORNER,
            CORNER,
        );
    }
    if !tiling.top && !tiling.right {
        let x = (width - CORNER).max(0.0);
        push(
            "resize-top-right",
            gpui::ResizeEdge::TopRight,
            x,
            0.0,
            CORNER,
            CORNER,
        );
    }
    if !tiling.bottom && !tiling.left {
        let y = (height - CORNER).max(0.0);
        push(
            "resize-bottom-left",
            gpui::ResizeEdge::BottomLeft,
            0.0,
            y,
            CORNER,
            CORNER,
        );
    }
    if !tiling.bottom && !tiling.right {
        let x = (width - CORNER).max(0.0);
        let y = (height - CORNER).max(0.0);
        push(
            "resize-bottom-right",
            gpui::ResizeEdge::BottomRight,
            x,
            y,
            CORNER,
            CORNER,
        );
    }

    Some(
        div()
            .id("resize-edges")
            .absolute()
            .inset_0()
            .children(zones)
            .into_any_element(),
    )
}

/// Builds the shell view in a host-provided window (the Android host calls
/// this from `gpui_ce_mobile`'s `on_open_window`).
pub fn open_shell(cx: &mut App) -> gpui::Entity<Root> {
    // Hosts that do not run `run_desktop` still need the editor key bindings
    // for the search and credential fields.
    cx.bind_keys(default_bindings().as_keybindings(Some(DEFAULT_INPUT_CONTEXT)));
    // Escape/Android Back is an action so it also works with no focus.
    cx.bind_keys([gpui::KeyBinding::new("escape", Back, None)]);
    cx.new(Root::new)
}

/// Desktop entry point: installs the Linux windowing platform, binds the
/// input defaults, and opens [`Root`] with client-side decorations.
#[cfg(not(target_os = "android"))]
pub fn run_desktop() {
    #[cfg(target_os = "linux")]
    let application = gpui_platform::linux(gpui::WindowingModes::X11);
    #[cfg(not(target_os = "linux"))]
    let application = gpui_platform::application();
    application
        .run(|cx: &mut App| {
            cx.bind_keys(default_bindings().as_keybindings(Some(DEFAULT_INPUT_CONTEXT)));
            cx.bind_keys([gpui::KeyBinding::new("escape", Back, None)]);
            #[allow(unused_mut)]
            let mut options = WindowOptions::default();
            // Linux compositors support client-side decorations; draw the
            // titlebar and window buttons ourselves. Other platforms keep the
            // default decorated window.
            #[cfg(target_os = "linux")]
            {
                options.window_decorations = Some(gpui::WindowDecorations::Client);
            }
            cx.open_window(options, |_window, cx| cx.new(Root::new))
                .unwrap();
            cx.activate(true);
        });
}
