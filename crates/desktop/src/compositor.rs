//! A custom Slint platform on winit with OpenGL on Linux and wgpu elsewhere. Skia renders the page, the top
//! pill and the player pill into separate layers; glass.wgsl composites them: the page, the edge fades, and
//! inside each pill the page blurred (the pill's own layer lays its tint and outline over that). Pointer events
//! go to the layer under the pointer (or the one pressed in), keys to the page. Frames are drawn only when a
//! layer is dirty or animating.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::{Duration, Instant};

use slint::platform::{Key, PointerEventButton, WindowAdapter, WindowEvent};

#[cfg(any(target_os = "linux", target_os = "windows"))]
mod gl;
#[cfg(not(target_os = "linux"))]
mod wgpu_draw;
#[cfg(target_os = "windows")]
mod either;
#[cfg(target_os = "linux")]
use gl::{Draw, Gpu, LayerGpu};
#[cfg(target_os = "macos")]
use wgpu_draw::{Draw, Gpu, LayerGpu};
#[cfg(target_os = "windows")]
use either::{Draw, Gpu, LayerGpu};
use slint::{LogicalPosition, LogicalSize, PhysicalSize, PlatformError, SharedString};
use nori_host::desktop::instance::Ask;
use winit::application::ApplicationHandler;
use winit::event::{ElementState, MouseButton, MouseScrollDelta};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key as WKey, NamedKey};
use winit::window::{Window as WinitWindow, WindowAttributes, WindowId};

use crate::menu::MenuBar;

/// Layer geometry in logical pixels; must match app.slint.
const TOP_H: f32 = 48.0;
const TOP_Y: f32 = 12.0;
const TOP_RADIUS: f32 = 24.0;
const PLAYER_H: f32 = 64.0;
const PLAYER_BOTTOM: f32 = 12.0;
const PLAYER_RADIUS: f32 = 20.0;
const PILL_MAX_W: f32 = 1040.0;
/// A menu's corner (`MenuShape.radius`).
const MENU_RADIUS: f32 = 14.0;
/// The window's side margin.
const SIDE: f32 = 16.0;
/// The window's own minimize, maximize and close where the system draws none (Windows, Linux): their strip
/// at the top right, from the window's top edge to the top pill's bottom (`CaptionBar`).
const CAPTION_W: f32 = 128.0;
const CAPTION_H: f32 = TOP_Y + TOP_H;
/// What the window's buttons take at the top, kept clear on both sides of the top pill: macOS's traffic
/// lights at the left, nori's own at the right.
#[cfg(target_os = "macos")]
const CORNER: f32 = 92.0;
#[cfg(not(target_os = "macos"))]
const CORNER: f32 = CAPTION_W + 12.0;
/// Where the system gives the window no frame: the edge a press resizes it from, wider at its corners.
#[cfg(not(target_os = "macos"))]
const EDGE: f32 = 6.0;
#[cfg(not(target_os = "macos"))]
const EDGE_CORNER: f32 = 16.0;
/// The pills blur the page by this much, and the content fades into the page over this much, as Android's
/// chrome does (`BACKDROP_BLUR`, `EDGE_REACH`).
const BLUR_SIGMA: f32 = 24.0;
const EDGE_REACH: f32 = 24.0;
/// How far a fade's strip runs on past the pill's outer edge.
const FADE_PAD: f32 = 6.0;
/// What the pointer in a pill's margin is kept from the page for.
const KEEP: f32 = 8.0;

enum Wake {
    Call(Box<dyn FnOnce() + Send>),
    Quit,
    /// A later launch asked for the window (nori_host::desktop::instance).
    Show(Ask),
    /// The GPU finished the last frame it was given.
    #[cfg(not(target_os = "linux"))]
    Drawn,
}

/// A Slint window rendered into its own texture.
struct Layer {
    window: slint::Window,
    /// Its renderer and the texture it draws into, the backend's own.
    gpu: LayerGpu,
    size: Cell<PhysicalSize>,
    dirty: Cell<bool>,
    /// Weak: `Shared` owns the layers.
    shared: Weak<Shared>,
}

impl WindowAdapter for Layer {
    fn window(&self) -> &slint::Window {
        &self.window
    }

    fn size(&self) -> PhysicalSize {
        self.size.get()
    }

    fn renderer(&self) -> &dyn slint::platform::Renderer {
        self.gpu.renderer()
    }

    fn request_redraw(&self) {
        self.dirty.set(true);
        if let Some(s) = self.shared.upgrade() {
            redraw(&s);
        }
    }

    fn internal(&self, _: i_slint_core::InternalToken) -> Option<&dyn i_slint_core::window::WindowAdapterInternal> {
        Some(self)
    }
}

