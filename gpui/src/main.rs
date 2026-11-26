use std::any::Any;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use std::ops::Range;

use gpui::{
    App, Bounds, ClipboardItem, Context, ElementInputHandler, EntityInputHandler, FocusHandle,
    Focusable as _, ImageSource, IntoElement, KeyDownEvent, ObjectFit, Pixels, Point, Render,
    ScrollHandle,
    Subscription, SurfaceSource, Task,
    UTF16Selection, Window, WindowOptions, canvas, div, img, prelude::*, px, rgb, rgba, surface,
    utf16_to_utf8_offset, utf8_to_utf16_offset,
};
use gpui_ce_elements::editable_text::{
    EditableTextState, StringStorage, TextChanged,
    actions::{DEFAULT_INPUT_CONTEXT, default_bindings},
    text_input,
};
use gpui_ce_wgpu::WgpuContextHandle;
use leafbooru_core::{
    AppState, BooruKind, BooruSource, DiskCache, FixtureSource, HttpBooru, MediaVariant,
    Page as ResultPage, Post, PostId, SearchQuery, SourceCredentials, TagKind, waterfall_layout,
};
use mpv_engine::{Engine, ExportOptions, PlaybackEvent};
use wgpu_external_frame::dma_buf::{DmaBufFormat, DmaBufFrame, DmaBufImporter, DmaBufPlane};

const SPACING: f32 = 4.0;
const MAX_TILE_EXTENT: f32 = 280.0;
const PREFETCH: usize = 5;
const THUMBNAIL_LIMIT: usize = 80;
const THUMB_WORKERS: usize = 4;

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
            .w(px(260.0))
            .h(px(30.0))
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
    size: (u32, u32),
    importer: Option<DmaBufImporter>,
    started: Instant,
    fallback: Option<PathBuf>,
    frame_no: u64,
    tick: u64,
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
    detail_job: Option<Receiver<(PostId, leafbooru_core::Result<PathBuf>)>>,
    detail_timer: Option<Task<()>>,
    detail_poll_active: bool,
    detail_scroll: ScrollHandle,
    scroll: ScrollHandle,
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
    settings_open: bool,
    chrome: bool,
    options_open: bool,
    hwdec: String,
    forced_software: bool,
    video: Option<VideoSession>,
    timer: Option<Task<()>>,
    search_job: Option<Receiver<leafbooru_core::Result<ResultPage>>>,
    search_query: String,
    search_timer: Option<Task<()>>,
    searching: bool,
}

impl Root {
    fn new(cx: &mut Context<Self>) -> Self {
        let cache_root = std::env::temp_dir().join("leafbooru-gpui-cache");
        let cache = DiskCache::new(&cache_root).expect("cache directory");
        let source = Arc::new(FixtureSource::new(180).discover_video_path());
        let mut state = AppState::new(source, cache);
        state.search("synthetic").ok();
        let query = cx.new(|cx| EditableTextState::new(StringStorage::from("synthetic"), cx));
        let user = cx.new(|cx| EditableTextState::new(StringStorage::default(), cx));
        let subscriptions = vec![
            cx.subscribe(&query, |_, _, _: &TextChanged, cx| cx.notify()),
            cx.subscribe(&user, |_, _, _: &TextChanged, cx| cx.notify()),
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
        Self {
            state,
            source_choice: SourceChoice::Fixture,
            credentials: Arc::new(Mutex::new(SourceCredentials::default())),
            http: None,
            query,
            user,
            key: TextField::new(cx, "API key / password").masked(),
            _subscriptions: subscriptions,
            page: Page::Grid,
            detail: None,
            detail_gen: 0,
            detail_request: None,
            detail_ready: None,
            detail_error: None,
            detail_job: None,
            detail_timer: None,
            detail_poll_active: false,
            detail_scroll: ScrollHandle::new(),
            scroll: ScrollHandle::new(),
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
            thumb_timer: None,
            thumb_poll_active: false,
            more_job: None,
            more_timer: None,
            more_loading: false,
            more_error: None,
            guest_capped: false,
            search_gen: 0,
            status: "synthetic fixtures · offline".to_owned(),
            settings_open: false,
            chrome: true,
            options_open: false,
            hwdec: "default".to_owned(),
            forced_software: false,
            video: None,
            timer: None,
            search_job: None,
            search_query: String::new(),
            search_timer: None,
            searching: false,
        }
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
        self.source_choice = choice;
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
                    let source: Arc<dyn BooruSource> = Arc::new(http.clone());
                    self.state = AppState::new(source, cache);
                    self.http = Some(Arc::new(http));
                    self.query
                        .update(cx, |state, cx| state.emplace("", cx));
                    self.status = format!(
                        "{} selected · sign in, then search",
                        kind.name()
                    );
                }
                Err(err) => self.status = err.to_string(),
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
        cx.notify();
    }

