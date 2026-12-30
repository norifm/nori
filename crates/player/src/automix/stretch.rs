//! Tempo change during a beat-matched transition. The incoming track: hold `ratio`, ramp back to 1, then hand over
//! to the plain signal. The outgoing one under a bend: from the plain signal, glide to a ratio and stay there.
//! Signalsmith Stretch keeps pitch; varispeed (cubic Hermite) moves it and costs little.
//!
//! Output frame `j` carries the input at `∫ ratio` (start latency dropped), so a beat grid on the input holds on
//! the output. Once `bypassed()`, call `drain` to collect what is inside, then pass the track through; the
//! hand-over is sample-exact. `process` never allocates.

/// Input frames per engine call; the tempo is updated this often (about 6 ms).
pub const BLOCK: usize = 256;
/// Ratio bounds; the minimum bounds the output of one block.
const MIN_RATIO: f64 = 0.5;
/// The most knots a schedule follows: a beat each over a long mix and the ease after it.
pub const MAX_KNOTS: usize = 512;
pub(crate) const MAX_RATIO: f64 = 2.0;
const MAX_OUT: usize = (BLOCK as f64 / MIN_RATIO) as usize + 8;
/// Crossfade from the stretched to the plain signal, frames.
const XFADE: usize = 1024;
/// Back at ratio 1 the vocoder's phases are turned to the input's ([`nori_stretch::Stretch::set_relock`]) before
/// the crossfade, so it blends two equal signals: by up to this many radians per hop. The turn detunes a partial by
/// `RELOCK / (2π · hop)` while it lasts (0.4 Hz), and a faster one dips the bass, ...
const RELOCK: f32 = 0.1;
/// ... until a block's difference from the plain signal is this share of its energy (-40 dB), ...
const RELOCKED: f32 = 1e-4;
/// ... or for at most this many hops (2 s).
const RELOCK_HOPS: f64 = 50.0;
/// Signalsmith Stretch's analysis hop in the preset used, seconds (`presetCheaper`: 40 ms).
const SIGNALSMITH_HOP_S: f64 = 0.04;
/// Transposed, frequencies above this move by a fixed amount rather than in proportion, which keeps the highs clean.
const TONALITY_HZ: f32 = 8_000.0;
pub(crate) const MAX_CHANNELS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    /// Ratio 1 and no ramp: a plain copy.
    Direct,
    /// Crossfading from the plain signal into the stretched one, frames done ([`Stretcher::glide`]).
    Entering(usize),
    Active,
    Fading(usize),
    Bypass,
}

struct Vari {
    /// Interleaved frames; `pos` is fractional within it.
    buf: Vec<f32>,
    len: usize,
    pos: f64,
    /// Fractional part dropped at the start of the hand-over crossfade.
    phase: f64,
}

enum Engine {
    Signalsmith(Box<nori_stretch::Stretch>),
    Vari(Vari),
}

pub struct Stretcher {
    ch: usize,
    engine: Engine,
    /// A schedule of (output frame, ratio) knots, linear between them, that rules the ratio when not empty.
    knots: Vec<(u64, f64)>,
    ratio0: f64,
    /// The ratio the schedule ends at; 1 hands over to the plain signal.
    to: f64,
    hold: u64,
    ramp: u64,
    out_pos: u64,
    /// Frames the engine has produced, pre-roll included.
    synth: u64,
    drop_total: u64,
    /// How far ahead of what it returns the engine synthesises (its output latency), frames.
    lead: u64,
    frac: f64,
    drop: usize,
    state: State,
    /// Output produced by the last engine call and not yet handed out.
    pend: Vec<f32>,
    pend_read: usize,
    pend_len: usize,
    /// Plain input delayed by the stretcher's latency, for the hand-over (Signalsmith only).
    raw: Vec<f32>,
    raw_pos: usize,
    /// Frames of `raw` still to hand out by `drain`.
    raw_left: usize,
    latency: usize,
    stage: Vec<f32>,
    /// Signalsmith Stretch's analysis hop, frames; 0 for varispeed.
    hop: f64,
    /// Frames handed out since `configure`, and the song time they stand for (in input frames) not yet
    /// taken by [`Stretcher::take_content`].
    given: u64,
    content: f64,
    /// The key schedule: semitones for `hold` output frames, then a linear glide to none over `ramp`.
    key: KeySchedule,
    /// The transposition the engine was last given, semitones, and its tonality limit (of the sample rate).
    keyed: f32,
    tonality: f32,
}

#[derive(Clone, Copy, Default)]
struct KeySchedule {
    semitones: f32,
    hold: u64,
    ramp: u64,
}

impl KeySchedule {
    fn at(&self, frame: u64) -> f32 {
        if frame < self.hold {
            self.semitones
        } else if frame < self.hold + self.ramp {
            self.semitones * (1.0 - (frame - self.hold) as f32 / self.ramp as f32)
        } else {
            0.0
        }
    }

    fn end(&self) -> u64 {
        if self.semitones == 0.0 { 0 } else { self.hold + self.ramp }
    }
}

#[inline]
fn hermite(y0: f32, y1: f32, y2: f32, y3: f32, t: f32) -> f32 {
    let c1 = 0.5 * (y2 - y0);
    let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
    let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
    ((c3 * t + c2) * t + c1) * t + y1
}

impl Vari {
    fn new(ch: usize) -> Self {
        Vari { buf: vec![0.0; (BLOCK * 2 + 8) * ch], len: 0, pos: 1.0, phase: 0.0 }
    }

    fn reset(&mut self) {
        self.len = 0;
        self.pos = 1.0;
        self.phase = 0.0;
    }

    /// Appends `input`, writes as many frames at `ratio` as the buffer allows. `fade`: (done, total) of the hand-over.
    fn run(&mut self, ch: usize, input: &[f32], ratio: f64, out: &mut [f32], fade: Option<(usize, usize)>) -> usize {
        let n = input.len() / ch;
        if self.len == 0 {
            // One frame of history so the first output is exactly frame 0.
            self.buf[..ch].fill(0.0);
            self.len = 1;
        }
        self.buf[self.len * ch..(self.len + n) * ch].copy_from_slice(input);
        self.len += n;
        let mut made = 0;
        let max = out.len() / ch;
        while made < max && (self.pos.floor() as usize) + 2 < self.len {
            let i = self.pos.floor() as usize;
            let t = (self.pos - i as f64) as f32;
            let at = |k: usize, c: usize| self.buf[k * ch + c];
            for c in 0..ch {
                let v = hermite(at(i - 1, c), at(i, c), at(i + 1, c), at(i + 2, c), t);
                out[made * ch + c] = match fade {
                    Some((done, total)) => {
                        // The plain signal: the same stream `phase` frames earlier, on whole frames.
                        let exact = self.pos - self.phase;
                        let e = exact.floor() as usize;
                        let te = (exact - e as f64) as f32;
                        let plain = hermite(at(e.max(1) - 1, c), at(e, c), at(e + 1, c), at(e + 2, c), te);
                        let w = ((done + made) as f32 / total as f32).min(1.0);
                        v * (1.0 - w) + plain * w
                    }
                    None => v,
                };
            }
            made += 1;
            self.pos += ratio;
        }
        // Keep one frame of history before the read position.
        let keep_from = (self.pos.floor() as usize).saturating_sub(1);
        if keep_from > 0 {
            self.buf.copy_within(keep_from * ch..self.len * ch, 0);
            self.len -= keep_from;
            self.pos -= keep_from as f64;
        }
        made
    }
}

