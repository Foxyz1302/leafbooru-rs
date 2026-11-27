#[cfg(not(target_family = "wasm"))]
use std::rc::Rc;
use std::sync::Arc;

use gpui::Scene;

#[cfg(not(target_family = "wasm"))]
use crate::{CompositorGpuHint, NativeBackend, SoftwareAdapterPolicy, WgpuDeviceRequirements};
use crate::{WgpuAtlas, WgpuContext};

#[cfg(not(target_family = "wasm"))]
use super::GpuContext;
#[cfg(target_os = "android")]
use super::frame_stats::{self, AtlasUploadStats, FrameCounters};
use super::{WgpuRenderer, WgpuSurfaceConfig, skip_scene};

#[cfg(not(target_family = "wasm"))]
use raw_window_handle::{HasDisplayHandle, HasWindowHandle};

#[cfg(all(test, target_os = "linux"))]
#[path = "surface_tests.rs"]
mod tests;

impl WgpuRenderer {
    /// Creates a renderer whose surface and GPU context follow the native window lifetime.
    #[cfg(not(target_family = "wasm"))]
    pub fn new<W>(
        gpu_context: GpuContext,
        window: &W,
        config: WgpuSurfaceConfig,
        compositor_gpu: Option<CompositorGpuHint>,
        extra_requirements: Option<WgpuDeviceRequirements>,
    ) -> anyhow::Result<Self>
    where
        W: HasWindowHandle + HasDisplayHandle + std::fmt::Debug + Send + Sync + Clone + 'static,
    {
        Self::new_with_backend_order(
            gpu_context,
            window,
            config,
            compositor_gpu,
            extra_requirements,
            NativeBackend::PREFERENCE,
        )
    }

    /// Creates a native renderer while trying one backend at a time in the given order.
    /// Each attempt includes context/device creation and GPUI pipeline initialization, so a
    /// pipeline validation error on one API can fall back to the next API before the shared
    /// context is published. Later windows reuse that established shared context.
    #[cfg(not(target_family = "wasm"))]
    pub fn new_with_backend_order<W>(
        gpu_context: GpuContext,
        window: &W,
        config: WgpuSurfaceConfig,
        compositor_gpu: Option<CompositorGpuHint>,
        extra_requirements: Option<WgpuDeviceRequirements>,
        backend_order: &[NativeBackend],
    ) -> anyhow::Result<Self>
    where
        W: HasWindowHandle + HasDisplayHandle + std::fmt::Debug + Send + Sync + Clone + 'static,
    {
        let window_handle = window
            .window_handle()
            .map_err(|error| anyhow::anyhow!("failed to get window handle: {error}"))?;
        Self::new_for_target(
            gpu_context,
            &|| Some(Box::new(window.clone())),
            NativeSurfaceTarget::Window(window_handle.as_raw()),
            config,
            compositor_gpu,
            extra_requirements,
            backend_order,
        )
    }

    /// Creates a renderer presenting to a `CAMetalLayer`, such as the backing
    /// layer of a layer-backed `NSView`. The surface retains the layer.
    #[cfg(target_os = "macos")]
    pub fn new_for_metal_layer(
        gpu_context: GpuContext,
        layer: &metal::MetalLayerRef,
        config: WgpuSurfaceConfig,
        extra_requirements: Option<WgpuDeviceRequirements>,
    ) -> anyhow::Result<Self> {
        Self::new_for_target(
            gpu_context,
            &|| None,
            NativeSurfaceTarget::metal_layer(layer),
            config,
            None,
            extra_requirements,
            NativeBackend::PREFERENCE,
        )
    }

