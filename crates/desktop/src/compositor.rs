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
mod damage;
#[cfg(any(target_os = "linux", target_os = "windows"))]
mod gl;
mod placement;
mod swipe;
#[cfg(target_os = "linux")]
mod wayland;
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
use winit::event::{DeviceId, ElementState, MouseButton, MouseScrollDelta, Touch, TouchPhase};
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
/// `Hint`'s corners.
const HINT_RADIUS: f32 = 8.0;
/// How far a `Hint` reaches past its popup on each side.
const HINT_EDGE: f32 = 2.0;
/// The window's side margin, and at the top left what the traffic lights take.
const SIDE: f32 = 16.0;
#[cfg(target_os = "macos")]
const TRAFFIC: f32 = 92.0;
/// The caption buttons nori draws in the top right corner (`CaptionBar`), and the gap the top pill keeps from
/// them.
pub(crate) const CAPTION_W: f32 = 128.0;
const CAPTION_H: f32 = TOP_Y + TOP_H;
#[cfg(any(test, not(target_os = "macos")))]
const CAPTION_GAP: f32 = 12.0;
/// How far in from the window's edge a press resizes it while nori draws the title bar, and how far along an
/// edge from a corner it takes the corner.
const RESIZE_BORDER: f32 = 6.0;
const RESIZE_CORNER: f32 = 16.0;
/// As on Android, soften the artwork before correcting contrast, then blend the corrected colors.
const BLUR_SIGMA: f32 = 26.0;
const EDGE_REACH: f32 = 24.0;
/// How far a fade's strip runs on past the pill's outer edge.
const FADE_PAD: f32 = 6.0;
/// What the pointer in a pill's margin is kept from the page for.
const KEEP: f32 = 8.0;

enum Wake {
    Call(Box<dyn FnOnce() + Send>),
    Quit,
    /// The window shown, raised and focused, for a later launch's ask (nori_host::desktop::instance),
    /// answered once it shows, or for the system's controls; with the system's token for coming
    /// forward where it gave one.
    Show { ask: Option<Ask>, activation: Option<String> },
    /// The window off screen while the app runs on.
    Hide,
    /// What only a window on screen needs is let go of, if it is still off screen.
    Rest,
    /// The window hidden if it is in front, else shown as by [`Wake::Show`].
    Toggle(Option<String>),
    #[cfg(target_os = "linux")]
    ColorScheme(Option<bool>),
    /// AppKit took over a scroll after the fingers rested on the pad.
    #[cfg(target_os = "macos")]
    CancelWheel,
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
    ime: Cell<Option<Caret>>,
    /// Weak: `Shared` owns the layers.
    shared: Weak<Shared>,
}

// Keep only the caret, never the surrounding text. The page and search share one native IME.
#[derive(Clone, Copy)]
struct Caret {
    position: LogicalPosition,
    size: LogicalSize,
    purpose: winit::window::ImePurpose,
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
    fn input_method_request(&self, request: i_slint_core::window::InputMethodRequest) {
        use i_slint_core::window::InputMethodRequest;
        use winit::window::ImePurpose;
        let enable = matches!(request, InputMethodRequest::Enable(_));
        self.ime.set(match request {
            InputMethodRequest::Enable(p) | InputMethodRequest::Update(p) => Some(Caret {
                position: p.cursor_rect_origin,
                size: p.cursor_rect_size,
                purpose: if p.input_type == i_slint_core::items::InputType::Password { ImePurpose::Password } else { ImePurpose::Normal },
            }),
            InputMethodRequest::Disable => None,
            _ => return,
        });
        if let Some(shared) = self.shared.upgrade() {
            shared.sync_ime(enable || self.ime.get().is_none());
        }
    }

    fn set_mouse_cursor(&self, cursor: i_slint_core::cursor::MouseCursorInner) -> i_slint_core::cursor::MouseCursorHandling {
        use i_slint_core::cursor::{MouseCursorHandling, MouseCursorInner};
        use i_slint_core::items::BuiltInMouseCursor as Slint;
        use winit::window::CursorIcon;
        let Some(window) = self.shared.upgrade().and_then(|s| s.window.borrow().clone()) else { return MouseCursorHandling::Platform };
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
        MouseCursorHandling::Platform
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Role {
    Page,
    Top,
    Player,
    /// The caption buttons, where nori draws the title bar.
    Caption,
}

/// Layers in creation order, each with its role once assigned.
type Layers = RefCell<Vec<(Rc<Layer>, Cell<Option<Role>>)>>;

/// The deepest level sampled by gathered() is 1/64 of the page.
const PYRAMID_LEVELS: u32 = 6;

/// State shared by the platform, the event loop and [`Compositor`] handles (main thread only).
struct Shared {
    window_file: std::path::PathBuf,
    gpu: Rc<Gpu>,
    /// The time animations are drawn for: Slint's and the compositor's own.
    clock: FrameClock,
    layers: Layers,
    window: RefCell<Option<Arc<WinitWindow>>>,
    #[cfg(target_os = "linux")]
    portal_dark: Cell<Option<bool>>,
    size: Cell<PhysicalSize>,
    frames: RefCell<FrameSchedule>,
    proxy: EventLoopProxy<Wake>,
    top_shown: Cell<bool>,
    player_shown: Cell<bool>,
    /// How much of each pill shows (0 to 1), fading as it is shown or hidden.
    top_seen: Cell<PillShown>,
    player_seen: Cell<PillShown>,
    /// nori draws the title bar: the caption buttons show, and the window's edges resize it.
    own_title_bar: Cell<bool>,
    #[cfg(target_os = "macos")]
    traffic_lights: Cell<bool>,
    /// The window is maximized, as `on_maximized` was last told.
    maximized: Cell<bool>,
    on_maximized: RefCell<Option<Maximized>>,
    /// The page's colour as painted (RGB, 0 to 1): what the content fades into.
    page_colour: Cell<[f32; 3]>,
    pill_light: Cell<[f32; 4]>,
    /// The window is not on screen (minimised, covered, locked): nothing is drawn until it shows again.
    occluded: Cell<bool>,
    /// A redraw nori asked the window for is still to come.
    asked: Cell<bool>,
    /// The next frame draws all of the window: the system asked for one, having lost what was on screen.
    whole: Cell<bool>,
    /// Queried each frame for the lyrics focus blur.
    focus: RefCell<Option<FocusSource>>,
    /// Queried each frame for what the app raises over the page (a dialog's pane, a card).
    raised: RefCell<Option<RaisedSource>>,
    /// Hit test the same shapes that were visible on the last frame.
    painted: RefCell<Vec<Raised>>,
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
    /// Run when the window's close button is pressed; without it, the app quits.
    on_close: RefCell<Option<Rc<dyn Fn()>>>,
    /// The window is hidden ([`Compositor::hide_window`]) until it is shown again.
    hidden: Cell<bool>,
    /// The layer capturing a drag until release. AppKit sees scrolls before winit.
    held: Cell<Option<Role>>,
    swipe: RefCell<Option<swipe::Callbacks>>,
    transition: RefCell<Option<swipe::Transition>>,
    /// A page switch invalidates the scroll regions until the new layout has been drawn.
    awaiting_page: Cell<bool>,
    /// Run on Back (false) and Forward (true), from a mouse button or swipe.
    on_history: RefCell<Option<History>>,
    /// Asked first of every key pressed, wherever the keys go: true when it was a shortcut, which then goes
    /// no further.
    on_shortcut: RefCell<Option<Shortcut>>,
    /// Run once the main window exists on Windows, with its HWND (for SMTC and taskbar thumbnail buttons).
    #[cfg(target_os = "windows")]
    on_window: RefCell<Option<Box<dyn FnOnce(isize)>>>,
    /// The clipboard, opened with the window on Wayland and at the first copy elsewhere, and kept while the
    /// event loop runs: the text copied is served from this handle, so with no clipboard manager it would go
    /// with a handle dropped after the copy.
    clipboard: RefCell<Option<SystemClipboard>>,
    /// The sidebar at the window's right edge, which the pills centre beside.
    sidebar: Cell<Sidebar>,
}

/// How long the sidebar slides in or out, and its curve (the web's `cubicOut`).
const SLIDE: Duration = Duration::from_millis(240);
const SLIDE_CURVE: [f32; 4] = [0.33, 1.0, 0.68, 1.0];

/// The width the sidebar takes from the window's right edge: `to`, reached from `from` over [`SLIDE`] since
/// `since` (at once without it).
#[derive(Clone, Copy, Default)]
struct Sidebar {
    from: f32,
    to: f32,
    since: Option<Instant>,
}

impl Sidebar {
    fn at(self, now: Instant) -> f32 {
        let Some(since) = self.since else { return self.to };
        let t = now.saturating_duration_since(since).as_secs_f32() / SLIDE.as_secs_f32();
        self.from + (self.to - self.from) * bezier(SLIDE_CURVE, t)
    }

    fn moving(self, now: Instant) -> bool {
        self.since.is_some_and(|since| now.saturating_duration_since(since) < SLIDE)
    }
}

/// How long a pill fades in or out, and its curve: as Now Playing's own fade over the page (`ease-out`).
const FADE: Duration = Duration::from_millis(300);
const FADE_CURVE: [f32; 4] = [0.0, 0.0, 0.58, 1.0];

/// How much of a pill shows: `to`, reached from `from` over [`FADE`] since `since` (at once without it).
#[derive(Clone, Copy, Default)]
struct PillShown {
    from: f32,
    to: f32,
    since: Option<Instant>,
}

impl PillShown {
    fn still(to: f32) -> Self {
        PillShown { from: to, to, since: None }
    }

    fn at(self, now: Instant) -> f32 {
        let Some(since) = self.since else { return self.to };
        let t = now.saturating_duration_since(since).as_secs_f32() / FADE.as_secs_f32();
        self.from + (self.to - self.from) * bezier(FADE_CURVE, t)
    }

    fn moving(self, now: Instant) -> bool {
        self.since.is_some_and(|since| now.saturating_duration_since(since) < FADE)
    }

    /// Fading to `to` from where it is now, over [`FADE`] when `smooth`.
    fn toward(self, to: f32, smooth: bool, now: Instant) -> Self {
        if self.to == to {
            return self;
        }
        PillShown { from: self.at(now), to, since: smooth.then_some(now) }
    }
}

/// A CSS cubic-bezier curve's progress at `t` (0 to 1).
fn bezier([x1, y1, x2, y2]: [f32; 4], t: f32) -> f32 {
    if t <= 0.0 || t >= 1.0 {
        return t.clamp(0.0, 1.0);
    }
    let along = |s: f32, a: f32, b: f32| 3.0 * a * s * (1.0 - s) * (1.0 - s) + 3.0 * b * s * s * (1.0 - s) + s * s * s;
    // x rises with s: halving finds the s where x is t.
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..24 {
        let mid = (lo + hi) / 2.0;
        if along(mid, x1, x2) < t { lo = mid } else { hi = mid }
    }
    along((lo + hi) / 2.0, y1, y2)
}

/// On Wayland the window's own connection (arboard speaks only X11 there, which a Wayland session may not
/// have, as in the Flatpak); arboard elsewhere.
enum SystemClipboard {
    Arboard(arboard::Clipboard),
    #[cfg(target_os = "linux")]
    Wayland(WaylandClipboard),
}

/// The Wayland clipboard on a thread of its own: reading it waits for the app that copied, which may be
/// hung, and that would hold the window with it.
#[cfg(target_os = "linux")]
struct WaylandClipboard {
    asks: std::sync::mpsc::Sender<ClipboardAsk>,
    thread: std::thread::JoinHandle<()>,
}

#[cfg(target_os = "linux")]
enum ClipboardAsk {
    Store(String),
    Load(std::sync::mpsc::Sender<Result<String, String>>),
}

#[cfg(target_os = "linux")]
impl WaylandClipboard {
    /// How long a paste waits for the app that copied.
    const WAIT: Duration = Duration::from_secs(1);

    fn new(clipboard: smithay_clipboard::Clipboard) -> std::io::Result<Self> {
        let (asks, asked) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new().name("nori-clipboard".into()).spawn(move || {
            for ask in asked {
                match ask {
                    ClipboardAsk::Store(text) => clipboard.store(text),
                    // An answer after the wait goes nowhere: the next paste asks again.
                    ClipboardAsk::Load(answer) => {
                        let _ = answer.send(clipboard.load().map_err(|e| e.to_string()));
                    }
                }
            }
        })?;
        Ok(Self { asks, thread })
    }

    fn load(&self) -> Result<String, String> {
        let (answer, answered) = std::sync::mpsc::channel();
        self.asks.send(ClipboardAsk::Load(answer)).map_err(|e| e.to_string())?;
        answered.recv_timeout(Self::WAIT).unwrap_or_else(|e| Err(e.to_string()))
    }
}

#[cfg(target_os = "linux")]
impl SystemClipboard {
    /// Ends the clipboard, before the event loop closes the connection it speaks on; false when a paste
    /// still waits for a hung app, and with it the connection in use.
    fn end(self) -> bool {
        let Self::Wayland(WaylandClipboard { asks, thread }) = self else { return true };
        drop(asks);
        let until = Instant::now() + WaylandClipboard::WAIT;
        while !thread.is_finished() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(1));
        }
        thread.is_finished()
    }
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
        let clipboard = unsafe { smithay_clipboard::Clipboard::new(wayland.display.as_ptr()) };
        WaylandClipboard::new(clipboard).ok().map(Self::Wayland)
    }

    fn set_text(&mut self, text: String) -> Result<(), String> {
        match self {
            Self::Arboard(c) => c.set_text(text).map_err(|e| e.to_string()),
            #[cfg(target_os = "linux")]
            Self::Wayland(c) => c.asks.send(ClipboardAsk::Store(text)).map_err(|e| e.to_string()),
        }
    }

    fn text(&mut self) -> Result<String, String> {
        match self {
            Self::Arboard(c) => c.get_text().map_err(|e| e.to_string()),
            #[cfg(target_os = "linux")]
            Self::Wayland(c) => c.load(),
        }
    }
}

type FocusSource = Box<dyn Fn() -> Option<Focus>>;
type RaisedSource = Box<dyn Fn() -> Vec<Raised>>;

/// The time a frame shows, for its animations: the display's next refresh, on a grid of its period from
/// when nori started. A frame starts when the last one is done, which is anywhere within a refresh, so an
/// animation read at the frame's start would move unevenly from one refresh to the next (a long step,
/// then a short one) though the frames themselves come evenly; read on the grid, each moves the same.
struct FrameClock {
    origin: Instant,
    /// The display's refresh period; zero (before the window knows its monitor): the time as it is.
    period: Cell<Duration>,
}

impl FrameClock {
    fn new() -> Self {
        Self { origin: Instant::now(), period: Cell::new(Duration::ZERO) }
    }

    fn now(&self) -> Instant {
        self.at(Instant::now())
    }

    fn at(&self, now: Instant) -> Instant {
        let period = self.period.get().as_nanos();
        if period == 0 {
            return now;
        }
        let since = now.saturating_duration_since(self.origin).as_nanos();
        let ticks = since / period + 1;
        self.origin + Duration::from_nanos((ticks * period) as u64)
    }

