//! OpenGL presentation and glass, one context shared with all Slint layers: on Linux, and on Windows where
//! Direct3D 12 has no GPU nori can use (`either`).

use super::*;
use super::damage::{self, Changed};
use glow::HasContext;
use i_slint_core::partial_renderer::DirtyRegion;
use i_slint_renderer_skia::{
    opengl_surface::OpenGLSurface, SkiaRenderer, SkiaSharedContext, Surface,
};

#[cfg(target_os = "linux")]
pub(super) fn window_attributes(
    display: &impl winit::raw_window_handle::HasDisplayHandle,
    attributes: WindowAttributes,
) -> Result<WindowAttributes, String> {
    use glutin::{config::GlConfig, display::GlDisplay, platform::x11::X11GlConfigExt};
    use winit::{platform::x11::WindowAttributesExtX11, raw_window_handle::RawDisplayHandle};
    let handle = display.display_handle().map_err(|e| e.to_string())?;
    let attributes = attributes.with_transparent(false);
    if !matches!(
        handle.as_raw(),
        RawDisplayHandle::Xlib(_) | RawDisplayHandle::Xcb(_)
    ) {
        return Ok(attributes);
    }
    // The X11 visual must come from EGL, rather than the first ARGB visual offered by X11.
    let display = unsafe {
        glutin::display::Display::new(handle.as_raw(), glutin::display::DisplayApiPreference::Egl)
    }
    .map_err(|e| e.to_string())?;
    let template = glutin::config::ConfigTemplateBuilder::new()
        .with_alpha_size(0)
        .with_transparency(false)
        .build();
    let config = unsafe { display.find_configs(template) }
        .map_err(|e| e.to_string())?
        .filter(|config| !config.supports_transparency().unwrap_or(false))
        .min_by_key(|config| config.num_samples())
        .ok_or("no EGL window visual")?;
    let visual = config.x11_visual().ok_or("no X11 visual for EGL")?;
    Ok(attributes.with_x11_visual(visual.visual_id() as u32))
}

/// A layer's renderer and the texture it keeps its pixels in between frames.
pub(super) struct LayerGpu {
    renderer: SkiaRenderer,
    texture: RefCell<Option<Texture>>,
}

impl LayerGpu {
    pub(super) fn take_picture(&self) -> Option<swipe::Picture> {
        self.texture.take().map(swipe::Picture::Gl)
    }

    pub(super) fn renderer(&self) -> &dyn slint::platform::Renderer {
        &self.renderer
    }
}

/// This backend's part of `layer`: every layer draws through the backend chosen at start.
fn own(layer: &Layer) -> &LayerGpu {
    #[cfg(target_os = "windows")]
    let super::either::LayerGpu::Gl(own) = &layer.gpu else { unreachable!("a layer of the other backend") };
    #[cfg(not(target_os = "windows"))]
    let own = &layer.gpu;
    own
}

pub(super) struct Gpu {
    shared: SkiaSharedContext,
    native: RefCell<Option<Rc<Native>>>,
    mosaics: RefCell<std::collections::HashMap<[u32; 4], Mosaic>>,
    ready: RefCell<Option<Box<dyn Fn()>>>,
}

enum Mosaic {
    Pending(Vec<skia_safe::Image>),
    Ready(slint::Image),
}

struct Native {
    surface: OpenGLSurface,
    gl: glow::Context,
    // The drawable lives until the last layer texture releases its context.
    window: RefCell<Arc<WinitWindow>>,
}

impl Gpu {
    /// Its context comes with the window ([`Draw::new`]).
    pub(super) fn new() -> Result<Self, String> {
        Ok(Self {
            shared: SkiaSharedContext::default(),
            native: RefCell::new(None),
            mosaics: RefCell::new(Default::default()),
            ready: RefCell::new(None),
        })
    }

    pub(super) fn layer(&self) -> Result<LayerGpu, PlatformError> {
        Ok(LayerGpu { renderer: SkiaRenderer::retained_opengl(&self.shared), texture: RefCell::new(None) })
    }

    /// The step drawing with OpenGL is ([`nori_core::recovery`]).
    #[cfg(target_os = "linux")]
    pub(super) fn step(&self) -> Option<nori_core::recovery::Step> {
        Some(nori_core::recovery::Step::OpenGl)
    }

    pub(super) fn picture(&self, pixels: &[u8], width: u32, height: u32) -> slint::Image {
        let info = skia_safe::ImageInfo::new(
            (width as i32, height as i32),
            skia_safe::ColorType::RGBA8888,
            skia_safe::AlphaType::Unpremul,
            skia_safe::ColorSpace::new_srgb(),
        );
        let raster = skia_safe::images::raster_from_data(
            &info,
            skia_safe::Data::new_copy(pixels),
            width as usize * 4,
        )
        .expect("decoded cover pixels");
        let mut image = None;
        if let Some(native) = self.native.borrow().as_ref() {
            let _ = native.surface.with_context(&mut |context| {
                context.reset(None);
                image = raster.new_texture_image(context, skia_safe::gpu::Mipmapped::No);
            });
        }
        i_slint_renderer_skia::image_from_skia(image.unwrap_or(raster))
    }

    pub(super) fn on_mosaics_ready(&self, callback: impl Fn() + 'static) {
        *self.ready.borrow_mut() = Some(Box::new(callback));
    }

    pub(super) fn mosaic(&self, images: &[slint::Image]) -> Option<slint::Image> {
        if images.len() != 4 {
            return None;
        }
        let binding = self.native.borrow();
        let Some(native) = binding.as_ref() else {
            return crate::app::mosaic(images);
        };
        let images: Vec<_> = images
            .iter()
            .map(i_slint_renderer_skia::image_to_skia)
            .collect::<Option<_>>()?;
        let keys = std::array::from_fn(|i| images[i].unique_id());
        let mut mosaics = self.mosaics.borrow_mut();
        match mosaics.entry(keys) {
            std::collections::hash_map::Entry::Occupied(entry) => match entry.get() {
                Mosaic::Ready(_) => match entry.remove() {
                    Mosaic::Ready(image) => Some(image),
                    _ => unreachable!(),
                },
                Mosaic::Pending(_) => None,
            },
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(Mosaic::Pending(images));
                native.window.borrow().request_redraw();
                None
            }
        }
    }

    fn prepare_mosaics(&self) -> Result<(), String> {
        let binding = self.native.borrow();
        let Some(native) = binding.as_ref() else {
            return Ok(());
        };
        let mut mosaics = self.mosaics.borrow_mut();
        if mosaics.is_empty() {
            return Ok(());
        }
        let mut ready = false;
        let mut failed = false;
        native
            .surface
            .with_context(&mut |context| {
                context.reset(None);
                for mosaic in mosaics.values_mut() {
                    let Mosaic::Pending(images) = mosaic else {
                        continue;
                    };
                    let side = images[0].width();
                    let info = skia_safe::ImageInfo::new(
                        (side * 2, side * 2),
                        skia_safe::ColorType::RGBA8888,
                        skia_safe::AlphaType::Premul,
                        skia_safe::ColorSpace::new_srgb(),
                    );
                    let Some(mut surface) = skia_safe::gpu::surfaces::render_target(
                        context,
                        skia_safe::gpu::Budgeted::Yes,
                        &info,
                        None,
                        None,
                        None,
                        None,
                        None,
                    ) else {
                        failed = true;
                        continue;
                    };
                    surface.canvas().clear(skia_safe::Color::TRANSPARENT);
                    for (i, image) in images.iter().enumerate() {
                        let crop = image.width().min(image.height()) as f32;
                        let source = skia_safe::Rect::from_xywh(
                            (image.width() as f32 - crop) / 2.0,
                            (image.height() as f32 - crop) / 2.0,
                            crop,
                            crop,
                        );
                        let target = skia_safe::Rect::from_xywh(
                            (i % 2) as f32 * side as f32,
                            (i / 2) as f32 * side as f32,
                            side as f32,
                            side as f32,
                        );
                        surface.canvas().draw_image_rect(
                            image,
                            Some((&source, skia_safe::canvas::SrcRectConstraint::Strict)),
                            target,
                            &skia_safe::Paint::default(),
                        );
                    }
                    if context.flush_and_submit_surface(&mut surface, None).is_err() {
                        failed = true;
                        continue;
                    }
                    *mosaic = Mosaic::Ready(i_slint_renderer_skia::image_from_skia(
                        surface.image_snapshot(),
                    ));
                    ready = true;
                }
            })
            .map_err(|e| e.to_string())?;
        drop(mosaics);
        if failed {
            return Err("the GPU mosaic cannot be allocated".into());
        }
        if ready {
            if let Some(callback) = self.ready.borrow().as_ref() {
                callback();
            }
        }
        Ok(())
    }
}

pub(super) struct Texture {
    surface: Option<skia_safe::Surface>,
    framebuffer: glow::NativeFramebuffer,
    texture: glow::NativeTexture,
    stencil: glow::NativeRenderbuffer,
    size: PhysicalSize,
    native: Rc<Native>,
}