    #[cfg(not(target_family = "wasm"))]
    fn new_for_target(
        gpu_context: GpuContext,
        display: DisplayHandleSource<'_>,
        surface_target: NativeSurfaceTarget,
        config: WgpuSurfaceConfig,
        compositor_gpu: Option<CompositorGpuHint>,
        extra_requirements: Option<WgpuDeviceRequirements>,
        backend_order: &[NativeBackend],
    ) -> anyhow::Result<Self> {
        let mut context_slot = gpu_context.borrow_mut();
        if let Some(context) = context_slot.as_ref() {
            let surface = create_surface(&context.instance, surface_target)?;
            context.check_compatible_with_surface(&surface)?;
            return new_internal_with_validation_scope(
                Some(Rc::clone(&gpu_context)),
                context,
                Some(surface),
                config,
                compositor_gpu,
                extra_requirements,
            );
        }

        let (context, renderer) = NativeBackend::try_in_order(
            "a GPU context and renderer for the window",
            backend_order,
            |backend| {
                let instance = backend.instance(display());
                let surface = create_surface(&instance.raw, surface_target)?;
                let context = WgpuContext::new_with_adapter_policy(
                    instance,
                    &surface,
                    compositor_gpu,
                    SoftwareAdapterPolicy::Allow,
                    extra_requirements.as_ref(),
                )?;
                let attempt_config = WgpuSurfaceConfig {
                    size: config.size,
                    transparent: config.transparent,
                    preferred_present_mode: config.preferred_present_mode,
                };
                let renderer = new_internal_with_validation_scope(
                    Some(Rc::clone(&gpu_context)),
                    &context,
                    Some(surface),
                    attempt_config,
                    compositor_gpu,
                    extra_requirements.clone(),
                )?;
                Ok((context, renderer))
            },
        )?;
        *context_slot = Some(context);
        Ok(renderer)
    }

    #[cfg(target_family = "wasm")]
    #[allow(clippy::arc_with_non_send_sync)]
    pub fn new_from_surface(
        context: &WgpuContext,
        surface: wgpu::Surface<'static>,
        config: WgpuSurfaceConfig,
    ) -> anyhow::Result<Self> {
        Self::new_internal(
            None,
            context,
            Some(surface),
            config,
            None,
            None,
            Arc::new(WgpuAtlas::from_context(context)),
        )
    }

    /// Acquires, renders, and presents one native or canvas surface frame.
    pub fn draw(&mut self, scene: &Scene) -> bool {
        if !self.target.is_configured() {
            return false;
        }
        #[cfg(target_os = "android")]
        if let Some(color) = super::render_flags::clear_color() {
            self.target.clear_color = color;
        }
        #[cfg(target_os = "android")]
        let phase_start = std::time::Instant::now();
        let frame = match self
            .resources()
            .surface
            .as_ref()
            .expect("draw requires a configured surface")
            .get_current_texture()
        {
            wgpu::CurrentSurfaceTexture::Success(frame) => frame,
            wgpu::CurrentSurfaceTexture::Suboptimal(frame) => {
                drop(frame);
                self.reconfigure_surface();
                return false;
            }
            wgpu::CurrentSurfaceTexture::Lost | wgpu::CurrentSurfaceTexture::Outdated => {
                self.reconfigure_surface();
                return false;
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                self.target.request_redraw();
                return false;
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                self.target.request_redraw();
                // This error belongs to this surface, not every renderer sharing the device.
                self.faults.pending_error = Some("surface texture validation error".to_string());
                return false;
            }
        };
        #[cfg(target_os = "android")]
        let phase_acquired = std::time::Instant::now();
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let rendered = if skip_scene() {
            self.clear_frame(&view)
        } else {
            self.render_to_view(scene, &view)
        };
        #[cfg(target_os = "android")]
        let phase_rendered = std::time::Instant::now();
        if rendered {
            frame.present();
        } else {
            // Vulkan's native swapchain cannot release an acquired image just
            // by dropping it. Repeated failed frames would exhaust its images
            // and make subsequent acquisitions time out until a resize.
            drop(view);
            drop(frame);
            self.reconfigure_surface();
        }
        #[cfg(target_os = "android")]
        {
            let counters = frame_stats::take_frame();
            let atlas_stats = self.atlas.take_frame_stats();
            // The skip-scene experiment submits only a clear pass, which the timestamps
            // do not cover; do not attribute a stale scene timing to it.
            let gpu_ns = if skip_scene() {
                None
            } else {
                self.take_gpu_timestamp_ns()
            };
            let target_px = u64::from(self.target.width()) * u64::from(self.target.height());
            log_draw_phases(
                phase_start,
                phase_acquired,
                phase_rendered,
                counters,
                atlas_stats,
                gpu_ns,
                target_px,
            );
        }
        rendered
    }