impl Stretcher {
    /// `keep_pitch` picks Signalsmith Stretch; otherwise varispeed.
    pub fn new(rate: u32, channels: usize, keep_pitch: bool) -> Self {
        let ch = channels.clamp(1, MAX_CHANNELS);
        let engine = if keep_pitch {
            Engine::Signalsmith(Box::new(nori_stretch::Stretch::preset_cheaper(ch, rate.max(8000) as f32)))
        } else {
            Engine::Vari(Vari::new(ch))
        };
        let latency = match &engine {
            Engine::Signalsmith(s) => s.input_latency() + s.output_latency(),
            Engine::Vari(_) => 0,
        };
        // As the library computes it: `(int)(sampleRate * 0.04)`.
        let hop = if keep_pitch { (rate.max(8000) as f64 * SIGNALSMITH_HOP_S).floor() } else { 0.0 };
        Stretcher {
            ch,
            engine,
            knots: Vec::with_capacity(MAX_KNOTS),
            ratio0: 1.0,
            to: 1.0,
            hold: 0,
            ramp: 0,
            out_pos: 0,
            synth: 0,
            drop_total: 0,
            lead: 0,
            frac: 0.0,
            drop: 0,
            state: State::Direct,
            pend: vec![0.0; MAX_OUT * ch],
            pend_read: 0,
            pend_len: 0,
            raw: vec![0.0; latency.max(1) * ch],
            raw_pos: 0,
            raw_left: 0,
            latency,
            stage: vec![0.0; MAX_OUT * ch],
            hop,
            given: 0,
            content: 0.0,
            key: KeySchedule::default(),
            keyed: 0.0,
            tonality: TONALITY_HZ / rate.max(8000) as f32,
        }
    }

    /// Starts a schedule from the next frame: `ratio` (playback speed, >1 faster) for `hold` output frames, then a
    /// linear ramp to 1 over `ramp` output frames, then the hand-over. Resets the engine.
    pub fn configure(&mut self, ratio: f64, hold: u64, ramp: u64) {
        let ratio = bounded(ratio);
        if let Engine::Signalsmith(s) = &mut self.engine {
            s.set_relock(0.0);
        }
        (self.ratio0, self.to, self.hold, self.ramp, self.out_pos, self.frac) = (ratio, 1.0, hold, ramp, 0, 0.0);
        self.knots.clear();
        (self.pend_read, self.pend_len, self.raw_pos) = (0, 0, 0);
        (self.given, self.content) = (0, 0.0);
        self.key = KeySchedule::default();
        self.raw.fill(0.0);
        if (ratio - 1.0).abs() < 1e-6 && ramp == 0 {
            self.state = State::Direct;
            self.drop = 0;
            return;
        }
        self.state = State::Active;
        match &mut self.engine {
            Engine::Signalsmith(s) => {
                s.reset();
                s.set_transpose_factor(1.0, None);
                self.keyed = 0.0;
                // Output frame j holds input (j - out_latency) * ratio - in_latency: drop the difference once.
                self.drop = (s.input_latency() as f64 / ratio + s.output_latency() as f64).round() as usize;
                self.lead = s.output_latency() as u64;
            }
            Engine::Vari(v) => {
                v.reset();
                (self.drop, self.lead) = (0, 0);
            }
        }
        (self.synth, self.drop_total) = (0, self.drop as u64);
    }

    /// Starts a schedule from the next frame: 1 for `hold` output frames, then a linear glide to `to` over `ramp`,
    /// `to` after, never handing over. The output crossfades into the stretched signal from the plain one, so
    /// taking over from the input as it is makes no seam once [`Stretcher::warm`] has had the input before; the two
    /// line up exactly when `hold` is at least [`Stretcher::entry_frames`].
    pub fn glide(&mut self, to: f64, hold: u64, ramp: u64) {
        self.configure(1.0, hold, ramp.max(1));
        self.to = bounded(to);
        if let Engine::Signalsmith(_) = self.engine {
            // Round cumulative output to the nearest frame. Flooring it skips a
            // whole sample on the first hint of acceleration, inside the lead-in.
            self.frac = 0.5;
            self.state = State::Entering(0);
        }
    }

    /// Starts following `knots` (output frame, ratio; at most [`MAX_KNOTS`], the rest dropped) from the next frame,
    /// linear between them and the last one's ratio after; a last ratio of 1 hands over to the plain signal once
    /// reached. Allocates nothing.
    pub fn follow(&mut self, knots: &[(u64, f64)]) {
        let (first, last) = (knots.first().map_or(1.0, |k| k.1), knots.last().map_or((0, 1.0), |k| *k));
        // Never the direct path: the schedule is the stretcher's to keep.
        self.configure(first, last.0, 1);
        self.to = bounded(last.1);
        self.knots.extend(knots.iter().take(MAX_KNOTS).map(|&(at, r)| (at, bounded(r))));
    }

    /// After a [`Stretcher::glide`]: follows `knots` (output frame, ratio; at most [`MAX_KNOTS`]) in place of its ramp,
    /// the last one's ratio after. Allocates nothing.
    pub fn along(&mut self, knots: &[(u64, f64)]) {
        self.knots.clear();
        self.knots.extend(knots.iter().take(MAX_KNOTS).map(|&(at, r)| (at, bounded(r))));
        if let Some(&(_, r)) = self.knots.last() {
            self.to = r;
        }
    }

    /// After a schedule is set: transposes by `semitones` for `hold` output frames, then glides back to the song's own
    /// key over `ramp`, the stretcher kept on until then. Varispeed cannot transpose: there it does nothing.
    pub fn transpose(&mut self, semitones: f32, hold: u64, ramp: u64) {
        if !matches!(self.engine, Engine::Signalsmith(_)) || semitones == 0.0 {
            return;
        }
        if self.state == State::Direct {
            self.configure(self.ratio0, self.hold, self.ramp.max(1));
        }
        self.key = KeySchedule { semitones, hold, ramp };
    }

    /// Once the next transition is known, fit the remaining key glide and the return to
    /// native samples before its cue. Continue from the pitch being synthesized now.
    pub(crate) fn limit_key_return(&mut self, input_left: u64) {
        let at = self.synthesis_frame();
        if self.key.end() <= at {
            return;
        }
        // After the overlap the tempo is constant or ramping toward 1. Leave time to
        // relock the phases, but give a late plan at least half the time left to glide.
        let left = (input_left as f64 / self.ratio_now().max(1.0)) as u64;
        let settle = (RELOCK_HOPS * self.hop) as u64 + (2 * self.latency + XFADE + 2 * BLOCK) as u64;
        let ramp = left - settle.min(left / 2);
        if self.key.end() - at > ramp {
            self.key = KeySchedule { semitones: self.key.at(at), hold: at, ramp };
        }
    }

