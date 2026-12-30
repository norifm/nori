//! Windows: wgpu (Direct3D 12) on a GPU, else OpenGL where its driver runs on one. wgpu refuses GPUs below
//! resource binding tier 2 (Intel's 4th and 5th generation) and is left with the CPU (WARP), too slow to use.

use super::*;
use nori_core::recovery::{self, Step};

pub(super) enum Gpu {
    Wgpu(Rc<wgpu_draw::Gpu>),
    Gl(Rc<gl::Gpu>),
}

pub(super) enum LayerGpu {
    Wgpu(wgpu_draw::LayerGpu),
    Gl(gl::LayerGpu),
}

pub(super) enum Draw {
    Wgpu(wgpu_draw::Draw),
    Gl(gl::Draw),
}

impl Gpu {
    /// wgpu on a GPU (the lowest-power one, else the other); OpenGL when that leaves wgpu with only the CPU
    /// and OpenGL has one; else wgpu as it is. A GPU or backend the last run crashed in (or that crashed
    /// twice in this version) is passed over, down to the CPU (WARP).
    pub(super) fn new() -> Result<Gpu, String> {
        let wgpu = wgpu_draw::Gpu::on_a_gpu();
        if wgpu.as_ref().is_some_and(|g| !g.software()) {
            return Ok(Gpu::Wgpu(Rc::new(wgpu.expect("on a GPU"))));
        }
        if !recovery::skips(Step::OpenGl) {
            let _running = recovery::step(Step::OpenGl);
            match opengl_on_a_gpu() {
                Ok(()) => return gl::Gpu::new().map(|g| Gpu::Gl(Rc::new(g))),
                Err(e) => {
                    nori_core::alog::info(&format!("no OpenGL on a GPU either: {e}"));
                    nori_core::alog::crash(nori_core::alog::CrashEvent::GpuFailed { what: "no OpenGL on a GPU either", error: &e });
                }
            }
        }
        match wgpu {
            Some(g) => Ok(Gpu::Wgpu(Rc::new(g))),
            None => wgpu_draw::Gpu::on_cpu().map(|g| Gpu::Wgpu(Rc::new(g))),
        }
    }

    /// [`wgpu_draw::Gpu::prepare`]; OpenGL makes its programs with its context, in the window.
    pub(super) fn prepare(&self) {
        if let Gpu::Wgpu(g) = self {
            g.prepare();
        }
    }

    /// The step drawing on this GPU is, while its window is made and first drawn.
    pub(super) fn step(&self) -> Option<Step> {
        match self {
            Gpu::Wgpu(g) => g.step(),
            Gpu::Gl(_) => Some(Step::OpenGl),
        }
    }

    pub(super) fn layer(&self) -> Result<LayerGpu, PlatformError> {
        match self {
            Gpu::Wgpu(g) => g.layer().map(LayerGpu::Wgpu),
            Gpu::Gl(g) => g.layer().map(LayerGpu::Gl),
        }
    }

    pub(super) fn picture(&self, pixels: &[u8], width: u32, height: u32) -> slint::Image {
        match self {
            Gpu::Wgpu(g) => g.picture(pixels, width, height),
            Gpu::Gl(g) => g.picture(pixels, width, height),
        }
    }

    pub(super) fn mosaic(&self, images: &[slint::Image]) -> Option<slint::Image> {
        match self {
            Gpu::Wgpu(g) => g.mosaic(images),
            Gpu::Gl(g) => g.mosaic(images),
        }
    }

    /// Only OpenGL makes mosaics later; wgpu's are ready when asked for.
    pub(super) fn on_mosaics_ready(&self, callback: impl Fn() + 'static) {
        if let Gpu::Gl(g) = self {
            g.on_mosaics_ready(callback);
        }
    }
}

impl LayerGpu {
    pub(super) fn take_picture(&self) -> Option<swipe::Picture> {
        match self {
            LayerGpu::Wgpu(l) => l.take_picture(),
            LayerGpu::Gl(l) => l.take_picture(),
        }
    }