/// Only the layer under the pointer gets pointer events, and one leaving it goes back to the default first,
/// so the last cursor asked for is the one under the pointer.
impl i_slint_core::window::WindowAdapterInternal for Layer {
    fn set_mouse_cursor(&self, cursor: i_slint_core::cursor::MouseCursorInner) {
        use i_slint_core::cursor::MouseCursorInner;
        use i_slint_core::items::BuiltInMouseCursor as Slint;
        use winit::window::CursorIcon;
        let Some(window) = self.shared.upgrade().and_then(|s| s.window.borrow().clone()) else { return };
        let icon = match cursor {
            MouseCursorInner::BuiltIn(Slint::Pointer) => CursorIcon::Pointer,
            MouseCursorInner::BuiltIn(Slint::Text) => CursorIcon::Text,
            MouseCursorInner::BuiltIn(Slint::Grabbing) => CursorIcon::Grabbing,
            MouseCursorInner::BuiltIn(Slint::Crosshair) => CursorIcon::Crosshair,
            MouseCursorInner::BuiltIn(Slint::Move) => CursorIcon::Move,
            MouseCursorInner::BuiltIn(Slint::NsResize) => CursorIcon::NsResize,
            _ => CursorIcon::Default,
        };
        window.set_cursor(icon);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Role {
    Page,
    Top,
    Player,
    /// The window's minimize, maximize and close (`CAPTION_W`).
    Caption,
}

/// Layers in creation order, each with its role once assigned.
type Layers = RefCell<Vec<(Rc<Layer>, Cell<Option<Role>>)>>;

/// Halvings in the page's blur pyramid: its smallest level is 1/128 of the page.
const PYRAMID_LEVELS: u32 = 7;

/// State shared by the platform, the event loop and [`Compositor`] handles (main thread only).
struct Shared {
    gpu: Rc<Gpu>,
    layers: Layers,
    window: RefCell<Option<Arc<WinitWindow>>>,
    size: Cell<PhysicalSize>,
    frames: RefCell<FrameSchedule>,
    proxy: EventLoopProxy<Wake>,
    top_shown: Cell<bool>,
    player_shown: Cell<bool>,
    /// The page's colour as painted (RGB, 0 to 1): what the content fades into.
    page_colour: Cell<[f32; 3]>,
    /// The window is not on screen (minimised, covered, locked): nothing is drawn until it shows again.
    occluded: Cell<bool>,
    /// Queried each frame for the lyrics focus blur.
    focus: RefCell<Option<FocusSource>>,
    menu: MenuBar,
    /// Run as the event loop ends, however it ends: on macOS the app menu's and the Dock's Quit, and logging
    /// out, end the process from inside the loop, which never returns to the caller of `run`.
    on_exit: RefCell<Option<Box<dyn FnOnce()>>>,
    /// Run when the window is focused or the system's appearance changes: the app looks at the date and the
    /// theme again.
    on_wake: RefCell<Option<Rc<dyn Fn()>>>,
    /// The top pill's search field has the keys: they go to the pill instead of the page.
    typing: Cell<bool>,
    /// Run when a press lands off the top pill while it has the keys: the app takes them back.
    on_press_away: RefCell<Option<Rc<dyn Fn()>>>,
    /// Run when the window comes on screen (true) or leaves it (false).
    on_shown: RefCell<Option<ShownChanged>>,
    /// Run on the mouse's back (false) and forward (true) buttons.
    on_history: RefCell<Option<History>>,
    /// The window is maximized, and what is told when that changes.
    maximized: Cell<bool>,
    on_maximized: RefCell<Option<Maximized>>,
    /// Run once the main window exists on Windows, with its HWND (for SMTC and taskbar thumbnail buttons).
    #[cfg(target_os = "windows")]
    on_window: RefCell<Option<Box<dyn FnOnce(isize)>>>,
    /// The clipboard, opened with the window on Wayland and at the first copy elsewhere, and kept while the
    /// event loop runs: the text copied is served from this handle, so with no clipboard manager it would go
    /// with a handle dropped after the copy.
    clipboard: RefCell<Option<SystemClipboard>>,
}

/// On Wayland the window's own connection (arboard speaks only X11 there, which a Wayland session may not
/// have, as in the Flatpak); arboard elsewhere.
enum SystemClipboard {
    Arboard(arboard::Clipboard),
    #[cfg(target_os = "linux")]
    Wayland(smithay_clipboard::Clipboard),
}

impl SystemClipboard {
    /// The window's Wayland connection, if it has one. Opened with the window: the clipboard learns the
    /// selection only from keyboard focus it has seen.
    #[cfg(target_os = "linux")]
    fn wayland(window: &WinitWindow) -> Option<Self> {
        use winit::raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
        let RawDisplayHandle::Wayland(wayland) = window.display_handle().ok()?.as_raw() else { return None };
        // SAFETY: the display is winit's connection, open while the event loop runs; `Runner::exiting` drops
        // the clipboard before the loop closes it.
        Some(Self::Wayland(unsafe { smithay_clipboard::Clipboard::new(wayland.display.as_ptr()) }))
    }

    fn set_text(&mut self, text: String) -> Result<(), String> {
        match self {
            Self::Arboard(c) => c.set_text(text).map_err(|e| e.to_string()),
            #[cfg(target_os = "linux")]
            Self::Wayland(c) => {
                c.store(text);
                Ok(())
            }
        }
    }

    fn text(&mut self) -> Result<String, String> {
        match self {
            Self::Arboard(c) => c.get_text().map_err(|e| e.to_string()),
            #[cfg(target_os = "linux")]
            Self::Wayland(c) => c.load().map_err(|e| e.to_string()),
        }
    }
}

type FocusSource = Box<dyn Fn() -> Option<Focus>>;

struct FrameSchedule {
    next: Instant,
    interval: Duration,
    pending: bool,
    /// The GPU has not finished the last frame: the next waits for it, so the main thread never blocks on the
    /// GPU and input is handled while a slow one draws.
    in_flight: bool,
}

impl FrameSchedule {
    fn request(&mut self, now: Instant) -> bool {
        self.pending = true;
        !self.in_flight && now >= self.next
    }

    fn begin(&mut self, now: Instant) -> bool {
        if !self.request(now) { return false; }
        self.pending = false;
        self.next = now + self.interval;
        true
    }

    fn deadline(&self) -> Option<Instant> { (self.pending && !self.in_flight).then_some(self.next) }

    /// The GPU finished the frame in flight; whether another is waiting for it.
    #[cfg(not(target_os = "linux"))]
    fn drawn(&mut self) -> bool {
        self.in_flight = false;
        self.pending
    }
}

/// A page region drawn blurred except for a sharp horizontal band (logical pixels).
#[derive(Clone)]
pub struct Focus {
    pub region: [f32; 4],
    pub band_top: f32,
    pub band_h: f32,
    /// A line and the gap after it: each step further from the band blurs a point more.
    pub pitch: f32,
    /// What sits over the page there (a dialog's pane, the page's menus): left sharp and out of the blur.
    pub raised: Vec<Raised>,
}

/// A rounded rectangle drawn over the page (logical pixels).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Raised {
    pub rect: [f32; 4],
    pub radius: f32,
}

/// How many raised shapes the shaders take; more are drawn blurred.
const RAISED_MAX: usize = 4;

impl Shared {
    fn with_clipboard<R>(&self, f: impl FnOnce(&mut SystemClipboard) -> Result<R, String>) -> Result<R, String> {
        let mut held = self.clipboard.borrow_mut();
        let clipboard = match &mut *held {
            Some(c) => c,
            None => held.insert(arboard::Clipboard::new().map(SystemClipboard::Arboard).map_err(|e| e.to_string())?),
        };
        f(clipboard)
    }

    fn shown(&self, role: Role) -> bool {
        match role {
            Role::Page => true,
            Role::Top => self.top_shown.get(),
            Role::Player => self.player_shown.get(),
            Role::Caption => true,
        }
    }

    /// The lyrics focus blur to draw this frame, with the page's open menus raised over it.
    fn focus(&self) -> Option<Focus> {
        let mut focus = self.focus.borrow().as_ref().and_then(|f| f())?;
        for (layer, role) in self.layers.borrow().iter() {
            if role.get() == Some(Role::Page) {
                focus.raised.extend(popups(&layer.window));
            }
        }
        Some(focus)
    }
}

/// The app's handle to the compositor, alongside the platform Slint owns.
#[derive(Clone)]
pub struct Compositor(Rc<Shared>);

struct Platform {
    shared: Rc<Shared>,
    event_loop: RefCell<Option<EventLoop<Wake>>>,
}

impl slint::platform::Platform for Platform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        let gpu = self.shared.gpu.layer()?;
        let layer = Rc::new_cyclic(|me: &Weak<Layer>| Layer {
            window: slint::Window::new(me.clone() as Weak<dyn WindowAdapter>),
            gpu,
            size: Cell::new(PhysicalSize::new(1, 1)),
            dirty: Cell::new(true),
            shared: Rc::downgrade(&self.shared),
        });
        self.shared.layers.borrow_mut().push((layer.clone(), Cell::new(None)));
        Ok(layer)
    }

    fn run_event_loop(&self) -> Result<(), PlatformError> {
        let event_loop = self.event_loop.borrow_mut().take().ok_or_else(|| PlatformError::from("the event loop ran already"))?;
        let mut runner = Runner { shared: self.shared.clone(), draw: None, first_frame: None, pointer: LogicalPosition::new(0.0, 0.0), over: None, held: None, swallowed: false, modifiers: Default::default(), #[cfg(not(target_os = "macos"))] edge: None };
        event_loop.run_app(&mut Contained(&mut runner)).map_err(|e| PlatformError::from(e.to_string()))
    }

    fn new_event_loop_proxy(&self) -> Option<Box<dyn slint::platform::EventLoopProxy>> {
        Some(Box::new(Proxy(self.shared.proxy.clone())))
    }

    fn set_clipboard_text(&self, text: &str, clipboard: slint::platform::Clipboard) {
        if clipboard == slint::platform::Clipboard::DefaultClipboard {
            let _ = self.shared.with_clipboard(|c| c.set_text(text.to_owned()));
        }
    }

    fn clipboard_text(&self, clipboard: slint::platform::Clipboard) -> Option<String> {
        if clipboard != slint::platform::Clipboard::DefaultClipboard {
            return None;
        }
        self.shared.with_clipboard(SystemClipboard::text).ok()
    }
}

struct Proxy(EventLoopProxy<Wake>);

