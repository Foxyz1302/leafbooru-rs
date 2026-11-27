use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use eframe::egui;
use eframe::egui::{PaintCallbackInfo, OutputCommand};
use eframe::egui_wgpu::{self, Callback, CallbackTrait};
use leafbooru_core::{AppState, DiskCache, FixtureSource, Post, PostId, TagKind, contain_size};
use leafbooru_renderer::{
    BlitPipeline, FrameSource, GpuTexture, MpvFrameSource, MpvSoftwareFrameSource, VideoFrame,
    WgpuContext,
};
use mpv_engine::{Engine, PlaybackEvent};

const SPACING: f32 = 4.0;
const MAX_TILE_EXTENT: f32 = 280.0;
const PREFETCH: usize = 5;

fn fitted_rect(rect: egui::Rect, aspect: f32) -> egui::Rect {
    let (width, height) = contain_size(rect.width(), rect.height(), aspect);
    egui::Rect::from_center_size(rect.center(), egui::vec2(width, height))
}

fn cover_uv(texture: egui::Vec2, target: egui::Vec2) -> egui::Rect {
    if texture.x <= 0.0 || texture.y <= 0.0 || target.x <= 0.0 || target.y <= 0.0 {
        return egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
    }
    let texture_aspect = texture.x / texture.y;
    let target_aspect = target.x / target.y;
    if target_aspect > texture_aspect {
        let visible = texture_aspect / target_aspect;
        let inset = (1.0 - visible) * 0.5;
        egui::Rect::from_min_max(egui::pos2(0.0, inset), egui::pos2(1.0, 1.0 - inset))
    } else {
        let visible = target_aspect / texture_aspect;
        let inset = (1.0 - visible) * 0.5;
        egui::Rect::from_min_max(egui::pos2(inset, 0.0), egui::pos2(1.0 - inset, 1.0))
    }
}

struct TexturePaint {
    pipeline: Arc<BlitPipeline>,
    bind_group: Arc<wgpu::BindGroup>,
}

impl CallbackTrait for TexturePaint {
    fn paint(
        &self,
        _info: PaintCallbackInfo,
        render_pass: &mut wgpu::RenderPass<'static>,
        _resources: &egui_wgpu::CallbackResources,
    ) {
        self.pipeline.paint(render_pass, &self.bind_group);
    }
}

#[derive(Clone)]
struct GpuState {
    ctx: WgpuContext,
}

struct VideoSession {
    engine: Arc<Engine>,
    source: Arc<dyn FrameSource>,
    mode: &'static str,
    opened: Instant,
    frame: Option<Arc<VideoFrame>>,
    binding: Option<Arc<wgpu::BindGroup>>,
    frames_seen: usize,
}

struct App {
    state: AppState,
    gpu: Option<GpuState>,
    blit: Option<Arc<BlitPipeline>>,
    thumbs: HashMap<PostId, egui::TextureHandle>,
    query_input: String,
    detail: Option<usize>,
    detail_id: Option<PostId>,
    detail_texture: Option<GpuTexture>,
    detail_binding: Option<Arc<wgpu::BindGroup>>,
    video: Option<VideoSession>,
    chrome: bool,
    options_open: bool,
    hwdec: String,
    status: String,
    scroll_y: f32,
    prefer_software: bool,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        // Same policy as the GPUI shell: file-backed XDG cache, never tmpfs.
        let root = leafbooru_core::media_cache_dir();
        let source = Arc::new(FixtureSource::new(180).discover_video_path());
        let mut state = AppState::new(source, DiskCache::new(root).expect("cache dir"));
        let initial = state.search("synthetic").err().map(|e| e.to_string());
        let status = initial.unwrap_or_default();

        let gpu = cc.wgpu_render_state.as_ref().map(|rs| GpuState {
            ctx: WgpuContext::from_parts(rs.device.clone(), rs.queue.clone(), rs.target_format),
        });
        let blit = gpu
            .as_ref()
            .and_then(|g| BlitPipeline::new(&g.ctx).ok())
            .map(Arc::new);

