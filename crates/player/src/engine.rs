//! Transitions between tracks inside one output stream: crossfades and AutoMix (beat-matched, with
//! bass swap, filter sweep and tempo stretch). Sits between the decoder and the output ([`Downstream`]).
//!
//! Audio passes through until the outgoing track reaches the plan's start, then is held (as far as the
//! transition hears it; the rest of the ending is dropped). When the next track begins, its opening is
//! mixed into the hold, over silence once the hold runs out, to the transition's end. Where the outgoing track can go on
//! a deck of its own ([`deck`]), only the ending's first buffer is held and the rest read as the mix comes to it.
//!
//! The output format is latched by the first PCM stream and other streams are resampled to it. With
//! [`TransitionEngine::follow_rate`], a stream nothing is mixed into reopens the output at its own
//! format instead, unless the converter can carry on seamlessly from the previous stream. With
//! [`TransitionEngine::lock_rate`] off (bit-perfect) every stream passes through native.
//!
//! Decoded audio of unanalysed tracks is fed to the streaming analyser. During a transition the
//! reported position runs ahead of what is audible, which is tracked in [`Heard`].

mod deck;
mod peak;

pub(crate) use deck::Outgoing;
use deck::Deck;
use peak::PeakGuard;
use std::collections::VecDeque;
use std::sync::Arc;

use crate::apart::{Passage, Quiet, Spans};
use crate::automix::analysis::Analyzer;
use crate::key::ItemKey;
use crate::played::{Change, PickupFallback, PickupRender, Step, Unmixed};
use crate::stage::{no_facts, SongFacts};
use crate::automix::mixer::{MixRelease, Mixer};
use crate::transitions::Parting;
use crate::types::{MixSpan, Part, TransitionPlan};
use crate::automix::resample::{Resampler, Tables};
use crate::pcm::{ByteStretcher, Format};

/// Output left below this lets a held ending go unmixed.
const DRY_US: i64 = 1_500_000;
/// Read this far past the start of a plan that comes only now, a song keeps to the plan it had.
const LATE_PLAN_US: i64 = 1_000_000;
/// A mix's buffers (up to 16 MB) are made once the song is read to this close to it, and until then the last mix's are gone.
const PREPARE_AHEAD_US: i64 = 10_000_000;
/// A hold younger than this is exempt from [`DRY_US`] (a seek into a transition starts with no runway).
const HOLD_GRACE_MS: i64 = 10_000;
/// Maximum gain applied to a song's buffers ([`TransitionEngine::set_gain`]): +24 dB.
const MAX_GAIN: f32 = 16.0;
/// How long a `None` plan is trusted before asking again.
const NULL_PLAN_RETRY_MS: i64 = 2_000;
/// The output's clock moved by this as it took a mix: below it, only the time that passed between two readings.
const CLOCK_JUMP_US: i64 = 1_000;

/// The crossfade where a loop wraps: what leads up to its first beat comes up as its last moments go. A hard cut there
/// ticks, and one of a few milliseconds is still heard where a chord is held.
const SEAM_MS: i64 = 30;
/// Mixed PCM is queued in these blocks. The drum separator can release
/// an extra window's worth in one call.
const MIX_BLOCK: usize = 16_384;
const POOL_BLOCKS: usize = 8;

/// A loop seam's length in frames at `rate`.
fn seam_frames(rate: u32) -> usize {
    rate as usize * SEAM_MS as usize / 1000
}

/// Fades `from` out under `to`, in place in `to` (frames of `fb` bytes): a raised cosine that starts as `from` and
/// ends as `to`.
fn crossfade(from: &[u8], to: &mut [u8], enc: crate::pcm::Encoding, fb: usize) {
    let n = to.len() / fb;
    for (i, (t, f)) in to.chunks_exact_mut(fb).zip(from.chunks_exact(fb)).enumerate() {
        let w = 0.5 - 0.5 * (std::f64::consts::PI * (i as f64 + 0.5) / n as f64).cos();
        match enc {
            crate::pcm::Encoding::Pcm16 => {
                for (t, f) in t.as_chunks_mut::<2>().0.iter_mut().zip(f.as_chunks::<2>().0) {
                    let v = i16::from_le_bytes(*f) as f64 * (1.0 - w) + i16::from_le_bytes(*t) as f64 * w;
                    *t = (v.round() as i16).to_le_bytes();
                }
            }
            crate::pcm::Encoding::Float => {
                for (t, f) in t.as_chunks_mut::<4>().0.iter_mut().zip(f.as_chunks::<4>().0) {
                    let v = f32::from_le_bytes(*f) as f64 * (1.0 - w) + f32::from_le_bytes(*t) as f64 * w;
                    *t = (v as f32).to_le_bytes();
                }
            }
        }
    }
}

/// Song time covered by `frames` of output at `pace` song frames each, µs.
fn span_us(frames: usize, pace: f64, out: Format) -> i64 {
    (frames as f64 * pace * 1_000_000.0 / out.rate as f64).round() as i64
}

/// A transition from one track into the next, from the planner. Equal when it sounds the same, so a
/// new plan that only changes log text does not rebuild the ending.
#[derive(Debug, Clone)]
pub struct Plan {
    pub incoming_id: ItemKey,
    /// What the mixer runs.
    pub mixer: TransitionPlan,
    /// Made while an analysis it would use is still to come: it may change when that lands, so the
    /// seek bar waits until it is settled or mixed into the output.
    pub awaits_analysis: bool,
    /// Taken instead once the song's ending is at hand without its singer ([`Parting`]). The seek bar shows neither before
    /// that is settled.
    pub parted: Option<Box<TransitionPlan>>,
}

impl PartialEq for Plan {
    fn eq(&self, o: &Plan) -> bool {
        self.incoming_id == o.incoming_id && self.mixer.sounds_same(&o.mixer)
    }
}

impl Plan {
    fn guard_peaks(&self, out: Format) -> bool {
        matches!(out.channels, 1 | 2) && self.mixer.kind != crate::types::TransitionKind::EqualPowerFade
    }

    pub fn out_start_us(&self) -> i64 {
        self.mixer.out_start_ms * 1000
    }
    pub fn duration_us(&self) -> i64 {
        self.mixer.duration_ms * 1000
    }
    /// Outgoing song time the transition spans, µs: its length, but under a bend; a loop's rounds counted. It may run
    /// past what it hears of the song, and past the song's end.
    pub fn held_us(&self) -> i64 {
        (self.mixer.out_song_ms(self.mixer.duration_ms as f64) * 1000.0).round() as i64
    }
    /// Outgoing audio the transition holds, µs of the song: what it hears of it, a loop's slice once.
    fn hold_us(&self) -> i64 {
        (self.mixer.out_held_ms() * 1000.0).round() as i64
    }
    /// The hold's buffer, µs: what is held, and a mix read once through it runs on over silence after that.
    fn tail_us(&self) -> i64 {
        (self.hold_us() + self.seam_us()).max(self.duration_us())
    }
    /// Held past [`Plan::hold_us`]: a loop with too little before its slice for its seam fades what follows the
    /// slice out instead.
    fn seam_us(&self) -> i64 {
        self.mixer.out_loop.filter(|l| l.at_ms < SEAM_MS).map_or(0, |_| SEAM_MS * 1000)
    }
    fn in_skip_us(&self) -> i64 {
        self.mixer.in_start_ms * 1000
    }
    fn tempo_ratio(&self) -> f32 {
        self.mixer.tempo_ratio as f32
    }
    fn ramp_us(&self) -> i64 {
        self.mixer.tempo_ramp_ms * 1000
    }
    /// The outgoing loop in the hold, in frames at `rate`.
    fn held_loop(&self, rate: u32) -> Option<HeldLoop> {
        let frames = |ms: i64| (ms.max(0) as f64 * rate as f64 / 1000.0).round() as usize;
        self.mixer.out_loop.map(|l| HeldLoop { at: frames(l.at_ms), len: frames(l.ms).max(1), rounds: l.rounds.map(|n| n.max(0) as usize), seam: None })
    }
    /// Outgoing bytes held when entering this transition `late_us` in.
    fn hold_bytes(&self, late_us: i64, out: Format) -> usize {
        let late = late_us.clamp(0, self.duration_us());
        let late_hold = if self.mixer.out_loop.is_some() { 0 } else { (self.mixer.out_song_ms(late as f64 / 1000.0) * 1000.0).round() as i64 };
        out.bytes((self.hold_us() + self.seam_us() - late_hold).max(0))
    }
    fn out_stretching(&self) -> bool {
        self.mixer.bend.is_some() || self.mixer.out_glide.is_some() || !self.mixer.out_rates.is_empty()
    }
    fn stretching(&self) -> bool {
        (self.tempo_ratio() - 1.0).abs() > 1e-4 || self.mixer.in_rates.iter().any(|k| (k.speed - 1.0).abs() > 1e-4) || self.mixer.in_key.is_some()
    }

    /// Once the new song is up, an early end to the old recording
    /// need only shorten its fade. Keep the hit and the decay in time.
    fn shorten_wash_fade(&mut self, end: i64) -> bool {
        if self.mixer.kind != crate::types::TransitionKind::ReverbWash || self.out_stretching() {
            return false;
        }
        let m = &mut self.mixer;
        let Some(room) = &mut m.reverb else { return false };
        if room.fill_break || room.freeze_ms > 0 || m.out_tail.is_some() || m.brake.is_some()
            || end < m.in_fade_end_ms.max(m.in_delay_ms) || end.saturating_sub(m.out_fade_start_ms.max(room.send.start_ms)) < 300
            || end >= m.out_fade_end_ms {
            return false;
        }
        m.out_fade_end_ms = end;
        room.send.end_ms = room.send.end_ms.min(end);
        m.takeover_ms = m.takeover_ms.filter(|&t| t <= end);
        true
    }
}

/// A stream the decoder announces: its song, the queue entry it plays (its sequence number), and a serial
/// new for each stream, so the same song twice in a row (queued twice, repeat one) is two streams. The
/// engine tells streams apart by serial; the song and entry are for the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamId {
    pub song: ItemKey,
    pub seq: u64,
    pub serial: u64,
}

/// A stream's format as the decoder announces it.
#[derive(Debug, Clone, PartialEq)]
pub struct StreamFormat {
    pub id: StreamId,
    pub format: Format,
}

/// A stream's song for logs.
fn song(id: &Option<StreamId>) -> &str {
    id.as_ref().map_or("-", |s| s.song.id.as_str())
}

/// The real output below. Called only from the engine's thread.
pub trait Downstream {
    /// Opens the output at `format`.
    fn configure(&mut self, format: Format);
    /// Offers `data[from..]` at `pts_us`; returns (all taken, bytes taken). A partly taken buffer is
    /// offered again as the same memory with `from` advanced, so an output can check it.
    fn handle_buffer(&mut self, data: &[u8], from: usize, pts_us: i64) -> (bool, usize);
    fn handle_discontinuity(&mut self);
    /// Whether it scales what is offered by [`Downstream::song_gain`] itself, in a sound chain it runs
    /// anyway: the samples are rounded once instead of twice.
    fn applies_gain(&self) -> bool {
        false
    }
    /// The gain still to be applied to what is offered from now on; 1 when it is in the samples.
    fn song_gain(&mut self, _gain: f32) {}
    /// What the stages read of the song offered from now on (in a mix, the incoming song).
    fn song_facts(&mut self, _song: &Arc<SongFacts>) {}
    /// Song frames per output frame from now on (not 1 while the incoming song is stretched), so the
    /// output's clock counts song time.
    fn media_pace(&mut self, _pace: f64) {}
    /// Playback position, µs; `None` before there is one.
    fn position_us(&mut self, source_ended: bool) -> Option<i64>;
}

/// The answer to [`Host::ask_plan`].
// Moved, never kept: boxing the plan would allocate on the engine's thread.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum Planning {
    /// The plan, or `None` for gapless.
    Made(Option<Plan>),
    /// Still being worked out: asked again, it is there once the host has woken the player.
    Working,
}

/// What the engine asks of the platform. Called on the engine's thread; must be quick.
pub trait Host {
    /// The transition out of song `outgoing_id` as queue entry `outgoing_seq` (the same song queued twice
    /// ends twice, each time into what follows it), or `None` for gapless.
    fn plan_for(&mut self, outgoing_id: &ItemKey, outgoing_seq: u64) -> Option<Plan>;
    /// [`Host::plan_for`] without waiting for it. The song plays on meanwhile, whatever is asked, and never runs dry
    /// for a plan that is slow to come.
    fn ask_plan(&mut self, outgoing_id: &ItemKey, outgoing_seq: u64) -> Planning {
        Planning::Made(self.plan_for(outgoing_id, outgoing_seq))
    }
    /// Something plans are made from changed: those worked out before no longer hold.
    fn plans_changed(&mut self) {}
    /// The player's word on the ending of song `outgoing_id` as queue entry `outgoing_seq`: what it is asked for next is
    /// planned with it.
    fn parting(&mut self, _outgoing_id: &ItemKey, _outgoing_seq: u64, _parting: Parting) {}
    /// A step of the ending of the stream with serial `_from`, for a [`Trace`](crate::played::Trace): events, never per buffer.
    fn mix_step(&mut self, _from: u64, _step: Step) {}
    /// Queue entry `outgoing_seq` ends by `plan` (`None`: gapless) and not by the one asked for last, which came too late.
    fn ends_by(&mut self, _outgoing_id: &ItemKey, _outgoing_seq: u64, _plan: Option<&Plan>) {}
    /// `Some(length in ms, 0 if unknown)` if `song_id` still needs analysing; sizes the analyser up front.
    fn wants_analysis(&mut self, song_id: &ItemKey) -> Option<u64>;
    /// The analyser finished `song_id`: `frames` at `rate`, `channels` wide.
    fn analysed(&mut self, song_id: &ItemKey, analyzer: Analyzer, channels: usize, frames: u64, rate: u32);
    /// [`Heard`] started or stopped differing from the player's position, or its mixing flag changed.
    fn heard_changed(&mut self) {}
    fn log(&mut self, _message: &str) {}
    /// Monotonic clock, ms.
    fn now_ms(&self) -> i64;
}

/// What is audible while the reported position runs ahead of it: the stream whose held ending plays and
/// the position in it (song time). The seek bar and title show this.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Heard {
    /// The held stream's serial; `None` whenever the player's position is what is audible.
    pub id: Option<u64>,
    pub us: i64,
    /// [`Host::now_ms`] when `us` was read.
    pub at_ms: i64,
    /// Position in the held song where the next song becomes the louder.
    pub until_us: i64,
    /// A mix is audible now.
    pub mixing: bool,
    /// Where playback lands in the next stream at takeover, and its tempo ratio in the mix.
    pub next_from_us: i64,
    pub next_rate: f32,
    /// The serial of the stream mixed out of (a mix into the stream after it is planned or audible),
    /// and where in it the next stream takes over.
    pub from: Option<u64>,
    pub audible_us: i64,
}

/// What a stream's ending is to be.
// One per engine, inline: boxing the plan would allocate on the audio thread.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, Default)]
enum Ending {
    /// To be asked for: first, or again after the settings, the queue or an analysis changed.
    #[default]
    Ask,
    /// Gapless, as the planner said at this ms; asked again after [`NULL_PLAN_RETRY_MS`].
    Gapless(i64),
    Planned(Plan),
    /// Let play as it is (no runway to hold it): not planned again.
    LetGo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Phase {
    #[default]
    Pass,
    Hold(Hold),
    /// Mixing the incoming song into the first `len` bytes of the tail.
    Mix { len: usize, out: MixOut },
}

/// An ending being held into the tail, waiting for the next song.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Hold {
    /// Bytes held, of at most `limit` (what does not fit is skipped by the plan).
    len: usize,
    limit: usize,
    /// Outgoing audio swallowed, µs; reported as played.
    held_us: i64,
    /// [`Host::now_ms`] when the hold began.
    at_ms: i64,
    /// How far into the transition the hold began, transition time (non-zero after a seek into it).
    late_us: i64,
    before: Before,
}

impl Hold {
    /// The next song mixes into it: something is held, or nothing was to be (begun past what the mix hears).
    fn mixes(&self) -> bool {
        self.len > 0 || self.limit == 0
    }
}

/// What was heard before a hold began.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Before {
    /// Nothing: a seek or a remake started there.
    Nothing,
    /// The held song itself, up to the hold.
    Song,
}

/// How a mix reads the held ending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MixOut {
    /// Once through, `read` bytes in of `end`: silence past what is held.
    Once { read: usize, end: usize },
    /// An outro loop: at output frame `frame` of `frames`, read through `held` (frames).
    Looped { frame: usize, frames: usize, held: HeldLoop },
    /// Under a bend: `read` bytes of the ending in (through `held`, bytes, when looped), at output frame `frame` of
    /// `frames`, through the outgoing stretcher from [`OutGlide::from`].
    Bent { read: usize, frame: usize, frames: usize, held: Option<HeldLoop> },
}

/// A loop in the hold, in bytes or frames: the first `at` play once, the `len` after them `rounds` more times (None:
/// until the mix ends), then what follows them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HeldLoop {
    at: usize,
    len: usize,
    rounds: Option<usize>,
    /// Where its wraps read the engine's seam buffer.
    seam: Option<Seam>,
}

/// The `n` (bytes or frames, as the loop) of a loop's rounds that are read from the seam buffer, next to a wrap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Seam {
    /// The end of a round followed by another: its last `n` crossfaded into the `n` before the slice.
    End(usize),
    /// The start of a round after another: the `n` after the slice crossfaded into its first `n`.
    Start(usize),
}

impl HeldLoop {
    fn scaled(self, k: usize) -> HeldLoop {
        let seam = self.seam.map(|s| match s {
            Seam::End(n) => Seam::End(n * k),
            Seam::Start(n) => Seam::Start(n * k),
        });
        HeldLoop { at: self.at * k, len: self.len * k, seam, ..self }
    }
}

/// Where position `v` of an ending read through is in the hold (its first `len` held), and where that run of it
/// ends.
fn ending_run(v: usize, len: usize, l: Option<HeldLoop>) -> (usize, usize) {
    let Some(l) = l.filter(|l| l.at < len) else { return (v.min(len), len) };
    let lp = l.len.clamp(1, len - l.at);
    let looped = l.rounds.map(|n| (n + 1) * lp);
    if v < l.at {
        (v, l.at)
    } else if looped.is_none_or(|n| v - l.at < n) {
        (l.at + (v - l.at) % lp, l.at + lp)
    } else {
        ((v - looped.unwrap_or(0) + lp).min(len), len)
    }
}

/// The run of the ending at `v` as [`ending_run`] has it, its loop's seam read from `seam` (both in units of `unit`
/// bytes). `tail` is the ending from its byte `from` on.
fn held_run<'a>((tail, from): (&'a [u8], usize), seam: &'a [u8], v: usize, len: usize, l: Option<HeldLoop>, unit: usize) -> &'a [u8] {
    let (at, end) = ending_run(v, len, l);
    // What is at hand of it: a loop's slice is, whole, once it is read.
    let end = (end * unit - from).min(tail.len());
    let raw = &tail[(at * unit - from).min(end)..end];
    let Some(l) = l.filter(|l| l.seam.is_some() && v >= l.at && l.at < len) else { return raw };
    let lp = l.len.clamp(1, len - l.at);
    let (round, off) = ((v - l.at) / lp, (v - l.at) % lp);
    if l.rounds.is_some_and(|r| round > r) {
        return raw;
    }
    match l.seam {
        Some(Seam::End(n)) if l.rounds.is_none_or(|r| round < r) => {
            if off + n >= lp {
                &seam[(off + n - lp) * unit..n * unit]
            } else {
                &raw[..raw.len() - n * unit]
            }
        }
        Some(Seam::Start(n)) if round > 0 && off < n => &seam[off * unit..n * unit],
        _ => raw,
    }
}

/// Where what is left to play of the hold starts once `v` of it has been read: what is still ahead of the loop or
/// after its rounds; a slice already heard round is not played again.
fn left_in_hold(v: usize, len: usize, l: Option<HeldLoop>) -> usize {
    let (at, end) = ending_run(v, len, l);
    match l {
        Some(l) if v >= l.at && at < l.at + l.len => end,
        _ => at,
    }
}

/// How long the outgoing song takes to make up for the speeds its stretcher could not follow while it crossed in, at
/// least and as a rule, ms, and the most its speed is changed for it.
const MAKE_UP_LEAST_MS: f64 = 250.0;
const MAKE_UP_MS: f64 = 1_000.0;
const MAKE_UP_SPEED: f64 = 0.02;

/// Fed to the outgoing stretcher past the end of what was held.
static SILENCE: [u8; 4096] = [0; 4096];

/// Where the outgoing song's glide starts, output frames into the mix, and its schedule
/// ([`ByteStretcher::glide`]).
#[derive(Clone, Copy)]
struct OutGlide {
    from: usize,
    hold: u64,
    ramp: u64,
    to: f64,
    started: bool,
}

/// The incoming song's opening looped: its first `frames` of output are kept as they play, then played again
/// for `left` frames; what came after them waits in the stash. All of it carries song time at `pace`. The `seam`
/// frames after the slice are kept too, and faded out under its start for the repeats.
#[derive(Clone, Copy)]
struct Repeat {
    frames: usize,
    seam: usize,
    pickup: Option<Pickup>,
    captured: usize,
    left: usize,
    pace: f64,
}

/// Frame offsets in the output format. Keep the original in loop_in for
/// the last pass. Only the splice needs scratch, in the usual seam space.
#[derive(Clone, Copy)]
struct Pickup {
    start: usize,
    back: usize,
}

impl Repeat {
    fn seal(&mut self, buf: &mut [u8], out: Format) {
        let fb = out.frame_bytes();
        let (slice, after) = buf.split_at_mut(self.frames * fb);
        let fade = &mut after[..self.seam * fb];
        if let Some(Pickup { start, back }) = self.pickup {
            // Use the donor's continuation for the wrap, then reuse the
            // seam space for the fade from the last bar into the donor.
            let (head, rest) = slice.split_at_mut(self.seam * fb);
            crossfade(&rest[(self.frames - back - self.seam) * fb..], head, out.encoding, fb);
            fade.copy_from_slice(&slice[(start - back) * fb..(start - back + self.seam) * fb]);
            crossfade(&slice[start * fb..], fade, out.encoding, fb);
            // The first pass stopped at the splice until a wrap was certain.
            self.left += self.frames - start;
        } else {
            crossfade(fade, &mut slice[..self.seam * fb], out.encoding, fb);
        }
    }

    /// The last pass reads the unmodified pickup. Earlier passes can
    /// cross either edge of the splice in the middle of a mix block.
    fn borrow_ending(&self, buf: &[u8], pos: usize, dst: &mut [u8], fb: usize, render: &mut Option<PickupRender>) {
        let Some(Pickup { start, back }) = self.pickup else { return };
        let end = pos + dst.len() / fb;
        if self.left <= self.frames || end <= start { return; }
        let at = pos.max(start);
        let plain = (start + self.seam).clamp(at, end);
        let fade = self.frames + (at - start).min(self.seam);
        dst[(at - pos) * fb..(plain - pos) * fb].copy_from_slice(&buf[fade * fb..(fade + plain - at) * fb]);
        dst[(plain - pos) * fb..].copy_from_slice(&buf[(plain - back) * fb..(end - back) * fb]);
        // This block goes to mix_src once. A partial write retries the queue, not this splice.
        if let Some(report) = render {
            let wraps = match *report {
                PickupRender::Borrowed { wraps, .. } => wraps,
                _ => 0,
            };
            *report = if end == self.frames {
                PickupRender::Borrowed { wraps: wraps + 1, partial_frames: 0 }
            } else {
                PickupRender::Borrowed { wraps, partial_frames: end - start }
            };
        }
    }
}

#[derive(Default, Clone, Copy)]
enum Landing {
    #[default]
    None,
    /// Just flushed (seek, jump or remake): `None` before the first buffer, then that buffer's pts.
    Track(Option<i64>),
    Mix(i64),
}
/// A queued piece of output.
struct Chunk {
    /// A partially accepted buffer must never be processed twice.
    guarded: bool,
    data: Vec<u8>,
    pos: usize,
    pts_us: i64,
    resync: bool,
    /// First chunk of a mix: measure the output clock's jump when it is offered ([`TransitionEngine::drain`]).
    measure: bool,
    /// Stream offset of the single song it holds (`None` for a mix), for [`TransitionEngine::rescale`].
    stream_us: Option<i64>,
    /// Song frames per frame ([`Downstream::media_pace`]).
    pace: f64,
    /// The song's gain, still to be applied by the output ([`Downstream::song_gain`]); 1 when the
    /// samples are at it.
    gain: f32,
    /// What the stages read of its song ([`Downstream::song_facts`]).
    song: Arc<SongFacts>,
}

/// Converts an incoming format to the output's.
struct Converter {
    resampler: Resampler,
    from: Format,
    /// The stream it is armed for.
    id: Option<StreamId>,
}

/// The incoming song's stretcher in its own format (the incoming one while converting), and the song frames given it
/// and handed out of it.
struct Stretch {
    s: ByteStretcher,
    format: Format,
    fed: f64,
    handed: f64,
}

/// The engine's own clock for stretched or looped audio, in the incoming song's time.
#[derive(Clone, Copy)]
enum Clock {
    /// Stream time of the first incoming sample (after the skip), nothing stamped yet.
    From(i64),
    /// Where the next output is stamped.
    At(i64),
}

/// The analyser on the stream that arrives.
// Inline: boxing would allocate on the audio thread.
#[allow(clippy::large_enum_variant)]
enum Analysis {
    /// The host is asked at the stream's first buffer.
    Ask,
    /// Not wanted, or a seek broke the stream's continuity.
    Off,
    /// Analysing, `channels` wide at `rate`.
    On { analyzer: Analyzer, channels: usize, rate: u32 },
}

/// Until the output's clock reaches `until_us`, audible = clock - `us`.
#[derive(Clone, Copy)]
struct Shift {
    us: i64,
    until_us: i64,
}

/// Both song clocks at the fader crossover, relative to the start of the mix.
/// The output counts incoming song time, including the silent lead-in.
#[derive(Clone, Copy, Default)]
struct Takeover {
    incoming_us: i64,
    outgoing_us: i64,
}

impl Takeover {
    fn out_at(self, elapsed: i64, pace: f32) -> i64 {
        if elapsed < 0 {
            elapsed
        } else if elapsed < self.incoming_us {
            // Interpolate to the crossover. A tempo bend can move both clocks.
            (elapsed as f64 * self.outgoing_us as f64 / self.incoming_us as f64) as i64
        } else {
            // HeardTracker follows the new song from this point at its own rate.
            self.outgoing_us + ((elapsed - self.incoming_us) as f64 / pace.max(0.01) as f64) as i64
        }
    }
}

/// On a deep output we can start holding B for B → C while A → B is still in the
/// speaker queue. Its clock belongs to the output, independent of the next hold.
struct BufferedMix {
    start_us: i64,
    takeover: Takeover,
    end_us: i64,
    out_us: i64,
    heard: Heard,
    pickup_render: Option<PickupRender>,
    span: Option<MixSpan>,
}

impl BufferedMix {
    fn update(&mut self, at: i64, now_ms: i64) {
        let h = &mut self.heard;
        let elapsed = at - self.start_us;
        h.at_ms = now_ms;
        h.id = h.from;
        h.mixing = elapsed >= 0;
        h.until_us = h.audible_us;
        h.us = self.out_us + self.takeover.out_at(elapsed, h.next_rate);
    }
}

/// A format announced by decode-ahead, armed once its buffers flow.
struct Staged {
    id: Option<StreamId>,
    format: Format,
}

/// The transition state a flush or seek starts afresh.
#[derive(Default)]
struct Flight {
    /// A discontinuity without a mix and nothing flowed since: the next new stream is the one about to
    /// flow (media3 announces a stream with its first buffer, after the discontinuity).
    awaiting_stream: bool,
    phase: Phase,
    /// The ending of stream `plan_for`.
    ending: Ending,
    plan_for: Option<StreamId>,
    /// A plan made before the output has the format it is to play in still needs its buffers.
    prepare_on_audio: bool,
    /// The serial of the last stream whose ending went out, and its plan (`None`: gapless).
    made: Option<(u64, Option<Plan>)>,
    /// Output timestamp the hold began at.
    held_from_us: Option<i64>,
    /// The held stream.
    held_id: Option<StreamId>,
    takeover: Takeover,
    /// The output's clock at the last [`TransitionEngine::position_us`].
    clock_us: Option<i64>,
    /// The output's clock jumps to the incoming song's time when the first mixed chunk is offered.
    shift: Option<Shift>,
    /// Output timestamp the queued mix runs to.
    mixed_end_us: Option<i64>,
    /// The outgoing deck is gone, but the fader or the room can still be releasing.
    release: Option<MixRelease>,
    peaks: Option<PeakGuard>,
    peak_history: Option<peak::History>,
    /// Output timestamp the mix is audible from.
    mix_from_us: Option<i64>,
    skip_left: usize,
    /// The incoming deck's silence before its first sample (`in_delay_ms`) still to mix, bytes of output, and the
    /// song time it is stamped from.
    lead_left: usize,
    lead_at_us: i64,
    resync_next: bool,
    measure_next: bool,
    /// The incoming song stretched, through the mix and its tempo ramp.
    stretch: Option<Stretch>,
    /// The incoming song without its singer, until the singer comes in.
    quiet: Option<Quiet>,
    /// The ending without its singer, from where it goes over to that; None within where it plays as it is.
    parted: Option<Option<Quiet>>,
    /// The song (its serial) whose ending was held without its singer and is let go unmixed, and where the singer went, ms.
    sing_again: Option<(u64, i64)>,
    /// Where stretched or looped incoming audio is stamped.
    clock: Option<Clock>,
    /// The incoming opening looped.
    repeat: Option<Repeat>,
    /// Requested by the trace at mix entry, handed back when this ending is over.
    pickup_render: Option<PickupRender>,
    /// The outgoing song's glide under a bend.
    out_glide: Option<OutGlide>,
    /// The outgoing song, where it is read as it is mixed.
    deck: Option<Deck>,
    /// The bytes of the ending the tail has: from the first on without a deck, a window that moves on with one.
    tail_from: usize,
    tail_to: usize,
    seam_baked: bool,
    /// What a plan goes by changed while a mix was made: the one out of the song it brought in is asked for again.
    ask_again: bool,
    /// Built with the plan, used when the next track begins, with the pitch setting and format it was built for (in
    /// `prepare`).
    pending_stretch: Option<(ByteStretcher, bool, Format)>,
    /// The stream the mix is consuming; `None` while mixing until it is announced (after the boundary, as media3 does).
    mix_source_id: Option<StreamId>,
}

/// Incoming PCM after stretching and conversion, kept until the drum separator has seen the
/// next few hops. Its first frame is still owed to the mixer, even if the song ends here.
#[derive(Default)]
struct DrumInput {
    data: Vec<u8>,
    first_us: i64,
    /// Song frames per frame of `data`, in runs of bytes: a glide changes it many times in what is kept.
    paces: VecDeque<(usize, f64)>,
}

/// Runs of [`DrumInput::paces`] kept: past it the last ones blend.
const PACES: usize = 256;

impl DrumInput {
    fn push(&mut self, src: &[u8], pace: f64) {
        self.data.extend_from_slice(src);
        let full = self.paces.len() >= PACES;
        match self.paces.back_mut() {
            Some((n, p)) if full || *p == pace => {
                *p += (pace - *p) * src.len() as f64 / (*n + src.len()).max(1) as f64;
                *n += src.len();
            }
            _ => self.paces.push_back((src.len(), pace)),
        }
    }

    /// The pace of the first `bytes`, whose runs are let go of.
    fn pace_of(&mut self, bytes: usize) -> f64 {
        let (mut left, mut song) = (bytes, 0.0);
        while let Some((n, pace)) = self.paces.front_mut().filter(|_| left > 0) {
            let k = left.min(*n);
            song += k as f64 * *pace;
            left -= k;
            *n -= k;
            if *n == 0 {
                self.paces.pop_front();
            }
        }
        if bytes > left { song / (bytes - left) as f64 } else { 1.0 }
    }

    fn clear(&mut self) {
        self.data.clear();
        self.paces.clear();
    }
}

pub struct TransitionEngine {
    /// The output format; `None` before the first stream.
    out: Option<Format>,
    /// The incoming stretcher's schedule as the mix starts, sized once so building it allocates nothing.
    knots: Vec<(u64, f64)>,
    /// The outgoing stretcher's, under the plan's `out_rates`; empty for none.
    out_knots: Vec<(u64, f64)>,
    /// Applied to the output once what is queued has drained.
    pending_format: Option<Format>,

    /// The stream of the last configure (may be decode-ahead).
    current_id: Option<StreamId>,
    /// The stream flowing now, from the last discontinuity; never from decode-ahead.
    playing_id: Option<StreamId>,
    /// Flushed and nothing has flowed since: the next configure is the stream about to play.
    fresh: bool,
    /// Flushed and no buffer has passed since: the next one is where a seek or a remake landed.
    landing: Landing,
    offset_us: i64,
    /// What a flush drops.
    flight: Flight,

    /// The buffers of a mix are made ([`TransitionEngine::prepare`]) and not let go of yet.
    prepared: bool,
    /// The song flowing can go on a deck for the mix out of it.
    decks: bool,
    /// The ending held, or the part of it at hand ([`Flight::tail_from`]).
    tail: Vec<u8>,
    /// The held stream's stream offset.
    held_offset_us: i64,
    held_gain: f32,
    /// The last position reported; never goes backwards. `i64::MIN` before any.
    reported: i64,
    /// Song frames per frame of the stretcher's last output.
    stretch_pace: f64,

    /// The mixer with the rate and channel count it was built for.
    mixer: Option<(Mixer, u32, usize)>,
    drum_input: DrumInput,
    /// The next song's opening without its singer, for the mix into it ([`TransitionEngine::set_unsung`]).
    unsung: Option<Arc<Passage>>,
    /// The ending of the song flowing without its singer ([`TransitionEngine::set_ending`]). Kept through a seek.
    ending: Option<Arc<Passage>>,
    loop_buf: Vec<u8>,
    /// The outgoing loop's seam ([`Seam`]).
    seam: Vec<u8>,
    /// The outgoing song's stretcher for a bend, with the pitch setting and format it was built for (in `prepare`).
    out_stretch: Option<(ByteStretcher, bool, Format)>,
    /// The incoming loop's slice, and the incoming audio after it waiting for the repeats.
    loop_in: Vec<u8>,
    stash: Vec<u8>,
    /// Original block starts and speeds in the undecided part of the first
    /// pass. The peak guard needs 32 future frames before releasing a block,
    /// so coalescing short reads here could hold back more than usual.
    pickup_blocks: VecDeque<(usize, f64)>,

    /// The streaming analyser on the stream of `current_id`.
    analysis: Analysis,

    converter: Option<Converter>,
    tables: Tables,
    staged: VecDeque<Staged>,
    /// Keep the latched output format. False while the output is bit-perfect: streams pass native.
    pub lock_rate: bool,
    /// Reopen the output at the format of a stream that nothing is mixed into instead of converting it.
    /// Off in a bare engine; the player turns it on.
    pub follow_rate: bool,

    /// Gain of the song whose buffers arrive now (ReplayGain); see [`TransitionEngine::set_gain`].
    gain: f32,
    /// What the stages read of the song whose buffers arrive now, and of the held one.
    song: Arc<SongFacts>,
    held_song: Arc<SongFacts>,
    dither: crate::dither::Dither,

