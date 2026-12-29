//! Following another device's playback place for place (a jam guest listening along). The leader's
//! place rules: this engine starts where the leader is heard at the moment its own music is heard, and
//! starts again where it is when it strays far or the leader jumps. In between it stays in step as a
//! clock loop does: the output slips a frame in or leaves one out now and then ([`crate::output`]), at
//! the rate this device drifts from the leader (learned from the gaps over the last minute), plus a
//! little to close a gap beyond a few ms. Song time is never moved: the place heard stays exact. What
//! the output holds already is written again only to put a start right once its place settles: a
//! drift is slipped away in the music written next, however deep the output, and a reading off the
//! others (an output's delay misread for a moment) is not acted on until the next one agrees. This
//! device's own pause holds its listening here; play joins the leader again where it is then.
//! Here are the decisions; the worker carries them out.

use std::collections::VecDeque;

use crate::output::Slipped;

/// Most closing a gap adds to the slip either way, ms a ms.
pub(super) const CLOSE_MAX: f64 = 0.005;
/// Most the drift is made up for either way, ms a ms.
const DRIFT_MAX: f64 = 0.003;
/// Gaps within this are left to the drift's slip alone, ms.
const DEADBAND_MS: f64 = 1.0;
/// Within this of a start, the output telling its delay anew (an Android track's first timestamp) is
/// part of the start: put right from what the output can still replace, µs.
const START_SETTLES_US: i64 = 5_000_000;
/// Slips closer than this to the one written are not changed to.
const SLIP_STEP: f64 = 0.000_02;
/// While in step the place is read this often, µs.
const LOOK_EVERY_US: i64 = 2_000_000;
/// The drift is learned from the readings of this long, µs, once they span [`DRIFT_FROM_US`].
const DRIFT_OVER_US: i64 = 60_000_000;
const DRIFT_FROM_US: i64 = 8_000_000;
/// Readings this far off where the last runs on to start the drift's readings afresh, ms.
const STEP_MS: f64 = 3.0;
/// The leader's word moving its place this far is put right from what the output can still replace, ms.
const RELINED_MS: f64 = 2.0;
/// The gap now is the median of this many readings, each run on to now.
const LEVEL_OF: usize = 3;
/// Further than this from the leader, ms, the place is started again rather than slipped back.
const STRAY_MS: f64 = 500.0;
/// After a start the place heard is judged only once two readings this far apart agree (an output's
/// first readings after it starts are estimates: Android's before its first timestamp), µs.
const SETTLE_US: i64 = 250_000;
/// Readings agreeing within this have settled, ms.
const SETTLED_MS: f64 = 3.0;
/// Elsewhere in a mix than the leader for this long, µs, this one starts again where the leader is. Not at once: the two
/// change songs in a mix a moment apart.
const MIX_ASTRAY_US: i64 = 1_500_000;
/// Starts again this often in one mix at most, the last time on the leader's song alone ([`Following::unmixed`]).
const MIX_STARTS: u8 = 2;
/// Most a start is planned ahead of its moment for an output slow to start, µs.
const START_DELAY_MAX_US: i64 = 1_000_000;
/// The leader's place moving this far from where its last word runs on is a jump there (a seek, a
/// skipped silence), ms: followed at once.
const LEAP_MS: f64 = 30.0;
/// While the output settles, only jumps beyond [`STRAY_MS`] need another start, µs.
const LEAP_QUIET_US: i64 = 1_500_000;
/// From deciding to start to the music being heard: the song opened, decoded and in the output, µs;
/// twice as long after each start whose music was not ready in time, up to [`START_LEAD_MAX_US`].
pub(super) const START_LEAD_US: i64 = 300_000;
const START_LEAD_MAX_US: i64 = 4_800_000;
/// On another song than the leader's for this long while its own change of song is under way (its word
/// on the change comes late), µs, this one starts on the leader's.
const ELSEWHERE_US: i64 = 600_000;

/// The leader's playback: song `index` (in this engine's queue) was at `ms` at `at_us` on the engine's
/// clock (`there_us` on the leader's own), moving at `rate`.
#[derive(Debug, Clone, PartialEq)]
pub struct Led {
    pub index: usize,
    pub ms: f64,
    pub at_us: i64,
    pub there_us: i64,
    /// Host clock microseconds per local microsecond. Separate from song speed.
    pub clock_rate: f64,
    pub rate: f64,
    pub playing: bool,
    pub preparing: bool,
    pub fade_us: u32,
}

impl Led {
    fn local_rate(&self) -> f64 {
        self.rate * self.clock_rate
    }

    /// Where the leader's listener is at `us`, ms.
    pub fn place_at(&self, us: i64) -> f64 {
        if self.playing {
            self.ms + (us - self.at_us) as f64 / 1000.0 * self.local_rate()
        } else {
            self.ms
        }
    }
}

/// What this engine hears now.
#[derive(Debug, Clone, Copy)]
pub(super) struct Here {
    pub playing: bool,
    /// The song and place heard.
    pub at: Option<(usize, f64)>,
    /// Queue entries heard together during a mix.
    pub mix: Option<[usize; 2]>,
    /// What is left of the song heard, ms (infinite when its length is not known).
    pub left_ms: f64,
    /// Time the output slipped in (less what it left out) since the last start: heard, and written but
    /// not heard yet; and how long until what is written now is heard, ms.
    pub slipped: Slipped,
    /// What the device holds (which is not written again), ms.
    pub held_ms: f64,
}

impl Here {
    /// Catch up at the next editable frame if it will be heard by the
    /// next clock check. Do not cut across a track boundary.
    fn can_catch_up(&self, gap_ms: f64, rate: f64) -> bool {
        gap_ms < -LEAP_MS && self.held_ms < LOOK_EVERY_US as f64 / 1000.0
            && self.left_ms > self.held_ms * rate - gap_ms
    }
}

/// What to do now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Step {
    Stay,
    Pause,
    /// Start song `index` at `ms`, heard from `at_us`.
    Start { index: usize, ms: f64, at_us: i64 },
    /// Slip `rate` frames in per frame written from now on (leave them out when below zero), and
    /// `owed_ms` besides at most [`CLOSE_MAX`] more; with `remake`, from the first frame the output can
    /// still replace.
    Slip { rate: f64, owed_ms: f64, remake: bool },
}

/// A start under way: the music made ready from its place, heard from `at_us`; while the music playing
/// fades down, the song, place and moment to make it ready at.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Starting {
    pub at_us: i64,
    pub jump: Option<(usize, f64, i64)>,
}