        let gpu_status = if gpu.is_none() {
            "wgpu renderer unavailable: media will not be painted".to_owned()
        } else if blit.is_none() {
            "blit pipeline unavailable".to_owned()
        } else {
            status
        };

        Self {
            state,
            gpu,
            blit,
            thumbs: HashMap::new(),
            query_input: "synthetic".to_owned(),
            detail: None,
            detail_id: None,
            detail_texture: None,
            detail_binding: None,
            video: None,
            chrome: true,
            options_open: false,
            hwdec: "default".to_owned(),
            status: gpu_status,
            scroll_y: 0.0,
            prefer_software: false,
        }
    }

    fn do_search(&mut self) {
        let query = self.query_input.trim().to_owned();
        match self.state.search(&query) {
            Ok(()) => {
                self.status = format!("{} posts", self.state.post_count());
                self.detail = None;
                self.video = None;
                self.scroll_y = 0.0;
            }
            Err(err) => self.status = err.to_string(),
        }
    }

    fn close_detail(&mut self) {
        self.detail = None;
        self.detail_id = None;
        self.detail_texture = None;
        self.detail_binding = None;
        self.video = None;
        self.chrome = true;
        self.options_open = false;
        self.prefer_software = false;
    }

    fn load_thumb(&mut self, ctx: &egui::Context, id: PostId) {
        let bytes = match self.state.thumbnail_bytes(id) {
            Ok(bytes) => bytes,
            Err(err) => {
                self.status = err.to_string();
                return;
            }
        };
        let image = match image::load_from_memory(&bytes) {
            Ok(image) => image.to_rgba8(),
            Err(err) => {
                self.status = err.to_string();
                return;
            }
        };
        let color = egui::ColorImage::from_rgba_unmultiplied(
            [image.width() as usize, image.height() as usize],
            image.as_raw(),
        );
        let handle = ctx.load_texture(
            format!("post_{id}"),
            egui::ImageData::Color(Arc::new(color)),
            egui::TextureOptions::LINEAR,
        );
        self.thumbs.insert(id, handle);
    }

    fn grid_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if self.state.post_count() == 0 {
            ui.centered_and_justified(|ui| {
                ui.label("Search for tags to find posts");
            });
            return;
        }

        let width = ui.available_width();
        let columns = ((width / (MAX_TILE_EXTENT + SPACING)).ceil() as usize).max(1);
        let tile_width = (width - SPACING * (columns as f32 - 1.0)) / columns as f32;
        let posts = self.state.posts();
        let mut trailing = vec![0.0f32; columns];
        let mut tiles: Vec<(usize, usize, f32, f32, PostId)> =
            Vec::with_capacity(posts.len());
        for (index, post) in posts.iter().enumerate() {
            let (column, y) = if index < columns {
                (index, 0.0)
            } else {
                let mut best = 0;
                for c in 1..columns {
                    if trailing[c] < trailing[best] - 0.001 {
                        best = c;
                    }
                }
                (best, trailing[best] + SPACING)
            };
            let aspect = post.width as f32 / post.height as f32;
            let height = tile_width / aspect;
            trailing[column] = y + height;
            tiles.push((index, column, y, height, post.id));
        }
        let content_height = trailing.iter().copied().fold(0.0f32, f32::max);

        let viewport = ui.available_height();
        let visible_top = self.scroll_y - 200.0;
        let visible_bottom = self.scroll_y + viewport + 200.0;
        let mut needed = Vec::new();
        let mut near_end = false;
        for (index, _, y, height, id) in &tiles {
            if *y + *height >= visible_top && *y <= visible_bottom {
                if !self.thumbs.contains_key(id) {
                    needed.push(*id);
                }
                if *index + PREFETCH >= posts.len() {
                    near_end = true;
                }
            }
        }
        for id in needed {
            self.load_thumb(ctx, id);
        }
        if near_end && self.state.has_more() {
            match self.state.load_more() {
                Ok(()) => self.status = format!("{} posts", self.state.post_count()),
                Err(err) => self.status = err.to_string(),
            }
        }

        let mut opened = None;
        let output = egui::ScrollArea::vertical().show(ui, |ui| {
            let (content_rect, _) = ui.allocate_exact_size(
                egui::Vec2::new(width, content_height),
                egui::Sense::hover(),
            );
            for (index, column, y, height, id) in &tiles {
                let rect = egui::Rect::from_min_size(
                    content_rect.min
                        + egui::vec2(*column as f32 * (tile_width + SPACING), *y),
                    egui::vec2(tile_width, *height),
                );
                if !rect.intersects(ui.clip_rect()) {
                    continue;
                }
                if let Some(texture) = self.thumbs.get(id) {
                    let response = ui.put(
                        rect,
                        egui::Image::new(texture)
                            .uv(cover_uv(texture.size_vec2(), rect.size()))
                            .fit_to_exact_size(rect.size())
                            .maintain_aspect_ratio(false)
                            .sense(egui::Sense::click()),
                    );
                    if response.clicked() {
                        opened = Some(*index);
                    }
                } else {
                    ui.painter()
                        .rect_filled(rect, 2.0, egui::Color32::from_gray(36));
                }
            }
        });
        self.scroll_y = output.state.unclamped_offset().y;
        if let Some(index) = opened {
            self.detail = Some(index);
            self.chrome = true;
            self.status.clear();
        }

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(format!(
                "{} posts · page {}",
                self.state.post_count(),
                self.state.page() + 1
            ));
            if ui.button("Load more").clicked() {
                if let Err(err) = self.state.load_more() {
                    self.status = err.to_string();
                }
            }
        });
    }

    fn open_video(&mut self, ctx: &egui::Context, post: &Post) {
        let Some(gpu) = self.gpu.clone() else {
            self.status = "no wgpu device for video".to_owned();
            return;
        };
        let path = match self.state.video_path(post.id) {
            Ok(path) => path,
            Err(err) => {
                self.status = err.to_string();
                return;
            }
        };
        let engine = match Engine::video().build() {
            Ok(engine) => Arc::new(engine),
            Err(err) => {
                self.status = format!("mpv init failed: {err}");
                return;
            }
        };
        let repaint = ctx.clone();
        engine.set_wakeup_callback(move || repaint.request_repaint());

        let session = if self.prefer_software {
            match MpvSoftwareFrameSource::attach(
                engine.clone(),
                gpu.ctx.clone(),
                post.width,
                post.height,
            ) {
                Ok(source) => Some((Arc::new(source) as Arc<dyn FrameSource>, "software")),
                Err(err) => {
                    self.status = format!("mpv software render failed: {err}");
                    None
                }
            }
        } else {
            match MpvFrameSource::attach(engine.clone(), gpu.ctx.clone(), post.width, post.height) {
                Ok(source) => Some((Arc::new(source) as Arc<dyn FrameSource>, "export")),
                Err(err) => {
                    self.status = format!("mpv exported render unavailable: {err}");
                    match MpvSoftwareFrameSource::attach(
                        engine.clone(),
                        gpu.ctx.clone(),
                        post.width,
                        post.height,
                    ) {
                        Ok(source) => {
                            Some((Arc::new(source) as Arc<dyn FrameSource>, "software"))
                        }
                        Err(err) => {
                            self.status = format!("mpv software render failed: {err}");
                            None
                        }
                    }
                }
            }
        };

        if let Some((source, mode)) = session {
            if let Err(err) = engine.load_when_ready(&path.to_string_lossy()) {
                self.status = format!("mpv load failed: {err}");
            }
            self.video = Some(VideoSession {
                engine,
                source,
                mode,
                opened: Instant::now(),
                frame: None,
                binding: None,
                frames_seen: 0,
            });
        }
    }

    fn poll_video(
        &mut self,
        ctx: &egui::Context,
        post: &Post,
        gpu: &GpuState,
        blit: &BlitPipeline,
    ) {
        let mut restart = false;
        {
            let Some(video) = self.video.as_mut() else {
                return;
            };
            for event in video.engine.pump_events() {
                match event {
                    PlaybackEvent::Ended { .. } => self.status = "playback ended".to_owned(),
                    PlaybackEvent::Failed { message, .. } => {
                        self.status = format!("playback failed: {message}")
                    }
                    _ => {}
                }
            }
            if let Some(error) = video.source.take_error() {
                self.status = error;
            }
            if video.mode == "export"
                && video.frames_seen == 0
                && video.opened.elapsed().as_secs() >= 2
            {
                restart = true;
            } else if let Some(frame) = video.source.poll() {
                let binding = blit.bind_group(&gpu.ctx, &frame.view);
                video.frames_seen += 1;
                video.frame = Some(Arc::new(frame));
                video.binding = Some(Arc::new(binding));
            }
        }
        if restart {
            self.video = None;
            self.prefer_software = true;
            self.status = "export frames unavailable; restarting with software readback".to_owned();
            self.open_video(ctx, post);
        }
    }

    fn detail_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let Some(index) = self.detail else {
            return;
        };
        let Some(post) = self.state.posts().get(index).cloned() else {
            self.close_detail();
            return;
        };

        ui.horizontal(|ui| {
            if ui.button("← Back").clicked() {
                self.close_detail();
            }
            if ui.button("← Prev").clicked() && index > 0 {
                self.select_detail(index - 1, ctx);
            }
            if ui.button("Next →").clicked() && index + 1 < self.state.post_count() {
                self.select_detail(index + 1, ctx);
            }
            ui.label(format!(
                "Post {} of {}",
                post.source_id,
                self.state.post_count()
            ));
        });

        let media_width = ui.available_width().min(900.0);
        let media_height = ui.available_height() * 0.62;
        let (rect, response) = ui.allocate_exact_size(
            egui::Vec2::new(media_width, media_height.max(120.0)),
            egui::Sense::click(),
        );
        ui.painter().rect_filled(rect, 2.0, egui::Color32::BLACK);
        if response.clicked() {
            self.chrome = !self.chrome;
        }

        let gpu = self.gpu.clone();
        let blit = self.blit.clone();
        if let (Some(gpu), Some(blit)) = (gpu, blit) {
            if post.is_video() {
                if self.video.is_none() || self.detail_id != Some(post.id) {
                    self.video = None;
                    self.open_video(ctx, &post);
                    self.detail_id = Some(post.id);
                }
                self.poll_video(ctx, &post, &gpu, &blit);
                let aspect = self
                    .video
                    .as_ref()
                    .and_then(|v| v.frame.as_ref())
                    .map(|f| f.width as f32 / f.height.max(1) as f32)
                    .unwrap_or(post.width as f32 / post.height.max(1) as f32);
                let content_rect = fitted_rect(rect, aspect);
                let binding = self.video.as_ref().and_then(|v| v.binding.clone());
                if let Some(binding) = binding {
                    ui.painter().add(Callback::new_paint_callback(
                        content_rect,
                        TexturePaint {
                            pipeline: blit,
                            bind_group: binding,
                        },
                    ));
                }
            } else {
                if self.detail_id != Some(post.id) {
                    self.detail_texture = None;
                    self.detail_binding = None;
                    self.detail_id = Some(post.id);
                }
                if self.detail_texture.is_none() {
                    match self.state.full_bytes(post.id) {
                        Ok(bytes) => match image::load_from_memory(&bytes) {
                            Ok(image) => {
                                let rgba = image.to_rgba8();
                                let texture = GpuTexture::upload_rgba(
                                    &gpu.ctx,
                                    &format!("post_{}", post.id),
                                    rgba.width(),
                                    rgba.height(),
                                    rgba.as_raw(),
                                );
                                match texture {
                                    Ok(texture) => {
                                        let binding = blit.bind_group(&gpu.ctx, &texture.view);
                                        self.detail_binding = Some(Arc::new(binding));
                                        self.detail_texture = Some(texture);
                                    }
                                    Err(err) => self.status = err.to_string(),
                                }
                            }
                            Err(err) => self.status = err.to_string(),
                        },
                        Err(err) => self.status = err.to_string(),
                    }
                }
                let aspect = self
                    .detail_texture
                    .as_ref()
                    .map(|t| t.width as f32 / t.height.max(1) as f32)
                    .unwrap_or(post.width as f32 / post.height.max(1) as f32);
                let content_rect = fitted_rect(rect, aspect);
                if let Some(binding) = self.detail_binding.clone() {
                    ui.painter().add(Callback::new_paint_callback(
                        content_rect,
                        TexturePaint {
                            pipeline: blit,
                            bind_group: binding,
                        },
                    ));
                }
            }
        }

        if !self.chrome {
            return;
        }

        if post.is_video() {
            ui.horizontal(|ui| {
                let engine = self.video.as_ref().map(|v| v.engine.as_ref());
                let paused = engine.map(Engine::is_paused).unwrap_or(true);
                let label = if paused { "▶ Play" } else { "❚❚ Pause" };
                if ui.button(label).clicked() {
                    if let Some(engine) = engine {
                        if let Err(err) = engine.set_paused(!paused) {
                            self.status = err.to_string();
                        }
                    }
                }
                if ui.button("Stop").clicked() {
                    if let Some(video) = self.video.take() {
                        let _ = video.engine.stop();
                    }
                }
                if ui.button("Playback options").clicked() {
                    self.options_open = !self.options_open;
                }
            });
            let engine = self.video.as_ref().map(|v| v.engine.as_ref());
            let position = engine.and_then(Engine::position).unwrap_or(0.0);
            let duration = engine.and_then(Engine::duration).unwrap_or(0.0);
            let mut seek = position;
            if duration > 0.0
                && ui
                    .add(egui::Slider::new(&mut seek, 0.0..=duration).text("Position"))
                    .changed()
            {
                if let Some(engine) = engine {
                    if let Err(err) = engine.seek_absolute(seek) {
                        self.status = err.to_string();
                    }
                }
            }
            let frames = self.video.as_ref().map(|v| v.frames_seen).unwrap_or(0);
            ui.label(format!("{position:.1}s / {duration:.1}s · frames: {frames}"));
            let diagnostics = engine
                .map(|engine| {
                    let vo = engine.get_property::<String>("vo-configured");
                    let decoded = engine.get_property::<i64>("estimated-frame-number");
                    let render = engine.attached_render();
                    let mode = self
                        .video
                        .as_ref()
                        .map(|v| v.mode)
                        .unwrap_or("none");
                    format!(
                        "idle={} vo={:?} decoded={:?} render={:?} mode={mode}",
                        engine.is_idle(),
                        vo,
                        decoded,
                        render
                    )
                })
                .unwrap_or_default();
            ui.label(diagnostics);
            if self.options_open {
                ui.horizontal_wrapped(|ui| {
                    ui.label("hwdec");
                    for choice in ["default", "auto-safe", "no"] {
                        if ui
                            .selectable_value(&mut self.hwdec, choice.to_owned(), choice)
                            .clicked()
                        {
                            if let Some(engine) = self.video.as_ref().map(|v| v.engine.as_ref()) {
                                let value = if choice == "default" { "no" } else { choice };
                                if let Err(err) = engine.set_property("hwdec", value) {
                                    self.status = err.to_string();
                                }
                            }
                        }
                    }
                });
                ui.label("Android/media_kit options (Attach surface, Render at view size) are not applicable to the desktop mpv path.");
            }
        }

        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(format!(
                "{} × {}  ·  score {}  ·  {}",
                post.width,
                post.height,
                post.score,
                if post.is_video() { "video" } else { "image" }
            ));
        });

        ui.add_space(4.0);
        for kind in TagKind::group_order() {
            let tags: Vec<_> = post.tags.iter().filter(|t| t.kind == kind).collect();
            if tags.is_empty() {
                continue;
            }
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("{kind:?}"));
                for tag in tags {
                    if ui.button(format!("#{}", tag.name)).clicked() {
                        self.query_input = tag.name.clone();
                        self.do_search();
                        return;
                    }
                }
            });
        }

        ui.horizontal(|ui| {
            if ui.button("Save full file").clicked() {
                match self.state.full_path(post.id) {
                    Ok(src) => {
                        let extension = src
                            .extension()
                            .and_then(|e| e.to_str())
                            .unwrap_or(if post.is_video() { "mp4" } else { "png" });
                        let out = std::env::temp_dir()
                            .join(format!("post_{}.{}", post.id, extension));
                        match std::fs::copy(&src, &out) {
                            Ok(_) => self.status = format!("saved {}", out.display()),
                            Err(err) => self.status = err.to_string(),
                        }
                    }
                    Err(err) => self.status = err.to_string(),
                }
            }
            if let Some(tag) = post.tags.first() {
                if ui.button("Copy tag").clicked() {
                    let text = tag.name.clone();
                    ui.ctx()
                        .output_mut(|output| output.commands.push(OutputCommand::CopyText(text)));
                    self.status = format!("copied #{}", tag.name);
                }
            }
        });
    }

    fn select_detail(&mut self, index: usize, ctx: &egui::Context) {
        self.close_detail();
        self.detail = Some(index);
        self.chrome = true;
        if let Some(post) = self.state.posts().get(index).cloned() {
            if post.is_video() {
                self.open_video(ctx, &post);
                self.detail_id = Some(post.id);
            }
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, root_ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = root_ui.ctx().clone();
        if self.video.is_some() {
            ctx.request_repaint();
        }
        if let Some(error) = self.state.take_error() {
            self.status = error;
        }
        let mut submitted = false;
        egui::Panel::top("leafbooru-top").show(root_ui, |ui| {
            ui.horizontal(|ui| {
                ui.heading("Leafbooru");
                ui.add_space(8.0);
                let response = ui.add(
                    egui::TextEdit::singleline(&mut self.query_input)
                        .hint_text("Search tags…")
                        .desired_width(420.0),
                );
                if ui.button("➜").clicked()
                    || (response.lost_focus()
                        && ui.input(|input| input.key_pressed(egui::Key::Enter)))
                {
                    submitted = true;
                }
                ui.label(format!("source: {}", self.state.source_id()));
            });
        });
        if submitted {
            self.do_search();
        }

        egui::Panel::bottom("leafbooru-status").show(root_ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(&self.status);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label("synthetic fixtures only");
                });
            });
        });

        egui::CentralPanel::default().show(root_ui, |ui| {
            if self.detail.is_some() {
                self.detail_ui(ui, &ctx);
            } else {
                self.grid_ui(ui, &ctx);
            }
        });

        let mut escape = false;
        let mut prev = false;
        let mut next = false;
        ctx.input(|input| {
            escape = input.key_pressed(egui::Key::Escape);
            prev = input.key_pressed(egui::Key::ArrowLeft);
            next = input.key_pressed(egui::Key::ArrowRight);
        });
        if escape {
            self.close_detail();
        }
        if self.detail.is_some() {
            if prev && self.detail.unwrap_or(0) > 0 {
                let index = self.detail.unwrap() - 1;
                self.select_detail(index, &ctx);
            }
            if next && self.detail.unwrap_or(0) + 1 < self.state.post_count() {
                let index = self.detail.unwrap() + 1;
                self.select_detail(index, &ctx);
            }
        }
    }
}

