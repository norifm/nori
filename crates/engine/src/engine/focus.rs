//! The audio focus, kept beside the play state (`nori_player::focus`): a change and a press are taken
//! in the order they came, so an answer is never about a state already left.

use nori_player::focus::{Focus, FocusState, Hold, Step};
use nori_player::pipeline::{App, Queue};

use super::{Clock, Command, Event, Library, Playback, Worker};

/// The platform's audio focus (Android's): asked for before the music sounds, given back when the
/// listener pauses. Called on the engine's thread.
pub trait FocusRequest: Send {
    /// Whether the focus was granted.
    fn request(&mut self) -> bool;
    fn abandon(&mut self);
}

/// The focus state, the platform's door to it (none: always granted), and the hold last said.
#[derive(Default)]
pub(super) struct Focused {
    pub(super) state: FocusState,
    request: Option<Box<dyn FocusRequest>>,
    said: Hold,
}

impl<L: Library, A: App, Q: Queue, E: FnMut(Event), C: Clock> Worker<L, A, Q, E, C> {
    pub(super) fn ask_focus_of(&mut self, request: Box<dyn FocusRequest>) {
        self.focus.request = Some(request);
    }

    /// Play pressed: whether the music may sound. Refused, it is said again even if the hold is the
    /// same, since the client took the press as playing.
    pub(super) fn focus_play(&mut self) -> bool {
        let Focused { state, request, .. } = &mut self.focus;
        let granted = state.play(|| request.as_mut().is_none_or(|r| r.request()));
        if granted {
            self.say_hold();
        } else {
            self.p.queue.live.cancel_waiting_next();
            self.cancel_continuation();
            self.focus.said = self.focus.state.hold;
            (self.events)(Event::Focus { hold: self.focus.said, plays: self.plays });
        }
        granted
    }

    /// The listener paused, or the music went elsewhere: the focus is given back. Not while following
    /// another device, whose play is heard here again on play; what a loss held is over all the same.
    pub(super) fn focus_paused(&mut self) {
        self.cancel_continuation();
        if self.following.is_some() {
            self.focus.state.paused_keeping_focus();
            return self.say_hold();
        }
        let Focused { state, request, .. } = &mut self.focus;
        state.paused(|| {
            if let Some(r) = request.as_mut() {
                r.abandon();
            }
        });
        self.say_hold();
    }

    /// A late refill must not undo a pause or retry a play the platform refused.
    fn cancel_continuation(&mut self) {
        if self.playback == Playback::Exhausted {
            self.set(Playback::StoppedAtEnd);
        }
    }

    /// The focus changed: what the music does is the focus state's, with a plugin's word.
    pub(super) fn focus_changed(&mut self, change: Focus, now: i64) {
        let wants_play = match (&self.away, self.led()) {
            (Some(a), _) => a.playing,
            // Unless paused here, a guest resumes with the host without asking for focus again.
            (None, Some(f)) => !f.held,
            (None, None) => self.going(),
        };
        let app = &mut self.p.app;
        let step = self.focus.state.changed(change, wants_play, |f, nori| app.audio_focus(f, nori));
        self.p.app.log(&format!("audio focus {change:?}: {step:?}, {:?}", self.focus.state.hold));
        // A paused or exhausted player may still be waiting for Next. Losing focus
        // then needs no audible pause, but the reply must not start playback.
        if step == Step::Pause || (!wants_play && matches!(change, Focus::Lost | Focus::LostTransient)) {
            self.p.queue.live.cancel_waiting_next();
            self.cancel_continuation();
        }
        match step {
            Step::Pause => match self.following.as_mut() {
                Some(f) => {
                    f.hold(true);
                    self.status.lock().held = true;
                    self.pause(now, self.settings.fade_ms);
                }
                None => self.obey(Command::Pause(None), now),
            },
            Step::Resume => match self.following.as_mut() {
                Some(f) => {
                    f.hold(false);
                    self.status.lock().held = false;
                }
                None if self.away.is_some() => self.obey(Command::Play, now),
                None => self.play(),
            },
            Step::Stay => {}
        }
        self.say_hold();
    }

    pub(super) fn say_hold(&mut self) {
        let hold = self.focus.state.hold;
        if hold != self.focus.said {
            self.focus.said = hold;
            (self.events)(Event::Focus { hold, plays: self.plays });
        }
    }
}

impl Drop for Focused {
    /// The engine stopped: the focus goes with it.
    fn drop(&mut self) {
        let Focused { state, request, .. } = self;
        state.paused(|| {
            if let Some(r) = request.as_mut() {
                r.abandon();
            }
        });
    }
}
