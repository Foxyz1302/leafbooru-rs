use std::any::Any;
use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{
    App, Context, FocusHandle, ImageSource, IntoElement, KeyDownEvent, ObjectFit, Render,
    ScrollHandle, SurfaceSource, Task, Window, WindowOptions, div, img, prelude::*, px, rgb,
    rgba, surface,
};
use gpui_ce_wgpu::WgpuContextHandle;
use leafbooru_core::{
    AppState, BooruKind, BooruSource, DiskCache, FixtureSource, HttpBooru, PostId, SourceCredentials,
    TagKind, contain_size, waterfall_layout,
};
use mpv_engine::{Engine, ExportOptions, PlaybackEvent};
use wgpu_external_frame::dma_buf::{DmaBufFormat, DmaBufFrame, DmaBufImporter, DmaBufPlane};

const SPACING: f32 = 4.0;
const MAX_TILE_EXTENT: f32 = 280.0;
const PREFETCH: usize = 5;
const THUMBNAIL_LIMIT: usize = 80;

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
}

impl TextField {
    fn new(cx: &mut Context<Root>, hint: &'static str) -> Self {
        Self {
            focus: cx.focus_handle(),
            text: String::new(),
            hint,
        }
    }

    fn view(&self) -> gpui::AnyElement {
        div()
            .id(self.hint)
            .track_focus(&self.focus)
            .w(px(260.0))
            .h(px(30.0))
            .px_2()
            .rounded_md()
            .bg(rgb(0x2a2a2a))
            .border_1()
            .border_color(rgb(0x555555))
            .child(if self.text.is_empty() {
                self.hint.to_owned().into_element()
            } else {
                self.text.clone().into_element()
            })
            .into_any_element()
    }

    fn key_down(&mut self, event: &KeyDownEvent) -> bool {
        let key = event.keystroke.key.as_str();
        if key == "backspace" {
            self.text.pop();
            return true;
        }
        if key == "enter" || key == "escape" {
            return false;
        }
        if event.keystroke.modifiers.control || event.keystroke.modifiers.alt {
            return false;
        }
        if key.len() == 1 || key == "space" {
            let ch = event.keystroke.key_char.clone().unwrap_or_else(|| {
                if key == "space" {
                    " ".to_owned()
                } else {
                    key.to_owned()
                }
            });
            if ch.chars().count() == 1 {
                self.text.push_str(&ch);
                return true;
            }
        }
        false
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
    buffer: Vec<u8>,
}

struct Root {
    state: AppState,
    source_choice: SourceChoice,
    credentials: Arc<Mutex<SourceCredentials>>,
    http: Option<Arc<HttpBooru>>,
    query: TextField,
    user: TextField,
    key: TextField,
    page: Page,
    detail: Option<usize>,
    scroll: ScrollHandle,
    last_width: f32,
    layout: leafbooru_core::WaterfallLayout,
    visible: HashSet<PostId>,
    lru: VecDeque<PostId>,
    status: String,
    settings_open: bool,
    chrome: bool,
    options_open: bool,
    hwdec: String,
    forced_software: bool,
    video: Option<VideoSession>,
    timer: Option<Task<()>>,
}

impl Root {
    fn new(cx: &mut Context<Self>) -> Self {
        let cache = DiskCache::new(std::env::temp_dir().join("leafbooru-gpui-cache"))
            .expect("cache directory");
        let source = Arc::new(FixtureSource::new(180).discover_video_path());
        let mut state = AppState::new(source, cache);
        state.search("synthetic").ok();
        let query = TextField::new(cx, "Search tags…");
        Self {
            state,
            source_choice: SourceChoice::Fixture,
            credentials: Arc::new(Mutex::new(SourceCredentials::default())),
            http: None,
            query,
            user: TextField::new(cx, "User ID / username"),
            key: TextField::new(cx, "API key / password"),
            page: Page::Grid,
            detail: None,
            scroll: ScrollHandle::new(),
            last_width: 0.0,
            layout: waterfall_layout(&[], 0.0, MAX_TILE_EXTENT, SPACING),
            visible: HashSet::new(),
            lru: VecDeque::new(),
            status: "synthetic fixtures · offline".to_owned(),
            settings_open: false,
            chrome: true,
            options_open: false,
            hwdec: "default".to_owned(),
            forced_software: false,
            video: None,
            timer: None,
        }
    }