impl Texture {
    fn new(
        native: Rc<Native>,
        context: &mut skia_safe::gpu::DirectContext,
        size: PhysicalSize,
    ) -> Result<Self, String> {
        let gl = &native.gl;
        // The context is current throughout the native surface's rendering callback.
        let (texture, framebuffer, stencil) = unsafe {
            let texture = gl.create_texture()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            gl.tex_storage_2d(
                glow::TEXTURE_2D,
                1,
                glow::RGBA8,
                size.width as i32,
                size.height as i32,
            );
            sampling(gl);
            let framebuffer = gl.create_framebuffer()?;
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(framebuffer));
            gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(texture),
                0,
            );
            let stencil = gl.create_renderbuffer()?;
            gl.bind_renderbuffer(glow::RENDERBUFFER, Some(stencil));
            gl.renderbuffer_storage(
                glow::RENDERBUFFER,
                glow::STENCIL_INDEX8,
                size.width as i32,
                size.height as i32,
            );
            gl.framebuffer_renderbuffer(
                glow::FRAMEBUFFER,
                glow::STENCIL_ATTACHMENT,
                glow::RENDERBUFFER,
                Some(stencil),
            );
            gl.disable(glow::SCISSOR_TEST);
            gl.color_mask(true, true, true, true);
            gl.stencil_mask(0xff);
            gl.clear_color(0.0, 0.0, 0.0, 0.0);
            gl.clear_stencil(0);
            gl.clear(glow::COLOR_BUFFER_BIT | glow::STENCIL_BUFFER_BIT);
            (texture, framebuffer, stencil)
        };
        context.reset(None);
        let target = skia_safe::gpu::backend_render_targets::make_gl(
            (size.width as i32, size.height as i32),
            Some(0),
            8,
            skia_safe::gpu::gl::FramebufferInfo {
                fboid: framebuffer.0.get(),
                format: glow::RGBA8,
                ..Default::default()
            },
        );
        let surface = skia_safe::gpu::surfaces::wrap_backend_render_target(
            context,
            &target,
            skia_safe::gpu::SurfaceOrigin::TopLeft,
            skia_safe::ColorType::RGBA8888,
            skia_safe::ColorSpace::new_srgb(),
            None,
        )
        .ok_or("the OpenGL layer cannot be wrapped by Skia")?;
        Ok(Self {
            surface: Some(surface),
            framebuffer,
            texture,
            stencil,
            size,
            native,
        })
    }
}

impl Drop for Texture {
    fn drop(&mut self) {
        let _ = self.native.surface.with_active_surface(&mut || {
            self.surface.take();
            // These attachments belong to this layer and its retained current context.
            unsafe {
                self.native.gl.delete_framebuffer(self.framebuffer);
                self.native.gl.delete_renderbuffer(self.stencil);
                self.native.gl.delete_texture(self.texture);
            }
        });
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Program(glow::NativeProgram);

/// One of the draws that put the layers together in the window.
#[derive(PartialEq)]
struct Pass {
    program: Program,
    uniforms: Uniforms,
    textures: [glow::NativeTexture; 2],
    blend: bool,
}

pub(super) struct Draw {
    gpu: Rc<Gpu>,
    native: Rc<Native>,
    size: PhysicalSize,
    copy: Program,
    opaque: Program,
    down: Program,
    tint: Program,
    pill: Program,
    plate: Program,
    fade: Program,
    focus: Program,
    /// Drawn on the CPU (a software OpenGL): the pills are paper, as no blur is affordable there.
    software: bool,
    buffer: glow::NativeBuffer,
    vertices: glow::NativeVertexArray,
    pyramid: Option<Pyramid>,
    /// The pyramid holds the page as last rendered, with these shapes left out.
    blurred: Option<Vec<Raised>>,
    /// What the last frame was put together from, and what the frames before it changed.
    passes: Vec<Pass>,
    changed: Changed,
}

struct Pyramid {
    texture: glow::NativeTexture,
    levels: u32,
    sizes: [PhysicalSize; 3],
    tint: Vec<glow::NativeTexture>,
    corrected: Cell<Option<Tint>>,
    framebuffer: glow::NativeFramebuffer,
    size: PhysicalSize,
    native: Rc<Native>,
}

impl Drop for Pyramid {
    fn drop(&mut self) {
        let _ = self.native.surface.with_active_surface(&mut || unsafe {
            let gl = &self.native.gl;
            gl.delete_framebuffer(self.framebuffer);
            for texture in &self.tint {
                gl.delete_texture(*texture);
            }
            gl.delete_texture(self.texture);
        });
    }
}

impl Pyramid {
    fn new(native: Rc<Native>, size: PhysicalSize, sizes: [PhysicalSize; 3]) -> Result<Self, String> {
        let count = PYRAMID_LEVELS.min(32 - size.width.max(size.height).leading_zeros());
        let gl = &native.gl;
        let (texture, framebuffer, tint) = unsafe {
            let texture = gl.create_texture()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            gl.tex_storage_2d(
                glow::TEXTURE_2D,
                count as i32,
                glow::RGBA16F,
                size.width as i32,
                size.height as i32,
            );
            sampling(gl);
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MIN_FILTER,
                glow::LINEAR_MIPMAP_NEAREST as i32,
            );
            let make = |w: u32, h: u32| -> Result<_, String> {
                let texture = gl.create_texture()?;
                gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                gl.tex_storage_2d(
                    glow::TEXTURE_2D,
                    1,
                    glow::RGBA16F,
                    w.max(1) as i32,
                    h.max(1) as i32,
                );
                sampling(gl);
                Ok(texture)
            };
            let tint = sizes.map(|s| make(s.width, s.height)).into_iter().collect::<Result<Vec<_>, _>>()?;
            (texture, gl.create_framebuffer()?, tint)
        };
        Ok(Self {
            texture,
            framebuffer,
            levels: count,
            sizes,
            tint,
            corrected: Cell::new(None),
            size,
            native,
        })
    }
}

impl Drop for Draw {
    fn drop(&mut self) {
        let _ = self.native.surface.with_active_surface(&mut || unsafe {
            let gl = &self.native.gl;
            for program in [
                &self.copy,
                &self.opaque,
                &self.down,
                &self.tint,
                &self.pill,
                &self.plate,
                &self.fade,
                &self.focus,
            ] {
                gl.delete_program(program.0);
            }
            gl.delete_buffer(self.buffer);
            gl.delete_vertex_array(self.vertices);
        });
    }
}

impl Draw {
    pub(super) fn new(gpu: &Rc<Gpu>, window: Arc<WinitWindow>, _: &EventLoopProxy<Wake>) -> Result<Self, String> {
        use winit::raw_window_handle::HasWindowHandle;
        let size = window.inner_size();
        let size = PhysicalSize::new(size.width.max(1), size.height.max(1));
        let surface = OpenGLSurface::new_with_config(
            window.clone(),
            window.clone(),
            size,
            Some(i_slint_core::graphics::RequestedOpenGLVersion::OpenGL(
                Some((4, 3)),
            )),
            glutin::config::ConfigTemplateBuilder::new()
                .with_alpha_size(0)
                // The layers are only put together in the window: glutin asks for a depth and a stencil
                // buffer otherwise, as large as another frame.
                .with_depth_size(0)
                .with_stencil_size(0)
                .compatible_with_native_window(
                    window.window_handle().map_err(|e| e.to_string())?.as_raw(),
                ),
            None,
        )
        .map_err(|e| e.to_string())?;
        #[cfg(target_os = "linux")]
        if paced_by_compositor(&window) {
            surface
                .set_swap_interval(false)
                .map_err(|e| e.to_string())?;
        }
        let mut gl = None;
        surface.with_graphics_api(&mut |api| {
            if let slint::GraphicsAPI::NativeOpenGL { get_proc_address } = api {
                // The loader and context are supplied by the retained native surface.
                gl = Some(unsafe { glow::Context::from_loader_function_cstr(get_proc_address) });
            }
        });
        let native = Rc::new(Native {
            surface,
            gl: gl.ok_or("no OpenGL function loader")?,
            window: RefCell::new(window),
        });
        let gl = &native.gl;
        let shader = |desktop, embedded| {
            if gl.version().is_embedded {
                embedded
            } else {
                desktop
            }
        };
        let vertex = shader(
            include_str!(concat!(env!("OUT_DIR"), "/vs.glsl")),
            include_str!(concat!(env!("OUT_DIR"), "/vs_es.glsl")),
        );
        let copy = program(
            gl,
            vertex,
            shader(
                include_str!(concat!(env!("OUT_DIR"), "/fs_copy.glsl")),
                include_str!(concat!(env!("OUT_DIR"), "/fs_copy_es.glsl")),
            ),
            include!(concat!(env!("OUT_DIR"), "/fs_copy.bindings")),
        )?;
        let opaque = program(
            gl,
            vertex,
            shader(
                include_str!(concat!(env!("OUT_DIR"), "/fs_opaque.glsl")),
                include_str!(concat!(env!("OUT_DIR"), "/fs_opaque_es.glsl")),
            ),
            include!(concat!(env!("OUT_DIR"), "/fs_opaque.bindings")),
        )?;
        let down = program(
            gl,
            shader(
                include_str!(concat!(env!("OUT_DIR"), "/vs_texture.glsl")),
                include_str!(concat!(env!("OUT_DIR"), "/vs_texture_es.glsl")),
            ),
            shader(
                include_str!(concat!(env!("OUT_DIR"), "/fs_down.glsl")),
                include_str!(concat!(env!("OUT_DIR"), "/fs_down_es.glsl")),
            ),
            include!(concat!(env!("OUT_DIR"), "/fs_down.bindings")),
        )?;
        let tint = program(
            gl,
            shader(
                include_str!(concat!(env!("OUT_DIR"), "/vs_texture.glsl")),
                include_str!(concat!(env!("OUT_DIR"), "/vs_texture_es.glsl")),
            ),
            shader(
                include_str!(concat!(env!("OUT_DIR"), "/fs_tint.glsl")),
                include_str!(concat!(env!("OUT_DIR"), "/fs_tint_es.glsl")),
            ),
            include!(concat!(env!("OUT_DIR"), "/fs_tint.bindings")),
        )?;
        let pill = program(
            gl,
            vertex,
            shader(
                include_str!(concat!(env!("OUT_DIR"), "/fs_pill.glsl")),
                include_str!(concat!(env!("OUT_DIR"), "/fs_pill_es.glsl")),
            ),
            include!(concat!(env!("OUT_DIR"), "/fs_pill.bindings")),
        )?;
        let plate = program(
            gl,
            vertex,
            shader(
                include_str!(concat!(env!("OUT_DIR"), "/fs_plate.glsl")),
                include_str!(concat!(env!("OUT_DIR"), "/fs_plate_es.glsl")),
            ),
            include!(concat!(env!("OUT_DIR"), "/fs_plate.bindings")),
        )?;
        let fade = program(
            gl,
            vertex,
            shader(
                include_str!(concat!(env!("OUT_DIR"), "/fs_fade.glsl")),
                include_str!(concat!(env!("OUT_DIR"), "/fs_fade_es.glsl")),
            ),
            include!(concat!(env!("OUT_DIR"), "/fs_fade.bindings")),
        )?;
        let focus = program(
            gl,
            vertex,
            shader(
                include_str!(concat!(env!("OUT_DIR"), "/fs_focus.glsl")),
                include_str!(concat!(env!("OUT_DIR"), "/fs_focus_es.glsl")),
            ),
            include!(concat!(env!("OUT_DIR"), "/fs_focus.bindings")),
        )?;
        let renderer = unsafe { gl.get_parameter_string(glow::RENDERER) };
        nori_core::alog::info(&format!("drawing with {renderer} (OpenGL {})", unsafe { gl.get_parameter_string(glow::VERSION) }));
        let software = ["llvmpipe", "softpipe", "SwiftShader", "Software Rasterizer"].iter().any(|s| renderer.contains(s));
        let (buffer, vertices) = unsafe {
            let buffer = gl.create_buffer()?;
            gl.bind_buffer(glow::UNIFORM_BUFFER, Some(buffer));
            (buffer, gl.create_vertex_array()?)
        };
        native
            .surface
            .with_context(&mut |context| {
                context.set_resource_cache_limit(16 * 1024 * 1024);
            })
            .map_err(|e| e.to_string())?;
        *gpu.native.borrow_mut() = Some(native.clone());
        Ok(Self {
            gpu: gpu.clone(),
            native,
            size,
            copy,
            opaque,
            down,
            tint,
            pill,
            plate,
            fade,
            focus,
            software,
            buffer,
            vertices,
            pyramid: None,
            blurred: None,
            passes: Vec::new(),
            changed: Changed::default(),
        })
    }

