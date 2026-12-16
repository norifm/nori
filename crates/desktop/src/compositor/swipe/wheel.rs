//! AppKit and Wayland provide finger lift. Windows and XInput2 only give us a stream of
//! wheel ticks, including inertia, so commit once and latch until a quiet gap.
use std::time::{Duration, Instant};
use winit::event::{MouseScrollDelta, TouchPhase};

const QUIET: Duration = Duration::from_millis(160);
pub(in crate::compositor) const PIXELS: f32 = 180.;
const LINES: f32 = 4.;
// Small corrections should neither shift the page nor flash an arrow.
pub(super) const SLOP: f32 = 4.;
const LOCK: f32 = 24.;

#[derive(Default)]
pub(in crate::compositor) struct Wheel {
    state: State,
    line_until: Option<Instant>,
}

#[derive(Default)]
enum State {
    #[default]
    Scroll,
    FirstMotion,
    Drag { forward: bool, x: f32, deciding: Option<f32>, samples: u8 },
    Committed,
}

#[derive(Debug, PartialEq)]
pub(in crate::compositor) enum Action {
    Scroll,
    Consume,
    Navigate(bool),
}

impl Wheel {
    pub(in crate::compositor) fn cancel(&mut self) {
        self.state = State::Scroll;
    }

    // Signed logical pixels, independent of the window size and commit threshold.
    pub(in crate::compositor) fn distance(&self) -> f32 {
        match self.state {
            State::Drag { x, .. } => x.signum() * (x.abs() - SLOP).max(0.),
            _ => 0.,
        }
    }

    // Only a visible, unfinished drag needs a wakeup. Other bursts expire lazily.
    #[cfg(any(test, not(target_os = "macos")))]
    pub(in crate::compositor) fn deadline(&self) -> Option<Instant> {
        self.line_until.filter(|_| self.distance() != 0.)
    }

