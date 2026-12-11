//! The window taken off screen and put back on Wayland, which hides no window: its surface unmapped
//! with a null buffer and mapped again by a commit without one. The surface is kept, as the GL
//! context and every texture made in it belong to it.
//!
//! A window comes forward with the system's activation token (xdg-activation), once it has a buffer.
//!
//! Unmapped, a toplevel loses what it was told (its title, app id, least size, maximized): it is told
//! again before it is mapped.
//!
//! winit draws no frame while a frame callback it asked for is out, and an unmapped surface gets
//! none: the surface is unmapped only once the last frame's callback is done, which winit says by
//! the redraw it was asked for after that frame. Mapped again, the surface takes a buffer only once
//! the compositor's configure is acked: drawing waits for a sync sent after the commit, on a queue of
//! its own on the window's connection ([`hold`](super::hold) does the same), seen only once winit has
//! woken for the configure and acked it.

use std::ffi::c_void;

use wayland_client::backend::{Backend, ObjectId};
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::{wl_callback::{self, WlCallback}, wl_registry::WlRegistry, wl_surface::WlSurface};
use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;
use wayland_protocols::xdg::shell::client::xdg_toplevel::XdgToplevel;

pub(super) struct Mapping {
    connection: Connection,
    queue: EventQueue<Synced>,
    surface: WlSurface,
    toplevel: XdgToplevel,
    /// None where the compositor brings no window forward.
    activation: Option<XdgActivationV1>,
    told: Told,
    step: Step,
    synced: Synced,
    /// The token to come forward with once the surface has a buffer again.
    forward: Option<String>,
}

/// What the toplevel is told when made, and again each time it is mapped.
pub(super) struct Told {
    pub title: String,
    pub app_id: String,
    /// Logical pixels.
    pub least: (i32, i32),
}

/// Where the surface is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Mapped,
    /// To be unmapped once the next frame is drawn ([`Mapping::last_frame`]) and shown.
    Hiding,
    /// Its last frame drawn: unmapped at the next redraw ([`Mapping::redrawn`]).
    LastFrameDrawn,
    Unmapped,
    /// Committed without a buffer; drawn once sync `0` is done.
    Mapping(u32),
}

/// The syncs asked for, numbered, and the last done.
#[derive(Default)]
struct Synced {
    asked: u32,
    done: Option<u32>,
}

impl Mapping {
    /// The window's surface; None where the connection cannot be shared.
    ///
    /// # Safety
    /// `display`, `surface` and `toplevel` are winit's live `wl_display` and the window's `wl_surface`
    /// and `xdg_toplevel`, which outlive the returned value.
    pub(super) unsafe fn new(display: *mut c_void, surface: *mut c_void, toplevel: *mut c_void, told: Told) -> Option<Self> {
        // SAFETY: as the caller promised.
        let connection = Connection::from_backend(unsafe { Backend::from_foreign_display(display.cast()) });
        // SAFETY: as the caller promised, the pointers are of these interfaces.
        let (surface, toplevel) = unsafe { (ObjectId::from_ptr(WlSurface::interface(), surface.cast()), ObjectId::from_ptr(XdgToplevel::interface(), toplevel.cast())) };
        let surface = WlSurface::from_id(&connection, surface.ok()?).ok()?;
        let toplevel = XdgToplevel::from_id(&connection, toplevel.ok()?).ok()?;
        let (globals, queue) = registry_queue_init::<Synced>(&connection).ok()?;
        let activation = globals.bind(&queue.handle(), 1..=1, ()).ok();
        Some(Self { connection, queue, surface, toplevel, activation, told, step: Step::Mapped, synced: Synced::default(), forward: None })
    }

    /// Takes the surface off screen once the next frame is drawn and shown.
    pub(super) fn unmap(&mut self) {
        self.step = match self.step {
            Step::Mapped | Step::Hiding => Step::Hiding,
            Step::LastFrameDrawn => Step::LastFrameDrawn,
            // No buffer was attached since it was unmapped.
            Step::Mapping(_) | Step::Unmapped => Step::Unmapped,
        };
    }

    /// Called as a frame is drawn: whether it is the last before the surface is unmapped. Then no
    /// other is drawn, and a redraw is asked of winit, which it gives once this frame is shown.
    pub(super) fn last_frame(&mut self) -> bool {
        let last = self.step == Step::Hiding;
        if last {
            self.step = Step::LastFrameDrawn;
        }
        last
    }

    /// Called at each redraw winit gives: unmaps the surface after its last frame.
    pub(super) fn redrawn(&mut self) {
        if self.step == Step::LastFrameDrawn {
            self.surface.attach(None, 0, 0);
            self.surface.commit();
            let _ = self.connection.flush();
            self.step = Step::Unmapped;
        }
    }

    /// Puts the surface back on screen, `maximized` or not, brought forward with `activation`; true
    /// when it can be drawn at once, else [`Mapping::poll`] says when.
    pub(super) fn map(&mut self, maximized: bool, activation: Option<String>) -> bool {
        self.forward = activation;
        match self.step {
            // Never taken off.
            Step::Mapped | Step::Hiding | Step::LastFrameDrawn => {
                self.step = Step::Mapped;
                self.drawn();
                true
            }
            Step::Mapping(_) => false,
            Step::Unmapped => {
                self.toplevel.set_title(self.told.title.clone());
                self.toplevel.set_app_id(self.told.app_id.clone());
                self.toplevel.set_min_size(self.told.least.0, self.told.least.1);
                if maximized {
                    self.toplevel.set_maximized();
                }
                self.surface.commit();
                self.synced.asked += 1;
                self.connection.display().sync(&self.queue.handle(), self.synced.asked);
                self.step = Step::Mapping(self.synced.asked);
                let _ = self.connection.flush();
                false
            }
        }
    }

    /// Called after each frame: a surface with a buffer again comes forward.
    pub(super) fn drawn(&mut self) {
        if self.step != Step::Mapped {
            return;
        }
        if let (Some(token), Some(activation)) = (self.forward.take(), &self.activation) {
            activation.activate(token, &self.surface);
            let _ = self.connection.flush();
        }
    }

    /// Called once winit has handled what it read: true when the surface was mapped again and can be
    /// drawn.
    pub(super) fn poll(&mut self) -> bool {
        let _ = self.queue.dispatch_pending(&mut self.synced);
        let done = self.synced.done.take();
        match self.step {
            Step::Mapping(asked) if done == Some(asked) => {
                self.step = Step::Mapped;
                true
            }
            _ => false,
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for Synced {
    fn event(_: &mut Self, _: &WlRegistry, _: wayland_client::protocol::wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

delegate_noop!(Synced: XdgActivationV1);

impl Dispatch<WlCallback, u32> for Synced {
    fn event(synced: &mut Self, _: &WlCallback, event: wl_callback::Event, asked: &u32, _: &Connection, _: &QueueHandle<Self>) {
        if let wl_callback::Event::Done { .. } = event {
            synced.done = Some(*asked);
        }
    }
}