    /// Feeds the input just before a [`Stretcher::glide`], oldest first, as its history; at least
    /// [`Stretcher::latency_frames`] of it warm the engine fully.
    pub fn warm(&mut self, input: &[f32]) {
        let ch = self.ch;
        match &mut self.engine {
            Engine::Signalsmith(s) => {
                for block in input.chunks(BLOCK * ch) {
                    s.process(block, &mut self.pend[..block.len()]);
                    self.raw_pos = delay(&mut self.raw, self.raw_pos, ch, block, &mut self.stage);
                }
            }
            Engine::Vari(v) => {
                if let Some(last) = input.len().checked_sub(ch).map(|i| &input[i..]) {
                    v.buf[..ch].copy_from_slice(last);
                    v.len = 1;
                }
            }
        }
    }

    pub fn latency_frames(&self) -> usize {
        self.latency
    }

    /// Frames it still makes that nobody hears, before the next one that is handed out.
    pub(crate) fn unheard_frames(&self) -> usize {
        self.drop
    }

    /// Frames a [`Stretcher::glide`] needs at ratio 1 to cross into the stretched signal: everything in flight
    /// then was made at 1.
    pub fn entry_frames(&self) -> usize {
        self.latency + XFADE
    }

    pub fn bypassed(&self) -> bool {
        matches!(self.state, State::Bypass | State::Direct)
    }

    /// Song time handed out since last asked, in input frames (`∫ ratio`, not the output frame count).
    pub fn take_content(&mut self) -> f64 {
        std::mem::take(&mut self.content)
    }

    /// Adds the song time of `n` more output frames, integrating the schedule in 64-frame steps.
    fn handed(&mut self, n: usize) {
        let mut k = self.given;
        let end = k + n as u64;
        while k < end {
            let step = (end - k).min(64);
            self.content += self.schedule(k + step / 2) * step as f64;
            k += step;
        }
        self.given = end;
    }

    /// The ratio the schedule gives output frame `at`.
    fn schedule(&self, at: u64) -> f64 {
        if let (Some(&(f0, r0)), Some(&(_, rn))) = (self.knots.first(), self.knots.last()) {
            if at <= f0 {
                return r0;
            }
            let i = self.knots.partition_point(|k| k.0 <= at);
            let Some(&(f1, r1)) = self.knots.get(i) else { return rn };
            let (fa, ra) = self.knots[i - 1];
            return ra + (r1 - ra) * (at - fa) as f64 / (f1 - fa).max(1) as f64;
        }
        if at < self.hold {
            self.ratio0
        } else if at < self.hold + self.ramp {
            let x = (at - self.hold) as f64 / self.ramp as f64;
            self.ratio0 + (self.to - self.ratio0) * x
        } else {
            self.to
        }
    }

    /// Where audio synthesized now will play, one output latency later.
    fn synthesis_frame(&self) -> u64 {
        (self.synth + self.lead).saturating_sub(self.drop_total)
    }

    fn ratio_now(&self) -> f64 {
        self.schedule(self.synthesis_frame())
    }

    /// One block of at most `BLOCK` input frames into `pend`.
    fn run_block(&mut self, input: &[f32]) {
        let ch = self.ch;
        let n = input.len() / ch;
        let at = self.synthesis_frame();
        // Using the first speed throughout a block leaves every accelerating beat
        // a little later. Sample the ramp halfway through the expected output.
        let half = (0.5 * n as f64 / self.schedule(at)).round() as u64;
        let r = self.schedule((self.synth + self.lead + half).saturating_sub(self.drop_total));
        // Back at ratio 1 in its own key the vocoder's phases turn to the input's; from `settled` on everything in
        // flight was made at 1.
        // A late glide replaces its short entry ramp with knots. Unity between two bends is temporary.
        let tempo_end = self.knots.last().map_or(self.hold + self.ramp, |k| k.0);
        let done = tempo_end.max(self.key.end());
        let back = r == 1.0 && self.to == 1.0 && self.state == State::Active && self.out_pos >= done;
        let settled = done + (self.latency + BLOCK) as u64;
        let mut relocked = false;
        match &mut self.engine {
            Engine::Signalsmith(s) => s.set_relock(if back || matches!(self.state, State::Fading(_)) { RELOCK } else { 0.0 }),
            Engine::Vari(v) => {
                if back && self.out_pos >= settled {
                    self.state = State::Fading(0);
                    v.phase = v.pos - v.pos.round();
                }
            }
        }
        let produced = match self.state {
            State::Direct => {
                self.pend[..n * ch].copy_from_slice(input);
                n
            }
            State::Bypass => match &mut self.engine {
                Engine::Signalsmith(_) => {
                    self.raw_pos = delay(&mut self.raw, self.raw_pos, ch, input, &mut self.pend);
                    n
                }
                Engine::Vari(v) => v.run(ch, input, 1.0, &mut self.pend, None),
            },
            State::Entering(_) | State::Active | State::Fading(_) => {
                let fade = if let State::Fading(done) = self.state { Some((done, XFADE)) } else { None };
                let made = match &mut self.engine {
                    Engine::Signalsmith(s) => {
                        let key = self.key.at(at);
                        if key != self.keyed {
                            s.set_transpose_factor(2f32.powf(key / 12.0), Some(self.tonality));
                            self.keyed = key;
                        }
                        let want = n as f64 / r + self.frac;
                        let m = (want.floor() as usize).min(MAX_OUT);
                        self.frac = want - m as f64;
                        s.process(input, &mut self.pend[..m * ch]);
                        // The plain signal, delayed to line up with the stretcher at ratio 1.
                        self.raw_pos = delay(&mut self.raw, self.raw_pos, ch, input, &mut self.stage);
                        // Weight of the plain signal at frame `f`: falling as it enters, rising as it hands over.
                        let plain = match self.state {
                            State::Entering(done) => {
                                // Only frames kept after the pre-roll count towards the crossfade.
                                let kept = self.drop.min(m);
                                Some((done, kept, true))
                            }
                            _ => fade.map(|(done, _)| (done, 0, false)),
                        };
                        if let Some((done, from, entering)) = plain {
                            for f in from..m.min(n) {
                                let x = ((done + f - from) as f32 / XFADE as f32).min(1.0);
                                let w = if entering { 1.0 - x } else { x };
                                for c in 0..ch {
                                    let i = f * ch + c;
                                    self.pend[i] = self.pend[i] * (1.0 - w) + self.stage[i] * w;
                                }
                            }
                        }
                        if back && self.out_pos >= settled {
                            let (made, plain) = (&self.pend[..m * ch], &self.stage[..m * ch]);
                            let diff: f32 = made.iter().zip(plain).map(|(a, b)| (a - b) * (a - b)).sum();
                            let energy: f32 = plain.iter().map(|v| v * v).sum();
                            relocked = diff <= RELOCKED * energy || self.out_pos >= settled + (RELOCK_HOPS * self.hop) as u64;
                        }
                        // A pitch-keeping stretch loosens how the partials line up, so a master limited to full
                        // scale peaks over it: rounded off under it, as the song itself peaks.
                        for v in &mut self.pend[..m * ch] {
                            *v = crate::stage::ceiling(*v);
                        }
                        if let State::Entering(done) = self.state {
                            let done = done + m.saturating_sub(self.drop.min(m));
                            self.state = if done >= XFADE { State::Active } else { State::Entering(done) };
                        }
                        m
                    }
                    Engine::Vari(v) => v.run(ch, input, r, &mut self.pend, fade),
                };
                if let State::Fading(done) = self.state {
                    let done = done + made;
                    self.state = if done >= XFADE { State::Bypass } else { State::Fading(done) };
                    if self.state == State::Bypass {
                        self.raw_left = self.latency;
                        if let Engine::Vari(v) = &mut self.engine {
                            v.pos -= v.phase;
                            v.phase = 0.0;
                        }
                    }
                }
                if relocked {
                    self.state = State::Fading(0);
                }
                made
            }
        };
        self.synth += produced as u64;
        // The first `drop` frames are the stretcher's pre-roll.
        let skip = self.drop.min(produced);
        self.drop -= skip;
        self.pend_read = skip;
        self.pend_len = produced;
        self.out_pos += (produced - skip) as u64;
    }

