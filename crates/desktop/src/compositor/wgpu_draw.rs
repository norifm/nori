//! macOS and Windows: presentation and glass through wgpu, with Skia drawing each layer into a texture.

use super::*;
use slint::platform::skia_renderer::SkiaWGPU30Renderer;
use slint::wgpu_30::wgpu;
use nori_core::alog::{self, CrashEvent, GpuStage};
use nori_core::recovery::{self, Step};

/// Format of every layer and the surface; Skia renders it on Metal and Vulkan.
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;

/// A layer's renderer and the texture it keeps its pixels in between frames.
pub(super) struct LayerGpu {
    renderer: SkiaWGPU30Renderer,
    texture: RefCell<Option<(wgpu::Texture, wgpu::TextureView)>>,
}

impl LayerGpu {
    pub(super) fn take_picture(&self) -> Option<swipe::Picture> {
        self.texture.take().map(|(_, view)| swipe::Picture::Wgpu(view))
    }

    pub(super) fn renderer(&self) -> &dyn slint::platform::Renderer {
        &self.renderer
    }
}

/// This backend's part of `layer`: every layer draws through the backend chosen at start.
fn own(layer: &Layer) -> &LayerGpu {
    #[cfg(target_os = "windows")]
    let super::either::LayerGpu::Wgpu(own) = &layer.gpu else { unreachable!("a layer of the other backend") };
    #[cfg(not(target_os = "windows"))]
    let own = &layer.gpu;
    own
}

pub(super) struct Gpu {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    /// The step drawing on this GPU is ([`nori_core::recovery`]); none on the CPU, or where nothing else
    /// is left.
    step: Option<Step>,
    /// The glass pipelines, made by [`Gpu::prepare`] before any window exists, until the window's
    /// [`Draw`] takes them.
    glass: Cell<Option<Glass>>,
    /// Skia's context, which every layer draws with: made for the first.
    skia: RefCell<Option<skia_safe::gpu::DirectContext>>,
}

/// The GPUs to try, with the step each is: the lowest-power one, then the highest-performance one.
const GPUS: [(Step, wgpu::PowerPreference); 2] = [(Step::Wgpu, wgpu::PowerPreference::LowPower), (Step::OtherGpu, wgpu::PowerPreference::HighPerformance)];

fn instance() -> wgpu::Instance {
    let mut instance_descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    // Every draw uses a fixed vertex range; indirect-command pipelines are unused.
    instance_descriptor.flags.remove(wgpu::InstanceFlags::VALIDATION_INDIRECT_CALL);
    wgpu::Instance::new(instance_descriptor)
}

/// The GPU `power_preference` picks (the CPU's renderer with `cpu`), journaled: the time to here and to
/// [`GpuStage::DeviceOpened`] tell finding the GPU from opening it.
fn adapter(instance: &wgpu::Instance, power_preference: wgpu::PowerPreference, cpu: bool) -> Result<wgpu::Adapter, String> {
    let options = wgpu::RequestAdapterOptions { power_preference, force_fallback_adapter: cpu, ..Default::default() };
    let adapter = pollster::block_on(instance.request_adapter(&options)).map_err(|e| format!("no GPU: {e}"))?;
    let info = adapter.get_info();
    alog::info(&format!("drawing with {} ({:?}, {:?}, driver {} {})", info.name, info.backend, info.device_type, info.driver, info.driver_info));
    let (api, kind, driver) = (format!("{:?}", info.backend), format!("{:?}", info.device_type), format!("{} {}", info.driver, info.driver_info));
    alog::crash(CrashEvent::Gpu { name: &info.name, api: &api, kind: &kind, driver: driver.trim() });
    Ok(adapter)
}

/// What [`adapter`] finds for `power_preference`, without journaling it.
fn adapter_of(instance: &wgpu::Instance, power_preference: wgpu::PowerPreference) -> Option<wgpu::AdapterInfo> {
    let options = wgpu::RequestAdapterOptions { power_preference, ..Default::default() };
    pollster::block_on(instance.request_adapter(&options)).ok().map(|a| a.get_info())
}

/// Whether `a` and `b` are one GPU, as its driver names it.
fn same_gpu(a: &wgpu::AdapterInfo, b: &wgpu::AdapterInfo) -> bool {
    (a.backend, a.vendor, a.device, &a.device_pci_bus_id, &a.name) == (b.backend, b.vendor, b.device, &b.device_pci_bus_id, &b.name)
}

/// Drawing failed at `what`: in the log, and in the crash journal.
fn failed(what: &'static str, error: &str) {
    alog::info(&format!("wgpu: {what}: {error}"));
    alog::crash(CrashEvent::GpuFailed { what, error });
}

impl Gpu {
    /// The GPU to draw with: [`Gpu::on_a_gpu`], else, with every GPU crashed on, the lowest-power one as
    /// it is.
    #[cfg(not(target_os = "windows"))]
    pub(super) fn new() -> Result<Gpu, String> {
        Gpu::on_a_gpu().map_or_else(|| Gpu::with(wgpu::PowerPreference::LowPower, false, None), Ok)
    }

    /// The first GPU in [`GPUS`] the last runs did not crash on, and that opens; None without one. The
    /// highest-performance GPU is passed over when it is the lowest-power one (a computer with one GPU):
    /// that one is skipped, or was just tried.
    pub(super) fn on_a_gpu() -> Option<Gpu> {
        let instance = instance();
        // The lowest-power GPU, once asked for.
        let mut low: Option<wgpu::AdapterInfo> = None;
        for (step, power) in GPUS {
            let Some(_running) = recovery::step(step) else { continue };
            let adapter = match adapter(&instance, power, false) {
                Ok(a) => a,
                Err(e) => {
                    failed("no GPU", &e);
                    continue;
                }
            };
            if step == Step::OtherGpu {
                let low = low.take().or_else(|| adapter_of(&instance, wgpu::PowerPreference::LowPower));
                if low.is_some_and(|low| same_gpu(&low, &adapter.get_info())) {
                    alog::crash(CrashEvent::SameGpu);
                    continue;
                }
            } else {
                low = Some(adapter.get_info());
            }
            match Gpu::open(instance.clone(), adapter, Some(step)) {
                Ok(g) => return Some(g),
                Err(e) => failed("the GPU did not open", &e),
            }
        }
        None
    }

    /// Drawn on the CPU (WARP), with no GPU driver in the process.
    #[cfg(target_os = "windows")]
    pub(super) fn on_cpu() -> Result<Gpu, String> {
        Gpu::with(wgpu::PowerPreference::LowPower, true, None)
    }

    fn with(power_preference: wgpu::PowerPreference, cpu: bool, step: Option<Step>) -> Result<Gpu, String> {
        let instance = instance();
        let adapter = adapter(&instance, power_preference, cpu)?;
        Gpu::open(instance, adapter, step)
    }

    /// Opens `adapter` to draw with, as `step` (none on the CPU).
    fn open(instance: wgpu::Instance, adapter: wgpu::Adapter, step: Option<Step>) -> Result<Gpu, String> {
        let descriptor = wgpu::DeviceDescriptor { memory_hints: wgpu::MemoryHints::MemoryUsage, ..Default::default() };
        let (device, queue) = pollster::block_on(adapter.request_device(&descriptor)).map_err(|e| format!("the GPU: {e}"))?;
        alog::crash(CrashEvent::GpuStage(GpuStage::DeviceOpened));
        // wgpu's own handler panics: a command the GPU refuses costs a frame, not the app.
        device.on_uncaptured_error(std::sync::Arc::new(|e| alog::info(&format!("the GPU refused a command: {e}"))));
        let step = step.filter(|_| adapter.get_info().device_type != wgpu::DeviceType::Cpu);
        // nori never destroys its device: a loss is the GPU's (a driver reset, the GPU removed, its memory
        // gone), and nothing drawn on it shows again. The app ends as a crash in this GPU's step, so its
        // watcher starts it again drawing another way.
        device.set_device_lost_callback(move |_, why| {
            failed("the GPU was lost", &why);
            let _running = step.and_then(recovery::step);
            nori_host::desktop::watch::end_gpu_lost();
        });
        Ok(Gpu { instance, adapter, device, queue, step, glass: Cell::new(None), skia: RefCell::new(None) })
    }

    /// Compiles the glass pipelines now. Called before the event loop makes its first window: shader
    /// compiling can take seconds where a driver is slow, and on Windows a thread that owns a window and
    /// stops reading its messages stalls every program that sends to all windows (Explorer, the taskbar).
    pub(super) fn prepare(&self) {
        // A driver that crashes or hangs compiling them is this GPU's step.
        let _running = self.step.and_then(recovery::step);
        let glass = Glass::new(&self.device, &self.queue);
        alog::crash(CrashEvent::GpuStage(GpuStage::PipelinesMade));
        self.glass.set(Some(glass));
    }

    /// Drawn on the CPU: no GPU it can use (WARP on Windows).
    pub(super) fn software(&self) -> bool {
        self.adapter.get_info().device_type == wgpu::DeviceType::Cpu
    }

    /// The step drawing on this GPU is, while its window is made and first drawn.
    pub(super) fn step(&self) -> Option<Step> {
        self.step
    }