impl slint::platform::EventLoopProxy for Proxy {
    fn quit_event_loop(&self) -> Result<(), slint::EventLoopError> {
        self.0.send_event(Wake::Quit).map_err(|_| slint::EventLoopError::EventLoopTerminated)
    }

    fn invoke_from_event_loop(&self, event: Box<dyn FnOnce() + Send>) -> Result<(), slint::EventLoopError> {
        self.0.send_event(Wake::Call(event)).map_err(|_| slint::EventLoopError::EventLoopTerminated)
    }
}

/// Installs the platform. Must run before any Slint window is created.
pub fn install() -> Result<Compositor, String> {
    let event_loop = EventLoop::<Wake>::with_user_event().build().map_err(|e| format!("the event loop: {e}"))?;
    let gpu = Gpu::new()?;
    let shared = Rc::new(Shared {
        gpu: Rc::new(gpu),
        layers: RefCell::new(Vec::new()),
        window: RefCell::new(None),
        size: Cell::new(PhysicalSize::new(1280, 820)),
        frames: RefCell::new(FrameSchedule { next: Instant::now(), interval: Duration::ZERO, pending: false, in_flight: false }),
        proxy: event_loop.create_proxy(),
        top_shown: Cell::new(false),
        player_shown: Cell::new(false),
        page_colour: Cell::new([0.0; 3]),
        occluded: Cell::new(false),
        focus: RefCell::new(None),
        menu: MenuBar::default(),
        on_exit: RefCell::new(None),
        on_wake: RefCell::new(None),
        typing: Cell::new(false),
        on_press_away: RefCell::new(None),
        on_shown: RefCell::new(None),
        on_history: RefCell::new(None),
        maximized: Cell::new(false),
        on_maximized: RefCell::new(None),
        #[cfg(target_os = "windows")]
        on_window: RefCell::new(None),
        clipboard: RefCell::new(None),
    });
    slint::platform::set_platform(Box::new(Platform { shared: shared.clone(), event_loop: RefCell::new(Some(event_loop)) })).map_err(|e| format!("the platform: {e}"))?;
    Ok(Compositor(shared))
}

impl Compositor {
    /// Runs `f` once the main window exists on Windows, with its HWND.
    #[cfg(target_os = "windows")]
    pub fn on_window(&self, f: impl FnOnce(isize) + 'static) {
        *self.0.on_window.borrow_mut() = Some(Box::new(f));
    }

    /// Shows the window for each later launch's ask, from any thread: un-minimized, raised and focused.
    pub fn shower(&self) -> impl Fn(Ask) + Send + 'static {
        let proxy = self.0.proxy.clone();
        move |ask| {
            let _ = proxy.send_event(Wake::Show(ask));
        }
    }

    /// Puts `text` on the system clipboard, where it stays after the call.
    pub fn copy(&self, text: String) -> Result<(), String> {
        self.0.with_clipboard(|c| c.set_text(text))
    }

    /// Uploads a decoded cover once: the GPU keeps it, with no copy in memory. Pixels that are not
    /// `width` × `height` RGBA, or nothing, give no picture.
    pub fn picture(&self, pixels: &[u8], width: u32, height: u32) -> slint::Image {
        if width == 0 || height == 0 || (width as usize).checked_mul(height as usize).and_then(|n| n.checked_mul(4)) != Some(pixels.len()) {
            nori_core::alog::info(&format!("compositor: a {width}×{height} picture of {} bytes is not drawn", pixels.len()));
            return slint::Image::default();
        }
        self.0.gpu.picture(pixels, width, height)
    }

    /// Four covers as one square; `None` while it is made (OpenGL), and [`Self::on_mosaics_ready`] says when.
    pub fn mosaic(&self, images: &[slint::Image]) -> Option<slint::Image> {
        self.0.gpu.mosaic(images)
    }

    #[cfg(any(target_os = "linux", target_os = "windows"))]
    pub fn on_mosaics_ready(&self, callback: impl Fn() + 'static) { self.0.gpu.on_mosaics_ready(callback); }

    /// Assigns each Slint window its layer role; `caption` where the window draws its own buttons.
    pub fn roles(&self, page: &slint::Window, top: &slint::Window, player: &slint::Window, caption: Option<&slint::Window>) {
        let s = &self.0;
        for (layer, role) in s.layers.borrow().iter() {
            let w = &layer.window as *const slint::Window;
            if std::ptr::eq(w, page) {
                role.set(Some(Role::Page));
            } else if std::ptr::eq(w, top) {
                role.set(Some(Role::Top));
            } else if std::ptr::eq(w, player) {
                role.set(Some(Role::Player));
            } else if caption.is_some_and(|c| std::ptr::eq(w, c)) {
                role.set(Some(Role::Caption));
            }
        }
        s.top_shown.set(true);
        s.player_shown.set(true);
        relayout(s);
    }

    /// The page's colour as it is painted now (ARGB), which the content under the pills fades into.
    pub fn set_page_colour(&self, argb: u32) {
        let [_, r, g, b] = argb.to_be_bytes();
        let colour = [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0];
        if self.0.page_colour.replace(colour) != colour {
            redraw(&self.0);
        }
    }


    pub fn set_focus_source(&self, f: impl Fn() -> Option<Focus> + 'static) {
        *self.0.focus.borrow_mut() = Some(Box::new(f));
    }

    /// The pills' x and width (logical pixels), top then player, for the page's popovers.
    pub fn pills(&self) -> ((f32, f32), (f32, f32)) {
        let size = self.0.window.borrow().as_ref().map_or(LogicalSize::new(1280.0, 820.0), |w| {
            let l = w.inner_size().to_logical::<f32>(w.scale_factor());
            LogicalSize::new(l.width, l.height)
        });
        let (top, player) = (pill_rect(Role::Top, size), pill_rect(Role::Player, size));
        ((top.x, top.w), (player.x, player.w))
    }

    /// Shows or hides the two pills over the page.
    pub fn show_pills(&self, top: bool, player: bool) {
        let s = &self.0;
        if s.top_shown.get() != top || s.player_shown.get() != player {
            s.top_shown.set(top);
            s.player_shown.set(player);
            redraw(s);
        }
    }

    /// Starts a window drag, as from a titlebar.
    pub fn drag_window(&self) {
        if let Some(w) = self.0.window.borrow().as_ref() {
            let _ = w.drag_window();
        }
    }

    /// Toggles maximized, as a titlebar double click does.
    pub fn zoom_window(&self) {
        if let Some(w) = self.0.window.borrow().as_ref() {
            w.set_maximized(!w.is_maximized());
        }
    }

    pub fn minimize_window(&self) {
        // Out of the cell: minimizing may hand events back to the runner before it returns.
        let window = self.0.window.borrow().clone();
        if let Some(w) = window {
            w.set_minimized(true);
        }
    }

    /// Closes the window, as the system's close does.
    pub fn close_window(&self) {
        let _ = self.0.proxy.send_event(Wake::Quit);
    }

    /// Runs `f` with whether the window is maximized, now and as that changes.
    pub fn on_maximized(&self, f: impl Fn(bool) + 'static) {
        f(self.0.maximized.get());
        *self.0.on_maximized.borrow_mut() = Some(Rc::new(f));
    }

    pub fn menu(&self) -> &MenuBar {
        &self.0.menu
    }

    /// Whether the system is dark (dark where it cannot say).
    pub fn system_dark(&self) -> bool {
        self.0.window.borrow().as_ref().and_then(|w| w.theme()).is_none_or(|t| t == winit::window::Theme::Dark)
    }

    pub fn on_wake(&self, f: impl Fn() + 'static) {
        *self.0.on_wake.borrow_mut() = Some(Rc::new(f));
    }

    pub fn on_exit(&self, f: impl FnOnce() + 'static) {
        *self.0.on_exit.borrow_mut() = Some(Box::new(f));
    }

    /// Keys go to the top pill while `on` (its search field is typed in), else to the page.
    pub fn set_typing(&self, on: bool) {
        self.0.typing.set(on);
    }

    pub fn on_press_away(&self, f: impl Fn() + 'static) {
        *self.0.on_press_away.borrow_mut() = Some(Rc::new(f));
    }

    pub fn on_shown(&self, f: impl Fn(bool) + 'static) {
        *self.0.on_shown.borrow_mut() = Some(Rc::new(f));
    }

    pub fn on_history(&self, f: impl Fn(bool) + 'static) {
        *self.0.on_history.borrow_mut() = Some(Rc::new(f));
    }

    /// Closes every open menu, in any layer.
    pub fn close_menus(&self) {
        close_menus(&self.0, None);
    }
}