    /// Clears the acquired swapchain image to a solid colour without drawing
    /// the scene. Used by the `set_skip_scene` measurement switch.
    fn clear_frame(&self, frame_view: &wgpu::TextureView) -> bool {
        const SOLID: wgpu::Color = wgpu::Color {
            r: 0.15,
            g: 0.15,
            b: 0.15,
            a: 1.0,
        };
        let resources = self.resources();
        let mut encoder = resources
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("gpui_skip_scene_clear"),
            });
        drop(super::begin_color_render_pass(
            &mut encoder,
            "skip_scene_clear",
            frame_view,
            wgpu::LoadOp::Clear(SOLID),
        ));
        resources.queue.submit([encoder.finish()]);
        true
    }

    fn reconfigure_surface(&mut self) {
        self.target.request_redraw();
        let config = self.target.configuration().clone();
        let resources = self.resources_mut();
        resources
            .surface
            .as_ref()
            .expect("draw requires a configured surface")
            .configure(&resources.device, &config);
    }

    /// Keeps device resources alive while detaching a destroyed native surface.
    pub fn unconfigure_surface(&mut self) {
        self.target.set_configured(false);
        if let Some(resources) = self.resources.as_mut() {
            resources.invalidate_intermediate_textures();
        }
    }

    #[cfg(not(target_family = "wasm"))]
    pub fn replace_surface<W: HasWindowHandle>(
        &mut self,
        window: &W,
        config: WgpuSurfaceConfig,
        instance: &wgpu::Instance,
    ) -> anyhow::Result<()> {
        let window_handle = window
            .window_handle()
            .map_err(|error| anyhow::anyhow!("failed to get window handle: {error}"))?;
        let surface = create_surface(
            instance,
            NativeSurfaceTarget::Window(window_handle.as_raw()),
        )?;
        // A replacement surface can expose different present modes (for example when a
        // window moves between displays or Wayland/X11 surfaces). Query the new surface,
        // rather than reusing capabilities from the old target.
        let supported_present_modes = {
            let context_slot = self.context.as_ref().ok_or_else(|| {
                anyhow::anyhow!("native surface replacement requires a GPU context")
            })?;
            let context_slot = context_slot.borrow();
            let context = context_slot.as_ref().ok_or_else(|| {
                anyhow::anyhow!("native surface replacement requires an initialized GPU context")
            })?;
            let capabilities = surface.get_capabilities(&context.adapter);
            if capabilities.formats.is_empty() {
                let info = context.adapter.get_info();
                anyhow::bail!(
                    "Adapter {:?} (backend={:?}, device={:#06x}) is not compatible with the display surface for this window.",
                    info.name,
                    info.backend,
                    info.device,
                );
            }
            capabilities.present_modes
        };
        if self.target.apply(config, &supported_present_modes) {
            self.rebuild_pipelines();
        }
        let target_config = self.target.configuration().clone();

        let resources = self
            .resources
            .as_mut()
            .expect("GPU resources not available");
        surface.configure(&resources.device, &target_config);
        resources.surface = Some(surface);
        resources.invalidate_intermediate_textures();
        self.target.set_configured(true);
        Ok(())
    }

    pub fn destroy(&mut self) {
        self.resources.take();
    }

    pub fn device_lost(&self) -> bool {
        self.faults
            .device_lost
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn needs_redraw(&mut self) -> bool {
        self.target.take_redraw_request()
    }

    #[cfg(not(target_family = "wasm"))]
    pub fn recover<W>(&mut self, window: &W) -> anyhow::Result<()>
    where
        W: HasWindowHandle + HasDisplayHandle + std::fmt::Debug + Send + Sync + Clone + 'static,
    {
        let window_handle = window
            .window_handle()
            .map_err(|error| anyhow::anyhow!("failed to get window handle: {error}"))?;
        self.recover_target(
            &|| Some(Box::new(window.clone())),
            NativeSurfaceTarget::Window(window_handle.as_raw()),
        )
    }

    /// Recovers a renderer made by [`Self::new_for_metal_layer`].
    #[cfg(target_os = "macos")]
    pub fn recover_metal_layer(&mut self, layer: &metal::MetalLayerRef) -> anyhow::Result<()> {
        self.recover_target(&|| None, NativeSurfaceTarget::metal_layer(layer))
    }

    #[cfg(not(target_family = "wasm"))]
    fn recover_target(
        &mut self,
        display: DisplayHandleSource<'_>,
        surface_target: NativeSurfaceTarget,
    ) -> anyhow::Result<()> {
        let gpu_context = self.context.as_ref().expect("recover requires gpu_context");
        let needs_new_context = gpu_context
            .borrow()
            .as_ref()
            .is_none_or(WgpuContext::device_lost);
        if needs_new_context {
            let now = std::time::Instant::now();
            match self.faults.recovery_not_before {
                None => {
                    self.faults.recovery_not_before =
                        Some(now + std::time::Duration::from_millis(350));
                    anyhow::bail!("waiting for the GPU driver to stabilize before recovery");
                }
                Some(not_before) if now < not_before => {
                    anyhow::bail!("waiting for the GPU driver to stabilize before recovery");
                }
                Some(_) => self.faults.recovery_not_before = None,
            }
        } else {
            self.faults.recovery_not_before = None;
        }

        let surface = if needs_new_context {
            log::warn!("GPU device lost, recreating context...");
            self.resources = None;
            *gpu_context.borrow_mut() = None;
            let (new_context, surface) = match initialize_context_and_surface(
                display,
                surface_target,
                self.compositor_gpu,
                SoftwareAdapterPolicy::Reject,
                self.extra_requirements.as_ref(),
            ) {
                Ok(result) => result,
                Err(error) => {
                    self.faults.recovery_not_before =
                        Some(std::time::Instant::now() + std::time::Duration::from_millis(350));
                    return Err(error);
                }
            };
            *gpu_context.borrow_mut() = Some(new_context);
            surface
        } else {
            let context_slot = gpu_context.borrow();
            let instance = &context_slot
                .as_ref()
                .expect("a recovered context must exist")
                .instance;
            create_surface(instance, surface_target)?
        };

        let config = self.target.recovery_config();
        let gpu_context = Rc::clone(gpu_context);
        let context_slot = gpu_context.borrow();
        let context = context_slot.as_ref().expect("context should exist");
        self.resources = None;
        self.atlas.handle_device_lost(context);

        let font_rasterization = self.rendering_params.font_rasterization;
        let subpixel_order = self.subpixel_order;
        let mut recovered = Self::new_internal(
            Some(Rc::clone(&gpu_context)),
            context,
            Some(surface),
            config,
            self.compositor_gpu,
            self.extra_requirements.clone(),
            Arc::clone(&self.atlas),
        )?;
        recovered.set_font_rasterization_settings(font_rasterization);
        recovered.set_subpixel_order(subpixel_order);
        *self = recovered;
        log::info!("GPU recovery complete");
        Ok(())
    }

    #[cfg(target_os = "macos")]
    pub fn set_presents_with_transaction(&self, enabled: bool) {
        let Some(surface) = self
            .resources
            .as_ref()
            .and_then(|resources| resources.surface.as_ref())
        else {
            return;
        };
        if let Some(surface) = unsafe { surface.as_hal::<wgpu::hal::api::Metal>() } {
            surface
                .render_layer()
                .lock()
                .setPresentsWithTransaction(enabled);
        }
    }
}