    pub(super) fn renderer(&self) -> &dyn slint::platform::Renderer {
        match self {
            LayerGpu::Wgpu(l) => l.renderer(),
            LayerGpu::Gl(l) => l.renderer(),
        }
    }
}

impl Draw {
    pub(super) fn new(gpu: &Gpu, window: Arc<WinitWindow>, proxy: &EventLoopProxy<Wake>) -> Result<Draw, String> {
        match gpu {
            Gpu::Wgpu(g) => wgpu_draw::Draw::new(g, window, proxy).map(Draw::Wgpu),
            Gpu::Gl(g) => gl::Draw::new(g, window, proxy).map(Draw::Gl),
        }
    }

    pub(super) fn size(&self) -> PhysicalSize {
        match self {
            Draw::Wgpu(d) => d.size(),
            Draw::Gl(d) => d.size(),
        }
    }

    pub(super) fn resize(&mut self, width: u32, height: u32) {
        match self {
            Draw::Wgpu(d) => d.resize(width, height),
            Draw::Gl(d) => d.resize(width, height),
        }
    }

    pub(super) fn release(&mut self, shared: &Shared) {
        match self {
            Draw::Wgpu(d) => d.release(shared),
            Draw::Gl(d) => d.release(shared),
        }
    }

    /// Whether the frame is done with (drawn, or the window hidden); false when it is drawn again soon.
    pub(super) fn frame(&mut self, shared: &Shared, win: LogicalSize) -> Result<bool, String> {
        match self {
            Draw::Wgpu(d) => d.frame(shared, win),
            Draw::Gl(d) => d.frame(shared, win),
        }
    }
}

/// Whether OpenGL 4.3 runs on a GPU here: a hardware pixel format of a hidden window that makes such a context.
fn opengl_on_a_gpu() -> Result<(), String> {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_OVERLAPPEDWINDOW};
    let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
    // SAFETY: a module's own handle, and a window of a system class that is destroyed below.
    let (instance, window) = unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        (instance, CreateWindowExW(0, class.as_ptr(), std::ptr::null(), WS_OVERLAPPEDWINDOW, 0, 0, 1, 1, 0, 0, instance, std::ptr::null()))
    };
    if window == 0 {
        return Err(format!("no window to try it in: {}", std::io::Error::last_os_error()));
    }
    let made = opengl_context(window, instance);
    // SAFETY: the window made above, no longer used.
    unsafe { DestroyWindow(window) };
    made
}

fn opengl_context(window: isize, instance: isize) -> Result<(), String> {
    use glutin::config::{ConfigTemplateBuilder, GlConfig};
    use glutin::context::{ContextApi, ContextAttributesBuilder, Version};
    use glutin::display::{Display, DisplayApiPreference, GlDisplay};
    use std::num::NonZeroIsize;
    use winit::raw_window_handle::{RawDisplayHandle, RawWindowHandle, Win32WindowHandle, WindowsDisplayHandle};
    let mut handle = Win32WindowHandle::new(NonZeroIsize::new(window).ok_or("no window")?);
    handle.hinstance = NonZeroIsize::new(instance);
    let window = RawWindowHandle::Win32(handle);
    // SAFETY: the window is alive until the caller destroys it, after this returns.
    let display = unsafe { Display::new(RawDisplayHandle::Windows(WindowsDisplayHandle::new()), DisplayApiPreference::Wgl(Some(window))) }
        .map_err(|e| e.to_string())?;
    let template = ConfigTemplateBuilder::new().prefer_hardware_accelerated(Some(true)).compatible_with_native_window(window).build();
    let config = unsafe { display.find_configs(template) }
        .map_err(|e| e.to_string())?
        .find(|c| c.hardware_accelerated())
        .ok_or("no pixel format on a GPU")?;
    let attributes = ContextAttributesBuilder::new().with_context_api(ContextApi::OpenGl(Some(Version::new(4, 3)))).build(Some(window));
    unsafe { display.create_context(&config, &attributes) }.map(drop).map_err(|e| e.to_string())
}