    #[cfg(target_os = "linux")]
    pub(super) fn replace_window(&self, window: Arc<WinitWindow>) -> Result<(), String> {
        use winit::raw_window_handle::HasWindowHandle;
        let size = window.inner_size();
        let handle = window.window_handle().map_err(|e| e.to_string())?;
        let mut current = self.native.window.borrow_mut();
        // SAFETY: both windows use winit's display. Native drops the drawable before its window.
        unsafe { self.native.surface.replace_window(handle, PhysicalSize::new(size.width, size.height)) }
            .map_err(|e| e.to_string())?;
        *current = window;
        if let Err(e) = self.native.surface.set_swap_interval(false) {
            nori_core::alog::info(&format!("keeping the default swap interval: {e}"));
        }
        Ok(())
    }

    pub(super) fn size(&self) -> PhysicalSize {
        self.size
    }
    pub(super) fn resize(&mut self, width: u32, height: u32) {
        self.size = PhysicalSize::new(width.max(1), height.max(1));
        self.pyramid = None;
        self.blurred = None;
    }

    /// Lets go of what only a window on screen needs: the layers' pixels, the blur, the window's buffers and
    /// what Skia keeps for reuse. The next frame draws them all anew before it shows.
    pub(super) fn release(&mut self, shared: &Shared) {
        for (layer, _) in shared.layers.borrow().iter() {
            own(layer).texture.take();
        }
        self.pyramid = None;
        self.blurred = None;
        self.passes = Vec::new();
        self.changed = Changed::default();
        #[cfg(target_os = "linux")]
        let released = self.native.surface.release_window();
        #[cfg(not(target_os = "linux"))]
        let released = self.native.surface.with_context(&mut |context| {
            context.free_gpu_resources();
        });
        if let Err(e) = released {
            nori_core::alog::info(&format!("the hidden window's buffers stay: {e}"));
        }
    }

    /// Whether the frame is done with: always, once it is Ok (it is drawn).
    pub(super) fn frame(&mut self, shared: &Shared, mut win: LogicalSize) -> Result<bool, String> {
        #[cfg(target_os = "linux")]
        if self.native.surface.released() {
            let window = self.native.window.borrow().clone();
            self.replace_window(window)?;
        }
        self.gpu.prepare_mosaics()?;
        let native = self.native.clone();
        let actual = native.window.borrow().inner_size();
        let actual = PhysicalSize::new(actual.width.max(1), actual.height.max(1));
        if self.size != actual {
            shared.size.set(actual);
            self.resize(actual.width, actual.height);
            layout_layers(shared);
            let scale = native.window.borrow().scale_factor() as f32;
            win = LogicalSize::new(actual.width as f32 / scale, actual.height as f32 / scale);
        }
        native
            .surface
            .resize_event(self.size)
            .map_err(|e| e.to_string())?;
        let presented = native
            .surface
            .present(self.software, &mut |context, age| {
                let changed = self.paint(shared, win, context, age)
                    .map_err(slint::PlatformError::from)?;
                native.window.borrow().pre_present_notify();
                Ok(changed)
            });
        if let Err(e) = presented {
            self.changed = Changed::default();
            return Err(e.to_string());
        }
        self.gpu
            .mosaics
            .borrow_mut()
            .retain(|_, mosaic| matches!(mosaic, Mosaic::Pending(_)));
        Ok(true)
    }