    fn do_search(&mut self, cx: &mut Context<Self>) {
        let query = self.query.read(cx).as_str().trim().to_owned();
        let source_label = self.source_choice.label().to_owned();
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
            self.guest_capped = true;
            self.status =
                "Guest browsing limit reached · sign in to keep browsing".to_owned();
            cx.notify();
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

    fn spawn_video_timer(&mut self, cx: &mut Context<Self>) {
        self.timer = Some(cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(33))
                    .await;
                let alive = this
                    .update(cx, |this, cx| {
                        if this.video.is_some() {
                            cx.notify();
                            true
                        } else {
                            false
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        }));
    }

    fn start_video(&mut self, path: PathBuf, width: u32, height: u32, cx: &mut Context<Self>) {
        if self.forced_software {
            self.start_software_video(path, width, height, cx);
            return;
        }
        let engine = match Engine::video().build() {
            Ok(engine) => Arc::new(engine),
            Err(err) => {
                self.status = format!("mpv init failed: {err}");
                return;
            }
        };
        if let Err(err) = engine.attach_exported_render(
            ExportOptions::new(width.max(1), height.max(1)),
            || {},
        ) {
            self.status = format!("mpv exported render unavailable: {err}");
            self.forced_software = true;
            self.start_software_video(path, width, height, cx);
            return;
        }
        if let Err(err) = engine.load_when_ready(&path.to_string_lossy()) {
            self.status = format!("mpv load failed: {err}");
        }
        self.video = Some(VideoSession {
            engine,
            mode: VideoMode::Export,
            source: None,
            size: (width.max(1), height.max(1)),
            importer: None,
            started: Instant::now(),
            fallback: None,
            frame_no: 0,
            tick: 0,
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
        let engine = match Engine::video().build() {
            Ok(engine) => Arc::new(engine),
            Err(err) => {
                self.status = format!("mpv init failed: {err}");
                return;
            }
        };
        if let Err(err) = engine.attach_sw_render(|| {}) {
            self.status = format!("mpv software render unavailable: {err}");
            return;
        }
        if let Err(err) = engine.load_when_ready(&path.to_string_lossy()) {
            self.status = format!("mpv load failed: {err}");
        }
        self.video = Some(VideoSession {
            engine,
            mode: VideoMode::Software,
            source: None,
            size: (width.max(1), height.max(1)),
            importer: None,
            started: Instant::now(),
            fallback: None,
            frame_no: 0,
            tick: 0,
            buffer: Vec::new(),
        });
        self.spawn_video_timer(cx);
        self.status = "export frames unavailable · software readback".to_owned();
    }

    fn poll_video(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(video) = self.video.as_mut() else {
            return;
        };
        for event in video.engine.pump_events() {
            match event {
                PlaybackEvent::Failed { message, .. } => {
                    self.status = format!("playback failed: {message}");
                }
                PlaybackEvent::Ended { .. } => {
                    // Hold on the last frame instead of auto-looping.
                    let _ = video.engine.set_paused(true);
                    self.status = "playback ended".to_owned();
                }
                _ => {}
            }
        }
        if video.mode == VideoMode::Export && video.source.is_none() {
            if video.started.elapsed().as_secs() >= 2 {
                self.forced_software = true;
                self.video = None;
                if let Some(post) = self
                    .detail
                    .and_then(|index| self.state.posts().get(index))
                {
                    let id = post.id;
                    if let Ok(path) = self.state.video_path(id) {
                        let (w, h) = (post.width, post.height);
                        self.start_software_video(path, w, h, cx);
                    }
                }
                return;
            }
            let Some(frame) = video.engine.acquire_frame().ok().flatten() else {
                return;
            };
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
                    offset: 0,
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
            let texture = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                importer.copy_to_texture(dmabuf)
            })) {
                Ok(texture) => Arc::new(texture) as Arc<dyn Any + Send + Sync>,
                Err(_) => {
                    self.status = "dmabuf import failed".to_owned();
                    return;
                }
            };
            video.size = (width, height);
            video.source = Some(SurfaceSource::Texture {
                texture,
                size: gpui::size(gpui::DevicePixels(width as i32), gpui::DevicePixels(height as i32)),
            });
        } else if video.mode == VideoMode::Software {
            video.tick += 1;
            if video.tick % 24 != 0 {
                return;
            }
            let (width, height) = video.size;
            if let Err(err) = video.engine.render_sw(width as i32, height as i32, &mut video.buffer) {
                self.status = format!("mpv software render failed: {err}");
                return;
            }
            if video.buffer.len() != width as usize * height as usize * 4 {
                return;
            }
            let image = image::RgbaImage::from_raw(width, height, video.buffer.clone());
            if let Some(image) = image {
                video.frame_no += 1;
                let path = std::env::temp_dir()
                    .join(format!("leafbooru-gpui-video-{}-{}.png", std::process::id(), video.frame_no));
                if image.save(&path).is_ok() {
                    if let Some(old) = video.fallback.take() {
                        ImageSource::from(old).remove_asset(cx);
                    }
                    video.fallback = Some(path);
                    self.status = format!(
                        "export frames unavailable · software frames: {}",
                        video.frame_no
                    );
                }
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

    fn render_root(&mut self, window: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let available = window.viewport_size();
        let width = (available.width.as_f32() - 24.0).max(120.0);
        let viewport_height = (available.height.as_f32() - 120.0).max(120.0);
        self.update_thumbnails(width, viewport_height, cx);
        self.poll_video(window, cx);

        let top = div()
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
                    .child("Search")
                    .on_click(cx.listener(|this, _, _, cx| this.do_search(cx))),
            )
            .child(
                div()
                    .id("settings-toggle")
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(rgb(0x333333))
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(0x4a4a4a)))
                    .child("Settings")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.settings_open = !this.settings_open;
                        cx.notify();
                    })),
            );

        let status_is_error = self.status.contains("failed")
            || self.status.contains("unavailable")
            || self.status.contains("rejected")
            || self.status.contains("error");
        let status_bar = div()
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
            .child(self.status.clone());

        let settings_backdrop = if self.settings_open {
            div()
                .id("settings-backdrop")
                .absolute()
                .inset_0()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.settings_open = false;
                    cx.notify();
                }))
                .into_any_element()
        } else {
            div().id("settings-backdrop-hidden").into_any_element()
        };

        let settings = if self.settings_open {
            div()
                .id("settings")
                .absolute()
                .top(px(76.0))
                .left(px(12.0))
                .w(px(520.0))
                .flex()
                .flex_col()
                .gap_2()
                .px_3()
                .py_2()
                .rounded_md()
                .border_1()
                .border_color(rgb(0x444444))
                .bg(rgb(0x222222))
                .child(
                    text_input("user")
                        .state(self.user.downgrade())
                        .placeholder("User ID / username")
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
                        .id("key-field")
                        .on_click(cx.listener(|this, _, window, cx| {
                            window.focus(&this.key.focus, cx);
                        }))
                        .child(self.key.view(window, cx)),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .children(
                            [SourceChoice::Fixture, SourceChoice::Gelbooru, SourceChoice::Sankaku]
                                .into_iter()
                                .map(|choice| {
                                    div()
                                        .id(format!("source-{}", choice.label()))
                                        .px_2()
                                        .py_1()
                                        .rounded_md()
                                        .bg(if self.source_choice == choice {
                                            rgb(0x2563eb)
                                        } else {
                                            rgb(0x3a3a3a)
                                        })
                                        .cursor_pointer()
                                        .hover(|style| style.bg(rgb(0x4a4a4a)))
                                        .child(choice.label())
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.switch_source(choice, cx);
                                        }))
                                }),
                        )
                        .child(
                            div()
                                .id("login")
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .bg(rgb(0x2f6f3f))
                                .cursor_pointer()
                                .hover(|style| style.bg(rgb(0x3f8f4f)))
                                .child("Sign in")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.sign_in(cx);
                                })),
                        )
                        .child(
                            div()
                                .id("logout")
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .bg(rgb(0x7f2f2f))
                                .cursor_pointer()
                                .hover(|style| style.bg(rgb(0x9f3f3f)))
                                .child("Sign out")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(http) = &this.http {
                                        http.deauthenticate();
                                        this.status = "signed out".to_owned();
                                        cx.notify();
                                    }
                                })),
                        ),
                )
        } else {
            div().id("settings-hidden")
        };

        let body = if self.page == Page::Grid {
            self.grid_view(width, viewport_height, cx)
        } else {
            self.detail_view(width, viewport_height, cx)
        };

        div()
            .id("root")
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(0x141414))
            .text_color(rgb(0xdddddd))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let key = event.keystroke.key.as_str();
                if key == "escape" && this.settings_open {
                    this.settings_open = false;
                    cx.notify();
                    return;
                }
                if this.page == Page::Detail {
                    let field_focused = this
                        .query
                        .read(cx)
                        .focus_handle(cx)
                        .contains_focused(window, cx)
                        || this
                            .user
                            .read(cx)
                            .focus_handle(cx)
                            .contains_focused(window, cx)
                        || this.key.focus.contains_focused(window, cx);
                    if !field_focused {
                        match key {
                            "escape" => {
                                this.close_detail(cx);
                                return;
                            }
                            "left" => {
                                if let Some(index) = this.detail {
                                    if index > 0 {
                                        this.select_detail(index - 1, cx);
                                    }
                                }
                                return;
                            }
                            "right" => {
                                if let Some(index) = this.detail {
                                    if index + 1 < this.state.post_count() {
                                        this.select_detail(index + 1, cx);
                                    }
                                }
                                return;
                            }
                            _ => {}
                        }
                    }
                }
                if key != "enter" {
                    let select = event.keystroke.modifiers.shift;
                    let control = event.keystroke.modifiers.control;
                    if let Some(field) = this.active_field_mut(window) {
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
                                    }
                                }
                                "v" => {
                                    if let Some(item) = cx.read_from_clipboard() {
                                        if let Some(text) = item.text() {
                                            field.insert(&text);
                                        }
                                    }
                                }
                                "left" => field.move_word(-1, select),
                                "right" => field.move_word(1, select),
                                "backspace" => field.delete_word_back(),
                                "delete" => field.delete_word_forward(),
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
                                "backspace" => field.backspace(),
                                "delete" => field.delete_forward(),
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
                    }
                    return;
                }
                if this
                    .query
                    .read(cx)
                    .focus_handle(cx)
                    .contains_focused(window, cx)
                {
                    this.do_search(cx);
                } else if this
                    .user
                    .read(cx)
                    .focus_handle(cx)
                    .contains_focused(window, cx)
                    || this.key.focus.contains_focused(window, cx)
                {
                    this.sign_in(cx);
                }
            }))
            .child(top)
            .child(status_bar)
            .child(body)
            .child(settings_backdrop)
            .child(settings)
            .into_any_element()
    }

    fn grid_view(
        &mut self,
        width: f32,
        viewport_height: f32,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        if self.state.post_count() == 0 {
            let message = if self.searching {
                "Searching…".to_owned()
            } else {
                format!(
                    "No posts · {} · “{}”",
                    self.source_choice.label(),
                    self.state.query()
                )
            };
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
                        .cursor_pointer()
                        .hover(|style| style.border_2().border_color(rgb(0x6ea8ff)))
                        .child(image)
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
            .child(footer_text);
        if footer_action {
            footer = footer
                .cursor_pointer()
                .hover(|style| style.text_color(rgb(0xdddddd)))
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.guest_capped {
                        this.settings_open = true;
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
        self.detail_job = None;
        self.detail_timer = None;
        self.detail_poll_active = false;
        self.stop_video();
    }

    /// Fetch the full media file on a worker thread. The worker builds its own
    /// `AppState` from the source and cache root because it does not own the
    /// post list; `media_path` lets it tell videos from images.
    fn load_detail_media(&mut self, post: &Post, cx: &mut Context<Self>) {
        self.reset_detail_media();
        let id = post.id;
        let is_video = post.is_video();
        self.detail_request = Some(id);
        let source = self.state.source();
        let cache_root = std::env::temp_dir().join("leafbooru-gpui-cache");
        let (tx, rx) = mpsc::channel();
        self.detail_job = Some(rx);
        std::thread::spawn(move || {
            let result = DiskCache::new(&cache_root).and_then(|cache| {
                AppState::new(source, cache).media_path(id, MediaVariant::Full, is_video)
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

    fn poll_detail(&mut self, cx: &mut Context<Self>) -> bool {
        let received = match self.detail_job.as_ref() {
            Some(rx) => rx.try_recv(),
            None => {
                self.detail_poll_active = false;
                return false;
            }
        };
        match received {
            Ok((id, result)) => {
                self.detail_job = None;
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
        viewport_height: f32,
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
        let body_height = viewport_height.max(160.0);
        let details_max = (body_height * 0.38).max(96.0);
        let pending_label = if post.is_video() {
            "Preparing video…"
        } else {
            "Loading full image…"
        };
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
                div()
                    .id("video-surface")
                    .size_full()
                    .child(surface(source).size_full().object_fit(ObjectFit::Contain))
                    .into_any_element()
            } else if let Some(path) = video.and_then(|video| video.fallback.clone()) {
                div()
                    .id("video-fallback")
                    .size_full()
                    .child(img(path).size_full().object_fit(ObjectFit::Contain))
                    .into_any_element()
            } else {
                div()
                    .id("video-loading")
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(pending_label)
                    .into_any_element()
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
                    img(path)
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
                .into_any_element()
        } else {
            div()
                .id("still-loading")
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(pending_label)
                .into_any_element()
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

            div()
                .id("controls")
                .absolute()
                .bottom_0()
                .left_0()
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
                                .id("speed-row")
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(div().text_sm().child("Speed"))
                                .children([0.5_f64, 1.0, 1.5, 2.0].into_iter().map(|rate| {
                                    div()
                                        .id(format!("speed-{rate}"))
                                        .px_2()
                                        .py_1()
                                        .rounded_md()
                                        .bg(if (speed - rate).abs() < 0.01 {
                                            rgb(0x2563eb)
                                        } else {
                                            rgb(0x3a3a3a)
                                        })
                                        .cursor_pointer()
                                        .hover(|style| style.bg(rgb(0x4a4a4a)))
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
                    div()
                        .id(format!("hwdec-{choice}"))
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .bg(if self.hwdec == choice { rgb(0x2563eb) } else { rgb(0x3a3a3a) })
                        .cursor_pointer()
                        .hover(|style| style.bg(rgb(0x4a4a4a)))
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

        // The header stays pinned above the media; details scroll below it so
        // the media keeps the bulk of the window.
        let header = self.chrome.then(|| {
            div()
                .id("detail-nav")
                .flex_none()
                .w_full()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div().id("back").px_2().py_1().rounded_md().bg(rgb(0x333333)).cursor_pointer().hover(|style| style.bg(rgb(0x4a4a4a))).child("← Back")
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
                        .child("Next →")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.select_detail(index + 1, cx);
                        })),
                )
                .child(format!(
                    "Post {} · {} · {} of {}",
                    post.source_id,
                    self.state.source_id(),
                    index + 1,
                    self.state.post_count()
                ))
                .into_any_element()
        });

        let details = self.chrome.then(|| {
            div()
                .id("detail-details")
                .flex_none()
                .w_full()
                .max_h(px(details_max))
                .overflow_y_scroll()
                .track_scroll(&self.detail_scroll)
                .flex()
                .flex_col()
                .gap_2()
                .child(facts_row)
                .children(grouped)
                .into_any_element()
        });

        div()
            .id("detail")
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .w(px(width))
            .h(px(body_height))
            .children(header)
            .child(
                div()
                    .id("media")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .overflow_hidden()
                    .bg(rgb(0x000000))
                    .child(
                        div()
                            .id("media-box")
                            .relative()
                            .size_full()
                            .child(media)
                            .child(controls)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.chrome = !this.chrome;
                                cx.notify();
                            })),
                    ),
            )
            .child(options)
            .children(details)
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

    fn sign_in(&mut self, cx: &mut Context<Self>) {
        let Some(kind) = self.source_choice.kind() else {
            self.status = "fixtures need no sign-in".to_owned();
            cx.notify();
            return;
        };
        {
            let mut credentials = self.credentials.lock().unwrap();
            credentials.user = self.user.read(cx).as_str().to_owned();
            credentials.key = self.key.text.clone();
        }
        let http = if let Some(http) = self.http.clone() {
            http
        } else {
            match HttpBooru::new(kind, Arc::clone(&self.credentials)) {
                Ok(http) => Arc::new(http),
                Err(err) => {
                    self.status = err.to_string();
                    cx.notify();
                    return;
                }
            }
        };
        match http.authenticate() {
            Ok(()) => {
                self.http = Some(http);
                // A guest browsing limit and any thumbnails that failed under
                // it should be retried now that the account is authenticated.
                self.guest_capped = false;
                self.more_error = None;
                self.thumb_failed.clear();
                self.status = format!("signed in to {}", kind.name());
            }
            Err(err) => self.status = format!("Sign-in failed: {err}"),
        }
        cx.notify();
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