    /// Interleaved f32. Returns (input frames consumed, output frames written).
    pub fn process(&mut self, input: &[f32], output: &mut [f32]) -> (usize, usize) {
        let ch = self.ch;
        let (inf, cap) = (input.len() / ch, output.len() / ch);
        let (mut used, mut made) = (0, 0);
        loop {
            let take = (self.pend_len - self.pend_read).min(cap - made);
            output[made * ch..(made + take) * ch].copy_from_slice(&self.pend[self.pend_read * ch..(self.pend_read + take) * ch]);
            self.pend_read += take;
            made += take;
            if made == cap || used == inf {
                break;
            }
            let mut n = BLOCK.min(inf - used);
            // A late outgoing deck jumps from unity to the current tempo at its first
            // knot. End the last plain block there so it never straddles the jump.
            if let Some(&(entry, 1.0)) = self.knots.first() {
                let left = entry.saturating_sub(self.synthesis_frame());
                if left > 0 {
                    n = left.min(n as u64) as usize;
                }
            }
            self.run_block(&input[used * ch..(used + n) * ch]);
            used += n;
        }
        self.handed(made);
        (used, made)
    }

    /// Frames still inside at the end of the stream or after `bypassed()`; call again while it fills `output`.
    pub fn drain(&mut self, output: &mut [f32]) -> usize {
        let made = self.drain_out(output);
        self.handed(made);
        made
    }

    fn drain_out(&mut self, output: &mut [f32]) -> usize {
        let ch = self.ch;
        let cap = output.len() / ch;
        let mut made = 0;
        let pending = (self.pend_len - self.pend_read).min(cap);
        output[..pending * ch].copy_from_slice(&self.pend[self.pend_read * ch..(self.pend_read + pending) * ch]);
        self.pend_read += pending;
        made += pending;
        if made == cap || self.pend_read < self.pend_len {
            return made;
        }
        match (&mut self.engine, self.state) {
            (_, State::Direct) => {}
            (Engine::Signalsmith(_), State::Bypass) => {
                // The delay line, oldest first; it may take several calls.
                let lat = self.latency;
                while made < cap && self.raw_left > 0 {
                    let slot = self.raw_pos * ch;
                    output[made * ch..(made + 1) * ch].copy_from_slice(&self.raw[slot..slot + ch]);
                    self.raw_pos = if self.raw_pos + 1 == lat { 0 } else { self.raw_pos + 1 };
                    self.raw_left -= 1;
                    made += 1;
                }
                if self.raw_left == 0 {
                    self.state = State::Direct;
                }
            }
            (Engine::Signalsmith(s), _) => {
                // The stream ended mid-stretch: flush what the stretcher holds (the input latency is lost).
                let m = s.output_latency().min(cap - made);
                s.flush(&mut output[made * ch..(made + m) * ch]);
                let skip = self.drop.min(m);
                output.copy_within((made + skip) * ch..(made + m) * ch, made * ch);
                made += m - skip;
                self.state = State::Direct;
            }
            (Engine::Vari(v), _) => {
                // What is left after the read position, at whole frames.
                let from = v.pos.round() as usize;
                let n = v.len.saturating_sub(from).min(cap - made);
                output[made * ch..(made + n) * ch].copy_from_slice(&v.buf[from * ch..(from + n) * ch]);
                made += n;
                v.reset();
                self.state = State::Direct;
            }
        }
        (self.pend_read, self.pend_len) = (0, 0);
        made
    }
}

/// A ratio within the bounds; 1 for nonsense.
fn bounded(ratio: f64) -> f64 {
    if ratio.is_finite() { ratio.clamp(MIN_RATIO, MAX_RATIO) } else { 1.0 }
}