    /// Draws the frame into a buffer that still holds the frame `age` before it (0: nothing), and returns what
    /// it changed, as [`damage::pixels`] counts; nothing: all of the window. Where the CPU draws, only what
    /// changed is drawn: no pixel there depends on others of the page, as those of the glass do.
    fn paint(
        &mut self,
        shared: &Shared,
        win: LogicalSize,
        context: &mut skia_safe::gpu::DirectContext,
        age: u32,
    ) -> Result<Vec<[i32; 4]>, String> {
        let native = self.native.clone();
        // One that fails leaves none: the next is drawn whole.
        let mut before = std::mem::take(&mut self.changed);
        let mut changed = (self.software && !shared.whole.take()).then(DirtyRegion::default);
        let scale = native.window.borrow().scale_factor() as f32;
        context.reset(None);
        for (layer, role) in shared.layers.borrow().iter() {
            let Some(role) = role.get().filter(|r| shared.seen(*r) > 0.0) else {
                continue;
            };
            let size = layer.size.get();
            let own = own(layer);
            let fresh = own
                .texture
                .borrow()
                .as_ref()
                .is_none_or(|t| t.size != size);
            if fresh {
                *own.texture.borrow_mut() = Some(Texture::new(native.clone(), context, size)?);
            }
            let asked = layer.dirty.replace(false) || fresh;
            if paints(asked, &layer.window) {
                let mut texture = own.texture.borrow_mut();
                let mut drew = true;
                if let Some(texture) = texture.as_mut() {
                    context.reset(None);
                    let damage = own.renderer
                        .render_to_surface(texture.surface.as_mut().unwrap(), context, !fresh)
                        .map_err(|e| e.to_string())?;
                    drew = damage.as_ref().is_none_or(|d| d.iter().next().is_some());
                    let at = place(role, win, shared.corner(), shared.sidebar()).0;
                    changed = changed.zip(damage.filter(|_| !fresh)).map(|(mut all, damage)| {
                        damage.iter().for_each(|part| all.add_box(part.translate([at.x, at.y].into())));
                        all
                    });
                }
                // Painted only as it animates, the page keeps its blur unless something on it changed.
                if role == Role::Page && (asked || drew) {
                    self.blurred = None;
                }
            }
        }
        let layers = shared.layers.borrow();
        let find = |role: Role| {
            layers
                .iter()
                .find(|(_, r)| r.get() == Some(role))
                .and_then(|(l, _)| own(l).texture.borrow().as_ref().map(|t| t.texture))
        };
        let Some(page) = find(Role::Page) else {
            return Ok(Vec::new());
        };
        let (w, h) = (self.size.width as f32, self.size.height as f32);
        let raised = shared.raised();
        let focus = shared.focus(&raised).filter(|_| !self.software);
        if !self.software && (shared.seen(Role::Top) > 0.0 || shared.seen(Role::Player) > 0.0 || focus.is_some()) {
            self.blur_page(page, focus.as_ref().map_or(&[], |f| &f.raised), scale)?;
        }
        if !self.software && (shared.seen(Role::Top) > 0.0 || shared.seen(Role::Player) > 0.0) {
            self.tint_page(page, Tint { page: shared.page_colour.get(), light: shared.pill_light.get(), scale });
        }
        let pyramid = self.pyramid.as_ref().map_or(page, |p| p.texture);
        let mut transition = shared.transition.borrow_mut();
        let (textures, shape) = match swipe::Transition::frame(&mut transition, shared, scale) {
            Some((swipe::Picture::Gl(previous), shape)) => ([page, previous.texture], shape),
            _ => ([page, pyramid], [0.; 4]),
        };
        drop(transition);
        let [r, g, b] = shared.page_colour.get();
        let full = uniforms(
            [0.0, 0.0, w, h],
            [w, h, w, h],
            shape,
            [r, g, b, 0.0],
            [0.0; 4],
            [0.0; 4],
        );
        let mut passes = Vec::with_capacity(self.passes.len().max(8));
        let mut pass = |program: &Program, uniforms, textures, blend| passes.push(Pass { program: *program, uniforms, textures, blend });
        pass(&self.opaque, full, textures, false);
        if let Some(f) = &focus {
            let rect = [
                f.region[0] * scale,
                f.region[1] * scale,
                f.region[2] * scale,
                f.region[3] * scale,
            ];
            let u = uniforms(
                rect,
                [w, h, w, h],
                [0.0; 4],
                [0.0; 4],
                [f.band_top * scale, f.band_h * scale, f.pitch * scale, scale],
                [0.0; 4],
            );
            let u = with_raised(u, &f.raised, scale);
            pass(&self.focus, u, [page, pyramid], false);
        }
        let [red, green, blue] = shared.page_colour.get();
        let (corner, sidebar) = (shared.corner(), shared.sidebar());
        for role in [Role::Top, Role::Player] {
            let seen = shared.seen(role);
            let (Some(texture), true) = (find(role), seen > 0.0) else {
                continue;
            };
            // How much of the pill, its glass and its fade is left out as it fades.
            let gone = [0.0, 0.0, 0.0, 1.0 - seen];
            let f = fade_of(role, win, corner, sidebar);
            let u = uniforms(
                f.strip.scaled(scale),
                [w, h, w, h],
                [0.0; 4],
                [red, green, blue, 0.0],
                [f.at, f.top as u8 as f32, 0.0, 0.0],
                gone,
            );
            let u = with_raised(u, &raised, scale);
            pass(&self.fade, u, [page, pyramid], true);
            let rect = pill_rect(role, win, corner, sidebar).scaled(scale);
            let (program, backdrop) = if self.software {
                (&self.plate, page)
            } else {
                (&self.pill, self.pyramid.as_ref().unwrap().tint[2])
            };
            let u = uniforms(
                rect,
                [w, h, w, h],
                [pill_radius(role) * scale, 0.0, 0.0, 0.0],
                [red, green, blue, 0.0],
                [0.0; 4],
                gone,
            );
            pass(program, u, [page, backdrop], true);
            let u = uniforms(rect, [w, h, w, h], [0.0; 4], [0.0; 4], [0.0; 4], gone);
            pass(&self.copy, u, [texture, texture], true);
        }
        // The caption buttons lie over the top fade, on no glass of their own.
        if let (Some(texture), true) = (find(Role::Caption), shared.shown(Role::Caption)) {
            let rect = layer_rect(Role::Caption, win, corner, sidebar).scaled(scale);
            let u = uniforms(rect, [w, h, w, h], [0.0; 4], [0.0; 4], [0.0; 4], [0.0; 4]);
            pass(&self.copy, u, [texture, texture], true);
        }
        // Put together as the last one was, it shows what its layers repainted; else anything can have moved.
        let changed = changed.filter(|_| passes == self.passes);
        self.passes = passes;
        let ours = changed.as_ref().map(|region| damage::pixels(region, scale, self.size).collect::<Vec<_>>());
        before.add(changed);
        let clips = before.since(age).map_or_else(|| vec![None], |region| damage::pixels(&region, scale, self.size).map(Some).collect());
        for clip in clips {
            for p in &self.passes {
                self.pass((None, [w as i32, h as i32]), clip, &p.program, &p.uniforms, p.textures, false, p.blend);
            }
        }
        self.changed = before;
        // A frame that changed nothing still ends as one: told of a pixel, not of all of them.
        Ok(ours.map_or_else(Vec::new, |ours| if ours.is_empty() { vec![[0, 0, 1, 1]] } else { ours }))
    }

    /// Draws `program` over `target`, or the part of it in `clip` (from the bottom left).
    #[allow(clippy::too_many_arguments)]
    fn pass(
        &self,
        target: (Option<glow::NativeFramebuffer>, [i32; 2]),
        clip: Option<[i32; 4]>,
        program: &Program,
        uniforms: &[u8],
        textures: [glow::NativeTexture; 2],
        clear: bool,
        blend: bool,
    ) {
        let gl = &self.native.gl;
        // Skia shares this context; establish every state the compositor consumes.
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, target.0);
            gl.viewport(0, 0, target.1[0], target.1[1]);
            match clip {
                Some([x, y, w, h]) => {
                    gl.enable(glow::SCISSOR_TEST);
                    gl.scissor(x, y, w, h);
                }
                None => gl.disable(glow::SCISSOR_TEST),
            }
            gl.disable(glow::STENCIL_TEST);
            gl.disable(glow::DEPTH_TEST);
            gl.disable(glow::CULL_FACE);
            if !gl.version().is_embedded
                || gl
                    .supported_extensions()
                    .contains("GL_EXT_sRGB_write_control")
            {
                gl.disable(glow::FRAMEBUFFER_SRGB);
            }
            gl.color_mask(true, true, true, true);
            if clear {
                gl.clear_color(0.0, 0.0, 0.0, 0.0);
                gl.clear(glow::COLOR_BUFFER_BIT);
            }
            if blend {
                gl.enable(glow::BLEND);
                gl.blend_equation(glow::FUNC_ADD);
                gl.blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
            } else {
                gl.disable(glow::BLEND);
            }
            gl.use_program(Some(program.0));
            gl.bind_vertex_array(Some(self.vertices));
            gl.bind_buffer(glow::UNIFORM_BUFFER, Some(self.buffer));
            // Rename storage so uploads cannot wait for a preceding pass to consume it.
            gl.buffer_data_u8_slice(glow::UNIFORM_BUFFER, uniforms, glow::STREAM_DRAW);
            gl.bind_buffer_base(glow::UNIFORM_BUFFER, 0, Some(self.buffer));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_sampler(0, None);
            gl.bind_texture(glow::TEXTURE_2D, Some(textures[0]));
            gl.active_texture(glow::TEXTURE1);
            gl.bind_sampler(1, None);
            gl.bind_texture(glow::TEXTURE_2D, Some(textures[1]));
            gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
        }
    }

    fn tint_page(&self, page: glow::NativeTexture, tint: Tint) {
        let p = self.pyramid.as_ref().unwrap();
        if p.corrected.get() == Some(tint) {
            return;
        }
        let gl = &self.native.gl;
        for (k, size) in p.sizes.iter().enumerate() {
            let (program, inputs) = if k == 0 {
                (&self.tint, [page, p.texture])
            } else {
                (&self.down, [p.tint[k - 1]; 2])
            };
            unsafe {
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(p.framebuffer));
                gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(p.tint[k]), 0);
            }
            let target = (Some(p.framebuffer), [size.width as i32, size.height as i32]);
            self.pass(target, None, program, &tint.uniforms(*size), inputs, false, false);
        }
        p.corrected.set(Some(tint));
    }

    /// Draws the page's blur pyramid, the first level leaving out what is `raised` over the page, unless it
    /// already holds the page as last rendered with those left out.
    fn blur_page(&mut self, page: glow::NativeTexture, raised: &[Raised], scale: f32) -> Result<(), String> {
        let size = PhysicalSize::new((self.size.width / 2).max(1), (self.size.height / 2).max(1));
        let sizes = tint_sizes(self.size, scale);
        if self.pyramid.as_ref().is_none_or(|p| p.size != size || p.sizes != sizes) {
            self.pyramid = Some(Pyramid::new(self.native.clone(), size, sizes)?);
            self.blurred = None;
        }
        if self.blurred.as_deref() == Some(raised) {
            return Ok(());
        }
        let pyramid = self.pyramid.as_ref().unwrap();
        pyramid.corrected.set(None);
        for level in 0..pyramid.levels {
            let source = if level == 0 { page } else { pyramid.texture };
            let (w, h) = ((size.width >> level).max(1), (size.height >> level).max(1));
            let u = uniforms(
                [0.0, 0.0, w as f32, h as f32],
                [w as f32, h as f32, w as f32, h as f32],
                [0.0; 4],
                [0.0; 4],
                [0.0; 4],
                [0.0; 4],
            );
            let u = if level == 0 { with_raised(u, raised, scale) } else { u };
            // Each level is drawn from the one above it in the same texture, the only one the shader can read then.
            unsafe {
                let gl = &self.native.gl;
                gl.bind_texture(glow::TEXTURE_2D, Some(pyramid.texture));
                read_levels(gl, level.saturating_sub(1), level.saturating_sub(1));
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(pyramid.framebuffer));
                gl.framebuffer_texture_2d(
                    glow::FRAMEBUFFER,
                    glow::COLOR_ATTACHMENT0,
                    glow::TEXTURE_2D,
                    Some(pyramid.texture),
                    level as i32,
                );
            }
            self.pass(
                (Some(pyramid.framebuffer), [w as i32, h as i32]),
                None,
                &self.down,
                &u,
                [source, source],
                false,
                false,
            );
        }
        unsafe {
            self.native.gl.bind_texture(glow::TEXTURE_2D, Some(pyramid.texture));
            read_levels(&self.native.gl, 0, pyramid.levels - 1);
        }
        self.blurred = Some(raised.to_vec());
        Ok(())
    }
}