    queue: VecDeque<Chunk>,
    pool: Vec<Vec<u8>>,

    heard: Heard,
    buffered: VecDeque<BufferedMix>,
    /// Where the plans come from.
    pub plans: Plans,
}

/// Where a transition's plan comes from: the host's planner, or a leader's word (a jam guest listening
/// along plays the transitions its host planned: (outgoing song, plan); a song it has no word for yet
/// ends gapless until it has).
#[derive(Debug, Clone, Default, PartialEq)]
pub enum Plans {
    #[default]
    Own,
    Led(Option<(ItemKey, Box<Plan>)>),
}

impl Plans {
    /// The plan out of song `outgoing_id` as queue entry `outgoing_seq`; a leader's word names the song.
    pub fn ask<H: Host>(&self, host: &mut H, outgoing_id: &ItemKey, outgoing_seq: u64) -> Planning {
        match self {
            Plans::Own => match host.ask_plan(outgoing_id, outgoing_seq) {
                Planning::Made(plan) => Planning::Made(plan.filter(|p| p.mixer.valid_pickup())),
                Planning::Working => Planning::Working,
            },
            Plans::Led(p) => Planning::Made(p.as_ref().filter(|(id, _)| id == outgoing_id).map(|(_, p)| (**p).clone()).filter(|p| p.mixer.valid_pickup())),
        }
    }

    /// The same with `ending` at hand: one that needs another, which is not there any more or of another mix, is asked for
    /// again without.
    fn with_ending<H: Host>(&self, host: &mut H, id: &ItemKey, seq: u64, ending: Option<&Passage>) -> Planning {
        let Planning::Made(plan) = self.ask(host, id, seq) else { return Planning::Working };
        let needs = plan.as_ref().and_then(|p| Spans::ending(&p.mixer));
        if matches!(self, Plans::Led(_)) || needs.is_none_or(|s| ending.is_some_and(|e| e.serves(&s))) {
            return Planning::Made(plan);
        }
        host.parting(id, seq, Parting::Open);
        self.ask(host, id, seq)
    }
}

impl Default for TransitionEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl TransitionEngine {
    pub fn new() -> Self {
        TransitionEngine {
            out: None,
            knots: Vec::with_capacity(crate::automix::stretch::MAX_KNOTS + 1),
            out_knots: Vec::with_capacity(crate::automix::stretch::MAX_KNOTS + 1),
            pending_format: None,
            current_id: None,
            playing_id: None,
            fresh: false,
            landing: Landing::None,
            offset_us: 0,
            flight: Flight::default(),
            prepared: false,
            decks: false,
            tail: Vec::new(),
            held_offset_us: 0,
            held_gain: 1.0,
            reported: i64::MIN,
            stretch_pace: 1.0,
            mixer: None,
            drum_input: DrumInput::default(),
            unsung: None,
            ending: None,
            loop_buf: Vec::new(),
            seam: Vec::new(),
            out_stretch: None,
            loop_in: Vec::new(),
            stash: Vec::new(),
            pickup_blocks: VecDeque::new(),
            analysis: Analysis::Ask,
            converter: None,
            tables: Tables::default(),
            staged: VecDeque::new(),
            lock_rate: true,
            follow_rate: false,
            gain: 1.0,
            song: no_facts(),
            held_song: no_facts(),
            dither: crate::dither::Dither::new(),
            queue: VecDeque::new(),
            pool: Vec::new(),
            heard: Heard { until_us: i64::MAX, audible_us: i64::MAX, next_rate: 1.0, ..Default::default() },
            buffered: VecDeque::new(),
            plans: Plans::Own,
        }
    }

    pub fn heard(&self) -> &Heard {
        self.buffered.front().map_or(&self.heard, |mix| &mix.heard)
    }

    /// After a jump, ask for the new stream's ending as soon as its queue window is known.
    pub(crate) fn plan_opening<H: Host>(&mut self, host: &mut H, stream: StreamId) {
        self.playing_id = Some(stream);
        self.refresh_plan(host, None);
    }

    /// Asks for the playing track's plan again now (e.g. a new analysis arrived), so that the mix out
    /// shown ([`Self::mix_out`]) is the new answer at once rather than none until the next buffer. A held
    /// ending keeps its plan, and one let go stays let go. So does one read to `read_us`, past where the new mix begins, if
    /// the mix it had can still be played whole: joined in its middle the new one would come in out of nowhere.
    /// While the new plan is worked out the song keeps the one it had, if that is into `next`.
    pub fn replan<H: Host>(&mut self, host: &mut H, read_us: i64, next: Option<&ItemKey>) {
        if matches!(self.flight.ending, Ending::LetGo) {
            return;
        }
        if self.flight.phase != Phase::Pass {
            // The buffers are the mix's at hand: asked once it is made.
            self.flight.ask_again = matches!(self.flight.phase, Phase::Mix { .. });
            return;
        }
        let same = self.flight.plan_for == self.playing_id;
        let Some(id) = &self.playing_id else { return };
        let answer = self.plans.with_ending(host, &id.song, id.seq, self.ending.as_deref());
        let working = answer == Planning::Working;
        if working && same && self.plan().is_some_and(|p| Some(&p.incoming_id) == next) {
            return;
        }
        let had = std::mem::replace(&mut self.flight.ending, Ending::Ask);
        self.take_plan(host, Some(read_us), answer);
        let (Ending::Planned(mut had), Ending::Planned(new), Plans::Own) = (had, &self.flight.ending, &self.plans) else { return };
        let late = read_us - new.out_start_us() > LATE_PLAN_US;
        if !same || !late || had.incoming_id != new.incoming_id || had.out_start_us() < read_us {
            return;
        }
        // Shown once the analyses that would have made the new one are here.
        had.awaits_analysis = new.awaits_analysis;
        if !self.flight.prepare_on_audio {
            self.prepare(&had);
        }
        if let Some(id) = &self.flight.plan_for {
            host.ends_by(&id.song, id.seq, Some(&had));
            host.mix_step(id.serial, Step::Kept(&had));
        }
        self.flight.ending = Ending::Planned(had);
    }

    /// The plan for the ending of stream `plan_for`.
    fn plan(&self) -> Option<&Plan> {
        match &self.flight.ending {
            Ending::Planned(p) => Some(p),
            _ => None,
        }
    }

    /// The mix the song flowing is to end in, None within for no mix; None while that is not known.
    pub(crate) fn mix_ahead(&self) -> Option<Option<&Plan>> {
        match &self.flight.ending {
            Ending::Ask => None,
            Ending::Planned(p) if p.awaits_analysis => None,
            Ending::Planned(p) => Some(Some(p)),
            Ending::Gapless(_) | Ending::LetGo => Some(None),
        }
    }

    /// The song flowing and the plan out of it while its ending can still become another one.
    pub(crate) fn plan_open(&self) -> Option<(&StreamId, &Plan)> {
        self.flight.plan_for.as_ref().zip(self.plan()).filter(|_| self.flight.phase == Phase::Pass)
    }

    /// The song [`TransitionEngine::mix_ahead`] is out of.
    pub(crate) fn planned_out_of(&self) -> Option<&StreamId> {
        self.flight.plan_for.as_ref()
    }

    /// The ending of the song flowing without its singer, once there is one.
    pub(crate) fn set_ending(&mut self, passage: Option<Arc<Passage>>) {
        self.ending = passage;
    }

    /// An ending without its singer goes out alone: the song's serial, and from which ms on it is to be read again.
    pub(crate) fn sing_again(&mut self) -> Option<(u64, i64)> {
        self.flight.sing_again.take()
    }

    /// The ending of the song announced plays as it is, held for no mix.
    pub(crate) fn let_go(&mut self) {
        self.flight.ending = Ending::LetGo;
        self.flight.plan_for = self.playing_id.clone();
    }

    /// The plan out of song `id` as queue entry `seq`, as the ending at hand allows it.
    pub(crate) fn plan_out_of<H: Host>(&mut self, host: &mut H, id: &ItemKey, seq: u64) -> Planning {
        self.plans.with_ending(host, id, seq, self.ending.as_deref())
    }

    /// The opening of the song whose stream begins next, without its singer: told before
    /// [`TransitionEngine::handle_discontinuity`], which mixes it in where the plan has the singer wait.
    pub(crate) fn set_unsung(&mut self, passage: Option<Arc<Passage>>) {
        self.unsung = passage;
    }

    /// Wait for analysis while the ending is tentative. Once mixed into the output, even
    /// a fallback has a real span to show before its first sample reaches the listener.
    pub fn mix_out(&self, serial: u64) -> Option<MixSpan> {
        if let Some(mix) = self.buffered.iter().find(|mix| mix.heard.from == Some(serial)) {
            return mix.span;
        }
        let plan = self.ends_by(serial)??;
        let mixed = self.flight.made.as_ref().is_some_and(|(s, _)| *s == serial);
        Self::span_of(plan).filter(|_| mixed || (!plan.awaits_analysis && plan.parted.is_none()))
    }

    fn span_of(plan: &Plan) -> Option<MixSpan> {
        (plan.duration_us() > 0).then_some(MixSpan { start_ms: plan.mixer.out_start_ms, length_ms: plan.held_us() / 1000 })
    }

    /// The ending of stream `serial` stays as it was made, though the analyses it was made without are here.
    pub(crate) fn settle(&mut self, serial: u64) {
        if self.flight.plan_for.as_ref().is_some_and(|p| p.serial == serial) {
            if let Ending::Planned(p) = &mut self.flight.ending {
                p.awaits_analysis = false;
            }
        } else if let Some((_, Some(p))) = self.flight.made.as_mut().filter(|(m, _)| *m == serial) {
            p.awaits_analysis = false;
        }
    }

    /// The plan stream `serial` ends by or is to end by (inner `None`: gapless); `None` for a stream not at hand.
    pub(crate) fn ends_by(&self, serial: u64) -> Option<Option<&Plan>> {
        match self.flight.plan_for.as_ref() {
            Some(p) if p.serial == serial => Some(self.plan()),
            _ => self.flight.made.as_ref().filter(|(m, _)| *m == serial).map(|(_, p)| p.as_ref()),
        }
    }

    /// How the ending of stream `serial` was made: `Some(plan)` once its hold began or its last buffer
    /// went out (inner `None`: gapless); `None` while its ending is still to come.
    pub fn made(&self, serial: u64) -> Option<Option<&Plan>> {
        if self.holding() && self.flight.plan_for.as_ref().is_some_and(|p| p.serial == serial) {
            return Some(self.plan());
        }
        self.flight.made.as_ref().filter(|(m, _)| *m == serial).map(|(_, p)| p.as_ref())
    }

    /// The playing song's ending is held, waiting for the next song.
    pub fn holding(&self) -> bool {
        matches!(self.flight.phase, Phase::Hold(_))
    }

    /// Outgoing audio swallowed into the hold, µs.
    pub(crate) fn held_us(&self) -> i64 {
        match self.flight.phase {
            Phase::Hold(h) => h.held_us,
            _ => 0,
        }
    }

    /// State summary for diagnostics.
    pub fn words(&self) -> String {
        let phase = match self.flight.phase {
            Phase::Pass => "passing",
            Phase::Hold(_) => "holding an ending",
            Phase::Mix { .. } => "mixing",
        };
        let mut w = format!("{phase}, flowing {}, arriving {}", song(&self.playing_id), song(&self.current_id));
        if let Some(p) = self.plan() {
            w.push_str(&format!(", plan {} -> {} from {} ms for {} ms", song(&self.flight.plan_for), p.incoming_id, p.out_start_us() / 1000, p.duration_us() / 1000));
        }
        if let Phase::Hold(h) = self.flight.phase {
            w.push_str(&format!(", held {} of {} of {} ({} ms)", h.len, h.limit, song(&self.flight.held_id), h.held_us / 1000));
        }
        if self.flight.deck.is_some() {
            w.push_str(&format!(", the old song on its deck with {} bytes at hand", self.flight.tail_to - self.flight.tail_from));
        }
        if self.fresh {
            w.push_str(", fresh");
        }
        let queued: usize = self.queue.iter().map(|c| c.data.len() - c.pos).sum();
        w.push_str(&format!(", {} chunks ({queued} bytes) for the output", self.queue.len()));
        w
    }

    // ---- configuration ----

    /// The player announces the stream whose buffers come next.
    pub fn configure<D: Downstream, H: Host>(&mut self, down: &mut D, host: &mut H, stream: StreamFormat) {
        let StreamFormat { id: sid, format: f } = stream;
        let id = Some(sid.clone());
        host.log(&format!("sink: {} {} Hz x{} {:?}", song(&id), f.rate, f.channels, f.encoding));
        // After a flush, or after a boundary nothing has flowed across yet, the announced stream is the
        // one about to flow: it must be armed now (staged, it would never be armed and play unconverted at
        // the wrong rate).
        let new_stream = id != self.current_id;
        let awaited = self.flight.awaiting_stream && new_stream;
        let for_current = !new_stream || self.fresh || awaited;
        if self.fresh || awaited {
            self.fresh = false;
            self.flight.awaiting_stream = false;
            self.playing_id = id.clone();
        }
        if new_stream {
            self.on_new_stream(host, sid);
            if matches!(self.flight.phase, Phase::Mix { .. }) && self.flight.mix_source_id.is_none() {
                self.flight.mix_source_id = id.clone();
                if let Some((from, into)) = self.flight.held_id.as_ref().zip(id.as_ref()) {
                    host.mix_step(from.serial, Step::Into(into));
                }
            }
        }
        if !self.lock_rate {
            // Bit-perfect: the output follows the native format.
            self.converter = None;
            if self.out != Some(f) {
                self.abandon_transition(host, Unmixed::Format);
                self.pending_format = Some(f);
            }
            return;
        }
        let Some(out) = self.out else {
            self.apply(down, f);
            host.log(&format!("sink pins {} Hz x{} for the queue", f.rate, f.channels));
            return;
        };
        if self.flight.phase != Phase::Pass || !for_current {
            // Decode-ahead: never interrupts a mix; armed once its buffers flow.
            self.staged.push_back(Staged { id, format: f });
        } else if f == out {
            // Already the output's format: never reconfigure the output for it.
            self.converter = None;
        } else if let Some(c) = self.converter.as_mut().filter(|c| c.from == f) {
            c.id = id;
        } else if self.follow_rate {
            self.follow(host, f);
        } else if !self.arm_conversion(host, id, f) {
            self.abandon_transition(host, Unmixed::Format);
            self.pending_format = Some(f);
        }
    }

    /// Converts stream `id` (format `src`) to the output format. Drops a stretcher built in `prepare`,
    /// since the stretcher now works in `src`.
    fn arm_conversion<H: Host>(&mut self, host: &mut H, id: Option<StreamId>, src: Format) -> bool {
        let Some(out) = self.out else { return false };
        self.converter = Resampler::new(&mut self.tables, src.rate as i32, src.channels as i32, out.rate as i32, out.channels as i32).map(|resampler| Converter { resampler, from: src, id });
        if self.converter.is_none() {
            return false;
        }
        self.flight.pending_stretch = None;
        host.log(&format!("converting {} Hz x{} -> {} Hz x{}", src.rate, src.channels, out.rate, out.channels));
        true
    }

    fn converting(&self) -> bool {
        self.converter.is_some()
    }

    /// The format buffers arrive in: the converter's input, else the output's.
    fn native(&self, out: Format) -> Format {
        self.converter.as_ref().map_or(out, |c| c.from)
    }

    /// Reopens the output at `f` once the queue has drained, instead of converting.
    fn follow<H: Host>(&mut self, host: &mut H, f: Format) {
        self.converter = None;
        self.pending_format = Some(f);
        host.log(&format!("sink follows {} Hz x{}: nothing overlaps, so the output opens again rather than convert", f.rate, f.channels));
    }

    /// Arms the staged format of `id` now that its buffers flow; other staged formats wait. `gapless`:
    /// nothing is mixed into it, so the output may follow its rate.
    fn arm_staged_for<H: Host>(&mut self, host: &mut H, id: Option<StreamId>, gapless: bool) {
        let mut found: Option<Staged> = None;
        let mut keep = VecDeque::new();
        while let Some(s) = self.staged.pop_front() {
            if s.id == id || (id.is_none() && found.is_none()) {
                found = Some(s);
            } else {
                keep.push_back(s);
            }
        }
        self.staged = keep;
        let Some(Staged { format: f, .. }) = found else { return };
        if Some(f) == self.out {
            if self.converter.as_ref().is_some_and(|c| c.id.is_some()) {
                self.converter = None;
            }
            return;
        }
        // Re-arming would lose the filter history and click: a gapless successor carries on with it.
        if let Some(c) = self.converter.as_mut().filter(|c| c.from == f && (c.id == id || gapless)) {
            c.id = id;
            return;
        }
        if gapless && self.follow_rate {
            self.follow(host, f);
            return;
        }
        if !self.arm_conversion(host, id, f) {
            self.abandon_transition(host, Unmixed::Format);
            self.pending_format = Some(f);
        }
    }

    fn apply<D: Downstream>(&mut self, down: &mut D, f: Format) {
        self.flight.peak_history = None;
        self.out = Some(f);
        down.configure(f);
    }

    pub fn set_output_stream_offset_us(&mut self, offset_us: i64) {
        self.offset_us = offset_us;
    }

    /// Sets the gain (ReplayGain) of the song whose buffers come next, from its first sample. Applied per
    /// song before holding or mixing, so each side of a mix keeps its own level; the analyser gets the
    /// unscaled audio. Above 1 only float samples are boosted (16-bit would clip here).
    pub fn set_gain(&mut self, gain: f32) {
        self.gain = if gain.is_finite() { gain.clamp(0.0, MAX_GAIN) } else { 1.0 };
    }

    /// What the stages read of the song whose buffers come next, from its first sample.
    pub fn set_song(&mut self, song: Arc<SongFacts>) {
        self.song = song;
    }

    /// What is queued of the song `was` tells of is told of by `now` (its prepared data came).
    pub fn retell(&mut self, was: &Arc<SongFacts>, now: &Arc<SongFacts>) {
        for c in self.queue.iter_mut().filter(|c| Arc::ptr_eq(&c.song, was)) {
            c.song = now.clone();
        }
        for s in [&mut self.song, &mut self.held_song] {
            if Arc::ptr_eq(s, was) {
                *s = now.clone();
            }
        }
    }

    /// Scales by `ratio` everything still queued or held of the song at `stream_offset_us` (settings
    /// changed), including the untaken rest of a partly taken chunk. Mixed chunks are left alone.
    /// Allocates nothing.
    pub fn rescale(&mut self, stream_offset_us: i64, ratio: f32) {
        let Some(out) = self.out else { return };
        if !ratio.is_finite() || ratio < 0.0 || ratio == 1.0 {
            return;
        }
        for c in self.queue.iter_mut().filter(|c| c.stream_us == Some(stream_offset_us)) {
            if c.gain != 1.0 {
                c.gain *= ratio;
            } else {
                crate::pcm::scale(&mut c.data[c.pos..], out.encoding, ratio);
            }
        }
        if self.offset_us == stream_offset_us && !self.drum_input.data.is_empty() {
            crate::pcm::scale(&mut self.drum_input.data, out.encoding, ratio);
            if let Some((m, ..)) = &mut self.mixer {
                m.rescale_lookahead(ratio);
            }
        }
        let held = match self.flight.phase {
            Phase::Hold(h) => h.len,
            Phase::Mix { len, .. } => len,
            Phase::Pass => 0,
        };
        if held > 0 && self.held_offset_us == stream_offset_us {
            self.held_gain *= ratio;
            // All of it: a looped hold is read again, and so is the seam baked from it as the mix began.
            let at_hand = self.flight.tail_to - self.flight.tail_from;
            crate::pcm::scale(&mut self.tail[..at_hand], out.encoding, ratio);
            if let Some(deck) = &mut self.flight.deck {
                deck.rescale(ratio);
            }
            if matches!(self.flight.phase, Phase::Mix { .. }) {
                crate::pcm::scale(&mut self.seam, out.encoding, ratio);
            }
        }
    }

    // ---- the audio path ----

    /// One decoded buffer at `pts_us`. Returns (all taken, bytes taken); the rest is offered again.
    pub fn handle_buffer<D: Downstream, H: Host>(&mut self, down: &mut D, host: &mut H, buffer: &[u8], pts_us: i64) -> (bool, usize) {
        self.fresh = false;
        self.flight.awaiting_stream = false;
        if let Some(f) = self.pending_format.take() {
            if !self.drain(down) {
                self.pending_format = Some(f);
                return (false, 0);
            }
            self.apply(down, f);
        }
        let Some(out) = self.out else { return down.handle_buffer(buffer, 0, pts_us) };
        if !self.drain(down) {
            return (false, 0);
        }
        let native = self.native(out);
        let gain = if native.encoding == crate::pcm::Encoding::Float { self.gain } else { self.gain.min(1.0) };
        // Passed straight on, the output's sound chain applies the gain as it runs.
        // Apply the song gain here if the mixer still needs it before the output chain.
        let releasing = self.flight.release.as_ref().is_some_and(|r| r.needs_song_gain(out));
        let unsung = self.goes_unsung(pts_us, buffer.len(), native);
        let chained = gain != 1.0 && !unsung && !releasing && self.flight.phase == Phase::Pass && self.flight.stretch.is_none() && !self.converting() && down.applies_gain();
        let scaled = (unsung || gain != 1.0 && !chained).then(|| {
            let mut b = self.copy_of(buffer);
            if gain != 1.0 {
                crate::pcm::scale_dithered(&mut b, native.encoding, gain, native.channels, &mut self.dither);
            }
            if let Some(Some(q)) = self.flight.parted.as_ref().filter(|_| unsung) {
                q.apply(&mut b, pts_us - self.offset_us, gain, native.encoding);
            }
            b
        });
        let taken = self.route(down, host, buffer, scaled.as_deref().unwrap_or(buffer), pts_us, out, native, if chained { gain } else { 1.0 });
        if let Some(b) = scaled {
            self.recycle(b);
        }
        taken
    }

    /// Whether any of the `bytes` at `pts_us` are the ending without its singer. Settled at the first of them: they do not go
    /// in the middle of a line.
    fn goes_unsung(&mut self, pts_us: i64, bytes: usize, native: Format) -> bool {
        if matches!(self.flight.phase, Phase::Mix { .. }) {
            return false;
        }
        let (us, frames) = (pts_us - self.offset_us, bytes / native.frame_bytes());
        if self.flight.parted.is_none() {
            self.flight.parted = self.parts_by(us + native.us(bytes), native);
            if self.flight.parted.is_none() {
                return false;
            }
        }
        let let_go = matches!(self.flight.ending, Ending::LetGo);
        self.flight.parted.as_mut().and_then(Option::as_mut).is_some_and(|q| {
            if let_go {
                // Played on after all: the next song never came.
                q.let_back(us, native.rate);
            }
            q.touches(us, frames, native.rate)
        })
    }

    /// [`Flight::parted`] of the song flowing if it begins to go without its singer by `us`; `None` while it does not.
    fn parts_by(&self, us: i64, native: Format) -> Option<Option<Quiet>> {
        let of = self.flight.plan_for.as_ref().filter(|id| self.playing_id.as_ref() == Some(id)).and(self.plan());
        let spans = of.and_then(|p| Spans::ending(&p.mixer)).filter(|s| s.begin_by(us))?;
        Some(self.ending.clone().and_then(|e| Quiet::new(e, Some(spans), native.rate, native.channels)).map(Quiet::for_good))
    }

    /// Routes a buffer by phase. `raw` is unscaled (for the analyser), `buffer` is at the song's gain
    /// but for `gain`, which the output applies when it is passed on.
    #[allow(clippy::too_many_arguments)]
    fn route<D: Downstream, H: Host>(&mut self, down: &mut D, host: &mut H, raw: &[u8], buffer: &[u8], pts_us: i64, out: Format, native: Format, gain: f32) -> (bool, usize) {
        // The incoming loop's repeats, and its silence before it starts, go out before more of the song is taken.
        if !self.replay(down, host, out) || (matches!(self.flight.phase, Phase::Mix { .. }) && !self.lead(down, host, out)) {
            return (false, 0);
        }
        // A bare engine can also be fed outside the player's turn budget.
        if self.pickup_blocks.len() == crate::pipeline::BUFFERS_PER_TURN && !self.finish_pickup(down, host, PickupFallback::TurnLimit) {
            return (false, 0);
        }
        self.feed_analysis(host, raw, native);
        match self.flight.phase {
            Phase::Pass => {
                if self.flight.stretch.is_some() {
                    if !self.reaches_ending(host, pts_us, native.us(buffer.len())) {
                        self.stretch_out(host, buffer, pts_us);
                        self.drain(down);
                        return (true, buffer.len());
                    }
                    // Its ending is held at its own speed.
                    self.end_stretch(host);
                }
                let converted = if self.converting() {
                    match self.converted(host, buffer) {
                        Some(b) => Some(b),
                        None => {
                            self.drain(down);
                            return (true, buffer.len());
                        }
                    }
                } else {
                    None
                };
                let result = self.pass_or_hold(down, host, converted.as_deref().unwrap_or(buffer), buffer.len(), pts_us, out, gain);
                if let Some(b) = converted {
                    self.recycle(b);
                }
                if let Some(r) = result {
                    return r;
                }
            }
            Phase::Hold(_) => {
                if self.converting() {
                    if let Some(b) = self.converted(host, buffer) {
                        self.hold(&b, out);
                        self.recycle(b);
                    }
                } else {
                    self.hold(buffer, out);
                }
            }
            Phase::Mix { .. } => {
                self.mix(host, buffer, pts_us, out);
                self.replay(down, host, out);
            }
        }
        self.drain(down);
        (true, buffer.len())
    }

    /// Passes `buf` (already converted) through, or at the plan's start passes the head and holds the
    /// rest. `Some` is the result to return now; `None` means it was taken whole. `gain`: still to be
    /// applied, by the output or, to what is held, here.
    #[allow(clippy::too_many_arguments)]
    fn pass_or_hold<D: Downstream, H: Host>(&mut self, down: &mut D, host: &mut H, buf: &[u8], whole: usize, pts_us: i64, out: Format, gain: f32) -> Option<(bool, usize)> {
        if self.playing_id.is_none() {
            self.playing_id = self.current_id.clone();
        }
        let landing = self.landing;
        if matches!(landing, Landing::Track(None)) {
            self.landing = Landing::Track(Some(pts_us));
        }
        let landed_here = matches!(landing, Landing::Track(None) | Landing::Mix(_));
        let mix_phase = match landing {
            Landing::Mix(us) => Some(us),
            _ => None,
        };
        let track_pos = pts_us - self.offset_us;
        let mut p = self.refresh_plan(host, Some(track_pos));
        if p.is_none() && self.playing_id != self.current_id {
            // A stale playing id (rapid skips): trust the decoder's id; costs one replan.
            self.playing_id = self.current_id.clone();
            p = self.refresh_plan(host, Some(track_pos));
        }
        let fb = out.frame_bytes();
        let frames = (buf.len() / fb) as i64;
        let start_of = |p: Option<(i64, i64)>| p.map_or(i64::MAX, |(start_us, _)| {
            let frames = (start_us - track_pos) * out.rate as i64 ;
            (frames + if frames >= 0 { 500_000 } else { -500_000 }) / 1_000_000
        });
        let start_frame = start_of(p);
        if let Some(id) = self.flight.plan_for.as_ref().filter(|_| start_frame < frames && self.plan().is_some_and(|p| p.parted.is_some())) {
            // It begins before the player had its say (read anew right there): this is the mix, for whoever asks. It is
            // the plan a refusal gives, so nobody is asked and the mix does not wait.
            host.parting(&id.song, id.seq, Parting::Refused);
            if let Ending::Planned(plan) = &mut self.flight.ending {
                plan.parted = None;
                host.ends_by(&id.song, id.seq, Some(plan));
            }
        }
        // Past the start but inside the transition (a seek): hold what is left. At or past its end: nothing to hold.
        let skip_transition = p.is_some_and(|(_, duration_us)| start_frame <= -duration_us * out.rate as i64 / 1_000_000);
        // Arm the reconstruction filter near the boundary. Record only
        // accepted frames in pass and drain since pending gain can change.
        if start_frame >= frames + peak::HALF as i64 || skip_transition || !self.plan().is_some_and(|p| p.guard_peaks(out)) {
            self.flight.peak_history = None;
        } else if start_frame > 0 {
            self.flight.peak_history.get_or_insert_with(Default::default);
        }
        if start_frame >= frames || skip_transition {
            if matches!(landing, Landing::Mix(_)) || matches!(self.landing, Landing::Track(Some(at)) if pts_us - at >= DRY_US) {
                self.landing = Landing::None;
            }
            return Some(self.pass(down, buf, whole, pts_us, gain));
        }
        self.landing = Landing::None;
        let late = start_frame < 0;
        // A leader's plan come after the music here passed its start: not mixed from somewhere in it; the
        // leader's change of song is followed instead. Landed in it (started there), what is left mixes,
        // as there.
        if late && !landed_here && matches!(self.plans, Plans::Led(_)) {
            host.log(&format!("transition: the leader's plan came {} ms after its start: not mixed", -start_frame * 1000 / out.rate as i64));
            self.let_play(host, Unmixed::LeaderLate);
            return Some(self.pass(down, buf, whole, pts_us, gain));
        }
        // How far past the start the song is, its own time.
        let late_song_us = if late { -start_frame * 1_000_000 / out.rate as i64 } else { 0 };
        // Played from inside, the transition keeps both decks at one speed: the loops and the bend are for one
        // played whole. Landed in it, the song was opened at its start and its loop plays on as there.
        if let (true, Ending::Planned(p)) = (mix_phase.unwrap_or(late_song_us) > 0, &mut self.flight.ending) {
            p.mixer.unbend();
            p.mixer.in_loop = None;
            p.mixer.loop_pickup = None;
            if mix_phase.is_none() {
                p.mixer.out_loop = None;
            }
            if let Some(id) = &self.flight.plan_for {
                host.mix_step(id.serial, Step::Changed { why: Change::Joined, plan: &p.mixer });
            }
        }
        let p = self.plan().cloned().expect("a plan exists past this point");
        let late_us = mix_phase.unwrap_or_else(|| (p.mixer.wall_of_out_heard(late_song_us as f64 / 1000.0) * 1000.0).round() as i64);
        // Heard alone past where its mix stops hearing it, the song is not cut off for the rest of the mix.
        if late && !landed_here && late_us as f64 >= p.mixer.out_heard_until_ms() * 1000.0 {
            host.log(&format!("transition: the plan came {} ms into its mix, past what it hears of the song: not mixed", late_us / 1000));
            self.let_play(host, Unmixed::PlanLate);
            return Some(self.pass(down, buf, whole, pts_us, gain));
        }
        // Past the outgoing fade the incoming song still plays, even with no outgoing frames left.
        if out.bytes((p.duration_us() - late_us).max(0)) == 0 {
            return Some(self.pass(down, buf, whole, pts_us, gain));
        }
        let before = start_frame.max(0) as usize * fb;
        if before > 0 {
            let head = self.copy_of(&buf[..before]);
            self.enqueue(head, pts_us, Some(self.offset_us), 1.0, gain);
        }
        self.begin_hold(&p, out, late_us, if landed_here { Before::Nothing } else { Before::Song }, host.now_ms());
        if late {
            host.log(&format!("transition: late hold, {} ms in", late_us / 1000));
        }
        let held_from = pts_us + (before / fb) as i64 * 1_000_000 / out.rate as i64 + mix_phase.unwrap_or(0);
        self.flight.held_from_us = Some(held_from);
        self.heard.audible_us = held_from - self.held_offset_us + self.flight.takeover.outgoing_us;
        let runway = down.position_us(false).map(|at| held_from - at);
        host.log(&match runway {
            None => "holding the ending, no sound still in the sink".to_string(),
            Some(r) => format!("holding the ending, {} ms of sound still in the sink", r / 1000),
        });
        // Landing in, at, or within DRY_US before the transition, the sink holds only what was decoded
        // since the cut: the hold is meant.
        let near_landing = landed_here || matches!(landing, Landing::Track(Some(at)) if held_from - at < DRY_US);
        if let Some(runway) = runway.filter(|&r| r < DRY_US && !late && !near_landing) {
            // Decode never got ahead (the next track still fetching): don't hold.
            host.log(&format!("transition: no runway ({} ms), letting the ending play", runway / 1000));
            self.abandon_transition(host, Unmixed::NoRunway);
            return Some(self.pass(down, &buf[before..], whole, pts_us, gain));
        }
        let held = self.hold(&buf[before..], out);
        if gain != 1.0 {
            crate::pcm::scale_dithered(&mut self.tail[held], out.encoding, gain, out.channels, &mut self.dither);
        }
        None
    }

    /// Passes `buffer` on and reports `whole` bytes taken. Offered as it is when nothing waits before it;
    /// what the output does not take is copied and queued, so [`TransitionEngine::rescale`] and the next
    /// offer work on the engine's own memory.
    fn pass<D: Downstream>(&mut self, down: &mut D, buffer: &[u8], whole: usize, pts_us: i64, gain: f32) -> (bool, usize) {
        let direct = self.queue.is_empty() && self.flight.release.is_none() && self.flight.peaks.is_none() && !self.flight.resync_next && !self.flight.measure_next;
        let (taken, used) = if direct {
            down.media_pace(1.0);
            down.song_gain(gain);
            down.song_facts(&self.song);
            down.handle_buffer(buffer, 0, pts_us)
        } else {
            (false, 0)
        };
        if let (Some(history), Some(out)) = (&mut self.flight.peak_history, self.out) {
            history.push(&buffer[..used], out, gain);
        }
        if !taken {
            let c = self.copy_of(buffer);
            self.enqueue(c, pts_us, Some(self.offset_us), 1.0, gain);
            match self.queue.back_mut() {
                // The output just said it is full.
                Some(c) if direct => c.pos = used,
                _ => {
                    self.drain(down);
                }
            }
        }
        (true, whole)
    }

    /// The playing song's plan as (start, duration) µs, asked for when unknown. A gapless answer is
    /// often transient (queue edits, analyses landing), so it is asked again after [`NULL_PLAN_RETRY_MS`].
    /// `at_us`: how far the song is read, where that is known; its mix is prepared only near it.
    fn refresh_plan<H: Host>(&mut self, host: &mut H, at_us: Option<i64>) -> Option<(i64, i64)> {
        let id = self.playing_id.as_ref()?;
        let now = host.now_ms();
        let asks_again = self.flight.ask_again && self.flight.phase == Phase::Pass;
        let known = !asks_again
            && self.flight.plan_for.as_ref() == Some(id)
            && match self.flight.ending {
                Ending::Ask => false,
                Ending::Gapless(asked_at) => now - asked_at <= NULL_PLAN_RETRY_MS,
                Ending::Planned(_) | Ending::LetGo => true,
            };
        let answer = if known { Planning::Working } else { self.plans.with_ending(host, &id.song, id.seq, self.ending.as_deref()) };
        self.take_plan(host, at_us, answer)
    }

