//! Touchpad holds on Wayland (pointer-gestures v3): fingers resting on the pad stop a scroll that glides
//! on, as GTK and Firefox do. winit passes no holds on, so these come on a queue of their own on the
//! window's connection, which winit's reads fill and the event loop drains ([`Holds::began`]).

use std::ffi::c_void;

use wayland_client::backend::Backend;
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::{wl_pointer::WlPointer, wl_registry::WlRegistry, wl_seat};
use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols::wp::pointer_gestures::zv1::client::zwp_pointer_gesture_hold_v1::{self, ZwpPointerGestureHoldV1};
use wayland_protocols::wp::pointer_gestures::zv1::client::zwp_pointer_gestures_v1::ZwpPointerGesturesV1;

pub(super) struct Holds {
    queue: EventQueue<State>,
    state: State,
}

struct State {
    gestures: ZwpPointerGesturesV1,
    /// The seat's pointer while it has one, and its hold gesture.
    pointer: Option<(WlPointer, ZwpPointerGestureHoldV1)>,
    began: bool,
}

impl Holds {
    /// Listens on `display`; None where the compositor offers no holds.
    ///
    /// # Safety
    /// `display` is a live `wl_display` that outlives the returned value.
    pub(super) unsafe fn new(display: *mut c_void) -> Option<Self> {
        // SAFETY: as the caller promised.
        let connection = Connection::from_backend(unsafe { Backend::from_foreign_display(display.cast()) });
        let (globals, mut queue) = registry_queue_init::<State>(&connection).ok()?;
        let qh = queue.handle();
        let gestures = globals.bind(&qh, 3..=3, ()).ok()?;
        let _: wl_seat::WlSeat = globals.bind(&qh, 1..=7, ()).ok()?;
        let mut state = State { gestures, pointer: None, began: false };
        // The seat's capabilities, and with them the pointer's hold gesture.
        queue.roundtrip(&mut state).ok()?;
        Some(Self { queue, state })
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
        let pointer = capabilities.contains(wl_seat::Capability::Pointer);
        if pointer && state.pointer.is_none() {
            let p = seat.get_pointer(qh, ());
            let hold = state.gestures.get_hold_gesture(&p, qh, ());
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

delegate_noop!(State: ignore WlPointer);
delegate_noop!(State: ZwpPointerGesturesV1);