    pub(in crate::compositor) fn motion(
        &mut self,
        now: Instant,
        phase: TouchPhase,
        delta: MouseScrollDelta,
        pixels: (f32, f32),
        can_start: impl FnOnce(bool) -> bool,
    ) -> Action {
        use TouchPhase::*;
        if phase == Cancelled {
            self.cancel();
            return Action::Scroll;
        }
        let (dx, dy) = match delta {
            MouseScrollDelta::PixelDelta(_) => {
                if self.line_until.take().is_some() {
                    self.cancel();
                }
                if phase == Started {
                    self.state = State::FirstMotion;
                }
                pixels
            }
            MouseScrollDelta::LineDelta(x, y) => {
                if self.line_until.is_none_or(|end| now >= end) {
                    self.state = State::FirstMotion;
                }
                // Reject wheel notches at the start. A smooth stream can also
                // land on a whole line once the hand is moving.
                let locked = matches!(self.state, State::Drag { deciding: None, .. } | State::Committed);
                if !locked && x != 0. && (x - x.round()).abs() <= 0.001 {
                    self.cancel();
                }
                self.line_until = Some(now + QUIET);
                (x * PIXELS / LINES, y * PIXELS / LINES)
            }
        };
        if matches!(self.state, State::FirstMotion) && (dx, dy) != (0., 0.) {
            let forward = dx < 0.;
            self.state = if dx.abs() > 3. * dy.abs() && can_start(forward) {
                State::Drag { forward, x: 0., deciding: Some(0.), samples: 0 }
            } else {
                State::Scroll
            };
        }
        if matches!(self.state, State::Committed) {
            return Action::Consume;
        }
        let State::Drag { forward, x, deciding, samples } = &mut self.state else {
            return Action::Scroll;
        };
        *x += dx;
        if dx != 0. {
            *samples = samples.saturating_add(1);
        }
        // Split-axis events can start a diagonal with a pure X sample. Once
        // horizontal intent is clear, corrections on Y no longer fight the drag.
        if let Some(vertical) = deciding {
            *vertical += dy.abs();
            if x.abs() <= 3. * *vertical || (*x < 0.) != *forward {
                self.cancel();
                return Action::Scroll;
            }
            if x.abs() >= LOCK && *samples >= 2 {
                *deciding = None;
            }
        }
        // Pulling through the origin cancels this direction without opening
        // the opposite history entry or passing the rest to a scrolling list.
        *x = if *forward { x.min(0.) } else { x.max(0.) };
        let forward = *forward;
        if self.line_until.is_some() {
            if *samples >= 4 && x.abs() >= PIXELS {
                self.state = State::Committed;
                return Action::Navigate(forward);
            }
        } else if phase == Ended {
            let commit = x.abs() >= PIXELS;
            self.cancel();
            if commit {
                return Action::Navigate(forward);
            }
        }
        Action::Consume
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Action::*;
    use MouseScrollDelta::*;
    use TouchPhase::*;

    #[test]
    fn phased_swipes_commit_on_lift_and_can_pull_back_or_cancel() {
        let mut wheel = Wheel::default();
        let now = Instant::now();
        let mut send = |phase, x, y| {
            let action = wheel.motion(now, phase, PixelDelta(Default::default()), (x, y), |_| true);
            (action, wheel.distance())
        };
        assert_eq!(send(Started, 0., 0.), (Scroll, 0.));
        assert_eq!(send(Moved, 2., 0.), (Consume, 0.));
        let (action, progress) = send(Moved, PIXELS / 2., 2.);
        assert_eq!(action, Consume);
        assert_eq!(progress, 2. + PIXELS / 2. - SLOP);
        let (action, past) = send(Moved, PIXELS, 0.);
        assert_eq!(action, Consume);
        assert_eq!(past - progress, PIXELS);
        assert_eq!(send(Ended, 0., 0.), (Navigate(false), 0.));
        assert_eq!(send(Moved, PIXELS, 0.).0, Scroll, "no fresh start");
        assert_eq!(send(Started, -PIXELS, 0.), (Consume, -PIXELS + SLOP));
        assert_eq!(send(Ended, 0., 0.), (Navigate(true), 0.));
        send(Started, 2. * PIXELS, 0.);
        let (_, reversed) = send(Moved, -1.5 * PIXELS, 0.);
        assert_eq!(reversed, PIXELS / 2. - SLOP);
        assert_eq!(send(Ended, 0., 0.), (Consume, 0.));
        send(Started, PIXELS, 0.);
        assert_eq!(send(Cancelled, 0., 0.), (Scroll, 0.));
        assert_eq!(send(Ended, 0., 0.), (Scroll, 0.));
    }

    #[test]
    fn a_horizontal_drag_tolerates_vertical_corrections_even_when_pulling_back() {
        let mut wheel = Wheel::default();
        let delta = PixelDelta(Default::default());
        let mut send = |phase, x, y| {
            let action = wheel.motion(Instant::now(), phase, delta, (x, y), |_| true);
            (action, wheel.distance())
        };
        for way in [-1., 1.] {
            send(Started, way * 16., 1.);
            send(Moved, way * 24., -1.);
            for _ in 0..10 {
                assert_eq!(send(Moved, way * 12., 3.).0, Consume);
                let (_, at) = send(Moved, 0., -3.);
                assert_eq!(send(Moved, 0., 2.), (Consume, at));
            }
            let (_, far) = send(Moved, way * 100., 1.);
            let (action, near) = send(Moved, -way * 50., 3.);
            assert_eq!(action, Consume);
            assert!(near.abs() < far.abs());
            assert_eq!(send(Ended, 0., 0.), (Navigate(way < 0.), 0.));
        }
    }

    #[test]
    fn vertical_diagonal_and_shelf_gestures_never_turn_into_history() {
        for (x, y) in [(0., 8.), (5., 4.), (3., 1.), (20., 0.)] {
            let mut wheel = Wheel::default();
            let now = Instant::now();
            let delta = PixelDelta(Default::default());
            assert_eq!(wheel.motion(now, Started, delta, (x, y), |_| y != 0.), Scroll);
            for phase in [Moved, Ended] {
                assert_eq!(wheel.motion(now, phase, delta, (PIXELS, 0.), |_| panic!("already scrolling")), Scroll);
            }
        }
    }

    #[test]
    fn smooth_lines_navigate_once_through_inertia_then_allow_the_reverse() {
        let mut wheel = Wheel::default();
        let now = Instant::now();
        let mut send = |ms, dx| {
            let time = now + Duration::from_millis(ms);
            wheel.motion(time, Moved, LineDelta(dx, 0.), (0., 0.), |_| true)
        };
        for i in 0..8 {
            assert_eq!(send(i * 10, 0.5), if i == 7 { Navigate(false) } else { Consume });
        }
        for i in 8..32 {
            assert_eq!(send(i * 10, 0.5), Consume);
        }
        for i in 0..8 {
            assert_eq!(send(500 + i * 10, -0.5), if i == 7 { Navigate(true) } else { Consume });
        }
        assert_eq!(wheel.deadline(), None);
        assert_eq!(wheel.distance(), 0.);
    }

    #[test]
    fn a_whole_line_mid_swipe_does_not_drop_the_gesture() {
        let mut wheel = Wheel::default();
        let now = Instant::now();
        let mut send = |dx| wheel.motion(now, Moved, LineDelta(dx, 0.), (0., 0.), |_| true);
        for dx in [0.5, 0.5, 1., 1.5] {
            assert_eq!(send(dx), Consume);
        }
        assert_eq!(send(0.5), Navigate(false));
    }

    #[test]
    fn clicks_split_axis_scrolls_and_interrupted_drags_stay_on_the_page() {
        let now = Instant::now();
        for (dx, dy) in [(1., 0.), (-2., 0.), (0., 0.25), (0.25, 0.)] {
            let mut wheel = Wheel::default();
            let mut send = |x, y| wheel.motion(now, Moved, LineDelta(x, y), (0., 0.), |_| true);
            send(dx, dy);
            if dx == 0.25 {
                assert_eq!(send(0., 0.25), Scroll);
            }
            for _ in 0..12 {
                assert_eq!(send(0.5, 0.), Scroll);
            }
            assert_eq!(wheel.deadline(), None);
        }
        let mut wheel = Wheel::default();
        let delta = LineDelta(0.5, 0.);
        wheel.motion(now, Moved, delta, (0., 0.), |_| true);
        assert_eq!(wheel.deadline(), Some(now + QUIET));
        wheel.cancel();
        assert_eq!(wheel.deadline(), None);
        assert_eq!(wheel.distance(), 0.);
        assert_eq!(wheel.motion(now, Moved, delta, (0., 0.), |_| true), Scroll);
        assert_eq!(wheel.motion(now + QUIET, Moved, delta, (0., 0.), |_| true), Consume);
    }
}