/// Where a native renderer presents its frames.
#[cfg(not(target_family = "wasm"))]
#[derive(Clone, Copy)]
enum NativeSurfaceTarget {
    Window(raw_window_handle::RawWindowHandle),
    /// A live `CAMetalLayer`, which the surface retains.
    #[cfg(target_os = "macos")]
    MetalLayer(*mut std::ffi::c_void),
}

#[cfg(target_os = "macos")]
impl NativeSurfaceTarget {
    fn metal_layer(layer: &metal::MetalLayerRef) -> Self {
        use metal::foreign_types::ForeignTypeRef as _;
        Self::MetalLayer(layer.as_ptr().cast())
    }
}

/// The display handle a new wgpu instance is created with, if any; called once
/// per backend attempted.
#[cfg(not(target_family = "wasm"))]
type DisplayHandleSource<'a> = &'a dyn Fn() -> Option<Box<dyn wgpu::wgt::WgpuHasDisplayHandle>>;

#[cfg(not(target_family = "wasm"))]
fn new_internal_with_validation_scope(
    gpu_context: Option<GpuContext>,
    context: &WgpuContext,
    surface: Option<wgpu::Surface<'static>>,
    config: WgpuSurfaceConfig,
    compositor_gpu: Option<CompositorGpuHint>,
    extra_requirements: Option<WgpuDeviceRequirements>,
) -> anyhow::Result<WgpuRenderer> {
    let validation_scope = context
        .device
        .push_error_scope(wgpu::ErrorFilter::Validation);
    let atlas = Arc::new(WgpuAtlas::from_context(context));
    let renderer = WgpuRenderer::new_internal(
        gpu_context,
        context,
        surface,
        config,
        compositor_gpu,
        extra_requirements,
        atlas,
    );
    let validation_error = gpui::block_on(validation_scope.pop());
    if let Some(error) = validation_error {
        anyhow::bail!("renderer pipeline initialization failed validation: {error}");
    }
    if context.device_lost() {
        anyhow::bail!("GPU device was lost during renderer initialization");
    }
    renderer
}

