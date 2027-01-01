//! Keep the windowed bounds even when the last window filled the screen.
use std::path::Path;

use serde::{Deserialize, Serialize};
use winit::dpi::{LogicalSize, PhysicalPosition};
use winit::event_loop::ActiveEventLoop;
use winit::monitor::MonitorHandle;
#[cfg(target_os = "linux")]
use winit::platform::x11::ActiveEventLoopExtX11;
use winit::window::{Fullscreen, Window, WindowAttributes};

use super::{first_size, MIN_SIZE};

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
enum Mode {
    #[default]
    Windowed,
    Maximized,
    Fullscreen,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct Bounds {
    // Logical content size, but the outer corner in the desktop's physical coordinates.
    size: (f64, f64),
    position: Option<(i32, i32)>,
}

struct Screen {
    origin: (i32, i32),
    size: (f64, f64),
    scale: f64,
}

impl Screen {
    fn contains(&self, (x, y): (i32, i32)) -> bool {
        let (left, top) = self.origin;
        x >= left && y >= top
            && f64::from(x.abs_diff(left)) < self.size.0 * self.scale
            && f64::from(y.abs_diff(top)) < self.size.1 * self.scale
    }
}

impl From<&MonitorHandle> for Screen {
    fn from(m: &MonitorHandle) -> Self {
        let scale = m.scale_factor();
        Self { origin: m.position().into(), size: m.size().to_logical::<f64>(scale).into(), scale }
    }
}

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Placement {
    normal: Option<Bounds>,
    mode: Mode,
}

impl Placement {
    pub fn load(path: &Path) -> Self {
        match std::fs::read(path) {
            Ok(bytes) => nori_pack::from_slice(&bytes).unwrap_or_default(),
            // The first normal exit writes the new file. Leave the old one recoverable.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                std::fs::read(path.with_extension("json")).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
            }
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let bytes = nori_pack::to_vec(self).map_err(std::io::Error::other)?;
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(tmp, path)
    }

    pub fn remember(&mut self, window: &Window, maximized: bool) {
        if window.is_minimized() == Some(true) {
            return;
        }
        let size = window.inner_size();
        if size.width == 0 || size.height == 0 {
            return;
        }
        let fullscreen = window.fullscreen().is_some();
        #[cfg(target_os = "linux")]
        let fullscreen = fullscreen || x11::is_fullscreen(window, size);
        let mode = if fullscreen { Mode::Fullscreen } else if maximized { Mode::Maximized } else { Mode::Windowed };
        self.update(mode, || Bounds {
            size: size.to_logical::<f64>(window.scale_factor()).into(),
            position: window.outer_position().ok().map(Into::into),
        });
    }

    fn update(&mut self, mode: Mode, bounds: impl FnOnce() -> Bounds) {
        self.mode = mode;
        if mode == Mode::Windowed {
            self.normal = Some(bounds());
        }
    }

    pub fn apply(&self, el: &ActiveEventLoop, attrs: WindowAttributes) -> WindowAttributes {
        let position = self.normal.and_then(|b| b.position);
        let monitor = position.and_then(|p| el.available_monitors().find(|m| Screen::from(m).contains(p)));
        // Wayland has no primary monitor. Keep the first-launch default there and
        // accept a saved size if it fits a connected output.
        let screen = monitor.clone().or_else(|| el.primary_monitor()).or_else(|| {
            let (w, h) = self.normal?.size;
            el.available_monitors().find(|m| {
                let (width, height) = Screen::from(m).size;
                w <= width && h <= height
            })
        });
        let screen = screen.as_ref().map(Screen::from);
        let bounds = self.fit(screen.as_ref());
        let mut attrs = attrs.with_inner_size(LogicalSize::<f64>::from(bounds.size)).with_maximized(self.mode == Mode::Maximized);
        if let Some(position) = bounds.position {
            let position = PhysicalPosition::<i32>::from(position);
            #[cfg(target_os = "macos")]
            let position = position.to_logical::<f64>(screen.map_or(1.0, |s| s.scale));
            attrs = attrs.with_position(position);
        }
        #[cfg(target_os = "linux")]
        if el.is_x11() {
            return attrs;
        }
        #[cfg(not(target_os = "macos"))]
        if self.mode == Mode::Fullscreen {
            attrs = attrs.with_fullscreen(Some(Fullscreen::Borderless(monitor)));
        }
        attrs
    }