/// A reading of the gap, against those before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reading {
    /// On their line.
    Kept,
    /// Off it, as was the one before: the gap stepped.
    Stepped,
    /// Off it alone: held back until the next says which.
    Odd,
}

/// The place heard after a start, as far as it can be trusted.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Settling {
    Settled,
    /// Compare the last reading with the next. After a mix or a pace change the
    /// gap can still be corrected, but no longer measures the output's start delay.
    Settling { read: Option<Read>, learn_delay: bool },
}

/// A reading at `at_us`, `gap` ms from the leader with `slipped` ms slipped in.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Read {
    at_us: i64,
    gap: f64,
    slipped: f64,
}

#[derive(Debug)]
pub(super) struct Following {
    pub led: Led,
    /// The leader jumped since this one last started.
    leapt: bool,
    /// The slip written from now on.
    pub slip: f64,
    /// How much faster this one's place runs than the leader's by itself, ms a ms: what the slip makes
    /// up for.
    drift: f64,
    /// Since the place settled after the last start: when it was read, µs, and the gap with the time
    /// slipped in until then, ms (which moves only by the drift).
    readings: VecDeque<(i64, f64)>,
    pub starting: Option<Starting>,
    /// Local queue sequence and song position decoded while the leader loads.
    pub prepared: Option<(u64, f64)>,
    /// When to look again, µs.
    pub look_at: Option<i64>,
    /// When this one last started, µs.
    started_at: i64,
    /// How long after its moment a start is heard (an output starting: a sound server, Bluetooth), as
    /// the settled place heard after a start showed it, µs.
    start_delay_us: Option<i64>,
    /// One unusually late start is not enough to revise a known route's latency.
    late_start_us: Option<i64>,
    /// The output has already been realigned once for this start. Another
    /// change in its latency must not keep restarting it.
    realigned: bool,
    /// Whether the place heard since the last start can be judged.
    settling: Settling,
    /// How long a start is planned ahead.
    start_lead_us: i64,
    /// How long before its moment the output wants to be told of a start, µs.
    pub output_lead_us: i64,
    /// Since when this one plays another song than the leader's, µs.
    elsewhere: Option<i64>,
    /// Since when this one is elsewhere in a mix than the leader, µs, and how often it started again in it.
    mix_astray: Option<i64>,
    mix_starts: u8,
    /// A reading off the line the others make, held back until the next says whether the gap stepped
    /// (when, µs; the gap with the time slipped in, ms).
    odd: Option<(i64, f64)>,
    /// The leader's last word moved its place [`RELINED_MS`] or more: looked at in the next step.
    relined: bool,
    /// This device's own pause holds its listening here.
    pub held: bool,
    /// The leader's speed and pitch, played here.
    pub speed: (f32, f32),
    /// The place in the outgoing song of a mix there, at the moment of `led`'s.
    pub mix_place: Option<Led>,
    /// Only until it is heard: music handed to this device, which others go on hearing, is started where they
    /// are, and is this device's own from then on.
    pub joins: bool,
}

impl Following {
    pub fn new(led: Led) -> Following {
        Following {
            led,
            leapt: true,
            slip: 0.0,
            drift: 0.0,
            readings: VecDeque::new(),
            starting: None,
            prepared: None,
            look_at: None,
            started_at: i64::MIN / 2,
            start_delay_us: None,
            late_start_us: None,
            realigned: false,
            settling: Settling::Settled,
            start_lead_us: START_LEAD_US,
            output_lead_us: 0,
            elsewhere: None,
            mix_astray: None,
            mix_starts: 0,
            odd: None,
            relined: false,
            held: false,
            speed: (1.0, 1.0),
            mix_place: None,
            joins: false,
        }
    }

    /// Starts where `led` runs on, and follows it no further.
    pub fn joining(led: Led) -> Following {
        Following { joins: true, ..Following::new(led) }
    }

    /// Holds the listening here (this device's own pause), or lets it join the leader again where it is.
    pub fn hold(&mut self, on: bool) {
        if self.held != on {
            self.held = on;
            self.leapt = true;
            if on {
                self.starting = None;
            }
        }
    }

    /// The last start's music was not ready by its moment (the network slow to bring it), or only after
    /// it: the next is planned further ahead.
    pub fn not_ready(&mut self) {
        self.start_lead_us = (self.start_lead_us * 2).min(START_LEAD_MAX_US);
    }

    /// Its music was not ready in time again and again.
    pub fn never_ready(&self) -> bool {
        self.start_lead_us == START_LEAD_MAX_US
    }

    /// Starts afresh where the leader is, a start under way given up.
    pub fn start_again(&mut self) {
        self.starting = None;
        self.leapt = true;
        self.start_lead_us = START_LEAD_US;
    }

    /// The first output can report a route latency when it opens, after we
    /// planned the start. Once heard, rely on its measured start delay.
    pub fn initial_delay(&self, latency: impl FnOnce() -> u64) -> i64 {
        if self.start_delay_us.is_none() && self.mix_place.is_none() {
            latency().min(START_DELAY_MAX_US as u64) as i64
        } else {
            0
        }
    }

    /// The last start began on time, allowing for the output delay if known.
    pub fn started(&mut self, delay_us: i64) {
        self.start_delay_us.get_or_insert(delay_us);
        self.start_lead_us = START_LEAD_US;
    }

    /// Catch up a confirmed late start in the queued audio, without reopening
    /// the device or jumping over the end of the song. Never repeat music.
    pub fn catch_up(&mut self, here: Here, owed_ms: f64) -> bool {
        if self.realigned || !here.can_catch_up(owed_ms, self.led.local_rate()) {
            return false;
        }
        self.realigned = true;
        true
    }