/// Closes the menus open in every layer but `kept`'s; whether there were any. A menu closes on a press
/// outside it only within its own layer, so a press on another layer closes it here.
fn close_menus(s: &Shared, kept: Option<Role>) -> bool {
    let mut closed = false;
    for (layer, role) in s.layers.borrow().iter() {
        let window = i_slint_core::window::WindowInner::from_pub(&layer.window);
        if role.get() != kept && !window.active_popups().is_empty() {
            window.close_all_popups();
            closed = true;
        }
    }
    closed
}

type ShownChanged = Rc<dyn Fn(bool)>;
/// Called with true for forward, false for back.
type History = Rc<dyn Fn(bool)>;

/// Told whether the window is maximized.
type Maximized = Rc<dyn Fn(bool)>;

/// Notes whether the window is off screen, telling `on_shown` when that changes.
fn set_occluded(s: &Shared, occluded: bool) {
    if s.occluded.replace(occluded) == occluded {
        return;
    }
    let f = s.on_shown.borrow().clone();
    if let Some(f) = f { f(!occluded); }
}

fn wake(s: &Shared) {
    let f = s.on_wake.borrow().clone();
    if let Some(f) = f {
        f();
    }
}

fn redraw(s: &Shared) {
    if s.occluded.get() {
        return;
    }
    if !s.frames.borrow_mut().request(Instant::now()) { return; }
    if let Some(w) = s.window.borrow().as_ref() {
        w.request_redraw();
    }
}

/// A rect in the window, logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Rect {
    fn scaled(self, scale: f32) -> [f32; 4] {
        [self.x * scale, self.y * scale, self.w * scale, self.h * scale]
    }
}

/// A pill's rect: as wide as the page beside the panel allows up to [`PILL_MAX_W`], centred on that page.
/// The top pill keeps clear of the window's buttons on both sides.
fn pill_rect(role: Role, window: LogicalSize) -> Rect {
    let page = window.width;
    let (side, h, y) = match role {
        Role::Top => (CORNER, TOP_H, TOP_Y),
        _ => (SIDE, PLAYER_H, window.height - PLAYER_H - PLAYER_BOTTOM),
    };
    let w = (page - 2.0 * side).clamp(200.0, PILL_MAX_W);
    Rect { x: (page - w) / 2.0, y, w, h }
}

fn caption_rect(window: LogicalSize) -> Rect {
    Rect { x: window.width - CAPTION_W, y: 0.0, w: CAPTION_W, h: CAPTION_H }
}

/// The edge of a window of size `window` that a press at `at` resizes it from.
#[cfg(not(target_os = "macos"))]
fn edge_at(at: LogicalPosition, window: LogicalSize) -> Option<winit::window::ResizeDirection> {
    use winit::window::ResizeDirection::*;
    let (left, right, top, bottom) = (at.x, window.width - at.x, at.y, window.height - at.y);
    let on = |d: f32| d < EDGE;
    let near = |d: f32| d < EDGE_CORNER;
    let west = on(left) || (near(left) && (on(top) || on(bottom)));
    let east = on(right) || (near(right) && (on(top) || on(bottom)));
    let north = on(top) || (near(top) && (on(left) || on(right)));
    let south = on(bottom) || (near(bottom) && (on(left) || on(right)));
    Some(match (west, east, north, south) {
        (true, _, true, _) => NorthWest,
        (_, true, true, _) => NorthEast,
        (true, _, _, true) => SouthWest,
        (_, true, _, true) => SouthEast,
        (true, ..) => West,
        (_, true, ..) => East,
        (_, _, true, _) => North,
        (.., true) => South,
        _ => return None,
    })
}

#[cfg(not(target_os = "macos"))]
fn resize_cursor(edge: winit::window::ResizeDirection) -> winit::window::CursorIcon {
    use winit::window::{CursorIcon, ResizeDirection::*};
    match edge {
        West | East => CursorIcon::EwResize,
        North | South => CursorIcon::NsResize,
        NorthWest | SouthEast => CursorIcon::NwseResize,
        NorthEast | SouthWest => CursorIcon::NeswResize,
    }
}

fn pill_radius(role: Role) -> f32 {
    if role == Role::Top { TOP_RADIUS } else { PLAYER_RADIUS }
}

/// The fade under a pill: its strip across the window's width (from the window's edge to `reach` past the
/// pill's outer side), where in the ramp the pill begins, and whether the ramp is opaque at the top.
struct Fade {
    strip: Rect,
    at: f32,
    top: bool,
}

fn fade_of(role: Role, window: LogicalSize) -> Fade {
    let pill = pill_rect(role, window);
    let top = role == Role::Top;
    let strip = if top { pill.y + pill.h + FADE_PAD } else { window.height - pill.y + FADE_PAD };
    let h = strip + EDGE_REACH;
    Fade { strip: Rect { x: 0.0, y: if top { 0.0 } else { window.height - h }, w: window.width, h }, at: EDGE_REACH / h, top }
}

/// The pyramid level that blurs by [`BLUR_SIGMA`] logical pixels: level k blurs about 0.6 * 2^k pixels.
fn blur_level(scale: f32) -> f32 {
    (BLUR_SIGMA * scale / 0.6).log2()
}

/// A layer's rect in the window, logical pixels.
fn place(role: Role, window: LogicalSize) -> (LogicalPosition, LogicalSize) {
    let r = match role {
        Role::Page => return (LogicalPosition::new(0.0, 0.0), window),
        Role::Caption => caption_rect(window),
        _ => pill_rect(role, window),
    };
    (LogicalPosition::new(r.x, r.y), LogicalSize::new(r.w, r.h))
}

/// Resizes every layer to the current window size.
fn relayout(s: &Shared) {
    layout_layers(s);
    redraw(s);
}

fn layout_layers(s: &Shared) {
    let Some(win) = s.window.borrow().clone() else { return };
    let scale = win.scale_factor() as f32;
    let phys = s.size.get();
    let logical = LogicalSize::new(phys.width as f32 / scale, phys.height as f32 / scale);
    for (layer, role) in s.layers.borrow().iter() {
        let Some(role) = role.get() else { continue };
        fit_layer(layer, place(role, logical).1, scale);
    }
}

/// Gives a layer its logical size at `scale`. Slint keeps a window's logical size across a scale change, so a
/// changed scale needs the size again even when the physical size is the same.
fn fit_layer(layer: &Layer, size: LogicalSize, scale: f32) {
    let px = PhysicalSize::new((size.width * scale).round().max(1.0) as u32, (size.height * scale).round().max(1.0) as u32);
    let rescaled = layer.window.scale_factor() != scale;
    if rescaled {
        layer.window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: scale });
    }
    if rescaled || layer.size.get() != px {
        layer.size.set(px);
        layer.window.dispatch_event(WindowEvent::Resized { size });
        layer.dirty.set(true);
    }
}