    fn switch_source(&mut self, choice: SourceChoice, cx: &mut Context<Self>) {
        self.source_choice = choice;
        self.forced_software = false;
        self.stop_video();
        let cache = DiskCache::new(std::env::temp_dir().join("leafbooru-gpui-cache"))
            .expect("cache directory");
        if let Some(kind) = choice.kind() {
            match HttpBooru::new(kind, Arc::clone(&self.credentials)) {
                Ok(http) => {
                    let source: Arc<dyn BooruSource> = Arc::new(http.clone());
                    self.state = AppState::new(source, cache);
                    self.http = Some(Arc::new(http));
                    self.query.text.clear();
                    self.status = format!("{kind_name} selected · sign in to search", kind_name = kind.name());
                }
                Err(err) => self.status = err.to_string(),
            }
        } else {
            let source = Arc::new(FixtureSource::new(180).discover_video_path());
            self.state = AppState::new(source, cache);
            self.query.text = "synthetic".to_owned();
            self.http = None;
            self.status = "synthetic fixtures · offline".to_owned();
        }
        self.page = Page::Grid;
        self.detail = None;
        self.visible.clear();
        self.lru.clear();
        self.scroll.set_offset(gpui::point(px(0.0), px(0.0)));
        cx.notify();
    }

    fn do_search(&mut self, cx: &mut Context<Self>) {
        let query = self.query.text.trim().to_owned();
        self.forced_software = false;
        self.stop_video();
        match self.state.search(&query) {
            Ok(()) => {
                self.status = format!("{} posts", self.state.post_count());
                self.page = Page::Grid;
                self.detail = None;
                self.visible.clear();
                self.scroll.set_offset(gpui::point(px(0.0), px(0.0)));
            }
            Err(err) => self.status = err.to_string(),
        }
        cx.notify();
    }

    fn select_detail(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.state.post_count() {
            return;
        }
        self.detail = Some(index);
        self.forced_software = false;
        self.stop_video();
        cx.notify();
    }

    fn stop_video(&mut self) {
        self.video = None;
        self.timer = None;
    }

    fn start_video(&mut self, path: PathBuf, width: u32, height: u32, cx: &mut Context<Self>) {
        if self.forced_software {
            self.start_software_video(path, width, height);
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
            buffer: Vec::new(),
        });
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

