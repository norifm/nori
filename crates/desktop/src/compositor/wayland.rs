//! Wayland requests winit leaves to the app. A queue on winit's connection gets wheel times and holds
//! (fingers resting on the pad stop a gliding scroll). Activation and unmapping use the same display.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::time::Duration;

use nori_host::desktop::instance::Ask;
use wayland_client::backend::{Backend, ObjectId};
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::{wl_pointer::{self, WlPointer}, wl_registry::WlRegistry, wl_seat, wl_surface::WlSurface};
use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols::wp::pointer_gestures::zv1::client::zwp_pointer_gesture_hold_v1::{self, ZwpPointerGestureHoldV1};
use wayland_protocols::wp::pointer_gestures::zv1::client::zwp_pointer_gestures_v1::ZwpPointerGesturesV1;
use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;
use winit::event::TouchPhase;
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

/// What the event loop reads from the queue: wheel times and holds.
pub(super) struct State {
    gestures: Option<ZwpPointerGesturesV1>,
    /// The seat's pointer while it has one, and its hold gesture.
    pointer: Option<(WlPointer, Option<ZwpPointerGestureHoldV1>)>,
    axes: Axes,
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
        let mut state = State { gestures, pointer: None, axes: Axes::default(), began: false };
        // Pointer frames and axis stops are available from seat version 5.
        if let Ok(_seat) = globals.bind::<wl_seat::WlSeat, _, _>(&qh, 5..=7, ()) {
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

    /// Time since this swipe began, independent of how fast winit drains the batch.
    pub(super) fn wheel_time(&mut self, phase: TouchPhase) -> Option<Duration> {
        self.queue.dispatch_pending(&mut self.state).ok()?;
        self.state.wheel_time(phase)
    }

    /// Whether a hold began since last asked.
    pub(super) fn began(&mut self) -> bool {
        let _ = self.queue.dispatch_pending(&mut self.state);
        self.state.hold_began()
    }
}

impl State {
    #[cfg(test)]
    pub(super) fn new() -> Self {
        Self { gestures: None, pointer: None, axes: Axes::default(), began: false }
    }

    pub(super) fn pointer_event(&mut self, event: wl_pointer::Event) {
        self.axes.record(event);
    }

    /// The time of the frame winit passes on as its next wheel event.
    pub(super) fn wheel_time(&mut self, phase: TouchPhase) -> Option<Duration> {
        self.axes.time(phase)
    }

    /// Leaves the axis frames queued: they can be read before winit passes their wheel events on.
    pub(super) fn hold_began(&mut self) -> bool {
        std::mem::take(&mut self.began)
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(state: &mut Self, seat: &wl_seat::WlSeat, event: wl_seat::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        let wl_seat::Event::Capabilities { capabilities: WEnum::Value(capabilities) } = event else { return };
        let pointer = capabilities.contains(wl_seat::Capability::Pointer);
        if pointer && state.pointer.is_none() {
            let p = seat.get_pointer(qh, ());
            let hold = state.gestures.as_ref().map(|g| g.get_hold_gesture(&p, qh, ()));
            state.pointer = Some((p, hold));
        } else if !pointer {
            if let Some((p, hold)) = state.pointer.take() {
                if let Some(hold) = hold {
                    hold.destroy();
                }
                p.release();
                state.axes = Axes::default();
            }
        }
    }
}

impl Dispatch<ZwpPointerGestureHoldV1, ()> for State {
    fn event(state: &mut Self, _: &ZwpPointerGestureHoldV1, event: zwp_pointer_gesture_hold_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        state.began = waiting(state.began, &event);
    }
}

/// A swipe can cancel a hold before the event loop drains the queue.
fn waiting(began: bool, event: &zwp_pointer_gesture_hold_v1::Event) -> bool {
    use zwp_pointer_gesture_hold_v1::Event;
    match event {
        Event::Begin { .. } => true,
        Event::End { cancelled, .. } => began && *cancelled == 0,
        _ => began,
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &WlRegistry, _: wayland_client::protocol::wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

#[derive(Default)]
struct Axes {
    // winit combines both axes and their stops into a single MouseWheel per frame, for every frame on
    // its windows' surfaces, which are the only ones nori has.
    pending: Option<(u32, bool)>,
    frames: VecDeque<(u32, bool)>,
    start: Option<u32>,
}

impl Axes {
    fn record(&mut self, event: wl_pointer::Event) {
        use wl_pointer::Event;
        match event {
            Event::Axis { time, .. } => { self.pending.get_or_insert((time, false)); }
            Event::AxisStop { time, .. } => self.pending = Some((time, true)),
            Event::Frame => self.frames.extend(self.pending.take()),
            _ => {}
        }
    }

    fn time(&mut self, phase: TouchPhase) -> Option<Duration> {
        let start = self.start.take();
        let (time, stop) = self.frames.pop_front()?;
        if stop != (phase == TouchPhase::Ended) {
            self.frames.clear();
            return None;
        }
        let start = if phase == TouchPhase::Started { time } else { start? };
        if !stop {
            self.start = Some(start);
        }
        Some(Duration::from_millis(time.wrapping_sub(start).into()))
    }
}

impl Dispatch<WlPointer, ()> for State {
    fn event(state: &mut Self, _: &WlPointer, event: wl_pointer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        state.pointer_event(event);
    }
}

delegate_noop!(State: XdgActivationV1);
delegate_noop!(State: ZwpPointerGesturesV1);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_delayed_batch_keeps_axis_times_across_clock_wrap() {
        use wl_pointer::{Axis, Event};
        let axis = WEnum::Value(Axis::VerticalScroll);
        let mut axes = Axes::default();
        for time in [u32::MAX - 9, 0] {
            for axis in [axis, WEnum::Value(Axis::HorizontalScroll)] {
                axes.record(Event::Axis { time, axis, value: 30. });
            }
            axes.record(Event::Frame);
        }
        axes.record(Event::AxisStop { time: 10, axis });
        axes.record(Event::Frame);
        assert_eq!(axes.time(TouchPhase::Started), Some(Duration::ZERO));
        assert_eq!(axes.time(TouchPhase::Moved), Some(Duration::from_millis(10)));
        assert_eq!(axes.time(TouchPhase::Ended), Some(Duration::from_millis(20)));
        assert_eq!(axes.time(TouchPhase::Started), None);
    }

    #[test]
    fn a_hold_motion_cancelled_before_it_was_read_is_not_passed_on() {
        use zwp_pointer_gesture_hold_v1::Event::End;
        assert!(!waiting(true, &End { serial: 0, time: 0, cancelled: 1 }), "the scroll that cancelled it is under way");
        assert!(waiting(true, &End { serial: 0, time: 0, cancelled: 0 }), "fingers that rested and lifted still stop a glide");
        assert!(!waiting(false, &End { serial: 0, time: 0, cancelled: 0 }), "a hold passed on already waits no more");
    }
}
