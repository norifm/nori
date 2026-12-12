//! Wayland requests winit leaves to the app. A queue on winit's connection gets touchpad holds
//! (fingers resting on the pad stop a gliding scroll). Activation and unmapping use the same display.

use std::ffi::c_void;

use nori_host::desktop::instance::Ask;
use wayland_client::backend::{Backend, ObjectId};
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::{wl_pointer::WlPointer, wl_registry::WlRegistry, wl_seat, wl_surface::WlSurface};
use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols::wp::pointer_gestures::zv1::client::zwp_pointer_gesture_hold_v1::{self, ZwpPointerGestureHoldV1};
use wayland_protocols::wp::pointer_gestures::zv1::client::zwp_pointer_gestures_v1::ZwpPointerGesturesV1;
use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{UserAttentionType, Window};

pub(super) struct Wayland {
    connection: Connection,
    activation: Option<XdgActivationV1>,
    /// Some until the window has its first buffer, even if no launcher is waiting.
    pending: Option<Vec<Show>>,
    queue: EventQueue<State>,
    state: State,
}

struct Show {
    ask: Option<Ask>,
    token: Option<String>,
}

struct State {
    gestures: Option<ZwpPointerGesturesV1>,
    /// The seat's pointer while it has one, and its hold gesture.
    pointer: Option<(WlPointer, ZwpPointerGestureHoldV1)>,
    began: bool,
}

impl Wayland {
    /// Shares winit's connection across all windows.
    ///
    /// # Safety
    /// `display` is a live `wl_display` that outlives the returned value.
    pub(super) unsafe fn new(display: *mut c_void) -> Option<Self> {
        // SAFETY: as the caller promised.
        let connection = Connection::from_backend(unsafe { Backend::from_foreign_display(display.cast()) });
        let (globals, mut queue) = registry_queue_init::<State>(&connection).ok()?;
        let qh = queue.handle();
        let activation = globals.bind(&qh, 1..=1, ()).ok();
        let gestures = globals.bind(&qh, 3..=3, ()).ok();
        let mut state = State { gestures, pointer: None, began: false };
        if state.gestures.is_some() {
            let _: Option<wl_seat::WlSeat> = globals.bind(&qh, 1..=7, ()).ok();
            // The seat's capabilities, and with them the pointer's hold gesture.
            queue.roundtrip(&mut state).ok()?;
        }
        let pending = std::env::var("XDG_ACTIVATION_TOKEN").ok().into_iter()
            .map(|token| Show { ask: None, token: Some(token) }).collect();
        Some(Self { connection, activation, pending: Some(pending), queue, state })
    }

    fn surface(&self, window: &Window) -> Option<WlSurface> {
        let RawWindowHandle::Wayland(raw) = window.window_handle().ok()?.as_raw() else { return None };
        // SAFETY: winit owns this wl_surface on our display. Only used while window is borrowed.
        let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), raw.surface.as_ptr().cast()) }.ok()?;
        WlSurface::from_id(&self.connection, id).ok()
    }

    /// An invisible surface may never get another frame callback. Detach its buffer now.
    pub(super) fn unmap(&mut self, window: &Window) {
        for show in self.pending.replace(Vec::new()).into_iter().flatten() {
            if let Some(ask) = show.ask { ask.decline(); }
        }
        if let Some(surface) = self.surface(window) {
            surface.attach(None, 0, 0);
            surface.commit();
            let _ = self.connection.flush();
        }
    }

    pub(super) fn show(&mut self, window: &Window, ask: Option<Ask>, token: Option<String>) {
        let show = Show { ask, token };
        if let Some(pending) = &mut self.pending {
            pending.push(show);
        } else {
            self.activate(window, show);
        }
    }

    pub(super) fn awaiting_show(&self) -> bool {
        self.pending.as_ref().is_some_and(|pending| !pending.is_empty())
    }

    pub(super) fn presented(&mut self, window: &Window) {
        if let Some(pending) = self.pending.take() {
            for show in pending {
                self.activate(window, show);
            }
        }
    }

    /// A launcher can supply a token. MPRIS Raise can only ask for attention.
    fn activate(&self, window: &Window, show: Show) {
        if let (Some(activation), Some(token), Some(surface)) = (&self.activation, show.token, self.surface(window)) {
            activation.activate(token, &surface);
            let _ = self.connection.flush();
        } else {
            window.request_user_attention(Some(UserAttentionType::Informational));
        }
        if let Some(ask) = show.ask { ask.answer(); }
    }

    /// Whether a hold began since last asked.
    pub(super) fn began(&mut self) -> bool {
        let _ = self.queue.dispatch_pending(&mut self.state);
        std::mem::take(&mut self.state.began)
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(state: &mut Self, seat: &wl_seat::WlSeat, event: wl_seat::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        let wl_seat::Event::Capabilities { capabilities: WEnum::Value(capabilities) } = event else { return };
        let Some(gestures) = &state.gestures else { return };
        let pointer = capabilities.contains(wl_seat::Capability::Pointer);
        if pointer && state.pointer.is_none() {
            let p = seat.get_pointer(qh, ());
            let hold = gestures.get_hold_gesture(&p, qh, ());
            state.pointer = Some((p, hold));
        } else if !pointer {
            if let Some((p, hold)) = state.pointer.take() {
                hold.destroy();
                if p.version() >= 3 {
                    p.release();
                }
            }
        }
    }
}

impl Dispatch<ZwpPointerGestureHoldV1, ()> for State {
    fn event(state: &mut Self, _: &ZwpPointerGestureHoldV1, event: zwp_pointer_gesture_hold_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let zwp_pointer_gesture_hold_v1::Event::Begin { .. } = event {
            state.began = true;
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &WlRegistry, _: wayland_client::protocol::wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

delegate_noop!(State: XdgActivationV1);
delegate_noop!(State: ignore WlPointer);
delegate_noop!(State: ZwpPointerGesturesV1);