    fn start_software_video(&mut self, path: PathBuf, width: u32, height: u32) {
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
            buffer: Vec::new(),
        });
        self.status = "export frames unavailable · software readback".to_owned();
    }

    fn poll_video(&mut self, window: &mut Window, cx: &mut App) {
        let Some(video) = self.video.as_mut() else {
            return;
        };
        for event in video.engine.pump_events() {
            if let PlaybackEvent::Failed { message, .. } = event {
                self.status = format!("playback failed: {message}");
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
                        self.start_software_video(path, w, h);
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
            if video.frame_no > 0 && video.frame_no % 24 != 0 {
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

    fn update_thumbnails(&mut self, width: f32, viewport_height: f32, cx: &mut App) {
        let aspects: Vec<f32> = self
            .state
            .posts()
            .iter()
            .map(|post| post.width as f32 / post.height.max(1) as f32)
            .collect();
        if (self.last_width - width).abs() > 0.5 || self.layout.tiles.len() != aspects.len() {
            self.layout = waterfall_layout(&aspects, width, MAX_TILE_EXTENT, SPACING);
            self.last_width = width;
        }
        let offset = self.scroll.offset().y.as_f32();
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
        for id in &visible {
            if !self.lru.contains(id) {
                self.lru.push_back(*id);
            }
            if !self.visible.contains(id) {
                if let Ok(path) = self.state.thumbnail_path(*id) {
                    let _ = path;
                }
            }
        }
        self.visible = visible.into_iter().collect();
        while self.lru.len() > THUMBNAIL_LIMIT {
            if let Some(id) = self.lru.pop_front() {
                if !self.visible.contains(&id) {
                    if let Ok(path) = self.state.thumbnail_path(id) {
                        ImageSource::from(path).remove_asset(cx);
                    }
                }
            }
        }
        if near_end && self.state.has_more() {
            if let Err(err) = self.state.load_more() {
                self.status = err.to_string();
            }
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
                div()
                    .id("search-field-wrap")
                    .on_click(cx.listener(|this, _, window, cx| {
                        window.focus(&this.query.focus, cx);
                    }))
                    .child(self.query.view()),
            )
            .child(
                div()
                    .id("search-button")
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(rgb(0x2563eb))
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
                    .child("Settings")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.settings_open = !this.settings_open;
                        cx.notify();
                    })),
            )
            .child(div().text_sm().text_color(rgb(0xaaaaaa)).child(self.status.clone()));

        let settings = if self.settings_open {
            div()
                .id("settings")
                .flex()
                .flex_col()
                .gap_2()
                .px_3()
                .py_2()
                .bg(rgb(0x222222))
                .child(self.user.view())
                .child(self.key.view())
                .child(
                    div()
                        .flex()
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
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(0x141414))
            .text_color(rgb(0xdddddd))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if this.query.focus.contains_focused(window, cx) {
                    if event.keystroke.key == "enter" {
                        this.do_search(cx);
                        return;
                    }
                    if this.query.key_down(event) {
                        cx.notify();
                    }
                }
            }))
            .child(top)
            .child(settings)
            .child(body)
            .into_any_element()
    }

    fn grid_view(
        &mut self,
        width: f32,
        viewport_height: f32,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        if self.state.post_count() == 0 {
            return div()
                .id("empty-grid")
                .flex()
                .items_center()
                .justify_center()
                .size_full()
                .child("Search for tags to find posts")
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
                if !self.visible.contains(&id) {
                    return None;
                }
                let x = column as f32 * (tile_width + SPACING);
                let path = self.state.thumbnail_path(id).ok()?;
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
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.detail = Some(index);
                            this.page = Page::Detail;
                            this.stop_video();
                            cx.notify();
                        }))
                        .child(
                            img(path)
                                .size_full()
                                .object_fit(ObjectFit::Fill)
                        )
                        .into_any_element(),
                )
            })
            .collect();
        let mut children = Vec::with_capacity(tiles.len() + 2);
        children.push(
            div()
                .id("grid-spacer")
                .w(px(width))
                .h(px(self.layout.content_height.max(viewport_height)))
                .into_any_element(),
        );
        children.extend(tiles);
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
        if post.is_video() && self.video.is_none() {
            if let Ok(path) = self.state.video_path(post.id) {
                self.start_video(path, post.width, post.height, cx);
            }
        }
        let media_width = width.min(900.0);
        let media_height = (viewport_height * 0.62).max(160.0);
        let (frame_w, frame_h) = self
            .video
            .as_ref()
            .map(|video| video.size)
            .unwrap_or((post.width, post.height));
        let (fitted_w, fitted_h) = contain_size(media_width, media_height, frame_w as f32 / frame_h.max(1) as f32);
        let media = if post.is_video() {
            let video = self.video.as_ref();
            if let Some(source) = video.and_then(|v| v.source.clone()) {
                div().id("video-surface").size_full().child(surface(source).size_full().object_fit(ObjectFit::Contain))
            } else if let Some(path) = video.and_then(|v| v.fallback.clone()) {
                div()
                    .id("video-fallback")
                    .w(px(fitted_w))
                    .h(px(fitted_h))
                    .child(img(path).size_full().object_fit(ObjectFit::Contain))
            } else {
                div().id("video-loading").size_full().flex().items_center().justify_center().child("starting mpv…")
            }
        } else {
            match self.state.full_path(post.id) {
                Ok(path) => div().id("still").size_full().child(img(path).size_full().object_fit(ObjectFit::Contain)),
                Err(err) => div().id("still-error").child(err.to_string()),
            }
        };
        let controls = if self.chrome && post.is_video() {
            div()
                .id("controls")
                .absolute()
                .bottom_0()
                .left_0()
                .w_full()
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .bg(rgba(0x00000099))
                .child(
                    div()
                        .id("play-toggle")
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .bg(rgb(0x2563eb))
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
                        .id("stop")
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .bg(rgb(0x7f2f2f))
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
                        .id("options-toggle")
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .bg(rgb(0x3a3a3a))
                        .child("Playback options")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.options_open = !this.options_open;
                            cx.notify();
                        })),
                )
        } else {
            div().id("controls-hidden")
        };
        let options = if self.options_open && post.is_video() {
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
                        .child(choice)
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
            grouped.push(
                div()
                    .id(format!("tags-{kind:?}"))
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .child(div().text_sm().text_color(color).child(format!("{kind:?}")))
                    .children(tags.into_iter().map(|name| {
                        div()
                            .id(format!("tag-{name}"))
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .bg(rgb(0x2a2a2a))
                            .text_color(color)
                            .child(format!("#{name}"))
                    }))
                    .into_any_element(),
            );
        }

        div()
            .id("detail")
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .size_full()
            .child(
                div()
                    .id("detail-nav")
                    .flex()
                    .gap_2()
                    .child(
                        div().id("back").px_2().py_1().rounded_md().bg(rgb(0x333333)).child("← Back")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.page = Page::Grid;
                                this.forced_software = false;
                                this.stop_video();
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .id("prev")
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .bg(rgb(0x333333))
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
                            .child("Next →")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.select_detail(index + 1, cx);
                            })),
                    )
                    .child(format!("Post {} of {}", post.id, self.state.post_count())),
            )
            .child(
                div()
                    .id("media")
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(media_width))
                    .h(px(media_height))
                    .bg(rgb(0x000000))
                    .child(
                        div()
                            .id("media-box")
                            .relative()
                            .w(px(fitted_w))
                            .h(px(fitted_h))
                            .child(media)
                            .child(controls)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.chrome = !this.chrome;
                                cx.notify();
                            })),
                    ),
            )
            .child(options)
            .child(
                div()
                    .id("facts")
                    .text_sm()
                    .child(format!(
                        "{} × {} · score {} · {}",
                        post.width,
                        post.height,
                        post.score,
                        if post.is_video() { "video" } else { "image" }
                    )),
            )
            .children(grouped)
            .into_any_element()
    }

    fn sign_in(&mut self, cx: &mut Context<Self>) {
        let Some(kind) = self.source_choice.kind() else {
            self.status = "fixtures need no sign-in".to_owned();
            cx.notify();
            return;
        };
        {
            let mut credentials = self.credentials.lock().unwrap();
            credentials.user = self.user.text.clone();
            credentials.key = self.key.text.clone();
        }
        let http = match HttpBooru::new(kind, Arc::clone(&self.credentials)) {
            Ok(http) => Arc::new(http),
            Err(err) => {
                self.status = err.to_string();
                cx.notify();
                return;
            }
        };
        match http.authenticate() {
            Ok(()) => {
                self.http = Some(http);
                self.status = format!("signed in to {}", kind.name());
            }
            Err(err) => self.status = err.to_string(),
        }
        cx.notify();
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
            cx.open_window(WindowOptions::default(), |_window, cx| cx.new(Root::new))
                .unwrap();
            cx.activate(true);
        });
}