    /// How long a step of the words being sung lasts: as many whole refreshes as make sixty steps a second or
    /// more, in whole ms short of them, so a timer started in a frame is due in the frame it is for.
    fn step_ms(&self) -> u64 {
        let period = self.period.get().as_secs_f64();
        if period == 0.0 {
            return 16;
        }
        let refreshes = (1.0 / 60.0 / period + 0.05).floor().max(1.0);
        ((refreshes * period * 1000.0) as u64).max(1)
    }

    /// The display's refresh rate in millihertz (none known: 60 Hz).
    fn set_refresh(&self, millihertz: Option<u32>) {
        let rate = millihertz.filter(|r| *r > 0).unwrap_or(60_000);
        self.period.set(Duration::from_secs_f64(1000.0 / rate as f64));
    }
}

struct FrameSchedule {
    next: Instant,
    pending: bool,
    /// The GPU has not finished the last frame: the next waits for it, so the main thread never blocks on the
    /// GPU and input is handled while a slow one draws.
    in_flight: bool,
    /// Frames in a row that could not be drawn.
    failed: u32,
}

/// How long the next frame waits after one that could not be drawn, doubled by each more in a row up to
/// [`FAILED_WAIT_MOST`]: an animation asks for frames without end, on a lost GPU as fast as they fail.
const FAILED_WAIT: Duration = Duration::from_millis(50);
const FAILED_WAIT_MOST: Duration = Duration::from_secs(1);

impl FrameSchedule {
    /// The frame begun at `now` could not be drawn; whether the one before it was.
    fn failed(&mut self, now: Instant) -> bool {
        self.next = self.next.max(now + (FAILED_WAIT * (1 << self.failed.min(8))).min(FAILED_WAIT_MOST));
        self.failed = self.failed.saturating_add(1);
        self.failed == 1
    }

    fn request(&mut self, now: Instant) -> bool {
        self.pending = true;
        !self.in_flight && now >= self.next
    }

    /// Starts a frame now, which shows at `shows` (the display's next refresh): the next starts no sooner than
    /// that, so a frame quickly drawn is not followed by another for the same refresh, which would show no
    /// change and fill the display's queue, leaving the frame after waiting for a refresh to free it. Counted
    /// from the refresh and not from `now`: each frame starts a little after it is due, and a period from there
    /// slid ever later until a refresh had no frame, a hitch several times a second on X11.
    fn begin(&mut self, now: Instant, shows: Instant) -> bool {
        if !self.request(now) { return false; }
        self.pending = false;
        self.next = shows;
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
    /// What sits over the page there: left sharp and out of the blur. [`Shared::focus`] fills it.
    pub raised: Vec<Raised>,
}

/// A rounded rectangle drawn over the page (logical pixels).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Raised {
    pub rect: [f32; 4],
    pub radius: f32,
}

impl Raised {
    fn contains(self, at: LogicalPosition) -> bool {
        let [x, y, w, h] = self.rect;
        let r = self.radius.min(w.min(h) / 2.0);
        let dx = ((at.x - x - w / 2.0).abs() - w / 2.0 + r).max(0.0);
        let dy = ((at.y - y - h / 2.0).abs() - h / 2.0 + r).max(0.0);
        dx * dx + dy * dy <= r * r
    }
}

/// How many raised shapes the shaders can keep clear at once.
const RAISED_MAX: usize = 4;

impl Shared {
    fn under(&self, win: LogicalSize, at: LogicalPosition) -> Role {
        let has = |role| self.layers.borrow().iter().any(|(_, r)| r.get() == Some(role));
        let (corner, sidebar) = (self.corner(), self.sidebar());
        if self.shown(Role::Caption) && has(Role::Caption) {
            let r = layer_rect(Role::Caption, win, corner, sidebar);
            if at.x >= r.x && at.y < r.y + r.h {
                return Role::Caption;
            }
        }
        // A pill takes the pointer over its margin too, so a click beside it opens nothing under it.
        for role in [Role::Player, Role::Top] {
            if !self.shown(role) || !has(role) {
                continue;
            }
            let r = pill_rect(role, win, corner, sidebar);
            let (top, bottom) = if role == Role::Top { (0.0, r.y + r.h + KEEP) } else { (r.y - KEEP, win.height) };
            if at.x >= r.x - KEEP && at.x < r.x + r.w + KEEP && at.y >= top && at.y < bottom {
                return if self.painted.borrow().iter().any(|r| r.contains(at)) { Role::Page } else { role };
            }
        }
        Role::Page
    }

    fn navigate(&self, forward: bool) {
        let history = self.on_history.borrow().clone();
        if let Some(step) = history { step(forward); }
    }

    fn with_clipboard<R>(&self, f: impl FnOnce(&mut SystemClipboard) -> Result<R, String>) -> Result<R, String> {
        let mut held = self.clipboard.borrow_mut();
        let clipboard = match &mut *held {
            Some(c) => c,
            None => held.insert(arboard::Clipboard::new().map(SystemClipboard::Arboard).map_err(|e| e.to_string())?),
        };
        f(clipboard)
    }

    /// Whether `role` is shown, as the pointer and the keys find it: a pill fading out takes neither.
    fn key_layer(&self) -> Role {
        if self.typing.get() && self.shown(Role::Top) { Role::Top } else { Role::Page }
    }

    fn sync_ime(&self, focus_changed: bool) {
        let Some(window) = self.window.borrow().clone() else { return };
        let role = self.key_layer();
        let caret = self.layers.borrow().iter().find(|(_, r)| r.get() == Some(role)).and_then(|(l, _)| l.ime.get());
        let Some(caret) = caret else {
            if focus_changed { window.set_ime_allowed(false); }
            return;
        };
        if focus_changed {
            window.set_ime_purpose(caret.purpose);
            window.set_ime_allowed(true);
        }
        let size = self.size.get().to_logical(window.scale_factor() as f32);
        let (origin, _) = place(role, size, self.corner(), self.sidebar());
        window.set_ime_cursor_area(
            winit::dpi::LogicalPosition::new(origin.x + caret.position.x, origin.y + caret.position.y),
            winit::dpi::LogicalSize::new(caret.size.width, caret.size.height),
        );
    }

    fn shown(&self, role: Role) -> bool {
        match role {
            Role::Page => true,
            Role::Top => self.top_shown.get(),
            Role::Player => self.player_shown.get(),
            Role::Caption => self.own_title_bar.get(),
        }
    }

    /// How much of `role` is drawn now (0 to 1): a pill fades in and out.
    fn seen(&self, role: Role) -> f32 {
        let now = self.clock.now();
        match role {
            Role::Top => self.top_seen.get().at(now),
            Role::Player => self.player_seen.get().at(now),
            _ => self.shown(role) as u8 as f32,
        }
    }

    /// A pill is fading in or out.
    fn fading(&self) -> bool {
        let now = self.clock.now();
        self.top_seen.get().moving(now) || self.player_seen.get().moving(now)
    }

    /// What the window's top corners keep clear of the top pill on each side.
    fn corner(&self) -> f32 {
        #[cfg(target_os = "macos")]
        return if self.traffic_lights.get() { TRAFFIC } else { SIDE };
        #[cfg(not(target_os = "macos"))]
        if self.own_title_bar.get() { CAPTION_W + CAPTION_GAP } else { SIDE }
    }

    /// The sidebar's width now, as it slides.
    fn sidebar(&self) -> f32 {
        self.sidebar.get().at(self.clock.now())
    }

    /// The bars and the lyrics blur leave these shapes clear. Give open menus
    /// priority over background notices when the shader's slots fill up.
    fn raised(&self) -> std::cell::Ref<'_, Vec<Raised>> {
        let mut raised = self.raised.borrow().as_ref().map_or_else(Vec::new, |f| f());
        for (layer, role) in self.layers.borrow().iter() {
            if role.get() == Some(Role::Page) {
                raised.splice(..0, popups(&layer.window));
            }
        }
        raised.retain(|r| r.rect[2] > 0.0 && r.rect[3] > 0.0);
        raised.truncate(RAISED_MAX);
        self.painted.replace(raised);
        self.painted.borrow()
    }

    /// The lyrics focus blur to draw this frame, with `raised` over it.
    fn focus(&self, raised: &[Raised]) -> Option<Focus> {
        let focus = self.focus.borrow().as_ref().and_then(|f| f())?;
        Some(Focus { raised: raised.to_vec(), ..focus })
    }
}

/// The app's handle to the compositor, alongside the platform Slint owns.
#[derive(Clone)]
pub struct Compositor(Rc<Shared>);

/// The window as other threads reach it ([`Compositor::remote`]).
pub struct Remote(std::sync::Mutex<EventLoopProxy<Wake>>);

impl Remote {
    /// Shows the window as [`Compositor::shower`] does, with the system's token for coming forward.
    pub fn show(&self, activation: Option<String>) {
        self.send(Wake::Show { ask: None, activation });
    }

    /// Hides the window if it is in front, else shows it.
    pub fn toggle(&self, activation: Option<String>) {
        self.send(Wake::Toggle(activation));
    }

    #[cfg(target_os = "linux")]
    pub fn set_system_dark(&self, dark: Option<bool>) {
        self.send(Wake::ColorScheme(dark));
    }