#[cfg(not(target_family = "wasm"))]
fn initialize_context_and_surface(
    display: DisplayHandleSource<'_>,
    surface_target: NativeSurfaceTarget,
    compositor_gpu: Option<CompositorGpuHint>,
    adapter_policy: SoftwareAdapterPolicy,
    extra_requirements: Option<&WgpuDeviceRequirements>,
) -> anyhow::Result<(WgpuContext, wgpu::Surface<'static>)> {
    NativeBackend::try_in_preference_order("a GPU context for the window", |backend| {
        let instance = backend.instance(display());
        let surface = create_surface(&instance.raw, surface_target)?;
        let context = WgpuContext::new_with_adapter_policy(
            instance,
            &surface,
            compositor_gpu,
            adapter_policy,
            extra_requirements,
        )?;
        Ok((context, surface))
    })
}

#[cfg(not(target_family = "wasm"))]
fn create_surface(
    instance: &wgpu::Instance,
    surface_target: NativeSurfaceTarget,
) -> anyhow::Result<wgpu::Surface<'static>> {
    let target = match surface_target {
        NativeSurfaceTarget::Window(raw_window_handle) => wgpu::SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: None,
            raw_window_handle,
        },
        #[cfg(target_os = "macos")]
        NativeSurfaceTarget::MetalLayer(layer) => {
            wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(layer)
        }
    };
    // SAFETY: window handles come from live windows. Metal layers come from a
    // `MetalLayerRef` borrowed for this call, and WGPU retains the layer.
    unsafe {
        instance
            .create_surface_unsafe(target)
            .map_err(|error| anyhow::anyhow!("failed to create surface: {error}"))
    }
}

#[cfg(all(test, target_os = "macos", feature = "test-support"))]
mod tests {
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    use gpui::{Bounds, DevicePixels, Point, Quad, ScaledPixels, Size};

    use super::*;

    fn renderer(
        context: &GpuContext,
        layer: &metal::MetalLayerRef,
    ) -> anyhow::Result<WgpuRenderer> {
        WgpuRenderer::new_for_metal_layer(
            Rc::clone(context),
            layer,
            WgpuSurfaceConfig {
                size: Size {
                    width: DevicePixels(2),
                    height: DevicePixels(2),
                },
                transparent: false,
                preferred_present_mode: None,
            },
            None,
        )
    }

    fn red_scene() -> Scene {
        let bounds = Bounds {
            origin: Point {
                x: ScaledPixels(0.0),
                y: ScaledPixels(0.0),
            },
            size: Size {
                width: ScaledPixels(2.0),
                height: ScaledPixels(2.0),
            },
        };
        let mut scene = Scene::default();
        scene.insert_primitive(Quad {
            bounds,
            content_mask: gpui::ContentMask {
                bounds,
                ..Default::default()
            },
            background: gpui::solid_background(gpui::red()),
            ..Default::default()
        });
        scene.finish();
        scene
    }