struct Runner {
    shared: Rc<Shared>,
    draw: Option<Draw>,
    /// The GPU's step ([`nori_core::recovery`]) from making the window's surface until its first frame
    /// is drawn: a driver that crashes there is passed over on the next run.
    first_frame: Option<nori_core::recovery::Running>,
    pointer: LogicalPosition,
    /// Layer under the pointer, and the layer a button was pressed in (captures until release).
    over: Option<Role>,
    held: Option<Role>,
    /// A press that closed another layer's menus, or that resizes the window: it and its release go nowhere.
    swallowed: bool,
    modifiers: winit::keyboard::ModifiersState,
    /// The window's edge under the pointer, which a press resizes it from.
    #[cfg(not(target_os = "macos"))]
    edge: Option<winit::window::ResizeDirection>,
}

impl Runner {
    fn layer(&self, role: Role) -> Option<Rc<Layer>> {
        self.shared.layers.borrow().iter().find(|(_, r)| r.get() == Some(role)).map(|(l, _)| l.clone())
    }

    fn logical_window(&self) -> Option<LogicalSize> {
        let w = self.shared.window.borrow().clone()?;
        let scale = w.scale_factor() as f32;
        let p = self.shared.size.get();
        Some(LogicalSize::new(p.width as f32 / scale, p.height as f32 / scale))
    }

    fn under(&self, at: LogicalPosition) -> Role {
        let Some(win) = self.logical_window() else { return Role::Page };
        let caption = caption_rect(win);
        if self.layer(Role::Caption).is_some() && at.x >= caption.x && at.y < caption.y + caption.h {
            return Role::Caption;
        }
        // A pill takes the pointer over its margin too, so a click beside it opens nothing under it.
        for role in [Role::Player, Role::Top] {
            if !self.shared.shown(role) || self.layer(role).is_none() {
                continue;
            }
            let r = pill_rect(role, win);
            let (top, bottom) = if role == Role::Top { (0.0, r.y + r.h + KEEP) } else { (r.y - KEEP, win.height) };
            if at.x >= r.x - KEEP && at.x < r.x + r.w + KEEP && at.y >= top && at.y < bottom {
                return role;
            }
        }
        Role::Page
    }

    /// Takes the pointer over an edge the window is resized from, giving it back to the layers off it.
    /// Returns whether the edge has it.
    #[cfg(not(target_os = "macos"))]
    fn over_edge(&mut self) -> bool {
        let Some(window) = self.shared.window.borrow().clone() else { return false };
        let resizable = !window.is_maximized() && window.fullscreen().is_none();
        let edge = self.logical_window().filter(|_| resizable && self.held.is_none()).and_then(|win| edge_at(self.pointer, win));
        if edge != self.edge {
            match edge {
                Some(e) => {
                    if let Some(old) = self.over.take().and_then(|r| self.layer(r)) {
                        old.window.dispatch_event(WindowEvent::PointerExited);
                    }
                    window.set_cursor(resize_cursor(e));
                }
                None => window.set_cursor(winit::window::CursorIcon::Default),
            }
            self.edge = edge;
        }
        edge.is_some()
    }

    fn local(&self, role: Role, at: LogicalPosition) -> LogicalPosition {
        let Some(win) = self.logical_window() else { return at };
        let (o, _) = place(role, win);
        LogicalPosition::new(at.x - o.x, at.y - o.y)
    }

    fn pointer(&mut self, event: impl Fn(LogicalPosition) -> WindowEvent) {
        let to = self.held.unwrap_or_else(|| self.under(self.pointer));
        if self.over != Some(to) {
            if let Some(old) = self.over.and_then(|r| self.layer(r)) {
                old.window.dispatch_event(WindowEvent::PointerExited);
            }
            self.over = Some(to);
        }
        if let Some(l) = self.layer(to) {
            l.window.dispatch_event(event(self.local(to, self.pointer)));
        }
    }

    /// The layer keys go to: the top pill while its field is typed in, else the page.
    fn keys(&self) -> Option<Rc<Layer>> {
        let role = if self.shared.typing.get() && self.shared.shown(Role::Top) { Role::Top } else { Role::Page };
        self.layer(role)
    }

    fn key(&self, event: &winit::event::KeyEvent) {
        let Some(to) = self.keys() else { return };
        let Some(text) = key_text(event) else { return };
        let e = match (event.state, event.repeat) {
            (ElementState::Pressed, false) => WindowEvent::KeyPressed { text },
            (ElementState::Pressed, true) => WindowEvent::KeyPressRepeated { text },
            (ElementState::Released, _) => WindowEvent::KeyReleased { text },
        };
        to.window.dispatch_event(e);
    }

    fn animating(&self) -> bool {
        self.shared.layers.borrow().iter().any(|(l, r)| r.get().is_some_and(|r| self.shared.shown(r)) && (l.window.has_active_animations() || l.dirty.get()))
    }
}

fn wheel_event(position: LogicalPosition, dx: f32, dy: f32, phase: winit::event::TouchPhase) -> WindowEvent {
    use i_slint_core::input::{BackendMouseEvent, TouchPhase};
    let phase = match phase {
        winit::event::TouchPhase::Started => TouchPhase::Started,
        winit::event::TouchPhase::Moved => TouchPhase::Moved,
        winit::event::TouchPhase::Ended => TouchPhase::Ended,
        winit::event::TouchPhase::Cancelled => TouchPhase::Cancelled,
    };
    WindowEvent::internal(BackendMouseEvent::Wheel {
        position: i_slint_core::lengths::logical_point_from_api(position), delta_x: dx, delta_y: dy, phase,
    })
}

/// Maps a winit key to Slint's key text. On macOS, Command maps to Control and Control to Meta, as in
/// Slint's own macOS backend.
fn key_text(event: &winit::event::KeyEvent) -> Option<SharedString> {
    let mac = cfg!(target_os = "macos");
    let named = |k: Key| Some(SharedString::from(k));
    match &event.logical_key {
        WKey::Named(n) => match n {
            NamedKey::Enter => named(Key::Return),
            NamedKey::Tab => named(Key::Tab),
            NamedKey::Backspace => named(Key::Backspace),
            NamedKey::Delete => named(Key::Delete),
            NamedKey::Escape => named(Key::Escape),
            NamedKey::ArrowLeft => named(Key::LeftArrow),
            NamedKey::ArrowRight => named(Key::RightArrow),
            NamedKey::ArrowUp => named(Key::UpArrow),
            NamedKey::ArrowDown => named(Key::DownArrow),
            NamedKey::Home => named(Key::Home),
            NamedKey::End => named(Key::End),
            NamedKey::PageUp => named(Key::PageUp),
            NamedKey::PageDown => named(Key::PageDown),
            NamedKey::Space => Some(" ".into()),
            NamedKey::Shift => named(Key::Shift),
            NamedKey::Alt => named(Key::Alt),
            NamedKey::Control => named(if mac { Key::Meta } else { Key::Control }),
            NamedKey::Super | NamedKey::Meta => named(if mac { Key::Control } else { Key::Meta }),
            _ => None,
        },
        WKey::Character(c) => Some(event.text.as_ref().filter(|t| !t.is_empty() && !t.chars().any(char::is_control)).map_or_else(|| c.as_str().into(), |t| t.as_str().into())),
        _ => None,
    }
}

/// The smallest window, logical px.
const MIN_SIZE: (f64, f64) = (860.0, 560.0);