fn options() -> eframe::NativeOptions {
    let mut setup = egui_wgpu::WgpuSetupCreateNew::without_display_handle();
    setup.instance_descriptor.backends = wgpu::Backends::VULKAN | wgpu::Backends::GL;
    setup.device_descriptor = Arc::new(|adapter: &wgpu::Adapter| {
        let mut descriptor = wgpu::DeviceDescriptor::default();
        descriptor.label = Some("leafbooru-desktop");
        descriptor.required_features = adapter.features() & mpv_engine::REQUIRED_WGPU_FEATURES;
        descriptor.required_limits = adapter.limits();
        descriptor
    });

    let mut options = eframe::NativeOptions::default();
    options.renderer = eframe::Renderer::Wgpu;
    options.wgpu_options.wgpu_setup = egui_wgpu::WgpuSetup::CreateNew(setup);
    options.viewport = egui::ViewportBuilder::default()
        .with_title("Leafbooru (Rust slice)")
        .with_inner_size([1280.0, 800.0]);
    options
}

fn main() -> eframe::Result<()> {
    if std::env::var_os("RUST_LOG").is_some() {
        tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
            .init();
    }
    eframe::run_native(
        "Leafbooru",
        options(),
        Box::new(|cc| Ok(Box::new(App::new(cc)))),
    )
}