/// Whether the compositor paces frames, so a swap must not wait for a vblank of its own: on Wayland, winit
/// delivers a redraw only after the frame callback, and a swap that waits as well (NVIDIA's EGL) lands a
/// vblank late, halving the frame rate; on a composited X11 display, the compositor's vsync.
#[cfg(target_os = "linux")]
fn paced_by_compositor(window: &WinitWindow) -> bool {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use x11rb::protocol::xproto::ConnectionExt;
    match window.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Wayland(_)) => return true,
        Ok(RawWindowHandle::Xlib(_) | RawWindowHandle::Xcb(_)) => {}
        _ => return false,
    }
    (|| {
        let (connection, screen) = x11rb::connect(None).ok()?;
        let atom = connection
            .intern_atom(false, format!("_NET_WM_CM_S{screen}").as_bytes())
            .ok()?
            .reply()
            .ok()?
            .atom;
        let owner = connection
            .get_selection_owner(atom)
            .ok()?
            .reply()
            .ok()?
            .owner;
        Some(owner != 0)
    })()
    .unwrap_or(false)
}

fn program(
    gl: &glow::Context,
    vertex: &str,
    fragment: &str,
    bindings: &[(&str, i32)],
) -> Result<Program, String> {
    // Shader objects and programs belong to the current native context.
    unsafe {
        let program = gl.create_program()?;
        let mut shaders = Vec::new();
        for (kind, source) in [
            (glow::VERTEX_SHADER, vertex),
            (glow::FRAGMENT_SHADER, fragment),
        ] {
            let shader = gl.create_shader(kind)?;
            gl.shader_source(shader, source);
            gl.compile_shader(shader);
            if !gl.get_shader_compile_status(shader) {
                let log = gl.get_shader_info_log(shader);
                gl.delete_shader(shader);
                gl.delete_program(program);
                return Err(log);
            }
            gl.attach_shader(program, shader);
            shaders.push(shader);
        }
        gl.link_program(program);
        for shader in shaders {
            gl.detach_shader(program, shader);
            gl.delete_shader(shader);
        }
        if !gl.get_program_link_status(program) {
            let log = gl.get_program_info_log(program);
            gl.delete_program(program);
            return Err(log);
        }
        gl.use_program(Some(program));
        for block in 0..gl.get_program_parameter_i32(program, glow::ACTIVE_UNIFORM_BLOCKS) as u32 {
            gl.uniform_block_binding(program, block, 0);
        }
        for (name, unit) in bindings {
            gl.uniform_1_i32(gl.get_uniform_location(program, name).as_ref(), *unit);
        }
        Ok(Program(program))
    }
}

/// Lets shaders read only levels `first` to `last` of the texture bound.
unsafe fn read_levels(gl: &glow::Context, first: u32, last: u32) {
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_BASE_LEVEL, first as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAX_LEVEL, last as i32);
}