    /// A layer that keeps its texture between frames, so a change repaints only what it touched.
    pub(super) fn layer(&self) -> Result<LayerGpu, PlatformError> {
        let mut skia = self.skia.borrow_mut();
        let renderer = SkiaWGPU30Renderer::retained(self.instance.clone(), self.adapter.clone(), self.device.clone(), self.queue.clone(), skia.clone())?;
        skia.get_or_insert_with(|| renderer.context());
        renderer.set_resource_cache_limit(16 * 1024 * 1024);
        Ok(LayerGpu { renderer, texture: RefCell::new(None) })
    }

    /// Uploads decoded pixels once; Slint keeps the texture instead of CPU raster copies.
    pub(super) fn picture(&self, pixels: &[u8], width: u32, height: u32) -> slint::Image {
        let most = self.device.limits().max_texture_dimension_2d;
        if width > most || height > most {
            nori_core::alog::info(&format!("wgpu: a {width}×{height} picture is past this GPU's {most}"));
            return slint::Image::default();
        }
        let texture = self.image_texture(width, height);
        self.queue.write_texture(
            texture.as_image_copy(), pixels,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(width * 4), rows_per_image: Some(height) },
            texture.size(),
        );
        slint::Image::try_from(texture).expect("RGBA texture with render and sampling usages")
    }

    fn image_texture(&self, width: u32, height: u32) -> wgpu::Texture {
        self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("cover"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        })
    }

    /// Card covers are decoded to equal squares; copy their pixels into one seamless image.
    pub(super) fn mosaic(&self, images: &[slint::Image]) -> Option<slint::Image> {
        if images.len() != 4 { return None; }
        let textures: Vec<_> = images.iter().map(slint::Image::to_wgpu_30_texture).collect::<Option<_>>()?;
        let size = textures[0].size();
        if size.width != size.height || textures.iter().any(|t| t.size() != size) || size.width * 2 > self.device.limits().max_texture_dimension_2d { return None; }
        let target = self.image_texture(size.width * 2, size.height * 2);
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("pick covers") });
        for (i, texture) in textures.iter().enumerate() {
            let mut destination = target.as_image_copy();
            destination.origin = wgpu::Origin3d { x: (i as u32 % 2) * size.width, y: (i as u32 / 2) * size.height, z: 0 };
            encoder.copy_texture_to_texture(texture.as_image_copy(), destination, size);
        }
        self.queue.submit([encoder.finish()]);
        Some(slint::Image::try_from(target).expect("RGBA texture with render and sampling usages"))
    }

}

/// Format of the blur pyramid: half floats, so a long smooth blur does not band.
const PYRAMID_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// The page blurred at every halving: the texture, a view of each mip to draw into, and one of them all
/// to read.
struct Pyramid {
    texture: wgpu::Texture,
    mips: Vec<wgpu::TextureView>,
    all: wgpu::TextureView,
    sizes: [PhysicalSize; 3],
    tint: [wgpu::TextureView; 3],
    corrected: Cell<Option<Tint>>,
}

pub(super) struct Draw {
    gpu: Rc<Gpu>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    glass: Glass,
    /// Surface must be reconfigured before the next frame.
    stale: bool,
    /// Each frame given to the GPU, for the thread that waits for it ([`gpu_waiter`]).
    drawn: std::sync::mpsc::Sender<wgpu::SubmissionIndex>,
    /// Drawn on the CPU (no GPU it can use): the pills are paper, as no blur is affordable there.
    software: bool,
    /// No frame presented yet: its stages are journaled.
    first: bool,
}

/// glass.wgsl's pipelines, their bind groups, and the page's blur pyramid.
struct Glass {
    device: wgpu::Device,
    queue: wgpu::Queue,
    copy: wgpu::RenderPipeline,
    over: wgpu::RenderPipeline,
    down: wgpu::RenderPipeline,
    tint: wgpu::RenderPipeline,
    pill: wgpu::RenderPipeline,
    plate: wgpu::RenderPipeline,
    fade: wgpu::RenderPipeline,
    focus: wgpu::RenderPipeline,
    bind: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    groups: RefCell<Vec<Group>>,
    next_group: Cell<usize>,
    pyramid: Option<Pyramid>,
    /// The pyramid holds the page as last rendered, with these shapes left out.
    blurred: Option<Vec<Raised>>,
}

struct Group {
    buffer: wgpu::Buffer,
    /// What the buffer holds, so an unchanged frame writes nothing.
    uniforms: Uniforms,
    a: wgpu::TextureView,
    b: wgpu::TextureView,
    binding: wgpu::BindGroup,
}

impl Draw {
    pub(super) fn size(&self) -> PhysicalSize { PhysicalSize::new(self.config.width, self.config.height) }

    pub(super) fn new(gpu: &Rc<Gpu>, window: Arc<WinitWindow>, proxy: &EventLoopProxy<Wake>) -> Result<Draw, String> {
        let d = &gpu.device;
        let size = window.inner_size();
        #[cfg(target_os = "linux")]
        let composited_x11 = {
            use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
            let native = window.window_handle().is_ok_and(|h| matches!(h.as_raw(), RawWindowHandle::Xlib(_) | RawWindowHandle::Xcb(_)));
            native && (|| {
                use x11rb::protocol::xproto::ConnectionExt;
                let (connection, screen) = x11rb::connect(None).ok()?;
                let selection = connection.intern_atom(true, format!("_NET_WM_CM_S{screen}").as_bytes()).ok()?.reply().ok()?.atom;
                let owner = connection.get_selection_owner(selection).ok()?.reply().ok()?.owner;
                Some(owner != 0)
            })().unwrap_or(false)
        };
        let surface = gpu.instance.create_surface(window).map_err(|e| e.to_string())?;
        alog::crash(CrashEvent::GpuStage(GpuStage::SurfaceMade));
        let mut config = surface.get_default_config(&gpu.adapter, size.width.max(1), size.height.max(1)).ok_or("the surface has no configuration")?;
        config.format = FORMAT;
        config.alpha_mode = wgpu::CompositeAlphaMode::Auto;
        config.present_mode = wgpu::PresentMode::AutoVsync;
        #[cfg(target_os = "linux")]
        if composited_x11 && surface.get_capabilities(&gpu.adapter).present_modes.contains(&wgpu::PresentMode::Immediate) {
            // The X11 compositor synchronizes display; pace drawing without blocking input on vblank.
            config.present_mode = wgpu::PresentMode::Immediate;
        }
        surface.configure(d, &config);
        alog::crash(CrashEvent::GpuStage(GpuStage::SurfaceConfigured));
        let drawn = gpu_waiter(d.clone(), proxy.clone())?;
        let glass = gpu.glass.take().unwrap_or_else(|| Glass::new(d, &gpu.queue));
        Ok(Draw { gpu: gpu.clone(), surface, config, glass, stale: false, drawn, software: gpu.software(), first: true })
    }

    pub(super) fn resize(&mut self, w: u32, h: u32) {
        self.config.width = w.max(1);
        self.config.height = h.max(1);
        self.glass.pyramid = None;
        self.glass.groups.borrow_mut().clear();
        self.stale = true;
    }

    /// Lets go of what only a window on screen needs: the layers' pixels, the blur and what Skia keeps for
    /// reuse. The next frame draws them all anew before it shows.
    pub(super) fn release(&mut self, s: &Shared) {
        for (layer, _) in s.layers.borrow().iter() {
            let own = own(layer);
            own.texture.take();
            own.renderer.free_gpu_resources();
        }
        self.glass.pyramid = None;
        self.glass.blurred = None;
        self.glass.groups.borrow_mut().clear();
        // wgpu destroys what was dropped only when asked how far the GPU is.
        if let Err(e) = self.gpu.device.poll(wgpu::PollType::Poll) {
            alog::info(&format!("wgpu: letting a hidden window's memory go: {e}"));
        }
    }

