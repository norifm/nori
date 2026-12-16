//! Use AppKit's physical phases. winit folds momentum into a second gesture and
//! reports cancellation as a normal end. Settle on lift, before the inertial tail.
use super::{Callbacks, wheel::{Action, Wheel}};
use super::super::{contained, Shared, Wake};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{
    NSEvent, NSEventMask, NSEventModifierFlags as Mods, NSEventPhase as Phase, NSEventType,
    NSWindow,
};
use slint::LogicalPosition;
use std::cell::{Cell, RefCell};
use std::time::Instant;
use winit::event::{MouseScrollDelta, TouchPhase};
use std::ptr::NonNull;
use std::rc::{Rc, Weak};

pub(in crate::compositor) struct Monitor(Retained<AnyObject>, Rc<Swipes>);

impl Drop for Monitor {
    fn drop(&mut self) {
        // SAFETY: this is the token returned by addLocalMonitor below.
        unsafe { NSEvent::removeMonitor(&self.0) };
    }
}

struct Swipes {
    window: Retained<NSWindow>,
    shared: Weak<Shared>,
    callbacks: Callbacks,
    wheel: RefCell<Wheel>,
    swallow_momentum: Cell<bool>,
}

impl Monitor {
    pub(in crate::compositor) fn cancel(&self) {
        let mut wheel = self.1.wheel.borrow_mut();
        if wheel.distance() != 0. {
            (self.1.callbacks.progress)(0.);
        }
        wheel.cancel();
    }

    pub(in crate::compositor) fn install(shared: &Rc<Shared>, window: Retained<NSWindow>) -> Option<Self> {
        let swipes = Rc::new(Swipes {
            window,
            shared: Rc::downgrade(shared),
            callbacks: shared.swipe.take()?,
            wheel: RefCell::default(),
            swallow_momentum: Cell::new(false),
        });
        let state = swipes.clone();
        let handler = RcBlock::new(move |event: NonNull<NSEvent>| {
            let mut result = event.as_ptr();
            // SAFETY: AppKit lends the event for this call on the main thread.
            contained(|| {
                if state.handle(unsafe { event.as_ref() }) {
                    result = std::ptr::null_mut();
                }
            });
            result
        });
        // SAFETY: pass the original event through or consume it by returning nil.
        unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::ScrollWheel | NSEventMask::Swipe, &handler) }.map(|token| Self(token, swipes))
    }
}

impl Swipes {
    fn handle(&self, event: &NSEvent) -> bool {
        if event.windowNumber() != self.window.windowNumber() {
            return false;
        }
        let Some(shared) = self.shared.upgrade() else { return false };
        let allowed = |forward| {
            if !self.window.isKeyWindow() || event.modifierFlags().intersects(Mods::Shift | Mods::Control | Mods::Command | Mods::Option)
                || !self.callbacks.available(&shared, forward)
            {
                return false;
            }
            let Some(view) = self.window.contentView() else { return false };
            let at = view.convertPoint_fromView(event.locationInWindow(), None);
            shared.swipe_page_at(LogicalPosition::new(at.x as f32, at.y as f32))
        };
        if event.r#type() == NSEventType::Swipe {
            let forward = event.deltaX() < 0.;
            if event.deltaX().abs() <= 3. * event.deltaY().abs() || !allowed(forward) {
                return false;
            }
            shared.navigate(forward);
            return true;
        }
        if event.momentumPhase() != Phase::None {
            return self.swallow_momentum.get();
        }
        if !event.hasPreciseScrollingDeltas() {
            return false;
        }
        let phase = match event.phase() {
            Phase::Began => TouchPhase::Started,
            Phase::Changed => TouchPhase::Moved,
            Phase::Ended => TouchPhase::Ended,
            Phase::Cancelled => TouchPhase::Cancelled,
            _ => return false,
        };
        if phase == TouchPhase::Started {
            self.swallow_momentum.set(false);
        }
        let mut wheel = self.wheel.borrow_mut();
        let before = wheel.distance();
        let pixels = (event.scrollingDeltaX() as f32, event.scrollingDeltaY() as f32);
        let action = wheel.motion(Instant::now(), phase, MouseScrollDelta::PixelDelta(Default::default()), pixels, |forward| {
            NSEvent::isSwipeTrackingFromScrollEventsEnabled() && allowed(forward)
        });
        let after = wheel.distance();
        drop(wheel);
        let consume = action != Action::Scroll;
        if consume && !self.swallow_momentum.replace(true) {
            // MayBegin may already have reached a nested Flickable.
            let _ = shared.proxy.send_event(Wake::CancelWheel);
        }
        if !consume {
            self.swallow_momentum.set(false);
        }
        if let Action::Navigate(forward) = action {
            if self.window.isKeyWindow() && self.callbacks.available(&shared, forward) {
                shared.navigate(forward);
            }
        }
        if before != after {
            (self.callbacks.progress)(after);
        }
        consume
    }
}