    /// [`Self::refresh_plan`] with `answer` at hand; while it is being worked out what is known stays.
    fn take_plan<H: Host>(&mut self, host: &mut H, at_us: Option<i64>, answer: Planning) -> Option<(i64, i64)> {
        let id = self.playing_id.as_ref()?;
        let answered = matches!(answer, Planning::Made(_));
        if self.flight.plan_for.as_ref() != Some(id) {
            self.flight.peak_history = None;
            self.flight.plan_for = Some(id.clone());
            self.flight.ending = Ending::Ask;
        }
        if let Planning::Made(plan) = answer {
            if self.flight.phase == Phase::Pass {
                self.flight.ask_again = false;
            }
            // An analysis stored meanwhile (measured ahead, or as it came) ends the one made as it plays.
            if matches!(self.analysis, Analysis::On { .. }) && self.current_id.as_ref() == Some(id) && host.wants_analysis(&id.song).is_none() {
                self.analysis = Analysis::Off;
            }
            self.flight.ending = plan.map_or(Ending::Gapless(host.now_ms()), Ending::Planned);
            host.mix_step(id.serial, Step::Planned { from: id, plan: self.plan() });
        }
        if answered || self.flight.prepare_on_audio {
            // While the output still waits to open in another format, all of it would be made for the old one.
            let early = self.plan().is_some_and(|p| at_us.is_none_or(|at| p.out_start_us() - at > PREPARE_AHEAD_US));
            self.flight.prepare_on_audio = self.fresh || self.pending_format.is_some() || early;
            if !self.flight.prepare_on_audio {
                if let Some(p) = self.plan().cloned() {
                    self.prepare(&p);
                } else if let Some((m, ..)) = self.mixer.as_mut() {
                    m.forget_hold();
                }
            }
        }
        if self.prepared && (self.flight.prepare_on_audio || self.plan().is_none()) {
            self.free_mix_buffers();
        }
        self.plan().map(|p| (p.out_start_us(), p.held_us()))
    }

    /// Lets go of what the last mix was made in, once nothing of it is still to be made. What is queued of it is its own.
    fn free_mix_buffers(&mut self) {
        let f = &self.flight;
        if f.phase != Phase::Pass || f.release.is_some() || f.repeat.is_some() || !self.drum_input.data.is_empty() || !self.stash.is_empty() {
            return;
        }
        self.prepared = false;
        self.mixer = None;
        self.drum_input = DrumInput::default();
        self.flight.pending_stretch = None;
        self.out_stretch = None;
        for buffer in [&mut self.tail, &mut self.loop_buf, &mut self.seam, &mut self.loop_in, &mut self.stash] {
            *buffer = Vec::new();
        }
        self.pool.truncate(POOL_BLOCKS);
    }

    /// Allocates what the transition needs a while before it, not when the mix starts (allocating
    /// between two buffers can starve the output).
    fn prepare(&mut self, p: &Plan) {
        let Some(out) = self.out else { return };
        self.prepared = true;
        self.buffered.reserve(1);
        self.size_tail(p, out);
        let seam = seam_frames(out.rate) * out.frame_bytes();
        if p.mixer.out_loop.is_some() && self.seam.len() < seam {
            self.seam.resize(seam, 0);
        }
        let mixer = self.ensure_mixer(out);
        mixer.prepare(&p.mixer);
        let mut blocks = POOL_BLOCKS;
        if p.mixer.out_unsung_from_ms.is_some() {
            blocks += 1;
        }
        if p.mixer.held_back.is_some() {
            let delay = mixer.hold_delay() * out.frame_bytes();
            self.drum_input.data.reserve(delay + MIX_BLOCK);
            self.drum_input.paces.reserve(PACES);
            // And one the song goes through without its singer.
            blocks += delay.div_ceil(MIX_BLOCK) + 1;
        }
        let keep = p.mixer.keep_pitch;
        if p.out_stretching() && !self.out_stretch.as_ref().is_some_and(|(_, k, f)| *k == keep && *f == out) {
            self.out_stretch = Some((ByteStretcher::new(out.rate, out.channels, keep), keep, out));
        }
        if let Some(l) = p.mixer.in_loop {
            let bytes = out.bytes(l.ms * 1000) + seam;
            if self.loop_in.len() < bytes {
                self.loop_in.resize(bytes, 0);
            }
            // What two stretched buffers past the slice can hold (the slice's seam may end in the second).
            self.stash.reserve(1 << 18);
            if p.mixer.loop_pickup.is_some() {
                self.pickup_blocks.reserve(crate::pipeline::BUFFERS_PER_TURN);
            }
        }
        if p.stretching() && !self.flight.pending_stretch.as_ref().is_some_and(|(_, k, f)| *k == keep && *f == out) {
            self.flight.pending_stretch = Some((ByteStretcher::new(out.rate, out.channels, keep), keep, out));
        }
        // Even a decoder feeding one frame at a time needs at most
        // TAPS more queued pieces. Reserve small buffers for those.
        let taps = if p.guard_peaks(out) { peak::TAPS } else { 0 };
        self.queue.reserve(taps + blocks);
        if taps > 0 {
            let small = self.pool.iter().filter(|b| b.capacity() < MIX_BLOCK).count();
            for _ in small..taps {
                self.pool.push(Vec::with_capacity(peak::TAPS * 8));
            }
        }
        let large = self.pool.iter().filter(|b| b.capacity() >= MIX_BLOCK).count();
        for _ in large..blocks {
            self.pool.push(Vec::with_capacity(MIX_BLOCK));
        }
    }

    /// The mixer for `out`, rebuilt only when rate or channels changed.
    fn ensure_mixer(&mut self, out: Format) -> &mut Mixer {
        if !matches!(self.mixer, Some((_, rate, channels)) if rate == out.rate && channels == out.channels) {
            self.mixer = Some((Mixer::new(out.rate, out.channels), out.rate, out.channels));
        }
        &mut self.mixer.as_mut().expect("just ensured").0
    }

    /// Holds the ending from now (`at_ms`), `late_us` into the transition.
    fn begin_hold(&mut self, p: &Plan, out: Format, late_us: i64, before: Before, at_ms: i64) {
        self.prepared = true;
        if let (Some(start_us), Some(end_us), Some(held)) =
            (self.flight.mix_from_us.take(), self.flight.mixed_end_us.take(), self.flight.held_from_us)
        {
            let made = self.heard.from.and_then(|serial| self.ends_by(serial)).flatten();
            self.buffered.push_back(BufferedMix {
                start_us,
                takeover: self.flight.takeover,
                end_us,
                out_us: held - self.held_offset_us,
                heard: self.heard,
                pickup_render: self.flight.pickup_render,
                span: made.and_then(Self::span_of),
            });
        }
        self.flight.shift = None;
        self.flight.release = None;
        self.flight.peaks = None;
        self.flight.held_id = self.playing_id.clone().or_else(|| self.current_id.clone());
        self.held_offset_us = self.offset_us;
        self.held_gain = self.gain.min(1.0);
        self.held_song = self.song.clone();
        self.take_over(p, late_us);
        self.heard.from = self.flight.held_id.as_ref().map(|h| h.serial);
        self.flight.pickup_render = None;
        self.heard.audible_us = i64::MAX;
        self.size_tail(p, out);
        (self.flight.tail_from, self.flight.tail_to, self.flight.seam_baked) = (0, 0, false);
        let limit = p.hold_bytes(late_us, out);
        self.flight.phase = Phase::Hold(Hold { len: 0, limit, held_us: 0, at_ms, late_us, before });
    }

    /// Room for the ending of a mix by `p`, or for a deck's window on it.
    fn size_tail(&mut self, p: &Plan, out: Format) {
        let whole = out.bytes(p.tail_us());
        let bytes = if self.decks { whole.min(deck::window_bytes(p, out)) } else { whole };
        if self.tail.len() < bytes {
            self.tail.resize(bytes, 0);
        } else if self.decks && self.tail.len() > 2 * bytes {
            // Made for a song not known to go on a deck yet.
            self.tail.truncate(bytes);
            self.tail.shrink_to_fit();
        }
    }

    /// Where `p`, held `late_us` into it, hands over: the next song takes over where it becomes the
    /// louder, not where the fade begins.
    fn take_over(&mut self, p: &Plan, late_us: i64) {
        let late = late_us.clamp(0, p.duration_us());
        // The clock starts back by a loop's repeats: until it reaches the next song it reads the old one's time.
        let clocked = p.mixer.in_clocked_ms().min(p.mixer.duration_ms);
        let at = (crate::automix::mixer::crossover_ms(&p.mixer).max(clocked) * 1000).max(late);
        let (late_ms, at_ms) = (late as f64 / 1000.0, at as f64 / 1000.0);
        let (m, us) = (&p.mixer, |ms: f64| (ms * 1000.0).round() as i64);
        let lead = (m.in_delay_ms * 1000 - late).clamp(0, at - late);
        self.flight.takeover = Takeover {
            incoming_us: lead + us(m.in_played_ms(at_ms) - m.in_played_ms(late_ms)),
            outgoing_us: us(m.out_song_ms(at_ms) - m.out_song_ms(late_ms)),
        };
        self.heard.next_rate = if p.stretching() { m.in_ratio_at(at_ms) as f32 } else { 1.0 };
        self.heard.next_from_us = p.in_skip_us() + us(m.in_clock_ms(at_ms));
    }

    /// Appends outgoing audio to the hold; what does not fit is skipped by the plan. Returns where in
    /// the tail it went.
    fn hold(&mut self, buffer: &[u8], out: Format) -> core::ops::Range<usize> {
        let Phase::Hold(h) = &mut self.flight.phase else { unreachable!("held only while holding") };
        h.held_us += out.us(buffer.len());
        let n = buffer.len().min(h.limit - h.len);
        let from = h.len;
        // More than a deck's window: held whole after all.
        if self.tail.len() < from + n {
            self.tail.resize(h.limit, 0);
        }
        self.flight.tail_to = from + n;
        self.tail[from..from + n].copy_from_slice(&buffer[..n]);
        h.len += n;
        from..from + n
    }

    /// Only a whole, unchanged hold can play the alternative prepared for it.
    fn opening_pair(&self, h: Hold, p: &Plan) -> Option<(u64, u64)> {
        if self.flight.quiet.is_some() || !p.mixer.held_back.is_some_and(|h| h.part == Part::Voice)
            || h.late_us != 0 || h.len != h.limit || p.awaits_analysis || p.parted.is_some() || !matches!(self.plans, Plans::Own)
            || self.plan() != Some(p) {
            return None;
        }
        let (old, new) = (self.flight.held_id.as_ref()?, self.flight.mix_source_id.as_ref()?);
        (self.flight.plan_for.as_ref() == Some(old) && p.incoming_id == new.song).then_some((old.seq, new.seq))
    }

    /// The next track begins (or a seek landed): start mixing into the hold, or let the hold go unmixed.
    /// Returns where the mix ends in the incoming stream, in song milliseconds.
    pub fn handle_discontinuity<D: Downstream, H: Host>(&mut self, down: &mut D, host: &mut H) -> Option<i64> {
        self.begin_stream(down, host, |_, _, _| None)
    }

    /// The reader has committed to a source. Only an intact, locally planned hold
    /// can use a different opening, and only if the passage actually failed.
    pub(crate) fn begin_stream<D: Downstream, H: Host>(
        &mut self, down: &mut D, host: &mut H,
        opening: impl FnOnce(&mut H, (u64, u64), &Plan) -> Option<TransitionPlan>,
    ) -> Option<i64> {
        self.end_stretch(host);
        let unsung = self.unsung.take();
        let p = self.plan().cloned();
        let ending = self.flight.plan_for.clone().or_else(|| self.playing_id.clone());
        if p.is_some() && self.out.is_some() && matches!(self.flight.phase, Phase::Hold(h) if h.mixes()) {
            // The incoming stream, announced before this: its format is armed so stretch and skip are
            // measured in its own domain. One that cannot be converted lets the hold go unmixed.
            self.arm_staged_for(host, self.current_id.clone(), false);
        }
        let mixed = matches!(self.flight.phase, Phase::Hold(h) if h.mixes()) && self.out.is_some();
        self.flight.made = ending.map(|id| (id.serial, if mixed { p.clone() } else { None }));
        let mix_in_ms = match (self.flight.phase, p, self.out) {
            (Phase::Hold(h), Some(mut p), Some(out)) if h.mixes() => {
                self.flight.mix_source_id = self.current_id.clone().filter(|id| self.flight.held_id.as_ref() != Some(id));
                self.playing_id = self.current_id.clone();
                let mut late = h.late_us.clamp(0, p.duration_us());
                let mut refit = false;
                let from = self.flight.held_id.as_ref().map_or(0, |id| id.serial);
                if let Some(into) = &self.flight.mix_source_id {
                    host.mix_step(from, Step::Into(into));
                }
                if p.mixer.out_loop.is_none() && h.len < h.limit {
                    let m = &p.mixer;
                    let (ended, heard) = (m.wall_of_out_song(m.out_song_ms(late as f64 / 1000.0) + out.us(h.len) as f64 / 1000.0), m.out_heard_until_ms());
                    // Leave the faders alone if the length still rounds to the plan or the old
                    // deck is below -60 dB: both the plain and stretched paths pad the missing
                    // frames with silence.
                    if ended.ceil() < heard && crate::automix::mixer::deck_gains(m)(ended).0 > 0.001 {
                        let (ended_ms, heard_ms) = (ended.floor() as i64, heard.ceil() as i64);
                        let (why, change) = if p.shorten_wash_fade(ended_ms) {
                            (Change::FadeShort { ended_ms, heard_ms }, "the outgoing fade ends early")
                        } else {
                            p.mixer.cut_short(ended, late as f64 / 1000.0);
                            (Change::FileShort { ended_ms, heard_ms }, "the mix is made to fit")
                        };
                        host.mix_step(from, Step::Changed { why, plan: &p.mixer });
                        host.log(&format!("mixing: {} ended {ended:.0} ms into the {heard:.0} ms its mix hears of it: {change}", song(&self.flight.held_id)));
                        refit = true;
                    }
                }
                // A bend, glide or rates need the outgoing stretcher made for them; without one both decks keep one speed
                // (rates on one clock come in pairs).
                let keep = p.mixer.keep_pitch;
                if p.out_stretching() && !self.out_stretch.as_ref().is_some_and(|(_, k, f)| *k == keep && *f == out) {
                    p.mixer.unbend();
                    p.mixer.out_glide = None;
                    if !p.mixer.out_rates.is_empty() {
                        p.mixer.out_rates.clear();
                        p.mixer.in_rates.clear();
                    }
                    host.mix_step(from, Step::Changed { why: Change::Unstretched, plan: &p.mixer });
                }
                // The hold goes out as the mix now; the position already reported stands.
                let frames_of = |ms: i64| (ms.max(0) * out.rate as i64 / 1000) as usize;
                let frame_of_us = |us: i64| ((us.max(0) * out.rate as i64 + 500_000) / 1_000_000) as usize;
                self.flight.out_glide = None;
                // What the mix plays of the hold; a seam's audio past it is only held.
                let len = h.len.min(out.bytes(p.hold_us()));
                let held = p.held_loop(out.rate).map(|l| self.seamed(l, len, h.len, out));
                // Under a bend the outgoing speed glides to the incoming tempo, under a glide to its own target, under
                // rates from where they leave 1 along them.
                let m = &p.mixer;
                let rates = &m.out_rates;
                let glide = match (m.bend, m.out_glide) {
                    (Some(b), _) => Some((b.start_ms, b.end_ms, 1.0 / m.tempo_ratio)),
                    (None, Some(g)) => Some((g.window.start_ms, g.window.end_ms, g.to)),
                    _ => rates.iter().position(|k| (k.speed - 1.0).abs() > 1e-9).zip(rates.last()).map(|(i, last)| {
                        (rates[i.saturating_sub(1)].at_ms.max(0.0) as i64, last.at_ms.max(0.0) as i64, last.speed)
                    }),
                };
                self.out_knots.clear();
                let mix_out = if let (Some((start_ms, end_ms, to)), Some((st, ..))) = (glide, self.out_stretch.as_ref()) {
                    let (start, entry) = (frames_of(start_ms), st.entry_frames());
                    let from = if frame_of_us(late) + entry > start {
                        // The speed changes before the stretcher can have crossed in at ratio 1 for it. It crosses in from
                        // the first frame, then follows the plan's speeds from where they are by then. A mix come into
                        // late starts where the plan has the song once that is done.
                        let entry_ms = entry as f64 * 1000.0 / out.rate as f64;
                        let song_ms = m.out_song_ms(late as f64 / 1000.0) + entry_ms;
                        let in_ms = if late > 0 { (m.wall_of_out_song(song_ms) - entry_ms).max(0.0) } else { 0.0 };
                        late = (in_ms * 1000.0).round() as i64;
                        let from = frame_of_us(late);
                        let crossed_ms = in_ms + entry_ms;
                        // From its first frame on there is no time to move, so the song is off the plan by what its speeds
                        // did meanwhile. A slight hump in the speed makes that up, before the next song enters if it can.
                        let behind_ms = m.out_song_ms(crossed_ms) - song_ms;
                        let until_ms = [m.in_delay_ms, m.duration_ms].into_iter().map(|ms| ms as f64 - crossed_ms).find(|&ms| ms >= MAKE_UP_LEAST_MS);
                        let half_ms = until_ms.map_or(0.0, |ms| ms.min(MAKE_UP_MS) / 2.0);
                        let top_ms = crossed_ms + half_ms;
                        // Under a hundredth of a ms is rounding.
                        let hump = if half_ms > 0.0 && behind_ms.abs() > 0.01 { (behind_ms / half_ms).clamp(-MAKE_UP_SPEED, MAKE_UP_SPEED) } else { 0.0 };
                        let made_up = |ms: f64| if hump == 0.0 { 0.0 } else { hump * (1.0 - (ms - top_ms).abs() / half_ms).max(0.0) };
                        let at = |ms: f64| ((ms * out.rate as f64 / 1000.0).round() as u64).saturating_sub(from as u64).max(entry as u64);
                        let windows = m.bend.map(|b| [b.start_ms, b.end_ms]).into_iter().chain(m.out_glide.map(|g| [g.window.start_ms, g.window.end_ms]));
                        let speeds = rates.iter().map(|k| (k.at_ms, k.speed)).chain(windows.flatten().map(|ms| (ms as f64, m.out_ratio_at(ms as f64))));
                        self.out_knots.extend([(entry as u64, 1.0), (entry as u64, m.out_ratio_at(crossed_ms))]);
                        // Room is left for the hump, so its knots never grow the list.
                        let most = crate::automix::stretch::MAX_KNOTS - 4;
                        self.out_knots.extend(speeds.filter(|&(ms, _)| ms > crossed_ms).take(most).map(|(ms, speed)| (at(ms), speed + made_up(ms))));
                        if hump != 0.0 {
                            for ms in [top_ms, top_ms + half_ms] {
                                let i = self.out_knots.partition_point(|k| k.0 <= at(ms));
                                self.out_knots.insert(i, (at(ms), m.out_ratio_at(ms) + made_up(ms)));
                            }
                        }
                        self.flight.out_glide = Some(OutGlide { from, hold: entry as u64, ramp: 1, to, started: false });
                        from
                    } else {
                        // The stretcher takes over early enough to cross in at ratio 1.
                        let from = start - entry;
                        self.flight.out_glide = Some(OutGlide { from, hold: entry as u64, ramp: frames_of(end_ms - start_ms) as u64, to, started: false });
                        // The rates in the stretcher's own output frames, from where it takes over; 1 until it has crossed in.
                        let at = |ms: f64| ((ms.max(0.0) * out.rate as f64 / 1000.0) as u64).saturating_sub(from as u64).max(entry as u64);
                        self.out_knots.extend(rates.iter().map(|k| (at(k.at_ms), k.speed)));
                        frame_of_us(late)
                    };
                    MixOut::Bent { read: 0, frame: from, frames: frames_of(m.duration_ms), held: held.map(|l| l.scaled(out.frame_bytes())) }
                } else if let Some(held) = held {
                    MixOut::Looped { frame: frame_of_us(late), frames: (p.duration_us() * out.rate as i64 / 1_000_000).max(0) as usize, held }
                } else {
                    let end = out.bytes(p.duration_us() - late).max(len);
                    if self.flight.deck.is_none() {
                        if self.tail.len() < end {
                            self.tail.resize(end, 0);
                        }
                        self.tail[len..end].fill(0);
                        self.flight.tail_to = end;
                    }
                    MixOut::Once { read: 0, end }
                };
                let native = self.native(out);
                self.flight.quiet = unsung.and_then(|u| Quiet::new(u, Spans::of(&p.mixer), native.rate, native.channels));
                let alternate = self.opening_pair(h, &p).and_then(|pair| opening(host, pair, &p))
                    .filter(|m| m.loop_pickup.is_none());
                let delayed = alternate.is_some();
                if let Some(mixer) = alternate {
                    p.mixer = mixer;
                    host.mix_step(from, Step::Changed { why: Change::SingerDown, plan: &p.mixer });
                    self.flight.made = Some((from, Some(p.clone())));
                }
                if late != h.late_us || refit || delayed {
                    self.take_over(&p, late);
                    if let Some(from) = self.flight.held_from_us {
                        self.heard.audible_us = from - self.held_offset_us + self.flight.takeover.outgoing_us;
                    }
                }
                // The mixer turns a singer down that is still in the song.
                if p.mixer.out_unsung_from_ms.is_some() {
                    if matches!(self.flight.parted, Some(Some(_))) {
                        host.log("mixing: the old song plays on without its singer");
                    } else {
                        // Another device's plan, or one from another: there is no other to take instead.
                        crate::automix::mixer::sink_singer(&mut p.mixer);
                        host.mix_step(from, Step::Changed { why: Change::SingerDown, plan: &p.mixer });
                        host.log("mixing: the old song's singer is turned down, not taken out");
                    }
                }
                if self.flight.quiet.is_some() {
                    p.mixer.held_back = None;
                    host.mix_step(from, Step::Changed { why: Change::SingerOut, plan: &p.mixer });
                    host.log("mixing: the next song comes without its singer");
                } else if p.mixer.held_back.is_some_and(|h| h.part == Part::Voice) {
                    host.log("mixing: the next song's singer is turned down, not taken out");
                }
                let m = self.ensure_mixer(out);
                m.configure(&p.mixer);
                // A late hold starts the mix curves that far in, coming in from the song if it was heard up to there.
                if late > 0 {
                    match h.before {
                        Before::Nothing => m.seek(frame_of_us(late) as u64),
                        Before::Song => m.enter(frame_of_us(late) as u64),
                    }
                }
                self.flight.skip_left = 0;
                self.enter_incoming(&p, late);
                let pickup = std::cell::Cell::from_mut(&mut self.flight.pickup_render);
                host.mix_step(from, Step::Mixing { plan: &p.mixer, late_ms: late / 1000, pickup });
                let left = self.flight.held_from_us.zip(down.position_us(false)).map(|(from, at)| from - at);
                host.log(&format!(
                    "mixing: the next track arrived {} ms into the hold with {} of sound left",
                    host.now_ms() - h.at_ms,
                    left.map_or("no".to_string(), |l| format!("{} ms", l / 1000)),
                ));
                self.flight.mixed_end_us = None;
                self.flight.mix_from_us = None;
                self.flight.resync_next = true;
                self.flight.measure_next = true;
                if p.guard_peaks(out) {
                    self.flight.peaks = Some(PeakGuard::new(out.rate));
                }
                self.flight.phase = Phase::Mix { len, out: mix_out };
                Some(p.in_skip_us() / 1000 + p.mixer.in_clock_ms(p.mixer.duration_ms as f64) as i64)
            }
            _ => {
                self.abandon_transition(host, Unmixed::NothingHeld);
                self.playing_id = self.current_id.clone();
                self.arm_staged_for(host, self.current_id.clone(), true);
                self.flight.mix_source_id = None;
                self.flight.awaiting_stream = true;
                down.handle_discontinuity();
                None
            }
        };
        // Its own noise, whatever was read of the song before: that may still be read, on its deck.
        self.dither = crate::dither::Dither::new();
        let parted = self.flight.parted.take();
        if let Some(deck) = &mut self.flight.deck {
            deck.quiet = parted.flatten();
        }
        self.flight.ending = Ending::Ask;
        self.flight.plan_for = None;
        mix_in_ms
    }

    /// The outgoing loop with its seam (`len` bytes of the hold played, `held` held), baked now if the ending is at hand; a
    /// loop that never wraps or a hold too short for a seam gets none.
    fn seamed(&mut self, l: HeldLoop, len: usize, held: usize, out: Format) -> HeldLoop {
        let fb = out.frame_bytes();
        let (len, held) = (len / fb, held / fb);
        if l.at >= len || l.rounds == Some(0) {
            return l;
        }
        let slice = l.len.clamp(1, len - l.at);
        let n = seam_frames(out.rate).min(slice);
        let seam = match l.at {
            at if at >= n => Seam::End(n),
            at if at + slice + n <= held => Seam::Start(n),
            _ => return l,
        };
        let l = HeldLoop { seam: Some(seam), ..l };
        if self.flight.deck.is_none() {
            self.fill_seam(l.scaled(fb), slice * fb, out);
        }
        l
    }

    /// Bakes the seam of `l` (in bytes, `slice` of them its slice) into `self.seam`.
    fn fill_seam(&mut self, l: HeldLoop, slice: usize, out: Format) {
        // Faded out, and faded in.
        let (n, from, to) = match l.seam {
            Some(Seam::End(n)) => (n, l.at + slice - n, l.at - n),
            Some(Seam::Start(n)) => (n, l.at + slice, l.at),
            None => return,
        };
        if self.seam.len() < n {
            self.seam.resize(n, 0);
        }
        let base = self.flight.tail_from;
        let buf = &mut self.seam[..n];
        buf.copy_from_slice(&self.tail[to - base..to - base + n]);
        crossfade(&self.tail[from - base..from - base + n], buf, out.encoding, out.frame_bytes());
    }

    /// Sets up the mix's incoming side once its format is known: the stretcher and the skip, in the
    /// incoming format when converting.
    fn enter_incoming(&mut self, p: &Plan, late: i64) {
        let Some(out) = self.out else { return };
        let m = &p.mixer;
        let in_late_us = (m.in_song_ms(late as f64 / 1000.0) * 1000.0).round() as i64;
        let s_fmt = self.native(out);
        // The repeats are copies, so the stretcher makes that much less of the mix.
        let repeats_us = m.repeats_ms() * 1000;
        if p.stretching() {
            let taken = if !self.converting() { self.flight.pending_stretch.take().filter(|(_, k, f)| *k == m.keep_pitch && *f == out).map(|(s, ..)| s) } else { None };
            self.flight.pending_stretch = None;
            let mut s = taken.unwrap_or_else(|| ByteStretcher::new(s_fmt.rate, s_fmt.channels, m.keep_pitch));
            let (glide_us, ramp_us) = match m.bend {
                Some(b) => (b.start_ms * 1000, (b.end_ms - b.start_ms) * 1000),
                None => (p.duration_us(), p.ramp_us()),
            };
            let frames = |us: i64| (us * s_fmt.rate as i64 / 1_000_000).max(0) as u64;
            // The stretcher's first frame is where the incoming song starts: after its delay, or late.
            let from_us = (m.in_delay_ms * 1000).max(late);
            if m.in_rates.is_empty() {
                // The old deck has already played this part of the bend.
                // Join its current tempo and finish on the same beat.
                let ramped_us = (from_us - glide_us).max(0);
                let ratio = if ramped_us > 0 { m.in_ratio_at(from_us as f64 / 1000.0) } else { p.tempo_ratio() as f64 };
                s.configure(ratio, frames(glide_us - from_us - repeats_us), frames(ramp_us - ramped_us));
            } else {
                // The plan's knots in the stretcher's output frames, which a loop's repeats are none of.
                let from_ms = from_us as f64 / 1000.0;
                let repeats_ms = repeats_us as f64 / 1000.0;
                let slice_ms = m.in_loop.map_or(f64::MAX, |l| from_ms + l.ms as f64);
                let at = |ms: f64| ((ms.min(slice_ms).max(ms - repeats_ms) - from_ms).max(0.0) * s_fmt.rate as f64 / 1000.0).round() as u64;
                self.knots.clear();
                self.knots.push((0, m.in_ratio_at(from_ms)));
                self.knots.extend(m.in_rates.iter().filter(|k| k.at_ms > from_ms).map(|k| (at(k.at_ms), k.speed)));
                s.follow(&self.knots);
            }
            // In its shifted key through the rest of the overlap, from where it starts, then back to its own.
            if let Some(k) = m.in_key {
                let left_us = p.duration_us() - from_us - repeats_us;
                s.transpose(k.semitones, frames(left_us), frames(k.ramp_ms * 1000));
            }
            self.flight.stretch = Some(Stretch { s, format: s_fmt, fed: 0.0, handed: 0.0 });
            self.stretch_pace = p.tempo_ratio() as f64;
        }
        self.flight.clock = None;
        let pace = if p.stretching() { p.tempo_ratio() as f64 } else { 1.0 };
        self.pickup_blocks.clear();
        self.flight.repeat = m.in_loop.filter(|_| late == 0).map(|l| {
            let frames = (out.bytes(l.ms * 1000) / out.frame_bytes()).max(1);
            let pickup = m.pickup_bar_ms().map(|bar| Pickup {
                start: frames - out.bytes(bar / 8 * 1000) / out.frame_bytes(),
                back: out.bytes(bar * 1000) / out.frame_bytes(),
            });
            Repeat { frames, seam: seam_frames(out.rate).min(frames), pickup, captured: 0, left: frames * l.repeats.max(0) as usize, pace }
        });
        let skip_frames = ((p.in_skip_us() + in_late_us).max(0) * s_fmt.rate as i64 + 500_000) / 1_000_000;
        self.flight.skip_left = skip_frames as usize * s_fmt.frame_bytes();
        let lead_frames = ((m.in_delay_ms * 1000 - late).max(0) * out.rate as i64 / 1_000_000) as usize;
        self.flight.lead_left = lead_frames * out.frame_bytes();
        // Start on the same clock as mix_sung, counting only repeats that still fit.
        let looped_us = self.flight.repeat.map_or(0, |r| span_us(r.left, r.pace, out));
        self.flight.lead_at_us = p.in_skip_us() - out.us(self.flight.lead_left) - looped_us;
    }

    /// Mixes the incoming deck's silence before its first sample into the ending, a piece at a time as the output
    /// takes it; false while the output is full and some is left.
    fn lead<D: Downstream, H: Host>(&mut self, down: &mut D, host: &mut H, out: Format) -> bool {
        let fb = out.frame_bytes();
        while self.flight.lead_left > 0 {
            if !matches!(self.flight.phase, Phase::Mix { .. }) {
                self.flight.lead_left = 0;
                break;
            }
            let n = self.flight.lead_left.min(SILENCE.len() / fb * fb);
            self.mix_src(host, &SILENCE[..n], self.offset_us + self.flight.lead_at_us, 1.0, out);
            self.flight.lead_at_us += out.us(n);
            self.flight.lead_left -= n;
            if !self.drain(down) && self.flight.lead_left > 0 {
                return false;
            }
        }
        true
    }

    /// Mixes the incoming track into the held ending.
    fn mix<H: Host>(&mut self, host: &mut H, buffer: &[u8], pts_us: i64, out: Format) {
        let mut buffer = buffer;
        let mut first_us = pts_us;
        if self.flight.skip_left > 0 {
            let n = self.flight.skip_left.min(buffer.len());
            buffer = &buffer[n..];
            self.flight.skip_left -= n;
            first_us += self.native(out).us(n);
            if buffer.is_empty() {
                return;
            }
        }
        let quieted = self.quieted(buffer, first_us, out);
        let buffer = quieted.as_deref().unwrap_or(buffer);
        self.mix_sung(host, buffer, first_us, out);
        if let Some(b) = quieted {
            self.recycle(b);
        }
    }

    /// `buffer` of the incoming song from `first_us` on without its singer; None where it plays as it is.
    fn quieted(&mut self, buffer: &[u8], first_us: i64, out: Format) -> Option<Vec<u8>> {
        let native = self.native(out);
        let us = first_us - self.offset_us;
        let quiet = self.flight.quiet.take().filter(|q| !q.over(us, native.rate))?;
        let changed = quiet.touches(us, buffer.len() / native.frame_bytes(), native.rate).then(|| {
            let gain = if native.encoding == crate::pcm::Encoding::Float { self.gain } else { self.gain.min(1.0) };
            let mut b = self.copy_of(buffer);
            quiet.apply(&mut b, us, gain, native.encoding);
            b
        });
        self.flight.quiet = Some(quiet);
        changed
    }

    /// Mixes the incoming track, as it is to be heard, into the held ending.
    fn mix_sung<H: Host>(&mut self, host: &mut H, buffer: &[u8], first_us: i64, out: Format) {
        if self.flight.clock.is_none() && (self.flight.stretch.is_some() || self.flight.repeat.is_some()) {
            // Started as far back as the repeats will carry it, so it reads the song's own time after them.
            let looped_us = self.flight.repeat.map_or(0, |r| span_us(r.left, r.pace, out));
            self.flight.clock = Some(Clock::From(first_us - looped_us - out.us(self.drum_input.data.len())));
        }
        // Stretch in the incoming format, then convert to the output's.
        let stretched = if self.flight.stretch.is_some() {
            match self.stretched(buffer) {
                Some(b) => Some(b),
                None => return,
            }
        } else {
            None
        };
        let buffer: &[u8] = stretched.as_deref().unwrap_or(buffer);
        let converted = if self.converting() {
            match self.converted(host, buffer) {
                Some(b) => Some(b),
                None => {
                    if let Some(b) = stretched {
                        self.recycle(b);
                    }
                    return;
                }
            }
        } else {
            None
        };
        let src: &[u8] = converted.as_deref().unwrap_or(buffer);
        let pace = if stretched.is_some() { self.stretch_pace } else { 1.0 };
        let fb = out.frame_bytes();
        // The loop's slice and its seam are kept as they play; what follows the slice waits for the repeats.
        let mut head = src.len();
        if let Some(r) = self.flight.repeat.as_mut().filter(|r| r.captured < r.frames + r.seam) {
            let k = ((r.frames + r.seam - r.captured) * fb).min(src.len());
            self.loop_in[r.captured * fb..r.captured * fb + k].copy_from_slice(&src[..k]);
            let end = (r.frames.saturating_sub(r.captured) * fb).min(src.len());
            head = end;
            if end > 0 && r.pickup.is_some_and(|p| r.captured + end / fb > p.start) {
                self.pickup_blocks.push_back((r.captured, pace));
                head = 0;
            }
            r.captured += k / fb;
            if end < src.len() {
                self.stash.extend_from_slice(&src[end..]);
            }
            if r.captured == r.frames + r.seam {
                // Only the part of the first held block before the splice
                // remains to be mixed. Replay supplies the borrowed ending.
                if let (Some(p), Some(&(from, speed))) = (r.pickup, self.pickup_blocks.front()) {
                    self.mix_captured(host, from, p.start, speed, out);
                    self.pickup_blocks.clear();
                }
                if let Some(r) = &mut self.flight.repeat {
                    r.seal(&mut self.loop_in, out);
                }
            }
        }
        self.mix_src(host, &src[..head], first_us, pace, out);
        if let Some(b) = converted {
            self.recycle(b);
        }
        if let Some(b) = stretched {
            self.recycle(b);
        }
    }

