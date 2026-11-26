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
    Animation, AnimationExt, App, Bounds, ClipboardItem, Context, ElementInputHandler,
    EntityInputHandler, FocusHandle, Focusable as _, ImageSource, IntoElement, KeyDownEvent,
    ObjectFit, Pixels, Point, Render, ScrollHandle, SpringAnimation, Subscription, SurfaceSource,
    Task, Transformation,
    UTF16Selection, Window, WindowOptions, canvas, div, ease_out_quint, img, millis,
    prelude::*, px, radians, rgb, rgba, spring, surface, svg, utf16_to_utf8_offset,
    utf8_to_utf16_offset,
};
use gpui_ce_elements::editable_text::{
    EditableTextState, StringStorage, TextChanged,
    actions::{DEFAULT_INPUT_CONTEXT, default_bindings},
    text_input,
};
use gpui_ce_wgpu::WgpuContextHandle;
use leafbooru_core::{
    AppState, BooruKind, BooruSource, DiskCache, FixtureSource, HttpBooru, MediaVariant,
    Page as ResultPage, Post, PostId, SearchQuery, SourceCredentials, StoredAccount,
    StoredSettings, TagKind, config_path, load_settings, save_settings, waterfall_layout,
    SOURCE_FIXTURE, SOURCE_GELBOORU, SOURCE_SANKAKU,
};
use mpv_engine::{Engine, ExportOptions, PlaybackEvent};
use wgpu_external_frame::dma_buf::{DmaBufFormat, DmaBufFrame, DmaBufImporter, DmaBufPlane};

const SPACING: f32 = 4.0;
const MAX_TILE_EXTENT: f32 = 280.0;
const PREFETCH: usize = 5;
const THUMBNAIL_LIMIT: usize = 80;
const THUMB_WORKERS: usize = 4;
const TOAST_LIFETIME: Duration = Duration::from_millis(3000);
const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);

/// A 270° arc over a faint full ring. GPUI rasterizes it as an alpha mask and
/// tints it with the element's `text_color`, so the two stroke opacities keep
/// their contrast after tinting.
/// A classic segmented spinner: twelve radial dashes with a fading tail. The
/// SVG is a single alpha mask, so the opacities survive tinting.
const SPINNER_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><line x1="17.20" y1="12.00" x2="21.40" y2="12.00" stroke="#fff" stroke-width="2.6" stroke-linecap="round" stroke-opacity="1.00"/><line x1="16.50" y1="14.60" x2="20.14" y2="16.70" stroke="#fff" stroke-width="2.6" stroke-linecap="round" stroke-opacity="0.92"/><line x1="14.60" y1="16.50" x2="16.70" y2="20.14" stroke="#fff" stroke-width="2.6" stroke-linecap="round" stroke-opacity="0.84"/><line x1="12.00" y1="17.20" x2="12.00" y2="21.40" stroke="#fff" stroke-width="2.6" stroke-linecap="round" stroke-opacity="0.76"/><line x1="9.40" y1="16.50" x2="7.30" y2="20.14" stroke="#fff" stroke-width="2.6" stroke-linecap="round" stroke-opacity="0.68"/><line x1="7.50" y1="14.60" x2="3.86" y2="16.70" stroke="#fff" stroke-width="2.6" stroke-linecap="round" stroke-opacity="0.60"/><line x1="6.80" y1="12.00" x2="2.60" y2="12.00" stroke="#fff" stroke-width="2.6" stroke-linecap="round" stroke-opacity="0.52"/><line x1="7.50" y1="9.40" x2="3.86" y2="7.30" stroke="#fff" stroke-width="2.6" stroke-linecap="round" stroke-opacity="0.44"/><line x1="9.40" y1="7.50" x2="7.30" y2="3.86" stroke="#fff" stroke-width="2.6" stroke-linecap="round" stroke-opacity="0.36"/><line x1="12.00" y1="6.80" x2="12.00" y2="2.60" stroke="#fff" stroke-width="2.6" stroke-linecap="round" stroke-opacity="0.28"/><line x1="14.60" y1="7.50" x2="16.70" y2="3.86" stroke="#fff" stroke-width="2.6" stroke-linecap="round" stroke-opacity="0.20"/><line x1="16.50" y1="9.40" x2="20.14" y2="7.30" stroke="#fff" stroke-width="2.6" stroke-linecap="round" stroke-opacity="0.12"/></svg>"##;