    #[test]
    fn metal_layer_renderers_recover_onto_one_new_device() -> anyhow::Result<()> {
        let context = GpuContext::default();
        let (first_layer, second_layer) = (metal::MetalLayer::new(), metal::MetalLayer::new());
        let mut first = renderer(&context, &first_layer)?;
        let mut second = renderer(&context, &second_layer)?;
        let (lost_device, _) = first.gpu_context();
        assert!(Arc::ptr_eq(&lost_device, &second.gpu_context().0));

        context
            .borrow()
            .as_ref()
            .expect("the renderers' context")
            .device_lost_flag()
            .store(true, Ordering::Relaxed);
        assert!(first.device_lost() && second.device_lost());

        // The driver is given time to settle before the context is recreated.
        assert!(first.recover_metal_layer(&first_layer).is_err());
        assert!(first.device_lost());
        std::thread::sleep(Duration::from_millis(400));
        first.recover_metal_layer(&first_layer)?;
        // The other window joins the context the first one recreated.
        second.recover_metal_layer(&second_layer)?;

        let (device, _) = first.gpu_context();
        assert!(!Arc::ptr_eq(&device, &lost_device));
        assert!(Arc::ptr_eq(&device, &second.gpu_context().0));
        assert!(!first.device_lost() && !second.device_lost());
        for renderer in [&mut first, &mut second] {
            let image = renderer.render_to_image(&red_scene())?;
            assert_eq!(image.get_pixel(1, 1).0, [255, 0, 0, 255]);
        }
        Ok(())
    }
}

/// Diagnostic: accumulate per-frame acquire/render/present wall time and the
/// frame's renderer work counters on Android, then log one line every two
/// seconds (docs/15 E4, docs/16 E3).
#[cfg(target_os = "android")]
#[derive(Default)]
struct PhaseTotals {
    frames: u32,
    acquire: std::time::Duration,
    render: std::time::Duration,
    present: std::time::Duration,
    passes: u64,
    draws: u64,
    shaded_quad_px: u64,
    shaded_shadow_px: u64,
    shaded_underline_px: u64,
    shaded_path_px: u64,
    shaded_img_px: u64,
    target_px: u64,
    gpu_ns: f64,
    gpu_samples: u64,
    max_gap: std::time::Duration,
    max_present: std::time::Duration,
    max_gpu_ns: f64,
    atlas_tiles: u64,
    monochrome_tiles: u64,
    subpixel_tiles: u64,
    polychrome_tiles: u64,
    atlas_bytes: u64,
    write_texture_calls: u64,
    write_texture_bytes: u64,
    staging_allocations: u64,
    copy_commands: u64,
}