    /// The leader's newer word, at `now_us`, with the place in the outgoing song during a mix.
    pub fn lead(&mut self, led: Led, now_us: i64, mix_place: Option<Led>) {
        let old_place = std::mem::replace(&mut self.mix_place, mix_place);
        let old = std::mem::replace(&mut self.led, led);
        let new = &self.led;
        // A new clock sample shifts our estimate here. A seek moves the song on the leader's clock.
        let ran_on = old.ms + (new.there_us - old.there_us) as f64 / 1000.0 * old.rate;
        let quiet = now_us - self.started_at <= LEAP_QUIET_US;
        let repaced = old.rate != new.rate;
        let moved_ms = if old.playing && new.playing && old.index == new.index { (new.ms - ran_on).abs() } else { 0.0 };
        // Extrapolating one tempo across a bend can look like a seek when updates
        // arrive late. Compare the actual mix positions in step() instead.
        let same_mix = matches!((&old_place, &self.mix_place), (Some(a), Some(b)) if a.index == b.index);
        let jumped = moved_ms > if quiet || same_mix { STRAY_MS } else { LEAP_MS }
            // A song already playing can be mixing into the next. A pending start is still replaceable.
            || old.playing && new.playing && old.index != new.index && self.starting.is_some();
        if !new.playing || jumped {
            // Also when it goes on before this one's next step: it may go on from elsewhere.
            self.leapt = true;
            self.starting = None;
            // A pending target waits for the host, never for another drift
            // reading on the song it left.
            self.look_at = None;
        } else if let Some(start) = &mut self.starting {
            // The first report can precede the host's first audible frame. Keep the decoded
            // samples and move their deadline to when the host will actually play them. In a mix the
            // outgoing song's place tells: the incoming one's tempo may change with every word.
            let (old, new) = match (&old_place, &self.mix_place) {
                (Some(o), Some(n)) if o.index == n.index => (o, n),
                _ => (&old, new),
            };
            if old.playing && old.index == new.index && old.rate == new.rate && new.rate > 0.0 {
                let error_ms = old.place_at(start.at_us) - new.place_at(start.at_us);
                let shift = (error_ms * 1000.0 / new.local_rate()).round() as i64;
                let deadline = start.at_us.saturating_add(shift);
                // Only count the extra delay from this correction. If the request is
                // already late, the worker trims expired audio when it arrives.
                let earliest = now_us.min(start.at_us) - super::START_LATE_US;
                if shift.unsigned_abs() <= STRAY_MS as u64 * 1000 && deadline >= earliest {
                    start.at_us = deadline;
                    self.started_at = deadline;
                } else {
                    self.starting = None;
                    self.leapt = true;
                }
            }
        }
        // The leader's own output settles too: it says its place anew once it is heard there. Judged
        // again from here, as after a start, rather than as one odd reading among the drift's.
        if quiet && !jumped && moved_ms > SETTLED_MS && self.starting.is_none() {
            self.resettle();
            self.look_at = Some(now_us);
        } else if old.playing && new.playing && old.index == new.index && !repaced && !self.leapt && self.starting.is_none() {
            // Its clock learned better, or its music on another of its devices: the readings until now stand
            // against the new line, or the step would be taken for a drift and made up for seconds ahead.
            let off = new.place_at(now_us) - old.place_at(now_us);
            self.readings.iter_mut().chain(&mut self.odd).for_each(|r| r.1 -= off);
            if let Settling::Settling { read: Some(r), .. } = &mut self.settling {
                r.gap -= off;
            }
            if off.abs() >= RELINED_MS && !self.readings.is_empty() {
                self.relined = true;
                self.look_at = Some(now_us);
            }
        }
        // Another pace there moves the gap once, as each side hears it (a change of speed writes the
        // output again anyway): not a drift, judged once it settles, as a start is.
        if repaced {
            self.resettle();
        }
    }

    /// The leader's mix, landed in here, led elsewhere: its song is started without the mix.
    pub fn unmixed(&self) -> bool {
        self.mix_starts >= MIX_STARTS
    }

    /// The gap moved for a reason of the leader's: judged once it settles, saying nothing of how late
    /// starts are heard here.
    fn resettle(&mut self) {
        self.readings.clear();
        self.odd = None;
        self.relined = false;
        self.settling = Settling::Settling { read: None, learn_delay: false };
    }

    /// Where to start now: the leader's song and its place when the music made now is heard.
    fn start(&mut self, now_us: i64) -> Step {
        // A slow refill retries the same correction with more lead time.
        // It must not earn another correction each time it misses.
        if self.leapt || self.start_lead_us == START_LEAD_US {
            self.realigned = false;
        }
        // A scheduled output can start as soon as the reserve is decoded.
        // Any time spent decoding is trimmed before the output is released.
        let warm = self.leapt && self.start_delay_us.is_some()
            && self.mix_place.is_none() && self.start_lead_us == START_LEAD_US;
        let lead = if !warm { self.start_lead_us }
            else if self.output_lead_us > 0 { self.output_lead_us }
            else { super::READY_US };
        self.start_at(now_us + lead)
    }

    fn start_at(&mut self, at_us: i64) -> Step {
        self.reset_start(at_us);
        Step::Start { index: self.led.index, ms: self.led.place_at(self.heard_at(at_us)), at_us }
    }

    fn reset_start(&mut self, at_us: i64) {
        self.leapt = false;
        self.look_at = None;
        (self.elsewhere, self.mix_astray) = (None, None);
        self.started_at = at_us;
        self.settling = Settling::Settling { read: None, learn_delay: true };
        self.readings.clear();
        self.odd = None;
        self.relined = false;
    }

    /// Date the first decoded frame on the confirmed timeline. The normal
    /// late-start trim then accounts for both the relay and the output delay.
    pub fn use_prepared(&mut self, now_us: i64, from_ms: f64, filled_us: i64) {
        let rate = self.led.local_rate();
        if rate <= 0.0 || self.mix_place.is_some() {
            return;
        }
        let heard_us = now_us + self.output_lead_us;
        let trim = (self.led.place_at(self.heard_at(heard_us)) - from_ms) / rate;
        if !(0.0..=STRAY_MS).contains(&trim) {
            return;
        }
        let trim_us = (trim * 1000.0).round() as i64;
        if filled_us >= trim_us + super::READY_US {
            let at_us = heard_us - trim_us;
            self.reset_start(at_us);
            self.realigned = false;
            self.starting = Some(Starting { at_us, jump: None });
        }
    }

    /// Both sides of a mix must start at the place heard after the output delay.
    pub fn heard_at(&self, at_us: i64) -> i64 {
        at_us + self.start_delay_us.unwrap_or_default()
    }