/// A small rotating spinner. `id` must be unique and stable per call site.
///
/// Each visible spinner schedules display frames, and every animation frame
/// re-renders the whole Root view. Keep spinners few and small; never put one
/// in every tile. Under reduce motion the repeating animation rests at its
/// start progress, which still draws the static segmented ring.
fn spinner(id: &'static str, size: f32, color: gpui::Rgba) -> gpui::AnyElement {
    svg()
        .data(SPINNER_SVG)
        .size(px(size))
        .flex_none()
        .text_color(color)
        .with_animation(
            id,
            // No with_max_fps: each capped animation owns its own timer and
            // notifies independently of vsync, so two indicators double the
            // renders (and judder on 75 Hz). request_animation_frame is
            // coalesced to one render per display frame.
            Animation::new(millis(1200)).repeat_synced(),
            |icon, delta| {
                // Draw-only rotation: layout and hitbox stay put.
                icon.with_transformation(Transformation::rotate(radians(360.0 * delta)))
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

/// Small translucent info chip over a grid tile.
fn tile_info_chip(text: String) -> gpui::AnyElement {
    div()
        .flex_none()
        .p(px(4.0))
        .rounded(px(4.0))
        .bg(rgba(0x00000073))
        .text_size(px(10.0))
        .text_color(rgba(0xffffffb3))
        .child(text)
        .into_any_element()
}

/// Tinted, translucent tag badge over a grid tile. The inner label truncates
/// with an ellipsis at `max_width`.
fn tile_tag_badge(
    text: String,
    color: gpui::Rgba,
    background: gpui::Rgba,
    border: gpui::Rgba,
    max_width: f32,
) -> gpui::AnyElement {
    div()
        .flex_none()
        .max_w(px(max_width))
        .px(px(5.0))
        .py(px(2.0))
        .rounded(px(6.0))
        .bg(background)
        .border_1()
        .border_color(border)
        .text_size(px(10.0))
        .text_color(color)
        .child(div().truncate().child(text))
        .into_any_element()
}

/// The detail page's loading state: the grid thumbnail as a dim preview with
/// either a determinate byte-progress bar or the spinner, plus the pending
/// label. Never fetches anything; progress arrives from the 50 ms poller.
fn detail_loading_view(
    pending_label: &'static str,
    preview_path: Option<PathBuf>,
    progress: Option<(u64, Option<u64>)>,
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
        view = view.child(
            img(path)
                .absolute()
                .inset_0()
                .size_full()
                .object_fit(ObjectFit::Contain)
                .opacity(0.4),
        );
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum VideoMode {
    Export,
    Software,
}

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
    /// Prepared media file, reused when falling back from export to software.
    path: PathBuf,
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

struct Root {
    state: AppState,
    source_choice: SourceChoice,
    credentials: Arc<Mutex<SourceCredentials>>,
    http: Option<Arc<HttpBooru>>,
    query: gpui::Entity<EditableTextState>,
    user: gpui::Entity<EditableTextState>,
    key: TextField,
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
    detail_job: Option<Receiver<(PostId, leafbooru_core::Result<PathBuf>)>>,
    detail_timer: Option<Task<()>>,
    detail_poll_active: bool,
    detail_scroll: ScrollHandle,
    scroll: ScrollHandle,
    last_width: f32,
    /// Last grid scroll offset and whether the grid is actively moving. Tile
    /// info/tag overlays are hidden during movement and restored shortly
    /// after it stops; rebuilding many text chips per frame is a scroll cost.
    grid_scroll_last: f32,
    grid_scroll_active: bool,
    grid_scroll_timer: Option<Task<()>>,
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
        let cache_root = std::env::temp_dir().join("leafbooru-gpui-cache");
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
        let mut root = Self {
            state,
            source_choice,
            credentials,
            http,
            query,
            user,
            key,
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
            detail_job: None,
            detail_timer: None,
            detail_poll_active: false,
            detail_scroll: ScrollHandle::new(),
            scroll: ScrollHandle::new(),
            last_width: 0.0,
            grid_scroll_last: 0.0,
            grid_scroll_active: false,
            grid_scroll_timer: None,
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
            video: None,
            wake: Arc::new(AtomicBool::new(false)),
            timer: None,
            search_job: None,
            search_query: String::new(),
            search_timer: None,
            searching: false,
        };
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
        let cache = DiskCache::new(std::env::temp_dir().join("leafbooru-gpui-cache"))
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
        self.forced_software = false;
        self.chrome = true;
        self.options_open = false;
        self.reset_detail_media();
        cx.notify();
    }

    /// Leave the detail page and bring the post that was open back into view.
    /// The post ID is captured before closing: indices shift as pages stream in.
    fn close_detail(&mut self, cx: &mut Context<Self>) {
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

    fn stop_video(&mut self) {
        self.video = None;
        self.timer = None;
    }

    /// Poll mpv for new render work and events at display rate. The timer
    /// never repaints on its own: a frame, an mpv event, or (while the first
    /// frame is still pending) a slow safety-net tick is the only reason to
    /// notify, so a paused video leaves the rest of the UI to its own
    /// animations at full speed.
    fn spawn_video_timer(&mut self, cx: &mut Context<Self>) {
        self.timer = Some(cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
            let mut ticks = 0u32;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                ticks = ticks.wrapping_add(1);
                // Before the first frame is presented, poll slowly for the
                // startup nudge / export fallback even if nothing animates.
                let startup_poll = ticks % 8 == 0;
                let alive = this
                    .update(cx, move |this, cx| {
                        let Some(video) = this.video.as_mut() else {
                            return false;
                        };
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
                                        this.status =
                                            format!("playback failed: {message}");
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

    fn start_video(&mut self, path: PathBuf, width: u32, height: u32, cx: &mut Context<Self>) {
        if self.forced_software {
            self.start_software_video(path, width, height, cx);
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
            self.start_software_video(path, width, height, cx);
            return;
        }
        // Pause before the queued load so audio does not start over the
        // buffering spinner; the first presented frame unpauses.
        if let Err(err) = engine.set_paused(true) {
            self.status = format!("mpv pause failed: {err}");
        }
        if let Err(err) = engine.load_when_ready(&path.to_string_lossy()) {
            self.status = format!("mpv load failed: {err}");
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
            path,
            frame_no: 0,
            frame_pending: false,
            startup_nudged: false,
            update_hits: 0,
            work_ms: 0.0,
            buffer: Vec::new(),
        });
        self.spawn_video_timer(cx);
    }

    fn start_software_video(
        &mut self,
        path: PathBuf,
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
        if let Err(err) = engine.load_when_ready(&path.to_string_lossy()) {
            self.status = format!("mpv load failed: {err}");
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
            path,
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
                let path = video.path.clone();
                let (width, height) = video.size;
                self.forced_software = true;
                self.video = None;
                self.start_software_video(path, width, height, cx);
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
    fn toast_banner(&self) -> Option<gpui::AnyElement> {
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
                .top(px(64.0))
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
        let card_width = (viewport_width - 32.0).min(560.0).max(160.0);
        let card_max_height = (viewport_height * 0.8).max(200.0);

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
            .flex()
            .items_center()
            .justify_center()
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
            let frames = self.video.as_ref().map(|video| video.frame_no).unwrap_or(0);
            let delta = frames.saturating_sub(self.perf_video_frames_seen);
            self.perf_video_fps = if self.video.is_some() {
                delta as f32 / dt
            } else {
                0.0
            };
            self.perf_video_frames_seen = frames;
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
        self.poll_video(window, cx);

        let top = if detail_mode {
            None
        } else {
            Some(
                div()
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
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.settings_open = true;
                                this.settings_gen = this.settings_gen.wrapping_add(1);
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
                                    cx.notify();
                                }
                            })),
                    )
                        .into_any_element(),
            )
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

        let body = if detail_mode {
            self.detail_view(window_width, window_height, cx)
        } else {
            self.grid_view(width, viewport_height, cx)
        };
        let toast = self.toast_banner();
        let progress_bar = (!detail_mode && (self.searching || self.more_loading))
            .then(|| grid_progress_bar(cx.reduce_motion()));

        let mut root = div()
            .id("root")
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(if detail_mode {
                rgb(0x000000)
            } else {
                rgb(0x141414)
            })
            .text_color(rgb(0xdddddd))
            .on_key_down(cx.listener(Self::handle_key_down));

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
        root.child(settings).children(toast).into_any_element()
    }

    /// Keyboard navigation shared by the grid and the fullscreen detail page.
    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        if key == "escape" && self.settings_open {
            self.close_settings(window, cx);
            return;
        }
        if self.page == Page::Detail {
            // The detail page is fullscreen and renders no text fields (the
            // grid search box is gone), so navigation keys are unambiguous.
            match key {
                "escape" => {
                    // First Esc dismisses the open details sheet; a second
                    // one leaves the detail page.
                    if self.sheet_open
                        || self
                            .sheet_visible_until
                            .is_some_and(|until| Instant::now() < until)
                    {
                        self.set_sheet_open(false, cx);
                    } else {
                        self.close_detail(cx);
                    }
                    return;
                }
                "d" => {
                    let open = self.sheet_open;
                    self.set_sheet_open(!open, cx);
                    return;
                }
                "left" => {
                    if let Some(index) = self.detail {
                        if index > 0 {
                            self.select_detail(index - 1, cx);
                        }
                    }
                    return;
                }
                "right" => {
                    if let Some(index) = self.detail {
                        if index + 1 < self.state.post_count() {
                            self.select_detail(index + 1, cx);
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
            let control = event.keystroke.modifiers.control;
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
        // Hide tile overlays while the grid is moving; rebuilding many text
        // chips per frame competes with image uploads. They return ~180 ms
        // after scrolling stops.
        let scroll_now = self.scroll.offset().y.as_f32();
        if (scroll_now - self.grid_scroll_last).abs() > 0.5 {
            self.grid_scroll_last = scroll_now;
            self.grid_scroll_active = true;
            self.grid_scroll_timer = Some(cx.spawn(
                async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                    cx.background_executor()
                        .timer(Duration::from_millis(180))
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        this.grid_scroll_active = false;
                        cx.notify();
                    });
                },
            ));
        }
        let show_overlays = tile_overlays_enabled() && !self.grid_scroll_active;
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
                    img(path.clone())
                        // Animated GIF/WebP frames are stored per element id;
                        // without one gpui shows only the first frame.
                        .id(("thumb-img", id))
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
                        })
                        .with_animation(
                            ("thumb-in", id),
                            Animation::new(millis(150)).with_easing(ease_out_quint()),
                            |image, delta| image.opacity(delta),
                        )
                        .into_any_element()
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
                let debug_label = std::env::var_os("LEAFBOORU_DEBUG_TILES").map(|_| {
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
                // Flutter-style overlays: info chips along the top, tag badges
                // along the bottom, all absolute inside the image area and
                // below the transparent click layer.
                let mut ai_created = false;
                let mut copyright_name: Option<String> = None;
                let mut artist: Option<(String, u32)> = None;
                let mut artist_extra: usize = 0;
                for tag in &post.tags {
                    // Case-insensitive without allocating: this runs for
                    // every tag of every visible tile.
                    if !ai_created
                        && (tag.name.eq_ignore_ascii_case("ai-created")
                            || tag.name.eq_ignore_ascii_case("ai_created"))
                    {
                        ai_created = true;
                    }
                    match tag.kind {
                        TagKind::Copyright if copyright_name.is_none() => {
                            copyright_name = Some(tag.name.clone());
                        }
                        TagKind::Artist if artist.is_none() => {
                            artist = Some((tag.name.clone(), tag.count));
                        }
                        TagKind::Artist => artist_extra += 1,
                        _ => {}
                    }
                }
                let extension = tile_extension(post);
                let mut info_row = div()
                    .flex()
                    .items_start()
                    .gap(px(2.0))
                    .w_full()
                    .p(px(4.0));
                if let Some(size) = post.file_size {
                    info_row = info_row.child(tile_info_chip(human_file_size_compact(size)));
                }
                if post.width > 0 && post.height > 0 {
                    info_row = info_row.child(tile_info_chip(human_readable_resolution(
                        post.width,
                        post.height,
                    )));
                }
                if let Some(extension) = extension.as_ref() {
                    info_row = info_row.child(tile_info_chip(extension.clone()));
                }
                info_row = info_row.child(div().flex_1());
                if let Some(duration) = post.duration_ms {
                    let lowered_extension = extension.as_deref().map(str::to_ascii_lowercase);
                    let marker = if post.is_video() {
                        Some("▶")
                    } else if matches!(lowered_extension.as_deref(), Some("gif") | Some("webp")) {
                        Some("GIF")
                    } else {
                        None
                    };
                    let label = match marker {
                        Some(marker) => format!("{marker} {}", compact_duration(duration)),
                        None => compact_duration(duration),
                    };
                    info_row = info_row.child(tile_info_chip(label));
                }
                let mut tag_row = div()
                    .flex()
                    .flex_wrap()
                    .items_end()
                    .gap(px(4.0))
                    .w_full()
                    .p(px(4.0));
                let mut has_badges = false;
                if ai_created {
                    tag_row = tag_row.child(tile_tag_badge(
                        "AI".to_owned(),
                        rgb(0xf59e0b),
                        rgba(0x1d130184),
                        rgba(0xf59e0b59),
                        80.0,
                    ));
                    has_badges = true;
                }
                if let Some(name) = copyright_name {
                    tag_row = tag_row.child(tile_tag_badge(
                        name,
                        rgb(0xa855f7),
                        rgba(0x140a1e84),
                        rgba(0xa855f759),
                        100.0,
                    ));
                    has_badges = true;
                }
                if let Some((name, count)) = artist {
                    let suffix = if artist_extra > 0 {
                        format!(" +{artist_extra}")
                    } else {
                        String::new()
                    };
                    tag_row = tag_row.child(tile_tag_badge(
                        format!("{name}{suffix} {count}"),
                        rgb(0xef4444),
                        rgba(0x1d080884),
                        rgba(0xef444459),
                        130.0,
                    ));
                    has_badges = true;
                }
                let mut overlay = div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .flex_col()
                    .justify_between()
                    .child(info_row);
                if has_badges {
                    overlay = overlay.child(tag_row);
                }
                let overlay = show_overlays.then(|| overlay.into_any_element());
                Some(
                    div()
                        .id(format!("tile-{id}"))
                        .absolute()
                        .left(px(x))
                        .top(px(y))
                        .w(px(tile_width))
                        .h(px(height))
                        .overflow_hidden()
                        .rounded_sm()
                        .bg(rgb(0x2b2b2b))
                        .border_2()
                        .border_color(rgba(0x00000000))
                        .cursor_pointer()
                        .hover(|style| style.border_color(rgb(0x6ea8ff)))
                        .transitions(|transitions| transitions.border_color(millis(120)))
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
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.select_detail(index, cx);
                                    this.page = Page::Detail;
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
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.guest_capped {
                        this.settings_open = true;
                        this.settings_gen = this.settings_gen.wrapping_add(1);
                        this.settings_scroll
                            .set_offset(gpui::point(px(0.0), px(0.0)));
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
        self.detail_job = None;
        self.detail_timer = None;
        self.detail_poll_active = false;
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
        self.detail_request = Some(id);
        let source = self.state.source();
        let cache_root = std::env::temp_dir().join("leafbooru-gpui-cache");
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
                .is_some_and(|(error_id, _)| *error_id == id);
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
        self.ensure_detail_media(&post, cx);
        // The full file is already cached when `detail_ready` matches, so the
        // engine can be started here without blocking on a network fetch.
        if post.is_video() && self.video.is_none() {
            if let Some((ready_id, path)) = self.detail_ready.clone() {
                if ready_id == post.id {
                    self.start_video(path, post.width, post.height, cx);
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
                    "spinner-detail-video",
                )
            }
        } else if let Some((_, path)) = self
            .detail_ready
            .as_ref()
            .filter(|(ready_id, _)| *ready_id == post.id)
        {
            let path = path.clone();
            let post_id = post.source_id.clone();
            div()
                .id("still")
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    img(path.clone())
                        // Required for animated GIF/WebP frame state.
                        .id(("detail-img", post.id))
                        .size_full()
                        .object_fit(ObjectFit::Contain)
                        .with_loading(|| {
                            div()
                                .size_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child("Loading image…")
                                .into_any_element()
                        })
                        .with_fallback(move || {
                            div()
                                .size_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(format!("Image unavailable · post {post_id}"))
                                .into_any_element()
                        }),
                )
                .with_animation(
                    detail_media_animation_id(post.id, &path),
                    Animation::new(millis(200)).with_easing(ease_out_quint()),
                    |element, delta| element.opacity(delta),
                )
                .into_any_element()
        } else {
            detail_loading_view(
                pending_label,
                loading_preview,
                loading_progress,
                "spinner-detail-still",
            )
        };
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
            div()
                .text_xs()
                .text_color(rgb(0x777777))
                .child("click image to hide · ←/→ browse")
        };

        // Translucent top chrome. It floats above the media and is only built
        // while `chrome` is true.
        let top_chrome = self.chrome.then(|| {
            div()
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
                .child(
                    div()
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
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_detail(cx);
                        })),
                )
                .child(
                    div()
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
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if index > 0 {
                                this.select_detail(index - 1, cx);
                            }
                        })),
                )
                .child(
                    div()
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
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.select_detail(index + 1, cx);
                        })),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(0xcccccc))
                        .child(format!("{} of {}", index + 1, self.state.post_count())),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(0x888888))
                        .child(format!("Post {}", post.source_id)),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(source_color)
                        .child(source_text),
                )
                .child(div().flex_1())
                .child(
                    div()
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
                        })),
                )
                .child(detail_hint)
                .into_any_element()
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
                            .child("⌄")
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

        div()
            .id("detail")
            .relative()
            .w(px(width))
            .h(px(height))
            .overflow_hidden()
            .bg(rgb(0x000000))
            .child(
                div()
                    .id("media")
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .overflow_hidden()
                    .child(
                        div()
                            .id("media-box")
                            .relative()
                            .size_full()
                            .child(media)
                            .child(bottom_overlay)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.chrome = !this.chrome;
                                cx.notify();
                            })),
                    ),
            )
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
        self.render_root(window, cx)
    }
}

fn main() {
    #[cfg(target_os = "linux")]
    let application = gpui_platform::linux(gpui::WindowingModes::X11);
    #[cfg(not(target_os = "linux"))]
    let application = gpui_platform::application();
    application
        .run(|cx: &mut App| {
            cx.bind_keys(default_bindings().as_keybindings(Some(DEFAULT_INPUT_CONTEXT)));
            cx.open_window(WindowOptions::default(), |_window, cx| cx.new(Root::new))
                .unwrap();
            cx.activate(true);
        });
}