/// Pushes `input` through the delay line `raw` (read position `pos`), writing what comes out to `out`; returns the
/// new position.
fn delay(raw: &mut [f32], mut pos: usize, ch: usize, input: &[f32], out: &mut [f32]) -> usize {
    let lat = raw.len() / ch;
    let n = (input.len() / ch).min(out.len() / ch);
    assert!(lat > 0 || n == 0, "a delay line of no frames");
    let mut done = 0;
    // The ring in runs up to its end: a frame at a time, each copy was a call.
    while done < n {
        let k = (lat - pos).min(n - done);
        let slot = &mut raw[pos * ch..(pos + k) * ch];
        out[done * ch..(done + k) * ch].copy_from_slice(slot);
        slot.copy_from_slice(&input[done * ch..(done + k) * ch]);
        done += k;
        pos = if pos + k == lat { 0 } else { pos + k };
    }
    pos
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delay_line_holds_its_length_across_wraps() {
        let (ch, lat) = (2, 5);
        let mut raw = vec![0f32; lat * ch];
        let input: Vec<f32> = (1..=46).map(|v| v as f32).collect();
        let (mut out, mut pos, mut at) = (Vec::new(), 0, 0);
        for frames in [3, 7, 1, 12] {
            let mut block = vec![0f32; frames * ch];
            pos = delay(&mut raw, pos, ch, &input[at..at + frames * ch], &mut block);
            out.extend(block);
            at += frames * ch;
        }
        let mut want = vec![0f32; lat * ch];
        want.extend(&input[..input.len() - lat * ch]);
        assert_eq!(out, want);
        assert_eq!(pos, 23 % lat);
    }

    /// Clicks every `every` frames, stereo.
    fn clicks(frames: usize, every: usize) -> Vec<f32> {
        let mut x = vec![0f32; frames * 2];
        for f in (every / 2..frames).step_by(every) {
            for k in 0..8 {
                let v = if k % 2 == 0 { 0.8 } else { -0.8 } * (1.0 - k as f32 / 8.0);
                if f + k < frames {
                    x[(f + k) * 2] = v;
                    x[(f + k) * 2 + 1] = v;
                }
            }
        }
        x
    }

    fn run_all(s: &mut Stretcher, x: &[f32], chunk: usize) -> Vec<f32> {
        let mut out = Vec::new();
        let mut buf = vec![0f32; 4096 * 2];
        let mut i = 0;
        while i < x.len() {
            let end = (i + chunk * 2).min(x.len());
            let mut pos = i;
            while pos < end {
                let (u, m) = s.process(&x[pos..end], &mut buf);
                out.extend_from_slice(&buf[..m * 2]);
                pos += u * 2;
            }
            i = end;
        }
        loop {
            let m = s.drain(&mut buf);
            out.extend_from_slice(&buf[..m * 2]);
            if m * 2 < buf.len() {
                break;
            }
        }
        out
    }

    /// Frame index of each energy peak, one per `every`-frame window.
    fn peaks(y: &[f32], every: usize) -> Vec<usize> {
        let frames = y.len() / 2;
        let env: Vec<f32> = (0..frames).map(|f| y[f * 2].abs()).collect();
        let mut out = Vec::new();
        let mut f = 0;
        while f + every <= frames {
            let (i, v) = env[f..f + every].iter().enumerate().fold((0, 0f32), |m, (i, v)| if *v > m.1 { (i, *v) } else { m });
            if v > 0.1 {
                out.push(f + i);
            }
            f += every;
        }
        out
    }

    /// `x` (stereo, 44.1 kHz) through a stretch of `ratio` held for `hold` s and ramped back over `ramp` s, then
    /// handed over.
    fn stretched(x: &[f32], keep: bool, ratio: f64, hold: f64, ramp: f64) -> Vec<f32> {
        let rate = 44100;
        let mut s = Stretcher::new(rate, 2, keep);
        s.configure(ratio, (hold * rate as f64) as u64, (ramp * rate as f64) as u64);
        played(&mut s, x)
    }

    /// Stereo `x` through `s` as the engine plays it: the plain input once it is bypassed, what is left drained.
    fn played(s: &mut Stretcher, x: &[f32]) -> Vec<f32> {
        let mut out = Vec::new();
        let mut buf = vec![0f32; 2048 * 2];
        let mut pos = 0;
        while pos < x.len() {
            let end = (pos + 512 * 2).min(x.len());
            if s.bypassed() {
                out.extend_from_slice(&x[pos..end]);
                pos = end;
                continue;
            }
            let (u, m) = s.process(&x[pos..end], &mut buf);
            out.extend_from_slice(&buf[..m * 2]);
            pos += u * 2;
            if s.bypassed() {
                loop {
                    let m = s.drain(&mut buf);
                    out.extend_from_slice(&buf[..m * 2]);
                    if m * 2 < buf.len() {
                        break;
                    }
                }
            }
        }
        out
    }

    /// Transposed two semitones for two seconds, then back over two: a tone moves up and comes back to its own pitch,
    /// the stretcher bypassed once it has.
    #[test]
    fn a_key_shift_moves_the_pitch_and_comes_back() {
        let rate = 44100;
        let x: Vec<f32> = (0..rate * 8).flat_map(|i| [0.3 * (std::f32::consts::TAU * 440.0 * i as f32 / rate as f32).sin(); 2]).collect();
        let mut s = Stretcher::new(rate as u32, 2, true);
        s.configure(1.0, 0, 0);
        s.transpose(2.0, 2 * rate as u64, 2 * rate as u64);
        let y = played(&mut s, &x);
        let hz = |from: f64| {
            let (a, b) = ((from * rate as f64) as usize, ((from + 0.5) * rate as f64) as usize);
            y[a * 2..b * 2].chunks(2).collect::<Vec<_>>().windows(2).filter(|w| w[0][0] <= 0.0 && w[1][0] > 0.0).count() as f64 / 0.5
        };
        let up = 440.0 * 2f64.powf(2.0 / 12.0);
        assert!((hz(1.0) - up).abs() < 4.0, "shifted: {:.1} Hz, not {up:.1}", hz(1.0));
        assert!((hz(6.0) - 440.0).abs() < 4.0, "back: {:.1} Hz", hz(6.0));
        assert!(s.bypassed() && y.len() == x.len(), "handed back to the plain song");
    }

    #[test]
    fn late_cue_shortens_an_active_key_return_without_restarting_it() {
        let rate = 48_000usize;
        let x: Vec<_> = (0..rate * 6).flat_map(|i| [0.3 * (std::f32::consts::TAU * 440.0 * i as f32 / rate as f32).sin(); 2]).collect();
        let mut s = Stretcher::new(rate as u32, 2, true);
        s.follow(&[(0, 1.04), (rate as u64 * 3, 1.0)]);
        s.transpose(-2.0, rate as u64, 10 * rate as u64);
        let mut y = played(&mut s, &x[..4 * rate]);
        let at = s.synthesis_frame();
        let pitch = s.key.at(at);
        assert!(pitch > -2.0 && pitch < -1.5);
        s.limit_key_return(4 * rate as u64);
        assert_eq!(s.key.at(at), pitch);
        y.extend(played(&mut s, &x[4 * rate..]));
        assert!(s.bypassed(), "still stretched at the cue");
        assert!(y.ends_with(&x[11 * rate..]), "the last half second should play at natural pitch");
    }

    fn power(v: &[f32]) -> f64 {
        v.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / v.len() as f64
    }

    /// Noise through [`stretched`]: its level every 100 ms against the noise's own, dB.
    fn noise_levels(keep: bool, ratio: f64, hold: f64, ramp: f64) -> Vec<f64> {
        let mut r = crate::automix::eval::Rng(5);
        let x: Vec<f32> = (0..((hold + ramp + 3.0) * 44100.0) as usize * 2).map(|_| (r.signed() * 0.3) as f32).collect();
        let own = power(&x);
        stretched(&x, keep, ratio, hold, ramp).chunks(4410 * 2).filter(|c| c.len() == 4410 * 2).map(|c| 10.0 * (power(c) / own).log10()).collect()
    }

    /// A master limited to full scale, stretched: the stretch loosens how its partials line up, which raised its peaks
    /// 1.5 dB over full scale, so a limiter after pulled the song down and pumped while it was stretched. Its peaks stay
    /// under full scale and its level holds.
    #[test]
    fn a_loud_master_stays_under_full_scale() {
        // Partials and a little noise, driven into full scale: a few hundredths of the samples flattened there.
        let mut r = crate::automix::eval::Rng(9);
        let parts = [(110.0, 0.5), (220.0, 0.35), (330.0, 0.3), (523.0, 0.25), (1250.0, 0.15), (2900.0, 0.1)];
        let x: Vec<f32> = (0..44100 * 8)
            .flat_map(|i| {
                let t = i as f64 / 44100.0;
                let tone: f64 = parts.iter().enumerate().map(|(k, (hz, a))| a * (core::f64::consts::TAU * hz * t + k as f64).sin()).sum();
                let v = ((tone + 0.15 * r.signed()) * 0.75).clamp(-0.99, 0.99) as f32;
                [v, v]
            })
            .collect();
        for ratio in [0.95, 1.002, 1.08] {
            let y = stretched(&x, true, ratio, 10.0, 0.0);
            let held = &y[44100 * 2..44100 * 7 * 2];
            let peak = held.iter().fold(0f32, |m, v| m.max(v.abs()));
            let level = 10.0 * (power(held) / power(&x)).log10();
            assert!(peak <= 1.0 && level > -0.5, "ratio {ratio}: peaks at {:+.2} dBFS, level {level:+.2} dB", 20.0 * peak.log10());
        }
    }

    #[test]
    fn near_unity_holds_the_beat_through_the_return_to_plain_audio() {
        // Rounding a 0.06% correction to zero loses 24 ms over a 40-second blend.
        for (rate, ratio) in [(44_100, 1.00063), (48_000, 0.99897)] {
            let x = clicks(rate * 25, rate / 2);
            let mut s = Stretcher::new(rate as u32, 2, true);
            let (hold, ramp) = (16 * rate as u64, 6 * rate as u64);
            s.configure(ratio, hold, ramp);
            let y = played(&mut s, &x);
            assert!(s.bypassed());
            let want = (ratio - 1.0) * (hold + ramp / 2) as f64;
            let shift = (x.len() as f64 - y.len() as f64) / 2.0;
            assert!((shift - want).abs() < 12.0, "{ratio}: moved {shift} frames, expected {want}");
            let hits = peaks(&y, rate / 2);
            assert!(hits.len() >= 32);
            for (i, peak) in hits.into_iter().take(32).enumerate() {
                let beat = (rate / 4 + i * (rate / 2)) as f64 / ratio;
                assert!((peak as f64 - beat).abs() < 0.002 * rate as f64, "{ratio}: beat at {peak}, expected {beat}");
            }
        }
    }

    #[test]
    fn near_unity_ratio_keeps_level() {
        // Regression: Signalsmith Stretch lost up to 2.6 dB near ratio 1, heard as a step at the hand-over.
        for ratio in [0.9995, 1.0005, 0.9992, 0.9998, 0.9990, 0.9986, 0.976] {
            let l = noise_levels(true, ratio, 6.0, 0.0);
            let held = &l[5..55];
            let (lo, mean) = (held.iter().cloned().fold(f64::MAX, f64::min), held.iter().sum::<f64>() / held.len() as f64);
            assert!(mean > -0.35 && lo > -0.6, "ratio {ratio}: {mean:.2} dB on average, down to {lo:.2}");
        }
        // Ramped back from a real stretch: no dip on the way and no step at the hand-over.
        let l = noise_levels(true, 0.976, 4.0, 4.0);
        let step = l.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f64::max);
        let lo = l.iter().cloned().fold(f64::MAX, f64::min);
        assert!(step < 0.8 && lo > -0.85, "a ramp back to 1 moves {step:.2} dB in 100 ms, down to {lo:.2} dB: {l:.2?}");
    }

    #[test]
    fn direct_mode_is_a_copy() {
        for keep in [true, false] {
            let mut s = Stretcher::new(44100, 2, keep);
            s.configure(1.0, 1000, 0);
            let x = clicks(44100, 11025);
            let y = run_all(&mut s, &x, 777);
            assert_eq!(x, y);
            assert!(s.bypassed());
        }
    }

    /// After hold + ramp the output joins the plain input without a jump, shorter by what the ramp gained.
    #[test]
    fn ramp_ends_in_seamless_bypass() {
        for keep in [true, false] {
            let mut s = Stretcher::new(44100, 2, keep);
            s.configure(1.03, 44100, 44100);
            let x: Vec<f32> = (0..44100 * 8).flat_map(|i| {
                let v = (0.3 * (2.0 * std::f64::consts::PI * 220.0 * i as f64 / 44100.0).sin()) as f32;
                [v, v]
            }).collect();
            let mut out = Vec::new();
            let mut buf = vec![0f32; 2048 * 2];
            let mut pos = 0;
            while pos < x.len() && !s.bypassed() {
                let end = (pos + 512 * 2).min(x.len());
                let (u, m) = s.process(&x[pos..end], &mut buf);
                out.extend_from_slice(&buf[..m * 2]);
                pos += u * 2;
            }
            assert!(s.bypassed(), "keep_pitch {keep}: never handed over");
            loop {
                let m = s.drain(&mut buf);
                out.extend_from_slice(&buf[..m * 2]);
                if m * 2 < buf.len() {
                    break;
                }
            }
            out.extend_from_slice(&x[pos..]);
            let frames = out.len() / 2;
            // Consumed = produced + ∫(ratio - 1): 1 s at 3 % plus a 1 s ramp at 1.5 % on average = 1985 frames.
            let gained = x.len() / 2 - frames;
            assert!((gained as i64 - 1985).abs() < 40, "keep_pitch {keep}: gained {gained}");
            let join = (out.len() - (x.len() - pos)) / 2;
            let tail: Vec<f32> = out[(join - 200) * 2..(join + 200) * 2].iter().step_by(2).copied().collect();
            let jump = tail.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0f32, f32::max);
            // A 220 Hz sine at 0.3 moves at most 0.3 * 2π * 220 / 44100 = 0.0094 per sample.
            assert!(jump < 0.02, "keep_pitch {keep}: discontinuity {jump} at the hand-over");
        }
    }

    /// `take_content` sums to `∫ ratio` during the hold and to the input consumed by the hand-over.
    #[test]
    fn content_handed_out_matches_input() {
        for keep in [true, false] {
            let (rate, ratio) = (48_000usize, 1.071);
            let mut s = Stretcher::new(rate as u32, 2, keep);
            s.configure(ratio, 2 * rate as u64, rate as u64);
            let x: Vec<f32> = (0..rate * 8).flat_map(|i| {
                let v = (0.3 * (2.0 * std::f64::consts::PI * 220.0 * i as f64 / rate as f64).sin()) as f32;
                [v, v]
            }).collect();
            let mut buf = vec![0f32; 2048 * 2];
            let (mut pos, mut made, mut content) = (0, 0usize, 0.0);
            let mut during_hold = None;
            while pos < x.len() && !s.bypassed() {
                let end = (pos + 512 * 2).min(x.len());
                let (u, m) = s.process(&x[pos..end], &mut buf);
                assert!(u > 0 || m > 0, "keep_pitch {keep}: stalled at input frame {}", pos / 2);
                made += m;
                content += s.take_content();
                pos += u * 2;
                if made >= rate {
                    during_hold.get_or_insert((made, content));
                }
            }
            let (frames, heard) = during_hold.expect("at least a second of stretched output");
            assert!((heard - frames as f64 * ratio).abs() < 2.0, "keep_pitch {keep}: {heard} for {frames} frames");
            assert!(s.bypassed() && made >= 3 * rate, "keep_pitch {keep}: expected the handoff after the two-second hold and one-second ramp, got {made} frames");
            loop {
                let m = s.drain(&mut buf);
                content += s.take_content();
                if m * 2 < buf.len() {
                    break;
                }
            }
            let taken = (pos / 2) as f64;
            assert!((content - taken).abs() < 24.0, "keep_pitch {keep}: {content:.1} frames of the song handed out, {taken} taken in");
        }
    }

    #[test]
    fn timeline_is_sample_accurate() {
        // Impulses come out within 12 frames of input / ratio, even near unity.
        for (keep, ratio) in [(true, 1.0005f64), (true, 1.0015), (true, 1.03), (true, 1.06), (true, 0.95), (false, 1.02), (false, 0.98)] {
            let mut s = Stretcher::new(44100, 2, keep);
            s.configure(ratio, 1 << 40, 0);
            let every = 11025;
            let mut x = vec![0f32; 44100 * 4 * 2];
            for f in (every / 2..44100 * 4).step_by(every) {
                x[f * 2] = 1.0;
                x[f * 2 + 1] = 1.0;
            }
            let mut out = Vec::new();
            let mut buf = vec![0f32; 8192];
            let mut pos = 0;
            while pos < x.len() {
                let (u, m) = s.process(&x[pos..(pos + 2000).min(x.len())], &mut buf);
                out.extend_from_slice(&buf[..m * 2]);
                pos += u * 2;
            }
            let env: Vec<f32> = out.iter().step_by(2).map(|v| v.abs()).collect();
            let mut errs = Vec::new();
            for k in 0..14 {
                let want = (every / 2 + k * every) as f64 / ratio;
                let w = want as usize;
                if w + 600 > env.len() || w < 600 {
                    continue;
                }
                let (i, _) = env[w - 600..w + 600].iter().enumerate().fold((0, 0f32), |m, (i, v)| if *v > m.1 { (i, *v) } else { m });
                errs.push((w - 600 + i) as f64 - want);
            }
            assert!(errs.len() >= 12, "{keep} {ratio}: {errs:?}");
            assert!(errs.iter().all(|e| e.abs() <= 12.0), "keep_pitch {keep} ratio {ratio}: {errs:?}");
        }

        // At a constant ratio clicks come out at input / ratio from the first one, and the length follows.
        for keep in [true, false] {
            for ratio in [1.04, 0.97] {
                let mut s = Stretcher::new(44100, 2, keep);
                s.configure(ratio, 10 * 44100, 0);
                let every = 22050;
                let x = clicks(44100 * 6, every);
                let y = run_all(&mut s, &x, 1000);
                let got = peaks(&y, (every as f64 / ratio) as usize);
                let want: Vec<f64> = (every / 2..44100 * 6).step_by(every).map(|f| f as f64 / ratio).collect();
                assert!(got.len() >= want.len() - 1, "{keep} {ratio}: {got:?}");
                for (g, w) in got.iter().zip(&want) {
                    assert!((*g as f64 - w).abs() < 0.003 * 44100.0, "keep_pitch {keep} ratio {ratio}: click at {g}, expected {w}");
                }
                let expect_len = x.len() as f64 / ratio;
                assert!((y.len() as f64 - expect_len).abs() < 0.01 * expect_len, "{} vs {expect_len}", y.len());
            }
        }
    }

    #[test]
    fn warped_beats_stay_on_the_mix_clock_with_uneven_buffers() {
        for rate in [44_100usize, 48_000] {
            for keep in [true, false] {
                for late in [false, true] {
                    let mut s = Stretcher::new(rate as u32, 2, keep);
                    let entry = if late { s.entry_frames() } else { 0 };
                    let at = |seconds: usize| (entry + seconds * rate) as u64;
                    let knots = [(at(0), 1.0), (at(0), 0.94), (at(10), 1.04), (at(16), 0.98)];
                    if late {
                        // Entering an outgoing glide already in progress. Cross in at unity, then
                        // join the current speed at the same frame, as in Engine::bent_out.
                        s.glide(0.98, entry as u64, 1);
                        s.along(&knots);
                        s.warm(&vec![0.0; s.latency_frames() * 2]);
                    } else {
                        s.follow(&knots[1..]);
                    }
                    // Integrate the two linear ramps independently of the stretcher, then place
                    // a click in the source wherever a beat should fall on the shared clock.
                    let mut x = vec![0.0; 17 * rate * 2];
                    for i in 0..32 {
                        let t = 0.25 + 0.5 * i as f64;
                        let song = if t < 10.0 { t * (0.94 + 0.005 * t) } else { 9.9 + (t - 10.0) * (1.04 - 0.005 * (t - 10.0)) };
                        let f = entry + (song * rate as f64).round() as usize;
                        x[f * 2..f * 2 + 2].fill(0.8);
                    }
                    let mut y = Vec::new();
                    let mut buf = [0.0; 1024 * 2];
                    let mut pos = 0;
                    for (n, cap) in [(1024, 192), (179, 511), (960, 128), (513, 1024), (377, 240)].into_iter().cycle() {
                        let end = (pos + n * 2).min(x.len());
                        let (used, made) = s.process(&x[pos..end], &mut buf[..cap * 2]);
                        assert!(used + made > 0);
                        y.extend_from_slice(&buf[..made * 2]);
                        pos += used * 2;
                        if pos == x.len() {
                            break;
                        }
                    }
                    let hits = peaks(&y[entry * 2..], rate / 2);
                    assert_eq!(hits.len(), 32);
                    let error = hits.iter().enumerate().map(|(i, f)| f.abs_diff(rate / 4 + i * rate / 2)).max().unwrap();
                    let tolerance = if keep { 6 } else { 1 };
                    assert!(error <= tolerance, "{rate} Hz, keep_pitch {keep}, late {late}: off by {error} frames");
                }
            }
        }
    }

    #[test]
    fn late_glide_keeps_following_the_beat_after_a_pause_at_normal_speed() {
        let rate = 48_000;
        for keep in [true, false] {
            let mut s = Stretcher::new(rate as u32, 2, keep);
            let entry = s.entry_frames();
            let at = |seconds: usize| (entry + seconds * rate) as u64;
            // A late start crosses at unity, then replaces the one-frame ramp with the remaining knots.
            s.glide(1.0, entry as u64, 1);
            s.warm(&vec![0.0; s.latency_frames() * 2]);
            s.along(&[(at(0), 1.0), (at(0), 1.04), (at(1), 1.0), (at(2), 1.0), (at(3), 1.06), (at(4), 1.0)]);
            // The first bend uses 20 ms more song time and the second uses another 60 ms.
            let beat = entry + 5 * rate;
            let source = beat + rate * 80 / 1000;
            let mut x = vec![0.0; 6 * rate * 2];
            x[source * 2..source * 2 + 2].fill(0.8);
            let y = played(&mut s, &x);
            let hit = peaks(&y, y.len() / 2)[0];
            assert!(hit.abs_diff(beat) <= 6, "keep_pitch {keep}: beat at {hit}, expected {beat}");
        }
    }

    /// A glide starts as the plain input, without a seam after its lead-in, and ends playing at its ratio.
    #[test]
    fn glide_enters_seamlessly_and_holds_its_ratio() {
        for keep in [true, false] {
            let (rate, to) = (44_100usize, 1.05);
            let x: Vec<f32> = (0..rate * 7).flat_map(|i| {
                let v = (0.3 * (2.0 * std::f64::consts::PI * 220.0 * i as f64 / rate as f64).sin()) as f32;
                [v, v]
            }).collect();
            let (lead, rest) = x.split_at(rate * 2);
            let mut s = Stretcher::new(rate as u32, 2, keep);
            let hold = s.entry_frames();
            s.glide(to, hold as u64, 2 * rate as u64);
            s.warm(lead);
            let mut buf = vec![0f32; 2048 * 2];
            let (mut out, mut pos, mut content) = (Vec::new(), 0, 0.0);
            while pos < rest.len() {
                let (u, m) = s.process(&rest[pos..(pos + 1024).min(rest.len())], &mut buf);
                out.extend_from_slice(&buf[..m * 2]);
                content += s.take_content();
                pos += u * 2;
            }
            assert!(!s.bypassed(), "keep_pitch {keep}: a glide never hands over");
            let entry = out[..hold * 2].iter().zip(rest).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
            assert!(entry < 1e-3, "keep_pitch {keep}: {entry} off the plain input while entering");
            let join = (out[0] - lead[lead.len() - 2]).abs();
            assert!(join < 0.02, "keep_pitch {keep}: a step of {join} into the glide");
            // After the hold, a 2 s ramp from 1 to 1.05 plays 2.05 s of the song, then 1.05 s each second.
            let (made, ramp) = ((out.len() / 2 - hold) as f64, 2.0 * rate as f64);
            let want = hold as f64 + ramp * (1.0 + to) / 2.0 + (made - ramp) * to;
            assert!((content - want).abs() < 0.002 * want, "keep_pitch {keep}: {content:.0} frames of the song, {want:.0} expected");
        }
    }

    /// The left channel through two 250 Hz Butterworth low-passes (RBJ biquads).
    fn bass(x: &[f32]) -> Vec<f64> {
        let w = 2.0 * std::f64::consts::PI * 250.0 / 44_100.0;
        let alpha = w.sin() / std::f64::consts::SQRT_2;
        let a0 = 1.0 + alpha;
        let b = [(1.0 - w.cos()) / 2.0 / a0, (1.0 - w.cos()) / a0, (1.0 - w.cos()) / 2.0 / a0];
        let a = [-2.0 * w.cos() / a0, (1.0 - alpha) / a0];
        let mut y: Vec<f64> = x.iter().step_by(2).map(|v| *v as f64).collect();
        for _ in 0..2 {
            let mut s = [0.0; 2];
            for v in &mut y {
                let o = b[0] * *v + s[0];
                s[0] = b[1] * *v - a[0] * o + s[1];
                s[1] = b[2] * *v - a[1] * o;
                *v = o;
            }
        }
        y
    }

    /// Sustained bass under a few partials and a little noise, stereo.
    fn bass_line(frames: usize) -> Vec<f32> {
        let mut r = crate::automix::eval::Rng(9);
        (0..frames)
            .flat_map(|i| {
                let t = i as f64 / 44_100.0;
                let tone = |f: f64, a: f64| a * (2.0 * std::f64::consts::PI * f * t).sin();
                let v = tone(55.0, 0.3) + tone(82.4, 0.2) + tone(440.0, 0.05) + tone(659.3, 0.04) + tone(1318.5, 0.02);
                let v = (v + r.signed() * 0.01) as f32;
                [v, v]
            })
            .collect()
    }

    /// Through the hand-over back from a stretch the bass keeps its level, whatever phase the stretch left it at.
    #[test]
    fn hand_over_keeps_the_bass() {
        let rate = 44_100usize;
        let mut levels = Vec::new();
        for (ratio, hold) in [(1.03, 1.0), (0.97, 1.3), (1.05, 0.7), (0.95, 1.6), (1.02, 2.1), (1.06, 1.15)] {
            let x = bass_line(rate * 10);
            let mut s = Stretcher::new(rate as u32, 2, true);
            let (hold, ramp) = ((hold * rate as f64) as usize, rate / 2);
            s.configure(ratio, hold as u64, ramp as u64);
            let settled = hold + ramp + s.latency_frames() + BLOCK;
            let mut buf = vec![0f32; 2048 * 2];
            let (mut out, mut pos) = (Vec::new(), 0);
            while pos < x.len() && !s.bypassed() {
                let (u, m) = s.process(&x[pos..(pos + 512 * 2).min(x.len())], &mut buf);
                out.extend_from_slice(&buf[..m * 2]);
                pos += u * 2;
            }
            let bypassed_at = out.len() / 2;
            assert!(bypassed_at < settled + rate * 3 / 2, "ratio {ratio}: handed over {} frames after settling", bypassed_at - settled);
            loop {
                let m = s.drain(&mut buf);
                out.extend_from_slice(&buf[..m * 2]);
                if m * 2 < buf.len() {
                    break;
                }
            }
            out.extend_from_slice(&x[pos..]);
            // At ratio 1 output frame `j` plays input frame `song(j)`.
            let song = |j: usize| (j as isize + (x.len() as isize - out.len() as isize) / 2) as usize;
            assert!(out[bypassed_at * 2..] == x[song(bypassed_at) * 2..], "ratio {ratio}: not the input after the hand-over");
            let (low_out, low_in) = (bass(&out), bass(&x));
            let energy = |v: &[f64]| v.iter().map(|v| v * v).sum::<f64>();
            let worst = |dbs: &mut dyn Iterator<Item = f64>| dbs.fold(0.0, |m: f64, db| if db.abs() > m.abs() { db } else { m });
            // From the crossfade on, every 256 frames against the input at the same song time; the crossfade starts in
            // the block that ends its first `XFADE` frames.
            let crossfade = worst(&mut ((bypassed_at - XFADE - BLOCK) / 256..(bypassed_at + rate) / 256)
                .map(|w| 10.0 * (energy(&low_out[w * 256..(w + 1) * 256]) / energy(&low_in[song(w * 256)..song((w + 1) * 256)])).log10()));
            // Before it the phases differ from the input's, so over one beat of the two bass notes (two periods of
            // 55 Hz, three of 82.4), whose level does not depend on their phases.
            let beat = 1605;
            let own = energy(&low_in[rate..rate + beat]);
            let relock = worst(&mut (hold + ramp - rate / 2..bypassed_at).step_by(128).map(|f| 10.0 * (energy(&low_out[f..f + beat]) / own).log10()));
            levels.push((ratio, (crossfade * 100.0).round() / 100.0, (relock * 100.0).round() / 100.0));
        }
        assert!(
            levels.iter().all(|(_, crossfade, relock)| crossfade.abs() < 1.0 && relock.abs() < 1.0),
            "the bass off its own level (ratio, in the crossfade, before it), dB: {levels:?}"
        );
    }

    #[test]
    fn bad_ratios_are_clamped() {
        let mut s = Stretcher::new(48000, 2, false);
        s.configure(f64::NAN, 100, 0);
        assert!(s.bypassed());
        s.configure(100.0, 1000, 0);
        assert_eq!(s.ratio0, MAX_RATIO);
    }

}