    /// The step at `now_us` for what is heard `here`.
    pub fn step(&mut self, now_us: i64, here: Here) -> Step {
        if !self.led.playing || self.held {
            self.starting = None;
            self.leapt = true;
            return if here.playing { Step::Pause } else { Step::Stay };
        }
        if self.starting.is_some() {
            return Step::Stay;
        }
        let Some((index, ms)) = here.at.filter(|_| here.playing && !self.joins) else { return self.start(now_us) };
        if self.leapt {
            // Close by, or a little further on in the same song: put right in the music queued, unheard.
            let gap = ms - self.led.place_at(now_us);
            let near = gap.abs() <= LEAP_MS || gap >= -STRAY_MS && here.can_catch_up(gap, self.led.local_rate());
            if !near || index != self.led.index || here.mix.is_some() || self.mix_place.is_some() {
                return self.start(now_us);
            }
            self.leapt = false;
            self.realigned = false;
            // The leader's output may have just started there (a jam moved to another device), and says its
            // place anew once that settles.
            self.started_at = now_us;
            self.resettle();
            self.look_at = Some(now_us + SETTLE_US);
            return Step::Slip { rate: self.slip, owed_ms: gap, remake: true };
        }
        if let Some(pair) = here.mix {
            if !pair.contains(&self.led.index) {
                return self.start(now_us);
            }
        } else if index != self.led.index {
            // Near the end, give this output time to cross the boundary on its own.
            let since = *self.elsewhere.get_or_insert(now_us);
            if here.left_ms * 1000.0 >= ELSEWHERE_US as f64 || now_us - since >= ELSEWHERE_US {
                return self.start(now_us);
            }
            self.look_at = Some(since + ELSEWHERE_US);
            return Step::Stay;
        }
        self.elsewhere = None;
        // Through a mix the place heard is the seek bar's reckoning: looked at again once it is over (a
        // start into a mix is judged then, its gap the mix's, not the output's).
        let gap = ms - self.led.place_at(now_us);
        if here.mix.is_some() {
            if let Settling::Settling { learn_delay, .. } = &mut self.settling {
                *learn_delay = false;
            }
            // Far off, it is another mix than the leader's.
            if index == self.led.index && gap.abs() <= STRAY_MS || self.mix_starts >= MIX_STARTS {
                self.mix_astray = None;
                return Step::Stay;
            }
            let since = *self.mix_astray.get_or_insert(now_us);
            if now_us - since < MIX_ASTRAY_US {
                self.look_at = Some(since + MIX_ASTRAY_US);
                return Step::Stay;
            }
            self.mix_starts += 1;
            return self.start(now_us);
        }
        (self.mix_astray, self.mix_starts) = (None, 0);
        let slipped = here.slipped.heard_ms;
        let mut settled_now = false;
        let mut delay_error = None;
        if let Settling::Settling { read, learn_delay } = self.settling {
            // A wake to fill the output can precede its first timestamp.
            // Keep the scheduled first look even when we wake in between.
            if read.is_none() && self.look_at.is_some_and(|at| at > now_us) {
                return Step::Stay;
            }
            // Before its first timestamp a newly flushed track can still report
            // zero delay. Don't undo the latency learned at the previous start.
            if learn_delay && gap > SETTLED_MS && now_us - self.started_at < START_SETTLES_US
                && (gap - self.start_delay_us.unwrap_or_default() as f64 / 1000.0 * self.led.local_rate()).abs() <= SETTLED_MS {
                self.look_at = Some((now_us + LOOK_EVERY_US).min(self.started_at + START_SETTLES_US));
                return Step::Stay;
            }
            // The gap moves by the drift and the slip since the reading compared with.
            let agrees = |r: Read| (gap + slipped - r.gap - r.slipped - self.drift * (now_us - r.at_us) as f64 / 1000.0).abs() <= SETTLED_MS;
            match read {
                Some(r) if now_us - r.at_us >= SETTLE_US && agrees(r) => {
                    self.settling = Settling::Settled;
                    settled_now = true;
                    if learn_delay {
                        delay_error = Some(gap);
                    }
                }
                Some(r) if now_us - r.at_us < SETTLE_US => {
                    self.look_at = Some(r.at_us + SETTLE_US);
                    return Step::Stay;
                }
                _ => {
                    self.settling = Settling::Settling { read: Some(Read { at_us: now_us, gap, slipped }), learn_delay };
                    self.look_at = Some(now_us + SETTLE_US);
                    return Step::Stay;
                }
            }
        }
        let relined = std::mem::take(&mut self.relined);
        if let Some(at) = self.readings.back().map(|r| r.0).max(self.odd.map(|o| o.0)).filter(|at| !relined && now_us - at < LOOK_EVERY_US) {
            self.look_at = Some(at + LOOK_EVERY_US);
            return Step::Stay;
        }
        self.look_at = Some(now_us + LOOK_EVERY_US);
        let last = self.readings.back().copied();
        let reading = self.read(now_us, gap + slipped);
        if reading == Reading::Odd {
            return Step::Stay;
        }
        // The place judged anew as a start (or a change of pace) settles, or as the output says its delay
        // soon after one: put right at once, where a start's gap is heard anyway.
        let early_step = reading == Reading::Stepped && self.readings[0].0 - self.started_at < START_SETTLES_US;
        if let Some((at, before)) = last.filter(|_| early_step) {
            // A late timestamp revised the initial reading. Allow for the
            // difference on subsequent seeks, excluding any slips since.
            delay_error = Some(gap + slipped - before - self.drift * (now_us - at) as f64 / 1000.0);
        }
        if let Some(error) = delay_error.filter(|_| self.led.rate > 0.0) {
            // The gap is in song time. Output delay is wall time.
            let delay = self.start_delay_us.unwrap_or_default().saturating_sub((error * 1000.0 / self.led.local_rate()).round() as i64);
            let delay = delay.clamp(0, START_DELAY_MAX_US);
            let can_catch_up = here.can_catch_up(gap, self.led.local_rate());
            // A cold AudioTrack may take an extra mixer cycle or stall before
            // it starts. Compensate in the queued music, but only carry a large
            // increase over to the next seek if another start confirms it.
            if can_catch_up && self.start_delay_us.is_some_and(|us| us > 0)
                && self.late_start_us.is_none_or(|last| (last - delay).abs() > (LEAP_MS * 1000.0) as i64) {
                self.late_start_us = Some(delay);
            } else {
                self.start_delay_us = Some(delay);
                self.late_start_us = None;
            }
        }
        let judged = settled_now || early_step;
        // A deep track could take seconds just to reach the first corrected
        // frame, and music ahead of the leader's is slipped back far too slowly to
        // go unheard. Re-prime once after two agreeing readings of a large error.
        // The song is open: leave time only for the dip and its refill.
        if judged && !self.realigned && (LEAP_MS..=STRAY_MS).contains(&gap.abs())
            && !here.can_catch_up(gap, self.led.local_rate()) && (here.held_ms > STRAY_MS || gap > 0.0) {
            self.realigned = true;
            return self.start_at(now_us + (2 * super::START_FADE_MS * 1000).max(super::READY_US + self.output_lead_us));
        }
        // The gap now, steadier than one reading.
        let mut level: Vec<f64> = self.readings.iter().rev().take(LEVEL_OF).map(|&(at, u)| u + self.drift * (now_us - at) as f64 / 1000.0 - slipped).collect();
        level.sort_by(f64::total_cmp);
        let level = level[level.len() / 2];
        if level.abs() > STRAY_MS {
            return self.start(now_us);
        }
        // The gap once what is written now and what is owed are heard.
        let Slipped { ahead_ms, owed_ms, written_ms, .. } = here.slipped;
        let then = level + self.drift * written_ms - ahead_ms - owed_ms;
        // Frames slipped put the place back by the song time they would have carried.
        let rate = (self.drift / self.led.rate).clamp(-DRIFT_MAX, DRIFT_MAX);
        // A later step too is put right from what the output can still replace: owed to the music not written
        // yet, it would be heard only once the seconds written ahead have played. What a deep output holds is
        // dropped for a large one alone.
        let worth = here.held_ms < LOOK_EVERY_US as f64 / 1000.0 || level.abs() > LEAP_MS;
        if (judged || (relined || reading == Reading::Stepped) && worth) && then.abs() >= DEADBAND_MS {
            // Owed from as the device's music ends (its slips taken as spread evenly).
            let held = here.held_ms.min(written_ms);
            let at = level + self.drift * held - ahead_ms * held / written_ms.max(1.0);
            return Step::Slip { rate, owed_ms: at, remake: true };
        }
        if then.abs() >= DEADBAND_MS {
            return Step::Slip { rate, owed_ms: owed_ms + then, remake: false };
        }
        if (rate - self.slip).abs() >= SLIP_STEP {
            return Step::Slip { rate, owed_ms, remake: false };
        }
        Step::Stay
    }