    fn send(&self, wake: Wake) {
        let _ = self.0.lock().unwrap_or_else(|p| p.into_inner()).send_event(wake);
    }
}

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
            ime: Cell::new(None),
            shared: Rc::downgrade(&self.shared),
        });
        self.shared.layers.borrow_mut().push((layer.clone(), Cell::new(None)));
        Ok(layer)
    }

    fn run_event_loop(&self) -> Result<(), PlatformError> {
        let event_loop = self.event_loop.borrow_mut().take().ok_or_else(|| PlatformError::from("the event loop ran already"))?;
        let placement = placement::Placement::load(&self.shared.window_file);
        let mut runner = Runner { placement, shared: self.shared.clone(), draw: None, first_frame: None, pointer: LogicalPosition::new(0.0, 0.0), hover: Hover::default(), touch: None, hold: Default::default(), wheel: WheelGesture::default(), #[cfg(not(target_os = "macos"))] swipe: swipe::Wheel::default(), swallowed: false, edge: None, modifiers: Default::default(), #[cfg(target_os = "linux")] wayland: None, #[cfg(target_os = "linux")] mapped: None, #[cfg(target_os = "macos")] swipe_monitor: None, focused: false };
        event_loop.run_app(&mut Contained(&mut runner)).map_err(|e| PlatformError::from(e.to_string()))
    }

    // Slint's animations and timers run on the frame clock, so each frame's animations are where they will be
    // when it shows.
    fn duration_since_start(&self) -> Duration {
        self.shared.clock.now().saturating_duration_since(self.shared.clock.origin)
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
pub fn install(data: &std::path::Path) -> Result<Compositor, String> {
    // The GPU opens, and its pipelines compile, before the event loop: on Windows that makes a window at
    // once (winit's hidden one for its own messages), and a thread with a window that does not read its
    // messages stalls Explorer and the taskbar for as long as a slow driver takes.
    let gpu = Gpu::new()?;
    #[cfg(not(target_os = "linux"))]
    gpu.prepare();
    let event_loop = EventLoop::<Wake>::with_user_event().build().map_err(|e| format!("the event loop: {e}"))?;
    let shared = Rc::new(Shared {
        window_file: data.join("window.msgpack"),
        gpu: Rc::new(gpu),
        clock: FrameClock::new(),
        layers: RefCell::new(Vec::new()),
        window: RefCell::new(None),
        #[cfg(target_os = "linux")]
        portal_dark: Cell::new(None),
        size: Cell::new(PhysicalSize::new(1280, 820)),
        frames: RefCell::new(FrameSchedule { next: Instant::now(), pending: false, in_flight: false, failed: 0 }),
        proxy: event_loop.create_proxy(),
        top_shown: Cell::new(false),
        player_shown: Cell::new(false),
        top_seen: Cell::new(PillShown::default()),
        player_seen: Cell::new(PillShown::default()),
        own_title_bar: Cell::new(false),
        #[cfg(target_os = "macos")]
        traffic_lights: Cell::new(false),
        maximized: Cell::new(false),
        on_maximized: RefCell::new(None),
        page_colour: Cell::new([0.0; 3]),
        pill_light: Cell::new([0.0; 4]),
        occluded: Cell::new(false),
        asked: Cell::new(false),
        whole: Cell::new(true),
        focus: RefCell::new(None),
        raised: RefCell::new(None),
        painted: RefCell::default(),
        menu: MenuBar::default(),
        on_exit: RefCell::new(None),
        on_wake: RefCell::new(None),
        typing: Cell::new(false),
        on_press_away: RefCell::new(None),
        on_shown: RefCell::new(None),
        on_close: RefCell::new(None),
        hidden: Cell::new(false),
        held: Cell::new(None),
        swipe: RefCell::new(None),
        transition: RefCell::default(),
        awaiting_page: Cell::new(true),
        on_history: RefCell::new(None),
        on_shortcut: RefCell::new(None),
        #[cfg(target_os = "windows")]
        on_window: RefCell::new(None),
        clipboard: RefCell::new(None),
        sidebar: Cell::new(Sidebar::default()),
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
        move |mut ask| {
            let activation = ask.take_activation();
            let _ = proxy.send_event(Wake::Show { ask: Some(ask), activation });
        }
    }

    /// Has the UI thread answer the stall watch's ping ([`nori_host::desktop::watch::running`]).
    pub fn pinger(&self) -> impl Fn() + Send + 'static {
        let proxy = self.0.proxy.clone();
        move || {
            let _ = proxy.send_event(Wake::Call(Box::new(nori_host::desktop::watch::pong)));
        }
    }

    /// The window as the system's controls reach it, from any thread.
    pub fn remote(&self) -> Remote {
        Remote(std::sync::Mutex::new(self.0.proxy.clone()))
    }

    /// Takes the window off screen while the app runs on; [`Compositor::shower`]'s asks and
    /// [`Remote::show`] show it again.
    pub fn hide_window(&self) {
        let _ = self.0.proxy.send_event(Wake::Hide);
    }

    /// Lets go of the GPU memory only a window on screen needs, if it is off screen, and then of the heap's
    /// unused memory.
    pub fn rest(&self) {
        let _ = self.0.proxy.send_event(Wake::Rest);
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

    /// Assigns each Slint window its layer role.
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
        s.top_seen.set(PillShown::still(1.0));
        s.player_seen.set(PillShown::still(1.0));
        relayout(s);
    }

    /// The page's colour as it is painted now (ARGB), which the content under the pills fades into.
    pub fn set_page_colour(&self, argb: u32, idle: u32) {
        let [_, r, g, b] = argb.to_be_bytes();
        let colour = [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0];
        let light = pill_light(argb, idle);
        let changed = self.0.pill_light.replace(light) != light;
        if self.0.page_colour.replace(colour) != colour || changed {
            redraw(&self.0);
        }
    }


    pub fn set_focus_source(&self, f: impl Fn() -> Option<Focus> + 'static) {
        *self.0.focus.borrow_mut() = Some(Box::new(f));
    }

    pub fn set_raised_source(&self, f: impl Fn() -> Vec<Raised> + 'static) {
        *self.0.raised.borrow_mut() = Some(Box::new(f));
    }

    /// macOS moves its window controls out of the content area in native full screen.
    pub fn traffic_lights(&self) -> bool {
        #[cfg(target_os = "macos")]
        return self.0.traffic_lights.get();
        #[cfg(not(target_os = "macos"))]
        false
    }

    /// The pills' x and width (logical pixels), top then player, for the page's popovers.
    pub fn pills(&self, panel: f32) -> PillLayout {
        let size = self.0.window.borrow().as_ref().map_or(LogicalSize::new(1280.0, 820.0), |w| {
            let l = w.inner_size().to_logical::<f32>(w.scale_factor());
            LogicalSize::new(l.width, l.height)
        });
        let (corner, sidebar) = (self.0.corner(), self.0.sidebar.get().to);
        let top = pill_rect(Role::Top, size, corner, sidebar);
        let player = pill_rect(Role::Player, size, corner, sidebar);
        // A page's column lines up with the player pill, whose edges the top pill shares on its open side.
        let (wide, narrow) = (pill_rect(Role::Player, size, corner, 0.0), pill_rect(Role::Player, size, corner, panel));
        PillLayout { top: (top.x, top.w), player: (player.x, player.w), top_y: top.y, player_y: player.y, wide: wide.w, narrow: narrow.w }
    }

    /// Gives the sidebar at the window's right edge `width`, sliding to it when `smooth`: the pills centre on
    /// the page beside it, and follow it as it slides.
    pub fn set_sidebar(&self, width: f32, smooth: bool) {
        let s = &self.0;
        let now = s.clock.now();
        let old = s.sidebar.get();
        if old.to == width {
            return;
        }
        s.sidebar.set(Sidebar { from: old.at(now), to: width, since: smooth.then_some(now) });
        relayout(s);
    }

    /// Shows or hides the two pills over the page, fading them in or out when `smooth`.
    pub fn show_pills(&self, top: bool, player: bool, smooth: bool) {
        let s = &self.0;
        if s.top_shown.get() != top || s.player_shown.get() != player {
            let now = s.clock.now();
            if s.top_shown.replace(top) != top && s.typing.get() { s.sync_ime(true); }
            s.player_shown.set(player);
            s.top_seen.set(s.top_seen.get().toward(top as u8 as f32, smooth, now));
            s.player_seen.set(s.player_seen.get().toward(player as u8 as f32, smooth, now));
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
        if let Some(w) = self.0.window.borrow().as_ref() {
            w.set_minimized(true);
        }
    }

    /// nori draws the title bar (its caption buttons, the window without the system's frame) or the system does.
    /// Whether that changed, and with it the room the pills have.
    pub fn set_own_title_bar(&self, own: bool) -> bool {
        let s = &self.0;
        if s.own_title_bar.replace(own) == own {
            return false;
        }
        if let Some(w) = s.window.borrow().as_ref() {
            w.set_decorations(!own);
        }
        relayout(s);
        true
    }

    /// Runs `f` when the window is maximized (true) or no longer is (false).
    pub fn on_maximized(&self, f: impl Fn(bool) + 'static) {
        *self.0.on_maximized.borrow_mut() = Some(Rc::new(f));
    }

    pub fn menu(&self) -> &MenuBar {
        &self.0.menu
    }

    /// Whether the system is dark (dark where it cannot say).
    pub fn system_dark(&self) -> bool {
        // On Wayland winit reports only a window override, and on X11 it reports nothing.
        #[cfg(target_os = "linux")]
        if let Some(dark) = self.0.portal_dark.get() {
            return dark;
        }
        self.0.window.borrow().as_ref().and_then(|w| w.theme()).is_none_or(|t| t == winit::window::Theme::Dark)
    }

    /// How long until what is drawn now shows.
    pub fn until_shown(&self) -> Duration {
        let now = Instant::now();
        self.0.clock.at(now) - now
    }

    /// How long a step of the words being sung lasts ([`FrameClock::step_ms`]).
    pub fn frame_ms(&self) -> u64 {
        self.0.clock.step_ms()
    }

    pub fn on_wake(&self, f: impl Fn() + 'static) {
        *self.0.on_wake.borrow_mut() = Some(Rc::new(f));
    }

    pub fn on_exit(&self, f: impl FnOnce() + 'static) {
        *self.0.on_exit.borrow_mut() = Some(Box::new(f));
    }

    /// Keys go to the top pill while `on` (its search field is typed in), else to the page.
    pub fn set_typing(&self, on: bool) {
        if self.0.typing.replace(on) != on { self.0.sync_ime(true); }
    }

    pub fn on_press_away(&self, f: impl Fn() + 'static) {
        *self.0.on_press_away.borrow_mut() = Some(Rc::new(f));
    }

    pub fn on_shown(&self, f: impl Fn(bool) + 'static) {
        *self.0.on_shown.borrow_mut() = Some(Rc::new(f));
    }

    /// Runs `f` for the window's close button, in place of quitting.
    pub fn on_close(&self, f: impl Fn() + 'static) {
        *self.0.on_close.borrow_mut() = Some(Rc::new(f));
    }

    /// The window's close button pressed: what [`Compositor::on_close`] says, or quitting.
    pub fn close_window(&self) {
        close(&self.0);
    }

    pub fn on_history(&self, f: impl Fn(bool) + 'static) {
        *self.0.on_history.borrow_mut() = Some(Rc::new(f));
    }

    /// `f` is asked of each key pressed, with its text (as Slint's) and modifiers, before the layer that has
    /// the keys sees it; it answers true for a shortcut it ran.
    pub fn on_shortcut(&self, f: impl Fn(&str, crate::keys::Mods) -> bool + 'static) {
        *self.0.on_shortcut.borrow_mut() = Some(Rc::new(f));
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
type Shortcut = Rc<dyn Fn(&str, crate::keys::Mods) -> bool>;
/// Called with whether the window is maximized now.
type Maximized = Rc<dyn Fn(bool)>;

/// Memory freed goes back to the system: glibc keeps it for as long as anything above it is in use.
/// Elsewhere the system's allocator sees to it.
pub(super) fn trim_heap() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    nori_host::spawn("nori-tidy", nori_engine::arriving::give_memory_back);
}

/// Notes whether the window is off screen, telling `on_shown` when that changes.
fn set_occluded(s: &Shared, occluded: bool) {
    if s.occluded.replace(occluded) == occluded {
        return;
    }
    let f = s.on_shown.borrow().clone();
    if let Some(f) = f { f(!occluded); }
}

fn close(s: &Shared) {
    let f = s.on_close.borrow().clone();
    match f {
        Some(f) => f(),
        None => {
            let _ = s.proxy.send_event(Wake::Quit);
        }
    }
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
        s.asked.set(true);
        w.request_redraw();
    }
}

/// The popover anchors and the top pill's widths at both ends of a sidebar slide.
pub(super) struct PillLayout {
    pub top: (f32, f32),
    pub player: (f32, f32),
    /// The pills' tops, where their hints are placed from.
    pub top_y: f32,
    pub player_y: f32,
    pub wide: f32,
    pub narrow: f32,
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

/// A pill's rect: as wide as the page beside the sidebar (`sidebar` wide) allows up to [`PILL_MAX_W`], centred
/// on that page. The top pill keeps `corner` clear on both sides, for the traffic lights or the caption
/// buttons; the caption buttons stand over the sidebar as it comes in, while macOS's traffic lights stay.
fn pill_rect(role: Role, window: LogicalSize, corner: f32, sidebar: f32) -> Rect {
    let page = window.width - sidebar;
    let w = (page - 2.0 * SIDE).clamp(200.0, PILL_MAX_W);
    let player = Rect { x: (page - w) / 2.0, y: window.height - PLAYER_H - PLAYER_BOTTOM, w, h: PLAYER_H };
    if role != Role::Top {
        return player;
    }
    // The top pill shares the player pill's edges, except where it would run under the window's controls: the
    // traffic lights at the left, or nori's caption buttons in the right corner (over the sidebar once it is
    // wider than them). The other side reaches as far as the player pill.
    let (left, right) = if cfg!(target_os = "macos") { (corner, SIDE) } else { (SIDE, (corner - sidebar).max(SIDE)) };
    let x = player.x.max(left);
    let end = (player.x + player.w).min(page - right);
    Rect { x, y: TOP_Y, w: (end - x).max(200.0), h: TOP_H }
}

fn pill_radius(role: Role) -> f32 {
    if role == Role::Top { TOP_RADIUS } else { PLAYER_RADIUS }
}

/// The fade under a pill: its strip across the page beside the sidebar (from the window's edge to `reach` past
/// the pill's outer side), where in the ramp the pill begins, and whether the ramp is opaque at the top.
struct Fade {
    strip: Rect,
    at: f32,
    top: bool,
}

fn fade_of(role: Role, window: LogicalSize, corner: f32, sidebar: f32) -> Fade {
    let pill = pill_rect(role, window, corner, sidebar);
    let top = role == Role::Top;
    let strip = if top { pill.y + pill.h + FADE_PAD } else { window.height - pill.y + FADE_PAD };
    let h = strip + EDGE_REACH;
    Fade { strip: Rect { x: 0.0, y: if top { 0.0 } else { window.height - h }, w: window.width - sidebar, h }, at: EDGE_REACH / h, top }
}

/// Both bars sample the same corrected page, including the artwork beyond their edges.
/// Widen the blend with the bar up to its maximum width. Keep at least 48 logical
/// pixels per final texel on narrow windows so lines of text don't pulse under the glass.
/// Exact halvings keep the downsample taps aligned even on odd-sized windows.
fn tint_sizes(size: PhysicalSize, scale: f32) -> [PhysicalSize; 3] {
    let spacing = (size.width as f32 / scale / 14.0).clamp(48.0, 72.0);
    // Spread row transitions further along the scroll axis without mixing adjacent columns.
    let count = |px: u32, step: f32| (px as f32 / (step * scale)).round().max(1.0) as u32;
    let (w, h) = (count(size.width, spacing), count(size.height, spacing * 1.25));
    [4, 2, 1].map(|n| PhysicalSize::new(w * n, h * n))
}

#[derive(Clone, Copy, PartialEq)]
struct Tint {
    page: [f32; 3],
    light: [f32; 4],
    scale: f32,
}

impl Tint {
    fn uniforms(self, size: PhysicalSize) -> Uniforms {
        let [r, g, b] = self.page;
        let (w, h) = (size.width as f32, size.height as f32);
        uniforms([0.0, 0.0, w, h], [w, h, w, h], [0.0; 4], [r, g, b, blur_level(self.scale)], self.light, [0.0; 4])
    }
}

/// The pyramid level that blurs by [`BLUR_SIGMA`] logical pixels: level k blurs about 0.6 * 2^k pixels.
fn blur_level(scale: f32) -> f32 {
    (BLUR_SIGMA * scale / 0.6).log2()
}

/// A layer's rect in the window, logical pixels.
fn place(role: Role, window: LogicalSize, corner: f32, sidebar: f32) -> (LogicalPosition, LogicalSize) {
    let r = layer_rect(role, window, corner, sidebar);
    (LogicalPosition::new(r.x, r.y), LogicalSize::new(r.w, r.h))
}

fn layer_rect(role: Role, window: LogicalSize, corner: f32, sidebar: f32) -> Rect {
    match role {
        Role::Page => Rect { x: 0.0, y: 0.0, w: window.width, h: window.height },
        Role::Caption => Rect { x: window.width - CAPTION_W, y: 0.0, w: CAPTION_W, h: CAPTION_H },
        Role::Top | Role::Player => pill_rect(role, window, corner, sidebar),
    }
}

/// The edge or corner of the window a press at `at` resizes from, if any.
fn resize_edge(at: LogicalPosition, window: LogicalSize) -> Option<winit::window::ResizeDirection> {
    use winit::window::ResizeDirection as D;
    // -1 near the start of an axis, 1 near its end, 0 between.
    let side = |p: f32, len: f32, band: f32| if p < band { -1 } else if p >= len - band { 1 } else { 0 };
    let (x, y) = (side(at.x, window.width, RESIZE_BORDER), side(at.y, window.height, RESIZE_BORDER));
    // Along an edge, the last few pixels before a corner take the corner.
    let (x, y) = match (x, y) {
        (0, 0) => return None,
        (0, y) => (side(at.x, window.width, RESIZE_CORNER), y),
        (x, 0) => (x, side(at.y, window.height, RESIZE_CORNER)),
        both => both,
    };
    Some(match (x, y) {
        (-1, -1) => D::NorthWest,
        (1, -1) => D::NorthEast,
        (-1, 1) => D::SouthWest,
        (1, 1) => D::SouthEast,
        (_, -1) => D::North,
        (_, 1) => D::South,
        (-1, _) => D::West,
        _ => D::East,
    })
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
        if role == Role::Page && (layer.size.get() != phys || layer.window.scale_factor() != scale) {
            s.transition.borrow_mut().take();
        }
        fit_layer(layer, place(role, logical, s.corner(), s.sidebar()).1, scale);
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

/// Winit keeps sending drag positions outside the window. Slint treats PointerExited
/// as cancellation, so defer it until release unless the mouse has already returned.
#[derive(Default)]
struct Hover {
    layer: Option<Role>,
    outside: bool,
}

impl Hover {
    fn left(&mut self, held: Option<Role>) -> Option<Role> {
        self.outside = true;
        if held.is_some() { None } else { self.layer.take() }
    }

    fn released(&mut self) -> Option<Role> {
        if self.outside { self.layer.take() } else { None }
    }
}

struct Runner {
    placement: placement::Placement,
    shared: Rc<Shared>,
    draw: Option<Draw>,
    /// The GPU's step ([`nori_core::recovery`]) from making the window's surface until its first frame
    /// is drawn: a driver that crashes there is passed over on the next run.
    first_frame: Option<nori_core::recovery::Running>,
    pointer: LogicalPosition,
    hover: Hover,
    /// Only the first finger drives Slint's single pointer, until it lifts or is cancelled.
    touch: Option<(DeviceId, u64)>,
    hold: TextHold,
    wheel: WheelGesture,
    #[cfg(not(target_os = "macos"))]
    swipe: swipe::Wheel,
    /// A press that closed another layer's menus: it and its release go nowhere.
    swallowed: bool,
    /// The window edge under the pointer, which a press resizes from (where nori draws the title bar).
    edge: Option<winit::window::ResizeDirection>,
    modifiers: winit::keyboard::ModifiersState,
    /// Wayland window activation, wheel timestamps and touchpad holds.
    #[cfg(target_os = "linux")]
    wayland: Option<wayland::Wayland>,
    /// On X11, whether the window is still up.
    #[cfg(target_os = "linux")]
    mapped: Option<placement::Mapped>,
    #[cfg(target_os = "macos")]
    swipe_monitor: Option<swipe::Monitor>,
    /// The window has the keyboard.
    focused: bool,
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
        self.logical_window().map_or(Role::Page, |win| self.shared.under(win, at))
    }

    fn local(&self, role: Role, at: LogicalPosition) -> LogicalPosition {
        let Some(win) = self.logical_window() else { return at };
        let (o, _) = place(role, win, self.shared.corner(), self.shared.sidebar());
        LogicalPosition::new(at.x - o.x, at.y - o.y)
    }

    fn logical_position(&self, position: winit::dpi::PhysicalPosition<f64>) -> LogicalPosition {
        let scale = self.shared.window.borrow().as_ref().map_or(1.0, |w| w.scale_factor());
        let p = position.to_logical::<f32>(scale);
        LogicalPosition::new(p.x, p.y)
    }

    fn begin_press(&self, at: LogicalPosition) -> bool {
        let on = self.under(at);
        if close_menus(&self.shared, Some(on)) {
            return false;
        }
        if on != Role::Top && self.shared.typing.get() {
            let away = self.shared.on_press_away.borrow().clone();
            if let Some(f) = away { f(); }
        }
        self.shared.held.set(Some(on));
        true
    }

    fn touch(&mut self, touch: Touch) {
        use TouchPhase::*;
        let id = (touch.device_id, touch.id);
        let at = self.logical_position(touch.location);
        if touch.phase == Started {
            if self.shared.held.get().is_some() || self.swallowed {
                return;
            }
            self.cancel_wheel();
            if !self.begin_press(at) {
                return;
            }
            self.leave_layer();
            self.touch = Some(id);
        } else if self.touch != Some(id) {
            return;
        }
        if let Some(role) = self.shared.held.get() {
            if let Some(layer) = self.layer(role) {
                let local = self.local(role, at);
                dispatch_touch(&layer.window, local, touch.phase);
                match touch.phase {
                    Started => {
                        let shared = self.shared.clone();
                        self.hold.start(local, move || {
                            if text_menu(&layer.window, local) {
                                // The release belongs to the hold, not to the menu underneath it.
                                shared.held.set(None);
                            }
                        });
                    }
                    Moved => self.hold.moved(local),
                    Ended | Cancelled => self.hold.timer.stop(),
                }
            }
        }
        if matches!(touch.phase, Ended | Cancelled) {
            self.touch = None;
            self.shared.held.set(None);
        }
    }

    fn cancel_press(&mut self) {
        self.hold.timer.stop();
        if self.touch.take().is_some() {
            if let Some(layer) = self.shared.held.get().and_then(|r| self.layer(r)) {
                layer.window.dispatch_event(WindowEvent::PointerExited);
            }
        } else if self.shared.held.get().is_some() {
            self.leave_layer();
        }
        self.shared.held.set(None);
        self.swallowed = false;
    }

    fn leave_layer(&mut self) {
        let old = self.hover.layer.take();
        self.exit_layer(old);
    }

    fn exit_layer(&self, role: Option<Role>) {
        if let Some(old) = role.and_then(|r| self.layer(r)) {
            old.window.dispatch_event(WindowEvent::PointerExited);
        }
    }

    fn pointer(&mut self, event: impl Fn(LogicalPosition) -> WindowEvent) {
        let to = self.shared.held.get().unwrap_or_else(|| self.under(self.pointer));
        if self.hover.layer != Some(to) {
            self.leave_layer();
            self.hover.layer = Some(to);
        }
        if let Some(l) = self.layer(to) {
            l.window.dispatch_event(event(self.local(to, self.pointer)));
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn cancel_swipe(&mut self) {
        if self.swipe.distance() != 0. {
            if let Some(callbacks) = self.shared.swipe.borrow().as_ref() {
                callbacks.show(0.);
            }
        }
        self.swipe.cancel();
    }

    #[cfg(not(target_os = "macos"))]
    fn swipe_motion(&mut self, phase: winit::event::TouchPhase, delta: MouseScrollDelta, pixels: (f32, f32), role: Role, position: LogicalPosition) -> bool {
        use winit::event::TouchPhase::*;
        let shared = &self.shared;
        let callbacks = shared.swipe.borrow();
        let Some(callbacks) = callbacks.as_ref() else { return false };
        let before = self.swipe.distance();
        let action = self.swipe.motion(Instant::now(), phase, delta, pixels, |forward| {
            self.focused && !shared.hidden.get() && self.modifiers.is_empty()
                && !self.swallowed && role == Role::Page && callbacks.available(shared, forward)
                && shared.swipe_page_at(position)
        });
        // Keep Slint's start and end balanced, even if the first frame was
        // motionless. Stop a gliding page before changing the history entry.
        if action != swipe::Action::Scroll && matches!(phase, Started | Ended) {
            if let Some(layer) = self.layer(role) {
                let phase = if phase == Started { Started } else { Cancelled };
                layer.window.dispatch_event(wheel_event(position, 0., 0., phase, None));
            }
        }
        if let swipe::Action::Navigate(forward) = action {
            if callbacks.available(shared, forward) {
                shared.navigate(forward);
            }
        }
        if before != self.swipe.distance() {
            callbacks.show(self.swipe.distance());
        }
        action != swipe::Action::Scroll
    }

    #[cfg(target_os = "macos")]
    fn cancel_swipe(&mut self) {
        if let Some(monitor) = &self.swipe_monitor {
            monitor.cancel();
        }
    }

    fn cancel_wheel(&mut self) {
        self.cancel_swipe();
        self.cancel_scroll();
    }

    fn cancel_scroll(&mut self) {
        if let Some((role, position)) = self.wheel.start.take() {
            if let Some(layer) = self.layer(role) {
                layer.window.dispatch_event(wheel_event(position, 0., 0., winit::event::TouchPhase::Cancelled, None));
            }
        }
    }

    /// Notes the window edge under the pointer; over an edge the layers lose the pointer.
    fn find_edge(&mut self) {
        let window = self.shared.window.borrow().clone();
        let edge = window.filter(|w| self.shared.held.get().is_none() && self.shared.own_title_bar.get() && !w.is_maximized()).and_then(|_| resize_edge(self.pointer, self.logical_window()?));
        if self.edge == edge {
            return;
        }
        self.edge = edge;
        if edge.is_some() {
            self.leave_layer();
        }
        if let Some(w) = self.shared.window.borrow().as_ref() {
            w.set_cursor(edge.map_or(winit::window::CursorIcon::Default, Into::into));
        }
    }

    /// The layer keys go to: the top pill while its field is typed in, else the page.
    fn keys(&self) -> Option<Rc<Layer>> {
        self.layer(self.shared.key_layer())
    }

    fn key(&self, event: &winit::event::KeyEvent) {
        let Some(text) = key_text(event) else { return };
        // A shortcut that works wherever the keys go (Ctrl+F, Ctrl+Q) is taken before any text field sees it.
        if event.state == ElementState::Pressed {
            let mac = cfg!(target_os = "macos");
            let m = self.modifiers;
            // The other modifier (Control on macOS, the Windows or Super key elsewhere) belongs to the system.
            let other = if mac { m.control_key() } else { m.super_key() };
            let mods = crate::keys::Mods { primary: if mac { m.super_key() } else { m.control_key() }, shift: m.shift_key(), alt: m.alt_key() };
            let shortcut = self.shared.on_shortcut.borrow().clone();
            if !other && shortcut.is_some_and(|f| f(&text, mods)) {
                return;
            }
        }
        let Some(to) = self.keys() else { return };
        let e = match (event.state, event.repeat) {
            (ElementState::Pressed, false) => WindowEvent::KeyPressed { text },
            (ElementState::Pressed, true) => WindowEvent::KeyPressRepeated { text },
            (ElementState::Released, _) => WindowEvent::KeyReleased { text },
        };
        to.window.dispatch_event(e);
    }

    fn animating(&self) -> bool {
        self.shared.transition.borrow().is_some() || self.shared.sidebar.get().moving(self.shared.clock.now()) || self.shared.fading() || self.shared.layers.borrow().iter().any(|(l, r)| r.get().is_some_and(|r| self.shared.seen(r) > 0.0) && (l.window.has_active_animations() || l.dirty.get()))
    }
}

/// Whether a layer is painted this frame: when its window asked, and on every frame it animates, as Slint's
/// own backends redraw an animating window whether or not it asked. A window can animate without asking: the
/// queue's rows, a ListView's with a `z` binding, asked for nothing while a swipe's glide moved them, and the
/// queue stood still on screen until the next touch.
fn paints(asked: bool, window: &slint::Window) -> bool {
    asked || window.has_active_animations()
}

/// How far a wheel notch scrolls a window `height` logical pixels high: GTK's step on Linux, the page to
/// the power 2/3 (about 90 for a window 850 high), so nori moves as the desktop's other apps do; 60 elsewhere.
fn notch_step(height: f32) -> f32 {
    if cfg!(target_os = "linux") { height.max(1.0).powf(2.0 / 3.0) } else { 60.0 }
}

/// How far a touchpad's pixel of scroll moves a page on Linux: GTK's factor, so nori scrolls as fast as
/// the desktop's other apps (Wayland's axis values are the touchpad's own motion). Elsewhere the system
/// scales them already.
const PIXEL_SCROLL: f32 = if cfg!(target_os = "linux") { 2.5 } else { 1.0 };

/// A wheel's or touchpad's motion in logical pixels, in a window `height` logical pixels high at `scale`.
fn scroll_distance(delta: MouseScrollDelta, height: f32, scale: f32) -> (f32, f32) {
    match delta {
        MouseScrollDelta::LineDelta(x, y) => {
            let step = notch_step(height);
            (x * step, y * step)
        }
        MouseScrollDelta::PixelDelta(p) => (p.x as f32 / scale * PIXEL_SCROLL, p.y as f32 / scale * PIXEL_SCROLL),
    }
}

/// A wheel event as Slint takes it: a gesture's start with motion is the start, then the motion, as
/// Slint keeps none of a start's.
fn wheel_steps(dx: f32, dy: f32, phase: winit::event::TouchPhase) -> impl Iterator<Item = (f32, f32, winit::event::TouchPhase)> {
    use winit::event::TouchPhase::{Moved, Started};
    let split = phase == Started && (dx, dy) != (0.0, 0.0);
    let start = split.then_some((0.0, 0.0, Started));
    start.into_iter().chain(std::iter::once((dx, dy, if split { Moved } else { phase })))
}

/// Keep the gesture on the layer and shelf where it began, even if the cursor moves.
#[derive(Default)]
struct WheelGesture {
    start: Option<(Role, LogicalPosition)>,
}

impl WheelGesture {
    fn target(&mut self, phase: winit::event::TouchPhase, at: (Role, LogicalPosition)) -> (Role, LogicalPosition) {
        use winit::event::TouchPhase::*;
        match phase {
            Started => *self.start.insert(at),
            Moved => self.start.unwrap_or(at),
            Ended | Cancelled => self.start.take().unwrap_or(at),
        }
    }

    /// The Wayland hold queue drains after wheel events. A swipe may already be underway.
    #[cfg(any(target_os = "linux", test))]
    fn hold(&self) -> impl Iterator<Item = winit::event::TouchPhase> + use<> {
        use winit::event::TouchPhase::*;
        self.start.is_none().then_some([Started, Ended]).into_iter().flatten()
    }
}

// Slint only synthesizes a long press for context menus on Android.
#[derive(Default)]
struct TextHold {
    timer: slint::Timer,
    start: LogicalPosition,
}

impl TextHold {
    fn start(&mut self, at: LogicalPosition, show: impl FnMut() + 'static) {
        self.start = at;
        self.timer.start(slint::TimerMode::SingleShot, Duration::from_millis(500), show);
    }

    fn moved(&self, at: LogicalPosition) {
        if (at.x - self.start.x).hypot(at.y - self.start.y) > 8.0 {
            self.timer.stop();
        }
    }
}

fn text_menu(window: &slint::Window, at: LogicalPosition) -> bool {
    let inner = i_slint_core::window::WindowInner::from_pub(window);
    let Some(item) = inner.focus_item.borrow().upgrade() else { return false };
    let Some(input) = item.downcast::<i_slint_core::items::TextInput>() else { return false };
    let mut bounds = item.geometry();
    bounds.origin = item.map_to_window(bounds.origin);
    if input.as_pin_ref().read_only() || !item.is_visible() || !bounds.contains(i_slint_core::lengths::logical_point_from_api(at)) {
        return false;
    }
    input.as_pin_ref().select_word_on_long_press(&inner.window_adapter(), &item);
    window.dispatch_event(WindowEvent::PointerExited);
    let button = PointerEventButton::Right;
    window.dispatch_event(WindowEvent::PointerPressed { position: at, button });
    window.dispatch_event(WindowEvent::PointerReleased { position: at, button });
    true
}

fn dispatch_ime(window: &slint::Window, ime: winit::event::Ime) {
    use i_slint_core::input::{InternalKeyEvent, KeyEventType};
    use winit::event::Ime;
    let mut event = InternalKeyEvent::default();
    match ime {
        Ime::Preedit(text, selection) => {
            event.event_type = KeyEventType::UpdateComposition;
            event.preedit_text = text.into();
            event.preedit_selection = selection.map(|(a, b)| a as i32..b as i32);
        }
        Ime::Commit(text) => {
            event.event_type = KeyEventType::CommitComposition;
            event.key_event.text = text.into();
        }
        Ime::Disabled => event.event_type = KeyEventType::UpdateComposition,
        Ime::Enabled => return,
    }
    window.dispatch_event(WindowEvent::internal(event));
}

fn dispatch_touch(window: &slint::Window, at: LogicalPosition, phase: TouchPhase) {
    use i_slint_core::input::BackendMouseEvent;
    let position = i_slint_core::lengths::logical_point_from_api(at);
    let button = PointerEventButton::Left;
    // Slint reserves zero for the mouse. A finger can pan lists where mouse drags reorder rows.
    let touch_finger_id = 1;
    let event = match phase {
        TouchPhase::Started => BackendMouseEvent::Pressed { position, button, click_count: 0, touch_finger_id },
        TouchPhase::Moved => BackendMouseEvent::Moved { position, touch_finger_id },
        TouchPhase::Ended => BackendMouseEvent::Released { position, button, click_count: 0, touch_finger_id },
        // A release at the last position would click the item under the finger.
        TouchPhase::Cancelled => BackendMouseEvent::Exit,
    };
    window.dispatch_event(WindowEvent::internal(event));
    if phase == TouchPhase::Ended {
        window.dispatch_event(WindowEvent::PointerExited);
    }
}

fn wheel_event(position: LogicalPosition, dx: f32, dy: f32, phase: winit::event::TouchPhase, event_time: Option<Duration>) -> WindowEvent {
    use i_slint_core::input::{BackendMouseEvent, TouchPhase};
    let phase = match phase {
        winit::event::TouchPhase::Started => TouchPhase::Started,
        winit::event::TouchPhase::Moved => TouchPhase::Moved,
        winit::event::TouchPhase::Ended => TouchPhase::Ended,
        winit::event::TouchPhase::Cancelled => TouchPhase::Cancelled,
    };
    WindowEvent::internal(BackendMouseEvent::Wheel {
        position: i_slint_core::lengths::logical_point_from_api(position), delta_x: dx, delta_y: dy, phase,
        event_time: event_time.map(Into::into),
    })
}

/// Whether a synthetic key event is a key pressed before the window had the focus. X11 and Windows send a
/// press for each key held as the focus comes, on X11 before the modifiers: Super+5, switching to nori's
/// workspace, would come as a 5 typed alone. The modifiers pass, as Slint counts them from their presses.
fn held_from_before(key: &WKey, state: ElementState) -> bool {
    let modifier = matches!(key, WKey::Named(NamedKey::Shift | NamedKey::Control | NamedKey::Alt | NamedKey::AltGraph | NamedKey::Super | NamedKey::Meta));
    state == ElementState::Pressed && !modifier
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
            NamedKey::ContextMenu => named(Key::Menu),
            NamedKey::F1 => named(Key::F1),
            NamedKey::F2 => named(Key::F2),
            NamedKey::F3 => named(Key::F3),
            NamedKey::F4 => named(Key::F4),
            NamedKey::F5 => named(Key::F5),
            NamedKey::F6 => named(Key::F6),
            NamedKey::F7 => named(Key::F7),
            NamedKey::F8 => named(Key::F8),
            NamedKey::F9 => named(Key::F9),
            NamedKey::F10 => named(Key::F10),
            NamedKey::F11 => named(Key::F11),
            NamedKey::F12 => named(Key::F12),
            _ => None,
        },
        WKey::Character(c) => Some(event.text.as_ref().filter(|t| !t.is_empty() && !t.chars().any(char::is_control)).map_or_else(|| c.as_str().into(), |t| t.as_str().into())),
        _ => None,
    }
}

const TITLE: &str = "nori";

/// The smallest window, logical px.
const MIN_SIZE: (f64, f64) = (500.0, 560.0);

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

    fn new_events(&mut self, el: &ActiveEventLoop, cause: winit::event::StartCause) {
        nori_host::desktop::watch::woke();
        contained(|| self.0.new_events(el, cause));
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
        nori_host::desktop::watch::waits();
    }
}

/// The window made, shown and hidden.
impl Runner {
    fn attributes(&self, el: &ActiveEventLoop) -> WindowAttributes {
        let attrs = WindowAttributes::default().with_title(TITLE)
            .with_min_inner_size(winit::dpi::LogicalSize::new(MIN_SIZE.0, MIN_SIZE.1));
        #[cfg(target_os = "linux")]
        // X11's class and Wayland's app id use the same name.
        let attrs = winit::platform::x11::WindowAttributesExtX11::with_name(attrs, crate::APP_ID, "nori");
        #[cfg(not(target_os = "macos"))]
        let attrs = attrs.with_decorations(!self.shared.own_title_bar.get());
        #[cfg(target_os = "windows")]
        let attrs = winit::platform::windows::WindowAttributesExtWindows::with_undecorated_shadow(attrs, true);
        #[cfg(target_os = "macos")]
        let attrs = {
            use winit::platform::macos::WindowAttributesExtMacOS;
            attrs.with_titlebar_transparent(true).with_fullsize_content_view(true).with_title_hidden(true)
        };
        self.placement.apply(el, attrs)
    }

    /// The driver gives no window it can draw in (updated under a running system, none for this container).
    /// It ends as a crash in its drawing step, which the watcher starts again after to draw another way, on
    /// the CPU at last; with none left, the app ends.
    fn undrawable(&self, el: &ActiveEventLoop, what: &'static str, error: &str) {
        nori_core::alog::info(&format!("{what}: {error}"));
        nori_core::alog::crash(nori_core::alog::CrashEvent::GpuFailed { what, error });
        if self.first_frame.is_some() {
            nori_host::desktop::watch::end_gpu_lost();
        }
        el.exit();
    }

    fn open_window(&mut self, el: &ActiveEventLoop) {
        let attrs = self.attributes(el)
            .with_window_icon(crate::icon::rgba().and_then(|px| winit::window::Icon::from_rgba(px, crate::icon::SIDE, crate::icon::SIDE).ok()));
        #[cfg(all(feature = "test-control", target_os = "linux"))]
        let attrs = if std::env::var_os("NORI_TEST_OFFSCREEN").is_some() {
            use winit::platform::x11::WindowAttributesExtX11;
            attrs.with_override_redirect(true).with_position(winit::dpi::PhysicalPosition::new(-4096, -4096)).with_active(false)
        } else {
            attrs
        };
        #[cfg(target_os = "linux")]
        let attrs = {
            self.first_frame = self.shared.gpu.step().and_then(nori_core::recovery::step);
            match gl::window_attributes(el, attrs) {
                Ok(attrs) => attrs,
                Err(e) => return self.undrawable(el, "no window visual", &e.to_string()),
            }
        };
        let window = match el.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                nori_core::alog::info(&format!("no window: {e}"));
                el.exit();
                return;
            }
        };
        nori_core::alog::crash(nori_core::alog::CrashEvent::GpuStage(nori_core::alog::GpuStage::WindowMade));
        #[cfg(not(target_os = "linux"))]
        {
            self.first_frame = self.shared.gpu.step().and_then(nori_core::recovery::step);
        }
        match Draw::new(&self.shared.gpu, window.clone(), &self.shared.proxy) {
            Ok(d) => self.draw = Some(d),
            Err(e) => return self.undrawable(el, "the window cannot be drawn", &e.to_string()),
        }
        #[cfg(target_os = "macos")]
        {
            self.swipe_monitor = macos_window(&window, &self.shared);
            // Let AppKit finish launching and install the menu before switching Spaces.
            // Entering during launch can leave the native title bar pinned over the page.
            if let Some(mode) = self.placement.initial_fullscreen() {
                let window = window.clone();
                let _ = self.shared.proxy.send_event(Wake::Call(Box::new(move || {
                    window.set_fullscreen(Some(mode));
                })));
            }
        }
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
            use winit::raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
            let wayland = match window.display_handle().map(|h| h.as_raw()) {
                Ok(RawDisplayHandle::Wayland(w)) => Some(w.display),
                _ => None,
            };
            if wayland.is_none() {
                self.placement.enter_fullscreen(&window);
                self.mapped = placement::Mapped::of(&window);
            }
            *self.shared.clipboard.borrow_mut() = SystemClipboard::wayland(&window);
            // SAFETY: winit owns the display until the event loop ends. We release it in exiting.
            self.wayland = wayland.and_then(|d| unsafe { wayland::Wayland::new(d.as_ptr()) });
        }
        self.install_window(window);
        self.shared.menu.install();
        wake(&self.shared);
    }

    fn update_window_state(&mut self, window: &WinitWindow) {
        #[cfg(target_os = "macos")]
        if let Some(ns) = macos_view(window).and_then(|view| view.window()) {
            // The empty toolbar positions the traffic lights, but AppKit paints it over
            // nori's navigation and player tabs in full screen. The native style already
            // reflects the new layout during resize, before winit finishes the transition.
            let visible = !ns.styleMask().contains(objc2_app_kit::NSWindowStyleMask::FullScreen);
            if self.shared.traffic_lights.replace(visible) != visible {
                use objc2::MainThreadOnly;
                let toolbar = visible.then(|| objc2_app_kit::NSToolbar::new(ns.mtm()));
                ns.setToolbar(toolbar.as_deref());
            }
        }
        let maximized = window.is_maximized();
        self.placement.remember(window, maximized);
        if self.shared.maximized.replace(maximized) != maximized {
            let f = self.shared.on_maximized.borrow().clone();
            if let Some(f) = f { f(maximized); }
        }
    }

    fn install_window(&mut self, window: Arc<WinitWindow>) {
        self.shared.clock.set_refresh(window.current_monitor().and_then(|m| m.refresh_rate_millihertz()));
        let size = window.inner_size();
        self.shared.size.set(PhysicalSize::new(size.width, size.height));
        self.update_window_state(&window);
        *self.shared.window.borrow_mut() = Some(window);
        self.shared.sync_ime(true);
        relayout(&self.shared);
    }

    /// winit waits for the new surface's initial configure and owns its frame callbacks.
    /// The old window stays alive until EGL has switched drawables.
    #[cfg(target_os = "linux")]
    fn reopen(&mut self, el: &ActiveEventLoop) -> Result<(), String> {
        let attrs = self.attributes(el);
        let window = Arc::new(el.create_window(attrs).map_err(|e| e.to_string())?);
        self.draw.as_ref().ok_or("no renderer")?.replace_window(window.clone())?;
        self.install_window(window);
        Ok(())
    }

    fn show_window(&mut self, el: &ActiveEventLoop, ask: Option<Ask>, activation: Option<String>) {
        #[cfg(not(target_os = "linux"))]
        let _ = (el, activation);
        #[cfg(target_os = "linux")]
        if self.wayland.is_some() && self.shared.hidden.get() {
            if let Err(e) = self.reopen(el) {
                nori_core::alog::info(&format!("cannot reopen the window: {e}"));
                if let Some(ask) = ask { ask.decline(); }
                return;
            }
        }
        // Restoring a window may deliver events before this call returns.
        let window = self.shared.window.borrow().clone();
        let Some(w) = window else { return };
        #[cfg(target_os = "linux")]
        if let Some(wayland) = &mut self.wayland {
            wayland.show(&w, ask, activation);
            if self.shared.hidden.replace(false) {
                set_occluded(&self.shared, false);
                redraw(&self.shared);
            }
            return;
        }
        let hidden = self.shared.hidden.replace(false);
        #[cfg(target_os = "macos")]
        if let Some(mtm) = objc2::MainThreadMarker::new() {
            objc2_app_kit::NSApplication::sharedApplication(mtm).unhide(None);
        }
        w.set_visible(true);
        w.set_minimized(false);
        w.focus_window();
        if hidden {
            set_occluded(&self.shared, false);
            redraw(&self.shared);
        }
        if let Some(ask) = ask {
            ask.answer();
        }
    }

    /// Takes the window off screen: hidden, on macOS the app hidden, so the Dock shows it again, and on
    /// Wayland its surface unmapped.
    fn hide_window(&mut self) {
        let window = self.shared.window.borrow().clone();
        let Some(w) = window else { return };
        if !self.shared.hidden.get() {
            self.update_window_state(&w);
        }
        self.shared.hidden.set(true);
        // Nothing is drawn while hidden, and the window's thread is not stuck.
        self.first_frame = None;
        self.cancel_press();
        self.leave_layer();
        self.cancel_wheel();
        self.edge = None;
        set_occluded(&self.shared, true);
        #[cfg(target_os = "linux")]
        if let Some(wayland) = &mut self.wayland {
            wayland.unmap(&w);
            return;
        }
        #[cfg(target_os = "macos")]
        if let Some(mtm) = objc2::MainThreadMarker::new() {
            objc2_app_kit::NSApplication::sharedApplication(mtm).hide(None);
            return;
        }
        w.set_visible(false);
    }
}