unsafe fn sampling(gl: &glow::Context) {
    gl.tex_parameter_i32(
        glow::TEXTURE_2D,
        glow::TEXTURE_WRAP_S,
        glow::CLAMP_TO_EDGE as i32,
    );
    gl.tex_parameter_i32(
        glow::TEXTURE_2D,
        glow::TEXTURE_WRAP_T,
        glow::CLAMP_TO_EDGE as i32,
    );
    gl.tex_parameter_i32(
        glow::TEXTURE_2D,
        glow::TEXTURE_MIN_FILTER,
        glow::LINEAR as i32,
    );
    gl.tex_parameter_i32(
        glow::TEXTURE_2D,
        glow::TEXTURE_MAG_FILTER,
        glow::LINEAR as i32,
    );
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    struct TestLayer {
        window: slint::Window,
        renderer: SkiaRenderer,
        size: Cell<PhysicalSize>,
    }

    impl WindowAdapter for TestLayer {
        fn window(&self) -> &slint::Window {
            &self.window
        }
        fn renderer(&self) -> &dyn slint::platform::Renderer {
            &self.renderer
        }
        fn size(&self) -> PhysicalSize {
            self.size.get()
        }
    }

    /// A layer for each window made, in `layers`, on a clock the test moves.
    struct TestPlatform {
        gpu: Rc<Gpu>,
        layers: Rc<RefCell<Vec<Rc<TestLayer>>>>,
        clock: Rc<Cell<Duration>>,
    }
    impl slint::platform::Platform for TestPlatform {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
            let layer = Rc::new_cyclic(|me: &Weak<TestLayer>| TestLayer {
                window: slint::Window::new(me.clone() as Weak<dyn WindowAdapter>),
                renderer: self.gpu.layer().unwrap().renderer,
                size: Cell::new(PhysicalSize::new(64, 64)),
            });
            self.layers.borrow_mut().push(layer.clone());
            Ok(layer)
        }
        fn duration_since_start(&self) -> Duration {
            self.clock.get()
        }
    }

    /// The layer's pixels as RGBA, `size` large.
    fn read(texture: &mut Texture, size: PhysicalSize) -> Vec<u8> {
        let info = skia_safe::ImageInfo::new(
            (size.width as i32, size.height as i32),
            skia_safe::ColorType::RGBA8888,
            skia_safe::AlphaType::Unpremul,
            None,
        );
        let mut pixels = vec![0; size.width as usize * size.height as usize * 4];
        assert!(texture.surface.as_mut().unwrap().read_pixels(
            &info,
            &mut pixels,
            size.width as usize * 4,
            (0, 0)
        ));
        pixels
    }

    #[test]
    #[ignore = "requires X11 and OpenGL; run with --ignored"]
    #[allow(deprecated)]
    fn layers_resize_without_losing_pixels_or_blur() {
        use winit::platform::x11::{EventLoopBuilderExtX11, WindowAttributesExtX11};
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use x11rb::protocol::xproto::{ConfigureWindowAux, ConnectionExt};
        let event_loop = EventLoop::<Wake>::with_user_event()
            .with_x11()
            .with_any_thread(true)
            .build()
            .unwrap();
        let window = Arc::new(
            event_loop
                .create_window(
                    window_attributes(
                        &event_loop,
                        WindowAttributes::default()
                            .with_override_redirect(true)
                            .with_position(winit::dpi::PhysicalPosition::new(-4096, -4096))
                            .with_inner_size(winit::dpi::PhysicalSize::new(64, 64)),
                    )
                    .unwrap(),
                )
                .unwrap(),
        );
        let gpu = Rc::new(Gpu::new().unwrap());
        let proxy = event_loop.create_proxy();
        let mut draw = Draw::new(&gpu, window.clone(), &proxy).unwrap();
        let layers = Rc::new(RefCell::new(Vec::new()));
        let clock = Rc::new(Cell::new(Duration::ZERO));
        slint::platform::set_platform(Box::new(TestPlatform {
            gpu: gpu.clone(),
            layers: layers.clone(),
            clock: clock.clone(),
        }))
        .unwrap();
        slint::slint! {
            #[edition = "1.19"]
            export component TestWindow inherits Window {
                in property <color> colour;
                in property <image> picture;
                in property <color> accent;
                Rectangle { background: root.colour; Image { width: parent.width; height: parent.height; source: root.picture; image-fit: fill; } }
                Rectangle { x: 4px; y: 4px; width: 8px; height: 8px; background: root.accent; }
            }
        }
        let ui = TestWindow::new().unwrap();
        let layer = layers.borrow()[0].clone();
        ui.show().unwrap();
        let native = draw.native.clone();
        let (connection, _) = x11rb::connect(None).unwrap();
        let handle = match window.window_handle().unwrap().as_raw() {
            RawWindowHandle::Xlib(h) => h.window as u32,
            RawWindowHandle::Xcb(h) => h.window.get(),
            _ => unreachable!(),
        };
        for (width, height, colour) in [
            (64, 64, [18, 52, 86]),
            (96, 80, [171, 205, 239]),
            (72, 64, [86, 52, 18]),
        ] {
            connection
                .configure_window(
                    handle,
                    &ConfigureWindowAux::new().width(width).height(height),
                )
                .unwrap()
                .check()
                .unwrap();
            let size = PhysicalSize::new(width, height);
            layer.size.set(size);
            layer.window.dispatch_event(WindowEvent::Resized {
                size: LogicalSize::new(width as f32, height as f32),
            });
            ui.set_colour(slint::Color::from_rgb_u8(255, 0, 255));
            let mut source = vec![0; 8 * 8 * 4];
            for pixel in source.as_chunks_mut::<4>().0 {
                pixel.copy_from_slice(&[colour[0], colour[1], colour[2], 255]);
            }
            let picture = gpu.picture(&source, 8, 8);
            assert!(
                i_slint_renderer_skia::image_to_skia(&picture)
                    .unwrap()
                    .is_texture_backed(),
                "covers must release their CPU raster"
            );
            source.fill(0);
            ui.set_picture(picture);
            native.surface.resize_event(size).unwrap();
            native
                .surface
                .present(false, &mut |context, _| {
                    let mut texture = Texture::new(native.clone(), context, size).unwrap();
                    context.reset(None);
                    layer
                        .renderer
                        .render_to_surface(texture.surface.as_mut().unwrap(), context, false)
                        .unwrap();
                    let u = uniforms(
                        [0.0, 0.0, width as f32, height as f32],
                        [width as f32, height as f32, 0.0, 0.0],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                    );
                    draw.pass(
                        (None, [width as i32, height as i32]),
                        None,
                        &draw.opaque,
                        &u,
                        [texture.texture, texture.texture],
                        false,
                        false,
                    );
                    let mut pixels = vec![0; width as usize * height as usize * 4];
                    unsafe {
                        native.gl.read_pixels(
                            0,
                            0,
                            width as i32,
                            height as i32,
                            glow::RGBA,
                            glow::UNSIGNED_BYTE,
                            glow::PixelPackData::Slice(Some(&mut pixels)),
                        );
                    }
                    for pixel in pixels.as_chunks::<4>().0 {
                        assert_eq!(
                            *pixel,
                            [colour[0], colour[1], colour[2], 255],
                            "every pixel of the {width}x{height} resized layer must be current"
                        );
                    }
                    assert_eq!(unsafe { native.gl.get_error() }, glow::NO_ERROR);
                    Ok(Vec::new())
                })
                .unwrap();
        }
        ui.set_picture(slint::Image::default());
        ui.set_colour(slint::Color::from_rgb_u8(18, 52, 86));
        ui.set_accent(slint::Color::from_rgb_u8(255, 0, 0));
        native
            .surface
            .with_context(&mut |context| {
                let mut texture = Texture::new(native.clone(), context, layer.size.get()).unwrap();
                layer
                    .renderer
                    .render_to_surface(texture.surface.as_mut().unwrap(), context, false)
                    .unwrap();
                ui.set_accent(slint::Color::from_rgb_u8(0, 0, 255));
                let damage = layer
                    .renderer
                    .render_to_surface(texture.surface.as_mut().unwrap(), context, true)
                    .unwrap();
                let area = damage
                    .expect("retained layers track repaint regions")
                    .iter()
                    .map(|rect| rect.area())
                    .sum::<f32>();
                assert!(
                    area < 72.0 * 64.0 / 4.0,
                    "changing an 8x8 control repainted {area} pixels"
                );
                let info = skia_safe::ImageInfo::new(
                    (72, 64),
                    skia_safe::ColorType::RGBA8888,
                    skia_safe::AlphaType::Unpremul,
                    None,
                );
                let mut pixels = vec![0; 72 * 64 * 4];
                assert!(texture.surface.as_mut().unwrap().read_pixels(
                    &info,
                    &mut pixels,
                    72 * 4,
                    (0, 0)
                ));
                for y in 0..64 {
                    for x in 0..72 {
                        let expected = if (4..12).contains(&x) && (4..12).contains(&y) {
                            [0, 0, 255, 255]
                        } else {
                            [18, 52, 86, 255]
                        };
                        assert_eq!(&pixels[(y * 72 + x) * 4..(y * 72 + x + 1) * 4], &expected);
                    }
                }
                ui.set_colour(slint::Color::from_rgb_u8(86, 52, 18));
                layer
                    .renderer
                    .render_to_surface(texture.surface.as_mut().unwrap(), context, true)
                    .unwrap();
                assert!(texture.surface.as_mut().unwrap().read_pixels(
                    &info,
                    &mut pixels,
                    72 * 4,
                    (0, 0)
                ));
                assert_eq!(
                    &pixels[(32 * 72 + 32) * 4..(32 * 72 + 33) * 4],
                    &[86, 52, 18, 255],
                    "a repaint outside the previous repaint's region must reach the layer"
                );
            })
            .unwrap();
        ui.set_accent(slint::Color::from_argb_u8(0, 0, 0, 0));
        let colours = [
            [255, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 0, 255, 255],
            [255, 255, 0, 255],
        ];
        let images: Vec<_> = colours
            .iter()
            .map(|colour| gpu.picture(&colour.repeat(8 * 8), 8, 8))
            .collect();
        assert!(gpu.mosaic(&images).is_none());
        gpu.prepare_mosaics().unwrap();
        let mosaic = gpu.mosaic(&images).unwrap();
        assert!(i_slint_renderer_skia::image_to_skia(&mosaic)
            .unwrap()
            .is_texture_backed());
        native
            .surface
            .with_context(&mut |context| {
                let image = i_slint_renderer_skia::image_to_skia(&mosaic).unwrap();
                let info = skia_safe::ImageInfo::new(
                    (16, 16),
                    skia_safe::ColorType::RGBA8888,
                    skia_safe::AlphaType::Unpremul,
                    skia_safe::ColorSpace::new_srgb(),
                );
                let mut pixels = vec![0; 16 * 16 * 4];
                assert!(image.read_pixels_with_context(
                    context,
                    &info,
                    &mut pixels,
                    16 * 4,
                    (0, 0),
                    skia_safe::image::CachingHint::Disallow
                ));
                for y in 0..16 {
                    for x in 0..16 {
                        assert_eq!(
                            &pixels[(y * 16 + x) * 4..(y * 16 + x + 1) * 4],
                            colours[y / 8 * 2 + x / 8],
                            "GPU mosaic owns its quadrant pixels"
                        );
                    }
                }
            })
            .unwrap();
        drop(images);
        ui.set_picture(mosaic);
        let size = PhysicalSize::new(72, 64);
        native
            .surface
            .present(false, &mut |context, _| {
                let mut texture = Texture::new(native.clone(), context, size).unwrap();
                context.reset(None);
                layer
                    .renderer
                    .render_to_surface(texture.surface.as_mut().unwrap(), context, false)
                    .unwrap();
                let u = uniforms(
                    [0.0, 0.0, 72.0, 64.0],
                    [72.0, 64.0, 0.0, 0.0],
                    [0.0; 4],
                    [0.0; 4],
                    [0.0; 4],
                    [0.0; 4],
                );
                draw.pass(
                    (None, [72, 64]),
                    None,
                    &draw.copy,
                    &u,
                    [texture.texture; 2],
                    true,
                    false,
                );
                let mut pixels = vec![0; 72 * 64 * 4];
                unsafe {
                    native.gl.read_pixels(
                        0,
                        0,
                        72,
                        64,
                        glow::RGBA,
                        glow::UNSIGNED_BYTE,
                        glow::PixelPackData::Slice(Some(&mut pixels)),
                    );
                }
                for y in 0..64 {
                    for x in 0..72 {
                        let index = ((63 - y) / 32) * 2 + x / 36;
                        let pixel = &pixels[(y * 72 + x) * 4..(y * 72 + x + 1) * 4];
                        assert_eq!(pixel[3], 255, "the mosaic must have no transparent seams");
                        if x.abs_diff(36usize) > 4 && y.abs_diff(32usize) > 4 {
                            assert_eq!(
                                pixel, colours[index],
                                "each mosaic quadrant keeps its colour"
                            );
                        }
                    }
                }
                Ok(Vec::new())
            })
            .unwrap();
        // Alternating pixels must blur into a continuous backdrop beneath the glass.
        let size = PhysicalSize::new(72, 64);
        for checker in [true, false] {
            let mut pixels =
                slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(size.width, size.height);
            for (i, pixel) in pixels.make_mut_slice().iter_mut().enumerate() {
                let value = if (i % size.width as usize + i / size.width as usize).is_multiple_of(2)
                {
                    0
                } else {
                    255
                };
                *pixel = if checker {
                    slint::Rgba8Pixel {
                        r: value,
                        g: value,
                        b: value,
                        a: 255,
                    }
                } else if i / (size.width as usize) < 32 {
                    slint::Rgba8Pixel {
                        r: 255,
                        g: 0,
                        b: 0,
                        a: 255,
                    }
                } else {
                    slint::Rgba8Pixel {
                        r: 0,
                        g: 0,
                        b: 255,
                        a: 255,
                    }
                };
            }
            ui.set_picture(slint::Image::from_rgba8(pixels));
            let draw = RefCell::new(&mut draw);
            native
                .surface
                .present(false, &mut |context, _| {
                    let mut texture = Texture::new(native.clone(), context, size).unwrap();
                    context.reset(None);
                    layer
                        .renderer
                        .render_to_surface(texture.surface.as_mut().unwrap(), context, false)
                        .unwrap();
                    let mut draw = draw.borrow_mut();
                    draw.resize(size.width, size.height);
                    // Keep the blur proportional to this tiny test window.
                    let scale = 0.125;
                    draw.blur_page(texture.texture, &[], scale).unwrap();
                    draw.tint_page(texture.texture, Tint { page: [0.0; 3], light: [0.0, 1.0, 0.0, 0.0], scale });
                    let u = uniforms(
                        [0.0, 0.0, 72.0, 64.0],
                        [72.0, 64.0, 72.0, 64.0],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                    );
                    draw.pass(
                        (None, [72, 64]),
                        None,
                        &draw.pill,
                        &u,
                        [texture.texture, draw.pyramid.as_ref().unwrap().tint[2]],
                        true,
                        false,
                    );
                    let mut result = [0; 8];
                    unsafe {
                        native.gl.read_pixels(
                            30,
                            30,
                            2,
                            1,
                            glow::RGBA,
                            glow::UNSIGNED_BYTE,
                            glow::PixelPackData::Slice(Some(&mut result)),
                        );
                    }
                    if checker {
                        assert!(
                            (100..155).contains(&result[0]),
                            "the glass must sample the blurred page: {result:?}"
                        );
                        assert!(
                            (result[0] as i32 - result[4] as i32).abs() <= 2,
                            "the checker must be smooth under glass: {result:?}"
                        );
                    } else {
                        for (y, red) in [(8, false), (56, true)] {
                            unsafe {
                                native.gl.read_pixels(
                                    30,
                                    y,
                                    1,
                                    1,
                                    glow::RGBA,
                                    glow::UNSIGNED_BYTE,
                                    glow::PixelPackData::Slice(Some(&mut result[..4])),
                                );
                            }
                            assert!(
                                if red {
                                    result[0] > 200 && result[2] < 50
                                } else {
                                    result[2] > 200 && result[0] < 50
                                },
                                "blur keeps the page orientation: {result:?}"
                            );
                        }
                    }
                    assert_eq!(unsafe { native.gl.get_error() }, glow::NO_ERROR);
                    Ok(Vec::new())
                })
                .unwrap();
        }

        // The player bar through the changes it sees in use, each drawn as the layers draw it (only what
        // changed, into the texture they keep) and drawn whole: the two must match after every one.
        let look = crate::look::plain(
            &Default::default(),
            &nori_core::settings::StoredPrefs::default(),
            true,
            crate::look::Today { month: 10, day: 19, southern: false },
        );
        let bar = crate::PlayerBar::new().unwrap();
        look.paint(&bar);
        let bar_layer = layers.borrow().last().unwrap().clone();
        let cover = gpu.picture(&[200, 120, 40, 255].repeat(8 * 8), 8, 8);
        let art = cover.clone();
        bar.on_art(move |id, _, _| if id.is_empty() { slint::Image::default() } else { art.clone() });
        bar.set_room(900.0);
        bar.show().unwrap();
        let titles = ["Lonely Day", "Spiritbox - Circle With Me (MAPHRA Vocal Cover)", "", "Go Slowly"];
        let artists = ["System Of A Down", "Linkin Park", "Radiohead", ""];
        let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        partial_matches_whole(&native, &bar_layer, &clock, PhysicalSize::new(900, 64), &mut next, &mut |next| {
            match next(20) {
                0 | 1 => {
                    let t = titles[next(4) as usize];
                    bar.set_now_title(t.into());
                    format!("title {t:?}")
                }
                2 => {
                    let a = artists[next(4) as usize];
                    bar.set_now_artist(a.into());
                    bar.set_now_album(a.chars().rev().collect::<String>().into());
                    format!("artist {a:?}")
                }
                3 => {
                    bar.set_has_song(!bar.get_has_song());
                    format!("has song {}", bar.get_has_song())
                }
                4 => {
                    bar.set_playing(!bar.get_playing());
                    format!("playing {}", bar.get_playing())
                }
                5 => {
                    bar.set_buffering(!bar.get_buffering());
                    format!("buffering {}", bar.get_buffering())
                }
                6 | 7 => {
                    let ms = next(240_000) as i32;
                    bar.set_position_ms(ms);
                    bar.set_duration_ms(240_000);
                    format!("position {ms}")
                }
                8 => {
                    bar.set_shuffle(!bar.get_shuffle());
                    bar.set_repeat(next(3) as i32);
                    "shuffle and repeat".into()
                }
                9 => {
                    bar.set_volume(next(101) as f32 / 100.0);
                    "volume".into()
                }
                10 => {
                    let on = if next(2) == 0 { "" } else { "Pixel 9" };
                    bar.set_playing_on(on.into());
                    format!("playing on {on:?}")
                }
                11 => {
                    let jam = if next(3) == 0 { "Jam with Ann" } else { "" };
                    bar.set_jam(jam.into());
                    format!("jam {jam:?}")
                }
                12 => {
                    let art = if next(2) == 0 { "" } else { "cover" };
                    bar.set_now_art(art.into());
                    format!("art {art:?}")
                }
                15 => {
                    // The window's width, and a side panel opening or closing, change the room.
                    let room = [900.0, 860.0, 700.0, 640.0][next(4) as usize];
                    bar.set_room(room);
                    format!("room {room}")
                }
                16 => {
                    let names: &[&str] = [&[][..], &["Linkin Park"], &["Jay-Z", "Linkin Park"]][next(3) as usize];
                    let pieces: Vec<crate::ArtistLink> = names
                        .iter()
                        .map(|n| crate::ArtistLink { text: (*n).into(), ..Default::default() })
                        .collect();
                    bar.set_now_credits(crate::Credits {
                        pieces: slint::ModelRc::new(slint::VecModel::from(pieces)),
                        choices: Default::default(),
                    });
                    format!("credits {names:?}")
                }
                17 => {
                    bar.set_live(!bar.get_live());
                    bar.set_now_starred(!bar.get_now_starred());
                    "live and starred".into()
                }
                18 => {
                    bar.set_inspector([crate::Panel::None, crate::Panel::Queue, crate::Panel::Lyrics, crate::Panel::Devices][next(4) as usize]);
                    bar.set_devices_on(next(2) == 0);
                    bar.set_covers_rev(bar.get_covers_rev() + 1);
                    "inspector, devices, covers".into()
                }
                19 => {
                    bar.set_guest(next(4) == 0);
                    bar.set_can_play(next(4) != 0);
                    bar.set_can_skip(next(4) != 0);
                    bar.set_can_seek(next(4) != 0);
                    "jam rights".into()
                }
                _ => {
                    let x = next(900) as f32;
                    bar_layer.window.dispatch_event(WindowEvent::PointerMoved {
                        position: slint::LogicalPosition::new(x, 32.0),
                    });
                    format!("pointer at {x}")
                }
            }
        });

        // An artist's page scrolled by the wheel under the pointer, its rows lit as the pointer passes.
        let page = crate::AppWindow::new().unwrap();
        look.paint(&page);
        let page_layer = layers.borrow().last().unwrap().clone();
        let art = cover.clone();
        page.on_art(move |id, _, _| if id.is_empty() { slint::Image::default() } else { art.clone() });
        page.set_view(crate::View::Page);
        page.set_page_kind(crate::PageLayout::Artist);
        page.set_page_title("Linkin Park".into());
        page.set_page_caption("74 releases".into());
        let rows: Vec<crate::SongRow> = (0..30)
            .map(|i| crate::SongRow {
                title: format!("Song {i}").into(),
                artist: "Linkin Park".into(),
                album: "Meteora".into(),
                art: "cover".into(),
                time: "3:21".into(),
                index: i,
                ..Default::default()
            })
            .collect();
        page.set_page_songs(slint::ModelRc::new(slint::VecModel::from(rows)));
        page.show().unwrap();
        partial_matches_whole(&native, &page_layer, &clock, PhysicalSize::new(1280, 820), &mut next, &mut |next| {
            let position = slint::LogicalPosition::new(100.0 + next(1000) as f32, 100.0 + next(600) as f32);
            match next(4) {
                0 => {
                    page_layer.window.dispatch_event(WindowEvent::PointerMoved { position });
                    format!("pointer at {position:?}")
                }
                1 => {
                    let delta_y = -(next(240) as f32) - 1.0;
                    page_layer.window.dispatch_event(WindowEvent::PointerScrolled { position, delta_x: 0.0, delta_y });
                    format!("scrolled {delta_y} at {position:?}")
                }
                2 => {
                    let delta_y = next(120) as f32 + 1.0;
                    page_layer.window.dispatch_event(WindowEvent::PointerScrolled { position, delta_x: 0.0, delta_y });
                    format!("scrolled {delta_y} at {position:?}")
                }
                _ => "time passes".into(),
            }
        });
    }

    /// The test's random numbers: each below the bound it is given.
    type Random<'a> = dyn FnMut(u64) -> u64 + 'a;

    /// Makes `change` (given the test's random numbers) 600 times on `layer`, drawing each as the layers
    /// draw it, only what changed into the texture they keep, and drawn whole: the two must match after
    /// every change. A quarter of the changes are not drawn, as while the layer is hidden.
    fn partial_matches_whole(
        native: &Rc<Native>,
        layer: &TestLayer,
        clock: &Cell<Duration>,
        size: PhysicalSize,
        next: &mut Random,
        change: &mut dyn FnMut(&mut Random) -> String,
    ) {
        layer.size.set(size);
        layer.window.dispatch_event(WindowEvent::Resized {
            size: LogicalSize::new(size.width as f32, size.height as f32),
        });
        native
            .surface
            .with_context(&mut |context| {
                let mut kept = Texture::new(native.clone(), context, size).unwrap();
                context.reset(None);
                layer
                    .renderer
                    .render_to_surface(kept.surface.as_mut().unwrap(), context, false)
                    .unwrap();
                let mut done = Vec::new();
                for step in 0..600 {
                    done.push(change(next));
                    clock.set(clock.get() + Duration::from_millis([16, 100, 400][next(3) as usize]));
                    slint::platform::update_timers_and_animations();
                    if next(4) == 0 {
                        done.push("not drawn".into());
                        continue;
                    }
                    context.reset(None);
                    layer
                        .renderer
                        .render_to_surface(kept.surface.as_mut().unwrap(), context, true)
                        .unwrap();
                    let partial = read(&mut kept, size);
                    let mut whole_texture = Texture::new(native.clone(), context, size).unwrap();
                    context.reset(None);
                    layer
                        .renderer
                        .render_to_surface(whole_texture.surface.as_mut().unwrap(), context, false)
                        .unwrap();
                    let whole = read(&mut whole_texture, size);
                    // Gradients dither a unit or two differently when drawn in part; nothing seen.
                    let wrong: Vec<(usize, usize)> = (0..size.width as usize * size.height as usize)
                        .filter(|i| (0..4).any(|c| partial[i * 4 + c].abs_diff(whole[i * 4 + c]) > 8))
                        .map(|i| (i % size.width as usize, i / size.width as usize))
                        .collect();
                    if let (Some(first), Some(last)) = (wrong.first(), wrong.last()) {
                        let xs = wrong.iter().map(|p| p.0);
                        panic!(
                            "after step {step} ({}), {} pixels drawn only in part, x {}..{}, y {}..{}; the steps before: {:?}",
                            done.last().unwrap(),
                            wrong.len(),
                            xs.clone().min().unwrap(),
                            xs.max().unwrap(),
                            first.1,
                            last.1,
                            &done[done.len().saturating_sub(6)..done.len() - 1]
                        );
                    }
                }
            })
            .unwrap();
    }


    /// A layer that, as the compositor, is drawn only once its window asks for it.
    struct RedrawLayer {
        window: slint::Window,
        renderer: SkiaRenderer,
        size: Cell<PhysicalSize>,
        asked: Cell<bool>,
    }

    impl WindowAdapter for RedrawLayer {
        fn window(&self) -> &slint::Window {
            &self.window
        }
        fn renderer(&self) -> &dyn slint::platform::Renderer {
            &self.renderer
        }
        fn size(&self) -> PhysicalSize {
            self.size.get()
        }
        fn request_redraw(&self) {
            self.asked.set(true);
        }
    }

    struct RedrawPlatform {
        gpu: Rc<Gpu>,
        layer: Rc<RefCell<Option<Rc<RedrawLayer>>>>,
        clock: Rc<Cell<Duration>>,
    }

    impl slint::platform::Platform for RedrawPlatform {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
            let layer = Rc::new_cyclic(|me: &Weak<RedrawLayer>| RedrawLayer {
                window: slint::Window::new(me.clone() as Weak<dyn WindowAdapter>),
                renderer: self.gpu.layer().unwrap().renderer,
                size: Cell::new(PhysicalSize::new(1280, 820)),
                asked: Cell::new(true),
            });
            *self.layer.borrow_mut() = Some(layer.clone());
            Ok(layer)
        }
        fn duration_since_start(&self) -> Duration {
            self.clock.get()
        }
    }

    /// A swipe's glide on the queue redraws it on every frame, and leaves it drawn where it stopped. The queue's
    /// rows have a `z`, and Slint draws such a ListView without its window asking to be drawn again as it
    /// glides: the compositor painted only layers that asked, so the queue stood still until the next touch,
    /// then jumped to where the glide had got.
    #[test]
    #[ignore = "requires X11 and OpenGL; run with --ignored"]
    #[allow(deprecated)]
    fn a_queue_glide_redraws_every_frame() {
        use i_slint_core::input::TouchPhase::{Ended, Moved, Started};
        use slint::ComponentHandle;
        use winit::platform::x11::{EventLoopBuilderExtX11, WindowAttributesExtX11};
        let event_loop = EventLoop::<Wake>::with_user_event().with_x11().with_any_thread(true).build().unwrap();
        let size = PhysicalSize::new(1280, 820);
        let window = Arc::new(
            event_loop
                .create_window(
                    window_attributes(
                        &event_loop,
                        WindowAttributes::default()
                            .with_override_redirect(true)
                            .with_position(winit::dpi::PhysicalPosition::new(-4096, -4096))
                            .with_inner_size(winit::dpi::PhysicalSize::new(size.width, size.height)),
                    )
                    .unwrap(),
                )
                .unwrap(),
        );
        let gpu = Rc::new(Gpu::new().unwrap());
        let proxy = event_loop.create_proxy();
        let draw = Draw::new(&gpu, window.clone(), &proxy).unwrap();
        let made = Rc::new(RefCell::new(None));
        let clock = Rc::new(Cell::new(Duration::ZERO));
        slint::platform::set_platform(Box::new(RedrawPlatform { gpu: gpu.clone(), layer: made.clone(), clock: clock.clone() })).unwrap();
        let ui = crate::app::tests::window();
        let layer = made.borrow().clone().unwrap();
        ui.set_has_song(true);
        ui.set_picks_loaded(true);
        ui.set_inspector(crate::Panel::Queue);
        let row = |i: i32| crate::SongRow { title: format!("Song {i}").into(), artist: "Artist".into(), album: "Album".into(), index: i, playing: i == 0, ..Default::default() };
        ui.set_queue(slint::ModelRc::new(slint::VecModel::from((0..1_000).map(row).collect::<Vec<_>>())));
        ui.set_queue_playing(0);
        ui.show().unwrap();
        layer.window.dispatch_event(WindowEvent::Resized { size: LogicalSize::new(size.width as f32, size.height as f32) });
        let native = draw.native.clone();
        native
            .surface
            .with_context(&mut |context| {
                let mut texture = Texture::new(native.clone(), context, size).unwrap();
                // A frame as the compositor draws it: the layer when it [`paints`], over what it drew before.
                let mut frame = |retained: bool| {
                    clock.set(clock.get() + Duration::from_millis(16));
                    slint::platform::update_timers_and_animations();
                    let painted = paints(layer.asked.replace(false), &layer.window);
                    if painted {
                        context.reset(None);
                        layer.renderer.render_to_surface(texture.surface.as_mut().unwrap(), context, retained).unwrap();
                    }
                    painted
                };
                for _ in 0..30 {
                    frame(false);
                }
                let at = i_slint_core::lengths::logical_point_from_api(slint::LogicalPosition::new(1100.0, 400.0));
                let wheel = |dy: f32, phase| {
                    layer.window.dispatch_event(WindowEvent::internal(i_slint_core::input::BackendMouseEvent::Wheel {
                        position: at,
                        delta_x: 0.0,
                        delta_y: dy,
                        phase,
                        event_time: Some(i_slint_core::animations::current_tick()),
                    }))
                };
                wheel(0.0, Started);
                for _ in 0..6 {
                    frame(true);
                    wheel(-60.0, Moved);
                }
                frame(true);
                wheel(0.0, Ended);
                let mut glide = 0;
                while layer.window.has_active_animations() {
                    glide += 1;
                    assert!(frame(true), "frame {glide} of the glide was not redrawn");
                    assert!(glide < 600, "the glide never stops");
                }
                assert!(glide > 30, "a swipe glides on: {glide} frames");
                for _ in 0..10 {
                    frame(true);
                }
                let kept = read(&mut texture, size);
                let mut fresh = Texture::new(native.clone(), context, size).unwrap();
                context.reset(None);
                layer.renderer.render_to_surface(fresh.surface.as_mut().unwrap(), context, false).unwrap();
                assert!(kept == read(&mut fresh, size), "the queue is drawn where the glide stopped");
            })
            .unwrap();
        ui.hide().unwrap();
    }
}