    /// Plays the incoming loop's repeats, then the audio that came after its slice; false while the output is
    /// full and some are left.
    fn replay<D: Downstream, H: Host>(&mut self, down: &mut D, host: &mut H, out: Format) -> bool {
        let fb = out.frame_bytes();
        while let Some(r) = self.flight.repeat.filter(|r| r.captured == r.frames + r.seam) {
            if r.left > 0 {
                let pos = r.frames - 1 - (r.left - 1) % r.frames;
                let n = (r.frames - pos).min(r.left).min((MIX_BLOCK / fb).max(1));
                let mut c = self.loop_copy(pos * fb, n * fb);
                r.borrow_ending(&self.loop_in, pos, &mut c, fb, &mut self.flight.pickup_render);
                self.mix_src(host, &c, 0, r.pace, out);
                self.recycle(c);
                if let Some(r) = self.flight.repeat.as_mut() {
                    r.left -= n;
                }
            } else {
                self.end_repeat(host, r, out);
            }
            if !self.drain(down) {
                return false;
            }
        }
        true
    }

    fn mix_captured<H: Host>(&mut self, host: &mut H, from: usize, to: usize, pace: f64, out: Format) {
        let fb = out.frame_bytes();
        let buf = std::mem::take(&mut self.loop_in);
        self.mix_src(host, &buf[from * fb..to * fb], 0, pace, out);
        self.loop_in = buf;
    }

    /// The first pass may borrow only if the seam arrives in this render
    /// turn. A pending reader must not hold back any of the original slice.
    pub(crate) fn pickup_pending(&self) -> bool {
        self.flight.repeat.is_some_and(|r| r.pickup.is_some_and(|p| r.captured > p.start))
    }

    /// On a short read, play the original up to the ordinary loop boundary.
    /// Keep the slice and any seam already captured for the ordinary repeats.
    /// If the output fills, resume at the next unsent frame before reading on.
    pub(crate) fn finish_pickup<D: Downstream, H: Host>(&mut self, down: &mut D, host: &mut H, why: PickupFallback) -> bool {
        let Some(out) = self.out else { return true };
        while self.pickup_pending() {
            if !self.drain(down) { return false; }
            let Some(r) = &mut self.flight.repeat else { break };
            if r.captured == r.frames + r.seam {
                return self.replay(down, host, out);
            }
            let Some((from, pace)) = self.pickup_blocks.pop_front() else {
                r.pickup = None;
                break;
            };
            let to = self.pickup_blocks.front().map_or(r.captured.min(r.frames), |&(at, _)| at);
            if self.flight.pickup_render == Some(PickupRender::NotReached) {
                self.flight.pickup_render = Some(PickupRender::Original { why, captured_frames: r.captured });
            }
            self.mix_captured(host, from, to, pace, out);
        }
        true
    }

    /// Mixes in the audio that came after the loop's slice and ends the loop.
    fn end_repeat<H: Host>(&mut self, host: &mut H, r: Repeat, out: Format) {
        self.flight.repeat = None;
        let stash = std::mem::take(&mut self.stash);
        self.mix_src(host, &stash, 0, r.pace, out);
        self.stash = stash;
        self.stash.clear();
        // Unstretched, the song's own timestamps carry on from here, unless some of the loop still waits without any.
        if self.flight.stretch.is_none() && self.drum_input.data.is_empty() {
            self.flight.clock = None;
        }
    }

    /// A pooled copy of the loop's slice from byte `from`.
    fn loop_copy(&mut self, from: usize, n: usize) -> Vec<u8> {
        let mut c = self.take_pooled(n);
        c.extend_from_slice(&self.loop_in[from..from + n]);
        c
    }

    /// Mixes `src` (incoming audio in the output format, at `pace`, the song at `first_us`) into the held ending;
    /// what is past the mix's end plays as the incoming song.
    fn mix_src<H: Host>(&mut self, host: &mut H, src: &[u8], first_us: i64, pace: f64, out: Format) {
        let fb = out.frame_bytes();
        let ahead = self.mixer.as_ref().map_or(0, |(m, ..)| m.lookahead_frames()) * fb;
        if ahead == 0 || !matches!(self.flight.phase, Phase::Mix { .. }) {
            return self.mix_ready(host, src, src.len(), first_us, pace, out);
        }

        // Keep one separator delay plus at most one pooled block. Group tiny decoder
        // fragments so we don't move a whole window for every sample.
        let mut input = std::mem::take(&mut self.drum_input);
        let block = MIX_BLOCK / fb * fb;
        let mut at = 0;
        while at < src.len() {
            if input.data.is_empty() {
                input.first_us = first_us + out.us(at);
            }
            let n = (src.len() - at).min(ahead + block - input.data.len());
            input.push(&src[at..at + n], pace);
            at += n;
            let ready = input.data.len().saturating_sub(ahead);
            if ready < 64 * fb {
                break;
            }
            let paced = input.pace_of(ready);
            self.mix_ready(host, &input.data, ready, input.first_us, paced, out);
            input.data.copy_within(ready.., 0);
            input.data.truncate(ahead);
            input.first_us = first_us + out.us(at) - out.us(ahead);
            if !matches!(self.flight.phase, Phase::Mix { .. }) || self.mixer.as_ref().is_none_or(|(m, ..)| m.lookahead_frames() == 0) {
                self.drum_input = input;
                self.finish_drum_input(host, out);
                if at < src.len() {
                    self.mix_ready(host, &src[at..], src.len() - at, first_us + out.us(at), pace, out);
                }
                return;
            }
        }
        self.drum_input = input;
    }

    fn finish_drum_input<H: Host>(&mut self, host: &mut H, out: Format) {
        let mut input = std::mem::take(&mut self.drum_input);
        let block = MIX_BLOCK / out.frame_bytes() * out.frame_bytes();
        for at in (0..input.data.len()).step_by(block) {
            let ready = (input.data.len() - at).min(block);
            let pace = input.pace_of(ready);
            self.mix_ready(host, &input.data[at..], ready, input.first_us + out.us(at), pace, out);
        }
        input.clear();
        self.drum_input = input;
    }

    /// Only `ready` bytes advance either deck. The remaining bytes are the separator's lookahead.
    fn mix_ready<H: Host>(&mut self, host: &mut H, src: &[u8], ready: usize, first_us: i64, pace: f64, out: Format) {
        let fb = out.frame_bytes();
        let (len, mut mix_out) = match self.flight.phase {
            Phase::Mix { len, out } => (len, out),
            _ => (0, MixOut::Once { read: 0, end: 0 }),
        };
        let frames = match mix_out {
            MixOut::Looped { frame, frames, .. } | MixOut::Bent { frame, frames, .. } => frames.saturating_sub(frame),
            MixOut::Once { read, end } => (end - read) / fb,
        };
        let frames = (ready / fb).min(frames);
        let mut used = 0;
        if frames > 0 {
            let bytes = frames * fb;
            if let Some((m, ..)) = self.mixer.as_mut() {
                m.set_phrase_gain(self.held_gain.min(self.gain));
            }
            match &mut mix_out {
                MixOut::Looped { frame, held, .. } => {
                    let hold_frames = (len / fb).max(1);
                    let mut chunk = std::mem::take(&mut self.loop_buf);
                    chunk.resize(bytes, 0);
                    self.reach_run(*frame * fb, 0, bytes, len, Some(held.scaled(fb)), out);
                    self.wrap_out(hold_frames, *held, *frame, &mut chunk, frames, fb);
                    if let Some((m, ..)) = self.mixer.as_mut() {
                        m.process_bytes(&mut chunk, src, out.encoding);
                    }
                    let at = self.stamp(first_us, frames, pace, out);
                    let c = self.copy_of(&chunk);
                    self.loop_buf = chunk;
                    self.enqueue(c, at, None, pace, 1.0);
                    self.flight.mixed_end_us = Some(at + span_us(frames, pace, out));
                    *frame += frames;
                }
                MixOut::Bent { read, frame, held, .. } => {
                    let mut c = self.take_pooled(bytes);
                    c.resize(bytes, 0);
                    self.bent_out(&mut c, read, frame, len, *held, out);
                    if let Some((m, ..)) = self.mixer.as_mut() {
                        m.process_bytes(&mut c, src, out.encoding);
                    }
                    let at = self.stamp(first_us, frames, pace, out);
                    self.enqueue(c, at, None, pace, 1.0);
                    self.flight.mixed_end_us = Some(at + span_us(frames, pace, out));
                }
                MixOut::Once { read, .. } => {
                    self.reach(*read, *read + bytes);
                    let r = *read - self.flight.tail_from;
                    if let Some((m, ..)) = self.mixer.as_mut() {
                        m.process_bytes(&mut self.tail[r..r + bytes], src, out.encoding);
                    }
                    let at = self.stamp(first_us, frames, pace, out);
                    let mut c = self.take_pooled(bytes);
                    c.extend_from_slice(&self.tail[r..r + bytes]);
                    self.enqueue(c, at, None, pace, 1.0);
                    self.flight.mixed_end_us = Some(at + span_us(frames, pace, out));
                    *read += bytes;
                }
            }
            used = bytes;
        }
        let done = match mix_out {
            MixOut::Looped { frame, frames, .. } | MixOut::Bent { frame, frames, .. } => frame >= frames,
            MixOut::Once { read, end } => read >= end,
        };
        if done && matches!(self.flight.phase, Phase::Mix { .. }) {
            self.flight.release = self.mixer.as_ref().and_then(|(m, ..)| m.release(out));
        }
        if used < ready {
            let rest = &src[used..ready];
            let at = self.stamp(first_us + out.us(used), rest.len() / fb, pace, out);
            let c = self.copy_of(rest);
            self.enqueue(c, at, Some(self.offset_us), pace, 1.0);
            self.flight.mixed_end_us = Some(at + span_us(rest.len() / fb, pace, out));
        }
        if !matches!(self.flight.phase, Phase::Mix { .. }) {
            return;
        }
        if done {
            self.flight.phase = Phase::Pass;
            self.flight.deck = None;
            self.finish_conversion(host);
        } else {
            self.flight.phase = Phase::Mix { len, out: mix_out };
        }
    }

    /// Fills `dst` with the held ending under a bend from byte `read` of it (the first `len` held, read through `lp`
    /// when looped), at output frame `frame`: as it was until the glide starts, then through the outgoing stretcher.
    /// Silence once it runs out.
    fn bent_out(&mut self, dst: &mut [u8], read: &mut usize, frame: &mut usize, len: usize, lp: Option<HeldLoop>, out: Format) {
        let (fb, enc) = (out.frame_bytes(), out.encoding);
        let Some(g) = self.flight.out_glide else { return };
        let n = dst.len() / fb;
        let (mut done, mut started) = (0, g.started);
        while done < n {
            // The glide begins with the ending just before it.
            let (latency, unheard) = self.out_stretch.as_ref().map_or((0, 0), |(st, ..)| (st.latency_frames(), st.unheard_frames()));
            let before = if started { 0 } else { latency * fb };
            self.reach_run(*read, before, Self::stretch_input(n - done + if started { unheard } else { 0 }, out), len, lp, out);
            let Some((st, ..)) = self.out_stretch.as_mut() else { return };
            let (base, at_hand) = (self.flight.tail_from, self.flight.tail_to - self.flight.tail_from);
            let tail = (&self.tail[..at_hand], base);
            if *frame == g.from && !started {
                // The ending just before, in at most four runs (what precedes a loop, its slice, a seam and the slice
                // again, or the slice, a seam, the slice and what follows).
                let mut v = read.saturating_sub((st.latency_frames() * fb).min(*read));
                let mut runs: [&[u8]; 4] = [&[]; 4];
                for r in runs.iter_mut() {
                    let run = held_run(tail, &self.seam, v, len, lp, 1);
                    *r = &run[..run.len().min(*read - v)];
                    v += r.len();
                }
                st.glide(g.to, g.hold, g.ramp, &runs, enc);
                if !self.out_knots.is_empty() {
                    st.along(&self.out_knots);
                }
                started = true;
            } else if *frame < g.from {
                let run = held_run(tail, &self.seam, *read, len, lp, 1);
                let k = (g.from - *frame).min(n - done).min(run.len() / fb);
                dst[done * fb..(done + k) * fb].copy_from_slice(&run[..k * fb]);
                (*read, *frame, done) = (*read + k * fb, *frame + k, done + k);
                if k == 0 {
                    break;
                }
            } else {
                // Past the held ending, silence pushes the stretcher's last frames out.
                let run = held_run(tail, &self.seam, *read, len, lp, 1);
                let held = !run.is_empty();
                let input = if held { run } else { &SILENCE[..] };
                let (used, made) = st.process(input, &mut dst[done * fb..], enc);
                (*read, *frame, done) = (*read + if held { used } else { 0 }, *frame + made / fb, done + made / fb);
                if made == 0 && used == 0 {
                    break;
                }
            }
        }
        dst[done * fb..].fill(0);
        *frame += n - done;
        if let Some(g) = self.flight.out_glide.as_mut() {
            g.started = started;
        }
    }

    /// Copies looped outgoing audio from output frame `from_frame`, read through `held`; silence past the hold.
    fn wrap_out(&self, hold_frames: usize, held: HeldLoop, from_frame: usize, dst: &mut [u8], frames: usize, fb: usize) {
        let mut i = 0;
        let (base, at_hand) = (self.flight.tail_from, self.flight.tail_to - self.flight.tail_from);
        while i < frames {
            let run = held_run((&self.tail[..at_hand], base), &self.seam, from_frame + i, hold_frames, Some(held), fb);
            let k = (frames - i).min(run.len() / fb);
            if k == 0 {
                dst[i * fb..frames * fb].fill(0);
                break;
            }
            dst[i * fb..(i + k) * fb].copy_from_slice(&run[..k * fb]);
            i += k;
        }
    }

    /// Converts incoming-format audio to the output format. `None` when nothing is ready yet. If
    /// conversion fails, drops the converter and lets the ending play unmixed.
    fn converted<H: Host>(&mut self, host: &mut H, input: &[u8]) -> Option<Vec<u8>> {
        let (Some(src), Some(out)) = (self.converter.as_ref().map(|c| c.from), self.out) else { return None };
        let in_frames = input.len() / src.frame_bytes().max(1);
        let need = (((in_frames as u64 * out.rate as u64 / src.rate.max(1) as u64) as usize + 4) * out.frame_bytes()).max(16384);
        let mut b = self.take_pooled(need);
        b.resize(need, 0);
        let rs = &mut self.converter.as_mut().expect("checked").resampler;
        let mut r = rs.process(input, src.encoding, &mut b, out.encoding);
        if r.is_none() {
            b.resize(b.len() * 2 + 16384, 0);
            r = rs.process(input, src.encoding, &mut b, out.encoding);
        }
        let Some((_, made)) = r else {
            host.log(&format!("conversion {} Hz x{} -> {} Hz x{} failed, letting the ending play", src.rate, src.channels, out.rate, out.channels));
            self.recycle(b);
            self.converter = None;
            self.abandon_transition(host, Unmixed::Format);
            return None;
        };
        b.truncate(made);
        if made == 0 {
            self.recycle(b);
            None
        } else {
            Some(b)
        }
    }

    /// The mix is done: arm the mixed-in stream's own staged format (a stream announced ahead of it waits for its own
    /// buffers).
    fn finish_conversion<H: Host>(&mut self, host: &mut H) {
        let id = self.flight.mix_source_id.take();
        self.arm_staged_for(host, id, false);
    }

    /// Timestamp for mixed or stretched output: the engine's own clock in the incoming song's time,
    /// advanced by the song time each frame carries, so a stretch never looks like a jump.
    fn stamp(&mut self, pts_us: i64, frames: usize, pace: f64, out: Format) -> i64 {
        let Some(Clock::From(at) | Clock::At(at)) = self.flight.clock else { return pts_us };
        self.flight.clock = Some(Clock::At(at + span_us(frames, pace, out)));
        at
    }

    fn stretched(&mut self, input: &[u8]) -> Option<Vec<u8>> {
        let st = self.flight.stretch.as_ref()?;
        let fmt = st.format;
        let need = input.len() * 3 + st.s.latency_frames() * fmt.frame_bytes() + 8192;
        let mut buf = self.take_pooled(need);
        buf.resize(need, 0);
        let st = self.flight.stretch.as_mut().expect("checked");
        let mut produced = 0;
        let mut at = 0;
        let fb = fmt.frame_bytes();
        while at < input.len() {
            let (used, made) = st.s.process(&input[at..], &mut buf[produced..], fmt.encoding);
            at += used;
            produced += made;
            if used == 0 && made == 0 {
                break;
            }
        }
        st.fed += (at / fb) as f64;
        // Song time per output frame, including a finished stretcher's last frames.
        let (produced, content) = if st.s.bypassed() {
            self.finish_stretch(&mut buf, produced, fmt)
        } else {
            let content = st.s.take_content();
            st.handed += content;
            (produced, content)
        };
        if produced >= fb {
            self.stretch_pace = content / (produced / fb) as f64;
        }
        buf.truncate(produced);
        if produced == 0 {
            self.recycle(buf);
            None
        } else {
            Some(buf)
        }
    }

    /// After a mix, the incoming track stays in the stretcher until its tempo ramp ends.
    fn stretch_out<H: Host>(&mut self, host: &mut H, buffer: &[u8], pts_us: i64) {
        let Some(out) = self.out else { return };
        // Stamped on the running clock, including the stretcher's final output (stamped 0 it would pull
        // the output's clock back and a later hold would never be released).
        let at = match self.flight.clock {
            Some(Clock::At(at)) => at,
            _ => pts_us,
        };
        let Some(s) = self.stretched(buffer) else { return };
        let o = if self.converting() {
            let c = self.converted(host, &s);
            self.recycle(s);
            match c {
                Some(o) => o,
                None => return,
            }
        } else {
            s
        };
        let frames = o.len() / out.frame_bytes();
        let pace = self.stretch_pace;
        // Finished: the resync belongs to the buffer after this one, back on real timestamps.
        let resync = self.flight.stretch.is_none() && std::mem::take(&mut self.flight.resync_next);
        self.enqueue(o, at, Some(self.offset_us), pace, 1.0);
        self.flight.resync_next |= resync;
        if let Some(Clock::At(at)) = self.flight.clock.as_mut() {
            *at += span_us(frames, pace, out);
        }
    }

    /// Drains the stretcher into `buf` after `produced` bytes and lets it go; returns the bytes made and
    /// the song time they carry.
    fn finish_stretch(&mut self, buf: &mut Vec<u8>, produced: usize, fmt: Format) -> (usize, f64) {
        let Some(Stretch { mut s, .. }) = self.flight.stretch.take() else { return (produced, 0.0) };
        let room = (s.latency_frames() + 4 * crate::automix::stretch::BLOCK) * fmt.frame_bytes();
        if buf.len() < produced + room {
            buf.resize(produced + room, 0);
        }
        let more = s.drain(&mut buf[produced..], fmt.encoding);
        // Back on the track's own timestamps: the output takes the next one as a new reference.
        self.flight.resync_next = true;
        (produced + more, s.take_content())
    }

    /// The stretcher lets go of the song before its ramp ends (the song ended, or its ending is held): what it still
    /// holds of the song goes out, pushed by silence and cut where the song ends, and the song plays on at its own speed
    /// on its own timestamps.
    fn end_stretch<H: Host>(&mut self, host: &mut H) {
        let (Some(out), Some(st)) = (self.out, self.flight.stretch.as_ref()) else { return };
        let (enc, fb) = (st.format.encoding, st.format.frame_bytes());
        let mut left = st.fed - st.handed;
        // At the slowest ratio a song frame is two out, and a few blocks are still on their way.
        let room = ((left.max(0.0) * 2.0) as usize + 4 * crate::automix::stretch::BLOCK) * fb;
        let mut buf = self.take_pooled(room);
        buf.resize(room, 0);
        let Some(Stretch { mut s, .. }) = self.flight.stretch.take() else { return };
        let (mut made, mut content) = (0, 0.0);
        while left > 0.5 && made + fb <= room {
            let (used, m) = s.process(&SILENCE, &mut buf[made..], enc);
            let c = s.take_content();
            let frames = m / fb;
            let keep = if c > left { (left / c * frames as f64).round() as usize } else { frames };
            (made, content, left) = (made + keep * fb, content + c.min(left), left - c);
            if used == 0 && m == 0 {
                break;
            }
        }
        buf.truncate(made);
        let pace = if made >= fb { content / (made / fb) as f64 } else { 1.0 };
        let o = if self.converting() {
            let c = self.converted(host, &buf);
            self.recycle(buf);
            c
        } else {
            Some(buf)
        };
        if let Some(o) = o {
            if matches!(self.flight.phase, Phase::Mix { .. }) {
                self.mix_src(host, &o, 0, pace, out);
                self.recycle(o);
            } else {
                let at = self.stamp(0, o.len() / out.frame_bytes(), pace, out);
                self.enqueue(o, at, Some(self.offset_us), pace, 1.0);
            }
        }
        // The last stretched frames may still be waiting for drum
        // lookahead. Stamp them before letting go of the song clock.
        if !self.drum_input.data.is_empty() {
            self.finish_drum_input(host, out);
        }
        if self.flight.repeat.is_none() {
            self.flight.clock = None;
        }
        self.flight.resync_next = true;
    }

    /// Whether the song flowing reaches its plan's start within `us` of `pts_us`.
    fn reaches_ending<H: Host>(&mut self, host: &mut H, pts_us: i64, us: i64) -> bool {
        let Some((start_us, _)) = self.refresh_plan(host, Some(pts_us - self.offset_us)) else { return false };
        let left = start_us - (pts_us - self.offset_us);
        if let Some(st) = &mut self.flight.stretch {
            st.s.limit_key_return((left.max(0) as f64 * st.format.rate as f64 / 1_000_000.0) as u64);
        }
        us > left
    }

    /// The song flowing plays to its end as it is.
    fn let_play<H: Host>(&mut self, host: &mut H, why: Unmixed) {
        self.flight.ending = Ending::LetGo;
        if let Some(id) = &self.flight.plan_for {
            host.mix_step(id.serial, Step::Unmixed(why, None));
        }
    }

    /// Lets the held audio go unmixed (the next track never came, or the mix was cut short). A cut
    /// mix queues only the song's audio not yet mixed out. The converter is kept.
    fn abandon_transition<H: Host>(&mut self, host: &mut H, why: Unmixed) {
        // One already made and only still to be heard is not given up.
        let given_up = match self.flight.phase {
            Phase::Pass => self.flight.plan_for.as_ref().filter(|_| self.plan().is_some()),
            _ => self.flight.held_id.as_ref(),
        };
        if let Some(id) = given_up {
            let pickup = if matches!(self.flight.phase, Phase::Mix { .. }) { self.flight.pickup_render.take() } else { None };
            host.mix_step(id.serial, Step::Unmixed(why, pickup));
        }
        if let (Phase::Hold(_), Some(Some(_)), Some(id), Some(from)) = (self.flight.phase, &self.flight.parted, &self.flight.held_id, self.flight.held_from_us) {
            let gone_ms = self.plan().and_then(|p| p.mixer.out_unsung_from_ms).unwrap_or(0);
            self.flight.sing_again = Some((id.serial, gone_ms.max((from - self.held_offset_us) / 1000)));
        }
        if let Some(out) = self.out.filter(|_| !self.drum_input.data.is_empty()) {
            self.finish_drum_input(host, out);
        }
        self.flight.release = None;
        if !self.queue.iter().any(|c| c.stream_us.is_none()) {
            self.flight.peaks = None;
            self.flight.peak_history = None;
        }
        self.flight.measure_next = false;
        // The repeats left are dropped, the clock stepping over them; what came after the loop still mixes in.
        if let (Some(r), Some(out)) = (self.flight.repeat, self.out) {
            if let Some(Clock::From(at) | Clock::At(at)) = self.flight.clock.as_mut() {
                *at += span_us(r.left, r.pace, out);
            }
            self.end_repeat(host, r, out);
            // With a part held back, what came after the loop has only now been read ahead.
            if !self.drum_input.data.is_empty() {
                self.finish_drum_input(host, out);
            }
        }
        let (from, end) = match self.flight.phase {
            Phase::Hold(h) => (0, h.len),
            Phase::Mix { len, out: MixOut::Once { read, .. } } => (read.min(len), len),
            Phase::Mix { len, out: MixOut::Bent { read, held, .. } } => (left_in_hold(read, len, held), len),
            Phase::Mix { len, out: MixOut::Looped { frame, held, .. } } => {
                let fb = self.out.map_or(1, |o| o.frame_bytes());
                (left_in_hold(frame, len / fb, Some(held)) * fb, len)
            }
            Phase::Pass => (0, 0),
        };
        if from < end {
            // At its own timestamps (the output keeps its clock from them), after any queued mix.
            let at = match (self.flight.phase, self.flight.mixed_end_us) {
                (Phase::Mix { .. }, Some(end)) => end,
                _ => self.flight.held_from_us.unwrap_or(0),
            };
            self.reach(from, end);
            let base = self.flight.tail_from;
            let mut c = self.take_pooled(end - from);
            c.extend_from_slice(&self.tail[from - base..end - base]);
            self.enqueue(c, at, Some(self.held_offset_us), 1.0, 1.0);
            if let Some(c) = self.queue.back_mut() {
                c.song = self.held_song.clone();
            }
        }
        match self.flight.phase {
            Phase::Hold(_) => host.log("transition abandoned in Hold"),
            Phase::Mix { .. } => host.log("transition abandoned in Mix"),
            Phase::Pass => {}
        }
        // Decoding the last song can finish while the output is still
        // playing a completed mix. Only an interrupted mix loses its cue.
        if self.flight.phase != Phase::Pass {
            self.heard.from = None;
            self.flight.held_from_us = None;
            self.flight.phase = Phase::Pass;
            self.flight.deck = None;
        }
        self.flight.mix_source_id = None;
        // The next buffer of the song flowing does not hold again.
        self.flight.ending = Ending::LetGo;
        self.flight.plan_for = self.playing_id.clone();
    }

    // ---- analysis tap ----

    fn on_new_stream<H: Host>(&mut self, host: &mut H, id: StreamId) {
        self.finish_analysis(host);
        self.current_id = Some(id);
        self.analysis = Analysis::Ask;
    }

    fn feed_analysis<H: Host>(&mut self, host: &mut H, bytes: &[u8], f: Format) {
        let Some(id) = self.current_id.as_ref().filter(|_| !bytes.is_empty()) else { return };
        if let Analysis::Ask = self.analysis {
            self.analysis = match host.wants_analysis(&id.song) {
                Some(expected_ms) => Analysis::On { analyzer: Analyzer::new(f.rate, expected_ms), channels: f.channels, rate: f.rate },
                None => Analysis::Off,
            };
        }
        if let Analysis::On { analyzer, channels, .. } = &mut self.analysis {
            match f.encoding {
                crate::pcm::Encoding::Pcm16 => analyzer.feed_interleaved(bytes.as_chunks::<2>().0, *channels, |b| i16::from_le_bytes(b) as f32 * (1.0 / 32768.0)),
                crate::pcm::Encoding::Float => analyzer.feed_interleaved(bytes.as_chunks::<4>().0, *channels, f32::from_le_bytes),
            }
        }
    }

    /// Hands the stream's analysis to the host; nothing is analysed of it after.
    fn finish_analysis<H: Host>(&mut self, host: &mut H) {
        let Analysis::On { analyzer, channels, rate } = std::mem::replace(&mut self.analysis, Analysis::Off) else { return };
        let Some(id) = self.current_id.as_ref() else { return };
        let frames = analyzer.samples();
        host.analysed(&id.song, analyzer, channels, frames, rate);
    }

    // ---- output queue ----

    /// Queues `data` at `pts_us`, at `pace` song frames a frame and with `gain` still to be applied by the
    /// output; `stream_us` is its song's stream offset (`None` for a mix).
    fn enqueue(&mut self, mut data: Vec<u8>, pts_us: i64, stream_us: Option<i64>, pace: f64, gain: f32) {
        if data.is_empty() {
            self.recycle(data);
            return;
        }
        // This includes the remainder of the last mixed buffer as well
        // as converted, stretched and ordinary incoming audio.
        if let (Some(release), Some(out)) = (&mut self.flight.release, self.out) {
            if !release.apply(&mut data, out, self.mixer.as_mut().map(|(m, ..)| m)) {
                self.flight.release = None;
            }
        }
        self.queue.push_back(Chunk { data, guarded: false, pos: 0, pts_us, resync: self.flight.resync_next, measure: self.flight.measure_next, stream_us, pace, gain, song: self.song.clone() });
        self.flight.resync_next = false;
        self.flight.measure_next = false;
    }

    /// An empty buffer with capacity for `n` bytes, from the pool when one fits.
    fn take_pooled(&mut self, n: usize) -> Vec<u8> {
        let mut b = match self.pool.iter().rposition(|b| b.capacity() >= n) {
            Some(i) => self.pool.swap_remove(i),
            None => Vec::with_capacity(n.max(MIX_BLOCK)),
        };
        b.clear();
        b
    }

    fn copy_of(&mut self, src: &[u8]) -> Vec<u8> {
        let mut b = self.take_pooled(src.len());
        b.extend_from_slice(src);
        b
    }

    fn recycle(&mut self, b: Vec<u8>) {
        let taps = if self.prepared { peak::TAPS } else { 0 };
        if self.pool.len() < taps + POOL_BLOCKS + self.drum_input.data.capacity() / MIX_BLOCK {
            self.pool.push(b);
        }
    }

    /// Sends queued chunks. False when the output would not take everything yet.
    fn drain<D: Downstream>(&mut self, down: &mut D) -> bool {
        loop {
            let mut chunks = self.queue.iter_mut();
            let Some(c) = chunks.next() else { return true };
            if let (false, Some(guard), Some(out)) = (c.guarded, &mut self.flight.peaks, self.out) {
                if c.stream_us.is_none() {
                    // Borrow the start of the next mixed buffer for the
                    // filter. Ask for input while mixing, never on a flush.
                    let next = chunks.take_while(|n| n.stream_us.is_none()).map(|n| n.data.as_slice());
                    let mixing = matches!(self.flight.phase, Phase::Mix { .. });
                    if !guard.process(&mut c.data, next, out, mixing, self.flight.peak_history.as_ref()) {
                        return true;
                    }
                    self.flight.peak_history = None;
                } else if guard.started() && !guard.release(&mut c.data, out) {
                    self.flight.peaks = None;
                }
                c.guarded = true;
            }
            if c.resync && c.pos == 0 {
                down.handle_discontinuity();
                c.resync = false;
            }
            let before = if c.measure { down.position_us(false) } else { None };
            down.media_pace(c.pace);
            down.song_gain(c.gain);
            down.song_facts(&c.song);
            let (taken, used) = down.handle_buffer(&c.data, c.pos, c.pts_us);
            if let (Some(history), Some(out), Some(_)) = (&mut self.flight.peak_history, self.out, c.stream_us) {
                history.push(&c.data[c.pos..c.pos + used], out, c.gain);
            }
            c.pos += used;
            if c.measure {
                // The output jumps its clock to this chunk's time on taking it; if it refused before
                // looking, the next offer is measured again.
                let jump = before.zip(down.position_us(false)).map(|(b, a)| a - b).filter(|j| j.abs() >= CLOCK_JUMP_US);
                if let Some(j) = jump {
                    // The output retimes even the audio already queued ahead of this chunk.
                    for mix in &mut self.buffered {
                        mix.start_us += j;
                        mix.end_us += j;
                    }
                    self.flight.shift = Some(Shift { us: j, until_us: c.pts_us });
                }
                if jump.is_some() || taken {
                    self.flight.mix_from_us = Some(c.pts_us);
                    c.measure = false;
                }
            }
            if !taken {
                return false;
            }
            let c = self.queue.pop_front().expect("front exists");
            self.recycle(c.data);
        }
    }

    /// The position to report to the player, called every few ms. Also the one place that notices a
    /// held ending about to starve the output (the next track is late) and lets it go unmixed.
    pub fn position_us<D: Downstream, H: Host>(&mut self, down: &mut D, host: &mut H, source_ended: bool) -> Option<i64> {
        let Some(at) = down.position_us(source_ended) else { return self.held_from_nothing(host) };
        self.flight.clock_us = Some(at);
        if let (Phase::Hold(h), Some(from)) = (self.flight.phase, self.flight.held_from_us) {
            if from - at < DRY_US && host.now_ms() - h.at_ms > HOLD_GRACE_MS {
                host.log(&format!("transition: nothing to mix in yet with {} ms of sound left, letting the ending play", (from - at) / 1000));
                self.abandon_transition(host, Unmixed::Starved);
                self.drain(down);
            }
        }
        // Held audio counts as played, so the player reads the next track (which it does only near the
        // end) in time to mix it in. Never goes backwards; once the mix starts it stands until the audible
        // position catches up.
        self.reported = self.reported.max(at + self.held_us());
        // The first mixed sample is audible: the clock is now the incoming song's.
        if self.flight.shift.is_some_and(|s| at >= s.until_us) {
            self.flight.shift = None;
        }
        let ear = at - self.flight.shift.map_or(0, |s| s.us);
        let before = *self.heard();
        // Until takeover, show the outgoing side even when the clock is already on the incoming one.
        let incoming_from = self.flight.mix_from_us.filter(|&from| self.flight.shift.is_none() && self.flight.held_from_us.is_some() && at >= from);
        // From when the mix is on its way to the output, or a clock that hardly jumps ends the held song early. After the
        // takeover too while that clock would still read as a place in the held song.
        let Takeover { incoming_us, outgoing_us } = self.flight.takeover;
        let taking_over = self.flight.mix_from_us.zip(self.flight.held_from_us).is_some_and(|(from, held)| at < (from + incoming_us).max(held + outgoing_us));
        match &self.flight.held_id {
            // Exact from the first sample held: a jam's guests start by it.
            Some(id) if self.held_us() > 0 || self.reported > ear + 20_000 || taking_over => {
                let start = self.flight.held_from_us.map(|from| from - self.held_offset_us);
                // Never read the incoming song's clock as the outgoing song's position.
                self.heard.us = match (start, incoming_from) {
                    (Some(start), Some(from)) => start + self.flight.takeover.out_at(at - from, self.heard.next_rate),
                    _ => ear - self.held_offset_us,
                };
                self.heard.until_us = start.map_or(i64::MAX, |start| start + self.flight.takeover.outgoing_us);
                self.heard.at_ms = host.now_ms();
                self.heard.id = Some(id.serial);
            }
            _ => self.heard.id = None,
        }
        // Caught up: later clock wobbles must not revive the held song.
        if self.heard.id.is_none() && self.flight.phase == Phase::Pass && self.flight.shift.is_none() {
            self.flight.held_id = None;
        }
        if self.flight.mix_from_us.is_some() && self.flight.mixed_end_us.is_some_and(|end| at >= end) {
            self.flight.mix_from_us = None;
            // The whole mix was heard; clearing these also stops nori-engine waking for a mix.
            if self.flight.phase == Phase::Pass {
                if let Some(from) = self.heard.from.take() {
                    host.mix_step(from, Step::HeardOut(self.flight.pickup_render.take()));
                }
            }
        }
        self.heard.mixing = self.flight.mix_from_us.is_some_and(|from| at >= from);
        while self.buffered.front().is_some_and(|mix| at >= mix.end_us) {
            if let Some(mix) = self.buffered.pop_front() {
                if let Some(from) = mix.heard.from {
                    host.mix_step(from, Step::HeardOut(mix.pickup_render));
                }
            }
        }
        if let Some(mix) = self.buffered.front_mut() {
            mix.update(at, host.now_ms());
        }
        let after = *self.heard();
        if let Some(from) = after.from.filter(|_| after.mixing && !(before.mixing && before.from == after.from)) {
            host.mix_step(from, Step::Heard);
        }
        if before.id != after.id || before.mixing != after.mixing || (after.mixing && before.from != after.from) {
            host.heard_changed();
        }
        Some(self.reported)
    }