impl ApplicationHandler<Wake> for Runner {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.shared.window.borrow().is_none() {
            self.open_window(el);
        }
    }

    fn exiting(&mut self, _: &ActiveEventLoop) {
        // Slint hides its layers after run_app returns. A redraw then would send to
        // winit's closed X11 event loop. Stop drawing before the shutdown hooks run.
        self.shared.occluded.set(true);
        // Gone at once: what is left to do (the queue kept, the audio stopped, the database written) shows
        // no window that stops answering, and an end that hangs is cut short.
        if let Some(window) = self.shared.window.borrow().as_ref() {
            if !self.shared.hidden.get() {
                self.placement.remember(window, window.is_maximized());
            }
            window.set_visible(false);
            if let Err(e) = self.placement.save(&self.shared.window_file) {
                nori_core::alog::info(&format!("cannot save window placement: {e}"));
            }
        }
        nori_host::desktop::watch::ending();
        // Steps still running (a moving cover playing) end with the app: no crash of theirs.
        nori_core::recovery::ended();
        let clipboard = self.shared.clipboard.borrow_mut().take();
        #[cfg(target_os = "linux")]
        let ended = clipboard.is_none_or(SystemClipboard::end);
        #[cfg(not(target_os = "linux"))]
        drop(clipboard);
        #[cfg(target_os = "linux")]
        self.wayland.take();
        let f = self.shared.on_exit.borrow_mut().take();
        if let Some(f) = f {
            f();
        }
        // The loop closes the connection next, which that clipboard still reads: everything is kept, so it
        // ends here instead.
        #[cfg(target_os = "linux")]
        if !ended {
            std::process::exit(0);
        }
    }

    /// Slint's clock is set to now as the loop wakes, before any event is handled, as Slint's own backend
    /// does: an animation a wake starts (a search's answer, a click) after the loop slept would otherwise
    /// start at the time it fell asleep, and its first frame would jump by the whole sleep.
    fn new_events(&mut self, _: &ActiveEventLoop, _: winit::event::StartCause) {
        slint::platform::update_timers_and_animations();
    }

    fn user_event(&mut self, el: &ActiveEventLoop, event: Wake) {
        match event {
            Wake::Call(f) => f(),
            Wake::Quit => el.exit(),
            #[cfg(target_os = "linux")]
            Wake::ColorScheme(dark) => {
                if self.shared.portal_dark.replace(dark) != dark {
                    wake(&self.shared);
                }
            }
            #[cfg(target_os = "macos")]
            Wake::CancelWheel => self.cancel_scroll(),
            #[cfg(not(target_os = "linux"))]
            Wake::Drawn => {
                if self.shared.frames.borrow_mut().drawn() {
                    redraw(&self.shared);
                }
            }
            Wake::Show { ask, activation } => self.show_window(el, ask, activation),
            Wake::Hide => self.hide_window(),
            Wake::Rest => {
                if let Some(d) = self.draw.as_mut().filter(|_| self.shared.occluded.get()) {
                    d.release(&self.shared);
                }
                trim_heap();
            }
            Wake::Toggle(activation) => {
                if self.focused && !self.shared.hidden.get() {
                    self.hide_window();
                } else {
                    self.show_window(el, None, activation);
                }
            }
        }
    }

    fn window_event(&mut self, _: &ActiveEventLoop, id: WindowId, event: winit::event::WindowEvent) {
        use winit::event::WindowEvent as E;
        // Events for the previous Wayland window can still be queued.
        if self.shared.window.borrow().as_ref().is_some_and(|window| window.id() != id) {
            return;
        }
        if matches!(event, E::MouseInput { .. } | E::KeyboardInput { .. } | E::CursorLeft { .. } | E::ModifiersChanged(_)) {
            self.cancel_swipe();
        }
        match event {
            E::CloseRequested => close(&self.shared),
            E::Occluded(o) => {
                if o {
                    // Nothing is drawn while hidden, and the window's thread is not stuck.
                    self.first_frame = None;
                } else {
                    // On macOS the Dock shows a hidden app again by itself.
                    self.shared.hidden.set(false);
                }
                set_occluded(&self.shared, o);
                redraw(&self.shared);
            }
            E::Resized(_) | E::Moved(_) => {
                let window = self.shared.window.borrow().clone();
                if let Some(w) = window.filter(|_| !self.shared.hidden.get()) {
                    self.update_window_state(&w);
                }
                if let E::Resized(size) = event {
                    // How Windows tells of a window minimized and restored: there is no Occluded.
                    #[cfg(target_os = "windows")]
                    {
                        let minimized = size.width == 0 || size.height == 0;
                        if minimized {
                            self.first_frame = None;
                        }
                        set_occluded(&self.shared, minimized || self.shared.hidden.get());
                        if minimized {
                            return;
                        }
                    }
                    self.shared.size.set(PhysicalSize::new(size.width, size.height));
                    redraw(&self.shared);
                }
            }
            // The size that goes with the new scale comes after, in Resized: the next frame lays the layers out.
            E::ScaleFactorChanged { .. } => redraw(&self.shared),
            E::Focused(on) => {
                self.focused = on;
                if !on {
                    self.cancel_press();
                    self.cancel_wheel();
                }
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
            E::Touch(touch) => self.touch(touch),
            E::MouseInput { .. } | E::MouseWheel { .. } if self.touch.is_some() => {}
            E::CursorMoved { position, .. } => {
                self.pointer = self.logical_position(position);
                if self.touch.is_some() { return; }
                self.find_edge();
                if self.edge.is_none() {
                    self.pointer(|position| WindowEvent::PointerMoved { position });
                }
            }
            E::CursorEntered { .. } => self.hover.outside = false,
            E::CursorLeft { .. } => {
                self.edge = None;
                let exited = self.hover.left(self.shared.held.get());
                self.exit_layer(exited);
            }
            E::MouseInput { state: ElementState::Pressed, button: button @ (MouseButton::Back | MouseButton::Forward), .. } => {
                self.shared.navigate(button == MouseButton::Forward);
            }
            E::MouseInput { state, button, .. } => {
                let button = match button {
                    MouseButton::Left => PointerEventButton::Left,
                    MouseButton::Right => PointerEventButton::Right,
                    MouseButton::Middle => PointerEventButton::Middle,
                    _ => PointerEventButton::Other,
                };
                match state {
                    // The system's resize loop takes the release.
                    ElementState::Pressed if self.edge.is_some() => {
                        if let (Some(edge), Some(w), PointerEventButton::Left) = (self.edge, self.shared.window.borrow().as_ref(), button) {
                            let _ = w.drag_resize_window(edge);
                        }
                    }
                    ElementState::Released if self.edge.is_some() && self.shared.held.get().is_none() => {}
                    ElementState::Pressed => {
                        if !self.begin_press(self.pointer) {
                            self.swallowed = true;
                            return;
                        }
                        self.pointer(|position| WindowEvent::PointerPressed { position, button });
                    }
                    ElementState::Released if std::mem::take(&mut self.swallowed) => {}
                    ElementState::Released => {
                        self.pointer(|position| WindowEvent::PointerReleased { position, button });
                        self.shared.held.set(None);
                        let exited = self.hover.released();
                        self.exit_layer(exited);
                    }
                }
            }
            E::MouseWheel { delta, phase, .. } => {
                let scale = self.shared.window.borrow().as_ref().map_or(1.0, |w| w.scale_factor()) as f32;
                let (dx, dy) = scroll_distance(delta, self.shared.size.get().height as f32 / scale, scale);
                #[cfg(target_os = "linux")]
                let time = self.wayland.as_mut().and_then(|h| h.wheel_time(phase));
                #[cfg(not(target_os = "linux"))]
                let time = None;
                let role = self.shared.held.get().unwrap_or_else(|| self.under(self.pointer));
                let at = (role, self.local(role, self.pointer));
                let (role, position) = self.wheel.target(phase, at);
                #[cfg(not(target_os = "macos"))]
                if self.swipe_motion(phase, delta, (dx, dy), role, position) {
                    return;
                }
                if let Some(layer) = self.layer(role) {
                    for (dx, dy, phase) in wheel_steps(dx, dy, phase) {
                        layer.window.dispatch_event(wheel_event(position, dx, dy, phase, time));
                    }
                }
            }
            E::ModifiersChanged(m) => self.modifiers = m.state(),
            E::KeyboardInput { event, is_synthetic, .. } => match event.logical_key {
                WKey::Named(key @ (NamedKey::BrowserBack | NamedKey::BrowserForward)) => {
                    if !is_synthetic && event.state == ElementState::Pressed && !event.repeat {
                        self.shared.navigate(key == NamedKey::BrowserForward);
                    }
                }
                _ if is_synthetic && held_from_before(&event.logical_key, event.state) => {}
                _ => self.key(&event),
            },
            E::Ime(ime) => {
                if let Some(to) = self.keys() { dispatch_ime(&to.window, ime); }
            }
            E::RedrawRequested => {
                if !self.shared.asked.take() {
                    self.shared.whole.set(true);
                }
                let now = Instant::now();
                if !self.shared.frames.borrow_mut().begin(now, self.shared.clock.at(now)) { return; }
                slint::platform::update_timers_and_animations();
                if self.shared.occluded.get() {
                    self.first_frame = None;
                    return;
                }
                // Minimized or on another desktop: winit tells only of its return (Occluded(false)).
                #[cfg(target_os = "linux")]
                if self.mapped.as_mut().is_some_and(|m| m.gone(now)) {
                    self.first_frame = None;
                    set_occluded(&self.shared, true);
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
                    let drawn = d.frame(&self.shared, win);
                    if drawn.is_ok() {
                        self.shared.frames.borrow_mut().failed = 0;
                    }
                    match drawn {
                        Ok(true) => {
                            self.shared.awaiting_page.set(false);
                            self.first_frame = None;
                            #[cfg(target_os = "linux")]
                            if let (Some(wayland), Some(window)) = (&mut self.wayland, self.shared.window.borrow().as_ref()) {
                                wayland.presented(window);
                            }
                        }
                        // Drawn again soon: the first frame is still coming, not hung.
                        Ok(false) => self.first_frame.iter().for_each(nori_core::recovery::Running::renew),
                        Err(e) => {
                            if self.shared.frames.borrow_mut().failed(Instant::now()) {
                                nori_core::alog::info(&format!("the window was not drawn: {e}"));
                            }
                            if self.first_frame.is_some() {
                                nori_core::alog::crash(nori_core::alog::CrashEvent::GpuFailed { what: "the first frame was not drawn", error: &e });
                            }
                            #[cfg(target_os = "linux")]
                            if self.wayland.as_ref().is_some_and(|w| w.awaiting_show()) {
                                self.hide_window();
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        #[cfg(target_os = "linux")]
        if self.wayland.as_mut().is_some_and(|h| h.began()) {
            // Fingers on the pad: a scroll still gliding stops where it is.
            for phase in self.wheel.hold() {
                self.pointer(|position| wheel_event(position, 0.0, 0.0, phase, None));
            }
        }
        #[cfg(not(target_os = "macos"))]
        if self.swipe.deadline().is_some_and(|end| end <= Instant::now()) {
            self.cancel_swipe();
        }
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
        #[cfg(not(target_os = "macos"))]
        let next = next.into_iter().chain(self.swipe.deadline()).min();
        el.set_control_flow(match next {
            Some(at) => ControlFlow::WaitUntil(at),
            None => ControlFlow::Wait,
        });
    }
}

pub(crate) const PILL_TINT: f32 = 0.40;

/// Leave headroom for the thin strokes of the seal and output glyph. Their
/// antialiased pixels lose contrast when the bar is composited over the glass.
fn pill_light(page: u32, idle: u32) -> [f32; 4] {
    use nori_look::color::luminance;
    let (base, ink) = (luminance(page), luminance(idle));
    let limit = if ink > base { base.max((ink + 0.05) / 3.5 - 0.05) } else { base.min((ink + 0.05) * 3.5 - 0.05) };
    [base, limit, 1.0 - PILL_TINT, 0.0]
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

/// Background and controls share the same mask, including on software renderers.
fn pill_uniforms(rect: [f32; 4], radius: f32, [r, g, b]: [f32; 3], [w, h]: [f32; 2], gone: [f32; 4], raised: &[Raised], scale: f32) -> Uniforms {
    let u = uniforms(rect, [w, h, w, h], [radius, 0.0, 0.0, 0.0], [r, g, b, 0.0], [0.0; 4], gone);
    with_raised(u, raised, scale)
}

/// Where a window's menus and hints are open (each fills its popup).
fn popups(window: &slint::Window) -> Vec<Raised> {
    i_slint_core::window::WindowInner::from_pub(window).active_popups().iter().filter_map(|p| {
        let i_slint_core::window::PopupWindowLocation::ChildWindow(at) = p.location else { return None };
        let size = i_slint_core::item_tree::ItemRc::new_root(p.component.clone()).geometry().size;
        let (edge, radius) = if matches!(p.window_kind, i_slint_core::window::WindowKind::ToolTip) { (HINT_EDGE, HINT_RADIUS) } else { (0.0, MENU_RADIUS) };
        Some(Raised { rect: [at.x - edge, at.y - edge, size.width + 2.0 * edge, size.height + 2.0 * edge], radius })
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

#[cfg(target_os = "macos")]
fn macos_view(window: &WinitWindow) -> Option<&objc2_app_kit::NSView> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = window.window_handle().ok()?;
    let RawWindowHandle::AppKit(h) = handle.as_raw() else { return None };
    // SAFETY: winit's AppKit handle is the content view, alive as long as the window.
    Some(unsafe { h.ns_view.cast().as_ref() })
}

/// Install native swipe tracking and use unified spacing for the windowed toolbar.
#[cfg(target_os = "macos")]
fn macos_window(window: &WinitWindow, shared: &Rc<Shared>) -> Option<swipe::Monitor> {
    use objc2_app_kit::{NSView, NSWindowToolbarStyle};
    let view = macos_view(window)?;
    let ns = view.window()?;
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
    swipe::Monitor::install(shared, ns)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Super+5 back to nori's workspace on X11: the 5 still held comes as the focus does, ahead of Super.
    #[test]
    fn keys_held_as_the_focus_comes_are_not_typed() {
        let five = WKey::Character("5".into());
        assert!(held_from_before(&five, ElementState::Pressed));
        assert!(!held_from_before(&five, ElementState::Released), "let go as the focus leaves");
        for m in [NamedKey::Super, NamedKey::Control, NamedKey::Shift, NamedKey::Alt] {
            assert!(!held_from_before(&WKey::Named(m), ElementState::Pressed), "{m:?} counts for the next key");
        }
    }

    #[test]
    fn the_first_window_fits_the_screen() {
        for (screen, size) in [
            (None, (1280.0, 820.0)),
            (Some((1920.0, 1080.0)), (1280.0, 820.0)),
            // A 1366 by 768 laptop at 100 %: the player stays above the taskbar.
            (Some((1366.0, 768.0)), (1256.72, 652.8)),
            // An 800 by 600 screen: narrower than the old 1000 px least width, it now fits.
            (Some((800.0, 600.0)), (736.0, MIN_SIZE.1)),
        ] {
            let (w, h) = first_size(screen);
            assert_eq!(((w * 100.0).round() / 100.0, (h * 100.0).round() / 100.0), size, "{screen:?}");
        }
    }

    #[test]
    fn pills_centre_in_the_window_and_stop_at_their_width() {
        let wide = pill_rect(Role::Player, LogicalSize::new(1600.0, 900.0), SIDE, 0.0);
        assert_eq!((wide.x, wide.w, wide.h), ((1600.0 - PILL_MAX_W) / 2.0, PILL_MAX_W, PLAYER_H));
        assert_eq!(wide.y + wide.h + PLAYER_BOTTOM, 900.0);
        let narrow = pill_rect(Role::Player, LogicalSize::new(900.0, 600.0), SIDE, 0.0);
        assert_eq!((narrow.x, narrow.w), (SIDE, 900.0 - 2.0 * SIDE));
        let corner = CAPTION_W + CAPTION_GAP;
        let top = pill_rect(Role::Top, LogicalSize::new(1600.0, 800.0), corner, 0.0);
        assert_eq!((top.x, top.y, top.w, top.h), ((1600.0 - PILL_MAX_W) / 2.0, TOP_Y, PILL_MAX_W, TOP_H), "the player's edges where the corners are clear");
        let tight = pill_rect(Role::Top, LogicalSize::new(860.0, 600.0), corner, 0.0);
        let caption = layer_rect(Role::Caption, LogicalSize::new(860.0, 600.0), corner, 0.0);
        if !cfg!(target_os = "macos") {
            assert!(tight.x + tight.w + CAPTION_GAP <= caption.x, "clear of the caption buttons");
        }
    }

    #[test]
    fn beside_the_sidebar_the_pills_centre_on_the_page() {
        let wide = pill_rect(Role::Player, LogicalSize::new(1440.0, 900.0), SIDE, 352.0);
        assert_eq!((wide.x, wide.w), ((1088.0 - PILL_MAX_W) / 2.0, PILL_MAX_W));
        let window = LogicalSize::new(1000.0, 700.0);
        let player = pill_rect(Role::Player, window, SIDE, 352.0);
        assert_eq!((player.x, player.w), (SIDE, 648.0 - 2.0 * SIDE));
        let corner = CAPTION_W + CAPTION_GAP;
        let top = pill_rect(Role::Top, window, corner, 352.0);
        let clear = if cfg!(target_os = "macos") { corner } else { SIDE };
        assert_eq!((top.x, top.x + top.w), (clear, 648.0 - SIDE), "the caption buttons stand over the sidebar");
    }

    /// The top pill keeps clear of the window's controls only on their side: on the other, it reaches as far as
    /// the player pill, so a narrow window's top pill keeps the room for its tabs and search.
    #[test]
    fn the_top_pill_gives_way_only_beside_the_window_controls() {
        let corner = CAPTION_W + CAPTION_GAP;
        for width in [528.0, 860.0, 1280.0] {
            let window = LogicalSize::new(width, 800.0);
            let (top, player) = (pill_rect(Role::Top, window, corner, 0.0), pill_rect(Role::Player, window, corner, 0.0));
            let (open, walled) = if cfg!(target_os = "macos") {
                ((top.x + top.w, player.x + player.w), (top.x, corner.max(player.x)))
            } else {
                ((top.x, player.x), (top.x + top.w, (width - corner).min(player.x + player.w)))
            };
            assert_eq!(open.0, open.1, "the open side lines up with the player at {width}");
            assert_eq!(walled.0, walled.1, "clear of the controls at {width}");
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn top_pill_clears_the_traffic_lights_with_the_sidebar_open() {
        for width in [1000.0, 1280.0, 1728.0] {
            for sidebar in [0.0, 352.0] {
                let top = pill_rect(Role::Top, LogicalSize::new(width, 720.0), TRAFFIC, sidebar);
                assert!(top.x >= TRAFFIC && top.x + top.w <= width - sidebar);
            }
        }
    }

    #[test]
    fn the_sidebar_slides_to_its_width_and_stops() {
        let t = Instant::now();
        let sliding = Sidebar { from: 0.0, to: 352.0, since: Some(t) };
        assert_eq!(sliding.at(t), 0.0);
        let half = sliding.at(t + SLIDE / 2);
        assert!(half > 176.0 && half < 352.0, "slowing as it ends: {half}");
        assert!(sliding.moving(t + SLIDE / 2));
        assert_eq!(sliding.at(t + SLIDE), 352.0);
        assert!(!sliding.moving(t + SLIDE));
        assert_eq!(Sidebar { since: None, ..sliding }.at(t), 352.0, "at once");
    }

    #[test]
    fn a_press_near_the_windows_edge_resizes_it() {
        use winit::window::ResizeDirection as D;
        let window = LogicalSize::new(1000.0, 600.0);
        for ((x, y), edge) in [
            ((500.0, 300.0), None),
            ((500.0, 2.0), Some(D::North)),
            ((999.0, 300.0), Some(D::East)),
            ((500.0, 598.0), Some(D::South)),
            ((0.0, 300.0), Some(D::West)),
            ((1.0, 1.0), Some(D::NorthWest)),
            // Along an edge, near a corner: the corner.
            ((10.0, 2.0), Some(D::NorthWest)),
            ((998.0, 590.0), Some(D::SouthEast)),
            ((995.0, 3.0), Some(D::NorthEast)),
            ((2.0, 590.0), Some(D::SouthWest)),
            // Near a corner but off both edges: inside.
            ((10.0, 10.0), None),
        ] {
            assert_eq!(resize_edge(LogicalPosition::new(x, y), window), edge, "{x}, {y}");
        }
    }

    #[test]
    fn a_fade_runs_from_the_windows_edge_to_a_reach_past_the_pill() {
        let window = LogicalSize::new(1280.0, 800.0);
        let bottom = fade_of(Role::Player, window, SIDE, 0.0);
        let pill = pill_rect(Role::Player, window, SIDE, 0.0);
        assert_eq!(bottom.strip.y + bottom.strip.h, 800.0);
        assert!(!bottom.top);
        // The pill's outer side is `at` of the way up the strip's height from where the ramp begins.
        let from_top_of_strip = pill.y - bottom.strip.y;
        assert!((from_top_of_strip - (EDGE_REACH + FADE_PAD)).abs() < 1e-3, "{from_top_of_strip}");
        assert!((bottom.at - EDGE_REACH / bottom.strip.h).abs() < 1e-6);
        let top = fade_of(Role::Top, window, SIDE, 0.0);
        assert!(top.top && top.strip.y == 0.0);
        assert_eq!(fade_of(Role::Top, window, SIDE, 352.0).strip.w, 1280.0 - 352.0, "the sidebar unfaded");
    }

    #[test]
    fn tint_blending_follows_window_width_in_logical_pixels() {
        let map = |w, h, scale| tint_sizes(PhysicalSize::new(w, h), scale)[2];
        let tablet = map(768, 1024, 1.0);
        assert_eq!(tablet, map(1536, 2048, 2.0));
        let wide = map(1440, 900, 1.0);
        assert!(1440 / wide.width > 768 / tablet.width);
        assert_eq!(map(1, 1, 1.0), PhysicalSize::new(1, 1));
    }

    #[test]
    fn the_blur_level_follows_the_screens_density() {
        let (one, two) = (blur_level(1.0), blur_level(2.0));
        assert!((two - one - 1.0).abs() < 1e-5, "twice the pixels, one level more");
        assert_eq!(two.floor() as u32, PYRAMID_LEVELS, "2× uses the deepest blur level");
    }

    #[test]
    fn redraw_bursts_wait_for_the_next_frame() {
        let now = Instant::now();
        let next = now + Duration::from_millis(16);
        let mut frames = FrameSchedule { next: now, pending: false, in_flight: false, failed: 0 };
        assert!(frames.begin(now, next));
        assert_eq!(frames.deadline(), None);
        for ms in [1, 4, 8, 15] {
            assert!(!frames.request(now + Duration::from_millis(ms)));
            assert!(!frames.begin(now + Duration::from_millis(ms), next));
            assert_eq!(frames.deadline(), Some(next));
        }
        assert!(frames.begin(next, next + Duration::from_millis(16)));
        assert_eq!(frames.deadline(), None);
        assert!(frames.request(now + Duration::from_millis(160)));
    }

    /// An animation draws a frame for every refresh, though the event loop wakes a little after each is due.
    #[test]
    fn late_wakes_never_add_up_to_a_missed_refresh() {
        let clock = FrameClock::new();
        clock.set_refresh(Some(60_000));
        let mut frames = FrameSchedule { next: clock.origin, pending: false, in_flight: false, failed: 0 };
        let mut now = clock.origin + Duration::from_millis(5);
        let mut shown = Vec::new();
        for _ in 0..600 {
            let shows = clock.at(now);
            assert!(frames.begin(now, shows));
            shown.push(shows);
            assert!(!frames.request(now));
            now = frames.deadline().unwrap() + Duration::from_micros(300);
        }
        let period = clock.period.get();
        for pair in shown.windows(2) {
            assert!((pair[1] - pair[0]).abs_diff(period) < Duration::from_micros(1), "{:?} between two frames", pair[1] - pair[0]);
        }
    }

    #[test]
    fn words_step_evenly_at_any_refresh_rate() {
        for (rate, step) in [(None, 16), (Some(60_000), 16), (Some(75_000), 13), (Some(120_000), 16), (Some(144_000), 13), (Some(240_000), 16)] {
            let clock = FrameClock::new();
            clock.set_refresh(rate);
            assert_eq!(clock.step_ms(), step, "at {rate:?}");
        }
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn a_frame_waits_until_the_gpu_drew_the_last() {
        let now = Instant::now();
        let mut frames = FrameSchedule { next: now, pending: false, in_flight: false, failed: 0 };
        assert!(frames.begin(now, now));
        frames.in_flight = true;
        assert!(!frames.request(now), "no frame while the last is drawn");
        assert!(!frames.begin(now, now));
        assert_eq!(frames.deadline(), None, "nothing to wake for until the GPU is done");
        assert!(frames.drawn(), "the frame asked for meanwhile follows");
        assert!(frames.begin(now, now));
        frames.in_flight = true;
        assert!(!frames.drawn(), "none asked for, none drawn");
    }

    #[test]
    fn animations_are_read_at_the_refresh_a_frame_shows() {
        let clock = FrameClock::new();
        let at = |us: u64| clock.origin + Duration::from_micros(us);
        assert_eq!(clock.at(at(5_000)), at(5_000), "no monitor known yet: the time as it is");
        clock.set_refresh(Some(50_000));
        for us in [0, 1, 7_000, 19_999] {
            assert_eq!(clock.at(at(us)), at(20_000), "a frame started within a refresh shows at its end");
        }
        assert_eq!(clock.at(at(20_000)), at(40_000));
        clock.set_refresh(None);
        assert_eq!(clock.period.get(), Duration::from_secs_f64(1.0 / 60.0));
    }

    #[test]
    fn one_frame_is_drawn_for_each_refresh() {
        let now = Instant::now();
        let refresh = now + Duration::from_millis(16);
        let mut frames = FrameSchedule { next: now, pending: false, in_flight: false, failed: 0 };
        assert!(frames.begin(now, refresh));
        assert!(!frames.begin(now + Duration::from_millis(3), refresh), "drawn quickly, the next waits for the refresh");
        assert_eq!(frames.deadline(), Some(refresh));
        assert!(frames.begin(refresh, refresh + Duration::from_millis(16)));
    }

    #[test]
    fn frames_that_fail_come_ever_more_rarely() {
        let mut now = Instant::now();
        let mut frames = FrameSchedule { next: now, pending: false, in_flight: false, failed: 0 };
        let mut waits = Vec::new();
        for i in 0..7 {
            assert!(frames.begin(now, now));
            assert_eq!(frames.failed(now), i == 0, "one line in the log for a row of them");
            assert!(!frames.begin(now, now), "asked for at once, as an animation does");
            let next = frames.deadline().unwrap();
            waits.push((next - now).as_millis());
            now = next;
        }
        assert_eq!(waits, [50, 100, 200, 400, 800, 1000, 1000]);
        assert!(frames.begin(now, now));
        frames.failed = 0;
        assert!(frames.begin(now, now), "drawn again, at the display's pace again");
    }

    slint::slint! {
        #[edition = "1.19"]
        export component GlideWindow inherits Window {
            width: 100px; height: 100px;
            in property <bool> shelves;
            out property <length> scroll-y: flick.content-y;
            flick := Flickable {
                content-height: 10000000px;
                Rectangle { height: 10000000px; }
                // Rows that scroll sideways, as the home page's shelves do, under the pointer wherever the page is.
                if root.shelves: VerticalLayout {
                    for i in 1000: Flickable { height: 100px; content-width: 1000px; Rectangle { width: 1000px; } }
                }
            }
        }
    }

    fn touchpad(ui: &GlideWindow, dx: f32, dy: f32, phase: winit::event::TouchPhase) {
        for (dx, dy, phase) in wheel_steps(dx, dy, phase) {
            ui.window().dispatch_event(wheel_event(LogicalPosition::new(50.0, 50.0), dx, dy, phase, Some(i_slint_core::animations::current_tick().into())));
        }
    }

    /// Slint's platform is set once per process, and `cargo test` runs every test in one.
    fn testing_platform() {
        let options = i_slint_backend_testing::TestingBackendOptions { mock_time: true, ..Default::default() };
        let _ = slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(options)));
    }

    fn tick(ms: u64) {
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(ms));
        slint::platform::update_timers_and_animations();
    }

    #[test]
    fn a_touchpad_gesture_moves_from_its_first_motion() {
        use winit::event::TouchPhase::*;
        testing_platform();
        use slint::ComponentHandle;
        let ui = GlideWindow::new().unwrap();
        ui.show().unwrap();
        touchpad(&ui, 0.0, -30.0, Started);
        let first = ui.get_scroll_y();
        assert!(first < 0.0, "the first motion moves the list, less Slint's drag threshold: {first}");
        tick(8);
        touchpad(&ui, 0.0, -30.0, Moved);
        assert_eq!(ui.get_scroll_y(), first - 30.0, "fingers move the list at once, no animation behind them");
    }

    #[test]
    fn fingers_on_the_pad_stop_a_glide() {
        for shelves in [false, true] {
            fingers_stop_a_glide(shelves);
        }
    }

    fn fingers_stop_a_glide(shelves: bool) {
        use winit::event::TouchPhase::*;
        testing_platform();
        use slint::ComponentHandle;
        let ui = GlideWindow::new().unwrap();
        ui.set_shelves(shelves);
        ui.show().unwrap();
        touchpad(&ui, 0.0, -40.0, Started);
        for _ in 0..5 {
            tick(8);
            touchpad(&ui, 0.0, -40.0, Moved);
        }
        tick(8);
        touchpad(&ui, 0.0, 0.0, Ended);
        tick(50);
        let gliding = ui.get_scroll_y();
        tick(50);
        assert!(ui.get_scroll_y() < gliding, "a fling glides on (shelves: {shelves})");
        for phase in WheelGesture::default().hold() {
            touchpad(&ui, 0.0, 0.0, phase);
        }
        let held = ui.get_scroll_y();
        tick(500);
        assert_eq!(ui.get_scroll_y(), held, "the glide stops where the fingers landed (shelves: {shelves})");
    }

    /// A swipe's start and end, and its motion: its events' times and distances, in ms and px.
    #[cfg(target_os = "linux")]
    struct Swipe {
        start: f64,
        end: f64,
        moves: Vec<(f64, f32)>,
    }

    /// A recorded touchpad (swipes.txt) replayed as nori runs on Wayland: Slint's clock on the frame clock of
    /// a 60 Hz display, frames at each refresh, and each wheel event timed by its frame on nori's Wayland
    /// queue, which reads frames a pass of the event loop before winit passes their events on. The times and
    /// list positions of the frames, and each swipe's start, end and motion.
    #[cfg(target_os = "linux")]
    fn replay_swipes() -> (Vec<(f64, f32)>, Vec<Swipe>) {
        use slint::ComponentHandle;
        use wayland_client::protocol::wl_pointer::{Axis, Event};
        use wayland_client::WEnum;
        use winit::event::TouchPhase;
        enum Recorded {
            Hold,
            Wheel(TouchPhase, f32),
        }
        // As winit passes them on: a swipe's start carries its first motion.
        let mut events: Vec<(f64, Recorded)> = Vec::new();
        for line in include_str!("compositor/swipes.txt").lines().filter(|l| !l.starts_with('#')) {
            let fields: Vec<&str> = line.split(' ').collect();
            let time: f64 = fields[0].parse().unwrap();
            match fields[1] {
                "hold" => events.push((time, Recorded::Hold)),
                "Started" => events.push((time, Recorded::Wheel(TouchPhase::Started, 0.0))),
                "Moved" => {
                    let dy = fields[2].parse().unwrap();
                    match events.last_mut() {
                        Some((_, Recorded::Wheel(TouchPhase::Started, first))) if *first == 0.0 => *first = dy,
                        _ => events.push((time, Recorded::Wheel(TouchPhase::Moved, dy))),
                    }
                }
                _ => events.push((time, Recorded::Wheel(TouchPhase::Ended, 0.0))),
            }
        }
        // The wheel frames read from the connection up to `until` ms in.
        let mut read = 0;
        let mut read_until = |until: f64, queue: &mut wayland::State| {
            while let Some((time, event)) = events.get(read).filter(|(time, _)| *time <= until) {
                if let Recorded::Wheel(phase, _) = event {
                    let (time, axis) = (time.round() as u32, WEnum::Value(Axis::VerticalScroll));
                    queue.pointer_event(match phase {
                        TouchPhase::Ended => Event::AxisStop { time, axis },
                        _ => Event::Axis { time, axis, value: 1.0 },
                    });
                    queue.pointer_event(Event::Frame);
                }
                read += 1;
            }
        };
        let mut queue = wayland::State::new();
        let ui = GlideWindow::new().unwrap();
        ui.show().unwrap();
        let clock = FrameClock::new();
        clock.set_refresh(Some(60_000));
        // Moves Slint's clock to `to` ms in. The mock clock counts whole milliseconds.
        let mut clock_ms = 0;
        let mut set_clock = |to: f64| {
            let to = to.round() as u64;
            if to > clock_ms {
                i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(to - clock_ms));
                clock_ms = to;
            }
        };
        let (mut frames, mut swipes) = (Vec::new(), Vec::new());
        let period = 1000.0 / 60.0;
        let mut next_frame = 0.0;
        // Each refresh ends a pass of the event loop, which drains the holds, the next frames read already.
        let mut frames_until = |time: f64, frames: &mut Vec<(f64, f32)>, set_clock: &mut dyn FnMut(f64), pass_end: &mut dyn FnMut(f64)| {
            while next_frame <= time {
                set_clock(next_frame);
                slint::platform::update_timers_and_animations();
                frames.push((next_frame, ui.get_scroll_y()));
                pass_end(next_frame + period);
                next_frame += period;
            }
        };
        // FrameClock's reading `time` ms in: the next refresh.
        let refresh = |time: f64| clock.at(clock.origin + Duration::from_secs_f64(time / 1000.0)).duration_since(clock.origin).as_secs_f64() * 1000.0;
        let at = LogicalPosition::new(50.0, 50.0);
        let mut last = 0.0;
        let mut wheel = WheelGesture::default();
        for (time, event) in &events {
            let time = *time;
            frames_until(time, &mut frames, &mut set_clock, &mut |read_by| {
                read_until(read_by, &mut queue);
                queue.hold_began();
            });
            set_clock(refresh(time));
            last = time;
            let Recorded::Wheel(phase, dy) = *event else {
                for phase in wheel.hold() {
                    ui.window().dispatch_event(wheel_event(at, 0.0, 0.0, phase, None));
                }
                continue;
            };
            read_until(time, &mut queue);
            let came = queue.wheel_time(phase);
            assert!(came.is_some(), "the wheel event at {time} ms has its frame's time");
            match phase {
                TouchPhase::Started => swipes.push(Swipe { start: time, end: f64::NAN, moves: vec![(time, dy)] }),
                TouchPhase::Moved => swipes.last_mut().unwrap().moves.push((time, dy)),
                _ => swipes.last_mut().unwrap().end = time,
            }
            let (_, position) = wheel.target(phase, (Role::Page, at));
            let before = ui.get_scroll_y();
            for (dx, dy, phase) in wheel_steps(0.0, dy, phase) {
                ui.window().dispatch_event(wheel_event(position, dx, dy, phase, came));
            }
            if phase == TouchPhase::Moved {
                assert!((ui.get_scroll_y() - before - dy).abs() < 0.1, "delayed motion at {time} ms");
            }
        }
        frames_until(last + 100.0, &mut frames, &mut set_clock, &mut |_| {});
        (frames, swipes)
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_touchpad_flings_and_adds_flings_up_as_gtk_does() {
        testing_platform();
        let (frames, swipes) = replay_swipes();
        // The list's speed over the frame before `time`, or the one after it.
        let speed = |time: f64, after: bool| {
            let i = frames.iter().position(|(t, _)| *t > time).unwrap();
            let ((t0, y0), (t1, y1)) = if after { (frames[i], frames[i + 1]) } else { (frames[i - 2], frames[i - 1]) };
            (y1 - y0).abs() / ((t1 - t0) / 1000.0) as f32
        };
        // GTK's speed for a swipe: its motion in the 150 ms before the fingers lift, over the time from its
        // first motion then to the lift.
        let Swipe { end, moves, .. } = &swipes[0];
        let recent: Vec<_> = moves.iter().filter(|(t, _)| *t >= end - 150.0).collect();
        let gtk = recent.iter().map(|(_, dy)| dy.abs()).sum::<f32>() / ((end - recent[0].0) / 1000.0) as f32;
        let first = speed(*end, true);
        assert!(first > 0.8 * gtk && first < 1.05 * gtk, "a swipe from still glides at GTK's speed: {first} against {gtk}");
        // And slows down as GTK's glide, its speed falling by e every quarter second, till the next swipe.
        let at = |time: f64| *frames.iter().find(|(t, _)| *t > time).unwrap();
        let ((t0, y0), (t1, y1)) = (at(*end), at(swipes[1].start - 17.0));
        let decay = |t: f64| (-4.0 * (t - end) / 1000.0).exp() as f32;
        let (glided, gtk_glide) = ((y1 - y0).abs(), gtk / 4.0 * (decay(t0) - decay(t1)));
        assert!((glided / gtk_glide - 1.0).abs() < 0.1, "it glides as far as GTK's: {glided} against {gtk_glide}");
        for (i, swipe) in swipes.iter().enumerate() {
            let (before, after) = (speed(swipe.start, false), speed(swipe.end, true));
            assert!(after > 1000.0 && after > before, "swipe {}: the list glides on faster, {before} px/s before, {after} after", i + 1);
        }
    }

    /// How far a swipe of `step` px a frame moves the list once its glide is over: from still, or landing
    /// on the glide of a quick swipe before it, the fingers resting `rest` ms between the two.
    fn swipe_travel(during_glide: bool, rest: u64, step: f32) -> f32 {
        use winit::event::TouchPhase::*;
        use slint::ComponentHandle;
        let ui = GlideWindow::new().unwrap();
        ui.set_shelves(true);
        ui.show().unwrap();
        let swipe = |step: f32| {
            touchpad(&ui, 0.0, -step, Started);
            for _ in 0..5 {
                tick(8);
                touchpad(&ui, 0.0, -step, Moved);
            }
            tick(8);
            touchpad(&ui, 0.0, 0.0, Ended);
        };
        if during_glide {
            swipe(40.0);
            tick(100);
        }
        for phase in WheelGesture::default().hold() {
            touchpad(&ui, 0.0, 0.0, phase);
        }
        tick(rest);
        let start = ui.get_scroll_y();
        swipe(step);
        tick(5000);
        let travel = start - ui.get_scroll_y();
        assert!(travel > 0.0, "a swipe of {step} px per frame moved the list by {travel}");
        travel
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn successive_swipes_use_the_native_momentum_policy() {
        testing_platform();
        let alone = swipe_travel(false, 8, 40.0);
        let repeated = swipe_travel(true, 8, 40.0);
        assert!((repeated - alone).abs() < 1.0, "{repeated} vs {alone}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_swipe_on_a_glide_adds_its_speed_as_gtk_does() {
        testing_platform();
        let alone = swipe_travel(false, 8, 40.0);
        for rest in [8, 500] {
            let added = swipe_travel(true, rest, 40.0);
            assert!(added > alone * 1.2, "a swipe {rest} ms after the fingers stopped a glide goes further: {added} against {alone}");
        }
        // GTK adds the speed the stopped glide would have slowed to by the swipe's end: none two seconds on.
        let late = swipe_travel(true, 2000, 40.0);
        assert!((late / alone - 1.0).abs() < 0.01, "a swipe long after the fingers stopped a glide goes as far as from still: {late} against {alone}");
        let (gentle, gentle_alone) = (swipe_travel(true, 8, 4.0), swipe_travel(false, 8, 4.0));
        assert!((gentle - gentle_alone).abs() < 1.0, "a swipe far slower than the glide adds nothing: {gentle} against {gentle_alone}");
    }

    slint::slint! {
        #[edition = "1.19"]
        export component ShelfWindow inherits Window {
            width: 100px; height: 100px;
            out property <bool> hovered: tile.has-hover;
            in property <length> shelf-width: 1000px;
            out property <int> clicks;
            out property <length> scroll-y: page.content-y;
            out property <length> scroll-x: shelf.content-x;
            in property <bool> mouse-pan: true;
            page := Flickable {
                mouse-drag-pan-enabled: root.mouse-pan;
                content-height: 1000px;
                shelf := Flickable {
                    y: 0;
                    height: 50px;
                    content-width: root.shelf-width;
                    tile := TouchArea { x: 0; width: 50px; clicked => { root.clicks += 1; } }
                }
            }
        }
    }

    #[test]
    fn a_mouse_drag_keeps_the_shelf_outside_the_window() {
        use slint::ComponentHandle;
        use slint::platform::{PointerEventButton::Left, WindowEvent::*};
        testing_platform();
        for returns in [false, true] {
            let ui = ShelfWindow::new().unwrap();
            ui.show().unwrap();
            let at = |x| LogicalPosition::new(x, 20.);
            let mut hover = Hover { layer: Some(Role::Page), outside: false };
            let send = |event| { tick(16); ui.window().dispatch_event(event); };
            send(PointerPressed { position: at(45.), button: Left });
            tick(124); // The outer page forwards the held press to its shelf.
            for x in [30., 10.] { send(PointerMoved { position: at(x) }); }
            let edge = ui.get_scroll_x();
            if hover.left(Some(Role::Page)).is_some() { send(PointerExited); }
            for x in [-10., -50., -90.] { send(PointerMoved { position: at(x) }); }
            assert!(ui.get_scroll_x() < edge - 60., "the shelf follows the mouse outside");
            let x = if returns {
                hover.outside = false;
                send(PointerMoved { position: at(12.) });
                assert!(ui.get_scroll_x() > edge - 20., "the shelf follows the mouse back");
                12.
            } else { -90. };
            send(PointerReleased { position: at(x), button: Left });
            let exited = hover.released();
            assert_eq!(exited.is_some(), !returns);
            if exited.is_some() { send(PointerExited); }
            assert_eq!(ui.get_clicks(), 0);
            assert_eq!(ui.get_scroll_y(), 0.);
        }
    }

    #[test]
    fn search_accepts_composition_and_a_touch_hold_opens_its_edit_menu() {
        use slint::ComponentHandle;
        use winit::event::Ime;
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        ))).unwrap();
        let bar = crate::TopBar::new().unwrap();
        let window = bar.window();
        window.set_size(PhysicalSize::new(1000, 48));
        bar.set_room(1000.0);
        bar.show().unwrap();
        let at = LogicalPosition::new(900., 24.);
        dispatch_touch(window, at, TouchPhase::Started);
        dispatch_touch(window, at, TouchPhase::Ended);
        tick(300);
        dispatch_ime(window, Ime::Preedit("uta".into(), Some((3, 3))));
        assert!(bar.get_search_text().is_empty());
        dispatch_ime(window, Ime::Commit("歌".into()));
        assert_eq!(bar.get_search_text(), "歌");
        let inner = i_slint_core::window::WindowInner::from_pub(window);
        let mut hold = TextHold::default();
        let weak = bar.as_weak();
        dispatch_touch(window, at, TouchPhase::Started);
        hold.start(at, move || { assert!(text_menu(weak.unwrap().window(), at)); });
        tick(510);
        assert_eq!(inner.active_popups().len(), 1);
        inner.close_all_popups();
        tick(300);
        assert!(inner.active_popups().is_empty());
        hold.start(at, || panic!("a drag should cancel the hold"));
        hold.moved(LogicalPosition::new(870., 24.));
        tick(510);
    }

    #[test]
    fn touchscreen_taps_and_drags_on_a_shelf() {
        use slint::ComponentHandle;
        use TouchPhase::*;
        testing_platform();
        let ui = ShelfWindow::new().unwrap();
        ui.set_mouse_pan(false);
        ui.show().unwrap();
        let finger = |phase, y| {
            tick(16);
            dispatch_touch(ui.window(), LogicalPosition::new(20., y), phase);
        };
        finger(Started, 30.);
        finger(Cancelled, 30.);
        tick(300);
        assert!(!ui.get_hovered(), "a cancelled tap must not reach the tile later");
        finger(Started, 30.);
        finger(Ended, 30.);
        assert_eq!(ui.get_clicks(), 1);
        assert!(!ui.get_hovered());
        finger(Started, 40.);
        finger(Moved, 25.);
        finger(Moved, 10.);
        assert!(ui.get_scroll_y() < 0., "the page follows the finger even when mouse dragging is disabled");
        finger(Ended, 10.);
        assert_eq!(ui.get_clicks(), 1, "scrolling does not also open the tile");
    }

    #[test]
    fn a_shelf_keeps_horizontal_swipes_even_at_its_edge() {
        use slint::ComponentHandle;
        use winit::event::TouchPhase::*;
        testing_platform();
        let ui = ShelfWindow::new().unwrap();
        ui.show().unwrap();
        let window = ui.window();
        let shelf = LogicalPosition::new(60., 20.);
        let page = LogicalPosition::new(60., 80.);
        assert!(swipe::horizontal_scroll(window, shelf));
        ui.set_shelf_width(100.);
        assert!(!swipe::horizontal_scroll(window, shelf), "all cards fit exactly");
        ui.set_shelf_width(30.);
        assert!(!swipe::horizontal_scroll(window, shelf), "one card and empty space");
        assert!(!swipe::horizontal_scroll(window, LogicalPosition::new(10., 20.)), "on the only card");
        ui.set_shelf_width(1000.);
        assert!(swipe::horizontal_scroll(window, shelf), "more cards arrived");
        assert!(!swipe::horizontal_scroll(window, page));
        for (dx, dy, phase) in [(0., 0., Started), (0., -80., Moved), (0., 0., Ended)] {
            window.dispatch_event(wheel_event(page, dx, dy, phase, None));
        }
        assert!(!swipe::horizontal_scroll(window, shelf), "the shelf scrolled away");
    }

    #[test]
    fn fingers_resting_on_the_pad_leave_a_shelf_clickable() {
        use slint::platform::{PointerEventButton::Left, WindowEvent::*};
        testing_platform();
        use slint::ComponentHandle;
        use winit::event::TouchPhase::*;
        let start = (Role::Page, LogicalPosition::new(60.0, 20.0));
        for (role, y, end) in [(Role::Page, 20., Ended), (Role::Page, 80., Ended), (Role::Player, 80., Cancelled)] {
            let ui = ShelfWindow::new().unwrap();
            ui.show().unwrap();
            let mut wheel = WheelGesture::default();
            ui.window().dispatch_event(PointerMoved { position: start.1 });
            let (_, position) = wheel.target(Started, start);
            ui.window().dispatch_event(wheel_event(position, 0., 0., Started, None));
            let away = LogicalPosition::new(60., y);
            ui.window().dispatch_event(PointerMoved { position: away });
            let (layer, position) = wheel.target(end, (role, away));
            assert_eq!(layer, Role::Page);
            ui.window().dispatch_event(wheel_event(position, 0., 0., end, None));
            let at = LogicalPosition::new(20., 20.);
            ui.window().dispatch_event(PointerMoved { position: at });
            assert!(ui.get_hovered(), "the tile under the pointer is hovered");
            ui.window().dispatch_event(PointerPressed { position: at, button: Left });
            tick(30);
            ui.window().dispatch_event(PointerReleased { position: at, button: Left });
            assert_eq!(ui.get_clicks(), 1, "the first click opens the tile");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn scrolls_go_as_far_as_gtks() {
        let notch = scroll_distance(MouseScrollDelta::LineDelta(0.0, -1.0), 1000.0, 2.0);
        assert!((notch.1 + 100.0).abs() < 0.01, "a notch is the page to the power 2/3: {notch:?}");
        assert!(notch_step(400.0) < notch_step(1000.0));
        let pixels = winit::dpi::PhysicalPosition::new(4.0, -8.0);
        assert_eq!(scroll_distance(MouseScrollDelta::PixelDelta(pixels), 1000.0, 2.0), (5.0, -10.0), "a touchpad's logical pixel scrolls 2.5");
    }

    #[test]
    fn wheel_scroll_moves_over_time() {
        slint::slint! {
            #[edition = "1.19"]
            export component ScrollWindow inherits Window {
                width: 100px; height: 100px;
                out property <length> scroll-y: flick.content-y;
                flick := Flickable { content-height: 1000px; Rectangle { height: 1000px; } }
            }
        }
        testing_platform();
        use slint::ComponentHandle;
        let ui = ScrollWindow::new().unwrap();
        ui.show().unwrap();
        let event = wheel_event(LogicalPosition::new(50.0, 50.0), 0.0, -60.0, winit::event::TouchPhase::Moved, None);
        ui.window().dispatch_event(event);
        assert!(ui.get_scroll_y() > -60.0, "a wheel notch starts an animation instead of jumping");
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(60));
        slint::platform::update_timers_and_animations();
        assert!(ui.get_scroll_y() < 0.0 && ui.get_scroll_y() > -60.0);
        ui.window().dispatch_event(wheel_event(LogicalPosition::new(50.0, 50.0), 0.0, -60.0, winit::event::TouchPhase::Moved, None));
        i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
        slint::platform::update_timers_and_animations();
        assert!((ui.get_scroll_y() + 120.0).abs() < 0.1, "successive notches keep their full distance");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn unreliable_times_move_the_list_without_a_fling() {
        use slint::ComponentHandle;
        use winit::event::TouchPhase::*;
        testing_platform();
        for interval in [None, Some(0), Some(100)] {
            let ui = GlideWindow::new().unwrap();
            ui.show().unwrap();
            for (i, (phase, dy)) in [(Started, 0.), (Moved, -30.), (Moved, -30.), (Ended, 0.)].into_iter().enumerate() {
                let time = interval.map(|us| Duration::from_micros(i as u64 * us));
                ui.window().dispatch_event(wheel_event(LogicalPosition::new(50., 50.), 0., dy, phase, time));
            }
            let start = ui.get_scroll_y();
            assert!(start < -30.);
            tick(3000);
            assert_eq!(ui.get_scroll_y(), start);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_pointer_released_after_a_pause_stays_put() {
        use slint::ComponentHandle;
        use slint::platform::{PointerEventButton::Left, WindowEvent::*};
        testing_platform();
        let ui = GlideWindow::new().unwrap();
        ui.show().unwrap();
        let at = |y| LogicalPosition::new(50., y);
        ui.window().dispatch_event(PointerPressed {
            position: at(95.),
            button: Left,
        });
        for y in [75., 55., 35., 15.] {
            tick(10);
            ui.window().dispatch_event(PointerMoved { position: at(y) });
        }
        tick(80);
        let start = ui.get_scroll_y();
        assert!(start < 0., "the drag must first move the list");
        ui.window().dispatch_event(PointerReleased {
            position: at(15.),
            button: Left,
        });
        assert_eq!(ui.get_scroll_y(), start, "no jump on release");
        tick(3000);
        assert_eq!(ui.get_scroll_y(), start, "a paused pointer should stay put");
    }
}