    /// Renders dirty layers, then composites the page, the fades, and the pills on top. Whether the frame
    /// is done with (drawn, or the window hidden); false when the surface had none to give, and it is
    /// drawn again soon.
    pub(super) fn frame(&mut self, s: &Shared, mut win: LogicalSize) -> Result<bool, String> {
        self.glass.next_group.set(0);
        let gpu = self.gpu.clone();
        let d = &gpu.device;
        let scale = s.window.borrow().as_ref().map_or(1.0, |w| w.scale_factor() as f32);
        if std::mem::take(&mut self.stale) {
            self.surface.configure(d, &self.config);
        }
        // Acquire before Skia submits this frame so the fence wait only covers earlier work.
        let mut acquired = self.surface.get_current_texture();
        if matches!(acquired, wgpu::CurrentSurfaceTexture::Outdated) {
            // X11 can resize again while configuration waits for outstanding presentation.
            let size = s.window.borrow().as_ref().unwrap().inner_size();
            s.size.set(PhysicalSize::new(size.width, size.height));
            self.resize(size.width, size.height);
            layout_layers(s);
            win = LogicalSize::new(size.width as f32 / scale, size.height as f32 / scale);
            self.surface.configure(d, &self.config);
            self.stale = false;
            acquired = self.surface.get_current_texture();
        }
        let frame = match acquired {
            wgpu::CurrentSurfaceTexture::Success(f) | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            // Also when the window was hidden before it was ever shown, so winit sends no Occluded.
            wgpu::CurrentSurfaceTexture::Occluded => {
                set_occluded(s, true);
                return Ok(true);
            }
            wgpu::CurrentSurfaceTexture::Outdated => {
                self.stale = true;
                redraw(s);
                return Ok(false);
            }
            wgpu::CurrentSurfaceTexture::Timeout => {
                redraw(s);
                return Ok(false);
            }
            _ => {
                self.surface.configure(d, &self.config);
                return Ok(true);
            }
        };
        self.stage(GpuStage::FrameAcquired);
        for (layer, role) in s.layers.borrow().iter() {
            let Some(role) = role.get().filter(|r| s.seen(*r) > 0.0) else { continue };
            let size = layer.size.get();
            let own = own(layer);
            let fresh = own.texture.borrow().as_ref().is_none_or(|(t, _)| t.width() != size.width || t.height() != size.height);
            if fresh {
                let t = texture(d, size.width, size.height, "layer");
                let v = t.create_view(&Default::default());
                *own.texture.borrow_mut() = Some((t, v));
            }
            let asked = layer.dirty.replace(false) || fresh;
            if paints(asked, &layer.window) {
                let mut drew = true;
                if let Some((t, _)) = own.texture.borrow().as_ref() {
                    prepare_layer(&gpu, t, fresh);
                    match own.renderer.render_to_texture_kept(t, !fresh) {
                        Ok(share) => drew = share > 0.0,
                        Err(e) => nori_core::alog::info(&format!("a layer was not drawn: {e}")),
                    }
                }
                // Painted only as it animates, the page keeps its blur unless something on it changed.
                if role == Role::Page && (asked || drew) {
                    self.glass.blurred = None;
                }
            }
        }
        let target = frame.texture.create_view(&Default::default());
        let layers = s.layers.borrow();
        let find = |r: Role| layers.iter().find(|(_, x)| x.get() == Some(r)).and_then(|(l, _)| own(l).texture.borrow().as_ref().map(|(_, v)| v.clone()));
        let mut enc = d.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("frame") });
        let Some(page) = find(Role::Page) else {
            // Presented anyway, cleared: on Direct3D 12 a frame dropped unpresented makes each later
            // acquire wait a second for the swapchain (wgpu 30).
            pass(&mut enc, &target, &[], true);
            drop(layers);
            gpu.queue.submit([enc.finish()]);
            gpu.queue.present(frame);
            return Ok(true);
        };
        self.stage(GpuStage::FrameRendered);
        let (w, h) = (self.config.width as f32, self.config.height as f32);
        let raised = s.raised();
        let focus = s.focus(&raised).filter(|_| !self.software);
        let glass_needed = !self.software && (s.seen(Role::Top) > 0.0 || s.seen(Role::Player) > 0.0 || focus.is_some());
        if glass_needed {
            self.glass.blur_page(&mut enc, &page, self.size(), focus.as_ref().map_or(&[], |f| &f.raised), scale);
        }
        let g = &self.glass;
        let pyramid = g.pyramid.as_ref().map(|p| p.all.clone());
        if !self.software && (s.seen(Role::Top) > 0.0 || s.seen(Role::Player) > 0.0) {
            g.tint_page(&mut enc, &page, Tint { page: s.page_colour.get(), light: s.pill_light.get(), scale });
        }
        // One pass for the whole composite: every draw reads the layers and the pyramid, never the target.
        let mut transition = s.transition.borrow_mut();
        let copy = match swipe::Transition::frame(&mut transition, s, scale) {
            Some((swipe::Picture::Wgpu(previous), shape)) => {
                let [red, green, blue] = s.page_colour.get();
                let u = uniforms([0., 0., w, h], [w, h, w, h], shape, [red, green, blue, 0.], [0.; 4], [0.; 4]);
                (&g.copy, g.group(&u, &page, previous))
            }
            _ => g.copy_draw(&page, pyramid.as_ref().unwrap_or(&page), [w, h]),
        };
        drop(transition);
        let mut draws = vec![copy];
        if let (Some(f), Some(py)) = (&focus, &pyramid) {
            draws.push(g.focus_draw(f, &page, py, [w, h], scale));
        }
        let [red, green, blue] = s.page_colour.get();
        let (corner, sidebar) = (s.corner(), s.sidebar());
        for role in [Role::Top, Role::Player] {
            let seen = s.seen(role);
            let (Some(view), true) = (find(role), seen > 0.0) else { continue };
            // How much of the pill, its glass and its fade is left out as it fades.
            let gone = [0.0, 0.0, 0.0, 1.0 - seen];
            draws.push(g.fade_draw(&fade_of(role, win, corner, sidebar), [red, green, blue], &raised, &page, [w, h], scale, gone));
            let (rect, radius) = (pill_rect(role, win, corner, sidebar).scaled(scale), pill_radius(role) * scale);
            let u = pill_uniforms(rect, radius, [red, green, blue], [w, h], gone, &raised, scale);
            let (background, texture) = if self.software {
                (&g.plate, &page)
            } else {
                (&g.pill, &g.pyramid.as_ref().unwrap().tint[2])
            };
            draws.push((background, g.group(&u, &page, texture)));
            draws.push((&g.over, g.group(&u, &view, &view)));
        }
        // The caption buttons lie over the top fade, on no glass of their own.
        if let (Some(view), true) = (find(Role::Caption), s.shown(Role::Caption)) {
            let u = uniforms(layer_rect(Role::Caption, win, corner, sidebar).scaled(scale), [w, h, w, h], [0.0; 4], [0.0; 4], [0.0; 4], [0.0; 4]);
            draws.push((&g.over, g.group(&u, &view, &view)));
        }
        pass(&mut enc, &target, &draws, true);
        drop((draws, layers));
        let index = gpu.queue.submit([enc.finish()]);
        gpu.queue.present(frame);
        self.stage(GpuStage::FramePresented);
        self.first = false;
        s.frames.borrow_mut().in_flight = self.drawn.send(index).is_ok();
        self.glass.groups.borrow_mut().truncate(self.glass.next_group.get());
        Ok(true)
    }

    /// Journals `stage` of the first frame.
    fn stage(&self, stage: GpuStage) {
        if self.first {
            alog::crash(CrashEvent::GpuStage(stage));
        }
    }
}