/// The window's first size, logical px: 1280 by 820, made smaller to fit a smaller screen (`screen`, where
/// the system says) with room for its taskbar and the window's frame, never under [`MIN_SIZE`].
fn first_size(screen: Option<(f64, f64)>) -> (f64, f64) {
    let (width, height) = screen.map_or((f64::MAX, f64::MAX), |(w, h)| (w * 0.92, h * 0.85));
    (width.min(1280.0).max(MIN_SIZE.0), height.min(820.0).max(MIN_SIZE.1))
}

/// The runner with every event's work kept from ending the app: a panic, already in the crash log by
/// the panic hook, loses that event and the window goes on.
struct Contained<'a>(&'a mut Runner);

fn contained(work: impl FnOnce()) {
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).is_err() {
        nori_core::alog::info("the window went on after a panic");
    }
}

impl ApplicationHandler<Wake> for Contained<'_> {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        contained(|| self.0.resumed(el));
    }

    fn exiting(&mut self, el: &ActiveEventLoop) {
        contained(|| self.0.exiting(el));
    }

    fn user_event(&mut self, el: &ActiveEventLoop, event: Wake) {
        contained(|| self.0.user_event(el, event));
    }

    fn window_event(&mut self, el: &ActiveEventLoop, id: WindowId, event: winit::event::WindowEvent) {
        contained(|| self.0.window_event(el, id, event));
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        contained(|| self.0.about_to_wait(el));
    }
}