    /// Notes `u`, the gap with the time slipped in, read at `now_us`, and learns the drift from the
    /// readings since the last step: the slope of a least squares line through them.
    fn read(&mut self, now_us: i64, u: f64) -> Reading {
        let off = |at: i64, was: f64| (u - was - self.drift * (now_us - at) as f64 / 1000.0).abs() > STEP_MS;
        let mut reading = Reading::Kept;
        if self.readings.back().is_some_and(|&(at, last)| off(at, last)) {
            // Off the line: a step (the output's own delay said anew, the leader's clock learned better),
            // which is not drift, once the next reading agrees; else a misreading, passed over.
            match self.odd.take() {
                Some((at, was)) if !off(at, was) => {
                    self.readings.clear();
                    self.readings.push_back((at, was));
                    reading = Reading::Stepped;
                }
                _ => {
                    self.odd = Some((now_us, u));
                    return Reading::Odd;
                }
            }
        } else {
            self.odd = None;
        }
        self.readings.push_back((now_us, u));
        while self.readings.front().is_some_and(|r| now_us - r.0 > DRIFT_OVER_US) {
            self.readings.pop_front();
        }
        let first = self.readings[0].0;
        if now_us - first < DRIFT_FROM_US {
            return reading;
        }
        let n = self.readings.len() as f64;
        let (mt, mu) = self.readings.iter().fold((0.0, 0.0), |(t, u), r| (t + (r.0 - first) as f64 / 1000.0 / n, u + r.1 / n));
        let (num, den) = self.readings.iter().fold((0.0, 0.0), |(num, den), r| {
            let dt = (r.0 - first) as f64 / 1000.0 - mt;
            (num + dt * (r.1 - mu), den + dt * dt)
        });
        if den > 0.0 {
            self.drift = num / den;
        }
        reading
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn led(ms: f64, at_us: i64) -> Led {
        // The leader's clock reads seven seconds ahead of this one's.
        Led { index: 2, ms, at_us, there_us: at_us + 7_000_000, clock_rate: 1.0, rate: 1.25, playing: true, preparing: false, fade_us: 0 }
    }

    fn here(at: Option<(usize, f64)>) -> Here {
        Here { playing: at.is_some(), at, mix: None, left_ms: f64::INFINITY, slipped: Slipped::default(), held_ms: 0.0 }
    }

    #[test]
    fn starts_where_the_leader_is_when_it_is_heard() {
        let mut f = Following::new(led(10_000.0, 0));
        assert_eq!(f.step(1_000_000, here(None)), Step::Start { index: 2, ms: 11_250.0 + START_LEAD_US as f64 / 1000.0 * 1.25, at_us: 1_000_000 + START_LEAD_US });
    }

    #[test]
    fn a_start_not_ready_in_time_is_planned_further_ahead() {
        let mut f = Following::new(led(10_000.0, 0));
        f.leapt = false;
        f.realigned = true;
        f.not_ready();
        assert!(matches!(f.step(0, here(None)), Step::Start { at_us, .. } if at_us == 2 * START_LEAD_US));
        assert!(f.realigned, "a retry cannot trigger another corrective restart");
        f.started(0);
        f.starting = None;
        assert!(matches!(f.step(0, here(None)), Step::Start { at_us, .. } if at_us == START_LEAD_US));
    }

    /// In a mix the two places are close, or one is still a song behind for a moment. Anything else lasting is another mix.
    #[test]
    fn another_mix_than_the_leaders_is_left() {
        let in_mix = |index: usize, ms: f64| Here { mix: Some([1, 2]), ..here(Some((index, ms))) };
        let mut f = Following::new(led(10_000.0, 0));
        f.leapt = false;
        let there = |s: i64| 10_000.0 + s as f64 * 1_250.0;
        assert_eq!(f.step(1_000_000, in_mix(1, 70_000.0)), Step::Stay, "the leader's title changed first");
        assert_eq!(f.step(2_000_000, in_mix(2, there(2) + 100.0)), Step::Stay);
        assert_eq!(f.step(20_000_000, in_mix(2, there(20) + 400.0)), Step::Stay, "as near as a mix's reckoning is");
        for started in [false, true] {
            assert_eq!(f.step(30_000_000, in_mix(2, there(30) - 14_000.0)), Step::Stay, "looked at again first");
            assert!(matches!(f.step(31_500_000, in_mix(2, there(31) - 14_000.0)), Step::Start { index: 2, .. }));
            f.starting = None;
            assert_eq!(f.unmixed(), started, "the second time without the mix");
        }
        for s in [40, 50] {
            assert_eq!(f.step(s * 1_000_000, in_mix(2, there(s) - 14_000.0)), Step::Stay, "no more in this mix");
        }
        f.step(60_000_000, here(Some((2, there(60)))));
        assert!(!f.unmixed(), "the next mix is played");
    }

    #[test]
    fn small_gaps_are_slipped_away_and_large_ones_started_again() {
        // (ms ahead of the leader, what is done): ahead, a frame is slipped in now and then (it plays
        // slower); behind, one left out; in what is written next, never in what the output holds.
        let owes = |owed: f64, ms: f64| (owed - ms).abs() < 0.01;
        let cases: &[(f64, &dyn Fn(Step) -> bool)] = &[
            (1.5, &|s| matches!(s, Step::Slip { owed_ms, remake: false, .. } if owes(owed_ms, 1.5))),
            (-1.5, &|s| matches!(s, Step::Slip { owed_ms, remake: false, .. } if owes(owed_ms, -1.5))),
            (20.0, &|s| matches!(s, Step::Slip { owed_ms, remake: false, .. } if owes(owed_ms, 20.0))),
            (0.3, &|s| s == Step::Stay),
            (300.0, &|s| matches!(s, Step::Slip { owed_ms, remake: false, .. } if owes(owed_ms, 300.0))),
            (600.0, &|s| matches!(s, Step::Start { .. })),
        ];
        for (ahead, done) in cases {
            let mut f = Following::new(led(10_000.0, 0));
            f.leapt = false;
            let step = f.step(1_000_000, here(Some((2, 11_250.0 + ahead))));
            assert!(done(step), "{ahead} ms ahead: {step:?}");
        }
    }

    #[test]
    fn a_slip_still_to_be_heard_counts() {
        let mut f = Following::new(led(10_000.0, 0));
        f.leapt = false;
        // 20 ms ahead, but 12 ms are slipped in already in what the device holds, and 8 more owed: in step
        // once those are heard.
        let slipped = Slipped { heard_ms: 0.0, ahead_ms: 12.0, owed_ms: 8.0, written_ms: 7_000.0 };
        assert_eq!(f.step(1_000_000, Here { slipped, ..here(Some((2, 11_270.0))) }), Step::Stay);
    }

    #[test]
    fn the_drift_is_learned_and_slipped_away() {
        // This one's place runs 300 ppm fast by itself, 5 ms ahead to begin with.
        let mut f = Following::new(Led { rate: 1.0, ..led(0.0, 0) });
        f.leapt = false;
        let (mut gap, mut heard, mut owed, mut now) = (5.0, 0.0, 0.0, 0);
        for _ in 0..90 {
            let slipped = Slipped { heard_ms: heard, owed_ms: owed, ..Slipped::default() };
            if let Step::Slip { rate, owed_ms, .. } = f.step(now, Here { slipped, ..here(Some((2, gap + now as f64 / 1000.0))) }) {
                (f.slip, owed) = (rate, owed_ms);
            }
            let paid: f64 = owed.clamp(-CLOSE_MAX * 2_000.0, CLOSE_MAX * 2_000.0);
            owed -= paid;
            heard += f.slip * 2_000.0 + paid;
            gap += 0.0003 * 2_000.0 - f.slip * 2_000.0 - paid;
            now += 2_000_000;
        }
        assert!(gap.abs() < DEADBAND_MS, "{gap} ms off");
        assert!((f.drift - 0.0003).abs() < 0.000_02, "drift {}", f.drift);
    }

    /// The leader's music went on from another of its devices, a little off the first one's line: made up for
    /// once, and not taken for a drift, which would be slipped away seconds ahead of what is heard.
    #[test]
    fn a_small_move_of_the_leaders_line_is_made_up_for_once() {
        for off in [2.9, -2.9, 1.5] {
            let mut f = Following::new(Led { rate: 1.0, ..led(0.0, 0) });
            f.leapt = false;
            let ms = |us: i64| us as f64 / 1000.0;
            // Ten seconds of music are written ahead, of which the device holds one.
            let heard = |us: i64, back: f64, ahead: f64| Here {
                slipped: Slipped { heard_ms: back, ahead_ms: ahead, owed_ms: 0.0, written_ms: 10_000.0 },
                held_ms: 900.0,
                ..here(Some((2, ms(us) - back)))
            };
            for k in 0..4 {
                assert_eq!(f.step(k * LOOK_EVERY_US, heard(k * LOOK_EVERY_US, 0.0, 0.0)), Step::Stay);
            }
            let told = 7_000_000;
            f.lead(Led { rate: 1.0, ..led(ms(told) - off, told) }, told, None);
            let mut slipped = 0.0;
            if off == 1.5 {
                assert!(!f.relined, "too little to write the music again");
            } else {
                let Step::Slip { owed_ms, remake: true, .. } = f.step(told, heard(told, 0.0, 0.0)) else { panic!("{off}: put right at once") };
                assert!((owed_ms - off).abs() < 0.01, "{off}: {owed_ms} ms owed");
                slipped = off;
            }
            for k in 4..15 {
                let now = k * LOOK_EVERY_US + 1_000_000;
                match f.step(now, heard(now, if k > 9 { slipped } else { 0.0 }, if k > 9 { 0.0 } else { slipped })) {
                    Step::Slip { owed_ms, .. } if slipped == 0.0 => {
                        assert!((owed_ms - off).abs() < 0.01, "{off}: {owed_ms} ms owed");
                        slipped = off;
                    }
                    step => assert_eq!(step, Step::Stay, "{off}: {} s", now / 1_000_000),
                }
                assert!(f.drift.abs() < SLIP_STEP, "{off}: {} is no drift", f.drift);
            }
        }
    }

    #[test]
    fn a_stalled_first_audio_burst_is_not_the_next_seeks_latency() {
        let mut f = Following::new(Led { rate: 1.0, ..led(0.0, 0) });
        f.start_at(0);
        f.started(109_000);
        let late = |us: i64| Here { held_ms: 1514.0, ..here(Some((2, us as f64 / 1000.0 - 157.0))) };
        assert_eq!(f.step(500_000, late(500_000)), Step::Stay);
        let Step::Slip { owed_ms, remake: true, .. } = f.step(750_000, late(750_000)) else {
            panic!("a second start would apply the cold stall to an already open output");
        };
        assert!(f.catch_up(late(750_000), owed_ms));
        assert_eq!(f.start_delay_us, Some(109_000));
        f.leapt = true;
        let Step::Start { at_us, ms, .. } = f.step(2_000_000, here(None)) else { panic!() };
        assert_eq!(ms, f.led.place_at(at_us + 109_000));
        f.step(at_us + 500_000, late(at_us + 500_000));
        f.step(at_us + 750_000, late(at_us + 750_000));
        assert_eq!(f.start_delay_us, Some(266_000), "a repeated delay belongs to the route");
    }

    #[test]
    fn clock_drift_moves_the_local_prediction_without_turning_into_a_seek() {
        let mut f = Following::new(Led { clock_rate: 1.0004, ..led(0.0, 0) });
        f.leapt = false;
        // After two minutes the host's clock is 48 ms ahead at 1.25x speed.
        assert!((f.led.place_at(120_000_000) - 150_060.0).abs() < 0.001);
        f.readings.push_back((1_000_000, 0.0));
        f.lead(Led { clock_rate: 1.00041, at_us: 120_000_000, ..led(150_060.0, 120_048_000) }, 120_000_000, None);
        assert!(!f.leapt);
        assert_eq!(f.readings.len(), 1, "an updated clock fit keeps the audio drift estimate");
    }

    #[test]
    fn leaps_and_song_changes_are_followed() {
        let mut f = Following::new(led(10_000.0, 0));
        f.leapt = false;
        // Its clock read 40 ms better here: the same word, timed anew. Not a jump.
        f.lead(Led { at_us: 40_000, ..led(10_000.0, 0) }, 1_000_000, None);
        assert!(!matches!(f.step(1_000_000, here(Some((2, 11_250.0)))), Step::Start { .. }), "not a jump");
        // Jumped a little: on, what is queued passes over it; back, or too far, the music starts again.
        for (jump, on) in [(40.0, true), (-40.0, false), (600.0, false)] {
            let mut f = Following::new(led(10_000.0, 0));
            f.leapt = false;
            f.lead(led(10_000.0 + jump, 0), 1_000_000, None);
            match f.step(1_000_000, here(Some((2, 11_250.0)))) {
                Step::Slip { owed_ms, remake: true, .. } if on => assert!((owed_ms + jump).abs() < 0.01, "{owed_ms} ms owed"),
                Step::Start { .. } if !on => {}
                step => panic!("the leader jumped {jump} ms: {step:?}"),
            }
        }
        // It paused and went on from elsewhere, both words read before the next step.
        let mut f = Following::new(led(10_000.0, 0));
        f.leapt = false;
        f.lead(Led { playing: false, ..led(10_000.0, 0) }, 1_000_000, None);
        f.lead(led(10_130.0, 0), 1_000_000, None);
        assert!(matches!(f.step(1_000_000, here(Some((2, 11_250.0)))), Step::Slip { owed_ms, remake: true, .. } if (owed_ms + 130.0).abs() < 0.01), "followed at once");
        // The leader's new output settles, 16 ms off its first word: put right after two readings, not
        // seconds later as one odd one would be.
        let mut f = Following::new(led(10_000.0, 0));
        f.leapt = false;
        f.lead(led(10_040.0, 0), 1_000_000, None);
        f.step(1_000_000, here(Some((2, 11_250.0))));
        f.lead(led(10_024.0, 0), 1_600_000, None);
        let heard = |us: i64| here(Some((2, 10_040.0 + us as f64 * 1.25 / 1000.0)));
        assert_eq!(f.step(1_600_000, heard(1_600_000)), Step::Stay);
        let Step::Slip { owed_ms, remake: true, .. } = f.step(1_600_000 + SETTLE_US, heard(1_600_000 + SETTLE_US)) else { panic!("put right at once") };
        assert!((owed_ms - 16.0).abs() < 0.01, "{owed_ms} ms owed");
        // The leader on the next song: this one's own change is under way while it mixes, or at the end of
        // its song; else the leader went there another way.
        let mixing = Here { mix: Some([2, 3]), ..here(Some((2, 13_000.0))) };
        let ending = Here { left_ms: 300.0, ..here(Some((2, 13_000.0))) };
        for (what, at) in [("mixing", mixing), ("at its end", ending)] {
            let mut f = Following::new(led(10_000.0, 0));
            f.leapt = false;
            f.lead(Led { index: 3, ..led(0.0, 2_000_000) }, 2_000_000, None);
            assert_eq!(f.step(2_100_000, at), Step::Stay, "{what}: its own change may still be coming");
            let after = f.step(2_100_000 + ELSEWHERE_US, Here { mix: None, ..at });
            assert!(matches!(after, Step::Start { index: 3, .. }), "{what}: then follows: {after:?}");
        }
        let mut f = Following::new(led(10_000.0, 0));
        f.leapt = false;
        f.lead(Led { index: 3, ..led(0.0, 2_000_000) }, 2_000_000, None);
        assert!(matches!(f.step(2_100_000, here(Some((2, 13_000.0)))), Step::Start { index: 3, .. }), "a skip there: at once");
    }

    #[test]
    fn a_new_target_during_startup_replaces_the_old_start() {
        for (index, ms, delay) in [(2, 45_000.0, 100_000), (2, 45_000.0, 700_000), (3, 0.0, 100_000)] {
            let mut f = Following::new(led(2_000.0, 0));
            let Step::Start { at_us, .. } = f.step(0, here(None)) else { panic!() };
            if delay < at_us {
                f.starting = Some(Starting { at_us, jump: None });
            }
            f.lead(Led { index, ..led(ms, delay) }, delay, None);
            let step = f.step(delay, here(Some((2, 2_000.0 + delay as f64 / 1000.0 * 1.25))));
            assert_eq!(step, Step::Start { index, ms: ms + 375.0, at_us: delay + START_LEAD_US });
        }
    }

    #[test]
    fn a_fresh_clock_reading_moves_the_deadline_without_reopening_the_song() {
        let mut f = Following::new(led(2_000.0, 0));
        let Step::Start { at_us, ms, .. } = f.step(0, here(None)) else { panic!() };
        f.starting = Some(Starting { at_us, jump: None });
        // The host spent 40 ms fading and opening the song at 1.25x.
        f.lead(led(2_075.0, 100_000), 100_000, None);
        let deadline = f.starting.unwrap().at_us;
        assert_eq!(deadline, at_us + 40_000);
        assert_eq!(f.led.place_at(deadline), ms);
        assert_eq!(f.step(100_000, here(None)), Step::Stay);
        // A subsequent clock refinement leaves the original audio intact too.
        f.lead(Led { at_us: 195_000, ..led(2_200.0, 200_000) }, 200_000, None);
        assert_eq!(f.starting.unwrap().at_us, deadline - 5_000);
        // A correction that would put the start in the past needs fresh audio.
        f.lead(led(2_400.0, 300_000), 320_000, None);
        assert!(f.starting.is_none());
        assert!(matches!(f.step(320_000, here(None)), Step::Start { .. }));
    }

    #[test]
    fn a_word_during_a_mix_keeps_the_start_under_way() {
        // The tempo there bends: each word tells another rate, the outgoing song's own stays.
        let mut f = Following::new(Led { rate: 1.0, ..led(2_000.0, 0) });
        let outgoing = |ms: f64, at_us: i64| Some(Led { index: 1, rate: 1.0, ..led(ms, at_us) });
        f.mix_place = outgoing(33_000.0, 0);
        let Step::Start { at_us, .. } = f.step(0, here(None)) else { panic!() };
        f.starting = Some(Starting { at_us, jump: None });
        f.lead(Led { rate: 1.01, ..led(2_100.0, 100_000) }, 100_000, outgoing(33_100.0, 100_000));
        assert_eq!(f.starting.map(|s| s.at_us), Some(at_us));
        // Told 20 ms further there: heard that much sooner.
        f.lead(Led { rate: 1.02, ..led(2_220.0, 200_000) }, 200_000, outgoing(33_220.0, 200_000));
        assert_eq!(f.starting.map(|s| s.at_us), Some(at_us - 20_000));
    }

    #[test]
    fn a_start_is_judged_once_its_place_settles() {
        let mut f = Following::new(led(10_000.0, 0));
        let Step::Start { ms, at_us, .. } = f.step(0, here(None)) else { panic!() };
        // The output's first reading has it on time; a quarter second later it says 120 ms late, and
        // again later: settled. Slipped back, not started again (each start is a gap).
        let heard_at = |us: i64, late: f64| here(Some((2, ms + (us - at_us) as f64 / 1000.0 * 1.25 - late)));
        assert_eq!(f.step(at_us, heard_at(at_us, 0.0)), Step::Stay);
        assert_eq!(f.step(at_us + SETTLE_US, heard_at(at_us + SETTLE_US, 120.0)), Step::Stay, "not settled yet");
        assert_eq!(f.look_at, Some(at_us + 2 * SETTLE_US));
        assert!(matches!(f.step(at_us + 2 * SETTLE_US, heard_at(at_us + 2 * SETTLE_US, 120.0)), Step::Slip { owed_ms, remake: true, .. } if (owed_ms + 120.0).abs() < 0.01));
        // The next start allows for how late this one was heard.
        f.lead(led(20_000.0, 5_000_000), 5_000_000, None);
        f.leapt = true;
        let Step::Start { ms: again, at_us: at2, .. } = f.step(5_000_000, heard_at(5_000_000, 120.0)) else { panic!() };
        // 120 ms of music at 1.25x corresponds to 96 ms of output latency.
        assert!((again - f.led.place_at(at2 + 96_000)).abs() < 0.01, "{again}");
    }

    #[test]
    fn a_paused_leader_pauses_and_resumes_with_a_start() {
        let mut f = Following::new(led(10_000.0, 0));
        f.leapt = false;
        f.lead(Led { playing: false, ..led(10_500.0, 400_000) }, 1_000_000, None);
        assert_eq!(f.step(1_000_000, here(Some((2, 11_250.0)))), Step::Pause);
        f.lead(led(10_500.0, 2_000_000), 2_000_000, None);
        assert!(matches!(f.step(2_000_000, here(None)), Step::Start { ms, .. } if (ms - (10_500.0 + 375.0)).abs() < 1e-6));
    }

    #[test]
    fn a_pause_here_holds_and_play_joins_where_the_leader_is_then() {
        let mut f = Following::new(led(10_000.0, 0));
        f.leapt = false;
        f.hold(true);
        assert_eq!(f.step(1_000_000, here(Some((2, 11_250.0)))), Step::Pause);
        assert_eq!(f.step(5_000_000, here(None)), Step::Stay, "held while the leader plays on");
        f.hold(false);
        let Step::Start { ms, at_us, .. } = f.step(9_000_000, here(None)) else { panic!("joins again") };
        assert!((ms - f.led.place_at(at_us)).abs() < 1e-6, "where the leader is, not where it paused: {ms}");
    }

    #[test]
    fn an_odd_reading_waits_for_the_next() {
        // In step for a while, then the output's delay is misread by 120 ms for one reading.
        let settled = |gaps: &[f64]| {
            let mut f = Following::new(Led { rate: 1.0, ..led(0.0, 0) });
            f.leapt = false;
            gaps.iter().enumerate().map(|(k, gap)| {
                let now = k as i64 * LOOK_EVERY_US;
                f.step(now, here(Some((2, gap + now as f64 / 1000.0))))
            }).collect::<Vec<_>>()
        };
        let steps = settled(&[0.0, 0.0, 0.0, 120.0, 0.0, 0.0]);
        assert!(steps.iter().all(|s| *s == Step::Stay), "{steps:?}");
        // The gap stepped (two readings agree): closed at once.
        let steps = settled(&[0.0, 0.0, 0.0, 120.0, 120.0]);
        assert_eq!(steps[3], Step::Stay);
        assert!(matches!(steps[4], Step::Slip { owed_ms, remake: true, .. } if (owed_ms - 120.0).abs() < 0.01), "{steps:?}");
    }

    #[test]
    fn a_start_forgets_the_odd_reading_before_it() {
        let mut f = Following::new(Led { rate: 1.0, ..led(0.0, 0) });
        f.leapt = false;
        let in_step = |now: i64, gap: f64| here(Some((2, gap + now as f64 / 1000.0)));
        for k in 0..3 {
            f.step(k * LOOK_EVERY_US, in_step(k * LOOK_EVERY_US, 0.0));
        }
        // A misread, then the leader jumps: started again at once.
        let odd_at = 3 * LOOK_EVERY_US;
        assert_eq!(f.step(odd_at, in_step(odd_at, 120.0)), Step::Stay);
        assert!(f.odd.is_some());
        f.leapt = true;
        let Step::Start { ms, at_us, .. } = f.step(odd_at + 100_000, in_step(odd_at, 2_000.0)) else { panic!("started") };
        let heard = |us: i64| here(Some((2, ms + (us - at_us) as f64 / 1000.0)));
        f.step(at_us, heard(at_us));
        f.step(at_us + SETTLE_US, heard(at_us + SETTLE_US));
        // Settled: the first look is now, not a look period after the old odd reading.
        assert_eq!(f.look_at, Some(at_us + SETTLE_US + LOOK_EVERY_US));
    }
}