impl Glass {
    fn new(d: &wgpu::Device, q: &wgpu::Queue) -> Glass {
        let shader = d.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("glass"), source: wgpu::ShaderSource::Wgsl(include_str!("../../../glsl/glass.wgsl").into()) });
        let tex = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
            count: None,
        };
        let bind = d.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("glass"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                    count: None,
                },
                tex(1),
                wgpu::BindGroupLayoutEntry { binding: 2, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
                tex(3),
            ],
        });
        let layout = d.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("glass"), bind_group_layouts: &[Some(&bind)], immediate_size: 0 });
        let premultiplied = wgpu::BlendState {
            color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add },
            alpha: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add },
        };
        let pipeline = |entry: &str, blend: Option<wgpu::BlendState>, format: wgpu::TextureFormat| {
            d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&layout),
                vertex: wgpu::VertexState { module: &shader, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
                primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let sampler = d.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("glass"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Glass {
            device: d.clone(),
            queue: q.clone(),
            copy: pipeline("fs_copy", None, FORMAT),
            over: pipeline("fs_copy", Some(premultiplied), FORMAT),
            down: pipeline("fs_down", None, PYRAMID_FORMAT),
            tint: pipeline("fs_tint", None, PYRAMID_FORMAT),
            pill: pipeline("fs_pill", Some(premultiplied), FORMAT),
            plate: pipeline("fs_plate", Some(premultiplied), FORMAT),
            fade: pipeline("fs_fade", Some(premultiplied), FORMAT),
            focus: pipeline("fs_focus", None, FORMAT),
            bind,
            sampler,
            groups: RefCell::new(Vec::new()),
            next_group: Cell::new(0),
            pyramid: None,
            blurred: None,
        }
    }

    /// Draws the page's blur pyramid, each level a 13-tap downsample of the one above it, the first leaving
    /// out what is `raised` over the page, unless it already holds the page as last rendered with those left out.
    fn blur_page(&mut self, enc: &mut wgpu::CommandEncoder, page: &wgpu::TextureView, size: PhysicalSize, raised: &[Raised], scale: f32) {
        let (w, h) = ((size.width / 2).max(1), (size.height / 2).max(1));
        let sizes = tint_sizes(size, scale);
        let sized = self.pyramid.as_ref().is_some_and(|p| p.texture.width() == w && p.texture.height() == h && p.sizes == sizes);
        if sized && self.blurred.as_deref() == Some(raised) {
            return;
        }
        if !sized {
            self.pyramid = Some(pyramid(&self.device, w, h, sizes));
        }
        self.blurred = Some(raised.to_vec());
        let Some(p) = &self.pyramid else { return };
        p.corrected.set(None);
        // Each blur and tint pass replaces its whole target. Clear on entry so
        // tile-based GPUs can discard the previous frame instead of loading it.
        for (k, target) in p.mips.iter().enumerate() {
            let from = if k == 0 { page } else { &p.mips[k - 1] };
            let (tw, th) = ((w >> k).max(1) as f32, (h >> k).max(1) as f32);
            let u = uniforms([0.0, 0.0, tw, th], [tw, th, tw, th], [0.0; 4], [0.0; 4], [0.0; 4], [0.0; 4]);
            let u = if k == 0 { with_raised(u, raised, scale) } else { u };
            let g = self.group(&u, from, from);
            pass(enc, target, &[(&self.down, g)], true);
        }
    }

    /// Reuse the result on frames where only the controls changed.
    fn tint_page(&self, enc: &mut wgpu::CommandEncoder, page: &wgpu::TextureView, tint: Tint) {
        let p = self.pyramid.as_ref().unwrap();
        if p.corrected.get() == Some(tint) {
            return;
        }
        let u = tint.uniforms(p.sizes[0]);
        pass(enc, &p.tint[0], &[(&self.tint, self.group(&u, page, &p.all))], true);
        for k in 1..3 {
            let from = &p.tint[k - 1];
            let u = tint.uniforms(p.sizes[k]);
            pass(enc, &p.tint[k], &[(&self.down, self.group(&u, from, from))], true);
        }
        p.corrected.set(Some(tint));
    }

    /// The page as it is, over a `view` sized target.
    fn copy_draw(&self, page: &wgpu::TextureView, pyramid: &wgpu::TextureView, [w, h]: [f32; 2]) -> (&wgpu::RenderPipeline, wgpu::BindGroup) {
        let u = uniforms([0.0, 0.0, w, h], [w, h, w, h], [0.0; 4], [0.0; 4], [0.0; 4], [0.0; 4]);
        (&self.copy, self.group(&u, page, pyramid))
    }

    /// The page's colour over what runs out under a pill, leaving out what is `raised` over the page.
    #[allow(clippy::too_many_arguments)] // the fade's uniforms, laid out in one place
    fn fade_draw(&self, f: &Fade, [r, g, b]: [f32; 3], raised: &[Raised], page: &wgpu::TextureView, [w, h]: [f32; 2], scale: f32, gone: [f32; 4]) -> (&wgpu::RenderPipeline, wgpu::BindGroup) {
        let u = uniforms(f.strip.scaled(scale), [w, h, w, h], [0.0; 4], [r, g, b, 0.0], [f.at, f.top as u8 as f32, 0.0, 0.0], gone);
        (&self.fade, self.group(&with_raised(u, raised, scale), page, page))
    }

    /// The lyrics' focus over the page, on a `view` sized target.
    fn focus_draw(&self, f: &Focus, page: &wgpu::TextureView, pyramid: &wgpu::TextureView, [w, h]: [f32; 2], scale: f32) -> (&wgpu::RenderPipeline, wgpu::BindGroup) {
        let r = [f.region[0] * scale, f.region[1] * scale, f.region[2] * scale, f.region[3] * scale];
        let u = uniforms(r, [w, h, w, h], [0.0; 4], [0.0; 4], [f.band_top * scale, f.band_h * scale, f.pitch * scale, scale], [0.0; 4]);
        (&self.focus, self.group(&with_raised(u, &f.raised, scale), page, pyramid))
    }

    fn group(&self, u: &Uniforms, a: &wgpu::TextureView, b: &wgpu::TextureView) -> wgpu::BindGroup {
        let slot = self.next_group.get();
        self.next_group.set(slot + 1);
        let mut groups = self.groups.borrow_mut();
        if let Some(group) = groups.get_mut(slot) {
            if &group.a == a && &group.b == b {
                if &group.uniforms != u {
                    self.queue.write_buffer(&group.buffer, 0, u);
                    group.uniforms = *u;
                }
                return group.binding.clone();
            }
        }
        let buf = groups.get(slot).map(|group| group.buffer.clone()).unwrap_or_else(|| self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("glass"), size: u.len() as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false,
        }));
        self.queue.write_buffer(&buf, 0, u);
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("glass"),
            layout: &self.bind,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(a) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(b) },
            ],
        });
        let entry = Group { buffer: buf, uniforms: *u, a: a.clone(), b: b.clone(), binding: group.clone() };
        if slot == groups.len() {
            groups.push(entry);
        } else {
            groups[slot] = entry;
        }
        group
    }
}

/// Skia writes outside wgpu's tracker; initialize first and restore its expected attachment state.
fn prepare_layer(gpu: &Gpu, texture: &wgpu::Texture, fresh: bool) {
    // Metal tracks no texture states: a kept texture needs nothing before Skia draws into it.
    if !fresh && cfg!(target_os = "macos") {
        return;
    }
    let mut encoder = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("Slint layer attachment") });
    if fresh {
        let view = texture.create_view(&Default::default());
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Slint layer init"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view, depth_slice: None, resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: None, timestamp_writes: None, occlusion_query_set: None, multiview_mask: None,
        });
    } else {
        encoder.transition_resources(std::iter::empty(), [wgpu::TextureTransition { texture, selector: None, state: wgpu::TextureUses::COLOR_TARGET }].into_iter());
    }
    gpu.queue.submit([encoder.finish()]);
}