impl ApplicationHandler<Wake> for Runner {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.shared.window.borrow().is_some() {
            return;
        }
        let screen = el.primary_monitor().map(|m| m.size().to_logical::<f64>(m.scale_factor()));
        let (width, height) = first_size(screen.map(|s| (s.width, s.height)));
        let attrs = WindowAttributes::default().with_title("nori").with_inner_size(winit::dpi::LogicalSize::new(width, height)).with_min_inner_size(winit::dpi::LogicalSize::new(MIN_SIZE.0, MIN_SIZE.1))
            .with_window_icon(crate::icon::rgba().and_then(|px| winit::window::Icon::from_rgba(px, crate::icon::SIDE, crate::icon::SIDE).ok()));
        #[cfg(all(feature = "test-control", target_os = "linux"))]
        let attrs = if std::env::var_os("NORI_TEST_OFFSCREEN").is_some() {
            use winit::platform::x11::WindowAttributesExtX11;
            attrs.with_override_redirect(true).with_position(winit::dpi::PhysicalPosition::new(-4096, -4096)).with_active(false)
        } else {
            attrs
        };
        #[cfg(target_os = "linux")]
        // X11's class and Wayland's app id alike (winit keeps one name for both).
        let attrs = winit::platform::x11::WindowAttributesExtX11::with_name(attrs, crate::APP_ID, "nori");
        #[cfg(target_os = "linux")]
        let attrs = match gl::window_attributes(el, attrs) {
            Ok(attrs) => attrs,
            Err(e) => { nori_core::alog::info(&format!("no window visual: {e}")); el.exit(); return; }
        };
        #[cfg(target_os = "macos")]
        let attrs = {
            use winit::platform::macos::WindowAttributesExtMacOS;
            attrs.with_titlebar_transparent(true).with_fullsize_content_view(true).with_title_hidden(true)
        };
        // The page runs to the top edge; nori draws the buttons (`CaptionBar`) and the edges resize the window.
        #[cfg(not(target_os = "macos"))]
        let attrs = attrs.with_decorations(false);
        // The system's shadow, and Aero Snap from the styles winit keeps.
        #[cfg(target_os = "windows")]
        let attrs = winit::platform::windows::WindowAttributesExtWindows::with_undecorated_shadow(attrs, true);
        let window = match el.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                nori_core::alog::info(&format!("no window: {e}"));
                el.exit();
                return;
            }
        };
        self.first_frame = self.shared.gpu.step().and_then(nori_core::recovery::step);
        match Draw::new(&self.shared.gpu, window.clone(), &self.shared.proxy) {
            Ok(d) => self.draw = Some(d),
            Err(e) => {
                nori_core::alog::info(&format!("the window cannot be drawn: {e}"));
                el.exit();
                return;
            }
        }
        #[cfg(target_os = "macos")]
        unified_toolbar(&window);
        #[cfg(target_os = "windows")]
        if let Some(f) = self.shared.on_window.borrow_mut().take() {
            use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
            if let Ok(h) = window.window_handle() {
                if let RawWindowHandle::Win32(w) = h.as_raw() {
                    f(w.hwnd.get());
                }
            }
        }
        #[cfg(target_os = "linux")]
        {
            let refresh = window.current_monitor().and_then(|m| m.refresh_rate_millihertz()).filter(|rate| *rate > 0).unwrap_or(60_000);
            self.shared.frames.borrow_mut().interval = Duration::from_secs_f64(1000.0 / refresh as f64);
            *self.shared.clipboard.borrow_mut() = SystemClipboard::wayland(&window);
        }
        let size = window.inner_size();
        self.shared.size.set(PhysicalSize::new(size.width, size.height));
        *self.shared.window.borrow_mut() = Some(window);
        relayout(&self.shared);
        self.shared.menu.install();
        wake(&self.shared);
    }

    fn exiting(&mut self, _: &ActiveEventLoop) {
        self.shared.clipboard.borrow_mut().take();
        let f = self.shared.on_exit.borrow_mut().take();
        if let Some(f) = f {
            f();
        }
    }

    fn user_event(&mut self, el: &ActiveEventLoop, event: Wake) {
        match event {
            Wake::Call(f) => f(),
            Wake::Quit => el.exit(),
            #[cfg(not(target_os = "linux"))]
            Wake::Drawn => {
                if self.shared.frames.borrow_mut().drawn() {
                    redraw(&self.shared);
                }
            }
            Wake::Show(ask) => {
                // Out of the cell: restoring a window may hand events back to this runner before it returns.
                let window = self.shared.window.borrow().clone();
                if let Some(w) = window {
                    w.set_visible(true);
                    w.set_minimized(false);
                    w.focus_window();
                    // Wayland lets no window raise itself: there the system marks it as asking for attention.
                    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
                    if matches!(w.window_handle().map(|h| h.as_raw()), Ok(RawWindowHandle::Wayland(_))) {
                        w.request_user_attention(Some(winit::window::UserAttentionType::Informational));
                    }
                }
                ask.answer();
            }
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, event: winit::event::WindowEvent) {
        use winit::event::WindowEvent as E;
        match event {
            E::CloseRequested => el.exit(),
            E::Occluded(o) => {
                set_occluded(&self.shared, o);
                redraw(&self.shared);
            }
            E::Resized(size) => {
                self.shared.size.set(PhysicalSize::new(size.width, size.height));
                let maximized = self.shared.window.borrow().as_ref().is_some_and(|w| w.is_maximized());
                if self.shared.maximized.replace(maximized) != maximized {
                    let told = self.shared.on_maximized.borrow().clone();
                    if let Some(f) = told { f(maximized); }
                }
                redraw(&self.shared);
            }
            // The size that goes with the new scale comes after, in Resized: the next frame lays the layers out.
            E::ScaleFactorChanged { .. } => redraw(&self.shared),
            E::Focused(on) => {
                for role in [Role::Page, Role::Top] {
                    if let Some(l) = self.layer(role) {
                        l.window.dispatch_event(WindowEvent::WindowActiveChanged(on));
                    }
                }
                if on {
                    wake(&self.shared);
                }
            }
            E::ThemeChanged(_) => wake(&self.shared),
            E::CursorMoved { position, .. } => {
                let scale = self.shared.window.borrow().as_ref().map_or(1.0, |w| w.scale_factor());
                let p = position.to_logical::<f32>(scale);
                self.pointer = LogicalPosition::new(p.x, p.y);
                #[cfg(not(target_os = "macos"))]
                if self.over_edge() {
                    return;
                }
                self.pointer(|position| WindowEvent::PointerMoved { position });
            }
            E::CursorLeft { .. } => {
                if let Some(old) = self.over.take().and_then(|r| self.layer(r)) {
                    old.window.dispatch_event(WindowEvent::PointerExited);
                }
            }
            E::MouseInput { state: ElementState::Pressed, button: button @ (MouseButton::Back | MouseButton::Forward), .. } => {
                let history = self.shared.on_history.borrow().clone();
                if let Some(f) = history { f(button == MouseButton::Forward); }
            }
            E::MouseInput { state, button, .. } => {
                let button = match button {
                    MouseButton::Left => PointerEventButton::Left,
                    MouseButton::Right => PointerEventButton::Right,
                    MouseButton::Middle => PointerEventButton::Middle,
                    _ => PointerEventButton::Other,
                };
                match state {
                    ElementState::Pressed => {
                        #[cfg(not(target_os = "macos"))]
                        if let (Some(edge), PointerEventButton::Left) = (self.edge, button) {
                            if let Some(w) = self.shared.window.borrow().as_ref() {
                                let _ = w.drag_resize_window(edge);
                            }
                            self.swallowed = true;
                            return;
                        }
                        let on = self.under(self.pointer);
                        if close_menus(&self.shared, Some(on)) {
                            self.swallowed = true;
                            return;
                        }
                        if on != Role::Top && self.shared.typing.get() {
                            let away = self.shared.on_press_away.borrow().clone();
                            if let Some(f) = away { f(); }
                        }
                        self.held = Some(on);
                        self.pointer(|position| WindowEvent::PointerPressed { position, button });
                    }
                    ElementState::Released if std::mem::take(&mut self.swallowed) => {}
                    ElementState::Released => {
                        self.pointer(|position| WindowEvent::PointerReleased { position, button });
                        self.held = None;
                    }
                }
            }
            E::MouseWheel { delta, phase, .. } => {
                let scale = self.shared.window.borrow().as_ref().map_or(1.0, |w| w.scale_factor()) as f32;
                let (dx, dy) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (x * 60.0, y * 60.0),
                    MouseScrollDelta::PixelDelta(p) => (p.x as f32 / scale, p.y as f32 / scale),
                };
                self.pointer(|position| wheel_event(position, dx, dy, phase));
            }
            E::ModifiersChanged(m) => self.modifiers = m.state(),
            E::KeyboardInput { event, .. } => self.key(&event),
            E::Ime(winit::event::Ime::Commit(text)) => {
                if let Some(to) = self.keys() {
                    to.window.dispatch_event(WindowEvent::KeyPressed { text: text.as_str().into() });
                    to.window.dispatch_event(WindowEvent::KeyReleased { text: text.as_str().into() });
                }
            }
            E::RedrawRequested => {
                if !self.shared.frames.borrow_mut().begin(Instant::now()) { return; }
                slint::platform::update_timers_and_animations();
                if self.shared.occluded.get() {
                    return;
                }
                let size = self.shared.size.get();
                if let Some(d) = &mut self.draw {
                    if d.size() != PhysicalSize::new(size.width.max(1), size.height.max(1)) {
                        d.resize(size.width, size.height);
                    }
                }
                // Every frame, not only on a new physical size: macOS sends a scale change queued, so the window
                // can be at another scale by the time its events come, and two quick changes end at the size the
                // surface already has while the layers were last laid out for the size in between.
                layout_layers(&self.shared);
                let win = self.logical_window();
                if let (Some(d), Some(win)) = (&mut self.draw, win) {
                    match d.frame(&self.shared, win) {
                        Ok(()) => self.first_frame = None,
                        Err(e) => nori_core::alog::info(&format!("the window was not drawn: {e}")),
                    }
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        slint::platform::update_timers_and_animations();
        self.shared.menu.poll();
        if self.animating() {
            redraw(&self.shared);
        }
        let now = Instant::now();
        let frame = (!self.shared.occluded.get()).then(|| self.shared.frames.borrow().deadline()).flatten();
        if frame.is_some_and(|at| at <= now) { redraw(&self.shared); }
        let timer = slint::platform::duration_until_next_timer_update().map(|d| now + d.min(Duration::from_secs(60)));
        let next = timer.into_iter().chain(frame.filter(|at| *at > now)).min();
        el.set_control_flow(match next {
            Some(at) => ControlFlow::WaitUntil(at),
            None => ControlFlow::Wait,
        });
    }
}

/// The bytes of glass.wgsl's uniforms: six vec4s, then the raised shapes.
type Uniforms = [u8; 96 + 16 * (RAISED_MAX + 1)];

/// Uniforms as glass.wgsl lays them out, with nothing raised.
fn uniforms(rect: [f32; 4], view: [f32; 4], shape: [f32; 4], face: [f32; 4], light: [f32; 4], mut gather: [f32; 4]) -> Uniforms {
    gather[2] = PYRAMID_LEVELS as f32;
    let mut bytes = [0; size_of::<Uniforms>()];
    for (out, value) in bytes.as_chunks_mut::<4>().0.iter_mut().zip([rect, view, shape, face, light, gather].iter().flatten()) {
        out.copy_from_slice(&value.to_ne_bytes());
    }
    bytes
}

/// Where a window's menus are open (each fills its popup with a menu's corners).
fn popups(window: &slint::Window) -> Vec<Raised> {
    i_slint_core::window::WindowInner::from_pub(window).active_popups().iter().filter_map(|p| {
        let i_slint_core::window::PopupWindowLocation::ChildWindow(at) = p.location else { return None };
        let size = i_slint_core::item_tree::ItemRc::new_root(p.component.clone()).geometry().size;
        Some(Raised { rect: [at.x, at.y, size.width, size.height], radius: MENU_RADIUS })
    }).collect()
}

/// `u` with the raised shapes (logical pixels) at `scale`, as glass.wgsl lays them out after the six vec4s.
fn with_raised(mut u: Uniforms, raised: &[Raised], scale: f32) -> Uniforms {
    let mut values = [0.0f32; 4 * RAISED_MAX + 4];
    for (i, r) in raised.iter().take(RAISED_MAX).enumerate() {
        for (k, v) in r.rect.iter().enumerate() {
            values[4 * i + k] = v * scale;
        }
        values[4 * RAISED_MAX + i] = r.radius * scale;
    }
    for (out, value) in u[96..].as_chunks_mut::<4>().0.iter_mut().zip(values) {
        out.copy_from_slice(&value.to_ne_bytes());
    }
    u
}

/// Adds an empty unified toolbar so the traffic lights sit lower, level with the page's toolbar.
#[cfg(target_os = "macos")]
fn unified_toolbar(window: &WinitWindow) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSToolbar, NSView, NSWindowToolbarStyle};
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Some(mtm) = MainThreadMarker::new() else { return };
    let Ok(handle) = window.window_handle() else { return };
    let RawWindowHandle::AppKit(h) = handle.as_raw() else { return };
    // SAFETY: winit's AppKit handle is the content view, alive as long as the window.
    let view: &NSView = unsafe { h.ns_view.cast().as_ref() };
    let Some(ns) = view.window() else { return };
    let toolbar = NSToolbar::new(mtm);
    ns.setToolbar(Some(&toolbar));
    ns.setToolbarStyle(NSWindowToolbarStyle::Unified);
    // The toolbar's height would drag the window from any press that moves a pixel, the top pill's
    // included; the page's title strip drags it instead (`TitleStrip`, through `drag_window`).
    extern "C-unwind" fn moves_no_window(_: *mut objc2::runtime::AnyObject, _: objc2::runtime::Sel) -> objc2::runtime::Bool {
        objc2::runtime::Bool::NO
    }
    // SAFETY: winit's view class gains a method of NSView's own signature (BOOL, no arguments).
    unsafe {
        let class = objc2::ffi::object_getClass((view as *const NSView).cast()) as *mut objc2::runtime::AnyClass;
        let imp: objc2::runtime::Imp = std::mem::transmute(moves_no_window as extern "C-unwind" fn(_, _) -> _);
        objc2::ffi::class_addMethod(class, objc2::sel!(mouseDownCanMoveWindow), imp, c"c@:".as_ptr());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_window_fits_the_screen() {
        for (screen, size) in [
            (None, (1280.0, 820.0)),
            (Some((1920.0, 1080.0)), (1280.0, 820.0)),
            // A 1366 by 768 laptop at 100 %: the player stays above the taskbar.
            (Some((1366.0, 768.0)), (1256.72, 652.8)),
            (Some((800.0, 600.0)), MIN_SIZE),
        ] {
            let (w, h) = first_size(screen);
            assert_eq!(((w * 100.0).round() / 100.0, (h * 100.0).round() / 100.0), size, "{screen:?}");
        }
    }

    #[test]
    fn pills_centre_in_the_window_and_stop_at_their_width() {
        let wide = pill_rect(Role::Player, LogicalSize::new(1600.0, 900.0));
        assert_eq!((wide.x, wide.w, wide.h), ((1600.0 - PILL_MAX_W) / 2.0, PILL_MAX_W, PLAYER_H));
        assert_eq!(wide.y + wide.h + PLAYER_BOTTOM, 900.0);
        let narrow = pill_rect(Role::Player, LogicalSize::new(900.0, 600.0));
        assert_eq!((narrow.x, narrow.w), (SIDE, 900.0 - 2.0 * SIDE));
        let top = pill_rect(Role::Top, LogicalSize::new(1280.0, 800.0));
        assert_eq!((top.x + top.w / 2.0, top.y, top.h), (640.0, TOP_Y, TOP_H));
        assert!(top.x >= CORNER, "clear of the window's buttons");
        let tight = pill_rect(Role::Top, LogicalSize::new(860.0, 600.0));
        assert!(tight.x >= CORNER && tight.x + tight.w <= 860.0 - CORNER);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn the_window_buttons_keep_clear_of_the_top_pill() {
        for width in [860.0, 1280.0, 2400.0] {
            let window = LogicalSize::new(width, 700.0);
            let (pill, caption) = (pill_rect(Role::Top, window), caption_rect(window));
            assert!(pill.x + pill.w + KEEP <= caption.x, "{width}");
            assert_eq!(caption.x + caption.w, width);
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_press_on_the_window_edge_resizes_it_that_way() {
        use winit::window::ResizeDirection::*;
        let window = LogicalSize::new(1000.0, 700.0);
        let at = |x, y| edge_at(LogicalPosition::new(x, y), window);
        let cases = [
            ((2.0, 300.0), Some(West)),
            ((998.0, 300.0), Some(East)),
            ((500.0, 1.0), Some(North)),
            ((500.0, 699.0), Some(South)),
            ((2.0, 2.0), Some(NorthWest)),
            ((12.0, 1.0), Some(NorthWest)),
            ((999.0, 12.0), Some(NorthEast)),
            ((3.0, 690.0), Some(SouthWest)),
            ((990.0, 698.0), Some(SouthEast)),
            ((500.0, 300.0), None),
            ((8.0, 300.0), None),
        ];
        for ((x, y), edge) in cases {
            assert_eq!(at(x, y), edge, "({x}, {y})");
        }
    }

    #[test]
    fn a_fade_runs_from_the_windows_edge_to_a_reach_past_the_pill() {
        let window = LogicalSize::new(1280.0, 800.0);
        let bottom = fade_of(Role::Player, window);
        let pill = pill_rect(Role::Player, window);
        assert_eq!(bottom.strip.y + bottom.strip.h, 800.0);
        assert!(!bottom.top);
        // The pill's outer side is `at` of the way up the strip's height from where the ramp begins.
        let from_top_of_strip = pill.y - bottom.strip.y;
        assert!((from_top_of_strip - (EDGE_REACH + FADE_PAD)).abs() < 1e-3, "{from_top_of_strip}");
        assert!((bottom.at - EDGE_REACH / bottom.strip.h).abs() < 1e-6);
        let top = fade_of(Role::Top, window);
        assert!(top.top && top.strip.y == 0.0);
    }

    #[test]
    fn the_blur_level_follows_the_screens_density() {
        let (one, two) = (blur_level(1.0), blur_level(2.0));
        assert!((two - one - 1.0).abs() < 1e-5, "twice the pixels, one level more");
        assert!(two < PYRAMID_LEVELS as f32, "the pyramid is deep enough");
    }

    #[test]
    fn redraw_bursts_wait_for_the_next_frame() {
        let now = Instant::now();
        let interval = Duration::from_millis(16);
        let mut frames = FrameSchedule { next: now, interval, pending: false, in_flight: false };
        assert!(frames.begin(now));
        assert_eq!(frames.deadline(), None);
        for ms in [1, 4, 8, 15] {
            assert!(!frames.request(now + Duration::from_millis(ms)));
            assert!(!frames.begin(now + Duration::from_millis(ms)));
            assert_eq!(frames.deadline(), Some(now + interval));
        }
        assert!(frames.begin(now + interval));
        assert_eq!(frames.deadline(), None);
        assert!(frames.request(now + interval * 10));
        assert!(frames.begin(now + interval * 10));
        assert_eq!(frames.deadline(), None);
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn a_frame_waits_until_the_gpu_drew_the_last() {
        let now = Instant::now();
        let mut frames = FrameSchedule { next: now, interval: Duration::ZERO, pending: false, in_flight: false };
        assert!(frames.begin(now));
        frames.in_flight = true;
        assert!(!frames.request(now), "no frame while the last is drawn");
        assert!(!frames.begin(now));
        assert_eq!(frames.deadline(), None, "nothing to wake for until the GPU is done");
        assert!(frames.drawn(), "the frame asked for meanwhile follows");
        assert!(frames.begin(now));
        frames.in_flight = true;
        assert!(!frames.drawn(), "none asked for, none drawn");
    }

    #[test]
    fn wheel_scroll_moves_over_time() {
        slint::slint! {
            export component ScrollWindow inherits Window {
                width: 100px; height: 100px;
                out property <length> scroll-y: flick.content-y;
                flick := Flickable { content-height: 1000px; Rectangle { height: 1000px; } }
            }
        }
        i_slint_backend_testing::init_integration_test_with_mock_time();
        use slint::ComponentHandle;
        let ui = ScrollWindow::new().unwrap();
        ui.show().unwrap();
        let event = wheel_event(LogicalPosition::new(50.0, 50.0), 0.0, -60.0, winit::event::TouchPhase::Moved);
        ui.window().dispatch_event(event);
        assert!(ui.get_scroll_y() > -60.0, "a wheel notch starts an animation instead of jumping");
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(60));
        slint::platform::update_timers_and_animations();
        assert!(ui.get_scroll_y() < 0.0 && ui.get_scroll_y() > -60.0);
        ui.window().dispatch_event(wheel_event(LogicalPosition::new(50.0, 50.0), 0.0, -60.0, winit::event::TouchPhase::Moved));
        i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
        slint::platform::update_timers_and_animations();
        assert!((ui.get_scroll_y() + 120.0).abs() < 0.1, "successive notches keep their full distance");
    }
}