    /// The outgoing side's position while the transition is audible.
    pub(crate) fn mix_position_us(&self) -> Option<i64> {
        if let Some(mix) = self.buffered.front() {
            return mix.heard.mixing.then_some(mix.heard.us);
        }
        if !self.heard.mixing {
            return None;
        }
        let start = self.flight.held_from_us? - self.held_offset_us;
        Some(start + self.flight.takeover.out_at(self.flight.clock_us? - self.flight.mix_from_us?, self.heard.next_rate))
    }

    /// Output time from the last [`TransitionEngine::position_us`] until what is heard changes: a mix's start,
    /// takeover and end and, unless `song_only`, the end of the clock's shift, a held ending caught up.
    pub fn until_heard_changes_us(&self, song_only: bool) -> Option<i64> {
        let at = self.flight.clock_us?;
        if let Some(mix) = self.buffered.front() {
            // Re-evaluate the next hold as soon as this one leaves the output.
            return [Some(mix.start_us), Some(mix.start_us + mix.takeover.incoming_us), Some(mix.end_us)]
                .into_iter().flatten().filter(|&t| t > at).min().map(|t| t - at);
        }
        let takeover = self.flight.mix_from_us.map(|from| from + self.flight.takeover.incoming_us);
        let shift = self.flight.shift;
        let caught_up = self.heard.id.map(|_| self.reported - 20_000 + shift.map_or(0, |s| s.us));
        let more = [shift.map(|s| s.until_us), caught_up].into_iter().filter(|_| !song_only);
        [self.flight.mix_from_us, takeover, self.flight.mixed_end_us].into_iter().chain(more).flatten().filter(|&t| t > at).min().map(|t| t - at)
    }

    /// The output has no position because it was given nothing: everything since a seek into a
    /// transition is being held. Held audio still counts as played (or the next song is never read and
    /// nothing plays), and the audible position is the hold's start.
    fn held_from_nothing<H: Host>(&mut self, host: &mut H) -> Option<i64> {
        let held_us = self.held_us();
        let from = self.flight.held_from_us.filter(|_| held_us > 0)?;
        self.reported = self.reported.max(from + held_us);
        if let Some(id) = self.flight.held_id.as_ref() {
            let start = from - self.held_offset_us;
            self.heard.us = start;
            self.heard.until_us = start + self.flight.takeover.outgoing_us;
            self.heard.at_ms = host.now_ms();
            if self.heard.id != Some(id.serial) {
                self.heard.id = Some(id.serial);
                host.heard_changed();
            }
        }
        Some(self.reported)
    }

    /// The source ended: flush the hold and finish the last analysis. Returns whether everything
    /// queued went to the output.
    pub fn play_to_end_of_stream<D: Downstream, H: Host>(&mut self, down: &mut D, host: &mut H) -> bool {
        if !self.finish_pickup(down, host, PickupFallback::ReaderEnded) { return false; }
        self.end_stretch(host);
        self.abandon_transition(host, Unmixed::SourceEnded);
        self.finish_analysis(host);
        self.drain(down)
    }

    /// Drains, then whether the queue is empty.
    pub fn queue_empty<D: Downstream>(&mut self, down: &mut D) -> bool {
        if !self.queue.is_empty() {
            self.drain(down);
        }
        self.queue.is_empty()
    }

    fn clear<H: Host>(&mut self, host: &mut H) {
        while let Some(c) = self.queue.pop_front() {
            self.recycle(c.data);
        }
        let buffered = self.buffered.iter().map(|mix| (mix.heard.from, mix.pickup_render));
        for (from, pickup) in buffered.chain([(self.heard.from, self.flight.pickup_render)]) {
            if let Some(from) = from {
                host.mix_step(from, Step::Flushed(pickup));
            }
        }
        self.flight = Flight::default();
        self.stash.clear();
        self.pickup_blocks.clear();
        self.unsung = None;
        self.drum_input.clear();
        self.reported = i64::MIN;
        self.stretch_pace = 1.0;
        self.buffered.clear();
        self.heard.from = None;
        if self.heard.mixing {
            self.heard.mixing = false;
            host.heard_changed();
        }
        if self.heard.id.take().is_some() {
            host.heard_changed();
        }
        // The output and formats stay; the converter restarts and staged formats are stale.
        if let Some(c) = self.converter.as_mut() {
            c.resampler.reset();
        }
        self.staged.clear();
        self.pending_format = None;
        // The analyser no longer hears the track continuously.
        self.analysis = Analysis::Off;
    }

    /// A seek or a jump in the queue: drops everything in flight.
    pub fn flush<H: Host>(&mut self, host: &mut H) {
        self.clear(host);
        self.fresh = true;
        self.landing = Landing::Track(None);
    }

    pub(crate) fn land_in_mix(&mut self, phase_us: i64) {
        self.landing = Landing::Mix(phase_us);
    }

    /// Stopped: also forgets the output format and frees buffers.
    pub fn reset<H: Host>(&mut self, host: &mut H) {
        self.clear(host);
        self.converter = None;
        self.ending = None;
        self.out = None;
        self.mixer = None;
        self.drum_input = DrumInput::default();
        self.pool.clear();
        self.prepared = false;
        self.tail = Vec::new();
        self.loop_buf = Vec::new();
        self.seam = Vec::new();
        self.out_stretch = None;
        self.loop_in = Vec::new();
        self.pickup_blocks = VecDeque::new();
        self.stash = Vec::new();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::automix::plan;
    use crate::pcm::Encoding;
    use crate::types::{AutoMixSettings, OutLoop};

    const RATE: u32 = 44_100;
    const FMT: Format = Format { rate: RATE, channels: 2, encoding: Encoding::Pcm16 };

    /// A fake output: records what it takes; the test sets its position.
    #[derive(Default)]
    struct Down {
        /// Some when simulating an active output chain that applies ReplayGain.
        chain_gain: Option<f32>,
        taken: Vec<(Vec<u8>, i64)>,
        configured: Vec<Format>,
        discontinuities: usize,
        position: Option<i64>,
        /// Take at most this many bytes of the next offer.
        take_only: Option<usize>,
        /// Refuse this many offers outright.
        refuse: usize,
        /// Bytes left of a partly taken buffer, which must be offered next (as `pipeline::Sink` requires).
        owed: Option<usize>,
    }

    impl Downstream for Down {
        fn applies_gain(&self) -> bool {
            self.chain_gain.is_some()
        }
        fn song_gain(&mut self, gain: f32) {
            if let Some(g) = &mut self.chain_gain {
                *g = gain;
            }
        }
        fn configure(&mut self, f: Format) {
            self.configured.push(f);
        }
        fn handle_buffer(&mut self, data: &[u8], from: usize, pts_us: i64) -> (bool, usize) {
            let key = data.len() - from;
            if let Some(owed) = self.owed {
                assert_eq!(owed, key, "offered another buffer while one was only partly taken (pipeline::Sink panics here)");
            }
            if self.refuse > 0 {
                self.refuse -= 1;
                return (false, 0);
            }
            let n = self.take_only.take().unwrap_or(usize::MAX).min(data.len() - from);
            let mut chunk = data[from..from + n].to_vec();
            if let Some(gain) = self.chain_gain {
                crate::pcm::scale(&mut chunk, self.configured.last().unwrap().encoding, gain);
            }
            self.taken.push((chunk, pts_us));
            let all = from + n == data.len();
            self.owed = if all { None } else { Some(key - n) };
            (all, n)
        }
        fn handle_discontinuity(&mut self) {
            self.discontinuities += 1;
        }
        fn position_us(&mut self, _: bool) -> Option<i64> {
            self.position
        }
    }

    impl Down {
        fn samples(&self) -> Vec<i16> {
            self.taken.iter().flat_map(|(d, _)| d.as_chunks::<2>().0.iter().map(|&c| i16::from_le_bytes(c))).collect()
        }
    }

    #[derive(Default)]
    struct Host_ {
        plans: std::collections::HashMap<String, Plan>,
        log: Vec<String>,
        now: i64,
        analysed: Vec<String>,
        trace: crate::played::Trace,
    }

    impl Host_ {
        /// Why stream `id` was not mixed, or no further.
        fn unmixed(&self, id: &str) -> Option<Unmixed> {
            self.trace.records().rev().find(|r| r.from.serial == id.as_bytes()[0] as u64)?.unmixed
        }
    }

    impl Host for Host_ {
        fn plan_for(&mut self, id: &ItemKey, _: u64) -> Option<Plan> {
            self.plans.get(&id.id).cloned()
        }
        fn wants_analysis(&mut self, _: &ItemKey) -> Option<u64> {
            Some(0)
        }
        fn analysed(&mut self, id: &ItemKey, _: Analyzer, _: usize, _: u64, _: u32) {
            self.analysed.push(id.id.clone());
        }
        fn log(&mut self, m: &str) {
            self.log.push(m.to_string());
        }
        /// Every test here checks that a mix is played as planned but for the changes told.
        fn mix_step(&mut self, from: u64, step: Step) {
            self.trace.step(from, step);
            for r in self.trace.records().filter(|_| matches!(step, Step::Mixing { .. })) {
                assert_eq!(r.unexplained(), [""; 0], "{r}");
            }
        }
        fn now_ms(&self) -> i64 {
            self.now
        }
    }

    /// Song `id`'s stream; its serial is the id's first byte, so each song here is one stream.
    fn stream(id: &str, f: Format) -> StreamFormat {
        StreamFormat { id: StreamId { song: ItemKey::own(id), seq: id.as_bytes()[0] as u64, serial: id.as_bytes()[0] as u64 }, format: f }
    }

    /// `secs` of a constant stereo 16-bit value at 44.1 kHz.
    fn tone(v: i16, secs: f64) -> Vec<u8> {
        tone_at(v, RATE, secs)
    }

    /// `secs` of a constant stereo 16-bit value at `rate`.
    fn tone_at(v: i16, rate: u32, secs: f64) -> Vec<u8> {
        let frames = (rate as f64 * secs) as usize;
        (0..frames * 2).flat_map(|_| v.to_le_bytes()).collect()
    }

    /// Feeds 44.1 kHz `data` in 4096-byte buffers stamped from `from_us`.
    fn feed(e: &mut TransitionEngine, d: &mut Down, h: &mut Host_, data: &[u8], from_us: i64) {
        feed_in(e, d, h, data, FMT, from_us);
    }

    /// Feeds `data` (at `f`) in 4096-byte buffers stamped from `from_us`.
    fn feed_in(e: &mut TransitionEngine, d: &mut Down, h: &mut Host_, data: &[u8], f: Format, from_us: i64) {
        let mut at = 0;
        while at < data.len() {
            let n = 4096.min(data.len() - at);
            let (all, used) = e.handle_buffer(d, h, &data[at..at + n], from_us + f.us(at));
            assert!(all && used == n, "the fake output takes everything");
            at += n;
        }
    }

    /// A 2 s equal-power fade into `to`, starting `start_us` into the outgoing song.
    fn fade(to: &str, start_us: i64) -> Plan {
        let s = AutoMixSettings { max_transition_s: 2.0, ..Default::default() };
        let mut t = plan::plan(None, None, 60_000, 60_000, &s);
        assert_eq!(t.duration_ms, 2000);
        (t.out_start_ms, t.in_start_ms, t.tempo_ratio, t.keep_pitch, t.tempo_ramp_ms, t.out_loop) = (start_us / 1000, 0, 1.0, true, 0, None);
        Plan { incoming_id: ItemKey::own(to), mixer: t, awaits_analysis: false, parted: None }
    }

    #[test]
    fn mix_entry_preserves_a_continuous_crest_across_fragmented_writes() {
        let mut p = fade("b", 1_000);
        p.mixer.kind = crate::types::TransitionKind::FilterRide;
        // The 80 Hz outgoing tone crests exactly where the mix starts.
        let song: Vec<u8> = (-48..96_000).flat_map(|i| {
            let v = (0.9 * 32768.0 * (std::f64::consts::TAU * i as f64 / 600.0).cos()).round() as i16;
            [v, v].into_iter().flat_map(i16::to_le_bytes)
        }).collect();
        for split in [0, 43, 48] {
            let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
            h.plans.insert("a".into(), p.clone());
            e.configure(&mut d, &mut h, stream("a", F48));
            let (head, rest) = song.split_at(split * F48.frame_bytes());
            for (i, frame) in head.chunks_exact(F48.frame_bytes()).enumerate() {
                feed_in(&mut e, &mut d, &mut h, frame, F48, F48.us(i * F48.frame_bytes()));
            }
            feed_in(&mut e, &mut d, &mut h, rest, F48, F48.us(head.len()));
            e.configure(&mut d, &mut h, stream("b", F48));
            e.handle_discontinuity(&mut d, &mut h);
            d.refuse = 1;
            d.take_only = Some(8);
            for i in 0..24 {
                let pts = 2_001_000 + F48.us(i * 12);
                while !e.handle_buffer(&mut d, &mut h, &[0; 12], pts).0 {}
            }
            let heard = d.samples();
            assert_eq!(&heard[94..96], &[29490, 29490]);
            assert_eq!(&heard[96..98], &[29491, 29491], "split at frame {split}");
        }
    }

    #[test]
    fn mix_entry_tracks_gain_at_acceptance_across_refused_and_partial_writes() {
        let f = Format { channels: 1, encoding: Encoding::Float, ..F48 };
        let mut p = fade("b", 1_000);
        p.mixer.kind = crate::types::TransitionKind::FilterRide;
        let song = 0.9f32.to_le_bytes().repeat(48 + 96_000);
        // A buffer ending at the boundary goes straight to the sink.
        // One crossing it queues its head and holds its tail.
        for (split, chain_gain) in [(48 * f.frame_bytes(), None), (song.len(), Some(1.0))] {
            for accepted in [0, 40, 47] {
                let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
                h.plans.insert("a".into(), p.clone());
                e.configure(&mut d, &mut h, stream("a", f));
                e.set_gain(0.125);
                d.chain_gain = chain_gain;
                if accepted == 0 {
                    d.refuse = 1;
                } else {
                    d.take_only = Some(accepted * f.frame_bytes());
                }
                assert_eq!(e.handle_buffer(&mut d, &mut h, &song[..split], 0), (true, split));
                e.rescale(0, 8.0);
                e.set_gain(1.0);
                feed_in(&mut e, &mut d, &mut h, &song[split..], f, f.us(split));
                e.configure(&mut d, &mut h, stream("b", f));
                e.handle_discontinuity(&mut d, &mut h);
                feed_in(&mut e, &mut d, &mut h, &[0; 8192], f, f.us(song.len()));
                let heard: Vec<_> = d.taken.iter().flat_map(|(data, _)| data.as_chunks::<4>().0.iter().copied().map(f32::from_le_bytes)).collect();
                assert!(heard[..accepted].iter().all(|&x| x == 0.1125));
                assert!(heard[accepted..48].iter().all(|&x| x == 0.9));
                if accepted == 47 {
                    // The real gain step one frame before entry overshoots into the mix.
                    assert!((0.855..0.865).contains(&heard[48]), "{}", heard[48]);
                } else {
                    assert_eq!(heard[48], 0.9);
                }
            }
        }
    }

    #[test]
    fn intersample_peaks_are_linked_across_fragments_and_partial_writes() {
        // A quarter-rate sine halfway between samples. No individual
        // sample exceeds 0.88, but the left channel reconstructs to 1.24.
        let input: Vec<u8> = (0..640).flat_map(|i| {
            let v: i16 = if i < 128 { 4000 } else if i % 4 < 2 { 28800 } else { -28800 };
            [v, v / 4].into_iter().flat_map(i16::to_le_bytes)
        }).collect();
        let render = |chunk: usize| {
            let (mut e, mut d) = (TransitionEngine::new(), Down::default());
            e.out = Some(FMT);
            e.flight.peaks = Some(PeakGuard::new(RATE));
            e.flight.phase = Phase::Mix { len: input.len(), out: MixOut::Once { read: 0, end: input.len() } };
            d.refuse = 1;
            d.take_only = Some(8);
            for (i, data) in input.chunks(chunk).enumerate() {
                e.enqueue(data.to_vec(), FMT.us(i * chunk), None, 1.0, 1.0);
                while !e.drain(&mut d) {}
            }
            e.flight.phase = Phase::Pass;
            while !e.drain(&mut d) {}
            let mixed = d.samples();
            assert_eq!(mixed.len() * 2, input.len());
            assert!(mixed[..160].as_chunks::<2>().0.iter().all(|&p| p == [4000, 1000]));
            for pair in mixed[320..1200].as_chunks::<2>().0 {
                let peak = pair[0].abs() as f32 * std::f32::consts::SQRT_2 / 32768.0;
                assert!((0.8..0.97).contains(&peak), "{peak}");
                assert!((i32::from(pair[0]) - i32::from(pair[1]) * 4).abs() <= 2);
            }
            let solo = tone(20000, 0.4);
            e.enqueue(solo, FMT.us(input.len()), Some(0), 1.0, 1.0);
            assert!(e.drain(&mut d) && e.flight.peaks.is_none());
            let heard = d.samples();
            assert!(heard[mixed.len()] < 20000);
            assert_eq!(heard.last(), Some(&20000));
            heard
        };
        let whole = render(input.len());
        assert_eq!(render(4), whole);
        assert_eq!(render(508), whole);
    }

    /// Beat-locked rates rule the incoming tempo: rising to 1.1 and back over two seconds plays 2.1 s of the song,
    /// after a half-second delay, and each song time maps back to the wall time it is heard at.
    #[test]
    fn rates_rule_the_incoming_time() {
        let mut p = fade("b", 1_000_000);
        p.mixer.in_delay_ms = 500;
        p.mixer.in_rates = [(500.0, 1.0), (1500.0, 1.1), (2500.0, 1.0)].map(|(at_ms, speed)| crate::types::Rate { at_ms, speed }).to_vec();
        let m = &p.mixer;
        assert_eq!(m.in_played_ms(400.0), 0.0, "nothing before the delay");
        assert!((m.in_played_ms(1500.0) - 1050.0).abs() < 1e-6 && (m.in_played_ms(2500.0) - 2100.0).abs() < 1e-6, "{}", m.in_played_ms(2500.0));
        assert!((m.in_played_ms(3500.0) - 3100.0).abs() < 1e-6, "its own speed after the last knot");
        assert!((m.in_ratio_at(1000.0) - 1.05).abs() < 1e-9);
        assert!((m.wall_of_in_song(2100.0) - 2500.0).abs() < 0.01, "{}", m.wall_of_in_song(2100.0));
    }

    #[test]
    fn plans_equal_when_sounding_same() {
        // The engine rebuilds an ending when its plan is not equal to the new one.
        let a = fade("b", 1_000_000);
        let mut b = a.clone();
        (b.mixer.reason, b.mixer.tempo_ramp_beats) = ("beat matching off".into(), 8);
        assert_eq!(a, b, "only the log text differs");
        b.mixer.in_fade_end_ms -= 1;
        assert_ne!(a, b);
    }

    /// Announced before the boundary (this pipeline's order) or after it (media3's).
    #[test]
    fn other_rate_is_converted() {
        for announced_first in [true, false] {
            let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
            e.configure(&mut d, &mut h, stream("a", FMT));
            feed(&mut e, &mut d, &mut h, &tone(1000, 0.5), 0);
            if announced_first {
                e.configure(&mut d, &mut h, stream("b", F48));
                e.handle_discontinuity(&mut d, &mut h);
            } else {
                e.handle_discontinuity(&mut d, &mut h);
                e.configure(&mut d, &mut h, stream("b", F48));
            }
            let before = taken(&d);
            feed_in(&mut e, &mut d, &mut h, &tone_at(500, 48_000, 1.0), F48, 1_000_000);
            assert_eq!(d.configured.len(), 1, "the output stays as it was opened");
            let secs = secs_after(&d, before, FMT);
            assert!((secs - 1.0).abs() < 0.01, "one second of 48 kHz comes out as one second at 44.1: {secs}");
            assert!(h.log.iter().any(|l| l.starts_with("converting 48000 Hz")), "{:?}", h.log);
        }
    }

    #[test]
    fn first_format_after_flush_is_armed() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        e.configure(&mut d, &mut h, stream("a", FMT));
        feed(&mut e, &mut d, &mut h, &tone(1000, 0.3), 0);
        e.flush(&mut h);
        e.configure(&mut d, &mut h, stream("b", F48));
        assert!(h.log.iter().any(|l| l.starts_with("converting 48000 Hz")), "{:?}", h.log);
        let before = taken(&d);
        feed_in(&mut e, &mut d, &mut h, &sine(HZ, 48_000, 1.25, 0), F48, 0);
        assert_eq!(d.configured, [FMT], "the output stays at 44.1 kHz");
        let secs = secs_after(&d, before, FMT);
        assert!((secs - 1.25).abs() < 0.01, "1.25 s of audio after the flush took {secs} s");
        let hz = last_second_hz(&d, FMT);
        assert!((hz - HZ).abs() < 1.0, "converted audio played at {hz} Hz");
    }