/// A pyramid `w` x `h` at its largest, halving up to [`PYRAMID_LEVELS`] times.
fn pyramid(d: &wgpu::Device, w: u32, h: u32, sizes: [PhysicalSize; 3]) -> Pyramid {
    let levels = PYRAMID_LEVELS.min(32 - w.max(h).leading_zeros());
    let texture = d.create_texture(&wgpu::TextureDescriptor {
        label: Some("pyramid"),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: levels,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: PYRAMID_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let mips = (0..levels).map(|k| texture.create_view(&wgpu::TextureViewDescriptor { base_mip_level: k, mip_level_count: Some(1), ..Default::default() })).collect();
    let all = texture.create_view(&Default::default());
    let tint = sizes.map(|size| d.create_texture(&wgpu::TextureDescriptor {
        label: Some("pill tint"),
        size: wgpu::Extent3d { width: size.width, height: size.height, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: PYRAMID_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    }).create_view(&Default::default()));
    Pyramid { texture, mips, all, sizes, tint, corrected: Cell::new(None) }
}

fn texture(d: &wgpu::Device, w: u32, h: u32, label: &str) -> wgpu::Texture {
    d.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: w.max(1), height: h.max(1), depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    })
}

/// Waits off the main thread for each frame given to the GPU, then wakes the loop ([`Wake::Drawn`]).
fn gpu_waiter(device: wgpu::Device, proxy: EventLoopProxy<Wake>) -> Result<std::sync::mpsc::Sender<wgpu::SubmissionIndex>, String> {
    let (tx, rx) = std::sync::mpsc::channel::<wgpu::SubmissionIndex>();
    std::thread::Builder::new()
        .name("nori-gpu-wait".into())
        .spawn(move || {
            for index in rx {
                if let Err(e) = device.poll(wgpu::PollType::Wait { submission_index: Some(index), timeout: None }) {
                    nori_core::alog::info(&format!("waiting for the GPU: {e}"));
                }
                if proxy.send_event(Wake::Drawn).is_err() {
                    return;
                }
            }
        })
        .map_err(|e| format!("the GPU's waiting thread: {e}"))?;
    Ok(tx)
}

/// Draws each pipeline over the target with its bind group, in order, in one render pass.
fn pass(enc: &mut wgpu::CommandEncoder, target: &wgpu::TextureView, draws: &[(&wgpu::RenderPipeline, wgpu::BindGroup)], clear: bool) {
    let mut p = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: None,
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: target,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations { load: if clear { wgpu::LoadOp::Clear(wgpu::Color::BLACK) } else { wgpu::LoadOp::Load }, store: wgpu::StoreOp::Store },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    for (pipeline, group) in draws {
        p.set_pipeline(pipeline);
        p.set_bind_group(0, group, &[]);
        p.draw(0..4, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    slint::slint! {
        #[edition = "1.19"]
        export component CoverWindow inherits Window {
            width: 256px; height: 256px;
            in-out property <int> revision;
            pure callback cover(int, int) -> image;
            for tile in 16: Rectangle {
                x: mod(tile, 4) * 64px; y: floor(tile / 4) * 64px;
                width: 64px; height: 64px;
                border-radius: 6px; clip: true;
                Image {
                    width: 64px; height: 64px;
                    source: root.cover(tile, root.revision);
                }
                Text { x: 0px; y: 48px; height: 16px; text: "Cover"; color: white; }
            }
        }
    }

    /// A command the GPU refuses (a picture with no pixels) is logged, not a panic that ends the app.
    #[test]
    fn a_refused_gpu_command_leaves_the_app_running() {
        let gpu = Gpu::with(wgpu::PowerPreference::LowPower, false, None).unwrap();
        let _ = gpu.picture(&[], 0, 0);
        assert!(nori_core::alog::recent().iter().any(|(_, line)| line.starts_with("the GPU refused a command")));
    }

    /// The GPU drawn on passes over the ones the last runs crashed on: the other GPU after the first (none
    /// where it is the same GPU, as on a Mac), none after both. Each run in a process of its own: the marks
    /// are the whole process's.
    #[test]
    #[cfg(target_os = "macos")]
    fn a_gpu_the_last_run_crashed_on_is_passed_over() {
        const LEFT: &str = "NORI_CRASHED_GPU";
        let Some(left) = std::env::var_os(LEFT) else {
            let instance = instance();
            let gpus = [wgpu::PowerPreference::LowPower, wgpu::PowerPreference::HighPerformance].map(|p| adapter_of(&instance, p).expect("a GPU"));
            let other = if same_gpu(&gpus[0], &gpus[1]) { "None" } else { "Some(OtherGpu)" };
            for (left, drawn) in [("running wgpu", other), ("crashed wgpu:2\nrunning other-gpu", "None")] {
                let dir = nori_testdir::TempDir::new("desktop-crashed-gpu");
                std::fs::write(dir.path().join("recovery"), format!("version 1\n{left}\n")).unwrap();
                let run = std::process::Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", "compositor::wgpu_draw::tests::a_gpu_the_last_run_crashed_on_is_passed_over", "--nocapture"])
                    .env(LEFT, dir.path())
                    .output()
                    .unwrap();
                let out = String::from_utf8_lossy(&run.stdout);
                assert!(run.status.success() && out.contains(&format!("drawn on {drawn}")), "{left:?}: {out}");
            }
            return;
        };
        recovery::start(std::path::Path::new(&left), "1");
        println!("drawn on {:?}", Gpu::on_a_gpu().map(|g| g.step().expect("a GPU, not the CPU")));
    }

    /// A GPU lost under the app ends it as a crash in that GPU's step, which the next run passes over,
    /// not a window that never draws again. In a process of its own, which it ends.
    #[test]
    #[cfg(target_os = "macos")]
    fn a_lost_gpu_ends_the_app_as_a_crash_in_its_step() {
        const LOST: &str = "NORI_LOST_GPU";
        let Some(dir) = std::env::var_os(LOST) else {
            let dir = nori_testdir::TempDir::new("desktop-lost-gpu");
            let run = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "compositor::wgpu_draw::tests::a_lost_gpu_ends_the_app_as_a_crash_in_its_step", "--nocapture"])
                .env(LOST, dir.path())
                .output()
                .unwrap();
            let marks = std::fs::read_to_string(dir.path().join("recovery")).unwrap();
            assert!(!run.status.success() && marks.contains("running wgpu"), "{:?}: {marks}", run.status);
            return;
        };
        recovery::start(std::path::Path::new(&dir), "1");
        let gpu = Gpu::with(wgpu::PowerPreference::LowPower, false, Some(Step::Wgpu)).unwrap();
        gpu.device.destroy();
        let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
    }

    /// A sub-pixel step of the seek bar draws the player once, not again on the next animation tick.
    #[test]
    #[cfg(target_os = "macos")]
    fn a_seek_step_draws_the_player_once() {
        struct TestPlatform { gpu: Rc<Gpu>, layer: Rc<RefCell<Option<Rc<Layer>>>>, clock: Rc<Cell<Duration>> }
        impl slint::platform::Platform for TestPlatform {
            fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
                let gpu = &self.gpu;
                let renderer = SkiaWGPU30Renderer::new(gpu.instance.clone(), gpu.adapter.clone(), gpu.device.clone(), gpu.queue.clone())?;
                let layer = Rc::new_cyclic(|me: &Weak<Layer>| Layer {
                    window: slint::Window::new(me.clone() as Weak<dyn WindowAdapter>), gpu: LayerGpu { renderer, texture: RefCell::new(None) },
                    size: Cell::new(PhysicalSize::new(1000, 64)), dirty: Cell::new(true), ime: Cell::new(None),
                    shared: Weak::new(),
                });
                *self.layer.borrow_mut() = Some(layer.clone());
                Ok(layer)
            }
            fn duration_since_start(&self) -> Duration {
                self.clock.get()
            }
        }
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        let gpu = Rc::new(Gpu { instance, adapter, device, queue, step: None, glass: Cell::new(None), skia: RefCell::new(None) });
        let (layer, clock) = (Rc::new(RefCell::new(None)), Rc::new(Cell::new(Duration::ZERO)));
        slint::platform::set_platform(Box::new(TestPlatform { gpu: gpu.clone(), layer: layer.clone(), clock: clock.clone() })).unwrap();
        use slint::ComponentHandle;
        let bar = crate::PlayerBar::new().unwrap();
        bar.window().dispatch_event(WindowEvent::Resized { size: LogicalSize::new(1000.0, 64.0) });
        bar.set_room(1000.0);
        bar.set_has_song(true);
        bar.set_duration_ms(200_000);
        bar.set_position_ms(50_000);
        bar.show().unwrap();
        let layer = layer.borrow().clone().unwrap();
        let target = texture(&gpu.device, 1000, 64, "player");
        let tick = |ms: u64| {
            clock.set(clock.get() + Duration::from_millis(ms));
            slint::platform::update_timers_and_animations();
            let drawn = layer.dirty.replace(false);
            if drawn {
                prepare_layer(&gpu, &target, false);
                layer.gpu.renderer.render_to_texture(&target).unwrap();
            }
            drawn
        };
        tick(1000);
        tick(1000);
        bar.set_position_ms(50_066);
        assert!(tick(16), "the step draws");
        assert!(!tick(16), "the frame after it has nothing new");
    }

    /// A seek step repaints the bar and its time, not the whole player, and leaves the pixels a whole
    /// repaint would.
    #[test]
    #[cfg(target_os = "macos")]
    fn a_seek_step_repaints_only_what_moved() {
        struct TestPlatform { gpu: Rc<Gpu>, layers: Rc<RefCell<Vec<Rc<Layer>>>> }
        impl slint::platform::Platform for TestPlatform {
            fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
                let gpu = &self.gpu;
                let renderer = SkiaWGPU30Renderer::retained(gpu.instance.clone(), gpu.adapter.clone(), gpu.device.clone(), gpu.queue.clone(), None)?;
                let layer = Rc::new_cyclic(|me: &Weak<Layer>| Layer {
                    window: slint::Window::new(me.clone() as Weak<dyn WindowAdapter>), gpu: LayerGpu { renderer, texture: RefCell::new(None) },
                    size: Cell::new(PhysicalSize::new(1000, 64)), dirty: Cell::new(true), ime: Cell::new(None),
                    shared: Weak::new(),
                });
                self.layers.borrow_mut().push(layer.clone());
                Ok(layer)
            }
        }
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        let gpu = Rc::new(Gpu { instance, adapter, device, queue, step: None, glass: Cell::new(None), skia: RefCell::new(None) });
        let layers = Rc::new(RefCell::new(Vec::new()));
        slint::platform::set_platform(Box::new(TestPlatform { gpu: gpu.clone(), layers: layers.clone() })).unwrap();
        use slint::ComponentHandle;
        // The same player twice: one steps, the other is drawn whole where it got to.
        let bars = [crate::PlayerBar::new().unwrap(), crate::PlayerBar::new().unwrap()];
        for bar in &bars {
            bar.window().dispatch_event(WindowEvent::Resized { size: LogicalSize::new(1000.0, 64.0) });
            bar.set_room(1000.0);
            bar.set_has_song(true);
            bar.set_duration_ms(200_000);
            bar.set_position_ms(50_000);
            bar.show().unwrap();
        }
        let targets: Vec<wgpu::Texture> = (0..2).map(|_| gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("player"), size: wgpu::Extent3d { width: 1000, height: 64, depth_or_array_layers: 1 },
            mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2, format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC, view_formats: &[],
        })).collect();
        let draw = |index: usize, kept: bool| {
            prepare_layer(&gpu, &targets[index], !kept);
            layers.borrow()[index].gpu.renderer.render_to_texture_kept(&targets[index], kept).unwrap()
        };
        assert_eq!(draw(0, false), 1.0, "a fresh texture is drawn whole");
        bars[0].set_position_ms(50_066);
        let share = draw(0, true);
        assert!(share < 0.1, "a step repaints {:.0} % of the player", share * 100.0);
        bars[1].set_position_ms(50_066);
        draw(1, false);
        // Rows padded to the copy alignment.
        let row = 4096;
        let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("players"), size: 2 * row * 64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false,
        });
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        for (index, target) in targets.iter().enumerate() {
            encoder.copy_texture_to_buffer(target.as_image_copy(), wgpu::TexelCopyBufferInfo {
                buffer: &buffer, layout: wgpu::TexelCopyBufferLayout { offset: index as u64 * row * 64, bytes_per_row: Some(row as u32), rows_per_image: Some(64) },
            }, target.size());
        }
        gpu.queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |result| tx.send(result).unwrap());
        gpu.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        let pixels = buffer.slice(..).get_mapped_range().unwrap();
        let (stepped, whole) = pixels.split_at(row as usize * 64);
        let rows = |p: &[u8]| p.chunks(row as usize).flat_map(|r| r[..4000].to_vec()).collect::<Vec<u8>>();
        let differ = rows(stepped).iter().zip(rows(whole)).filter(|(a, b)| **a != *b).count();
        assert_eq!(differ, 0, "bytes the step left unlike a whole repaint");
    }

    /// The layers a test platform made, in order.
    #[cfg(target_os = "macos")]
    type Layers = Rc<RefCell<Vec<Rc<Layer>>>>;

    /// A Slint platform whose windows are 256 px square layers drawn on this Mac's GPU, and the layers it
    /// made.
    #[cfg(target_os = "macos")]
    fn cover_platform() -> (Rc<Gpu>, Layers) {
        struct TestPlatform { gpu: Rc<Gpu>, layers: Layers }
        impl slint::platform::Platform for TestPlatform {
            fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
                let gpu = &self.gpu;
                let renderer = SkiaWGPU30Renderer::new(gpu.instance.clone(), gpu.adapter.clone(), gpu.device.clone(), gpu.queue.clone())?;
                renderer.set_resource_cache_limit(16 * 1024 * 1024);
                let layer = Rc::new_cyclic(|me: &Weak<Layer>| Layer {
                    window: slint::Window::new(me.clone() as Weak<dyn WindowAdapter>), gpu: LayerGpu { renderer, texture: RefCell::new(None) },
                    size: Cell::new(PhysicalSize::new(256, 256)), dirty: Cell::new(true), ime: Cell::new(None),
                    shared: Weak::new(),
                });
                self.layers.borrow_mut().push(layer.clone());
                Ok(layer)
            }
        }
        let gpu = Rc::new(Gpu::with(wgpu::PowerPreference::LowPower, false, None).unwrap());
        let layers = Rc::new(RefCell::new(Vec::new()));
        slint::platform::set_platform(Box::new(TestPlatform { gpu: gpu.clone(), layers: layers.clone() })).unwrap();
        (gpu, layers)
    }

    /// A 256 px square texture a cover layer is drawn into.
    #[cfg(target_os = "macos")]
    fn cover_target(gpu: &Gpu) -> wgpu::Texture {
        gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("cover layer"), size: wgpu::Extent3d { width: 256, height: 256, depth_or_array_layers: 1 },
            mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2, format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC, view_formats: &[],
        })
    }

    /// A cover whose texture the GPU could not make (its memory full) is left out of the layer, which is
    /// drawn, not a panic that loses the frame.
    #[test]
    #[cfg(target_os = "macos")]
    fn a_cover_the_gpu_could_not_make_is_left_out() {
        let (gpu, layers) = cover_platform();
        let past = gpu.device.limits().max_texture_dimension_2d + 1;
        let unmade = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("cover"), size: wgpu::Extent3d { width: past, height: 1, depth_or_array_layers: 1 },
            mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2, format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT, view_formats: &[],
        });
        let cover = slint::Image::try_from(unmade).unwrap();
        use slint::ComponentHandle;
        let ui = CoverWindow::new().unwrap();
        ui.on_cover(move |_, _| cover.clone());
        ui.show().unwrap();
        let target = cover_target(&gpu);
        prepare_layer(&gpu, &target, true);
        layers.borrow()[0].gpu.renderer.render_to_texture(&target).unwrap();
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn cover_pixels_survive_async_layers_and_mosaics() {
        let (gpu, layers) = cover_platform();
        use slint::ComponentHandle;
        let cover = gpu.picture(&[27, 91, 173, 255].repeat(256 * 256), 256, 256);
        let windows: Vec<_> = (0..3).map(|_| {
            let ui = CoverWindow::new().unwrap();
            let (gpu, cover) = (gpu.clone(), cover.clone());
            ui.on_cover(move |tile, _| if tile % 2 == 0 { cover.clone() } else { gpu.mosaic(&vec![cover.clone(); 4]).unwrap() });
            ui.show().unwrap();
            ui
        }).collect();
        let targets: Vec<_> = (0..3).map(|_| cover_target(&gpu)).collect();
        let frame_bytes = 256 * 1024;
        let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("async cover frames"), size: frame_bytes * 3 * 32,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false,
        });
        for frame in 0..32 {
            for (index, ui) in windows.iter().enumerate() {
                ui.set_revision(frame);
                let target = &targets[index];
                prepare_layer(&gpu, target, frame == 0);
                layers.borrow()[index].gpu.renderer.render_to_texture(target).unwrap();
                let mut encoder = gpu.device.create_command_encoder(&Default::default());
                encoder.copy_texture_to_buffer(target.as_image_copy(), wgpu::TexelCopyBufferInfo {
                    buffer: &buffer, layout: wgpu::TexelCopyBufferLayout {
                        offset: (frame as u64 * 3 + index as u64) * frame_bytes,
                        bytes_per_row: Some(1024), rows_per_image: Some(256),
                    },
                }, target.size());
                gpu.queue.submit([encoder.finish()]);
            }
        }
        let (tx, rx) = std::sync::mpsc::channel();
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |result| tx.send(result).unwrap());
        gpu.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        let pixels = buffer.slice(..).get_mapped_range().unwrap();
        let pixels = pixels.as_chunks::<4>().0;
        for frame in 0..32 {
            for layer in 0..3 {
                for tile in 0..16 {
                    for y in 8..40 {
                        for x in 8..56 {
                            let index = (frame * 3 + layer) * 256 * 256 + (tile / 4 * 64 + y) * 256 + tile % 4 * 64 + x;
                            assert_eq!(pixels[index], [173, 91, 27, 255], "frame {frame}, layer {layer}, cover {tile} at {x},{y}");
                        }
                    }
                }
            }
        }
    }

    /// A window moved to a screen of another scale keeps its physical size here, so its layers' logical size changes
    /// with the scale alone.
    #[test]
    #[cfg(target_os = "macos")]
    fn a_layer_takes_the_logical_size_of_a_new_scale() {
        slint::slint! {
            #[edition = "1.19"]
            export component RoomWindow inherits Window {
                out property <length> room: root.width;
            }
        }
        struct TestPlatform(Rc<Layer>);
        impl slint::platform::Platform for TestPlatform {
            fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
                Ok(self.0.clone())
            }
        }
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        let renderer = SkiaWGPU30Renderer::new(instance, adapter, device, queue).unwrap();
        let layer = Rc::new_cyclic(|me: &Weak<Layer>| Layer {
            window: slint::Window::new(me.clone() as Weak<dyn WindowAdapter>), gpu: LayerGpu { renderer, texture: RefCell::new(None) },
            size: Cell::new(PhysicalSize::new(1, 1)), dirty: Cell::new(true), ime: Cell::new(None),
            shared: Weak::new(),
        });
        slint::platform::set_platform(Box::new(TestPlatform(layer.clone()))).unwrap();
        use slint::ComponentHandle;
        let ui = RoomWindow::new().unwrap();
        ui.show().unwrap();
        fit_layer(&layer, LogicalSize::new(1000.0, 700.0), 1.0);
        assert_eq!(ui.get_room(), 1000.0);
        fit_layer(&layer, LogicalSize::new(500.0, 350.0), 2.0);
        assert_eq!(ui.get_room(), 500.0);
    }

    /// The lyrics' focus leaves a menu over them sharp, and the lines blurred around it take nothing of it.
    #[test]
    #[cfg(target_os = "macos")]
    fn the_focus_leaves_what_is_raised_over_the_page_sharp_and_out_of_the_blur() {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let (d, q) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        let (w, h) = (256u32, 128u32);
        let made = |label, usage| d.create_texture(&wgpu::TextureDescriptor {
            label: Some(label), size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2, format: FORMAT, usage, view_formats: &[],
        });
        // Lines of ink four pixels apart, and a red menu over them.
        let menu = Raised { rect: [64.0, 40.0, 96.0, 48.0], radius: 12.0 };
        let red = [0, 0, 255, 255];
        let mut pixels = Vec::new();
        for y in 0..h {
            for x in 0..w {
                // Within the menu's rounded corners, pixel centers.
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let (cx, cy) = (px.clamp(76.0, 148.0), py.clamp(52.0, 76.0));
                let inside = (64.0..160.0).contains(&px) && (40.0..88.0).contains(&py) && (px - cx).hypot(py - cy) <= 12.0;
                pixels.extend(if inside { red } else if y / 4 % 2 == 0 { [0, 0, 0, 255] } else { [255; 4] });
            }
        }
        let page = made("page", wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST);
        q.write_texture(page.as_image_copy(), &pixels, wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) }, page.size());
        let page = page.create_view(&Default::default());
        let target = made("target", wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC);
        let mut glass = Glass::new(&d, &q);
        // The band far above: every line is blurred all it can be.
        let focus = Focus { region: [0.0, 0.0, w as f32, h as f32], band_top: -1000.0, band_h: 1.0, pitch: 4.0, raised: vec![menu] };
        let mut enc = d.create_command_encoder(&Default::default());
        glass.blur_page(&mut enc, &page, PhysicalSize::new(w, h), &focus.raised, 1.0);
        let pyramid = glass.pyramid.as_ref().unwrap().all.clone();
        let size = [w as f32, h as f32];
        let draws = [glass.copy_draw(&page, &pyramid, size), glass.focus_draw(&focus, &page, &pyramid, size, 1.0)];
        pass(&mut enc, &target.create_view(&Default::default()), &draws, true);
        let buffer = d.create_buffer(&wgpu::BufferDescriptor {
            label: None, size: (w * h * 4) as u64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false,
        });
        enc.copy_texture_to_buffer(target.as_image_copy(), wgpu::TexelCopyBufferInfo {
            buffer: &buffer, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) },
        }, target.size());
        q.submit([enc.finish()]);
        buffer.slice(..).map_async(wgpu::MapMode::Read, |_| ());
        d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let drawn = buffer.slice(..).get_mapped_range().unwrap().to_vec();
        let at = |x: u32, y: u32| -> [u8; 4] { drawn[((y * w + x) * 4) as usize..][..4].try_into().unwrap() };
        for (x, y) in [(70, 46), (112, 64), (154, 82), (66, 64)] {
            assert_eq!(at(x, y), red, "the menu is sharp at ({x}, {y})");
        }
        // Beside the menu, above it, and in its rounded corner: the lines blurred grey, with no red in them.
        for (x, y) in [(60, 64), (112, 37), (165, 64), (112, 91), (65, 41)] {
            let [b, g, r, _] = at(x, y);
            assert!((70..190).contains(&g) && r.abs_diff(g) <= 3 && b.abs_diff(g) <= 3, "the lines are blurred and take no red at ({x}, {y}): {:?}", [r, g, b]);
        }
    }

    fn pill_scene(size: wgpu::Extent3d) -> (wgpu::Device, wgpu::Queue, wgpu::Texture, wgpu::Texture) {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let (d, q) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        let make = |usage| d.create_texture(&wgpu::TextureDescriptor {
            label: None, size, mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2, format: FORMAT, usage, view_formats: &[],
        });
        let page = make(wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST);
        let target = make(wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC);
        (d, q, page, target)
    }

    #[test]
    fn pill_does_not_flash_between_cover_rows() {
        let (w, h) = (1152u32, 384u32);
        let size = wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 };
        let (d, q, page, target) = pill_scene(size);
        let mut glass = Glass::new(&d, &q);
        let src = page.create_view(&Default::default());
        let dst = target.create_view(&Default::default());
        let win = LogicalSize::new(w as f32, h as f32);
        let rect = pill_rect(Role::Player, win, 0.0, 0.0).scaled(1.0);
        let u = uniforms(rect, [win.width, win.height, win.width, win.height], [PLAYER_RADIUS, 0.0, 0.0, 0.0], [0.0; 4], [0.0; 4], [0.0; 4]);
        // Scroll the 56 px label gap between two matching covers past the bottom edge.
        // At seven pixels per frame the gap passes a fixed point in eight frames.
        let frames = 48;
        let row = w * 4;
        let buffer = d.create_buffer(&wgpu::BufferDescriptor {
            label: None, size: (row * frames) as u64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false,
        });
        for (paper, idle, cover) in [(0xff0d0d0d, 0xff7c7c7c, 52), (0xfff0f0f0, 0xff6b6b6b, 184)] {
            let bg = paper as u8;
            let tint = Tint { page: [bg as f32 / 255.0; 3], light: pill_light(paper, idle), scale: 1.0 };
            let mut pixels = [cover, cover, cover, 255].repeat((w * (h + frames * 7)) as usize);
            let start = (h * row) as usize;
            pixels[start..start + (56 * row) as usize].copy_from_slice(&[bg, bg, bg, 255].repeat((w * 56) as usize));
            for frame in 0..frames {
                let offset = (frame * 7 * row) as usize;
                q.write_texture(page.as_image_copy(), &pixels[offset..], wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: None }, size);
                glass.blurred = None;
                glass.next_group.set(0);
                let mut enc = d.create_command_encoder(&Default::default());
                glass.blur_page(&mut enc, &src, PhysicalSize::new(w, h), &[], 1.0);
                glass.tint_page(&mut enc, &src, tint);
                let map = &glass.pyramid.as_ref().unwrap().tint[2];
                pass(&mut enc, &dst, &[(&glass.pill, glass.group(&u, &src, map))], true);
                let mut scan = target.as_image_copy();
                scan.origin.y = (rect[1] + rect[3] / 2.0) as u32;
                enc.copy_texture_to_buffer(scan, wgpu::TexelCopyBufferInfo {
                    buffer: &buffer, layout: wgpu::TexelCopyBufferLayout { offset: (frame * row) as u64, ..Default::default() },
                }, wgpu::Extent3d { height: 1, ..size });
                q.submit([enc.finish()]);
            }
            buffer.slice(..).map_async(wgpu::MapMode::Read, |_| ());
            d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            let levels: Vec<_> = buffer.slice(..).get_mapped_range().unwrap().chunks_exact(row as usize).map(|line| {
                let middle = row as usize / 2;
                let sum: u32 = line[middle - 64..middle + 64].as_chunks::<4>().0.iter().map(|p| u32::from(p[0])).sum();
                sum as f32 / 32.0 * (1.0 - PILL_TINT) + bg as f32 * PILL_TINT
            }).collect();
            buffer.unmap();
            let step = levels.windows(2).map(|v| (v[1] - v[0]).abs()).fold(0.0, f32::max);
            // Count only a brightness excursion that reverses within four frames on each side.
            let pulse = levels.windows(9).map(|v| {
                let (lo, hi) = (v[0].min(v[8]), v[0].max(v[8]));
                (v[4] - v[4].clamp(lo, hi)).abs()
            }).fold(0.0, f32::max);
            let swing = levels.iter().map(|v| (v - levels[0]).abs()).fold(0.0, f32::max);
            eprintln!("paper={bg} step={step:.2} pulse={pulse:.2} swing={swing:.2}");
            assert!(swing > 2.0, "the glass must still respond to the gap");
            // Average over 32 pixels to keep dithering below one 8-bit brightness level.
            assert!(step <= 1.1 && pulse <= 1.0, "paper={bg} step={step:.2} pulse={pulse:.2}");
        }
    }

    #[test]
    fn pill_tint_only_corrects_the_cover_that_loses_contrast() {
        let (w, h) = (768u32, 192u32);
        let (d, q, page, target) = pill_scene(wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 });
        // A dark and a light cover side by side. Draw the same blur behind
        // night and day controls, before Slint lays the 40% tint over it.
        let pixels = (0..w * h).flat_map(|i| if i % w < w / 2 { [16, 16, 16, 255] } else { [240, 240, 240, 255] }).collect::<Vec<_>>();
        q.write_texture(page.as_image_copy(), &pixels, wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) }, page.size());
        let page = page.create_view(&Default::default());
        let mut glass = Glass::new(&d, &q);
        let size = [w as f32, h as f32];
        let mut enc = d.create_command_encoder(&Default::default());
        glass.blur_page(&mut enc, &page, PhysicalSize::new(w, h), &[], 1.0);
        let bars = [(64.0, 0xff0d0d0d, 0xff7c7c7c), (96.0, 0xfff0f0f0, 0xff6b6b6b)];
        let view = target.create_view(&Default::default());
        for (y, paper, idle) in bars {
            let channel = (paper & 255) as f32 / 255.0;
            glass.tint_page(&mut enc, &page, Tint { page: [channel; 3], light: pill_light(paper, idle), scale: 1.0 });
            let u = uniforms([0.0, y, size[0], 32.0], [size[0], size[1], size[0], size[1]], [0.0; 4], [0.0; 4], [0.0; 4], [0.0; 4]);
            let tint = &glass.pyramid.as_ref().unwrap().tint[2];
            pass(&mut enc, &view, &[(&glass.pill, glass.group(&u, &page, tint))], y == bars[0].0);
        }
        let buffer = d.create_buffer(&wgpu::BufferDescriptor {
            label: None, size: (w * h * 4) as u64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false,
        });
        enc.copy_texture_to_buffer(target.as_image_copy(), wgpu::TexelCopyBufferInfo {
            buffer: &buffer, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) },
        }, target.size());
        q.submit([enc.finish()]);
        buffer.slice(..).map_async(wgpu::MapMode::Read, |_| ());
        d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let drawn = buffer.slice(..).get_mapped_range().unwrap().to_vec();
        let at = |x: usize, y: usize| drawn[(y * w as usize + x) * 4];
        assert!(at(64, 80).abs_diff(16) <= 1 && at(704, 112).abs_diff(240) <= 1, "readable areas retain the original blur");
        // The tint spreads beyond the initial artwork blur on both sides of the boundary.
        assert!(at(336, 80) > 17 && at(432, 112) < 239, "the corrected colors should blend across covers");
        // Slint adds the page tint over the shader output. Check both the contrast
        // after that blend and that some of the opposite cover still shows through.
        for ((_, paper, idle), glass) in bars.into_iter().zip([at(704, 80), at(64, 112)]) {
            let page = paper as u8;
            let channel = (glass as f32 * (1.0 - PILL_TINT) + page as f32 * PILL_TINT).round() as u8;
            assert!(channel.abs_diff(page) >= 16, "the cover disappeared into the page");
            let light = |c| nori_look::color::luminance(c) + 0.05;
            let bg = light(u32::from_be_bytes([255, channel, channel, channel]));
            let ink = light(idle);
            assert!(ink.max(bg) / ink.min(bg) >= 3.4, "thin controls need headroom over the cover");
        }
    }

    #[test]
    fn a_pill_drawn_without_blur_is_paper_inside_its_corners_only() {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let (d, q) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        let (w, h) = (64u32, 32u32);
        let made = |label, usage| d.create_texture(&wgpu::TextureDescriptor {
            label: Some(label), size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2, format: FORMAT, usage, view_formats: &[],
        });
        // A black page under a white pill with 8 px corners.
        let page = made("page", wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST);
        q.write_texture(page.as_image_copy(), &[0, 0, 0, 255].repeat((w * h) as usize), wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) }, page.size());
        let page = page.create_view(&Default::default());
        let target = made("target", wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC);
        let glass = Glass::new(&d, &q);
        let size = [w as f32, h as f32];
        let u = pill_uniforms([8.0, 8.0, 48.0, 16.0], 8.0, [1.0; 3], size, [0.0; 4], &[], 1.0);
        let draws = [glass.copy_draw(&page, &page, size), (&glass.plate, glass.group(&u, &page, &page))];
        let mut enc = d.create_command_encoder(&Default::default());
        pass(&mut enc, &target.create_view(&Default::default()), &draws, true);
        let buffer = d.create_buffer(&wgpu::BufferDescriptor {
            label: None, size: (w * h * 4) as u64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false,
        });
        enc.copy_texture_to_buffer(target.as_image_copy(), wgpu::TexelCopyBufferInfo {
            buffer: &buffer, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) },
        }, target.size());
        q.submit([enc.finish()]);
        buffer.slice(..).map_async(wgpu::MapMode::Read, |_| ());
        d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let drawn = buffer.slice(..).get_mapped_range().unwrap().to_vec();
        let at = |x: u32, y: u32| -> [u8; 4] { drawn[((y * w + x) * 4) as usize..][..4].try_into().unwrap() };
        for (x, y) in [(32, 16), (12, 16), (52, 16), (32, 9)] {
            assert_eq!(at(x, y), [255; 4], "paper inside at ({x}, {y})");
        }
        for (x, y) in [(4, 16), (32, 4), (8, 8), (55, 23), (60, 28)] {
            assert_eq!(at(x, y), [0, 0, 0, 255], "the page outside and in the corners at ({x}, {y})");
        }
    }

    /// The fade under the player pill leaves a card raised over the page in the window's corner as it is, and
    /// fades the page beside it.
    #[test]
    fn the_fade_leaves_what_is_raised_over_the_page_clear() {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let (d, q) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        let (w, h) = (128u32, 64u32);
        let made = |label, usage| d.create_texture(&wgpu::TextureDescriptor {
            label: Some(label), size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2, format: FORMAT, usage, view_formats: &[],
        });
        // A black page fading into white paper over its whole height, the window's edge at the bottom; a card in
        // the corner.
        let page = made("page", wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST);
        q.write_texture(page.as_image_copy(), &[0, 0, 0, 255].repeat((w * h) as usize), wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) }, page.size());
        let page = page.create_view(&Default::default());
        let target = made("target", wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC);
        let glass = Glass::new(&d, &q);
        let size = [w as f32, h as f32];
        let fade = Fade { strip: Rect { x: 0.0, y: 0.0, w: w as f32, h: h as f32 }, at: 0.2, top: false };
        let card = Raised { rect: [4.0, 24.0, 48.0, 36.0], radius: 8.0 };
        // A bar crosses the card. Neither background path nor the opaque
        // controls may paint over it, even with a nonzero origin at 2x.
        let white = made("controls", wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST);
        q.write_texture(white.as_image_copy(), &vec![255; (w * h * 4) as usize], wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) }, white.size());
        let white = white.create_view(&Default::default());
        let logical = Raised { rect: card.rect.map(|v| v / 2.0), radius: card.radius / 2.0 };
        let u = pill_uniforms([16., 32., 96., 16.], 8., [1.; 3], size, [0.; 4], &[logical], 2.);
        let draws = [
            glass.copy_draw(&page, &page, size),
            glass.fade_draw(&fade, [1.0; 3], &[card], &page, size, 1.0, [0.0; 4]),
            (&glass.plate, glass.group(&u, &page, &page)),
            (&glass.pill, glass.group(&u, &page, &white)),
            (&glass.over, glass.group(&u, &white, &white)),
        ];
        let mut enc = d.create_command_encoder(&Default::default());
        pass(&mut enc, &target.create_view(&Default::default()), &draws, true);
        let buffer = d.create_buffer(&wgpu::BufferDescriptor {
            label: None, size: (w * h * 4) as u64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false,
        });
        enc.copy_texture_to_buffer(target.as_image_copy(), wgpu::TexelCopyBufferInfo {
            buffer: &buffer, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) },
        }, target.size());
        q.submit([enc.finish()]);
        buffer.slice(..).map_async(wgpu::MapMode::Read, |_| ());
        d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let drawn = buffer.slice(..).get_mapped_range().unwrap().to_vec();
        let at = |x: u32, y: u32| -> [u8; 4] { drawn[((y * w + x) * 4) as usize..][..4].try_into().unwrap() };
        assert_eq!(at(60, 42), [255; 4], "the bar is visible beside the card");
        assert!(logical.contains(LogicalPosition::new(14., 21.)));
        assert!(!logical.contains(LogicalPosition::new(2.5, 29.5)), "rounded corners pass through");
        for (x, y) in [(28, 42), (8, 56), (48, 28)] {
            assert_eq!(at(x, y), [0, 0, 0, 255], "the card as it is at ({x}, {y})");
        }
        // Beside the card, and in its rounded corner, near the window's edge: mostly paper.
        for (x, y) in [(90, 56), (60, 56), (5, 59)] {
            assert!(at(x, y)[1] > 180, "faded at ({x}, {y}): {:?}", at(x, y));
        }
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn layer_pixels_survive_first_sampling_and_redraw() {
        slint::slint! {
            #[edition = "1.19"]
            export component TestWindow inherits Window {
                in-out property <color> colour;
                in-out property <image> picture;
                background: colour;
                Image { x: 0px; y: 0px; width: 32px; height: 32px; source: root.picture; }
            }
        }
        struct TestPlatform(Rc<Layer>);
        impl slint::platform::Platform for TestPlatform {
            fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
                Ok(self.0.clone())
            }
        }
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        let gpu = Gpu { instance, adapter, device, queue, step: None, glass: Cell::new(None), skia: RefCell::new(None) };
        let renderer = SkiaWGPU30Renderer::new(gpu.instance.clone(), gpu.adapter.clone(), gpu.device.clone(), gpu.queue.clone()).unwrap();
        let layer = Rc::new_cyclic(|me: &Weak<Layer>| Layer {
            window: slint::Window::new(me.clone() as Weak<dyn WindowAdapter>), gpu: LayerGpu { renderer, texture: RefCell::new(None) },
            size: Cell::new(PhysicalSize::new(64, 64)), dirty: Cell::new(true), ime: Cell::new(None),
            shared: Weak::new(),
        });
        slint::platform::set_platform(Box::new(TestPlatform(layer.clone()))).unwrap();
        use slint::ComponentHandle;
        let ui = TestWindow::new().unwrap();
        ui.show().unwrap();
        let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("test layer"), size: wgpu::Extent3d { width: 64, height: 64, depth_or_array_layers: 1 },
            mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2, format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC, view_formats: &[],
        });
        let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("layer pixels"), size: 64 * 256, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false,
        });
        let cover = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("test cover"), size: wgpu::Extent3d { width: 32, height: 32, depth_or_array_layers: 1 },
            mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2, format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        gpu.queue.write_texture(cover.as_image_copy(), &[27, 91, 173, 255].repeat(32 * 32),
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(128), rows_per_image: Some(32) }, cover.size());
        ui.set_picture(slint::Image::try_from(cover).unwrap());
        for frame in 0..64 {
            let fresh = frame == 0;
            let (colour, expected) = if frame % 2 == 0 {
                (slint::Color::from_rgb_u8(18, 52, 86), [86, 52, 18, 255])
            } else {
                (slint::Color::from_rgb_u8(171, 205, 239), [239, 205, 171, 255])
            };
            ui.set_colour(colour);
            prepare_layer(&gpu, &target, fresh);
            layer.gpu.renderer.render_to_texture(&target).unwrap();
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            encoder.copy_texture_to_buffer(target.as_image_copy(), wgpu::TexelCopyBufferInfo {
                buffer: &buffer, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(256), rows_per_image: Some(64) },
            }, target.size());
            gpu.queue.submit([encoder.finish()]);
            let (tx, rx) = std::sync::mpsc::channel();
            buffer.slice(..).map_async(wgpu::MapMode::Read, move |result| tx.send(result).unwrap());
            gpu.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            rx.recv().unwrap().unwrap();
            {
                let pixels = buffer.slice(..).get_mapped_range().unwrap();
                for (index, pixel) in pixels.as_chunks::<4>().0.iter().enumerate() {
                    let expected = if index % 64 < 32 && index / 64 < 32 { [173, 91, 27, 255] } else { expected };
                    assert_eq!(*pixel, expected, "cover and layer pixels on frame {frame}");
                }
            }
            buffer.unmap();
        }
    }
}