#[cfg(target_os = "android")]
fn log_draw_phases(
    start: std::time::Instant,
    acquired: std::time::Instant,
    rendered: std::time::Instant,
    counters: FrameCounters,
    atlas: AtlasUploadStats,
    gpu_ns: Option<f64>,
    target_px: u64,
) {
    use std::cell::{Cell, RefCell};
    use std::time::Duration;
    thread_local! {
        static TOTALS: RefCell<PhaseTotals> = RefCell::new(PhaseTotals::default());
        static SINCE: Cell<Option<std::time::Instant>> = const { Cell::new(None) };
        static LAST_FRAME: Cell<Option<std::time::Instant>> = const { Cell::new(None) };
    }
    let now = std::time::Instant::now();
    let gap = LAST_FRAME.with(|last| {
        let previous = last.get();
        last.set(Some(now));
        previous.map(|t| now - t).unwrap_or_default()
    });
    let first = SINCE.with(|since| {
        if since.get().is_none() {
            since.set(Some(now));
            true
        } else {
            false
        }
    });
    TOTALS.with(|totals| {
        let mut totals = totals.borrow_mut();
        totals.frames += 1;
        totals.acquire += acquired - start;
        totals.render += rendered - acquired;
        let present = now - rendered;
        totals.present += present;
        if present > totals.max_present {
            totals.max_present = present;
        }
        if gap > totals.max_gap {
            totals.max_gap = gap;
        }
        totals.passes += u64::from(counters.passes);
        totals.draws += u64::from(counters.draws);
        totals.shaded_quad_px += counters.shaded_quad_px;
        totals.shaded_shadow_px += counters.shaded_shadow_px;
        totals.shaded_underline_px += counters.shaded_underline_px;
        totals.shaded_path_px += counters.shaded_path_px;
        totals.shaded_img_px += counters.shaded_img_px;
        totals.target_px += target_px;
        if let Some(ns) = gpu_ns {
            totals.gpu_ns += ns;
            totals.gpu_samples += 1;
            if ns > totals.max_gpu_ns {
                totals.max_gpu_ns = ns;
            }
        }
        totals.atlas_tiles += u64::from(atlas.tiles);
        totals.monochrome_tiles += u64::from(atlas.monochrome_tiles);
        totals.subpixel_tiles += u64::from(atlas.subpixel_tiles);
        totals.polychrome_tiles += u64::from(atlas.polychrome_tiles);
        totals.atlas_bytes += atlas.bytes;
        totals.write_texture_calls += u64::from(atlas.write_texture_calls);
        totals.write_texture_bytes += atlas.write_texture_bytes;
        totals.staging_allocations += u64::from(atlas.staging_allocations);
        totals.copy_commands += u64::from(atlas.copy_commands);
        if first {
            return;
        }
        let elapsed = SINCE.with(|since| since.get().map(|t| now - t).unwrap_or_default());
        if elapsed < Duration::from_secs(2) {
            return;
        }
        let n = totals.frames.max(1) as f64;
        let solid_px = totals.shaded_quad_px
            + totals.shaded_shadow_px
            + totals.shaded_underline_px
            + totals.shaded_path_px;
        let shaded_px = (solid_px + totals.shaded_img_px) as f64;
        let shaded_mpx = shaded_px / 1_000_000.0 / n;
        let img_mpx = totals.shaded_img_px as f64 / 1_000_000.0 / n;
        let quad_mpx = totals.shaded_quad_px as f64 / 1_000_000.0 / n;
        let shadow_mpx = totals.shaded_shadow_px as f64 / 1_000_000.0 / n;
        let underline_mpx = totals.shaded_underline_px as f64 / 1_000_000.0 / n;
        let path_mpx = totals.shaded_path_px as f64 / 1_000_000.0 / n;
        let overdraw = if totals.target_px > 0 {
            shaded_px / totals.target_px as f64
        } else {
            0.0
        };
        let gpu = if totals.gpu_samples > 0 {
            format!(
                "{:.1}ms",
                totals.gpu_ns / totals.gpu_samples as f64 / 1_000_000.0
            )
        } else {
            "n/a".to_owned()
        };
        log::info!(
            "draw phases: frames={} acquire={:.1}ms render={:.1}ms present={:.1}ms gpu={} \
             max_gap={:.1}ms max_present={:.1}ms max_gpu={:.1}ms \
             passes={:.1} draws={:.1} shaded={:.2}Mpx overdraw={:.2}x img={:.2}Mpx \
             quad={:.2}Mpx shadow={:.2}Mpx ul={:.2}Mpx path={:.2}Mpx \
             atlas inserts={:.1} (mono={:.1} subpixel={:.1} image={:.1}) \
             atlas bytes={:.0} write_texture={:.1}/{:.0}B staging_allocs={:.1} copy_cmds={:.1}",
            totals.frames,
            totals.acquire.as_secs_f64() * 1000.0 / n,
            totals.render.as_secs_f64() * 1000.0 / n,
            totals.present.as_secs_f64() * 1000.0 / n,
            gpu,
            totals.max_gap.as_secs_f64() * 1000.0,
            totals.max_present.as_secs_f64() * 1000.0,
            totals.max_gpu_ns / 1_000_000.0,
            totals.passes as f64 / n,
            totals.draws as f64 / n,
            shaded_mpx,
            overdraw,
            img_mpx,
            quad_mpx,
            shadow_mpx,
            underline_mpx,
            path_mpx,
            totals.atlas_tiles as f64 / n,
            totals.monochrome_tiles as f64 / n,
            totals.subpixel_tiles as f64 / n,
            totals.polychrome_tiles as f64 / n,
            totals.atlas_bytes as f64 / n,
            totals.write_texture_calls as f64 / n,
            totals.write_texture_bytes as f64 / n,
            totals.staging_allocations as f64 / n,
            totals.copy_commands as f64 / n,
        );
        *totals = PhaseTotals::default();
        SINCE.with(|since| since.set(Some(now)));
    });
}
