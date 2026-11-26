//! UI-agnostic wgpu layer. No egui/eframe types appear here: a future
//! GPUI frontend can take the same `WgpuContext`, textures and
//! `FrameSource`s and draw them through `gpui_interop`'s
//! `WgpuSurface`/`paint_texture` path.

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow};

pub const BLIT_SHADER: &str = r#"
@group(0) @binding(0) var tex: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;

struct VertexOut {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
};

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VertexOut {
    let positions = array<vec2f, 3>(vec2f(-1.0, -1.0), vec2f(3.0, -1.0), vec2f(-1.0, 3.0));
    let uvs = array<vec2f, 3>(vec2f(0.0, 1.0), vec2f(2.0, 1.0), vec2f(0.0, -1.0));
    var out: VertexOut;
    out.position = vec4f(positions[index], 0.0, 1.0);
    out.uv = uvs[index];
    return out;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4f {
    return textureSample(tex, samp, in.uv);
}
"#;

/// Borrowed/owned wgpu device and queue. Constructed either from the
/// eframe `RenderState` (desktop) or independently (GPUI/Android path).
#[derive(Clone)]
pub struct WgpuContext {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub target_format: wgpu::TextureFormat,
}

impl WgpuContext {
    pub fn from_parts(
        device: wgpu::Device,
        queue: wgpu::Queue,
        target_format: wgpu::TextureFormat,
    ) -> Self {
        Self {
            device,
            queue,
            target_format,
        }
    }

    /// Create a device owned by the renderer layer. This is the seam
    /// for a non-eframe frontend (GPUI) that hands a device to its
    /// surface implementation.
    pub fn create(backends: wgpu::Backends, required_features: wgpu::Features) -> Result<Self> {
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = backends;
        let instance = wgpu::Instance::new(descriptor);
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .context("no compatible wgpu adapter")?;
        let available = adapter.features();
        let features = available & required_features;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("leafbooru-renderer"),
            required_features: features,
            required_limits: adapter.limits(),
            experimental_features: wgpu::ExperimentalFeatures::default(),
            memory_hints: wgpu::MemoryHints::default(),
            trace: wgpu::Trace::Off,
        }))
        .context("requesting wgpu device")?;
        Ok(Self::from_parts(
            device,
            queue,
            wgpu::TextureFormat::Bgra8Unorm,
        ))
    }
}

/// A texture ready to be sampled by [`BlitPipeline`], either uploaded
/// from CPU bytes or imported from an external frame.
pub struct GpuTexture {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub width: u32,
    pub height: u32,
}

impl GpuTexture {
    pub fn upload_rgba(
        ctx: &WgpuContext,
        label: &str,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<Self> {
        let expected = width as usize * height as usize * 4;
        if rgba.len() != expected {
            return Err(anyhow!(
                "RGBA buffer is {} bytes, expected {expected}",
                rgba.len()
            ));
        }
        let texture = ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        ctx.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            rgba,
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
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        Ok(Self {
            texture,
            view,
            width,
            height,
        })
    }

    pub fn from_texture(texture: wgpu::Texture, width: u32, height: u32) -> Self {
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        Self {
            texture,
            view,
            width,
            height,
        }
    }
}

/// Reuses GPU textures across frames by cache key.
#[derive(Default)]
pub struct TexturePool {
    textures: HashMap<u64, GpuTexture>,
}

impl TexturePool {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, key: u64, texture: GpuTexture) {
        self.textures.insert(key, texture);
    }

    pub fn get(&self, key: u64) -> Option<&GpuTexture> {
        self.textures.get(&key)
    }

    pub fn upload_rgba(
        &mut self,
        ctx: &WgpuContext,
        key: u64,
        label: &str,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<()> {
        let texture = GpuTexture::upload_rgba(ctx, label, width, height, rgba)?;
        self.insert(key, texture);
        Ok(())
    }

    pub fn len(&self) -> usize {
        self.textures.len()
    }

    pub fn is_empty(&self) -> bool {
        self.textures.is_empty()
    }
}

/// One full-screen textured quad. Shared by thumbnails, the detail view
/// and the video view; the frontend decides which texture to bind.
pub struct BlitPipeline {
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
}

impl BlitPipeline {
    pub fn new(ctx: &WgpuContext) -> Result<Self> {
        let shader = ctx
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("leafbooru-blit"),
                source: wgpu::ShaderSource::Wgsl(BLIT_SHADER.into()),
            });
        let bind_group_layout = ctx
            .device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("leafbooru-blit"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });
        let layout = ctx
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("leafbooru-blit"),
                bind_group_layouts: &[Some(&bind_group_layout)],
                immediate_size: 0,
            });
        let pipeline = ctx
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("leafbooru-blit"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: None,
                    buffers: &[],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_main"),
                    targets: &[Some(ctx.target_format.into())],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });
        let sampler = ctx.device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("leafbooru-blit"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Ok(Self {
            pipeline,
            bind_group_layout,
            sampler,
        })
    }

    pub fn bind_group(&self, ctx: &WgpuContext, view: &wgpu::TextureView) -> wgpu::BindGroup {
        ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("leafbooru-blit"),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        })
    }

    /// Draw into a render pass whose viewport has already been set to the
    /// widget rectangle by the frontend (egui does this for callbacks).
    pub fn paint(&self, pass: &mut wgpu::RenderPass<'_>, bind_group: &wgpu::BindGroup) {
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.draw(0..3, 0..1);
    }
}