    // On X11 winit moves the window to the monitor origin before asking for
    // fullscreen. Ask the WM directly so it restores the original position.
    #[cfg(target_os = "linux")]
    pub fn enter_fullscreen(&self, window: &Window) {
        if self.mode == Mode::Fullscreen && x11::request_fullscreen(window).is_none() {
            window.set_fullscreen(Some(Fullscreen::Borderless(None)));
        }
    }

    // winit on macOS creates a fullscreen window with the screen's frame, discarding
    // the requested bounds. Enter after creation so the green button restores them.
    #[cfg(target_os = "macos")]
    pub fn initial_fullscreen(&self) -> Option<Fullscreen> {
        (self.mode == Mode::Fullscreen).then_some(Fullscreen::Borderless(None))
    }

    fn fit(&self, screen: Option<&Screen>) -> Bounds {
        let fallback = Bounds { size: first_size(screen.map(|s| s.size)), position: None };
        let (Some(mut bounds), Some(screen)) = (self.normal, screen) else { return fallback };
        let (width, height) = screen.size;
        let (w, h) = bounds.size;
        if !(MIN_SIZE.0..=width).contains(&w) || !(MIN_SIZE.1..=height).contains(&h) {
            return fallback;
        }
        let (left, top) = screen.origin;
        let scale = screen.scale;
        bounds.position = bounds.position.filter(|&p| screen.contains(p)).map(|(x, y)| {
            let right = left.saturating_add(((width - w) * scale).round() as i32);
            let bottom = top.saturating_add(((height - h) * scale).round() as i32);
            (x.min(right), y.min(bottom))
        });
        bounds
    }
}

#[cfg(target_os = "linux")]
pub(super) use x11::Mapped;

#[cfg(target_os = "linux")]
mod x11 {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use winit::window::Window;
    use x11rb::connection::Connection;
    use std::time::{Duration, Instant};

    use x11rb::protocol::xproto::{AtomEnum, ClientMessageEvent, ConnectionExt, EventMask, MapState};
    use x11rb::rust_connection::RustConnection;

    /// Whether a window is still up, asked at most this often and only as it draws.
    const ASKED_EVERY: Duration = Duration::from_secs(1);

    /// A window's connection of its own to ask on: a window manager minimizes a window, or leaves it on another
    /// desktop, by unmapping it, which winit does not pass on, and one drawing on there is seen by no one.
    pub struct Mapped {
        connection: RustConnection,
        window: u32,
        next: Instant,
    }

    impl Mapped {
        pub fn of(window: &Window) -> Option<Mapped> {
            let window = id(window)?;
            let (connection, _) = x11rb::connect(None).ok()?;
            Some(Mapped { connection, window, next: Instant::now() + ASKED_EVERY })
        }

        /// The window is not up: it draws nothing until winit tells that it shows.
        pub fn gone(&mut self, now: Instant) -> bool {
            if now < self.next {
                return false;
            }
            self.next = now + ASKED_EVERY;
            let state = self.connection.get_window_attributes(self.window).ok().and_then(|asked| asked.reply().ok());
            state.is_some_and(|w| w.map_state != MapState::VIEWABLE)
        }
    }

    fn id(window: &Window) -> Option<u32> {
        match window.window_handle().ok()?.as_raw() {
            RawWindowHandle::Xlib(h) => Some(h.window as u32),
            RawWindowHandle::Xcb(h) => Some(h.window.get()),
            _ => None,
        }
    }

    fn atoms(connection: &RustConnection) -> Option<(u32, u32)> {
        let state = connection.intern_atom(false, b"_NET_WM_STATE").ok()?;
        let fullscreen = connection.intern_atom(false, b"_NET_WM_STATE_FULLSCREEN").ok()?;
        Some((state.reply().ok()?.atom, fullscreen.reply().ok()?.atom))
    }

    pub(super) fn request_fullscreen(window: &Window) -> Option<()> {
        let id = id(window)?;
        let (connection, screen) = x11rb::connect(None).ok()?;
        let root = connection.setup().roots[screen].root;
        let (state, fullscreen) = atoms(&connection)?;
        // _NET_WM_STATE_ADD, one property, source = application.
        let request = ClientMessageEvent::new(32, id, state, [1, fullscreen, 0, 1, 0]);
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        let sent = connection.send_event(false, root, mask, request).ok()?;
        sent.check().ok()
    }