    #[test]
    fn fade_mixes_next_track_into_hold() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        h.plans.insert("a".into(), fade("b", 1_000_000));
        e.configure(&mut d, &mut h, stream("a", FMT));
        feed(&mut e, &mut d, &mut h, &tone(8000, 3.0), 0);
        assert!(h.log.iter().any(|l| l.starts_with("holding the ending")), "{:?}", h.log);
        let passed = d.samples().len();
        assert_eq!(passed, FMT.bytes(1_000_000) / 2, "only the part before the transition went out");
        e.configure(&mut d, &mut h, stream("b", FMT));
        e.handle_discontinuity(&mut d, &mut h);
        feed(&mut e, &mut d, &mut h, &tone(-8000, 3.0), 3_000_000);
        let s = d.samples();
        let frames = s.len() / 2;
        // 1 s alone, 2 s mixed, then the rest of b: the held second of a past the fade is skipped.
        assert_eq!(frames, (RATE as f64 * (1.0 + 3.0)) as usize);
        let mid = (RATE as usize * 2) * 2;
        assert!(s[mid].abs() < 8000, "the middle of the fade is a mix, not either track: {}", s[mid]);
        assert_eq!(s[..passed].iter().copied().collect::<std::collections::HashSet<_>>().len(), 1);
        assert!(s[s.len() - 10..].iter().all(|&v| v == -8000), "b plays alone after the fade");
        assert_eq!(d.discontinuities, 1, "one resync, for the mix's timestamps");
        assert_eq!(e.heard().from, Some(b'a' as u64));
    }

    #[test]
    fn drum_lookahead_keeps_the_incoming_clock_across_fragments_and_eof() {
        let mut p = fade("b", 1_000_000);
        p.mixer.kind = crate::types::TransitionKind::FilterRide;
        p.mixer.held_back = Some(crate::types::HeldBack { part: crate::types::Part::Drums, from_ms: 0, at_ms: 1500, db: -24.0 });
        let song: Vec<u8> = (0..3 * RATE).flat_map(|i| {
            let t = i as f64 / RATE as f64;
            let v = (6000.0 * (std::f64::consts::TAU * t * (220.0 + 20.0 * t)).sin()) as i16;
            [v, -v].into_iter().flat_map(i16::to_le_bytes)
        }).collect();
        // A whole song, a cut in the middle of the hold, and less than one window.
        for end in [song.len(), FMT.bytes(830_000), 1024] {
            let mut mixer = Mixer::new(RATE, 2);
            mixer.configure(&p.mixer);
            let mut want = vec![0; end.max(FMT.bytes(2_000_000))];
            mixer.process_bytes(&mut want, &song[..end], FMT.encoding);

            let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
            h.plans.insert("a".into(), p.clone());
            e.configure(&mut d, &mut h, stream("a", FMT));
            feed(&mut e, &mut d, &mut h, &tone(0, 3.0), 0);
            d.taken.clear();
            e.configure(&mut d, &mut h, stream("b", FMT));
            e.handle_discontinuity(&mut d, &mut h);
            d.refuse = 2;
            d.take_only = Some(8);
            let mut at = 0;
            for frames in [1, 63, 64, 65, 4095, 8193, 117].into_iter().cycle() {
                let to = end.min(at + frames * FMT.frame_bytes());
                let (_, used) = e.handle_buffer(&mut d, &mut h, &song[at..to], 3_000_000 + FMT.us(at));
                at += used;
                if at == end {
                    break;
                }
            }
            while !e.play_to_end_of_stream(&mut d, &mut h) {}
            let heard: Vec<_> = d.taken.iter().flat_map(|(v, _)| v.iter().copied()).collect();
            assert_eq!(d.taken[0].1, 3_000_000);
            assert_eq!(heard.len(), want.len());
            assert_eq!(heard.iter().zip(&want).position(|(a, b)| a != b), None, "cut at {end}");
        }
    }

    /// The next song comes without its singer where that was worked out in time. Where it was not, the mixer turns the
    /// singer down as it does any second voice.
    #[test]
    fn the_next_song_comes_without_its_singer_or_with_them_turned_down() {
        let voice = crate::types::HeldBack { part: crate::types::Part::Voice, from_ms: 0, at_ms: 1500, db: -60.0 };
        let song = tone(4000, 6.0);
        let heard = |passage: Option<Arc<Passage>>| {
            let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
            let mut p = fade("b", 1_000_000);
            p.mixer.held_back = Some(voice);
            h.plans.insert("a".into(), p);
            e.configure(&mut d, &mut h, stream("a", FMT));
            feed(&mut e, &mut d, &mut h, &tone(0, 3.0), 0);
            d.taken.clear();
            e.configure(&mut d, &mut h, stream("b", FMT));
            e.set_unsung(passage);
            e.handle_discontinuity(&mut d, &mut h);
            e.set_output_stream_offset_us(3_000_000);
            feed(&mut e, &mut d, &mut h, &song, 3_000_000);
            assert!(e.play_to_end_of_stream(&mut d, &mut h));
            d.taken.iter().flat_map(|(v, _)| v.iter().copied()).collect::<Vec<u8>>()
        };
        let mixed = |plan: TransitionPlan, song: &[u8]| {
            let mut mixer = Mixer::new(RATE, 2);
            mixer.configure(&plan);
            let mut out = vec![0; song.len()];
            mixer.process_bytes(&mut out, song, FMT.encoding);
            out
        };
        let p = TransitionPlan { held_back: Some(voice), ..fade("b", 1_000_000).mixer };
        // Without the singer nothing is left of this song: it rises to itself up to where the singer comes in.
        let passage = Passage::silent(Spans::of(&p), RATE, 2);
        let mut unsung = song.clone();
        Quiet::new(passage.clone(), Spans::of(&p), RATE, 2).unwrap().apply(&mut unsung, 0, 1.0, FMT.encoding);
        assert!(unsung[..FMT.bytes(1_100_000)].iter().all(|&b| b == 0) && unsung[FMT.bytes(1_500_000)..] == song[FMT.bytes(1_500_000)..]);
        let whole = TransitionPlan { held_back: None, ..p.clone() };
        assert!(heard(Some(passage)) == mixed(whole, &unsung));
        let down = mixed(p.clone(), &song);
        assert!(heard(None) == down && down != mixed(TransitionPlan { held_back: None, ..p.clone() }, &song));
        assert!(heard(Some(Passage::new((0, 5_000)))) == down, "not ready yet");
        assert!(heard(Some(Passage::silent(Spans::of(&p), 48_000, 2))) == down, "of another copy of the song");
    }

    /// The old song's ending is held without its singer where that is at hand. Where it is not, as in a plan another device
    /// made, they are turned down. Once the next song never comes, they are back.
    #[test]
    fn an_ending_is_held_without_its_singer_or_with_them_turned_down() {
        let plan = || {
            let mut p = fade("b", 1_000_000);
            p.mixer.out_unsung_from_ms = Some(1_500);
            p
        };
        let song = tone(4000, 3.0);
        let heard = |ending: Option<Arc<Passage>>, mixer: Option<TransitionPlan>, song: &[u8], gain: f32| {
            let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
            h.plans.insert("a".into(), Plan { mixer: mixer.unwrap_or(plan().mixer), ..plan() });
            e.set_ending(ending);
            e.configure(&mut d, &mut h, stream("a", FMT));
            e.set_gain(gain);
            feed(&mut e, &mut d, &mut h, song, 0);
            e.configure(&mut d, &mut h, stream("b", FMT));
            e.handle_discontinuity(&mut d, &mut h);
            e.set_gain(1.0);
            e.set_output_stream_offset_us(3_000_000);
            feed(&mut e, &mut d, &mut h, &tone(0, 4.0), 3_000_000);
            assert!(e.play_to_end_of_stream(&mut d, &mut h));
            d.taken.iter().flat_map(|(v, _)| v.iter().copied()).collect::<Vec<u8>>()
        };
        let spans = Spans::ending(&plan().mixer);
        let ending = Passage::silent(spans, RATE, 2);
        let mut unsung = song.clone();
        Quiet::new(ending.clone(), spans, RATE, 2).unwrap().for_good().apply(&mut unsung, 0, 1.0, FMT.encoding);
        assert!(unsung[..FMT.bytes(1_500_000)] == song[..FMT.bytes(1_500_000)] && unsung[FMT.bytes(1_700_000)..].iter().all(|&b| b == 0));
        let whole = TransitionPlan { out_unsung_from_ms: None, ..plan().mixer };
        assert!(heard(Some(ending.clone()), None, &song, 1.0) == heard(None, Some(whole.clone()), &unsung, 1.0));
        let quieter = heard(Some(ending.clone()), None, &song, 0.5);
        assert!(quieter[FMT.bytes(1_700_000)..].iter().all(|&b| b == 0), "at its own gain too");
        let mut down = plan().mixer;
        crate::automix::mixer::sink_singer(&mut down);
        assert!(down.out_unsung_from_ms.is_none() && down.out_eq.unwrap().mid.unwrap().window.start_ms == 500, "{down:?}");
        let turned = heard(None, Some(down), &song, 1.0);
        assert!(heard(None, None, &song, 1.0) == turned && turned != heard(None, Some(whole), &song, 1.0));

        // No sound left to hold behind: the song plays on.
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        h.plans.insert("a".into(), plan());
        e.set_ending(Some(ending));
        e.configure(&mut d, &mut h, stream("a", FMT));
        feed(&mut e, &mut d, &mut h, &song[..FMT.bytes(900_000)], 0);
        feed(&mut e, &mut d, &mut h, &song[FMT.bytes(900_000)..FMT.bytes(2_000_000)], 900_000);
        assert!(e.holding());
        e.abandon_transition(&mut h, Unmixed::SourceEnded);
        feed(&mut e, &mut d, &mut h, &song[FMT.bytes(2_000_000)..], 2_000_000);
        let out: Vec<u8> = d.taken.iter().flat_map(|(v, _)| v.iter().copied()).collect();
        assert_eq!(out.len(), song.len());
        let quiet = |from: i64, to: i64| out[FMT.bytes(from * 1000)..FMT.bytes(to * 1000)].iter().all(|&b| b == 0);
        assert!(quiet(1_700, 2_000) && !quiet(2_100, 2_200) && out[FMT.bytes(2_401_000)..] == song[FMT.bytes(2_401_000)..]);
    }

    /// What is kept of the incoming song goes out with the pace it came in with, not the newest one's.
    #[test]
    fn kept_input_keeps_its_pace() {
        let mut input = DrumInput::default();
        for pace in [1.0, 1.0, 1.04, 1.08] {
            input.push(&[0; 100], pace);
        }
        assert_eq!(input.paces.len(), 3);
        assert_eq!(input.pace_of(200), 1.0);
        assert!((input.pace_of(150) - (100.0 * 1.04 + 50.0 * 1.08) / 150.0).abs() < 1e-12);
        for i in 0..2 * PACES {
            input.push(&[0; 100], 1.0 + 0.001 * (i % 2) as f64);
        }
        assert_eq!(input.paces.len(), PACES);
        assert!((input.pace_of(50 + 200 * PACES) - 1.0005).abs() < 1e-4);
    }

    #[test]
    fn seeking_during_a_drum_hold_discards_the_old_lookahead() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        let mut p = fade("b", 1_000_000);
        p.mixer.held_back = Some(crate::types::HeldBack { part: crate::types::Part::Drums, from_ms: 0, at_ms: 1500, db: -24.0 });
        h.plans.insert("a".into(), p.clone());
        e.configure(&mut d, &mut h, stream("a", FMT));
        feed(&mut e, &mut d, &mut h, &tone(0, 3.0), 0);
        e.configure(&mut d, &mut h, stream("b", FMT));
        e.handle_discontinuity(&mut d, &mut h);
        feed(&mut e, &mut d, &mut h, &tone(-8000, 0.4), 3_000_000);
        assert!(!e.drum_input.data.is_empty());

        e.flush(&mut h);
        d.taken.clear();
        e.configure(&mut d, &mut h, stream("a", FMT));
        feed(&mut e, &mut d, &mut h, &tone(0, 1.5), 1_500_000);
        e.configure(&mut d, &mut h, stream("b", FMT));
        e.handle_discontinuity(&mut d, &mut h);
        let song = [tone(-2000, 0.5), tone(4000, 2.0)].concat();
        feed(&mut e, &mut d, &mut h, &song, 3_000_000);
        assert!(e.play_to_end_of_stream(&mut d, &mut h));

        let mut mixer = Mixer::new(RATE, 2);
        mixer.configure(&p.mixer);
        mixer.seek(u64::from(RATE / 2));
        let mut want = vec![0; FMT.bytes(2_000_000)];
        mixer.process_bytes(&mut want, &song[FMT.bytes(500_000)..], FMT.encoding);
        let heard: Vec<_> = d.taken.iter().flat_map(|(v, _)| v.iter().copied()).collect();
        // Packet time and the skipped part of the packet round separately.
        assert!(d.taken[0].1.abs_diff(3_500_000) <= 1);
        assert_eq!(heard.len(), want.len());
        assert_eq!(heard.iter().zip(want).position(|(a, b)| *a != b), None);
    }

    #[test]
    fn a_cut_during_a_keyed_drum_hold_drains_on_the_incoming_clock() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        let mut p = fade("b", 1_000_000);
        p.mixer.in_key = Some(crate::types::KeyShift { semitones: 2.0, ramp_ms: 8000 });
        p.mixer.held_back = Some(crate::types::HeldBack { part: crate::types::Part::Drums, from_ms: 0, at_ms: 1500, db: -24.0 });
        p.mixer.in_delay_ms = 220;
        h.plans.insert("a".into(), p);
        e.configure(&mut d, &mut h, stream("a", FMT));
        feed(&mut e, &mut d, &mut h, &tone(0, 3.0), 0);
        d.taken.clear();
        e.configure(&mut d, &mut h, stream("b", FMT));
        e.handle_discontinuity(&mut d, &mut h);
        e.set_output_stream_offset_us(3_000_000);
        feed(&mut e, &mut d, &mut h, &tone(4000, 0.8), 3_000_000);
        assert!(e.play_to_end_of_stream(&mut d, &mut h));
        let mut bytes = 0;
        for (c, at) in &d.taken {
            let want = 2_780_000 + FMT.us(bytes);
            assert!(at.abs_diff(want) < 2000, "timestamp {at}, expected {want}");
            bytes += c.len();
        }
        assert_eq!(bytes, FMT.bytes(2_000_000));
    }

    #[test]
    fn a_gain_change_reaches_audio_already_read_by_the_separator() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        let mut p = fade("b", 1_000_000);
        p.mixer.held_back = Some(crate::types::HeldBack { part: crate::types::Part::Drums, from_ms: 0, at_ms: 1500, db: -24.0 });
        h.plans.insert("a".into(), p);
        e.configure(&mut d, &mut h, stream("a", FMT));
        feed(&mut e, &mut d, &mut h, &tone(0, 3.0), 0);
        e.configure(&mut d, &mut h, stream("b", FMT));
        e.handle_discontinuity(&mut d, &mut h);
        e.set_output_stream_offset_us(3_000_000);
        feed(&mut e, &mut d, &mut h, &tone(6000, 0.5), 3_000_000);
        assert!(!e.drum_input.data.is_empty());
        e.rescale(3_000_000, 0.0);
        d.taken.clear();
        feed(&mut e, &mut d, &mut h, &tone(0, 0.2), 3_500_000);
        assert!(!d.taken.is_empty() && d.samples().iter().all(|v| v.abs() <= 1));
    }

    #[test]
    fn refused_first_chunk_resyncs_once() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        h.plans.insert("a".into(), fade("b", 1_000_000));
        e.configure(&mut d, &mut h, stream("a", FMT));
        feed(&mut e, &mut d, &mut h, &tone(8000, 3.0), 0);
        e.configure(&mut d, &mut h, stream("b", FMT));
        e.handle_discontinuity(&mut d, &mut h);
        d.refuse = 3;
        let b = tone(-8000, 0.1);
        e.handle_buffer(&mut d, &mut h, &b[..4096], 3_000_000);
        assert!(d.refuse < 3, "the output refused the first chunk");
        while d.refuse > 0 {
            e.drain(&mut d);
        }
        assert!(e.drain(&mut d), "and takes it in the end");
        assert_eq!(d.discontinuities, 1, "one resync for the mix, however often the first chunk was offered");
    }

    /// The incoming song's frame number as its sample on both channels, so a dropped or repeated stretch shows.
    fn ramp(frames: usize) -> Vec<u8> {
        (0..frames).flat_map(|f| [(f % 20_000) as i16; 2]).flat_map(i16::to_le_bytes).collect()
    }

    #[test]
    fn outro_loop_mix_keeps_incoming_past_the_window() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        let mut p = fade("b", 1_000_000);
        p.mixer.out_loop = Some(OutLoop { at_ms: 0, ms: 500, rounds: None });
        h.plans.insert("a".into(), p);
        e.configure(&mut d, &mut h, stream("a", FMT));
        feed(&mut e, &mut d, &mut h, &tone(8000, 3.0), 0);
        let passed = d.samples().len() / 2;
        e.configure(&mut d, &mut h, stream("b", FMT));
        e.handle_discontinuity(&mut d, &mut h);
        let incoming = 3 * RATE as usize;
        feed(&mut e, &mut d, &mut h, &ramp(incoming), 3_000_000);
        let s = d.samples();
        assert_eq!(s.len() / 2, passed + incoming, "the whole incoming song plays once");
        let window = 2 * RATE as usize;
        let after = &s[(passed + window) * 2..];
        assert!(after.chunks(2).enumerate().all(|(i, f)| f == [((window + i) % 20_000) as i16; 2]), "the incoming song goes on right where the window ends");
    }

    /// The next song ends inside a looped mix: what was looped is not played again after it (the outgoing song
    /// heard once more, as if repeated).
    #[test]
    fn a_cut_looped_mix_does_not_replay_the_loop() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        let mut p = fade("b", 1_000_000);
        p.mixer.out_loop = Some(OutLoop { at_ms: 0, ms: 500, rounds: None });
        h.plans.insert("a".into(), p);
        e.configure(&mut d, &mut h, stream("a", FMT));
        feed(&mut e, &mut d, &mut h, &tone(8000, 3.0), 0);
        let passed = d.samples().len() / 2;
        e.configure(&mut d, &mut h, stream("b", FMT));
        e.handle_discontinuity(&mut d, &mut h);
        feed(&mut e, &mut d, &mut h, &tone(-8000, 0.8), 3_000_000);
        assert!(e.play_to_end_of_stream(&mut d, &mut h));
        let s = d.samples();
        assert_eq!(s.len() / 2 - passed, (0.8 * RATE as f64) as usize, "only the mix that was made plays");
        assert!(!s[s.len() - 200..].iter().all(|&v| v == 8000), "the loop is not heard again after it");
    }

    /// An outgoing loop after the song's own time: the mix's first quarter second of it plays once, then the quarter
    /// after it round until the mix ends; with one round more instead, the song goes on from the slice's end. Frame by
    /// frame as the card heard it: the left channel counts frames, the right is constant, so their ratio names the frame
    /// whatever the mix's gains.
    #[test]
    fn an_outgoing_loop_plays_its_own_time_first_and_can_go_on() {
        let q = RATE as usize / 4;
        for rounds in [None, Some(1)] {
            let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
            let mut p = fade("b", 1_000_000);
            p.mixer.out_loop = Some(OutLoop { at_ms: 250, ms: 250, rounds });
            h.plans.insert("a".into(), p);
            e.configure(&mut d, &mut h, stream("a", FMT));
            let counted: Vec<u8> = (0..3 * RATE as usize).flat_map(|f| [(f % 20_000) as i16, 20_000]).flat_map(i16::to_le_bytes).collect();
            feed(&mut e, &mut d, &mut h, &counted, 0);
            let passed = d.samples().len() / 2;
            assert_eq!(passed, RATE as usize, "{rounds:?}: the song plays alone to the mix");
            e.configure(&mut d, &mut h, stream("b", FMT));
            e.handle_discontinuity(&mut d, &mut h);
            feed(&mut e, &mut d, &mut h, &tone(0, 3.0), 3_000_000);
            let s = d.samples();
            let heard = |i: usize| match rounds {
                _ if i < q => i,
                Some(n) if i >= q * (n as usize + 2) => i - n as usize * q,
                _ => q + (i - q) % q,
            };
            // The last frames of a round another follows are its seam (`an_outgoing_loop_wraps_without_a_step`).
            let seam = |i: usize| i >= q && rounds.is_none_or(|n| (i - q) / q < n as usize) && (i - q) % q >= q - seam_frames(RATE);
            // Where the fade has the song loud enough to read.
            for i in (0..3 * RATE as usize / 2).filter(|&i| !seam(i)) {
                let want = ((passed + heard(i)) % 20_000) as f64;
                let (l, r) = (s[(passed + i) * 2] as f64, s[(passed + i) * 2 + 1] as f64);
                let got = l / r * 20_000.0;
                assert!((got - want).abs() <= 2.0 + 20_000.0 / r, "{rounds:?}: frame {i} of the mix is {got:.0}, not {want}");
            }
        }
    }

    /// The largest step between two frames on the left channel of `s` (interleaved stereo).
    fn largest_step(s: &[i16]) -> f64 {
        s.iter().step_by(2).collect::<Vec<_>>().windows(2).map(|w| (*w[1] as f64 - *w[0] as f64).abs()).fold(0.0, f64::max)
    }

    /// The largest step a seamed loop of `len` frames of a 55 Hz sine at 8000 can make: the sine's own, plus the
    /// seam's crossfade between the sine and itself shifted by `len` (at most their gap times the raised cosine's
    /// steepest step, π/2n), plus rounding. A hard wrap steps by up to the whole gap.
    fn seam_bound(len: usize) -> f64 {
        let own = 8000.0 * std::f64::consts::TAU * 55.0 / RATE as f64;
        let gap = 2.0 * 8000.0 * (std::f64::consts::PI * (len as f64 * 55.0 / RATE as f64).fract()).sin().abs();
        own + gap * std::f64::consts::PI / (2.0 * seam_frames(RATE) as f64) + 3.0
    }

    /// A quarter-second outgoing loop of a 55 Hz sine (13.75 periods, so a hard wrap jumps a quarter period), after
    /// the song's own time, at the hold's start, and released after its rounds: no step at its seams larger than
    /// [`seam_bound`].
    #[test]
    fn an_outgoing_loop_wraps_without_a_step() {
        let q = RATE as usize / 4;
        for (at_ms, rounds) in [(250, None), (0, None), (250, Some(2))] {
            let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
            let mut p = fade("b", 1_000_000);
            p.mixer.out_loop = Some(OutLoop { at_ms, ms: 250, rounds });
            h.plans.insert("a".into(), p);
            e.configure(&mut d, &mut h, stream("a", FMT));
            feed(&mut e, &mut d, &mut h, &sine(55.0, RATE, 3.0, 0), 0);
            e.configure(&mut d, &mut h, stream("b", FMT));
            e.handle_discontinuity(&mut d, &mut h);
            feed(&mut e, &mut d, &mut h, &tone(0, 3.0), 3_000_000);
            let step = largest_step(&d.samples());
            assert!(step <= seam_bound(q), "at {at_ms} ms, {rounds:?}: a step of {step:.0}, over {:.0}", seam_bound(q));
        }
    }

    /// The next song ends inside a mix with an outgoing loop: what is left of the ending plays out once after the mix
    /// that was made. Cut in the song's own time before the loop: the rest of it and the slice. Cut in a released
    /// loop's rounds: the song from the slice's end on, the slice not again. Cut in an endless loop at the hold's start:
    /// nothing, not the song its seam was held for.
    #[test]
    fn a_cut_mix_plays_the_rest_of_its_ending_once() {
        // (loop, the song from where it goes on after the cut, s; what the ending holds, s)
        let cases = [
            (OutLoop { at_ms: 1_000, ms: 250, rounds: None }, 0.6, 1.25),
            (OutLoop { at_ms: 250, ms: 250, rounds: Some(2) }, 0.5, 1.5),
            (OutLoop { at_ms: 0, ms: 250, rounds: None }, 0.25, 0.25),
        ];
        for (l, on_s, held_s) in cases {
            let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
            let mut p = fade("b", 1_000_000);
            p.mixer.out_loop = Some(l);
            h.plans.insert("a".into(), p);
            e.configure(&mut d, &mut h, stream("a", FMT));
            feed(&mut e, &mut d, &mut h, &ramp(3 * RATE as usize), 0);
            let passed = d.samples().len() / 2;
            e.configure(&mut d, &mut h, stream("b", FMT));
            e.handle_discontinuity(&mut d, &mut h);
            let mixed = (0.6 * RATE as f64) as usize;
            feed(&mut e, &mut d, &mut h, &tone(0, 0.6), 3_000_000);
            assert!(e.play_to_end_of_stream(&mut d, &mut h));
            let s = d.samples();
            let on = (on_s * RATE as f64) as usize;
            let rest = (held_s * RATE as f64) as usize - on;
            assert_eq!(s.len() / 2, passed + mixed + rest, "{l:?}: the mix, then the rest of the ending once");
            let after = &s[(passed + mixed) * 2..];
            assert!(after.chunks(2).enumerate().all(|(j, f)| f[0] as usize == (passed + on + j) % 20_000), "{l:?}: the song goes on from {on_s} s");
        }
    }

    /// The incoming song's first quarter second of the mix looped twice, at its own speed and slowed 3 %: it
    /// plays three times, then the song goes on after it, on a clock that never steps back and ends at the
    /// song's own time.
    #[test]
    fn an_incoming_loop_repeats_its_opening_then_goes_on() {
        for ratio in [1.0, 0.97] {
            let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
            let mut p = fade("b", 1_000_000);
            (p.mixer.tempo_ratio, p.mixer.in_loop) = (ratio, Some(crate::types::InLoop { ms: 250, repeats: 2 }));
            h.plans.insert("a".into(), p);
            e.configure(&mut d, &mut h, stream("a", FMT));
            feed(&mut e, &mut d, &mut h, &tone(0, 3.0), 0);
            let (passed, mixed_from) = (d.samples().len() / 2, d.taken.len());
            e.configure(&mut d, &mut h, stream("b", FMT));
            e.handle_discontinuity(&mut d, &mut h);
            let b = [tone(4000, 0.25), tone(-4000, 2.75)].concat();
            feed(&mut e, &mut d, &mut h, &b, 3_000_000);
            assert!(e.play_to_end_of_stream(&mut d, &mut h));
            let s = d.samples();
            let l = RATE as usize / 4;
            // The mix plays 2 s for (2 s - 2 loops) x ratio of b; the rest at its own speed.
            let expected = 2.0 + 3.0 - (2.0 - 0.5) * ratio;
            let made = (s.len() / 2 - passed) as f64 / RATE as f64;
            assert!((made - expected).abs() < 0.005, "ratio {ratio}: all of b plays, and the loop twice more: {made} s");
            let mix: Vec<i16> = s[passed * 2..].iter().step_by(2).copied().collect();
            // Each repeat starts with its seam, faded in from what followed the slice.
            let seamed = |i: usize| i % l < seam_frames(RATE);
            assert!((l / 2..3 * l).filter(|&i| !seamed(i)).all(|i| mix[i] > 100), "ratio {ratio}: the opening three times");
            assert!(mix[3 * l + 2048..].iter().all(|&v| v < -100), "ratio {ratio}: then the rest of b");
            let pts: Vec<i64> = d.taken[mixed_from..].iter().map(|(_, at)| *at).collect();
            assert!(pts.windows(2).all(|w| w[0] <= w[1]), "ratio {ratio}: the clock never steps back: {pts:?}");
            let (last, at) = d.taken.last().expect("b played");
            assert!((at + FMT.us(last.len()) - 6_000_000).abs() < 2_000, "ratio {ratio}: b ends at its own time: {at}");
        }
    }

    fn pickup_plan(repeats: i32) -> Plan {
        let mut p = fade("b", 1_000_000);
        let m = &mut p.mixer;
        m.in_loop = Some(crate::types::InLoop { ms: 1_600, repeats });
        m.kind = crate::types::TransitionKind::BeatMatched;
        m.loop_pickup = Some(crate::types::LoopPickup { cue_ms: 0, slice_ms: 1_600, tempo_ratio: 1.0 });
        m.duration_ms = 7_000;
        m.out_fade_end_ms = 7_000;
        p
    }

    fn pickup_mix(p: Plan, incoming: Format) -> (TransitionEngine, Down, Host_) {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        h.plans.insert("a".into(), p);
        e.configure(&mut d, &mut h, stream("a", FMT));
        feed(&mut e, &mut d, &mut h, &tone(0, 8.0), 0);
        d.taken.clear();
        e.configure(&mut d, &mut h, stream("b", incoming));
        e.handle_discontinuity(&mut d, &mut h);
        assert!(e.flight.repeat.is_some());
        (e, d, h)
    }

    #[test]
    fn the_repeated_pickup_is_absent_through_the_seam_and_plays_whole_at_the_end() {
        for (repeats, f) in [(2, FMT), (3, F48)] {
            let (mut e, mut d, mut h) = pickup_mix(pickup_plan(repeats), f);
            let cap = e.loop_in.capacity();
            // The marker begins 10 ms before the wrap and continues beyond the seam.
            let song = [tone_at(4_000, f.rate, 1.59), tone_at(-4_000, f.rate, 0.2), tone_at(4_000, f.rate, 6.21)].concat();
            feed_in(&mut e, &mut d, &mut h, &song, f, 8_000_000);
            assert!(e.play_to_end_of_stream(&mut d, &mut h));
            // Never grown while it played, and let go of once the mix is over.
            assert!([0, cap].contains(&e.loop_in.capacity()));
            d.position = e.flight.mixed_end_us;
            e.position_us(&mut d, &mut h, true);
            let r = h.trace.records().next().unwrap();
            assert_eq!(r.pickup, Some(PickupRender::Borrowed { wraps: repeats as u8, partial_frames: 0 }), "{r}");
            let mix = d.samples();
            let slice = RATE as usize * 16 / 10 * 2;
            let word = (repeats as usize + 1) * slice - RATE as usize / 100 * 2;
            let tolerance = if f == FMT { 0 } else { 200 };
            assert!(mix[slice / 2..word - tolerance].iter().all(|&x| x > 100));
            assert!(mix[word + tolerance..word + RATE as usize * 2 / 5 - tolerance].iter().all(|&x| x < -100));
            assert!(mix[word + RATE as usize * 2 / 5 + tolerance..].iter().all(|&x| x > 100));
        }
    }

    #[test]
    fn repeated_pickup_waits_for_a_complete_seam_and_survives_backpressure() {
        let song = [tone(4_000, 1.59), tone(-4_000, 0.04)].concat();
        let hear = |n: usize, protect: bool, split: bool| {
            let mut p = pickup_plan(2);
            if !protect { p.mixer.loop_pickup = None; }
            let (mut e, mut d, mut h) = pickup_mix(p, FMT);
            let last = n - FMT.frame_bytes();
            feed(&mut e, &mut d, &mut h, &song[..last], 8_000_000);
            if split { d.take_only = Some(4); }
            assert!(e.handle_buffer(&mut d, &mut h, &song[last..n], 8_000_000 + FMT.us(last)).0);
            while !e.play_to_end_of_stream(&mut d, &mut h) {}
            assert!(e.flight.repeat.is_none() && e.stash.is_empty());
            let r = h.trace.records().next().unwrap();
            let expected = if n == song.len() {
                PickupRender::Borrowed { wraps: 2, partial_frames: 0 }
            } else {
                PickupRender::Original { why: PickupFallback::ReaderEnded, captured_frames: n / FMT.frame_bytes() }
            };
            assert_eq!(r.pickup, protect.then_some(expected), "{r}");
            d.samples()
        };
        for n in [FMT.bytes(1_590_000), FMT.bytes(1_600_000), song.len() - 4] {
            assert!(hear(n, true, false) == hear(n, false, false), "cut at {n} bytes");
        }
        let mix = hear(song.len(), true, false);
        assert!(mix == hear(song.len(), true, true));
        assert!(mix.iter().any(|&v| v < -100) && mix.len() >= FMT.bytes(4_830_000) / 2);
    }

    #[test]
    fn repeated_pickup_releases_a_short_read_across_partial_writes() {
        let song = [tone(4_000, 1.56), tone(-4_000, 0.1), tone(2_000, 4.0)].concat();
        for pause in [1_580_000, 1_600_000, 1_629_000] {
            let at = FMT.bytes(pause);
            let run = |protect: bool| {
                let mut p = pickup_plan(2);
                if !protect { p.mixer.loop_pickup = None; }
                let (mut e, mut d, mut h) = pickup_mix(p, FMT);
                feed(&mut e, &mut d, &mut h, &song[..at], 8_000_000);
                if protect {
                    assert!(e.pickup_pending());
                    d.take_only = Some(4);
                    assert!(!e.finish_pickup(&mut d, &mut h, PickupFallback::ReaderPending));
                    assert!(e.finish_pickup(&mut d, &mut h, PickupFallback::OutputFull));
                    assert!(!e.pickup_pending());
                }
                let before = d.samples();
                feed(&mut e, &mut d, &mut h, &song[at..], 8_000_000 + FMT.us(at));
                assert!(e.play_to_end_of_stream(&mut d, &mut h));
                assert!(e.flight.repeat.is_none() && e.stash.is_empty());
                d.position = e.flight.mixed_end_us;
                e.position_us(&mut d, &mut h, true);
                let r = h.trace.records().next().unwrap();
                let expected = PickupRender::Original { why: PickupFallback::ReaderPending, captured_frames: at / FMT.frame_bytes() };
                assert_eq!(r.pickup, protect.then_some(expected), "{r}");
                (before, d.samples(), d.taken.last().unwrap().1)
            };
            assert!(run(true) == run(false), "paused at {pause} us");
        }
    }

    #[test]
    fn repeated_pickup_releases_at_the_block_limit_without_waiting_for_eof() {
        let (mut e, mut d, mut h) = pickup_mix(pickup_plan(2), FMT);
        let prefix = tone(4_000, 1.55);
        feed(&mut e, &mut d, &mut h, &prefix, 8_000_000);
        let fb = FMT.frame_bytes();
        for i in 0..=crate::pipeline::BUFFERS_PER_TURN {
            let at = 8_000_000 + FMT.us(prefix.len() + i * fb);
            assert_eq!(e.handle_buffer(&mut d, &mut h, &prefix[..fb], at), (true, fb));
        }
        assert!(!e.pickup_pending());
        e.flush(&mut h);
        let r = h.trace.records().next().unwrap();
        let captured_frames = prefix.len() / fb + crate::pipeline::BUFFERS_PER_TURN;
        assert_eq!(r.pickup, Some(PickupRender::Original { why: PickupFallback::TurnLimit, captured_frames }), "{r}");
    }

    #[test]
    fn repeated_pickup_flushed_mid_splice_counts_only_the_block_rendered() {
        let mut p = pickup_plan(1);
        p.mixer.in_loop.as_mut().unwrap().ms = 3_200;
        p.mixer.loop_pickup.as_mut().unwrap().slice_ms = 3_200;
        let (mut e, mut d, mut h) = pickup_mix(p, FMT);
        let song = tone(4_000, 3.23);
        let last = song.len() - FMT.frame_bytes();
        feed(&mut e, &mut d, &mut h, &song[..last], 8_000_000);
        d.take_only = Some(4);
        assert!(e.handle_buffer(&mut d, &mut h, &song[last..], 8_000_000 + FMT.us(last)).0);
        e.flush(&mut h);
        let r = h.trace.records().next().unwrap();
        assert!(r.flushed && r.reached == crate::played::Reached::Made, "{r}");
        assert_eq!(r.pickup, Some(PickupRender::Borrowed { wraps: 0, partial_frames: MIX_BLOCK / FMT.frame_bytes() }), "{r}");
    }

    #[test]
    fn ordinary_incoming_loops_do_not_need_a_four_bar_pickup() {
        let mut p = pickup_plan(2);
        p.mixer.loop_pickup = None;
        p.mixer.in_loop = Some(crate::types::InLoop { ms: 100, repeats: 61 });
        assert!(crate::transitions::engine_plan(&p.mixer, &p.incoming_id).is_some());
        let (mut e, mut d, mut h) = pickup_mix(p, FMT);
        feed(&mut e, &mut d, &mut h, &tone(4_000, 1.0), 8_000_000);
        assert!(e.play_to_end_of_stream(&mut d, &mut h));
        assert_eq!(d.samples().len(), FMT.bytes(7_100_000) / 2);
    }

    #[test]
    fn a_short_file_keeps_the_lead_on_the_clock_of_the_remaining_repeats() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        let mut p = pickup_plan(3);
        p.mixer.in_delay_ms = 500;
        p.mixer.in_fade_start_ms = 500;
        h.plans.insert("a".into(), p);
        e.configure(&mut d, &mut h, stream("a", FMT));
        // Only six of the planned seven seconds remain. Two repeats fit after the lead.
        feed(&mut e, &mut d, &mut h, &tone(0, 7.0), 0);
        d.taken.clear();
        e.configure(&mut d, &mut h, stream("b", FMT));
        e.handle_discontinuity(&mut d, &mut h);
        e.set_output_stream_offset_us(7_000_000);
        feed(&mut e, &mut d, &mut h, &tone(4_000, 4.0), 7_000_000);
        assert!(e.play_to_end_of_stream(&mut d, &mut h));
        assert_eq!(d.taken[0].1, 7_000_000 - 500_000 - 2 * 1_600_000);
        assert!(d.taken.windows(2).all(|w| w[0].1 <= w[1].1));
    }

    #[test]
    fn repeated_pickup_lasts_only_as_long_as_the_shortened_loop() {
        let mut m = pickup_plan(3).mixer;
        m.cut_short(3_300.0, 0.0);
        assert_eq!(m.in_loop.unwrap().repeats, 1);
        assert_eq!(m.pickup_bar_ms(), Some(400));
        m.cut_short(2_900.0, 0.0);
        assert_eq!((m.in_loop, m.loop_pickup), (None, None));
    }

    #[test]
    fn repeated_pickup_cannot_survive_a_seek_or_a_different_plan() {
        let (mut e, mut d, mut h) = pickup_mix(pickup_plan(2), FMT);
        feed(&mut e, &mut d, &mut h, &tone(-4_000, 1.61), 8_000_000);
        e.flush(&mut h);
        assert!(e.flight.repeat.is_none() && e.stash.is_empty());
        e.configure(&mut d, &mut h, stream("a", FMT));
        feed(&mut e, &mut d, &mut h, &tone(0, 6.0), 2_000_000);
        let m = &e.plan().unwrap().mixer;
        assert_eq!((m.in_loop, m.loop_pickup), (None, None));
        d.taken.clear();
        e.configure(&mut d, &mut h, stream("b", FMT));
        e.handle_discontinuity(&mut d, &mut h);
        feed(&mut e, &mut d, &mut h, &tone(4_000, 8.0), 8_000_000);
        assert!(e.play_to_end_of_stream(&mut d, &mut h));
        assert!(d.samples().iter().all(|&v| v >= 0));
        d.position = e.flight.mixed_end_us;
        e.position_us(&mut d, &mut h, true);
        let mut mixes = h.trace.records().filter(|r| r.played.is_some());
        let first = mixes.next().unwrap();
        assert!(first.flushed && first.pickup == Some(PickupRender::NotReached), "{first}");
        let joined = mixes.next().unwrap();
        assert_eq!(joined.from, first.from);
        assert!(joined.changes.iter().any(|c| c.why == Change::Joined && c.fields.contains(&"loop_pickup")), "{joined}");
        assert!(joined.pickup.is_none() && joined.unexplained().is_empty(), "{joined}");
    }

    #[test]
    fn invalid_incoming_loop_pickup_is_rejected_before_preparation() {
        for spoil in [
            (|m: &mut TransitionPlan| m.in_loop = None) as fn(&mut TransitionPlan),
            |m| m.in_start_ms += 1,
            |m| m.tempo_ratio = 1.05,
            |m| m.loop_pickup.as_mut().unwrap().slice_ms = i64::MAX,
            |m| m.in_loop.as_mut().unwrap().repeats = i32::MAX,
            |m| m.in_loop.as_mut().unwrap().ms = i64::MAX,
            |m| m.in_loop.as_mut().unwrap().ms = -1,
            |m| m.in_loop.as_mut().unwrap().ms = 1,
            |m| m.in_delay_ms = i64::MAX,
            |m| m.duration_ms = 1_200,
            |m| m.tempo_ratio = f64::NAN,
        ] {
            let mut p = pickup_plan(2);
            spoil(&mut p.mixer);
            let a = stream("a", FMT);
            assert!(crate::transitions::engine_plan(&p.mixer, &p.incoming_id).is_none());
            let mut e = TransitionEngine::new();
            e.plans = Plans::Led(Some((a.id.song.clone(), Box::new(p))));
            let (mut d, mut h) = (Down::default(), Host_::default());
            e.configure(&mut d, &mut h, a);
            feed(&mut e, &mut d, &mut h, &tone(100, 0.1), 0);
            assert!(e.plan().is_none() && e.loop_in.is_empty() && e.tail.is_empty());
        }
    }

    /// A loop whose song follows the beats after it: the speeds are the transition's, the repeats among its time, and
    /// the mix plays as much of the song as the plan says.
    #[test]
    fn the_speeds_after_an_incoming_loop_start_after_its_repeats() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        let mut p = fade("b", 1_000_000);
        (p.mixer.tempo_ratio, p.mixer.in_loop) = (0.97, Some(crate::types::InLoop { ms: 250, repeats: 2 }));
        p.mixer.in_rates = [(0.0, 0.97), (750.0, 0.97), (1000.0, 1.06), (1800.0, 1.06), (2000.0, 1.0)].map(|(at_ms, speed)| crate::types::Rate { at_ms, speed }).to_vec();
        // Only the first 250 ms of the three passes advances the song. Each ramp plays at its mean speed.
        let heard = 0.250 * 0.97 + 0.250 * (0.97 + 1.06) / 2.0 + 0.800 * 1.06 + 0.200 * (1.06 + 1.0) / 2.0;
        assert!((p.mixer.in_song_ms(2_000.0) - heard * 1000.0).abs() < 1e-6);
        h.plans.insert("a".into(), p);
        e.configure(&mut d, &mut h, stream("a", FMT));
        feed(&mut e, &mut d, &mut h, &tone(0, 3.0), 0);
        let passed = d.samples().len() / 2;
        e.configure(&mut d, &mut h, stream("b", FMT));
        e.handle_discontinuity(&mut d, &mut h);
        feed(&mut e, &mut d, &mut h, &[tone(4000, 0.25), tone(-4000, 2.75)].concat(), 3_000_000);
        assert!(e.play_to_end_of_stream(&mut d, &mut h));
        let made = (d.samples().len() / 2 - passed) as f64 / RATE as f64;
        assert!((made - (2.0 + 3.0 - heard)).abs() < 0.005, "2 s of mix play {heard:.3} s of b, and the rest at its own speed: {made:.3} s");
    }

    /// A song that ends while its opening goes round is still heard to its last frame, a part of it held back or not.
    #[test]
    fn a_cut_incoming_loop_plays_what_waits_for_a_held_part() {
        let heard = |held| {
            let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
            let mut p = fade("b", 1_000_000);
            p.mixer.in_loop = Some(crate::types::InLoop { ms: 250, repeats: 2 });
            p.mixer.held_back = held;
            h.plans.insert("a".into(), p);
            e.configure(&mut d, &mut h, stream("a", FMT));
            feed(&mut e, &mut d, &mut h, &tone(0, 3.0), 0);
            e.configure(&mut d, &mut h, stream("b", FMT));
            e.handle_discontinuity(&mut d, &mut h);
            feed(&mut e, &mut d, &mut h, &[tone(4000, 0.25), tone(-4000, 0.002)].concat(), 3_000_000);
            assert!(e.flight.repeat.is_some(), "it is still going round");
            assert!(e.play_to_end_of_stream(&mut d, &mut h));
            assert!(e.drum_input.data.is_empty(), "nothing is left waiting");
            d.samples().len()
        };
        let held = crate::types::HeldBack { part: crate::types::Part::Drums, from_ms: 0, at_ms: 1500, db: -24.0 };
        assert_eq!(heard(Some(held)), heard(None));
    }

    /// A quarter-second incoming loop of a 55 Hz sine (13.75 periods), repeated twice: no step at its seams larger than
    /// [`seam_bound`], nor where the song goes on after it.
    #[test]
    fn an_incoming_loop_wraps_without_a_step() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        let mut p = fade("b", 1_000_000);
        p.mixer.in_loop = Some(crate::types::InLoop { ms: 250, repeats: 2 });
        h.plans.insert("a".into(), p);
        e.configure(&mut d, &mut h, stream("a", FMT));
        feed(&mut e, &mut d, &mut h, &tone(0, 3.0), 0);
        e.configure(&mut d, &mut h, stream("b", FMT));
        e.handle_discontinuity(&mut d, &mut h);
        feed(&mut e, &mut d, &mut h, &sine(55.0, RATE, 3.0, 0), 3_000_000);
        assert!(e.play_to_end_of_stream(&mut d, &mut h));
        let step = largest_step(&d.samples());
        assert!(step <= seam_bound(RATE as usize / 4), "a step of {step:.0}, over {:.0}", seam_bound(RATE as usize / 4));
    }

    /// The last second of a 2 s mix bends 5 %: the outgoing song plays faster through it, so more of it is
    /// held, with no step where the stretcher takes over.
    #[test]
    fn a_bent_mix_speeds_the_ending_up_seamlessly() {
        for keep_pitch in [true, false] {
            let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
            let mut p = fade("b", 1_000_000);
            (p.mixer.tempo_ratio, p.mixer.keep_pitch, p.mixer.bend) = (0.95, keep_pitch, Some(crate::types::Bend { start_ms: 1000, end_ms: 2000 }));
            let held = p.held_us();
            assert!((held - 2_025_600).abs() < 1000, "one second at 1 to 1/0.95 holds 25.6 ms more: {held}");
            h.plans.insert("a".into(), p);
            e.configure(&mut d, &mut h, stream("a", FMT));
            let a: Vec<u8> = (0..RATE as usize + FMT.bytes(held) / 4)
                .flat_map(|i| {
                    let v = ((i as f64 * 440.0 * std::f64::consts::TAU / RATE as f64).sin() * 8000.0) as i16;
                    [v, v]
                })
                .flat_map(i16::to_le_bytes)
                .collect();
            feed(&mut e, &mut d, &mut h, &a, 0);
            let passed = d.samples().len() / 2;
            assert!(matches!(e.flight.phase, Phase::Hold(h) if h.len == FMT.bytes(held)), "pitch {keep_pitch}: the bend's song time is held");
            e.configure(&mut d, &mut h, stream("b", FMT));
            e.handle_discontinuity(&mut d, &mut h);
            feed(&mut e, &mut d, &mut h, &tone(0, 3.0), 3_000_000);
            let s: Vec<i16> = d.samples().iter().step_by(2).copied().collect();
            let mix = &s[passed - 100..passed + 2 * RATE as usize];
            let step = mix.windows(2).map(|w| (w[1] as i32 - w[0] as i32).abs()).max().unwrap_or(0);
            assert!(step < 700, "pitch {keep_pitch}: no jump in the ending, at most {step}");
            if !keep_pitch {
                // Varispeed: the pitch rises with the tempo, 440 Hz to 463 Hz over the bend.
                let bent = &s[passed + RATE as usize..passed + RATE as usize * 19 / 10];
                let crossings = bent.windows(2).filter(|w| (w[0] < 0) != (w[1] < 0)).count();
                assert!((crossings as i64 - 811).abs() <= 6, "the ending speeds up: {crossings} zero crossings");
            }
        }
    }

    /// The incoming song delayed half a second into a 2 s mix: silence on its deck until then, its first sample
    /// right after, all of it played, on a clock that never steps back and ends at its own time.
    #[test]
    fn a_delayed_incoming_song_starts_where_its_delay_ends() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        let mut p = fade("b", 1_000_000);
        p.mixer.in_delay_ms = 500;
        h.plans.insert("a".into(), p);
        e.configure(&mut d, &mut h, stream("a", FMT));
        feed(&mut e, &mut d, &mut h, &tone(0, 3.0), 0);
        let (passed, mixed_from) = (d.samples().len() / 2, d.taken.len());
        e.configure(&mut d, &mut h, stream("b", FMT));
        e.handle_discontinuity(&mut d, &mut h);
        feed(&mut e, &mut d, &mut h, &tone(4000, 3.0), 3_000_000);
        assert!(e.play_to_end_of_stream(&mut d, &mut h));
        let mix: Vec<i16> = d.samples()[passed * 2..].iter().step_by(2).copied().collect();
        let at = RATE as usize / 2;
        assert!(mix[..at].iter().all(|&v| v == 0), "nothing of b before its delay");
        assert!(mix[at..at + 64].iter().all(|&v| v > 100), "b from its first sample on: {:?}", &mix[at..at + 4]);
        let made = mix.len() as f64 / RATE as f64;
        assert!((made - 3.5).abs() < 0.005, "the mix and all of b after its delay: {made} s");
        let pts: Vec<i64> = d.taken[mixed_from..].iter().map(|(_, at)| *at).collect();
        assert!(pts.windows(2).all(|w| w[0] <= w[1]), "the clock never steps back: {pts:?}");
        let (last, at) = d.taken.last().expect("b played");
        assert!((at + FMT.us(last.len()) - 6_000_000).abs() < 2_000, "b ends at its own time: {at}");
    }

    /// The incoming song follows its rates (varispeed): 440 Hz at speed 1, 484 Hz over the second it plays at 1.1.
    #[test]
    fn the_incoming_song_follows_its_rates() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        let mut p = fade("b", 1_000_000);
        p.mixer.keep_pitch = false;
        p.mixer.in_rates = [(0.0, 1.0), (800.0, 1.0), (1000.0, 1.1), (2000.0, 1.1), (2200.0, 1.0)].map(|(at_ms, speed)| crate::types::Rate { at_ms, speed }).to_vec();
        p.mixer.tempo_ratio = 1.0;
        h.plans.insert("a".into(), p);
        e.configure(&mut d, &mut h, stream("a", FMT));
        feed(&mut e, &mut d, &mut h, &tone(0, 3.0), 0);
        let passed = d.samples().len() / 2;
        e.configure(&mut d, &mut h, stream("b", FMT));
        e.handle_discontinuity(&mut d, &mut h);
        let b: Vec<u8> = (0..4 * RATE as usize)
            .flat_map(|i| {
                let v = ((i as f64 * 440.0 * std::f64::consts::TAU / RATE as f64).sin() * 8000.0) as i16;
                [v, v]
            })
            .flat_map(i16::to_le_bytes)
            .collect();
        feed(&mut e, &mut d, &mut h, &b, 3_000_000);
        let s: Vec<i16> = d.samples().iter().step_by(2).copied().collect();
        let crossings = |from: f64, to: f64| {
            let w = &s[passed + (from * RATE as f64) as usize..passed + (to * RATE as f64) as usize];
            w.windows(2).filter(|w| (w[0] < 0) != (w[1] < 0)).count() as i64
        };
        assert!((crossings(0.2, 0.7) - 440).abs() <= 6, "its own speed first: {}", crossings(0.2, 0.7));
        assert!((crossings(1.0, 2.0) - 968).abs() <= 8, "then 1.1: {}", crossings(1.0, 2.0));
    }

    /// The outgoing song alone glides to 5 % faster over the mix's second second (varispeed), and holds it: more of
    /// it is held, and it speeds up with no jump.
    #[test]
    fn a_glided_ending_speeds_up_alone() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        let mut p = fade("b", 1_000_000);
        p.mixer.keep_pitch = false;
        p.mixer.out_glide = Some(crate::types::Glide { window: crate::types::Window { start_ms: 1000, end_ms: 2000 }, to: 1.05 });
        let held = p.held_us();
        assert!((held - 2_025_000).abs() < 1000, "one second from 1 to 1.05 holds 25 ms more: {held}");
        h.plans.insert("a".into(), p);
        e.configure(&mut d, &mut h, stream("a", FMT));
        let a: Vec<u8> = (0..RATE as usize + FMT.bytes(held) / 4)
            .flat_map(|i| {
                let v = ((i as f64 * 440.0 * std::f64::consts::TAU / RATE as f64).sin() * 8000.0) as i16;
                [v, v]
            })
            .flat_map(i16::to_le_bytes)
            .collect();
        feed(&mut e, &mut d, &mut h, &a, 0);
        let passed = d.samples().len() / 2;
        assert!(matches!(e.flight.phase, Phase::Hold(h) if h.len == FMT.bytes(held)), "the glide's song time is held");
        e.configure(&mut d, &mut h, stream("b", FMT));
        e.handle_discontinuity(&mut d, &mut h);
        feed(&mut e, &mut d, &mut h, &tone(0, 3.0), 3_000_000);
        let s: Vec<i16> = d.samples().iter().step_by(2).copied().collect();
        let mix = &s[passed - 100..passed + 2 * RATE as usize];
        let step = mix.windows(2).map(|w| (w[1] as i32 - w[0] as i32).abs()).max().unwrap_or(0);
        assert!(step < 700, "no jump in the ending, at most {step}");
        // 440 Hz rising to 462 Hz: 0.9 s of the glide plays 0.92 s of the song.
        let glided = &s[passed + RATE as usize..passed + RATE as usize * 19 / 10];
        let crossings = glided.windows(2).filter(|w| (w[0] < 0) != (w[1] < 0)).count();
        assert!((crossings as i64 - 810).abs() <= 6, "the ending speeds up: {crossings} zero crossings");
    }

    /// A glide or rates from the mix's first frame, keeping pitch: the stretcher takes the ending over with no frame
    /// dropped.
    #[test]
    fn a_glide_from_the_mix_start_drops_no_frame() {
        let glide = |p: &mut Plan| p.mixer.out_glide = Some(crate::types::Glide { window: crate::types::Window { start_ms: 0, end_ms: 2000 }, to: 0.95 });
        let rates = |p: &mut Plan| {
            p.mixer.out_rates = [(0.0, 1.0), (400.0, 0.99), (2000.0, 0.99)].map(|(at_ms, speed)| crate::types::Rate { at_ms, speed }).to_vec();
            p.mixer.in_rates = [(0.0, 1.0), (2000.0, 1.0)].map(|(at_ms, speed)| crate::types::Rate { at_ms, speed }).to_vec();
        };
        for (name, set) in [("glide", &glide as &dyn Fn(&mut Plan)), ("rates", &rates)] {
            let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
            let mut p = fade("b", 1_000_000);
            set(&mut p);
            let held = p.held_us();
            h.plans.insert("a".into(), p);
            e.configure(&mut d, &mut h, stream("a", FMT));
            // Never near zero: a dropped frame is a step of the whole level.
            let a: Vec<u8> = (0..RATE as usize + FMT.bytes(held) / 4)
                .flat_map(|i| {
                    let v = 9000 + ((i as f64 * 220.0 * std::f64::consts::TAU / RATE as f64).sin() * 3000.0) as i16;
                    [v, v]
                })
                .flat_map(i16::to_le_bytes)
                .collect();
            feed(&mut e, &mut d, &mut h, &a, 0);
            let passed = d.samples().len() / 2;
            e.configure(&mut d, &mut h, stream("b", FMT));
            e.handle_discontinuity(&mut d, &mut h);
            feed(&mut e, &mut d, &mut h, &vec![0u8; FMT.bytes(4_000_000)], 4_000_000);
            let s: Vec<i16> = d.samples().iter().step_by(2).copied().collect();
            let entry = &s[passed - 100..passed + RATE as usize / 2];
            let step = entry.windows(2).map(|w| (w[1] as i32 - w[0] as i32).abs()).max().unwrap_or(0);
            assert!(step < 300, "{name}: a step of {step} as the stretcher takes over");
        }
    }

    /// A song that comes in a second into the mix keeps the mix's tempo to the mix's end and is back at its own a ramp
    /// later (varispeed: 440 Hz again), not a second after that.
    #[test]
    fn a_delayed_song_ramps_back_from_the_mix_end() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        let mut p = fade("b", 1_000_000);
        (p.mixer.tempo_ratio, p.mixer.keep_pitch, p.mixer.tempo_ramp_ms, p.mixer.in_delay_ms) = (1.1, false, 1000, 1000);
        h.plans.insert("a".into(), p);
        e.configure(&mut d, &mut h, stream("a", FMT));
        feed(&mut e, &mut d, &mut h, &tone(0, 3.0), 0);
        let passed = d.samples().len() / 2;
        e.configure(&mut d, &mut h, stream("b", FMT));
        e.handle_discontinuity(&mut d, &mut h);
        let b: Vec<u8> = (0..6 * RATE as usize)
            .flat_map(|i| {
                let v = ((i as f64 * 440.0 * std::f64::consts::TAU / RATE as f64).sin() * 8000.0) as i16;
                [v, v]
            })
            .flat_map(i16::to_le_bytes)
            .collect();
        feed(&mut e, &mut d, &mut h, &b, 0);
        let s: Vec<i16> = d.samples().iter().step_by(2).copied().collect();
        let crossings = |from: f64, to: f64| {
            let w = &s[passed + (from * RATE as f64) as usize..passed + (to * RATE as f64) as usize];
            w.windows(2).filter(|w| (w[0] < 0) != (w[1] < 0)).count() as i64
        };
        assert!((crossings(1.4, 1.9) - 484).abs() <= 4, "the mix's tempo in the mix: {}", crossings(1.4, 1.9));
        assert!((crossings(3.1, 3.6) - 440).abs() <= 4, "its own tempo a ramp after the mix: {}", crossings(3.1, 3.6));
    }

    /// The outgoing song follows its rates (varispeed): 1 for a second, rising to 1.1 by 1.5 s and holding it, so
    /// 2.075 s of it is held, played with no jump, and at 484 Hz over the last half second.
    #[test]
    fn an_ending_follows_its_rates() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        let mut p = fade("b", 1_000_000);
        p.mixer.keep_pitch = false;
        p.mixer.out_rates = [(0.0, 1.0), (1000.0, 1.0), (1500.0, 1.1), (2000.0, 1.1)].map(|(at_ms, speed)| crate::types::Rate { at_ms, speed }).to_vec();
        let held = p.held_us();
        assert!((held - 2_075_000).abs() < 1000, "{held}");
        h.plans.insert("a".into(), p);
        e.configure(&mut d, &mut h, stream("a", FMT));
        let a: Vec<u8> = (0..RATE as usize + FMT.bytes(held) / 4)
            .flat_map(|i| {
                let v = ((i as f64 * 440.0 * std::f64::consts::TAU / RATE as f64).sin() * 8000.0) as i16;
                [v, v]
            })
            .flat_map(i16::to_le_bytes)
            .collect();
        feed(&mut e, &mut d, &mut h, &a, 0);
        let passed = d.samples().len() / 2;
        assert!(matches!(e.flight.phase, Phase::Hold(h) if h.len == FMT.bytes(held)), "the rates' song time is held");
        e.configure(&mut d, &mut h, stream("b", FMT));
        e.handle_discontinuity(&mut d, &mut h);
        feed(&mut e, &mut d, &mut h, &tone(0, 3.0), 3_000_000);
        let s: Vec<i16> = d.samples().iter().step_by(2).copied().collect();
        let mix = &s[passed - 100..passed + 2 * RATE as usize];
        let step = mix.windows(2).map(|w| (w[1] as i32 - w[0] as i32).abs()).max().unwrap_or(0);
        assert!(step < 700, "no jump in the ending, at most {step}");
        let fast = &s[passed + RATE as usize * 3 / 2..passed + RATE as usize * 19 / 10];
        let crossings = fast.windows(2).filter(|w| (w[0] < 0) != (w[1] < 0)).count();
        assert!((crossings as i64 - 387).abs() <= 6, "the ending speeds up to 1.1: {crossings} zero crossings");
    }

    /// Song frames `from..from + frames` with their own number (mod 16000) on the left and 16000 on the right: the left
    /// over the right reads which frame of the song plays, at any gain.
    fn numbered(from: usize, frames: usize) -> Vec<u8> {
        (from..from + frames).flat_map(|f| [(f % 16_000) as i16, 16_000]).flat_map(i16::to_le_bytes).collect()
    }

    /// Which song frame (mod 16000) each frame of `numbered` audio taken plays.
    fn frames_heard(d: &Down) -> Vec<f64> {
        d.samples().as_chunks::<2>().0.iter().map(|&[l, r]| l as f64 * 16_000.0 / r.max(1) as f64).collect()
    }

    /// A seek 1.2 s into an ending that glides to 0.9 over the mix's first 0.8 s (varispeed), as a glide or as rates,
    /// lands where the plan has the song then, 1.289 s into the mix: the outgoing song plays on at 0.9 from there, where
    /// the plan has it.
    #[test]
    fn a_seek_into_a_glided_ending_plays_it_as_planned() {
        let glide = |p: &mut Plan| p.mixer.out_glide = Some(crate::types::Glide { window: crate::types::Window { start_ms: 0, end_ms: 800 }, to: 0.9 });
        let rates = |p: &mut Plan| {
            p.mixer.out_rates = [(0.0, 1.0), (800.0, 0.9), (2000.0, 0.9)].map(|(at_ms, speed)| crate::types::Rate { at_ms, speed }).to_vec();
            p.mixer.in_rates = [(0.0, 1.0), (2000.0, 1.0)].map(|(at_ms, speed)| crate::types::Rate { at_ms, speed }).to_vec();
        };
        for (name, set) in [("glide", &glide as &dyn Fn(&mut Plan)), ("rates", &rates)] {
            let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
            let mut p = fade("b", 1_000_000);
            p.mixer.keep_pitch = false;
            set(&mut p);
            let m = p.mixer.clone();
            h.plans.insert("a".into(), p);
            e.flush(&mut h);
            e.configure(&mut d, &mut h, stream("a", FMT));
            let landed = RATE as usize * 22 / 10;
            feed(&mut e, &mut d, &mut h, &numbered(landed, RATE as usize), 2_200_000);
            e.configure(&mut d, &mut h, stream("b", FMT));
            e.handle_discontinuity(&mut d, &mut h);
            feed(&mut e, &mut d, &mut h, &tone(0, 2.0), 3_000_000);
            let heard = frames_heard(&d);
            let at = m.wall_of_out_song(1200.0);
            // Within 3 ms: the stretcher crosses in at 1 for 1024 frames (2.3 ms of the song at 0.9), and changes speed
            // a block later.
            let lead = 0.003 * RATE as f64;
            for k in [0.1, 0.3, 0.5] {
                let want = (1000.0 + m.out_song_ms(at + k * 1000.0)) * RATE as f64 / 1000.0 % 16_000.0;
                let got = heard[(k * RATE as f64) as usize];
                assert!((got - want).abs() < lead, "{name}: {k} s into the mix the song's frame {got:.0} plays, the plan's is {want:.0}");
            }
            let played = (heard[RATE as usize / 2] - heard[RATE as usize / 10]).rem_euclid(16_000.0);
            assert!((played - 0.9 * 0.4 * RATE as f64).abs() < 10.0, "{name}: 0.4 s of the mix plays {played:.0} frames of the song");
        }
    }

    /// A bent mix over a looped ending (varispeed): the half-second slice, 220 periods of 440 Hz, repeats with no
    /// jump and speeds up over the bend; what follows it in the song (880 Hz past the 440 its seam fades out) is never
    /// heard.
    #[test]
    fn a_bent_mix_over_a_looped_ending_speeds_the_loop_up() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        let mut p = fade("b", 1_000_000);
        (p.mixer.out_loop, p.mixer.tempo_ratio, p.mixer.keep_pitch) = (Some(OutLoop { at_ms: 0, ms: 500, rounds: None }), 0.95, false);
        p.mixer.bend = Some(crate::types::Bend { start_ms: 1000, end_ms: 2000 });
        h.plans.insert("a".into(), p);
        e.configure(&mut d, &mut h, stream("a", FMT));
        let a: Vec<u8> = (0..3 * RATE as usize)
            .flat_map(|i| {
                let hz = if i < 3 * RATE as usize / 2 + seam_frames(RATE) { 440.0 } else { 880.0 };
                let v = ((i as f64 * hz * std::f64::consts::TAU / RATE as f64).sin() * 8000.0) as i16;
                [v, v]
            })
            .flat_map(i16::to_le_bytes)
            .collect();
        feed(&mut e, &mut d, &mut h, &a, 0);
        let passed = d.samples().len() / 2;
        e.configure(&mut d, &mut h, stream("b", FMT));
        e.handle_discontinuity(&mut d, &mut h);
        feed(&mut e, &mut d, &mut h, &tone(0, 3.0), 3_000_000);
        let s: Vec<i16> = d.samples().iter().step_by(2).copied().collect();
        let mix = &s[passed - 100..passed + 2 * RATE as usize];
        let step = mix.windows(2).map(|w| (w[1] as i32 - w[0] as i32).abs()).max().unwrap_or(0);
        assert!(step < 700, "no jump in the looped ending, at most {step}");
        let crossings = |from: f64, to: f64| {
            let w = &s[passed + (from * RATE as f64) as usize..passed + (to * RATE as f64) as usize];
            w.windows(2).filter(|w| (w[0] < 0) != (w[1] < 0)).count() as i64
        };
        assert!((crossings(0.5, 1.0) - 440).abs() <= 3, "the slice again, not what follows it: {}", crossings(0.5, 1.0));
        assert!((crossings(1.0, 1.9) - 811).abs() <= 6, "the loop speeds up: {} zero crossings", crossings(1.0, 1.9));
    }

    /// The next song is in a format the output cannot be converted to (six channels): the held ending
    /// plays out once and the next song plays alone, from its start, in its own format.
    #[test]
    fn unconvertible_next_song_plays_after_the_hold() {
        const F6: Format = Format { channels: 6, ..FMT };
        for looped in [false, true] {
            let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
            let mut p = fade("b", 1_000_000);
            p.mixer.out_loop = looped.then_some(OutLoop { at_ms: 0, ms: 500, rounds: None });
            h.plans.insert("a".into(), p);
            e.configure(&mut d, &mut h, stream("a", FMT));
            feed(&mut e, &mut d, &mut h, &tone(8000, 3.0), 0);
            e.configure(&mut d, &mut h, stream("b", F6));
            e.handle_discontinuity(&mut d, &mut h);
            let b: Vec<u8> = (0..RATE as usize * 6).flat_map(|_| (-8000i16).to_le_bytes()).collect();
            feed_in(&mut e, &mut d, &mut h, &b, F6, 3_000_000);
            assert_eq!(d.configured.last(), Some(&F6), "looped {looped}: the output follows b");
            let s = d.samples();
            let a = s.len() - RATE as usize * 6;
            assert!(a >= RATE as usize * 2, "looped {looped}: a plays up to its ending");
            assert!(s[..a].iter().all(|&v| v == 8000), "looped {looped}: a plays once, as it was held");
            assert!(s[a..].iter().all(|&v| v == -8000), "looped {looped}: then all of b, alone");
        }
    }

    /// A song mixed into itself (queued twice): the second copy is a stream of its own, whose ending is
    /// still to come after the first copy's was made.
    #[test]
    fn same_song_twice_is_two_streams() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        h.plans.insert("a".into(), fade("a", 2_500_000));
        let copy = |serial| StreamFormat { id: StreamId { song: ItemKey::own("a"), seq: 1, serial }, format: FMT };
        e.configure(&mut d, &mut h, copy(1));
        feed(&mut e, &mut d, &mut h, &tone(8000, 3.0), 0);
        e.configure(&mut d, &mut h, copy(2));
        e.handle_discontinuity(&mut d, &mut h);
        e.set_output_stream_offset_us(3_000_000);
        feed(&mut e, &mut d, &mut h, &tone(-8000, 0.5), 3_000_000);
        assert!(e.made(1).is_some_and(|p| p.is_some()), "the first copy's ending was mixed");
        assert_eq!(e.made(2), None, "the second copy's ending is still to come");
        feed(&mut e, &mut d, &mut h, &tone(-8000, 2.5), 3_500_000);
        assert!(e.holding() && e.made(2).is_some(), "and is held at its own plan: {}", e.words());
    }

    #[test]
    fn the_room_crosses_a_partial_write_but_never_a_repeated_queue_entry() {
        use crate::types::{Reverb, Window};

        let mut e = TransitionEngine::new();
        let (mut d, mut h) = (Down::default(), Host_::default());
        let mut p = fade("b", 1_000_000);
        p.mixer.room_tail_ms = 1500;
        p.mixer.reverb = Some(Reverb {
            send: Window { start_ms: 0, end_ms: 2000 }, decay_s: 8.0, wet_db: 0.0, low_cut_hz: 180.0,
            freeze_ms: 0, fill_break: true, phrase_db: Some(-20.0), landing_db: Some(-20.0),
        });
        h.plans.insert("a".into(), p);
        e.configure(&mut d, &mut h, stream("a", FMT));
        let mut chord = tone(10000, 3.0);
        for (i, frame) in chord.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            if i % 81 < 40 {
                frame.fill(0);
            }
        }
        feed(&mut e, &mut d, &mut h, &chord, 0);
        e.configure(&mut d, &mut h, stream("b", FMT));
        e.handle_discontinuity(&mut d, &mut h);
        offer(&mut e, &mut d, &mut h, &tone(0, 2.5), 87, |_| {});
        assert!(e.flight.release.as_ref().is_some_and(MixRelease::ringing));
        let mut next = stream("b", FMT);
        next.id.serial += 1;
        e.configure(&mut d, &mut h, next);
        e.handle_discontinuity(&mut d, &mut h);
        feed(&mut e, &mut d, &mut h, &tone(0, 1.0), 0);
        let audio = d.samples();
        assert_eq!(audio.len(), 9 * RATE as usize);
        assert!(audio[6 * RATE as usize..7 * RATE as usize].iter().any(|&v| v.abs() > 100));
        assert!(audio[7 * RATE as usize..].iter().all(|&v| v == 0));
    }

    #[test]
    fn a_lift_released_alone_keeps_the_room_replaygain_made() {
        use crate::types::{FaderRide, Window};

        let run = |chains: bool| {
            let (mut e, mut h) = (TransitionEngine::new(), Host_::default());
            let mut d = Down { chain_gain: chains.then_some(1.0), ..Default::default() };
            let mut p = fade("b", 1_000_000);
            p.mixer.fader_ride = Some(FaderRide { outgoing: false, approach: None, window: Window { start_ms: 2000, end_ms: 8000 }, db: 5.0 });
            h.plans.insert("a".into(), p);
            e.configure(&mut d, &mut h, stream("a", FMT));
            feed(&mut e, &mut d, &mut h, &tone(0, 3.0), 0);
            e.configure(&mut d, &mut h, stream("b", FMT));
            e.set_gain(0.4);
            e.handle_discontinuity(&mut d, &mut h);
            feed(&mut e, &mut d, &mut h, &tone(24_000, 3.0), 0);
            d.samples()
        };
        let (chained, scaled) = (run(true), run(false));
        let at = |s: &[i16], ms: usize| i32::from(s[RATE as usize * ms / 1000 * 2]);
        // Lifting 24000 by 5 dB exceeds full scale. At a gain of 0.4 it fits.
        // Check the next buffers too, as the last mixed buffer is already scaled.
        for ms in [2999, 3001, 3100, 3500] {
            assert!((at(&chained, ms) - at(&scaled, ms)).abs() <= 4, "at {ms} ms: {} for {}", at(&chained, ms), at(&scaled, ms));
        }
    }

    #[test]
    fn release_a_late_cut_across_partial_writes_but_never_into_the_next_stream() {
        use crate::types::{FaderRide, Window};

        for repeat in [false, true] {
            let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
            let mut p = fade("b", 1_000_000);
            p.mixer.fader_ride = Some(FaderRide {
                outgoing: false,
                approach: Some(Window { start_ms: 1200, end_ms: 1700 }),
                window: Window { start_ms: 2000, end_ms: 3000 },
                db: -6.0,
            });
            h.plans.insert("a".into(), p);
            e.configure(&mut d, &mut h, stream("a", FMT));
            feed(&mut e, &mut d, &mut h, &tone(0, 3.0), 0);
            e.configure(&mut d, &mut h, stream("b", FMT));
            e.handle_discontinuity(&mut d, &mut h);
            // The handoff is in the middle of a buffer. The output
            // also takes only part of the next one.
            offer(&mut e, &mut d, &mut h, &tone(10000, 2.5), 87, |_| {});
            assert!(e.flight.release.is_some());
            if repeat {
                let mut next = stream("b", FMT);
                next.id.serial += 1;
                e.configure(&mut d, &mut h, next);
                e.handle_discontinuity(&mut d, &mut h);
            }
            feed(&mut e, &mut d, &mut h, &tone(10000, 1.0), if repeat { 0 } else { 2_500_000 });
            assert!(e.flight.release.is_none());
            let audio = d.samples();
            let at = |ms| audio[(RATE as usize * ms / 1000) * 2];
            assert_eq!(audio.len(), 9 * RATE as usize);
            assert!((at(3000) - 5012i16).abs() <= 2);
            assert!((at(3000) - at(2999)).abs() <= 3);
            assert!((at(3500) - if repeat { 10000i16 } else { 7079 }).abs() <= 2);
            assert_eq!(at(4001), 10000);
        }
    }

    /// Feeds `data` in 4096-byte buffers, re-offering the rest of partly taken ones. Buffer `at_buffer`
    /// is only partly taken (1024 bytes); `between` runs between re-offers and after that buffer.
    fn offer(e: &mut TransitionEngine, d: &mut Down, h: &mut Host_, data: &[u8], at_buffer: usize, mut between: impl FnMut(&mut TransitionEngine)) {
        for (i, slice) in data.chunks(4096).enumerate() {
            if i == at_buffer {
                d.take_only = Some(1024);
            }
            let mut from = 0;
            loop {
                let (all, used) = e.handle_buffer(d, h, &slice[from..], FMT.us(i * 4096 + from));
                from += used;
                if all {
                    break;
                }
                between(e);
            }
            if i == at_buffer {
                between(e);
            }
        }
    }

    #[test]
    fn rescale_reaches_partial_buffer() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        e.configure(&mut d, &mut h, stream("a", FMT));
        e.set_gain(0.5);
        let mut changed = false;
        offer(&mut e, &mut d, &mut h, &tone(1000, 1.0), 10, |e| {
            if !std::mem::replace(&mut changed, true) {
                e.rescale(0, 0.25 / 0.5);
                e.set_gain(0.25);
            }
        });
        let s = d.samples();
        let cut = (10 * 4096 + 1024) / 2;
        assert_eq!(s.len(), tone(1000, 1.0).len() / 2, "every sample, once");
        assert!(s[..cut].iter().all(|&v| v == 500), "what was taken before the change at the old level");
        assert!(s[cut..].iter().all(|&v| v == 250), "and everything after it at the new one, the rest of that buffer too");
    }

    #[test]
    fn rescale_reaches_held_ending() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        d.position = Some(0);
        h.plans.insert("a".into(), fade("b", 2_000_000));
        e.configure(&mut d, &mut h, stream("a", FMT));
        e.set_gain(0.5);
        feed(&mut e, &mut d, &mut h, &tone(1000, 3.0), 0);
        assert!(e.holding(), "the ending is held");
        e.rescale(0, 0.25 / 0.5);
        e.abandon_transition(&mut h, Unmixed::SourceEnded);
        e.drain(&mut d);
        let s = d.samples();
        let held = FMT.bytes(2_000_000) / 2;
        assert!(s[..held].iter().all(|&v| v == 500) && s[held..].iter().all(|&v| v == 250) && s.len() > held, "held at 0.5, let go at 0.25");
    }

    /// The level changed while a looped ending is mixed: each later wrap of the loop plays at the new level too, its
    /// seam included.
    #[test]
    fn rescale_reaches_a_looped_endings_seam() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        let mut p = fade("b", 1_000_000);
        p.mixer.out_loop = Some(OutLoop { at_ms: 500, ms: 500, rounds: None });
        h.plans.insert("a".into(), p);
        e.configure(&mut d, &mut h, stream("a", FMT));
        e.set_gain(0.5);
        feed(&mut e, &mut d, &mut h, &tone(8000, 3.0), 0);
        let passed = d.samples().len() / 2;
        e.configure(&mut d, &mut h, stream("b", FMT));
        e.set_gain(1.0);
        e.handle_discontinuity(&mut d, &mut h);
        feed(&mut e, &mut d, &mut h, &tone(0, 0.3), 3_000_000);
        e.rescale(0, 0.5);
        feed(&mut e, &mut d, &mut h, &tone(0, 2.7), 3_300_000);
        let s: Vec<f64> = d.samples().iter().step_by(2).map(|&v| v as f64).collect();
        let after = &s[passed + RATE as usize * 4 / 10..passed + RATE as usize * 2];
        let step = after.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f64::max);
        assert!(step < 10.0, "a step of {step} where the loop wraps");
    }

    #[test]
    fn no_plan_plays_gapless() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        e.configure(&mut d, &mut h, stream("a", FMT));
        feed(&mut e, &mut d, &mut h, &tone(100, 1.0), 0);
        assert_eq!(d.taken[1].1, FMT.us(4096), "timestamps are the decoder's");
        e.configure(&mut d, &mut h, stream("b", FMT));
        assert_eq!(h.analysed, vec!["a".to_string()], "a's analysis handed over on the next stream");
        e.handle_discontinuity(&mut d, &mut h);
        feed(&mut e, &mut d, &mut h, &tone(200, 1.0), 1_000_000);
        let s = d.samples();
        let half = RATE as usize * 2;
        assert!(s.len() == 2 * half && s[..half].iter().all(|&v| v == 100) && s[half..].iter().all(|&v| v == 200), "a then b, whole");
        assert_eq!(d.discontinuities, 1);
        assert_eq!(d.configured.len(), 1, "the first stream pins the output; the same format keeps it open");
    }

    #[test]
    fn unmixed_ending_released_in_time() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        h.plans.insert("a".into(), fade("b", 1_000_000));
        e.configure(&mut d, &mut h, stream("a", FMT));
        feed(&mut e, &mut d, &mut h, &tone(1000, 3.0), 0);
        let before = d.samples().len();
        h.now += HOLD_GRACE_MS + 1;
        d.position = Some(900_000);
        e.position_us(&mut d, &mut h, false);
        assert!(h.log.iter().any(|l| l.contains("letting the ending play")), "{:?}", h.log);
        assert_eq!(h.unmixed("a"), Some(Unmixed::Starved));
        assert_eq!(d.samples().len() - before, FMT.bytes(2_000_000) / 2, "the held ending went out unmixed");
    }

    /// An ending let play for want of runway stays let go: the next buffers of the song do not ask
    /// for the plan again and hold it late.
    #[test]
    fn abandoned_ending_is_not_held_late() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_ { now: 60_000, ..Host_::default() });
        h.plans.insert("a".into(), fade("b", 1_000_000));
        d.position = Some(999_000);
        e.configure(&mut d, &mut h, stream("a", FMT));
        feed(&mut e, &mut d, &mut h, &tone(1000, 3.0), 0);
        assert!(h.log.iter().any(|l| l.contains("no runway")), "{:?}", h.log);
        assert_eq!(h.unmixed("a"), Some(Unmixed::NoRunway));
        assert!(!h.log.iter().any(|l| l.contains("late hold")), "{:?}", h.log);
        assert_eq!(d.samples().len(), (RATE as usize * 3) * 2, "everything played straight through");
    }

    /// A seek or remake landing at the plan's start holds there although the sink has little left.
    #[test]
    fn landing_at_the_start_holds() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        h.plans.insert("a".into(), fade("b", 1_000_000));
        d.position = Some(999_000);
        e.flush(&mut h);
        e.configure(&mut d, &mut h, stream("a", FMT));
        feed(&mut e, &mut d, &mut h, &tone(1000, 2.0), 1_000_000);
        assert!(h.log.iter().any(|l| l.contains("holding the ending")), "{:?}", h.log);
        assert!(!h.log.iter().any(|l| l.contains("no runway")), "{:?}", h.log);
        assert!(d.samples().is_empty(), "the ending waits for the next song");
    }

    /// A plan that comes half a second after its start while the song plays (a queue edit, an analysis landing): the
    /// mix comes in from the song as it played, with no step larger than the two tones' own, keeping pitch or not.
    #[test]
    fn a_plan_come_late_mixes_in_without_a_step() {
        for keep_pitch in [false, true] {
            let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
            e.configure(&mut d, &mut h, stream("a", FMT));
            feed(&mut e, &mut d, &mut h, &sine(440.0, RATE, 1.5, 0), 0);
            let mut p = fade("b", 1_000_000);
            p.mixer.keep_pitch = keep_pitch;
            p.mixer.out_rates = [(0.0, 1.0), (2000.0, 0.9)].map(|(at_ms, speed)| crate::types::Rate { at_ms, speed }).to_vec();
            p.mixer.in_rates = [(0.0, 1.0), (2000.0, 1.0)].map(|(at_ms, speed)| crate::types::Rate { at_ms, speed }).to_vec();
            h.plans.insert("a".into(), p);
            e.replan(&mut h, 1_500_000, None);
            feed(&mut e, &mut d, &mut h, &sine(440.0, RATE, 1.5, RATE as usize * 3 / 2), 1_500_000);
            assert!(h.log.iter().any(|l| l.contains("late hold, 506 ms in")), "half a second of the song, 506 ms of the mix: {:?}", h.log);
            let passed = d.samples().len() / 2;
            e.configure(&mut d, &mut h, stream("b", FMT));
            e.handle_discontinuity(&mut d, &mut h);
            feed(&mut e, &mut d, &mut h, &sine(660.0, RATE, 3.0, 0), 3_000_000);
            let s: Vec<f64> = d.samples().iter().step_by(2).map(|&v| v as f64).collect();
            let own = 8000.0 * std::f64::consts::TAU * (440.0 + 660.0) / RATE as f64;
            let step = s[passed - 100..passed + RATE as usize / 2].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f64::max);
            assert!(step < own, "pitch {keep_pitch}: a step of {step:.0} as the mix comes in, the tones' own at most {own:.0}");
        }
    }

    #[test]
    fn seek_just_before_mix_still_holds() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        h.plans.insert("a".into(), fade("b", 2_000_000));
        d.position = Some(1_500_000);
        e.flush(&mut h);
        e.configure(&mut d, &mut h, stream("a", FMT));
        // Seek 500 ms before the mix start, decoded in 100 ms chunks (< DRY_US runway).
        for step in 0..10 {
            feed(&mut e, &mut d, &mut h, &tone(1000, 0.1), 1_500_000 + step * 100_000);
        }
        assert!(e.holding(), "seek within DRY_US before mix start still holds: {:?}", h.log);
        assert!(!h.log.iter().any(|l| l.contains("no runway")), "{:?}", h.log);
    }

    #[test]
    fn seek_at_mix_end_passes_remaining_audio() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        // Fade 1 s..3 s; seek right to 3 s with 1 s of song left.
        h.plans.insert("a".into(), fade("b", 1_000_000));
        e.flush(&mut h);
        e.configure(&mut d, &mut h, stream("a", FMT));
        feed(&mut e, &mut d, &mut h, &tone(1000, 1.0), 3_000_000);
        assert!(!e.holding(), "nothing left of the mix to hold: {:?}", h.log);
        assert_eq!(d.samples().len(), RATE as usize * 2, "remaining audio plays instead of being dropped");
    }

    #[test]
    fn seek_into_mix_mixes_on() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        h.plans.insert("a".into(), fade("b", 1_000_000));
        e.configure(&mut d, &mut h, stream("a", FMT));
        // From 1.5 s: half a second into the fade.
        feed(&mut e, &mut d, &mut h, &tone(1000, 1.5), 1_500_000);
        assert!(h.log.iter().any(|l| l.contains("late hold, 500 ms in")), "{:?}", h.log);
        e.configure(&mut d, &mut h, stream("b", FMT));
        e.handle_discontinuity(&mut d, &mut h);
        // Takeover is 1 s into the fade, so 1 s into b.
        assert_eq!(e.heard().next_from_us, 1_000_000, "the next song is entered where the fade hands it over");
    }

    /// A 2 s mix that stops hearing the outgoing song half a second in, out of a song with only that half second left:
    /// the mix runs its whole length over silence on the outgoing deck, never made to fit, and the incoming song takes
    /// over at its end sample for sample, on a clock that runs on without a jump.
    #[test]
    fn a_mix_outlasts_the_outgoing_song() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        let mut p = fade("b", 1_000_000);
        p.mixer.out_fade_end_ms = 500;
        h.plans.insert("a".into(), p);
        e.configure(&mut d, &mut h, stream("a", FMT));
        feed(&mut e, &mut d, &mut h, &tone(8000, 1.5), 0);
        let (passed, mixed_from) = (d.samples().len() / 2, d.taken.len());
        e.configure(&mut d, &mut h, stream("b", FMT));
        e.handle_discontinuity(&mut d, &mut h);
        feed(&mut e, &mut d, &mut h, &numbered(0, 3 * RATE as usize), 1_500_000);
        assert!(e.play_to_end_of_stream(&mut d, &mut h));
        assert!(!h.log.iter().any(|l| l.contains("made to fit")), "{:?}", h.log);
        let heard = frames_heard(&d);
        let end = passed + 2 * RATE as usize;
        assert_eq!(heard.len(), passed + 3 * RATE as usize, "the mix, then the rest of b");
        assert!(heard[end..].iter().enumerate().all(|(j, &f)| f == ((2 * RATE as usize + j) % 16_000) as f64), "b alone from the mix's end, sample for sample");
        let chunks: Vec<(i64, i64)> = d.taken[mixed_from..].iter().map(|(c, at)| (*at, FMT.us(c.len()))).collect();
        for w in chunks.windows(2) {
            assert!((w[1].0 - w[0].0 - w[0].1).abs() <= 1, "the clock runs on: {:?}", w);
            d.position = Some(w[1].0);
            assert_eq!(e.position_us(&mut d, &mut h, false), Some(w[1].0), "the position is the clock's");
        }
    }

    #[test]
    fn an_early_end_during_a_wash_keeps_the_next_hit_and_the_room_on_time() {
        use crate::types::{Reverb, TransitionKind, Window};
        // A 9.223 s wash from playback. Only 3.869 s of the requested
        // 4.723 s of outgoing audio survived decoding.
        let run = |held_ms: i64, tick| {
            let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
            let mut p = fade("b", 1_000_000);
            let m = &mut p.mixer;
            m.kind = TransitionKind::ReverbWash;
            (m.duration_ms, m.out_fade_start_ms, m.out_fade_end_ms) = (9_223, 2_444, 4_723);
            (m.in_delay_ms, m.in_fade_start_ms, m.in_fade_end_ms) = (2_424, 2_424, 2_444);
            m.reverb = Some(Reverb {
                send: Window { start_ms: 0, end_ms: 4_723 }, decay_s: 9.0, wet_db: 0.0, low_cut_hz: 250.0,
                phrase_db: None, landing_db: None, freeze_ms: 0, fill_break: false,
            });
            h.plans.insert("a".into(), p);
            e.configure(&mut d, &mut h, stream("a", FMT));
            let end_us = (1_000 + held_ms) * 1_000;
            feed(&mut e, &mut d, &mut h, &sine(440.0, RATE, end_us as f64 / 1e6, 0), 0);
            e.configure(&mut d, &mut h, stream("b", FMT));
            e.handle_discontinuity(&mut d, &mut h);
            let mut next = tone(tick, 0.08);
            next.resize(FMT.bytes(8_000_000), 0);
            feed(&mut e, &mut d, &mut h, &next, end_us);
            assert!(e.play_to_end_of_stream(&mut d, &mut h));
            d.samples()
        };
        let reference = run(4_723, 6000);
        let early = run(3_869, 6000);
        let room = run(3_869, 0);
        let at = |ms| ms * RATE as usize * 2 / 1_000;
        assert_eq!(early.len(), reference.len());
        assert!(early[..at(3_423)] == room[..at(3_423)], "the next deck must not come in early");
        assert!(early[at(3_444)..at(3_490)] != room[at(3_444)..at(3_490)], "the attack is on time");
        assert!(room[at(5_800)..at(6_200)].iter().any(|v| v.abs() > 40), "the last chord still rings");
        assert!(run(2_000, 6000).len() < reference.len(), "a stop before the cue still needs a shorter mix");
    }

    /// A reverb rings on a second after the outgoing song's last frame, the incoming song silent: the mix runs past
    /// the song (a stop glowing into the next song, the song itself gone with its fade), with no step where it ends.
    #[test]
    fn a_reverb_rings_on_after_the_song() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        let mut p = fade("b", 1_000_000);
        let m = &mut p.mixer;
        (m.duration_ms, m.out_fade_start_ms, m.out_fade_end_ms, m.in_fade_start_ms, m.in_fade_end_ms) = (3313, 531, 1131, 531, 831);
        m.reverb = Some(crate::types::Reverb { send: crate::types::Window { start_ms: 0, end_ms: 1063 }, decay_s: 4.5, wet_db: -8.0, phrase_db: None, landing_db: None, freeze_ms: 0, fill_break: false, low_cut_hz: 250.0 });
        h.plans.insert("a".into(), p);
        e.configure(&mut d, &mut h, stream("a", FMT));
        // The song ends where its fade does.
        feed(&mut e, &mut d, &mut h, &sine(440.0, RATE, 2.131, 0), 0);
        let passed = d.samples().len() / 2;
        e.configure(&mut d, &mut h, stream("b", FMT));
        e.handle_discontinuity(&mut d, &mut h);
        feed(&mut e, &mut d, &mut h, &tone(0, 4.0), 2_131_000);
        assert!(!h.log.iter().any(|l| l.contains("made to fit")), "{:?}", h.log);
        let s: Vec<f64> = d.samples().iter().step_by(2).map(|&v| v as f64).collect();
        let at = |secs: f64| passed + (secs * RATE as f64) as usize;
        let rms = |from: f64, to: f64| (s[at(from)..at(to)].iter().map(|v| v * v).sum::<f64>() / (at(to) - at(from)) as f64).sqrt();
        let db = 20.0 * (rms(2.081, 2.181) / (8000.0 / std::f64::consts::SQRT_2)).log10();
        assert!(db > -30.0, "the reverb a second after the song, {db:.1} dB against the song");
        let own = 8000.0 * std::f64::consts::TAU * 440.0 / RATE as f64;
        let step = s[at(1.0)..at(1.3)].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f64::max);
        assert!(step < own, "a step of {step:.0} where the song ends, the sine's own {own:.0}");
    }

    /// A seek into a mix past where it stops hearing the outgoing song: the mix plays on from there to its end, the
    /// incoming song where the plan has it. A plan that comes once the song was heard alone past that lets it play on.
    #[test]
    fn a_seek_past_what_a_mix_hears_mixes_on() {
        for landed in [true, false] {
            let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
            let mut p = fade("b", 1_000_000);
            (p.mixer.duration_ms, p.mixer.out_fade_start_ms, p.mixer.out_fade_end_ms, p.mixer.in_fade_start_ms, p.mixer.in_fade_end_ms) = (3313, 531, 1131, 531, 831);
            if landed {
                h.plans.insert("a".into(), p.clone());
                e.flush(&mut h);
            }
            e.configure(&mut d, &mut h, stream("a", FMT));
            if !landed {
                feed(&mut e, &mut d, &mut h, &tone(1000, 1.0), 1_500_000);
                h.plans.insert("a".into(), p);
                e.replan(&mut h, 2_500_000, None);
            }
            // 2.5 s in: a second and a half into the mix, past what it hears of a, half a second of a left.
            feed(&mut e, &mut d, &mut h, &tone(1000, 0.5), 2_500_000);
            let passed = d.samples().len() / 2;
            e.configure(&mut d, &mut h, stream("b", FMT));
            e.handle_discontinuity(&mut d, &mut h);
            if !landed {
                assert!(h.log.iter().any(|l| l.contains("not mixed")) && passed == (1.5 * RATE as f64) as usize, "a plays on: {:?}", h.log);
                assert_eq!(h.unmixed("a"), Some(Unmixed::PlanLate));
                continue;
            }
            // b is entered 1.5 s in: 1.7 s of it mixed, then a second more past the mix's 1.813 s left.
            let first = (3.2 * RATE as f64) as usize;
            feed(&mut e, &mut d, &mut h, &numbered(0, first), 0);
            assert!(matches!(e.flight.phase, Phase::Mix { .. }), "the mix runs to its end: {:?}", h.log);
            feed(&mut e, &mut d, &mut h, &numbered(first, RATE as usize), FMT.us(first * 4));
            assert!(e.flight.phase == Phase::Pass && !h.log.iter().any(|l| l.contains("made to fit")), "{:?}", h.log);
            let heard = frames_heard(&d);
            let from = (1.5 * RATE as f64).round() as usize;
            assert_eq!(heard.len() - passed, first + RATE as usize - from, "b from 1.5 s, where the plan has it");
            assert!(heard[passed..].iter().enumerate().all(|(j, &f)| f == ((from + j) % 16_000) as f64), "b alone, its fade done");
        }
    }

    #[test]
    fn heard_lags_while_holding() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        h.plans.insert("a".into(), fade("b", 1_000_000));
        e.configure(&mut d, &mut h, stream("a", FMT));
        feed(&mut e, &mut d, &mut h, &tone(1000, 3.0), 0);
        d.position = Some(500_000);
        let reported = e.position_us(&mut d, &mut h, false).unwrap();
        assert!(reported > 500_000, "the held ending counts as played so the next track is read in time");
        let heard = e.heard();
        assert_eq!(heard.id, Some(b'a' as u64));
        assert_eq!(heard.us, 500_000);
        // The fade starts at 1 s and crosses over at its middle.
        assert!((heard.until_us - 2_000_000).abs() <= 23, "the ear leaves a where b becomes the louder, to the frame: {}", heard.until_us);
    }

    /// Regression: with less than 20 ms held yet, the place said was ahead by what was held, and a jam's guests
    /// starting by it started that much early.
    #[test]
    fn the_place_heard_is_exact_from_the_first_sample_held() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        h.plans.insert("a".into(), fade("b", 1_000_000));
        e.configure(&mut d, &mut h, stream("a", FMT));
        feed(&mut e, &mut d, &mut h, &tone(1000, 1.016), 0);
        d.position = Some(500_000);
        let reported = e.position_us(&mut d, &mut h, false).unwrap();
        assert!((515_000..517_000).contains(&reported), "16 ms are held: {reported}");
        assert_eq!((e.heard().id, e.heard().us), (Some(b'a' as u64), 500_000));
    }

    #[test]
    fn a_delayed_entrance_does_not_shorten_the_ending_under_a_tempo_bend() {
        let mut p = fade("b", 1_000_000);
        p.mixer.tempo_ratio = 0.96;
        p.mixer.bend = Some(crate::types::Bend { start_ms: 800, end_ms: 2_000 });
        p.mixer.in_delay_ms = 500;
        let m = &p.mixer;
        // The old deck plays 800 ms straight, then speeds up to 1 / 0.96.
        // The new deck only plays the last 300 ms before the bend.
        assert_eq!(p.hold_us(), 2_025_000);
        assert_eq!(m.in_song_ms(400.0), 0.0);
        assert!((m.in_song_ms(2_000.0) - 1_464.0).abs() < 1e-6);
        for at in [250.0, 800.0, 1_400.0, 2_000.0] {
            assert!((m.wall_of_out_song(m.out_song_ms(at)) - at).abs() < 1e-6);
        }
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        h.plans.insert("a".into(), p);
        e.configure(&mut d, &mut h, stream("a", FMT));
        feed(&mut e, &mut d, &mut h, &tone(4000, 3.025), 0);
        assert!(matches!(e.flight.phase, Phase::Hold(h) if h.len == FMT.bytes(2_025_000)));
    }

    /// With silence on the first deck, measure when a click from the second reaches the output.
    fn heard_click(p: Plan, outgoing: &[u8], hit: i64) -> f64 {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        h.plans.insert("a".into(), p);
        e.configure(&mut d, &mut h, stream("a", FMT));
        feed(&mut e, &mut d, &mut h, outgoing, 0);
        let passed = d.samples().len() / 2;
        e.configure(&mut d, &mut h, stream("b", FMT));
        e.handle_discontinuity(&mut d, &mut h);
        let mut b = tone(0, 3.0);
        let at = FMT.bytes(hit * 1_000);
        let click = tone(12_000, 0.005);
        b[at..at + click.len()].copy_from_slice(&click);
        feed(&mut e, &mut d, &mut h, &b, 0);
        let heard = d.samples().iter().step_by(2).skip(passed).position(|v| v.unsigned_abs() > 2_000).unwrap();
        heard as f64 * 1_000.0 / RATE as f64
    }

    #[test]
    fn a_delayed_pickup_joins_the_tempo_bend_in_progress() {
        for (delay, first, last, hit, ratio, keep_pitch) in [
            (200, 400, 1_600, 950, 0.92, false),
            (1_000, 0, 2_000, 600, 0.92, false),
            (1_000, 0, 2_000, 1_350, 1.08, true),
            (1_500, 0, 1_000, 260, 1.08, true),
        ] {
            let mut p = fade("b", 1_000_000);
            p.mixer.keep_pitch = keep_pitch;
            p.mixer.tempo_ratio = ratio;
            p.mixer.bend = Some(crate::types::Bend { start_ms: first, end_ms: last });
            p.mixer.in_delay_ms = delay;
            let expected = p.mixer.wall_of_in_song(hit as f64);
            let ms = heard_click(p, &tone(0, 3.2), hit);
            assert!((ms - expected).abs() < 1.0, "delayed {delay} ms, heard the hit at {ms} ms, expected {expected} ms");
        }
    }

    #[test]
    fn rounding_the_last_frame_does_not_cancel_a_tempo_bend() {
        let mut p = fade("b", 1_000_000);
        p.mixer.tempo_ratio = 1.08;
        p.mixer.bend = Some(crate::types::Bend { start_ms: 400, end_ms: 1_600 });
        let hit = 1_500;
        let expected = p.mixer.wall_of_in_song(hit as f64);
        let audio = tone(0, 3.0);
        let end = FMT.bytes(1_000_000) + FMT.bytes(p.hold_us());
        // The measured duration of the song was rounded to milliseconds.
        let rounded = &audio[..end - FMT.frame_bytes()];
        let ms = heard_click(p.clone(), rounded, hit);
        assert!((ms - expected).abs() < 1.0, "heard the hit at {ms} ms, expected {expected} ms");

        // Six missing milliseconds at the very bottom of a smooth fade
        // should not move the beat of the other deck either.
        p.mixer.fade_curve = crate::types::FadeCurve::SineSquared;
        let faded = &audio[..end - FMT.bytes(6_000)];
        let ms = heard_click(p.clone(), faded, hit);
        assert!((ms - expected).abs() < 1.0, "faded out at {ms} ms, expected {expected} ms");

        // Nor does a genuinely short file: what is left of the two decks bends together.
        let short = &audio[..end - FMT.bytes(250_000)];
        let ms = heard_click(p, short, hit);
        assert!((ms - expected).abs() < 1.0, "heard the hit at {ms} ms, expected {expected} ms");
    }

    /// The way out if an ending is ever mixed without its stretcher, which `prepare` makes for every plan in the format
    /// the hold is in: no playback gets here, so the test takes it away. The next song keeps its tempo, and says so.
    #[test]
    fn a_bend_without_its_stretcher_keeps_the_ending_at_its_own_speed() {
        let mut p = fade("b", 1_000_000);
        (p.mixer.tempo_ratio, p.mixer.keep_pitch) = (1.03, false);
        p.mixer.bend = Some(crate::types::Bend { start_ms: 0, end_ms: 1_000 });
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        h.plans.insert("a".into(), p.clone());
        e.configure(&mut d, &mut h, stream("a", FMT));
        feed(&mut e, &mut d, &mut h, &sine(HZ, RATE, 4.0, 0), 0);
        assert!(e.holding());
        e.out_stretch = None;
        e.configure(&mut d, &mut h, stream("b", FMT));
        e.handle_discontinuity(&mut d, &mut h);
        feed(&mut e, &mut d, &mut h, &tone(0, 5.0), 4_000_000);
        let changes = &h.trace.records().next().unwrap().changes;
        let [change] = &changes[..] else { panic!("{changes:?}") };
        assert_eq!((change.why, change.plan.bend, change.plan.tempo_ratio), (Change::Unstretched, None, 1.03));
        // Ahead of most of the fade: "a" alone at its own pitch.
        let left: Vec<i16> = d.samples().iter().step_by(2).copied().collect();
        let hz = left[RATE as usize..RATE as usize * 2].windows(2).filter(|w| w[0] < 0 && w[1] >= 0).count() as f64;
        assert!((hz - HZ).abs() <= 1.0, "{hz} Hz");
    }

    #[test]
    fn a_tempo_bend_hands_over_at_the_incoming_songs_actual_position() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        let mut p = fade("b", 1_000_000);
        p.mixer.tempo_ratio = 0.92;
        p.mixer.bend = Some(crate::types::Bend { start_ms: 0, end_ms: 1_000 });
        h.plans.insert("a".into(), p);
        e.configure(&mut d, &mut h, stream("a", FMT));
        feed(&mut e, &mut d, &mut h, &tone(4000, 3.2), 0);
        let mixed_from = d.taken.len();
        e.configure(&mut d, &mut h, stream("b", FMT));
        e.handle_discontinuity(&mut d, &mut h);
        feed(&mut e, &mut d, &mut h, &tone(-4000, 4.0), 3_200_000);
        // The faders cross one second in. A linear ramp from 0.92 to 1 has played 960 ms of b.
        let handoff = d.taken[mixed_from].1 + 960_000;
        d.position = Some(handoff - 1_000);
        e.position_us(&mut d, &mut h, false);
        assert_eq!(e.until_heard_changes_us(true), Some(1_000));
        assert_eq!(e.heard().id, Some(b'a' as u64));
        assert!(e.heard().us.abs_diff(e.heard().until_us) < 2_000);
        d.position = Some(handoff);
        e.position_us(&mut d, &mut h, false);
        assert_eq!(e.heard().id, None);
    }

    #[test]
    fn stretch_returns_to_track_clock() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        let mut p = fade("b", 1_000_000);
        (p.mixer.tempo_ratio, p.mixer.tempo_ramp_ms) = (1.03, 500);
        h.plans.insert("a".into(), p);
        e.configure(&mut d, &mut h, stream("a", FMT));
        feed(&mut e, &mut d, &mut h, &tone(4000, 3.0), 0);
        e.configure(&mut d, &mut h, stream("b", FMT));
        e.handle_discontinuity(&mut d, &mut h);
        feed(&mut e, &mut d, &mut h, &tone(-4000, 6.0), 3_000_000);
        assert!(d.discontinuities >= 2, "a resync into the mix and one back onto real timestamps: {}", d.discontinuities);
        let s = d.samples();
        assert!(s[s.len() - 10..].iter().all(|&v| (v + 4000).abs() <= 1), "after the stretch the track plays as it is");
        // Regression: the stretcher's last audio was stamped 0, pulling the clock back so the next
        // hold was never released. Timestamps must only move forward from the mix on.
        let from_mix: Vec<i64> = d.taken.iter().map(|(_, p)| *p).skip_while(|&p| p < 1_000_000).collect();
        assert!(from_mix.windows(2).all(|w| w[1] >= w[0]), "{from_mix:?}");
    }

    /// `a` mixes into `b` 3 % fast, its tempo ramping back over 10 s after the mix, longer than `b` (`b_secs` of
    /// `b_value`, from 3 s): `b` ends while it is still stretched.
    fn into_a_short_stretched_song(e: &mut TransitionEngine, d: &mut Down, h: &mut Host_, keep_pitch: bool, b_secs: f64, b_value: i16) {
        let mut p = fade("b", 1_000_000);
        (p.mixer.tempo_ratio, p.mixer.keep_pitch, p.mixer.tempo_ramp_ms) = (1.03, keep_pitch, 10_000);
        h.plans.insert("a".into(), p);
        e.configure(d, h, stream("a", FMT));
        feed(e, d, h, &tone(0, 3.0), 0);
        e.configure(d, h, stream("b", FMT));
        e.handle_discontinuity(d, h);
        e.set_output_stream_offset_us(3_000_000);
        feed(e, d, h, &tone(b_value, b_secs), 3_000_000);
    }

    /// The song after a short one that ended still stretched plays as it is, sample for sample.
    #[test]
    fn a_song_after_a_stretched_one_plays_as_it_is() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        into_a_short_stretched_song(&mut e, &mut d, &mut h, false, 3.0, 4000);
        e.configure(&mut d, &mut h, stream("c", FMT));
        e.handle_discontinuity(&mut d, &mut h);
        e.set_output_stream_offset_us(6_000_000);
        let c = ramp(2 * RATE as usize);
        feed(&mut e, &mut d, &mut h, &c, 6_000_000);
        let s = d.samples();
        let last: Vec<u8> = s[s.len() - 2 * RATE as usize..].iter().flat_map(|v| v.to_le_bytes()).collect();
        assert!(last == c[c.len() - last.len()..], "c's last second is c's own");
    }

    /// A short song still stretched at its end plays all of it: what the stretcher holds goes out.
    #[test]
    fn a_song_ending_stretched_plays_to_its_end() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        let mut m = fade("b", 1_000_000).mixer;
        (m.tempo_ratio, m.tempo_ramp_ms) = (1.03, 10_000);
        into_a_short_stretched_song(&mut e, &mut d, &mut h, true, 3.0, -4000);
        assert!(e.play_to_end_of_stream(&mut d, &mut h));
        let b = (d.samples().len() / 2 - RATE as usize) as f64 / RATE as f64;
        let want = m.wall_of_in_song(3000.0) / 1000.0;
        assert!((b - want).abs() < 0.01, "b plays {b:.3} s, all of it {want:.3} s");
    }

    /// A song's ending held while it is still stretched from the mix into it: held where its plan starts, not late.
    #[test]
    fn a_stretched_song_holds_its_ending_on_time() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        h.plans.insert("b".into(), fade("c", 2_500_000));
        into_a_short_stretched_song(&mut e, &mut d, &mut h, false, 5.0, 4000);
        assert!(e.holding(), "{}", e.words());
        assert!(!h.log.iter().any(|l| l.contains("late hold")), "{:?}", h.log);
    }

    #[test]
    fn a_key_return_finishes_before_an_early_following_transition() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        let mut p = fade("b", 1_000_000);
        p.mixer.in_key = Some(crate::types::KeyShift { semitones: 2.0, ramp_ms: 32_000 });
        h.plans.insert("a".into(), p);
        h.plans.insert("b".into(), fade("c", 12_000_000));
        e.configure(&mut d, &mut h, stream("a", FMT));
        feed(&mut e, &mut d, &mut h, &tone(0, 3.0), 0);
        e.configure(&mut d, &mut h, stream("b", FMT));
        e.handle_discontinuity(&mut d, &mut h);
        e.set_output_stream_offset_us(3_000_000);
        let note: Vec<u8> = (0..14 * RATE).flat_map(|i| {
            let v = (6000.0 * (std::f64::consts::TAU * 220.0 * i as f64 / RATE as f64).sin()) as i16;
            [v, v].into_iter().flat_map(i16::to_le_bytes)
        }).collect();
        let end = FMT.bytes(12_000_000);
        feed(&mut e, &mut d, &mut h, &note[..end], 3_000_000);
        // The last quarter second before the hold must already be the native recording.
        let last = FMT.bytes(250_000);
        let heard: Vec<_> = d.taken.iter().flat_map(|(v, _)| v.iter().copied()).collect();
        assert!(heard.ends_with(&note[end - last..end]), "the next hold would interrupt the key glide");
        feed(&mut e, &mut d, &mut h, &note[end..], 15_000_000);
        assert!(e.holding() && !h.log.iter().any(|l| l.contains("late hold")), "{:?}", h.log);
    }

    /// Seconds of output at `f` taken after the first `from` bytes.
    fn secs_after(d: &Down, from: usize, f: Format) -> f64 {
        let got = d.taken.iter().map(|(b, _)| b.len()).sum::<usize>() - from;
        got as f64 / f.frame_bytes() as f64 / f.rate as f64
    }

    fn taken(d: &Down) -> usize {
        d.taken.iter().map(|(b, _)| b.len()).sum()
    }

    #[test]
    fn pinned_format_not_converted() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        e.configure(&mut d, &mut h, stream("a", F48));
        feed_in(&mut e, &mut d, &mut h, &tone_at(1000, 48_000, 0.5), F48, 0);
        e.handle_discontinuity(&mut d, &mut h);
        e.configure(&mut d, &mut h, stream("b", FMT));
        let before = taken(&d);
        feed(&mut e, &mut d, &mut h, &tone(700, 1.0), 1_000_000);
        let secs = secs_after(&d, before, F48);
        assert!((secs - 1.0).abs() < 0.01, "the 44.1 kHz song is converted: {secs}");
        e.handle_discontinuity(&mut d, &mut h);
        e.configure(&mut d, &mut h, stream("c", F48));
        let before = taken(&d);
        let c = tone_at(300, 48_000, 1.0);
        feed_in(&mut e, &mut d, &mut h, &c, F48, 2_000_000);
        // The converter's leftover of b may come first; then c untouched.
        let got = taken(&d) - before;
        assert!(got <= c.len() + 64 && got + 64 >= c.len(), "c goes down sample for sample: {got} of {} bytes", c.len());
        let s = d.samples();
        assert!(s[s.len() - 1000..].iter().all(|&v| v == 300));
        assert_eq!(d.configured.len(), 1);
    }

    #[test]
    fn mix_into_other_rate_converts_it() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        h.plans.insert("a".into(), fade("b", 1_000_000));
        e.configure(&mut d, &mut h, stream("a", FMT));
        feed(&mut e, &mut d, &mut h, &tone(8000, 3.0), 0);
        e.configure(&mut d, &mut h, stream("b", F48));
        e.handle_discontinuity(&mut d, &mut h);
        feed_in(&mut e, &mut d, &mut h, &tone_at(-8000, 48_000, 3.0), F48, 3_000_000);
        let frames = d.samples().len() / 2;
        // 1 s alone + b's 3 s, less the converter's lookahead (< 2 ms).
        let want = RATE as usize * 4;
        assert!(frames.abs_diff(want) < 160, "{frames} frames, not {want}");
        let s = d.samples();
        // Dithered after conversion: within a step.
        assert!(s[s.len() - 1000..].iter().all(|&v| (v + 8000).abs() <= 1), "b plays alone after the fade");
        assert_eq!(d.configured.len(), 1);
    }

    /// The song after next announced ahead while a mix into a converted song plays: the mixed-in song is converted to
    /// its end, at the output's rate.
    #[test]
    fn a_song_announced_ahead_leaves_the_mixed_in_one_converted() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        h.plans.insert("a".into(), fade("b", 1_000_000));
        e.configure(&mut d, &mut h, stream("a", FMT));
        feed(&mut e, &mut d, &mut h, &tone(0, 3.0), 0);
        e.configure(&mut d, &mut h, stream("b", F48));
        e.handle_discontinuity(&mut d, &mut h);
        let passed = d.samples().len() / 2;
        let b = tone_at(-8000, 48_000, 3.0);
        feed_in(&mut e, &mut d, &mut h, &b[..F48.bytes(1_000_000)], F48, 3_000_000);
        e.configure(&mut d, &mut h, stream("c", FMT));
        feed_in(&mut e, &mut d, &mut h, &b[F48.bytes(1_000_000)..], F48, 4_000_000);
        let secs = (d.samples().len() / 2 - passed) as f64 / RATE as f64;
        assert!((secs - 3.0).abs() < 0.005, "b's 3 s play as 3 s, not {secs:.3}");
    }

    #[test]
    fn stretched_mix_into_other_rate() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        let mut p = fade("b", 1_000_000);
        (p.mixer.tempo_ratio, p.mixer.tempo_ramp_ms) = (1.03, 500);
        h.plans.insert("a".into(), p);
        e.configure(&mut d, &mut h, stream("a", FMT));
        feed(&mut e, &mut d, &mut h, &tone(4000, 3.0), 0);
        e.configure(&mut d, &mut h, stream("b", F48));
        e.handle_discontinuity(&mut d, &mut h);
        feed_in(&mut e, &mut d, &mut h, &tone_at(-4000, 48_000, 6.0), F48, 3_000_000);
        let frames = d.samples().len() / 2;
        // 1 s alone, then 6 s of b with the first 2.5 s up to 3 % fast.
        let secs = frames as f64 / RATE as f64;
        assert!((6.8..7.05).contains(&secs), "{secs} s");
        let s = d.samples();
        assert!(s[s.len() - 10..].iter().all(|&v| (v + 4000).abs() <= 1), "after the stretch the track plays as it is");
    }

    #[test]
    fn gapless_follows_next_rate() {
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        e.follow_rate = true;
        e.configure(&mut d, &mut h, stream("a", FMT));
        feed(&mut e, &mut d, &mut h, &tone(1000, 1.0), 0);
        e.configure(&mut d, &mut h, stream("b", F48));
        e.handle_discontinuity(&mut d, &mut h);
        let before = taken(&d);
        let b = sine(HZ, 48_000, 1.0, 0);
        feed_in(&mut e, &mut d, &mut h, &b, F48, 1_000_000);
        assert_eq!(d.configured.len(), 2, "opened again for b");
        let got: Vec<u8> = d.taken.iter().flat_map(|t| t.0.iter().copied()).skip(before).collect();
        assert!(got == b, "b sample for sample");
        assert!(!h.log.iter().any(|l| l.contains("converting")), "{:?}", h.log);
        // Mixed into, it is still converted.
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        e.follow_rate = true;
        h.plans.insert("a".into(), fade("b", 1_000_000));
        e.configure(&mut d, &mut h, stream("a", FMT));
        feed(&mut e, &mut d, &mut h, &tone(8000, 3.0), 0);
        e.handle_discontinuity(&mut d, &mut h);
        e.configure(&mut d, &mut h, stream("b", F48));
        feed_in(&mut e, &mut d, &mut h, &tone_at(-8000, 48_000, 3.0), F48, 3_000_000);
        assert_eq!(d.configured.len(), 1, "the mix at a's rate");
        assert!(h.log.iter().any(|l| l.contains("converting 48000 Hz x2 -> 44100 Hz x2")), "{:?}", h.log);
    }

    #[test]
    fn converter_carries_across_join() {
        // a (44.1) mixes into b (48, converted); c (48) follows b gaplessly. The converter must carry
        // on (no reopen, no reset click): a tone through b into c stays one tone.
        let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
        e.follow_rate = true;
        h.plans.insert("a".into(), fade("b", 1_000_000));
        e.configure(&mut d, &mut h, stream("a", FMT));
        feed(&mut e, &mut d, &mut h, &tone(0, 3.0), 0);
        e.handle_discontinuity(&mut d, &mut h);
        e.configure(&mut d, &mut h, stream("b", F48));
        let b = sine(HZ, 48_000, 4.0, 0);
        feed_in(&mut e, &mut d, &mut h, &b, F48, 3_000_000);
        e.configure(&mut d, &mut h, stream("c", F48));
        e.handle_discontinuity(&mut d, &mut h);
        let from = d.samples().len() / 2;
        feed_in(&mut e, &mut d, &mut h, &sine(HZ, 48_000, 1.0, 48_000 * 4), F48, 7_000_000);
        assert_eq!(d.configured.len(), 1, "no opening again between b and c");
        assert_eq!(h.log.iter().filter(|l| l.contains("converting 48000")).count(), 1, "one converter, b's: {:?}", h.log);
        let left: Vec<f64> = d.samples().as_chunks::<2>().0.iter().map(|c| c[0] as f64).collect();
        let own = 8000.0 * std::f64::consts::TAU * HZ / RATE as f64;
        let near = &left[from - 2_000..from + 2_000];
        let step = near.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f64::max);
        assert!(step <= own * 1.01 + 2.0, "a step of {step:.0} at the join, the tone's own {own:.0}");
        let hz = last_second_hz(&d, FMT);
        assert!((hz - HZ).abs() < 1.0, "c at its own pitch, converted: {hz}");
    }

    // ---- tempo after a beat-matched mix, a seek, a skip or a pause ----

    const F48: Format = Format { rate: 48_000, ..FMT };
    const HZ: f64 = 1000.0;

    /// `secs` of a stereo 16-bit sine of `hz` at `rate`, starting at frame `from`.
    fn sine(hz: f64, rate: u32, secs: f64, from: usize) -> Vec<u8> {
        let frames = (rate as f64 * secs) as usize;
        (from..from + frames)
            .flat_map(|k| {
                let v = ((k as f64 * hz * std::f64::consts::TAU / rate as f64).sin() * 8000.0).round() as i16;
                [v, v]
            })
            .flat_map(i16::to_le_bytes)
            .collect()
    }

    /// Pitch of the last second taken, from zero crossings.
    fn last_second_hz(d: &Down, f: Format) -> f64 {
        let s = d.samples();
        let left: Vec<i16> = s.as_chunks::<2>().0.iter().map(|c| c[0]).collect();
        let w = &left[left.len() - f.rate as usize..];
        w.windows(2).filter(|p| (p[0] < 0) != (p[1] < 0)).count() as f64 / 2.0
    }

    /// A 2 s beat-matched mix into `c` 1 s in, `c` 4 % fast (pitch too), ramped back over 1 s.
    fn beat_matched() -> Plan {
        let mut p = fade("c", 1_000_000);
        (p.mixer.tempo_ratio, p.mixer.keep_pitch, p.mixer.tempo_ramp_ms) = (1.04, false, 1000);
        p
    }

    /// `a` (48 kHz) pins the output, `b` (44.1) is converted, `b` mixes into `c` (48); returns with
    /// `secs` of `c` fed.
    fn into_the_mix(e: &mut TransitionEngine, d: &mut Down, h: &mut Host_, secs: f64) {
        h.plans.insert("b".into(), beat_matched());
        e.configure(d, h, stream("a", F48));
        feed_in(e, d, h, &sine(HZ, 48_000, 1.0, 0), F48, 0);
        e.configure(d, h, stream("b", FMT));
        e.handle_discontinuity(d, h);
        e.set_output_stream_offset_us(1_000_000);
        feed_in(e, d, h, &sine(HZ, RATE, 3.0, 0), FMT, 1_000_000);
        assert!(h.log.iter().any(|l| l.starts_with("holding the ending")), "{:?}", h.log);
        e.configure(d, h, stream("c", F48));
        e.handle_discontinuity(d, h);
        e.set_output_stream_offset_us(4_000_000);
        feed_in(e, d, h, &sine(HZ, 48_000, secs, 0), F48, 4_000_000);
    }

    fn assert_own_pitch(d: &Down, what: &str) {
        let hz = last_second_hz(d, F48);
        assert!((hz - HZ).abs() < 3.0, "{what}: the song plays at {hz} Hz, not {HZ} (x{:.4})", hz / HZ);
    }

    /// After a beat-matched mix the song is back at its own pitch, however it was left.
    #[test]
    fn tempo_restored() {
        type Then = fn(&mut TransitionEngine, &mut Down, &mut Host_);
        let seek: Then = |e, d, h| {
            e.flush(h);
            feed_in(e, d, h, &sine(HZ, 48_000, 3.0, 48_000 * 20), F48, 24_000_000);
        };
        let cases: [(&str, f64, Then); 5] = [
            ("after the mix and the ramp", 6.0, |_, _, _| {}),
            ("after a seek in the mix", 0.5, seek),
            // 0.5 s after the 2 s mix: inside the ramp.
            ("after a seek in the ramp", 2.5, seek),
            ("after a skip in the mix", 0.5, |e, d, h| {
                for (k, id) in ["d", "c"].into_iter().enumerate() {
                    e.flush(h);
                    e.configure(d, h, stream(id, F48));
                    feed_in(e, d, h, &sine(HZ, 48_000, 3.0, 0), F48, 30_000_000 + k as i64 * 10_000_000);
                    assert_own_pitch(d, id);
                }
            }),
            ("after a pause in the mix", 0.5, |e, d, h| {
                // Paused: only position queries, nothing flowing.
                for _ in 0..50 {
                    h.now += 100;
                    e.position_us(d, h, false);
                }
                feed_in(e, d, h, &sine(HZ, 48_000, 5.0, 24_000), F48, 4_500_000);
            }),
        ];
        for (what, secs, then) in cases {
            let (mut e, mut d, mut h) = (TransitionEngine::new(), Down::default(), Host_::default());
            into_the_mix(&mut e, &mut d, &mut h, secs);
            then(&mut e, &mut d, &mut h);
            assert_own_pitch(&d, what);
        }
    }
}