/// An undecoded video frame already resident on the GPU. Kept UI-free so
/// the same handle works for egui, GPUI or a headless compositor.
pub struct VideoFrame {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub width: u32,
    pub height: u32,
}

impl From<GpuTexture> for VideoFrame {
    fn from(t: GpuTexture) -> Self {
        Self {
            texture: t.texture,
            view: t.view,
            width: t.width,
            height: t.height,
        }
    }
}

/// The seam between a decoder and the UI. Swap implementations without
/// touching either the core or the drawing code.
pub trait FrameSource: Send + Sync {
    /// Take the newest published frame, if any.
    fn poll(&self) -> Option<VideoFrame>;

    fn take_error(&self) -> Option<String> {
        None
    }
}

/// Placeholder source used when video is unavailable or deferred.
pub struct NullFrameSource;

impl FrameSource for NullFrameSource {
    fn poll(&self) -> Option<VideoFrame> {
        None
    }
}

#[cfg(feature = "mpv")]
mod mpv_source {
    use super::*;
    use mpv_engine::{Engine, ExportOptions};

    /// mpv frames exported into wgpu textures on the caller's device.
    /// On Linux this needs a Vulkan device with
    /// `mpv_engine::REQUIRED_WGPU_FEATURES`; the caller is responsible for
    /// configuring eframe's `WgpuSetupCreateNew::device_descriptor` with
    /// those features.
    pub struct MpvFrameSource {
        engine: Arc<Engine>,
        ctx: WgpuContext,
        last_error: std::sync::Mutex<Option<String>>,
    }

    impl MpvFrameSource {
        pub fn attach(
            engine: Arc<Engine>,
            ctx: WgpuContext,
            width: u32,
            height: u32,
        ) -> mpv_engine::Result<Self> {
            engine.attach_exported_render(
                ExportOptions::new(width.max(1), height.max(1)),
                || {},
            )?;
            Ok(Self {
                engine,
                ctx,
                last_error: std::sync::Mutex::new(None),
            })
        }

        pub fn engine(&self) -> &Engine {
            &self.engine
        }

        pub fn take_error(&self) -> Option<String> {
            self.last_error.lock().unwrap().take()
        }

        pub fn set_size(&self, width: u32, height: u32) -> mpv_engine::Result<()> {
            self.engine.set_export_size(width.max(1), height.max(1))
        }
    }

    impl FrameSource for MpvFrameSource {
        fn poll(&self) -> Option<VideoFrame> {
            match self.engine.acquire_frame() {
                Ok(Some(frame)) => match frame.into_wgpu_texture(&self.ctx.device) {
                    Ok(texture) => {
                        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                        let width = texture.width();
                        let height = texture.height();
                        Some(VideoFrame {
                            texture,
                            view,
                            width,
                            height,
                        })
                    }
                    Err(err) => {
                        *self.last_error.lock().unwrap() =
                            Some(format!("mpv frame import failed: {err}"));
                        None
                    }
                },
                Ok(None) => None,
                Err(err) => {
                    *self.last_error.lock().unwrap() =
                        Some(format!("mpv frame acquire failed: {err}"));
                    None
                }
            }
        }

        fn take_error(&self) -> Option<String> {
            self.last_error.lock().unwrap().take()
        }
    }

    /// Fallback for hosts without a working GBM/dmabuf export path
    /// (e.g. Xvfb): mpv renders RGBA into a caller buffer, which is
    /// uploaded to the same wgpu texture pool. Documented in the
    /// mpv-engine README as the GL-free render backend.
    pub struct MpvSoftwareFrameSource {
        engine: Arc<Engine>,
        ctx: WgpuContext,
        width: u32,
        height: u32,
        buffer: std::sync::Mutex<Vec<u8>>,
        last_error: std::sync::Mutex<Option<String>>,
    }

    impl MpvSoftwareFrameSource {
        pub fn attach(
            engine: Arc<Engine>,
            ctx: WgpuContext,
            width: u32,
            height: u32,
        ) -> mpv_engine::Result<Self> {
            engine.attach_sw_render(|| {})?;
            Ok(Self {
                engine,
                ctx,
                width: width.max(1),
                height: height.max(1),
                buffer: std::sync::Mutex::new(Vec::new()),
                last_error: std::sync::Mutex::new(None),
            })
        }
    }

    impl FrameSource for MpvSoftwareFrameSource {
        fn poll(&self) -> Option<VideoFrame> {
            let mut buffer = self.buffer.lock().unwrap();
            if let Err(err) = self
                .engine
                .render_sw(self.width as i32, self.height as i32, &mut buffer)
            {
                *self.last_error.lock().unwrap() = Some(format!("mpv software render failed: {err}"));
                return None;
            }
            if buffer.len() != self.width as usize * self.height as usize * 4 {
                return None;
            }
            match GpuTexture::upload_rgba(
                &self.ctx,
                "mpv-software-frame",
                self.width,
                self.height,
                &buffer,
            ) {
                Ok(texture) => Some(texture.into()),
                Err(err) => {
                    *self.last_error.lock().unwrap() =
                        Some(format!("mpv frame upload failed: {err}"));
                    None
                }
            }
        }

        fn take_error(&self) -> Option<String> {
            self.last_error.lock().unwrap().take()
        }
    }
}

#[cfg(feature = "mpv")]
pub use mpv_source::{MpvFrameSource, MpvSoftwareFrameSource};

/// Optional color/tone-map/scale chain for raw YUV sources. The desktop
/// slice consumes mpv's already-composited BGRA frames, so it is not
/// wired into the UI yet.
#[cfg(feature = "color-chain")]
pub use mpv_wgpu as color_chain;