    // winit doesn't track fullscreen toggled by the window manager. Only
    // query the property for screen-sized windows, never during ordinary drags.
    pub(super) fn is_fullscreen(window: &Window, size: winit::dpi::PhysicalSize<u32>) -> bool {
        let Some(id) = id(window) else { return false };
        if window.current_monitor().is_some_and(|monitor| monitor.size() != size) {
            return false;
        }
        read_fullscreen(id).unwrap_or(false)
    }

    fn read_fullscreen(id: u32) -> Option<bool> {
        let (connection, _) = x11rb::connect(None).ok()?;
        let (state, fullscreen) = atoms(&connection)?;
        let reply = connection.get_property(false, id, state, AtomEnum::ATOM, 0, u32::MAX).ok()?.reply().ok()?;
        let mut atoms = reply.value32()?;
        Some(atoms.any(|a| a == fullscreen))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nori_testdir::TempDir;

    #[test]
    fn reopening_a_fullscreen_or_maximized_window_keeps_its_normal_bounds() {
        let dir = TempDir::new("window-placement");
        let path = dir.join("window.msgpack");
        let bounds = Bounds { size: (1050.0, 615.0), position: Some((-2100, 218)) };
        let mut placement = Placement::load(&path);
        placement.update(Mode::Windowed, || bounds);
        for mode in [Mode::Fullscreen, Mode::Maximized] {
            placement.update(mode, || panic!("the screen is not the windowed size"));
            placement.save(&path).unwrap();
            placement = Placement::load(&path);
            assert_eq!(placement, Placement { normal: Some(bounds), mode });
        }
        let resized = Bounds { size: (1100.0, 610.0), position: None };
        placement.update(Mode::Windowed, || resized);
        placement.save(&path).unwrap();
        assert_eq!(Placement::load(&path), Placement { normal: Some(resized), mode: Mode::Windowed });
    }

    #[test]
    fn old_placement_is_used_only_until_the_first_save() {
        let dir = TempDir::new("window-placement");
        let path = dir.join("window.msgpack");
        std::fs::write(dir.join("window.json"), br#"{"normal":{"size":[1050.5,615.0],"position":[-2100,218]},"mode":"Maximized"}"#).unwrap();
        let mut placement = Placement::load(&path);
        assert_eq!(placement.normal, Some(Bounds { size: (1050.5, 615.0), position: Some((-2100, 218)) }));
        assert_eq!(placement.mode, Mode::Maximized);
        placement.mode = Mode::Windowed;
        placement.save(&path).unwrap();
        assert_eq!(Placement::load(&path), placement);
    }

    #[test]
    fn unusable_placement_falls_back_to_the_first_window() {
        let dir = TempDir::new("window-placement");
        let path = dir.join("window.msgpack");
        std::fs::write(&path, [0x92]).unwrap();
        let screen = Screen { origin: (0, 0), size: (1366.0, 768.0), scale: 1.0 };
        let fallback = Bounds { size: first_size(Some(screen.size)), position: None };
        let mut placement = Placement::load(&path);
        assert_eq!(placement.fit(Some(&screen)), fallback);
        for size in [(0.0, 0.0), (1800.0, 1100.0), (f64::NAN, 620.0)] {
            placement.normal = Some(Bounds { size, position: Some((0, 0)) });
            assert_eq!(placement.fit(Some(&screen)), fallback);
        }
    }

    #[test]
    fn a_changed_display_layout_keeps_the_window_reachable() {
        let bounds = Bounds { size: (1050.0, 615.0), position: Some((-100, 800)) };
        let placement = Placement { normal: Some(bounds), mode: Mode::Windowed };
        let mut screen = Screen { origin: (-2880, 0), size: (1440.0, 900.0), scale: 2.0 };
        assert_eq!(placement.fit(Some(&screen)).position, Some((-2100, 570)));
        screen.origin = (0, 0);
        assert_eq!(placement.fit(Some(&screen)), Bounds { position: None, ..bounds });
    }
}
