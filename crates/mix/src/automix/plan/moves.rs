//! Moves for a pair that is not beat-matched, or whose beat-matched mix lets the outgoing singing go, and blends that
//! need no lock: each a plan and what it is worth, or none where the pair does not allow it; [`super::plan`] keeps the
//! best. Recipes and their sources:
//! docs/research/automix-dj.md and automix-software.md (B6 to B14).

mod answer;
pub(super) use answer::{make_room, still_fits};
mod pickup;
pub(super) use pickup::{across_tempos, after_last_note, after_ring};
mod response;
pub(super) use response::{after_signoff, after_slowdown, answer_ending, answer_on_kick, over_fade, trade_bar};

use super::*;
use crate::automix::mixer::fader_gains;
use crate::types::{Edge, Band, BarProfile, Roll, Duck, FaderRide, MidDip, Opening, Part, Reverb, Window};

/// A plan and its worth; the higher wins.
pub(super) struct Move {
    pub plan: TransitionPlan,
    pub worth: f64,
}

/// A switch can have more than one way into its chosen phrase.
pub(super) struct Segue {
    pub plan: TransitionPlan,
    pub worth: f64,
    pub entrance: Option<handoff::Entrance>,
}

impl From<Move> for Segue {
    fn from(m: Move) -> Self {
        Self { plan: m.plan, worth: m.worth, entrance: None }
    }
}

/// What each move reads: the outgoing song at its end, the incoming one at its start, the room, the settings and
/// why the pair is not beat-matched (for the log).
pub(super) struct Pair<'a> {
    pub a: &'a TrackAnalysis,
    pub b: Option<&'a TrackAnalysis>,
    pub room: Room,
    pub s: &'a AutoMixSettings,
    pub why_not: &'a str,
}

impl Pair<'_> {
    /// [`beat_of`] the outgoing song, for a move that filters or adds an effect: none with effects off.
    fn effect_beat(&self) -> Option<(f64, bool)> {
        beat_of(self.a).filter(|_| self.s.filter_effects)
    }
}

/// Worth of each move before what it costs, roughly how good it sounds when it fits: a song that stops on a last hit
/// ringing out a bar or more ends on its stop, the next song coming in under the ring; then a beatless blend, more the
/// longer it runs; a reverb where it fits; a stop with no ring to start under where none of those does, before the quick
/// handovers (echo, filter-out), heard as cuts. No loop of a song's last bars and no brake: heard as tricks.
const STOP_GLOW_WORTH: f64 = 2.8;
const STOP_WORTH: f64 = 2.7;
const CUT_STOP_GLOW_WORTH: f64 = 0.87;
const CUT_STOP_WORTH: f64 = 0.85;
const BEATLESS_WORTH: f64 = 2.0;
const LAST_LINE_WORTH: f64 = 1.5;
const REVERB_WORTH: f64 = 1.3;
const ECHO_WORTH: f64 = 0.9;
/// An echo of songs with no measured levels: any clean way out that fits comes first.
const ECHO_UNHEARD_COST: f64 = 0.3;
const FILTER_OUT_WORTH: f64 = 0.8;
/// The most a DJ makes of an ending left alone, ringing out or quiet.
pub(super) const HUSHED_WORTH: f64 = 0.8;
const MELT_WORTH: f64 = 1.0;
/// Each of the short blend's crossings (afterglow, rise), and more for the one that suits the pair ([`Suits`]).
const CROSSING_WORTH: f64 = 0.85;
const SUITS_WORTH: f64 = 0.15;
pub(super) const FADE_WORTH: f64 = 0.4;
/// Per second of beatless overlap, up to [`BEATLESS_MAX_MS`].
const BEATLESS_LENGTH_WORTH: f64 = 0.03;
/// An effect handover off a trusted grid, on the song's tempo alone.
const OFF_GRID_COST: f64 = 0.3;

/// What the same kind twice in a row costs: a marked move is heard as a tic, a plain one as a machine. The short blend's reverb
/// is a soft glow, heard again sooner than a fade.
pub(super) fn repeat_cost(kind: TransitionKind, style: MixStyle) -> f64 {
    match kind {
        TransitionKind::ReverbWash if style == MixStyle::ShortBlend => 0.4,
        TransitionKind::Brake | TransitionKind::ReverbWash => 2.0,
        TransitionKind::EchoOut | TransitionKind::FilterOut => 0.6,
        TransitionKind::FilterRide => 1.3,
        TransitionKind::LoopRamp => 0.8,
        TransitionKind::BeatlessBlend => 0.2,
        _ => 0.0,
    }
}

/// Why the pair is not beat-matched, as a reason ends with it.
pub(super) fn tail(why_not: &str) -> String {
    if why_not.is_empty() { String::new() } else { format!(" ({why_not})") }
}

/// The bar of `bars` that `t` (ms) is in.
pub(super) fn bar_at(bars: &[BarProfile], t: f64) -> Option<&BarProfile> {
    let i = bars.partition_point(|b| b.start_ms as f64 <= t).checked_sub(1)?;
    let len = match (bars.get(i + 1), i.checked_sub(1).map(|j| &bars[j])) {
        (Some(n), _) => (n.start_ms - bars[i].start_ms) as f64,
        (None, Some(p)) => (bars[i].start_ms - p.start_ms) as f64,
        (None, None) => return None,
    };
    (t < bars[i].start_ms as f64 + len).then_some(&bars[i])
}

/// The mean of `f` over the bars of `bars` that start in `[from, to)`; None when none do.
pub(super) fn mean_over(bars: &[BarProfile], from: f64, to: f64, f: fn(&BarProfile) -> f32) -> Option<f32> {
    let mut total = 0.0;
    let mut count = 0;
    for bar in bars.iter().filter(|b| (from..to).contains(&(b.start_ms as f64))) {
        total += f(bar);
        count += 1;
    }
    (count > 0).then_some(total / count as f32)
}

/// The mean level of `bars` over `[from, to)` ms, each for as long as it lasts there; None where none does. A bar that lies
/// across an edge changes it little by little as the edge moves.
fn level_over(bars: &[BarProfile], from: f64, to: f64) -> Option<f32> {
    let (mut total, mut heard, mut len) = (0.0, 0.0, 0.0);
    for (i, bar) in bars.iter().enumerate() {
        let start = bar.start_ms as f64;
        // The last bar is as long as the one before it.
        len = bars.get(i + 1).map_or(len, |next| next.start_ms as f64 - start);
        let inside = ((start + len).min(to) - start.max(from)).max(0.0);
        total += inside * f64::from(bar.level_db);
        heard += inside;
    }
    (heard > 0.0).then_some((total / heard) as f32)
}

/// A bar with no beat in it, audible.
const BEATLESS_PULSE: f32 = 0.3;
pub(super) const AUDIBLE_DB: f32 = -30.0;
/// A bar with a kick in it: its lows and its beat.
const KICK_LOW_DB: f32 = -6.0;
const KICK_PULSE: f32 = 0.5;
/// An effect needs something to work on: the bars it works on no quieter than this on average against the song.
const EFFECT_SOURCE_DB: f32 = -12.0;

/// The outgoing bars from `from` to `to` hold enough music to work an effect on ([`EFFECT_SOURCE_DB`]): over a
/// dying fade-out it leaves a hole.
fn alive(a: &TrackAnalysis, from: f64, to: f64) -> bool {
    mean_over(&a.outro_bars, from - bar_ms(a) + 1.0, to, |b| b.level_db).is_none_or(|l| l >= EFFECT_SOURCE_DB)
}

const LOUD_DB: f32 = -6.0;
/// An energy drop: the incoming opening's first four bars this much under the outgoing exit.
const DROP_DB: f32 = 8.0;

/// The incoming bar at `at` hits: loud, with its beat. A quick handover (an echo, a filter-out, a brake) works only
/// onto one; onto anything softer it is heard as a cut.
fn bursts_in(b: &TrackAnalysis, at: f64) -> bool {
    bar_at(&b.intro_bars, at).is_some_and(|x| x.level_db >= LOUD_DB && x.pulse >= KICK_PULSE)
}

pub(super) fn beatless(b: &BarProfile) -> bool {
    b.pulse <= BEATLESS_PULSE && b.level_db >= AUDIBLE_DB
}

pub(super) fn kick(b: &BarProfile) -> bool {
    b.low_db >= KICK_LOW_DB && b.pulse >= KICK_PULSE
}

/// Keep the change between sustained drums and a sparse vocal brief.
/// An instrumental pad can still carry a long blend.
pub(super) const DRUMS_AND_VOICE_MS: i64 = 6_000;

pub(super) fn drums_against_voice(a: &TrackAnalysis, b: &TrackAnalysis) -> bool {
    enum Sound { Drums, BareVoice, Other }

    // Count active blocks over the audible end of the recording. A single
    // hit or a word followed by several seconds of rest is not a phrase.
    fn parts(song: &TrackAnalysis, edge: &Edge, tail: bool) -> Option<Sound> {
        const N: usize = (DRUMS_AND_VOICE_MS / Edge::LEVEL_MS) as usize;
        if !(-60.0..0.0).contains(&song.lufs) || edge.parts.len() != 4 * edge.levels.len() { return None; }
        let start = if tail {
            let from = (song.duration_ms - edge.levels.len() as i64 * Edge::LEVEL_MS).max(0);
            music_end(song, song.duration_ms) - from - DRUMS_AND_VOICE_MS
        } else { song.silence_start_ms };
        let i = usize::try_from(start.div_euclid(Edge::LEVEL_MS)).ok()?;
        let active = |part, db| Some(edge.part(part).get(i..i + N)?.iter()
            .filter(|&&v| -0.5 * f32::from(v) >= song.lufs - db).count());
        let drums = active(ear::DRUMS, NO_DRUMS_DB)?;
        if drums * 2 >= N { return Some(Sound::Drums); }
        if drums * 10 <= N && active(ear::VOICE, LEAD_UNDER_DB)? * 2 >= N { return Some(Sound::BareVoice); }
        Some(Sound::Other)
    }

    // Older analyses have only bar profiles. Allow a fill or a breath.
    fn phrase<'a>(bars: impl Iterator<Item = &'a BarProfile>) -> Sound {
        let mut drums = 0;
        let mut voice = 0;
        for bar in bars.skip_while(|x| x.level_db < AUDIBLE_DB).take(4) {
            if kick(bar) && bar.level_db >= LOUD_DB { drums += 1; }
            if beatless(bar) && bar.low_db <= -12.0 && bar.voice >= 0.3 { voice += 1; }
        }
        if drums >= 3 { Sound::Drums } else if voice >= 3 { Sound::BareVoice } else { Sound::Other }
    }

    let old = a.tail.as_ref().and_then(|e| parts(a, e, true)).unwrap_or_else(|| phrase(a.outro_bars.iter().rev()));
    let new = b.head.as_ref().and_then(|e| parts(b, e, false)).unwrap_or_else(|| phrase(b.intro_bars.iter()));
    matches!((old, new), (Sound::Drums, Sound::BareVoice) | (Sound::BareVoice, Sound::Drums))
}

/// Where the outgoing song's closing run of beatless bars starts, ms, when it is at least [`BEATLESS_MIN_BARS`]
/// long and reaches its end.
fn beatless_tail(a: &TrackAnalysis) -> Option<f64> {
    let mut run = a.outro_bars.iter().rev().skip_while(|b| b.level_db < AUDIBLE_DB).take_while(|b| beatless(b));
    let first = run.nth(BEATLESS_MIN_BARS - 1)?;
    Some(run.last().unwrap_or(first).start_ms as f64)
}

/// Where the incoming song's opening run of beatless bars ends, ms, when it is at least [`BEATLESS_MIN_BARS`] long.
fn beatless_head(b: &TrackAnalysis) -> Option<f64> {
    let mut bars = b.intro_bars.iter().skip_while(|x| x.level_db < AUDIBLE_DB).peekable();
    let mut run = std::iter::from_fn(|| bars.next_if(|x| beatless(x)));
    let first = run.nth(BEATLESS_MIN_BARS - 1)?;
    let last = run.last().unwrap_or(first);
    Some(bars.next().map_or_else(|| last.start_ms as f64 + bar_ms(b), |x| x.start_ms as f64))
}

const BEATLESS_MIN_BARS: usize = 4;
/// The longest beatless overlap.
const BEATLESS_MAX_MS: f64 = 30_000.0;

/// What a handover leaves on.
#[derive(Clone, Copy, PartialEq)]
enum ExitKind {
    /// A downbeat.
    Beat,
    /// A downbeat on a four-bar line of the outro.
    Phrase,
    /// The last word ([`last_word`]), wherever it falls.
    Word,
}

impl ExitKind {
    fn reason(self) -> &'static str {
        match self {
            Self::Beat => "",
            Self::Phrase => ", on the outro phrase",
            Self::Word => ", off its last word",
        }
    }
}

struct Exit {
    at: f64,
    kind: ExitKind,
}

/// Downbeats of `a` to leave on, best first: the latest before its music ends or turns quiet (an effect on a dying
/// fade-out leaves a hole), else a four-bar line of its outro within four bars of that, with nothing sung from
/// `unsung` before it, enough left in it to work on, and the skip cap kept when its dry sound falls over `fall`.
fn exits(a: &TrackAnalysis, out_dur: i64, beat: f64, fall: f64, unsung: f64) -> impl Iterator<Item = Exit> + '_ {
    let bpb = bar_beats(a);
    let bar = bpb as f64 * beat;
    let ending = Ending::of(a, out_dur);
    let end = if ending.breakdown { ending.music_end } else { ending.leave(0.0) };
    let quiet = (a.mixramp_end_ms > a.silence_start_ms).then_some(a.mixramp_end_ms as f64 + beat);
    let limit = quiet.map_or(end, |q| q.min(end));
    let bars = Bars::leaving(a, beat);
    let last = bars.before(limit);
    let on_line = move |x: f64| {
        a.outro_start_ms > 0 && {
            let lines = (x - a.outro_start_ms as f64) / (4.0 * bar);
            lines >= -0.01 && (lines - lines.round()).abs() < 0.01
        }
    };
    let fits = |x: f64| x - beat >= a.silence_start_ms as f64 && !sings_after(a, x - unsung) && ending.skipped(x + fall) <= MAX_SKIP_MS as f64 && alive(a, x - beat, x);
    let all: Vec<f64> = (0..=EXIT_BARS_BACK).map(|n| bars.back(last, n)).filter(|&x| fits(x)).collect();
    // If the last line reaches the closing phrase, keep its final bars. A quiet answer
    // or a singer following a fade can fall below the level used to mark the last word.
    let closing = sings_after(a, limit.min(ending.exit) - 4.0 * bar);
    let lined = all.iter().take(if closing { 1 } else { 4 }).copied().find(|&x| on_line(x));
    lined.into_iter().chain(all.into_iter().filter(move |&x| Some(x) != lined))
        .map(move |at| Exit { at, kind: if on_line(at) { ExitKind::Phrase } else { ExitKind::Beat } })
}

/// Where a handover leaves: the best of [`exits`] that `fits`, else, where the singing runs to the song's stop or
/// end, off its last word ([`last_word`]).
fn leave(a: &TrackAnalysis, out_dur: i64, beat: f64, fall: f64, unsung: f64, fits: impl Fn(f64) -> bool) -> Option<Exit> {
    exits(a, out_dur, beat, fall, unsung)
        .find(|x| fits(x.at))
        .or_else(|| last_word(a, out_dur, beat).filter(|&at| fits(at)).map(|at| Exit { at, kind: ExitKind::Word }))
}

/// Where a transition takes the incoming song from, ms: where its music is first heard, within its first third.
pub(super) fn music_start(b: Option<&TrackAnalysis>, in_dur: i64) -> i64 {
    b.map_or(0, |b| heard_from(b).clamp(0, in_dur / 3))
}

/// Where the incoming song's music is first heard: its start, past opening bars all under [`AUDIBLE_DB`] against
/// the song, skipped like silence (as far as [`MAX_SKIP_MS`]): a mix over them would hand over to near silence.
fn heard_from(b: &TrackAnalysis) -> i64 {
    let start = b.silence_start_ms;
    let bar = bar_ms(b);
    let bars = b.intro_bars.iter().filter(|x| x.start_ms as f64 + bar > start as f64);
    let heard = bars.enumerate().find(|(_, x)| x.level_db >= AUDIBLE_DB)
        .filter(|(i, x)| *i > 0 && x.start_ms - start <= MAX_SKIP_MS).map_or(start, |(_, x)| x.start_ms);
    if b.vocals.is_empty() { heard } else { heard.min(b.vocal_start_ms) }
}

/// Bars back from the end a handover may leave on.
const EXIT_BARS_BACK: i64 = 8;

// The grid tolerates a downbeat up to a quarter beat before the music.
// A pickup still has to start within the recording.
fn first_downbeat(b: &TrackAnalysis, music: f64, beat: f64) -> f64 {
    Bars::entering(b, beat).from(music).max(0.0)
}

/// Where the incoming song's music starts, and where it comes in: its first downbeat when that is at most a beat
/// after the start of its music (a pickup), else that start.
fn entry(b: Option<&TrackAnalysis>, in_dur: i64) -> (f64, f64) {
    let music = music_start(b, in_dur) as f64;
    let first = b.filter(|b| grid_ok(b)).and_then(|b| {
        let beat_b = 60_000.0 / b.bpm;
        let d = first_downbeat(b, music, beat_b);
        (d - music <= beat_b && !sings_before(b, d.round())).then_some(d)
    });
    (music, first.unwrap_or(music))
}

/// The incoming song's level over its first four bars from `at`, against the outgoing song's at its exit `x`, dB.
fn entry_gap(a: &TrackAnalysis, b: Option<&TrackAnalysis>, x: f64, beat: f64, at: f64) -> Option<f32> {
    let b = b?;
    let out = bar_at(&a.outro_bars, x - beat)?.level_db;
    let inc = mean_over(&b.intro_bars, at - 0.5 * bar_ms(b), at + 4.0 * bar_ms(b), |x| x.level_db)?;
    Some(inc - out)
}

/// The outgoing beat, ms, and whether it is on a grid to trust; None outside a musical tempo.
fn beat_of(a: &TrackAnalysis) -> Option<(f64, bool)> {
    (MUSICAL_BPM.0..=MUSICAL_BPM.1).contains(&a.bpm).then(|| (60_000.0 / a.bpm, grid_ok(a)))
}

const MUSICAL_BPM: (f64, f64) = (30.0, 300.0);

/// A delay of a beat, doubled or halved into a quarter to a whole second.
fn echo_delay(beat: f64) -> f64 {
    let mut d = beat;
    while d < 250.0 {
        d *= 2.0;
    }
    while d > 1000.0 {
        d /= 2.0;
    }
    d
}

/// The plan's in-transition times start at the outgoing song's `start`; the incoming song starts `delay` in, at its
/// `in_start`.
fn handover(kind: TransitionKind, start: f64, delay: f64, in_start: f64, dur: f64) -> TransitionPlan {
    let mut p = blank(kind, start.round() as i64, in_start.round() as i64, dur.round() as i64, String::new());
    p.in_delay_ms = delay.round() as i64;
    p
}

/// The incoming song's quiet head (its opening under the MixRamp level, longer than [`QUIET_HEAD_MS`]) starts under
/// the outgoing song, as far ahead as the plan brings it in, its fade moved with it: a handover onto it would
/// otherwise leave a near-silence after the exit.
pub(super) fn pre_roll(m: &mut TransitionPlan, b: &TrackAnalysis) {
    // A loop ramp enters on its downbeat. A plain fade already runs
    // the whole pickup under the last line and delays only to keep the
    // next word clear, even if the band comes in before the singer.
    if matches!(m.kind, TransitionKind::LoopRamp | TransitionKind::MixRampFade) {
        return;
    }
    if !b.vocals.is_empty() && sings_before(b, b.mixramp_start_ms as f64) {
        return;
    }
    // A switch that lets its opening in, thin, under the old song's last beats has its hit on the exit already.
    let switches = matches!(m.kind, TransitionKind::EchoOut | TransitionKind::ReverbWash);
    if switches && m.in_high_pass.is_some_and(|h| h.start_ms == m.in_delay_ms && h.end_ms == m.out_fade_start_ms) {
        return;
    }
    let head = b.mixramp_start_ms - m.in_start_ms;
    let pre = head.min(m.in_delay_ms);
    if head > QUIET_HEAD_MS && pre > 0 {
        m.in_delay_ms -= pre;
        m.in_fade_start_ms -= pre;
        m.in_fade_end_ms -= pre;
    }
}

const QUIET_HEAD_MS: i64 = 1_000;

/// A short handoff has only one chance to land. Use the actual attack
/// within a flam of its predicted beat, never an interpolated beat in a rest.
fn attack(beats: &[crate::types::Beat], at: f64) -> Option<f64> {
    beats.iter().filter(|x| x.sure && (x.at_ms as f64 - at).abs() <= 35.0)
        .min_by_key(|x| x.at_ms.abs_diff(at.round() as i64)).map(|x| x.at_ms as f64)
}

/// A drop marker can be a new bass line over an uninterrupted beat.
/// Keep the recorded groove when both decks already articulate the
/// last bar together. Check the actual clocks, including any loop.
pub(super) fn shared_groove(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, at: f64, beat: f64) -> bool {
    if !beat.is_finite() || beat <= 0.0 || camelot_dist(a, b).is_some_and(|d| d >= KEY_FAR) { return false; }
    // A half-time count has no marked attack on alternate beats. Check
    // four of the slower pulses, without inventing the intervening hits.
    let period = 60_000.0 / b.intro_bpm / m.in_ratio_at(at);
    let beat = if (1.8..=2.2).contains(&(period / beat)) { 2.0 * beat } else { beat };
    if at - 4.0 * beat < m.in_heard_ms() as f64 { return false; }
    let incoming = |t| m.in_start_ms as f64 + m.in_sample_ms(t);
    let mut together = 0;
    for i in 1..=4 {
        let t = at - i as f64 * beat;
        let x = m.out_start_ms as f64 + m.out_heard_ms(t);
        let y = incoming(t);
        let active = |bar: &BarProfile| bar.pulse >= KICK_PULSE && bar.level_db >= EFFECT_SOURCE_DB;
        if !bar_at(&a.outro_bars, x + 0.5 * beat).is_some_and(active)
            || !bar_at(&b.intro_bars, y + 0.5 * beat).is_some_and(active) { return false; }
        if let (Some(left), Some(right)) = (attack(&a.outro_beats, x), attack(&b.intro_beats, y)) {
            if ((left - x) - (right - y)).abs() <= 25.0 { together += 1; }
        }
    }
    together >= 3 && attack(&b.intro_beats, incoming(at)).is_some()
}

/// The build a DJ makes of the last bars before a drop: a beat of the outgoing song goes round, half of it, a quarter, an
/// eighth, the filter closing it in ([`super::RISER_BARS`]), and the next song hits without a pause, alone: the outgoing one
/// is gone. Of beats with a kick that nobody sings over, on either side. False where there are none.
pub(super) fn roll(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, beat: f64, again: bool) -> bool {
    try_roll(m, a, b, beat, again, RollRoom::Blend)
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum RollRoom { Blend, Solo }

pub(super) fn try_roll(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, beat: f64, again: bool, room: RollRoom) -> bool {
    let at = m.out_fade_start_ms as f64;
    let beat = beat / m.out_ratio_at(at).max(0.1);
    // Dance music's own trick, between two tracks at one tempo: chopped up into anything else it is a fault.
    let dances = |x: &TrackAnalysis| x.stability >= ROLL_STABILITY && ROLL_BPM.iter().any(|(slow, fast)| (*slow..=*fast).contains(&x.bpm));
    if !dances(a) || !dances(b) || (fold(a.bpm, b.bpm) / a.bpm - 1.0).abs() > ROLL_TEMPOS {
        return false;
    }
    if m.out_loop.is_some_and(|l| l.rounds.is_none()) || m.echo.is_some() || m.reverb.is_some() || sings_before(b, m.in_start_ms as f64 + m.in_song_ms(at + beat)) {
        return false;
    }
    // A roll on the old deck ends in a 20 ms cut. On a two-bar
    // pickup the first bar fades in and the second would replace
    // the groove. Keep the underlying blend if there is room after
    // the drop. When the leads clash the decisive exit still matters.
    let short = at - (m.in_heard_ms() as f64) < 12.0 * beat - 35.0;
    if short && m.out_fade_end_ms as f64 - at >= 4.0 * beat
        && camelot_dist(a, b).is_none_or(|d| d < KEY_FAR) {
        return false;
    }
    // A recorded buildup already has its own rhythm. Only the dedicated
    // solo exit can remove a verified percussion-only pickup.
    let old = m.out_start_ms + m.out_heard_ms(at).round() as i64;
    let new = m.in_start_ms + m.in_sample_ms(at).round() as i64;
    if arrival::drum_finish(a, old) == Some(true)
        || room == RollRoom::Blend && arrival::recorded_build(b, new) == Some(true) { return false; }
    if room == RollRoom::Blend && shared_groove(m, a, b, at, beat) { return false; }
    let busy = arrival::busy_pickup(m, b, true, at, beat);
    // Two bars where the mix has them, not twice in a row; else one.
    if (room == RollRoom::Solo || !busy) && roll_out(m, a, beat, if !again && at >= 24.0 * beat { &[8.0, 4.0] } else { &[4.0] }) {
        return true;
    }
    if room == RollRoom::Solo || busy || arrival::busy_pickup(m, a, false, at, beat) { return false; }
    // The outgoing song sings to the last: the next one's own bar before its drop, a drum roll under the last words.
    let start = at - 4.0 * beat;
    let song = m.in_start_ms as f64 + m.in_song_ms(start);
    let Some(hit) = attack(&b.intro_beats, song).filter(|_| b.stability >= ROLL_STABILITY && start >= 4.0 * beat && start >= m.in_heard_ms() as f64 && m.in_loop.is_none()) else { return false };
    let from = m.wall_of_in_song(hit - m.in_start_ms as f64) - ROLL_AHEAD_MS;
    let clear = bar_at(&b.intro_bars, song + 0.5 * beat).is_some_and(|x| x.pulse >= KICK_PULSE && x.voice < 0.3 && x.level_db >= EFFECT_SOURCE_DB);
    if !clear || (from + ROLL_AHEAD_MS - start).abs() > 35.0
        || !arrival::roll_source(b, true, hit, m.in_sample_ms(from + beat) - m.in_sample_ms(from))
        || arrival::lead_returns(m, b, true, from + ROLL_AHEAD_MS, beat, 4) {
        return false;
    }
    m.roll = Some(Roll { start_ms: from.round() as i64, end_ms: at.round() as i64, beat_ms: beat, incoming: true, solo_finish: false });
    m.reason += ", its own last bar rolling into the drop";
    true
}

/// The outgoing song's last beats before it leaves `m`, rolled: the first of `lengths`, beats, that nobody sings over.
/// `beat`, ms, as it plays. A machine's trick, for songs on a machine's beat: a jazz drummer chopped up is a fault.
fn roll_out(m: &mut TransitionPlan, a: &TrackAnalysis, beat: f64, lengths: &[f64]) -> bool {
    if a.stability < ROLL_STABILITY {
        return false;
    }
    let at = m.out_fade_start_ms as f64;
    for &beats in lengths {
        let start = at - beats * beat;
        let song = m.out_start_ms as f64 + m.out_heard_ms(start);
        let clear = (0..beats as usize).step_by(2).all(|k| {
            let t = m.out_start_ms as f64 + m.out_heard_ms(start + (k as f64 + 0.5) * beat);
            bar_at(&a.outro_bars, t).is_some_and(|x| x.voice < 0.5 && x.level_db >= LOUD_DB)
        });
        // On its attack, whose first moments go round with it.
        let Some(hit) = attack(&a.outro_beats, song).filter(|_| clear && start >= 2.0 * beat && bar_at(&a.outro_bars, song).is_some_and(kick)) else { continue };
        let from = m.wall_of_out_heard(hit - m.out_start_ms as f64) - ROLL_AHEAD_MS;
        if (from + ROLL_AHEAD_MS - start).abs() > 35.0 || vocal_release(a) as f64 > hit
            || !arrival::roll_source(a, false, hit, m.out_song_ms(from + beat) - m.out_song_ms(from))
            || arrival::lead_returns(m, a, false, from + ROLL_AHEAD_MS, beat, beats as usize) {
            continue;
        }
        m.roll = Some(Roll { start_ms: from.round() as i64, end_ms: at.round() as i64, beat_ms: beat, incoming: false, solo_finish: false });
        // What it played on would come back under the drop.
        m.out_fade_end_ms = (m.out_fade_start_ms + ROLL_GONE_MS).min(m.duration_ms);
        m.low_pass = None;
        m.reason += if beats > 4.0 { ", a two-bar roll into the drop" } else { ", a roll into the drop" };
        return true;
    }
    false
}

/// How steady a song's tempo is all through for its beat to be rolled.
const ROLL_STABILITY: f32 = 0.85;
/// The tempos of house, techno and trance, and of drum and bass; and how far apart two may be, a share.
const ROLL_BPM: [(f64, f64); 2] = [(118.0, 150.0), (160.0, 180.0)];
const ROLL_TEMPOS: f64 = 0.08;
/// How far ahead of its attack a rolled beat is taken, ms.
const ROLL_AHEAD_MS: f64 = 6.0;
/// How soon the outgoing song is gone after a roll, ms.
const ROLL_GONE_MS: i64 = 20;

/// Whether `b` hits at `t`: loud, with its beat, and well over the two bars before.
pub(super) fn hits(b: &TrackAnalysis, t: f64) -> bool {
    let bar = bar_ms(b);
    let level = |from: f64, to: f64| mean_over(&b.intro_bars, from - 0.5 * bar, to - 0.5 * bar, |x| x.level_db);
    bursts_in(b, t + 0.25 * bar) && level(t - HIT_BARS * bar, t).zip(level(t, t + HIT_BARS * bar)).is_some_and(|(before, after)| after >= -HIT_UNDER_DB && after - before >= HIT_RISE_DB)
}

/// Echo out (automix-software.md B10): on a downbeat after the last line, the outgoing song's lows go, its last beat
/// rings on in band-limited repeats a rising high-pass thins, and it falls (over a beat on a trusted grid, a bar on
/// its tempo alone); the incoming music starts on that downbeat, rising as it falls, the repeats ringing over its first
/// bar and held down after it, and before its singing starts. Never over part of a line, which would stutter; only
/// onto an opening that hits ([`bursts_in`]). Measured songs say what is repeated and where there is room for it
/// ([`answer::place`]); without them it gives way to any clean exit.
pub(super) fn echo_out(p: &Pair) -> Option<Move> {
    let (a, b, s) = (p.a, p.b?, p.s);
    let (beat, on_grid) = beat_of(a)?;
    let bar = bar_beats(a) as f64 * beat;
    let fall = if on_grid { beat } else { bar };
    let dur = beat + ECHO_TAIL_BARS * bar;
    if dur > p.room.max_len as f64 {
        return None;
    }
    // Off a last word only with nothing sung after it: repeats under a voice still singing stutter.
    let x = leave(a, p.room.out_dur, beat, fall, beat, |x| !sings_after(a, x) && x - beat + dur <= p.room.out_dur as f64)?;
    let (_, at) = entry(Some(b), p.room.in_dur);
    if !bursts_in(b, at) || (p.room.in_dur as f64) - at < 2.0 * dur || bridge::faded_beat(a, (x.at - beat).round() as i64) {
        return None;
    }
    let mut m = handover(TransitionKind::EchoOut, x.at - beat, beat, at, dur);
    (m.out_fade_start_ms, m.out_fade_end_ms) = (beat.round() as i64, (beat + fall).round() as i64);
    (m.in_fade_start_ms, m.in_fade_end_ms) = (m.out_fade_start_ms, m.out_fade_end_ms);
    let delay = echo_delay(beat);
    // A quiet head starts early.
    let mut played = m.clone();
    pre_roll(&mut played, b);
    m.echo = Some(Echo {
        delay_ms: delay.round() as i64,
        feedback: ECHO_FEEDBACK,
        wet_db: ECHO_WET_DB,
        send: Some(Window { start_ms: 0, end_ms: (beat + fall).round() as i64 }),
        band: Some(Band { low_hz: ECHO_LOW_HZ, high_hz: ECHO_HIGH_HZ }),
        duck: Some(resting_duck(&played, b, beat, bar)),
    });
    if s.filter_effects {
        // The lows going from half a beat before the exit, the repeats thinning after it.
        m.high_pass = Some(Sweep { start_ms: (0.5 * beat).round() as i64, end_ms: (beat + bar).round() as i64, from_hz: ECHO_HP_FROM_HZ, to_hz: ECHO_HP_TO_HZ });
    }
    m.in_gain_db = loudness_trim(Some(a), Some(b), s);
    let unheard = if answer::place(&mut m, a, b, beat, s)? == answer::Evidence::Missing { ECHO_UNHEARD_COST } else { 0.0 };
    let line = match x.kind {
        ExitKind::Beat if a.vocal_end_ms > 0 => ", after its last line",
        ExitKind::Beat => ", on its last bars",
        kind => kind.reason(),
    };
    let by = if on_grid { "on its downbeat" } else { "by its tempo" };
    m.reason = format!("echo-out {by}{line}{}", tail(p.why_not));
    Some(Move { plan: m, worth: ECHO_WORTH - unheard - if on_grid { 0.0 } else { OFF_GRID_COST } })
}

/// An echo-out's repeats, held down once the incoming song is in, or as its singing starts if that is sooner.
fn resting_duck(played: &TransitionPlan, b: &TrackAnalysis, beat: f64, bar: f64) -> Duck {
    let sung = (b.vocal_end_ms > 0).then(|| played.wall_of_in_song((b.vocal_start_ms - played.in_start_ms) as f64));
    let at = sung.map_or(beat + bar, |v| v.clamp(beat, beat + bar) - 0.5 * beat);
    Duck { at_ms: at.round() as i64, len_ms: (0.5 * beat).round() as i64, db: ECHO_DUCK_DB }
}

/// Where a quiet opening hits: its drop, where it fills out or the end of its intro, ms, where that comes in loud, and
/// over the bars before it.
fn all_hits(b: &TrackAnalysis) -> Vec<f64> {
    let bar = bar_ms(b);
    // The bars measured may start half a bar off the ones the song is mixed on. A drop is timed to its beat, so the bar it
    // falls inside counts on both sides of it. The other marks may be the start of such a bar: near the hit at best.
    let level = |timed: bool, from: f64, to: f64| if timed { level_over(&b.intro_bars, from, to) } else { mean_over(&b.intro_bars, from - 0.5 * bar, to - 0.5 * bar, |x| x.level_db) };
    let marked = |t: i64| (t > 0).then_some(t as f64);
    // The end of an intro may be no more than the first word: it has to come in louder than a drop does.
    let marks = [(marked(b.drop_ms), DROP_RISE_DB, true), (fills_out(b), DROP_RISE_DB, false), (marked(b.intro_end_ms), HIT_RISE_DB, false)];
    marks.into_iter().filter_map(|(t, rise, timed)| Some((if grid_ok(b) { Bars::entering(b, 60_000.0 / b.bpm).near(t?) } else { t? }, rise, timed)))
        .filter(|&(t, rise, timed)| level(timed, t - HIT_BARS * bar, t).zip(level(timed, t, t + HIT_BARS * bar)).is_some_and(|(before, after)| {
            let up = after - before;
            up >= if rise < HIT_RISE_DB || bursts_in(b, t + 0.25 * bar) { rise } else { 1.5 * rise } && after >= if up >= HIT_RISE_DB { -LEAP_UNDER_DB } else { -HIT_UNDER_DB }
        }))
        .map(|(t, ..)| t)
        .collect()
}

const HIT_BARS: f64 = 2.0;
/// How much louder than the bars before it a hit is at least, and one marked as a drop or as the place where the song fills
/// out, dB; and how far under the song it may be, further for a switch where it rises that much.
const HIT_RISE_DB: f32 = 4.0;
const DROP_RISE_DB: f32 = 1.5;
const HIT_UNDER_DB: f32 = 3.0;
const LEAP_UNDER_DB: f32 = 5.0;

/// Where a DJ switches away from a song: a downbeat of its last loud bars, one after it has finished by itself, or its last
/// word where it sings to its end. Each bar given up costs, and so does what is sung after it, the less the further the song
/// has faded; and so does a singer who has only just stopped.
struct Cut {
    at: f64,
    cost: f64,
    on_line: bool,
    /// The last instrumental chord is still up when the next beat arrives.
    chord: bool,
}

/// A sustained instrumental ending can register as percussion in a loud
/// lead. Look for the band carrying the last bar without a bass pulse.
fn last_chord(a: &TrackAnalysis, end: f64, bar: f64) -> bool {
    let Some(tail) = a.tail.as_ref() else { return false };
    let band = tail.part(ear::BAND);
    let drums = tail.part(ear::DRUMS);
    let first = a.duration_ms - band.len() as i64 * Edge::LEVEL_MS;
    let at = |t: f64| ((t - first as f64) / Edge::LEVEL_MS as f64).max(0.0) as usize;
    let span = at(end - bar)..at(end);
    span.len() >= 3 && span.end <= band.len() && tail.bass_percent.len() == band.len()
        && span.into_iter().all(|i| tail.bass_percent[i] < 15 && band[i].saturating_add(6) < drums[i]
            && -0.5 * f32::from(band[i]) >= a.lufs - LANDS_UNDER_DB)
}

/// The band stops, the singer finishes a line and leaves a breath.
/// A later ad-lib need not push the switch back into that line.
fn ends_in_rest(a: &TrackAnalysis, bar: f64) -> bool {
    let word = a.vocal_end_ms as f64;
    let step = Edge::LEVEL_MS as f64;
    !drums_on(a, a.exit_ms as f64, word + bar)
        && heard_singing(a, a.tail.as_ref(), true, word - step) == Some(true)
        && hush(a, word + CUT_BREATH_MS + step) >= CUT_BREATH_MS
}

/// The best place first.
fn cuts(a: &TrackAnalysis, out_dur: i64, beat: f64, on_grid: bool) -> Vec<Cut> {
    let ending = Ending::of(a, out_dur);
    let bar = bar_beats(a) as f64 * beat;
    let loud = bridge::loud_to(a, CUT_UNDER_DB).map_or(ending.music_end, |t| (t as f64).min(ending.music_end));
    let bars = Bars::leaving(a, beat);
    let last = bars.before(loud + 0.5 * beat);
    let phrases = phrase::starts(&a.outro_bars, false);
    let on_line = |x: f64| phrases.iter().any(|&i| (a.outro_bars[i].start_ms as f64 - x).abs() <= 0.5 * beat);
    // What is sung from `x` on, seconds of it at full level.
    let sung = |x: f64| -> f64 {
        if !sings_after(a, x) {
            return 0.0;
        }
        let known: f64 = a.vocals.iter().filter(|v| v.start_ms as f64 >= x - 0.5 * beat).map(|v| (v.end_ms - v.start_ms) as f64 / 1000.0).sum();
        let bars: f64 = a.outro_bars.iter().filter(|b| b.start_ms as f64 + bar > x + 1.0).map(|b| {
            let left = (b.start_ms as f64 + bar - x).min(bar) / 1000.0;
            left * f64::from(b.voice) * 10f64.powf(f64::from(b.level_db.min(0.0)) / 10.0)
        }).sum();
        bars.max(known)
    };
    let word = a.vocal_end_ms as f64;
    let word = (word > last && (ending.music_end - word <= bar || ending.sung_into && ends_in_rest(a, bar)))
        .then(|| word.min(out_dur as f64 - beat));
    // Without a grid to trust, the bars it was measured in.
    let measured = a.outro_bars.iter().rev().map(|b| b.start_ms as f64).skip_while(|&t| t > loud + 0.5 * beat);
    let back_from = |t: f64| -> Vec<f64> {
        if on_grid { (0..=CUT_BARS_BACK).map(|n| bars.back(t, n)).collect() } else { measured.clone().skip_while(|&x| x > t + 0.5 * beat).take(CUT_BARS_BACK as usize + 1).collect() }
    };
    // Where the song has come down for good, for longer than an ending takes, and nobody sings any more.
    let full = a.outro_bars.iter().rposition(|x| x.level_db >= -SINKS_DB).and_then(|i| a.outro_bars.get(i + 1)).map(|x| x.start_ms as f64)
        .filter(|&t| ending.music_end - t > MAX_SKIP_MS as f64 && !sings_after(a, t)).map(|t| bars.before(t + 0.5 * beat));
    let sunk = |x: f64| full.is_some_and(|t| x > t + 0.5 * beat);
    // A recorded fade is longer than anyone at the decks lets it run, and so is that.
    let most = |x: f64| if full.is_some() { SOONER_MS.1 as f64 } else if fades_out(a, x).is_some() { CUT_FADE_SKIP_MS } else { MAX_SKIP_MS as f64 };
    let level = |x: f64| bar_at(&a.outro_bars, x - beat).map_or(f32::MIN, |b| b.level_db);
    let word = word.filter(|&t| level(t) >= CUT_WORD_DB);
    let downbeats = full.into_iter().chain([last]).flat_map(|t| back_from(t).into_iter().filter(|&x| level(x) >= CUT_LEVEL_DB).zip(0..));
    // Its level is known a second at a time: a song loud to the end of its file is heard to there.
    let heard_to = |under: f32| bridge::loud_to(a, under).map(|t| t as f64).filter(|t| t + 1_000.0 < out_dur as f64).map_or(ending.music_end, |t| t.min(ending.music_end));
    let (up, heard) = (heard_to(LANDS_UNDER_DB), heard_to(RING_UNDER_DB));
    // A distorted last hit can register as a voice. Don't wait for
    // silence after a cold stop when the last bar was instrumental.
    let heard = ending.stop.filter(|&t| !sings_after(a, t - bar)).map_or(heard, |t| t.min(heard));
    let hushed = |x: f64| if x >= heard - 0.5 * beat { 0.0 } else { CUT_HUSH_COST * (1.0 - hush(a, x) / CUT_HUSH_MS).max(0.0) };
    // The vocal reading includes a block on either side. Center the
    // rest on the attack and make sure the singer stays out past it.
    let rest = |t| hush(a, t + Edge::LEVEL_MS as f64) >= CUT_BREATH_MS
        && heard_singing(a, a.tail.as_ref(), true, t + 0.5 * beat) == Some(false);
    let mut cuts: Vec<Cut> = downbeats.chain(word.map(|t| (t, 0)))
        .filter(|&(x, _)| x - bar >= a.silence_start_ms as f64 && ending.skipped(x + beat) <= most(x))
        .map(|(x, n)| {
            let line = on_line(x);
            Cut {
                at: x,
                cost: CUT_BAR_COST * n as f64 + CUT_SUNG_COST * sung(x) + hushed(x) - if line { CUT_LINE_WORTH } else { 0.0 } + if sunk(x) { CUT_SUNK_COST } else { 0.0 },
                on_line: line,
                chord: false,
            }
        })
        .collect();
    // Left to finish, and the next song lands while its last chord is still up: on a downbeat of that, or on the beat it
    // comes down on.
    if full.is_none() && ending.skipped(last + beat) <= MAX_SKIP_MS as f64 {
        let rings = (1..).map(|n| last + n as f64 * bar).take_while(|&t| on_grid && t < up);
        let over = if on_grid { last + ((up - last) / beat).ceil().max(1.0) * beat } else { up };
        cuts.extend(rings.map(|x| (x, 0.0)).chain([(over, CUT_OFF_BAR_COST)]).filter(|&(x, _)| !sings_after(a, x)).map(|(x, off)| Cut { at: x, cost: off + hushed(x), on_line: false, chord: false }));
        // Bring the new attack in on the last beat held at full level.
        // The chord still resolves over it, without a dip before the hit.
        let release = bars.near(a.exit_ms as f64);
        if on_grid && a.exit_ms > 0 && (release - a.exit_ms as f64).abs() <= 0.5 * beat
            && (release - loud).abs() <= beat && !sings_after(a, release - bar) && last_chord(a, release, bar)
        {
            let at = release - beat;
            cuts.push(Cut { at, cost: -PHRASE_START_WORTH, on_line: false, chord: true });
        }
        // A lyric timestamp can span an entire fading refrain. If the singer is still
        // up at the last loud bar, wait for the first measured break in the line.
        if sings_after(a, last) && hush(a, last) < CUT_BREATH_MS {
            let clear = |t| (hush(a, t) >= CUT_HUSH_MS || rest(t)) && !a.vocals.iter().any(|v| v.start_ms as f64 >= t);
            // A band can slow into the rest. The measured downbeat can
            // be clear even when the start of the fixed bar isn't.
            let answer = a.outro_bars.iter().map(|b| b.start_ms as f64).filter(|&t| t > last && t < up).find_map(|t| {
                a.outro_beats.iter().filter(|x| x.sure && x.downbeat).map(|x| x.at_ms as f64)
                    .find(|&d| d >= t && d - t < beat && clear(d)).or_else(|| clear(t).then_some(t))
            });
            if let Some(at) = answer {
                cuts.push(Cut { at, cost: CUT_SUNG_COST * sung(at), on_line: on_line(at), chord: false });
            }
        }
    }
    // A downbeat the file is too short for by a hair is its end.
    cuts.iter_mut().for_each(|x| x.at = x.at.min(out_dur as f64 - DECLICK_MS));
    // Never in the middle of a line where it can be left anywhere else.
    let mid_line = |x: f64| sings_after(a, x) && hush(a, x) < CUT_BREATH_MS && !rest(x);
    if cuts.iter().any(|x| !mid_line(x.at)) {
        cuts.retain(|x| !mid_line(x.at));
    }
    cuts.sort_by(|x, y| x.cost.total_cmp(&y.cost));
    // Where it comes down near its end both ways back meet the same bars.
    let mut seen: Vec<f64> = Vec::new();
    cuts.retain(|x| seen.iter().all(|t| (t - x.at).abs() > 1.0) && { seen.push(x.at); true });
    cuts
}

/// How long nobody has sung at `x` of an outgoing song, ms, [`CUT_HUSH_MS`] at most: by its singers' own level where somebody
/// has listened for them, else by where they stop for good.
pub(super) fn hush(a: &TrackAnalysis, x: f64) -> f64 {
    let step = Edge::LEVEL_MS as f64;
    for n in 1..=(CUT_HUSH_MS / step) as i64 {
        match heard_singing(a, a.tail.as_ref(), true, x - n as f64 * step) {
            Some(true) => return (n - 1) as f64 * step,
            Some(false) => {}
            None if a.vocal_end_ms <= 0 || x <= a.vocal_start_ms as f64 => return CUT_HUSH_MS,
            None => return (x - a.vocal_end_ms as f64).clamp(0.0, CUT_HUSH_MS),
        }
    }
    CUT_HUSH_MS
}

/// Of rated mixes that failed most were said to cut the old song off, or its singer. A singer who has been quiet for this
/// long is not missed, ms.
const CUT_HUSH_MS: f64 = 2_000.0;
pub(super) const CUT_HUSH_COST: f64 = 1.5;
/// A rest shorter than this is a breath in the line, ms.
const CUT_BREATH_MS: f64 = 600.0;
/// How far under its song a last note is over, dB.
const RING_UNDER_DB: f32 = 20.0;
/// How far down a last note may be for the next song to land on it.
const LANDS_UNDER_DB: f32 = 8.0;
/// A landing between two downbeats of the old song.
const CUT_OFF_BAR_COST: f64 = 0.15;
/// How many bars before the last loud one it may be left on.
const CUT_BARS_BACK: i64 = 6;
/// How far under its loudness the song may be where it is left.
const CUT_UNDER_DB: f32 = 4.0;
const CUT_LEVEL_DB: f32 = -9.0;
/// The same for a last word: a whole ending may be softer than the song.
const CUT_WORD_DB: f32 = -14.0;
const CUT_FADE_SKIP_MS: f64 = 30_000.0;
const CUT_BAR_COST: f64 = 0.06;
const CUT_SUNG_COST: f64 = 1.5;
const CUT_LINE_WORTH: f64 = 0.15;
/// Out of a song that has been down for long there is nothing to switch from.
const CUT_SUNK_COST: f64 = 0.6;

/// What a DJ does with two songs that share no beat: the next one lands on a beat of the old one while that is still up, and
/// for some seconds both are heard. What goes on of the old one has no beat of its own: an ending without drums, as it is,
/// or else its last beats ringing on in a long room. From each place the old song may be left into each the next one may
/// land on; how far the level sinks on the way is counted by [`super::hole_cost`].
pub(super) fn segues(p: &Pair) -> Vec<Segue> {
    let Some(b) = p.b else { return Vec::new() };
    let Some((beat, on_grid)) = p.effect_beat() else { return Vec::new() };
    let into = landings(b, p.room.in_dur);
    // Let an exposed first word answer the actual stop. A nearby grid
    // line can cut off the last hit or leave a hole after it.
    let end = Ending::of(p.a, p.room.out_dur);
    // A quiet bar can start milliseconds before the stop. In that case
    // listen to the bar carrying the last stroke of the fill.
    let stroke = |t: f64| bar_at(&p.a.outro_bars, t - 0.5 * beat).is_some_and(|x| x.level_db >= EFFECT_SOURCE_DB);
    if let Some(at) = end.stop.filter(|&t| !sings_after(p.a, t)
        && end.skipped(t) <= MAX_SKIP_MS as f64 && (alive(p.a, t - beat, t) || stroke(t)))
    {
        let last = Cut { at, cost: 0.0, on_line: false, chord: false };
        let word = into.iter().find(|l| l.cue == Cue::FirstWord);
        if let Some(answer) = word.and_then(|l| segue(p, b, &last, l, beat, on_grid)) {
            return vec![answer];
        }
    }
    cuts(p.a, p.room.out_dur, beat, on_grid).iter().flat_map(|x| into.iter().filter_map(move |l| segue(p, b, x, l, beat, on_grid)))
        .chain(under_last_line(p, b, beat).map(Segue::from))
        .chain(after_last_word(p, b, beat))
        .chain(riff_on_fade(p, b, &into, beat).map(Segue::from)).collect()
}

/// A drumless riff can answer the last full bar while its drums still
/// carry the pulse. Open on the first stroke, then clear the old beat
/// before the new drummer's pickup. Only do this over a recorded fade.
fn riff_on_fade(p: &Pair, b: &TrackAnalysis, into: &[Landing], beat: f64) -> Option<Move> {
    let a = p.a;
    let at = a.exit_ms;
    let bar = (beat * bar_beats(a) as f64).round() as i64;
    let fill = bar_ms(b).round() as i64;
    if at <= 0 || a.stop_ms > 0 || a.gap_ms > 0 || sings_after(a, at as f64)
        || a.silence_end_ms < at + bar || fades_out(a, at as f64).is_none()
        || !drums_on(a, at as f64, (at + bar) as f64) {
        return None;
    }
    let cue = b.silence_start_ms;
    let first = b.intro_beats.iter().find(|x| x.sure && x.downbeat && x.at_ms >= 0
        && x.at_ms.abs_diff(cue) <= Edge::LEVEL_MS as u64)?.at_ms;
    let riff = into.iter().find(|l| l.cue == Cue::Fill && (l.from - first as f64).abs() <= 0.25 * fill as f64
        && l.at - l.from >= 3.0 * fill as f64 && !sings_before(b, l.at - fill as f64))?;
    // Include a block before the detected stroke so it lands at full gain.
    let pre = first.min(Edge::LEVEL_MS);
    let start = at - pre;
    let length = riff.at.round() as i64 - first + pre;
    let release = (length - fill).min(pre + 5 * bar / 2);
    if start < a.silence_start_ms || length > p.room.max_len || start + release > p.room.out_dur
        || Ending::of(a, p.room.out_dur).skipped((start + release) as f64) > MAX_SKIP_MS as f64
        || release < pre + 2 * bar || first - pre + 2 * length > p.room.in_dur {
        return None;
    }
    let rise = bridge::pickup_rise(b, cue, riff.at.round() as i64)?;
    let mut m = blank(TransitionKind::MixRampFade, start, first - pre, length,
        format!("opening riff on the fading beat, clear for the fill{}", tail(p.why_not)));
    m.fade_curve = FadeCurve::SineSquared;
    m.in_fade_end_ms = pre.max(4);
    m.out_fade_start_ms = pre + bar;
    m.out_fade_end_ms = release;
    m.in_gain_db = loudness_trim(Some(a), Some(b), p.s);
    m.low_pass = Some(low_pass(pre, release - bar / 2, 1_600.0));
    if p.s.bass_swap {
        let len_ms = beat.round() as i64;
        m.bass_swap = Some(BassSwap { at_ms: release - len_ms, len_ms, cut_hz: BASS_CUT_HZ });
    }
    if rise > 0.0 {
        let window = Window { start_ms: release - bar / 2, end_ms: length - fill / 2 };
        m.fader_ride = Some(FaderRide { outgoing: false, approach: None, window, db: rise.min(3.0) });
    }
    Some(Move { plan: m, worth: SEGUE_HIT_WORTH + PHRASE_START_WORTH })
}

/// Humming can continue well past the last lyric. Find a downbeat
/// after it resolves, then answer the drum pickup with the first strum.
pub(super) fn finish_hum(m: &mut TransitionPlan, a: &TrackAnalysis, room: Room) {
    let pre = m.in_fade_end_ms;
    if m.kind != TransitionKind::MixRampFade || m.in_delay_ms != 0 || m.low_pass.is_none()
        || m.out_start_ms + pre != a.exit_ms || !(DECLICK_MS as i64..=Edge::LEVEL_MS).contains(&pre) {
        return;
    }
    let Some((beat, _)) = beat_of(a) else { return };
    let beat = beat.round() as i64;
    let bar = beat * bar_beats(a);
    let sings = |t: i64| heard_singing(a, a.tail.as_ref(), true, t as f64);
    if sings(a.exit_ms) != Some(true) || sings(a.exit_ms + beat) != Some(true) {
        return;
    }
    let Some(down) = a.outro_beats.iter().find(|x| x.sure && x.downbeat && x.at_ms > a.exit_ms
        && x.at_ms <= a.exit_ms + 3 * bar && sings(x.at_ms - beat) == Some(false)
        && sings(x.at_ms) == Some(false) && sings(x.at_ms + beat) == Some(false)) else { return };
    let hit = down.at_ms + beat;
    let end = hit + beat;
    let lead = bar + beat;
    let delay = lead - pre;
    let start = hit - lead;
    if start < a.silence_start_ms || end > room.out_dur.min(a.silence_end_ms)
        || m.duration_ms + delay > room.max_len || Ending::of(a, room.out_dur).skipped(end as f64) > MAX_SKIP_MS as f64
        || !drums_on(a, (hit - bar) as f64, hit as f64) {
        return;
    }
    m.out_start_ms = start;
    m.duration_ms += delay;
    m.in_delay_ms = delay;
    m.in_fade_start_ms = delay;
    m.in_fade_end_ms = lead + beat / 2;
    m.out_fade_start_ms = lead - 2 * beat;
    m.out_fade_end_ms = lead + beat;
    m.low_pass = None;
    if let Some(swap) = &mut m.bass_swap {
        swap.len_ms = beat / 2;
        swap.at_ms = lead - swap.len_ms;
    }
    if let Some(lift) = &mut m.fader_ride {
        lift.window.start_ms += delay;
        lift.window.end_ms += delay;
    }
    let send = Window { start_ms: lead - bar, end_ms: lead - DECLICK_MS as i64 };
    m.reverb = Some(Reverb { wet_db: -4.0, decay_s: 4.2, low_cut_hz: 400.0, ..short_room(send) });
    m.reason += ", answering the wordless ending";
}

/// A wordless hook can be the first line, well before the first timed word.
/// Require a second strong block so a single hit cannot stand in for a voice.
pub(super) fn first_lead(b: &TrackAnalysis) -> Option<i64> {
    lead_from(b, 0)
}

pub(super) fn lead_from(b: &TrackAnalysis, from: i64) -> Option<i64> {
    let up = |x: &u8| -0.5 * f32::from(*x) >= b.lufs - LEAD_UNDER_DB;
    let start = (from + Edge::LEVEL_MS / 2) / Edge::LEVEL_MS;
    let voice = b.head.as_ref()?.part(ear::VOICE).get(start as usize..)?;
    let first = voice.windows(3).position(|w| up(&w[0]) && w[1..].iter().any(up))?;
    Some((start + first as i64) * Edge::LEVEL_MS + Edge::LEVEL_MS / 2)
}

/// A voice enters over a drumless first bar. Check the recorded level too:
/// the first word in the timing file may only be a short spoken tag.
pub(super) fn opens_on_voice(b: &TrackAnalysis) -> bool {
    let start = b.silence_start_ms;
    let bar = bar_ms(b) as i64;
    b.vocal_end_ms > b.vocal_start_ms && b.vocal_start_ms < start + bar
        && first_lead(b).is_some_and(|t| t < start + bar)
        && no_drums(b, start as f64, (b.vocal_start_ms + bar) as f64)
}

/// When the first syllable carries the whole track, it is the attack.
/// A quiet introduction usually wants a long crossfade. This one needs
/// the same space as a downbeat, even when the drums come in much later.
pub(super) fn starts_solo(b: &TrackAnalysis) -> bool {
    let start = b.silence_start_ms;
    if b.vocal_start_ms > start + MIN_FADE_MS { return false; }
    opens_on_voice(b) && solo_at(b, start)
        // A spoken tag or a filtered first line can be well below lead
        // level. Require both the lyric time and a voice alone in front.
        || !b.vocals.is_empty() && no_drums(b, start as f64, start as f64 + 2_000.0)
            && solo_blocks(b, start, 8, 22.0) >= 5
}

fn solo_at(b: &TrackAnalysis, start: i64) -> bool {
    solo_blocks(b, start, 5, LEAD_UNDER_DB) >= 3
}

/// An exposed first word after an instrumental opening. A bass riff
/// under it is a separate cue that can already carry the transition.
pub(super) fn solo_pickup(b: &TrackAnalysis) -> bool {
    let word = b.vocal_start_ms;
    b.vocal_end_ms > word && word > b.silence_start_ms + MIN_FADE_MS && solo_at(b, word)
        && b.head.as_ref().and_then(|h| h.bass_percent.get((word / Edge::LEVEL_MS) as usize)).is_some_and(|&low| low < 70)
}

/// Whether the solo pickup is near full level for most of a second.
pub(super) fn strong_pickup(b: &TrackAnalysis) -> bool {
    solo_blocks(b, b.vocal_start_ms, 5, LANDS_UNDER_DB) >= 3
}

fn solo_blocks(b: &TrackAnalysis, start: i64, blocks: usize, under: f32) -> usize {
    let Some(head) = &b.head else { return 0 };
    head.part(ear::VOICE).iter().zip(head.part(ear::BAND))
        .skip((start / Edge::LEVEL_MS).max(0) as usize).take(blocks)
        .filter(|&(&v, &band)| v.saturating_add(12) <= band && -0.5 * f32::from(v) >= b.lufs - under)
        .count()
}

/// A loud riff or a wordless chorus can cover a first line even without
/// two timed singers. Answer the last strike on its pulse, at native speed.
pub(super) fn answer_chord(mix: &TransitionPlan, p: &Pair, b: &TrackAnalysis) -> Option<TransitionPlan> {
    let a = p.a;
    let step = Edge::LEVEL_MS;
    if p.s.style != MixStyle::Dj || !p.s.filter_effects || !p.s.beat_match || p.s.gapless
        || !mix.kind.beat_matched() || mix.in_loop.is_some() || mix.out_loop.is_some() || mix.held_back.is_some()
        || mix.out_unsung_from_ms.is_some() || mix.mid_dip.is_some() || mix.in_eq.is_some() || mix.roll.is_some()
        || a.exit_ms <= mix.out_start_ms || a.stop_ms > 0 || a.gap_ms > 0 || b.vocal_end_ms <= b.vocal_start_ms {
        return None;
    }
    let (tail, head) = (a.tail.as_ref()?, b.head.as_ref()?);
    let (beat, on_grid) = beat_of(a)?;
    let beat = beat.round() as i64;
    let bar = beat * bar_beats(a);
    let strike = a.outro_beats.iter().rfind(|x| x.sure)?.at_ms;
    let pluck = b.intro_beats.iter().find(|x| x.sure && x.at_ms >= b.silence_start_ms)?.at_ms;
    let cue = b.silence_start_ms.min((pluck - step).max(0));
    let lead = first_lead(b)?;
    let word = lead.min(b.vocal_start_ms);
    let db = |v: u8| -0.5 * f32::from(v);
    let riff = head.part(ear::BAND).get((pluck / step) as usize..(word / step) as usize)?;
    if !on_grid || (strike - a.exit_ms).abs() > bar || (lead - b.vocal_start_ms).abs() > 2 * step
        || word - cue > bar || word - pluck < beat || lead <= mix.in_start_ms
        || b.vocals.iter().any(|v| v.start_ms < word) || !no_drums(b, cue as f64, word as f64)
        || db(*riff.first()?) < b.lufs - RING_UNDER_DB
        || riff.iter().filter(|&&v| db(v) >= b.lufs - LEAD_UNDER_DB).take(2).count() < 2 {
        return None;
    }

    // Require a second of actual lead behind a stronger part on the old
    // deck. Credit the old mid cut in full, even during its approach.
    let gains = fader_gains(mix, mix.out_gain_db, mix.in_gain_db);
    let cut = mix.out_eq.and_then(|eq| eq.mid).map_or(0.0, |mid| mid.db.min(0.0));
    let from = (a.duration_ms - tail.part(ear::VOICE).len() as i64 * step).max(0);
    let index = |t: i64| usize::try_from((t - from).div_euclid(step)).ok();
    let mut buried = 0;
    for n in 0..8 {
        let at = lead + n * step;
        let i = (at / step) as usize;
        let voice = db(*head.part(ear::VOICE).get(i)?);
        if voice < b.lufs - LEAD_UNDER_DB || voice < db(*head.part(ear::BAND).get(i)?) + 2.0 { continue; }
        let t = mix.wall_of_in_song((at - mix.in_start_ms) as f64);
        if t >= mix.out_fade_start_ms as f64 || [mix.low_pass, mix.high_pass].into_iter().flatten().any(|s| t >= s.start_ms as f64) {
            break;
        }
        let j = index(mix.out_start_ms + mix.out_heard_ms(t).round() as i64)?;
        let old = db((*tail.part(ear::VOICE).get(j)?).min(*tail.part(ear::BAND).get(j)?)) + cut;
        let (x, y) = gains(t);
        let heard = old + 20.0 * x.log10() as f32;
        if heard >= a.lufs - LEAD_UNDER_DB && heard >= voice + 20.0 * y.max(1e-6).log10() as f32 + 3.0 {
            buried += 1;
        }
    }
    if buried < 5 { return None; }

    // Both the drummer and the singer must actually stop. Allow one
    // more beat for the final vowel, then require a ringing instrument.
    let last = |part, under: f32| tail.part(part).iter().rposition(|&x| db(x) >= a.lufs - under)
        .map_or(0, |i| from + (i as i64 + 1) * step);
    let drums = last(ear::DRUMS, NO_DRUMS_DB);
    let release = drums.max(last(ear::VOICE, 16.0)).max(a.vocal_end_ms);
    let answer = strike + if release + step <= strike + beat { beat } else { 2 * beat };
    let ring = index(answer)?;
    let chord = tail.part(ear::BAND).get(ring..ring + 3)?;
    let fade = release.max(answer - 2 * beat / 3);
    let end = answer + word - pluck - step / 2;
    let start = strike - 2 * beat;
    let delay = answer - start - (pluck - cue);
    if (drums - strike).abs() > beat || release + step > answer || a.vocals.iter().any(|v| v.end_ms > fade)
        || chord.iter().any(|&v| db(v) < a.lufs - 16.0)
        || !bridge::fades_away(a, answer, a.silence_end_ms)
        || start < a.silence_start_ms || delay < 0 || end > p.room.out_dur.min(a.silence_end_ms)
        || end - start > p.room.max_len || word + bar > p.room.in_dur
        || Ending::of(a, p.room.out_dur).skipped(end as f64) > MAX_SKIP_MS as f64 {
        return None;
    }
    let mut m = blank(TransitionKind::MixRampFade, start, cue, end - start, "opening riff answers the closing chord".into());
    let hit = answer - start;
    let pre = pluck - cue;
    m.fade_curve = FadeCurve::SineSquared;
    m.in_gain_db = loudness_trim(Some(a), Some(b), p.s);
    m.in_delay_ms = delay;
    m.in_fade_start_ms = delay;
    m.in_fade_end_ms = delay + (pre - (beat / 6).min(pre / 2)).max(DECLICK_MS as i64);
    m.out_fade_start_ms = fade - start;
    if db(chord[0]) >= a.lufs - LANDS_UNDER_DB {
        if m.duration_ms - beat <= m.out_fade_start_ms { return None; }
        m.out_fade_end_ms = m.duration_ms - beat;
        m.out_tail = Some(Tail { db: -15.0, end_ms: m.duration_ms });
        if p.s.bass_swap {
            m.bass_swap = Some(BassSwap { at_ms: hit - beat / 4, len_ms: beat / 2, cut_hz: BASS_CUT_HZ });
        }
    } else {
        let send = Window { start_ms: (release - start).max(hit - 3 * beat / 2), end_ms: hit - step / 2 };
        m.reverb = Some(glow_room(send, Some(b), cue));
    }
    bridge::lift(&mut m, a, b, p.s.style);
    Some(m)
}

/// If the new singer would have to wait behind a closed fader, try
/// laying the new drums under the last bar of an a cappella break. Cut
/// on the next downbeat, before the old backing comes back in.
pub(super) fn last_bar(p: &Pair, b: &TrackAnalysis) -> Option<TransitionPlan> {
    let a = p.a;
    let beat = 60_000.0 / a.bpm;
    let bar = bar_ms(a);
    if !grid_ok(a) || !grid_ok(b) || (bar - bar_ms(b)).abs() > 0.25 * beat || a.vocal_end_ms <= 0
        || a.outro_start_ms <= a.vocal_end_ms || a.silence_end_ms <= a.outro_start_ms
        || (a.silence_end_ms - a.vocal_end_ms) as f64 > 8.0 * bar {
        return None;
    }
    let bars = Bars::leaving(a, beat);
    let end = bars.from(a.vocal_end_ms as f64);
    let start = bars.back(end, 1);
    let cue = music_start(Some(b), p.room.in_dur);
    let len = (end - start).round() as i64;
    let last = bar_at(&a.outro_bars, start + beat)?;
    let next = bar_at(&a.outro_bars, end + beat)?;
    if last.voice < 0.7 || next.voice > 0.25 || (end - a.vocal_end_ms as f64) < 0.25 * beat
        || drums_on(a, start - bar, end) || !heard_singing(a, a.tail.as_ref(), true, start + beat)?
        || first_lead(b)? < cue + len + Edge::LEVEL_MS || b.vocals.iter().any(|v| v.start_ms < cue + len)
        || no_drums(b, cue as f64, (cue + len) as f64) || bar_at(&b.intro_bars, cue as f64 + beat)?.level_db < LOUD_DB
        || start < a.silence_start_ms as f64 || end > p.room.out_dur as f64 || len > p.room.max_len
        || len < MIN_FADE_MS || p.room.in_dur - cue < 2 * len {
        return None;
    }
    let mut m = handover(TransitionKind::MixRampFade, start, 0.0, cue as f64, len as f64);
    m.fade_curve = FadeCurve::SineSquared;
    m.in_fade_end_ms = (1.5 * beat).round() as i64;
    m.out_fade_start_ms = len - (0.25 * beat).round() as i64;
    m.out_fade_end_ms = len;
    m.in_gain_db = loudness_trim(Some(a), Some(b), p.s);
    if p.s.bass_swap {
        m.bass_swap = Some(BassSwap { at_ms: 0, len_ms: beat.round() as i64, cut_hz: BASS_CUT_HZ });
    }
    m.reason = "new drums under the last unaccompanied bar".into();
    Some(m)
}

/// At the end of a quiet last line, answer on its beat. With a long
/// instrumental pickup, bring that in under the line and land on the bar.
pub(super) fn after_return(p: &Pair, b: &TrackAnalysis) -> Option<TransitionPlan> {
    let a = p.a;
    let word = bridge::returning_word(a)? as f64;
    let (beat, on_grid) = beat_of(a)?;
    if !on_grid { return None; }
    let bar = Bars::leaving(a, beat).from(word + 0.25 * beat);
    if bar + beat > p.room.out_dur as f64 || drums_on(a, a.vocal_end_ms as f64, bar) {
        return None;
    }
    landings(b, p.room.in_dur).into_iter().find_map(|l| {
        let pickup = matches!(l.cue, Cue::Hit | Cue::Fill);
        if l.from > b.silence_start_ms as f64 + beat || pickup && (l.at - l.from < bar_ms(a) || sings_before(b, l.at - 0.25 * beat)) {
            return None;
        }
        let at = if pickup { bar } else { bar - ((bar - word) / beat).round() * beat };
        let cut = Cut { at, cost: 0.0, on_line: false, chord: false };
        let mut m = segue(p, b, &cut, &l, beat, on_grid)?.plan;
        if pickup {
            m.in_fade_end_ms = m.in_fade_end_ms.max((l.at - l.from).round() as i64 - MIN_FADE_MS);
        }
        m.reason += ", keeping the quiet last line";
        Some(m)
    })
}

/// A rest before a pickup, leaving the last block for its consonant.
fn rest_before(b: &TrackAnalysis, word: i64) -> bool {
    let at = (word / Edge::LEVEL_MS).max(0) as usize;
    at >= 4 && b.head.as_ref().and_then(|h| h.levels.get(at - 4..at - 1))
        .is_some_and(|gap| gap.iter().all(|&l| -0.5 * f32::from(l) < b.lufs - RING_UNDER_DB))
}

/// A band can stop under the last word. Answer on the next beat, or
/// directly after the word if both lines stand alone.
fn after_last_word(p: &Pair, b: &TrackAnalysis, beat: f64) -> Option<Segue> {
    let a = p.a;
    let bar = beat * bar_beats(a) as f64;
    if a.vocal_end_ms <= 0 || a.exit_ms <= 0 || (a.exit_ms - a.vocal_end_ms).abs() as f64 > 2.0 * bar || b.vocal_end_ms <= b.vocal_start_ms {
        return None;
    }
    let onset = first_lead(b)?;
    let first = b.vocal_start_ms.min(onset);
    if onset > b.vocal_start_ms + 1_000 { return None; }
    let step = Edge::LEVEL_MS;
    let word = a.vocal_end_ms;
    let reply = word > a.exit_ms + beat.round() as i64 && first <= UNDER_MAX_MS as i64 && rest_before(b, first)
        && solo_at(b, onset) && ends_in_rest(a, bar);
    let (release, next, cue) = if reply {
        // Start in the pause so the fader is up by the consonant.
        (word, word, first - step)
    } else {
        let voice = a.tail.as_ref()?.part(ear::VOICE);
        let end = voice.iter().rposition(|&x| -0.5 * f32::from(x) >= a.lufs - LEAD_UNDER_DB)?;
        let last = a.duration_ms - (voice.len() - end - 1) as i64 * step;
        if (last - a.exit_ms).abs() as f64 > bar || drums_on(a, last as f64, last as f64 + bar) {
            return None;
        }
        let release = last.max(word);
        let i = a.outro_beats.partition_point(|x| x.at_ms <= release);
        let previous = a.outro_beats[..i].last()?.at_ms;
        let next = a.outro_beats.get(i).map_or(previous + beat.round() as i64, |x| x.at_ms);
        if next <= release || (next - previous) as f64 > 1.5 * beat { return None; }
        (release, next, music_start(Some(b), p.room.in_dur))
    };
    let pickup = (first - cue).max(0);
    if pickup > UNDER_MAX_MS as i64 || pickup >= MIN_FADE_MS && !no_drums(b, cue as f64, first as f64) {
        return None;
    }
    let entry = next - pickup;
    let start = entry.min(release) - beat.round() as i64;
    let end = (release + bar.min(2_000.0) as i64).min(a.silence_end_ms).min(p.room.out_dur);
    if start < a.silence_start_ms || end < next + MIN_FADE_MS || end - start > p.room.max_len || end - entry + cue > p.room.in_dur {
        return None;
    }
    let mut m = handover(TransitionKind::MixRampFade, start as f64, (entry - start) as f64, cue as f64, (end - start) as f64);
    m.fade_curve = FadeCurve::SineSquared;
    m.in_fade_start_ms = m.in_delay_ms;
    m.in_fade_end_ms = (next - start - (pickup / 3).min(beat.round() as i64)).max(m.in_delay_ms + 4);
    m.out_fade_start_ms = release - start;
    m.out_fade_end_ms = m.duration_ms;
    m.in_gain_db = loudness_trim(Some(a), Some(b), p.s);
    if p.s.bass_swap {
        let len_ms = (beat * 0.25).round() as i64;
        m.bass_swap = Some(BassSwap { at_ms: m.out_fade_start_ms.max(m.in_delay_ms) - len_ms, len_ms, cut_hz: BASS_CUT_HZ });
    }
    m.reason = format!("first line answering the last word{}", tail(p.why_not));
    // Give the pickup the same credit as an intro under a drum landing.
    // The part worth keeping here is the sustained lead over that intro.
    let carry = RIDES_WORTH * ((release - entry) as f64 / (2.0 * bar)).clamp(0.0, 1.0);
    let worth = SEGUE_HIT_WORTH + UNDER_WORTH * pickup as f64 / 1000.0 + carry;
    Some(Segue { plan: m, worth, entrance: Some(handoff::Entrance::Reply { beat: beat.round() as i64 }) })
}

/// A shouted response can repeat after the drums stop. Look for its
/// accents and rests two bars apart in the vocal range. A held note or an
/// ordinary line that continues through the break shouldn't be cut.
fn repeated_call(a: &TrackAnalysis, at: i64, bar: i64) -> bool {
    let Some(tail) = a.tail.as_ref() else { return false };
    let from = a.duration_ms - tail.mids.len() as i64 * Edge::LEVEL_MS;
    let n = ((2 * bar + Edge::LEVEL_MS / 2) / Edge::LEVEL_MS) as usize;
    if at < from || n < 4 { return false; }
    let i = ((at - from) / Edge::LEVEL_MS) as usize;
    let Some(pair) = tail.mids.get(i..i + 2 * n) else { return false };
    let (one, two) = pair.split_at(n);
    // Half-dB steps. The first call spans 6 dB or more and the next
    // follows the same contour to within 2 dB on average.
    let (lo, hi) = one.iter().fold((u8::MAX, 0), |(lo, hi), &l| (lo.min(l), hi.max(l)));
    hi - lo >= 12 && one.iter().zip(two).map(|(x, y)| x.abs_diff(*y) as usize).sum::<usize>() <= 4 * n
}

/// A spoken outro can end up entirely in the drum channel. A timed line
/// continuing beyond the last detected beat, with the low end gone, still
/// needs space even when the separated voices report no overlap.
pub(super) fn spoken_outro(mix: &TransitionPlan, p: &Pair, b: &TrackAnalysis) -> Option<TransitionPlan> {
    let a = p.a;
    let at = a.exit_ms;
    let bar = bar_ms(a).round() as i64;
    let beat = bar / bar_beats(a);
    let line = a.vocals.last()?;
    let end = line.end_ms.min(a.silence_end_ms);
    if at <= mix.out_start_ms || line.start_ms > at + beat || end - at < 3 * bar
        || a.outro_beats.last()?.at_ms.abs_diff(at) > beat as u64
        || b.vocal_end_ms <= b.vocal_start_ms || b.vocal_start_ms <= mix.in_start_ms
        || mix.out_loop.is_some() || mix.in_loop.is_some() || mix.held_back.is_some()
    {
        return None;
    }
    let stop = mix.wall_of_out_heard((at - mix.out_start_ms) as f64).round() as i64;
    let first = mix.wall_of_in_song((b.vocal_start_ms - mix.in_start_ms) as f64).round() as i64;
    if first < stop - beat || first + bar > mix.out_fade_start_ms || !next_leads(mix, b, (first + beat) as f64) {
        return None;
    }
    let low = &a.tail.as_ref()?.bass_percent;
    let from = a.duration_ms - low.len() as i64 * Edge::LEVEL_MS;
    let i = |t: i64| ((t - from) / Edge::LEVEL_MS) as usize;
    let bare = low.get(i(at + beat)..i(end))?;
    if bare.is_empty() || bare.iter().filter(|&&v| v < 15).count() * 4 < 3 * bare.len() {
        return None;
    }
    if (first - stop).abs() <= beat && stop >= bar && mix.in_fade_end_ms <= stop
        && mix.out_tail.is_none() && mix.roll.is_none() && repeated_call(a, at, bar) {
        // A direct response on the last beat. Keep the tempo already set up
        // for it and let the very end of the call ring under the new voice.
        let mut m = mix.clone();
        let fade = stop;
        m.out_fade_start_ms = fade;
        m.out_fade_end_ms = fade + 2 * beat;
        if m.out_fade_end_ms > mix.out_fade_end_ms { return None; }
        m.low_pass = Some(low_pass(fade, m.out_fade_end_ms, SWEEP_TO_HZ_SOFT));
        m.bass_swap = m.bass_swap.map(|x| BassSwap { at_ms: m.out_fade_end_ms - bar, len_ms: bar, ..x });
        m.reverb = Some(glow_room(Window { start_ms: fade - 2 * beat, end_ms: fade }, None, 0));
        m.fader_ride = None;
        m.highs_in = None;
        m.reason += ", answering on the last beat";
        return Some(m);
    }
    // If the whole new intro fits, start it where the beat falls away.
    // Keep the words over the riff and clear them as the band comes in.
    let (_, cue) = entry(Some(b), p.room.in_dur);
    let len = end - at;
    if len > p.room.max_len || b.vocal_start_ms - cue.round() as i64 <= len
        || !no_drums(b, cue, cue + 2.0 * bar_ms(b)) || first_lead(b)? < cue as i64 + len {
        return None;
    }
    let lift = b.intro_bars.iter().find(|x| x.level_db >= -HIT_UNDER_DB)?.start_ms - cue.round() as i64;
    if lift < 2 * bar || lift >= len { return None; }
    let mut m = handover(TransitionKind::MixRampFade, at as f64, 0.0, cue, len as f64);
    m.fade_curve = FadeCurve::SineSquared;
    m.in_fade_end_ms = bar;
    m.out_fade_start_ms = lift - bar;
    m.out_fade_end_ms = len;
    m.in_gain_db = loudness_trim(Some(a), Some(b), p.s);
    if p.s.bass_swap {
        m.bass_swap = Some(BassSwap { at_ms: lift - bar, len_ms: bar, cut_hz: BASS_CUT_HZ });
    }
    m.reason = "opening riff under the spoken outro".into();
    Some(m)
}

/// When the beat drops out under the last line, let the next riff answer it.
/// The two singers stay in order and neither phrase needs a tempo change.
fn under_last_line(p: &Pair, b: &TrackAnalysis, beat: f64) -> Option<Move> {
    let a = p.a;
    let bar = beat * bar_beats(a) as f64;
    let at = a.exit_ms;
    let line = a.vocal_end_ms - at;
    let (_, cue) = entry(Some(b), p.room.in_dur);
    let first = b.vocal_start_ms - cue.round() as i64;
    if at <= a.silence_start_ms || !(beat..=2.0 * bar).contains(&(line as f64))
        || first < line + CUT_BREATH_MS as i64 || first > UNDER_BEAT_MS as i64
        || b.vocal_end_ms <= b.vocal_start_ms || first > p.room.max_len || first + at > p.room.out_dur
        || p.room.in_dur - (cue as i64) < 2 * first || a.silence_end_ms < a.vocal_end_ms
        || !drums_on(a, at as f64 - bar, at as f64) || drums_on(a, at as f64, at as f64 + bar)
        || !no_drums(b, cue, b.vocal_start_ms as f64) || pulses(b, cue, b.vocal_start_ms as f64)
        || bar_at(&b.intro_bars, cue + beat).is_none_or(|x| x.level_db < LOUD_DB)
    {
        return None;
    }
    let mut m = handover(TransitionKind::MixRampFade, at as f64, 0.0, cue, first as f64);
    m.fade_curve = FadeCurve::SineSquared;
    m.in_fade_end_ms = (line / 2).min((1.5 * beat) as i64);
    let release = line - beat.round() as i64;
    m.out_fade_start_ms = release.max(0);
    m.out_fade_end_ms = first;
    m.low_pass = Some(low_pass(m.out_fade_start_ms, first, SWEEP_TO_HZ_SOFT));
    m.in_gain_db = loudness_trim(Some(a), Some(b), p.s);
    m.fader_ride = Some(FaderRide { outgoing: false, approach: None, window: Window { start_ms: m.out_fade_start_ms, end_ms: line }, db: -4.0 });
    m.reason = format!("opening riff under the last line{}", tail(p.why_not));
    Some(Move { plan: m, worth: SEGUE_HIT_WORTH })
}

/// What listeners hear when the next song takes over.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Cue {
    Hit,
    /// A hit with a drum fill in the last bar of an otherwise undrummed opening.
    Fill,
    FirstWord,
    /// An exposed syllable after a rest or leading into the first drum hit.
    VocalPickup,
    /// The voice comes in over the old bass. Its band takes over on the beat.
    Pickup,
    Start,
    Quiet,
}

/// The next song comes up from `from` and takes over at `at`, in song time.
struct Landing {
    from: f64,
    at: f64,
    cue: Cue,
}

/// Where the `bars` bars before a hit at `at` start, ms. Counted back at one tempo, a drifting band can slip a beat on the way
/// to its drop: the beat nearest that place then starts no bar. The bar starts stored before the drop say where it is.
fn run_up(b: &TrackAnalysis, at: f64, bars: i32) -> f64 {
    let bar = bar_ms(b);
    let half_beat = 0.5 * bar / bar_beats(b) as f64;
    let counted = (at - f64::from(bars) * bar).max(0.0);
    let off = |x: &crate::types::Beat| (x.at_ms as f64 - counted).abs();
    let slipped = b.intro_beats.iter().min_by(|x, y| off(x).total_cmp(&off(y))).is_some_and(|x| !x.downbeat);
    if bars == 0 || b.drop_ms <= 0 || (b.drop_ms as f64 - at).abs() > half_beat || !slipped {
        return counted;
    }
    let mut starts = b.intro_beats.iter().rev().filter(|x| x.downbeat).skip_while(|x| x.at_ms as f64 > at + half_beat);
    let hit = starts.next().filter(|x| x.sure && at - x.at_ms as f64 <= half_beat);
    // A bar start that was not found leaves nothing to count on.
    let first = (0..bars).try_fold(hit, |last, _| {
        let (last, x) = last.zip(starts.next())?;
        (((last.at_ms - x.at_ms) as f64 - bar).abs() <= half_beat).then_some(Some(x))
    });
    first.flatten().filter(|x| x.sure).map_or(counted, |x| (x.at_ms as f64).max(0.0))
}

fn landings(b: &TrackAnalysis, in_dur: i64) -> Vec<Landing> {
    let bar = bar_ms(b);
    let (music, start) = entry(Some(b), in_dur);
    let drums = drums_in(b);
    let mut hits: Vec<f64> = all_hits(b).into_iter().chain(drums).filter(|t| t - music >= 0.75 * bar).collect();
    hits.sort_unstable_by(f64::total_cmp);
    hits.dedup_by(|x, y| (*x - *y).abs() < 0.125 * bar);
    let mut found: Vec<Landing> = Vec::new();
    let word = b.vocal_start_ms as f64;
    let pickup = (word - Edge::LEVEL_MS as f64).max(b.silence_start_ms as f64);
    let can_cue = word - music >= bar && b.vocal_end_ms > b.vocal_start_ms && cued(b, pickup, DRUMLESS_MS);
    let solo = can_cue && solo_pickup(b);
    // A soft first line can carry the handoff on its own after a
    // recorded rest, even when the first drum hit is many bars away.
    if can_cue && rest_before(b, b.vocal_start_ms) && no_drums(b, word - bar, word)
        && solo_blocks(b, b.vocal_start_ms, 5, RING_UNDER_DB) >= 3
    {
        found.push(Landing { from: pickup, at: pickup, cue: Cue::VocalPickup });
    }
    for at in hits {
        // A singer can anticipate the first downbeat. Keep that pickup
        // with the hit, leaving one level block for the first consonant.
        let sung = solo && (MIN_FADE_MS as f64..=bar).contains(&(at - word)) && no_drums(b, word - bar, at);
        if sung && !found.iter().any(|l| l.cue == Cue::VocalPickup) {
            found.push(Landing { from: pickup, at: pickup, cue: Cue::VocalPickup });
        }
        // A long opening without drums may be left out: a DJ drops such a song in where its beat starts.
        let opening = if drums.is_some_and(|t| (t - at).abs() < 0.5 * bar) { DRUMLESS_MS } else { BLENDED_MS };
        // A snare fill into the downbeat belongs with the downbeat. Test for a groove and for
        // pulsing in the bars leading up to it, or we lose the entire guitar or synth pickup.
        let fill = !no_drums(b, at - bar, at) && b.head.as_ref().is_some_and(|h| !h.part(ear::DRUMS).is_empty());
        let build_up = (1..=(UNDER_MAX_MS / bar) as i32).take_while(|&n| {
            let from = at - f64::from(n) * bar;
            from >= music - 0.5 * bar && (n == 1 && fill || no_drums(b, from, from + bar)) && bar_at(&b.intro_bars, from + 0.5 * bar).is_none_or(|x| x.level_db >= UNDER_DB)
        }).count() as i32;
        for n in [0, 1, 2, 4, 8] {
            if n == 0 && sung || n > build_up || fill && n > 0 && (build_up < 3 || n == 1) {
                continue;
            }
            let from = run_up(b, at, n);
            let fill = fill && n > 0;
            if cued(b, from, opening) && !pulses(b, from, if fill { at - bar } else { at }) {
                found.push(Landing { from, at, cue: if fill { Cue::Fill } else { Cue::Hit } });
            }
        }
    }
    let level = mean_over(&b.intro_bars, start - 0.5 * bar, start + 3.5 * bar, |x| x.level_db).unwrap_or(0.0);
    // Drums alone are softer than the song and still there at once.
    let beats = level >= LOUD_DB - 2.0 && bar_at(&b.intro_bars, start + 0.25 * bar).is_some_and(kick);
    // Let a short, drumless introduction run under the outgoing song
    // so the handoff can land on the first word at full volume.
    if (1_000.0..=2.0 * bar).contains(&(word - music)) && b.vocal_end_ms > b.vocal_start_ms
        && (level < LOUD_DB || solo_pickup(b)) && no_drums(b, music, word + bar)
        && sings_over(b, b.head.as_ref(), false, word + Edge::LEVEL_MS as f64, 16.0) == Some(true)
    {
        found.push(Landing { from: music, at: pickup, cue: Cue::Start });
    }
    if starts_solo(b) {
        if let Some(length) = comes_up(b, music) {
            found.push(Landing { from: music, at: music + length, cue: Cue::Pickup });
        }
        found.push(Landing { from: music, at: music, cue: Cue::FirstWord });
    } else if bursts_in(b, start) || level >= LOUD_DB || beats {
        found.push(Landing { from: start, at: start + comes_up(b, start).unwrap_or(0.0), cue: Cue::Start });
    } else {
        found.push(Landing { from: music, at: music, cue: Cue::Quiet });
    }
    found
}

/// A solo line can ride a bass groove without having to sing over a
/// second melody. Require the groove for at least half the pickup.
fn bass_under_voice(a: &TrackAnalysis, start: i64, opening: i64) -> bool {
    let Some(tail) = &a.tail else { return false };
    let at = (a.duration_ms - tail.levels.len() as i64 * Edge::LEVEL_MS).max(0);
    let blocks = (opening / Edge::LEVEL_MS) as usize;
    if blocks < 4 || start < at || sings_after(a, start as f64) { return false; }
    let i = ((start - at) / Edge::LEVEL_MS) as usize;
    let strong = tail.levels.iter().zip(&tail.bass_percent).skip(i).take(blocks)
        .filter(|&(&level, &bass)| -0.5 * f32::from(level) >= a.lufs - 1.0 && (70..=100).contains(&bass)).count();
    strong * 2 >= blocks
}

/// How far the first stroke of a snare roll comes before its hit,
/// rounded to a whole beat of the outgoing song.
fn roll_ms(b: &TrackAnalysis, hit: f64, beat: f64) -> Option<f64> {
    let drums = b.head.as_ref()?.part(ear::DRUMS);
    let step = Edge::LEVEL_MS as f64;
    let first = ((hit - bar_ms(b)) / step).max(0.0).ceil() as usize;
    let roll = drums.get(first..(hit / step).ceil() as usize)?;
    let stroke = roll.iter().position(|&x| -0.5 * f32::from(x) > b.lufs - NO_DRUMS_DB)?;
    Some(((hit - (first + stroke) as f64 * step) / beat).round() * beat)
}

/// A slower groove can start with one exposed kick. A long wash of
/// faster drums fills the spaces that give the new groove its pulse.
fn exposed_hit(b: &TrackAnalysis, at: f64, beat: f64) -> bool {
    let Some(head) = &b.head else { return false };
    let Some(hit) = attack(&b.intro_beats, at) else { return false };
    let i = (hit / Edge::LEVEL_MS as f64) as usize;
    let Some(&drum) = head.part(ear::DRUMS).get(i) else { return false };
    let Some(rest) = head.levels.get(i + 1..i + 3) else { return false };
    b.bpm > 0.0 && b.bpm * beat < 0.9 * 60_000.0
        && -0.5 * f32::from(drum) >= b.lufs + LOUD_DB
        && rest.iter().all(|&x| -0.5 * f32::from(x) < b.lufs - NO_DRUMS_DB)
        && !sings_before(b, at + bar_ms(b))
        && heard_singing(b, Some(head), false, at) == Some(false)
}

fn segue(p: &Pair, b: &TrackAnalysis, x: &Cut, l: &Landing, beat: f64, on_grid: bool) -> Option<Segue> {
    let a = p.a;
    let bar = bar_beats(a) as f64 * beat;
    let ms = |t: f64| t.round() as i64;
    let opening = l.at - l.from;
    let lead = opening.max(bar);
    // When the pickup ends with a fill over a fading beat, put the first
    // stroke of the fill on that beat. Waiting for the following downbeat
    // would leave two drummers playing through the roll at different speeds.
    let soft = l.cue == Cue::Quiet;
    let solo = matches!(l.cue, Cue::FirstWord | Cue::VocalPickup);
    let fill = if l.cue == Cue::Fill { bar_ms(b) } else { 0.0 };
    let cross = fill > 0.0 && drums_on(a, x.at - fill, x.at);
    let roll = if cross && !sings_after(a, x.at) { roll_ms(b, l.at, beat)? } else { 0.0 };
    // A long pickup can carry a beat by itself. Leave a beat of space
    // between the old pulse and the roll, with the riff still playing.
    let solo_fill = cross && opening >= 3.0 * fill && opening - fill >= bar + beat && !sings_after(a, x.at + roll - opening);
    let landing = (x.at + roll + if solo_fill { beat } else { 0.0 }).min(p.room.out_dur as f64 - DECLICK_MS);
    let start = landing - lead;
    if l.cue == Cue::Pickup && !bass_under_voice(a, ms(landing - opening), ms(opening)) { return None; }
    // How much of the old song there is from the landing on.
    let left = (p.room.out_dur as f64 - landing).min(p.room.max_len as f64 - lead);
    if start < a.silence_start_ms as f64 || lead + bar > p.room.max_len as f64 {
        return None;
    }
    // Two drummers at two tempos fight: a song that drums on leaves with its last beat, and only the room goes on.
    let most = if camelot_dist(a, b).is_some_and(|d| d >= KEY_FAR) { RIDES_FAR_MS } else { RIDES_MS };
    let undrummed = (1..=(most / bar).ceil() as i32).take_while(|&n| !drums_on(a, landing + f64::from(n - 1) * bar, landing + f64::from(n) * bar)).count() as f64 * bar;
    let dry = if x.chord { most.min(2.0 * bar) } else if soft { most } else { most.min(undrummed) }.min(left);
    let rides = dry >= RIDES_LEAST_MS || x.chord;
    // Let a fill take over a dying beat, never lay it across a continuing one.
    // A drumless vocal can answer the last line over the old beat. Keep its
    // whole first phrase and get the fader up before half of it has passed.
    let answer = fill == 0.0 && l.from <= b.silence_start_ms as f64 + 0.5 * bar_ms(b)
        && sings_before(b, l.at) && !sings_after(a, start + (opening / 6.0).min(1_800.0));
    if cross && !rides
        || opening > UNDER_BEAT_MS && !answer && (drums_on(a, start, x.at) || sings_after(a, start) || sings_before(b, l.at - fill))
    {
        return None;
    }
    // Let a note trail off, but don't let a fading refrain start another line
    // through the next track. A single isolated peak needn't shorten the tail.
    let refrain = rides && (solo || (!soft || sings_before(b, l.at + 2.0 * bar)) && vocal_tail(a, x.at, bar));
    let goes_on = if refrain { dry.min(0.75 * bar) } else if cross { dry.min(fill) } else if dry >= beat { dry } else { (0.25 * beat).min(left.max(DECLICK_MS)) };
    let dur = (lead + if rides { goes_on.max(bar) } else { ROOM_MS.max(goes_on) }).min(p.room.max_len as f64);
    if dur < lead + bar || p.room.in_dur as f64 - l.from < 2.0 * dur || goes_on < 0.0 {
        return None;
    }
    // Open just before a bare cue so its attack lands at full gain without splicing a
    // nonzero sample into silence. Move the read head and its delay by the same amount.
    let pickup = if opening != 0.0 || soft { 0.0 }
        else if x.chord && !sings_before(b, l.from) && no_drums(b, l.from - bar_ms(b), l.from) { l.from.min(lead).min(bar_ms(b)) }
        else { l.from.min(DECLICK_MS) };
    let mut m = handover(TransitionKind::ReverbWash, start, lead - opening - pickup, l.from - pickup, dur);
    m.fade_curve = FadeCurve::SineSquared;
    m.out_fade_end_ms = ms(if solo_fill { lead - fill } else { lead + goes_on });
    let release = if solo_fill { fill + bar } else if cross { bar.min(lead) } else if refrain { 0.25 * beat } else if goes_on >= beat { 0.0 } else { 0.5 * beat };
    m.out_fade_start_ms = ms(lead - release).min(m.out_fade_end_ms - DECLICK_MS as i64);
    // Let a last word finish over an instrumental pickup. A bar-long sweep
    // here can bury it even when the two singers never overlap.
    if cross && !solo_fill && !sings_after(a, landing) && !sings_before(b, l.at - beat) {
        m.out_fade_start_ms = m.out_fade_start_ms.max(ms(a.vocal_end_ms as f64 - start - 0.5 * beat));
    }
    // At a sung opening even a quiet first word has to come through.
    let up = if soft && sings_before(b, l.at + beat) { 0.25 * beat } else if soft { 0.4 * goes_on } else { 0.0 };
    let fade = (if cross { 0.6 } else { 0.75 }) * opening;
    let fade = fade.min(opening - fill).min(if answer { 4_000.0 } else { UNDER_FADE_MS });
    (m.in_fade_start_ms, m.in_fade_end_ms) = (m.in_delay_ms, ms(lead - opening + fade + up));
    m.in_fade_end_ms = m.in_fade_end_ms.max(m.in_delay_ms + 4);
    // One bass at a time. A quiet opening has none to take over with until later.
    if p.s.bass_swap && soft {
        m.bass_swap = Some(BassSwap { at_ms: ms(lead + 0.5 * goes_on), len_ms: ms((0.25 * goes_on).max(1.0)), cut_hz: BASS_CUT_HZ });
    } else if p.s.bass_swap && (rides || opening > 0.0) {
        let len_ms = ms(if x.chord { beat } else { 0.25 * beat });
        m.bass_swap = Some(BassSwap { at_ms: ms(lead) - len_ms, len_ms, cut_hz: BASS_CUT_HZ });
    }
    if rides && !soft {
        m.high_pass = Some(Sweep { start_ms: m.out_fade_start_ms, end_ms: m.out_fade_end_ms, from_hz: OPEN_HP_HZ, to_hz: RIDES_HP_HZ });
    }
    if refrain || cross {
        m.low_pass = Some(Sweep { start_ms: m.out_fade_start_ms, end_ms: m.out_fade_end_ms, from_hz: SWEEP_FROM_HZ, to_hz: 1_000.0 });
    }
    // Where a quiet pickup answers a fading phrase, give it room to be heard before
    // the band arrives. Release the trim into the attack, never over the new beat.
    if opening >= 2_400.0 && fill == 0.0 && !sings_before(b, l.at)
        && bar_at(&a.outro_bars, x.at - beat).is_some_and(|x| x.level_db < -CUT_UNDER_DB)
    {
        let rise = bridge::pickup_rise(b, m.in_start_ms, ms(l.at)).unwrap_or(0.0);
        if rise > 5.0 {
            m.fader_ride = Some(FaderRide { outgoing: false, approach: None, window: Window { start_ms: ms(lead - 0.25 * beat), end_ms: ms(lead) }, db: (rise - 4.0).min(4.0) });
        }
    }
    let freeze_ms = ms(bar_ms(b)).clamp(1_200, 2_600);
    let tight = p.s.style == MixStyle::Dj && on_grid && !rides && l.cue == Cue::Hit && opening == 0.0
        && m.duration_ms >= ms(lead) + freeze_ms + MIN_FADE_MS
        && !sings_after(a, start) && drums_on(a, landing - 2.0 * beat, landing)
        && heard_singing(a, a.tail.as_ref(), true, landing - beat) == Some(false) && exposed_hit(b, l.at, beat);
    if solo_fill {
        clear_fill(&mut m, b, lead, fill, bar);
    } else if tight {
        let at = ms(lead);
        m.out_fade_start_ms = at - 180;
        m.out_fade_end_ms = m.out_fade_end_ms.min(at + 40);
        let send = Window { start_ms: ms(lead - 3.0 * beat).max(0), end_ms: at };
        m.reverb = Some(Reverb { freeze_ms, decay_s: 2.4, wet_db: -2.0, low_cut_hz: 350.0, ..short_room(send) });
    } else if !rides || x.chord || solo && a.stop_ms > 0 && (a.stop_ms as f64 - landing).abs() <= beat {
        let send = Window { start_ms: ms(lead - ROOM_BEATS * beat).max(0), end_ms: ms(lead + if x.chord { beat.min(goes_on) } else { goes_on }) };
        let (decay_s, wet_db) = if x.chord { (6.0, 0.0) } else { (ROOM_DECAY_S, ROOM_WET_DB) };
        if x.chord && !soft && !sings_before(b, l.at + beat) {
            m.fader_ride = Some(FaderRide { outgoing: false, approach: None, window: Window { start_ms: ms(lead), end_ms: ms(lead + bar) }, db: -4.0 });
        }
        m.reverb = Some(Reverb { send, decay_s, wet_db, phrase_db: None, landing_db: None, freeze_ms: 0, fill_break: false, low_cut_hz: REVERB_LOW_CUT_HZ });
        ring_room(&mut m, p.room);
    }
    m.in_gain_db = loudness_trim(Some(a), Some(b), p.s);
    let lifted = (solo || l.cue == Cue::Pickup) && bridge::lift_first_line(&mut m, b);
    if l.cue == Cue::Pickup && !lifted { return None; }
    let early = solo && lifted && bring_word_forward(&mut m, a, b, landing, beat);
    let drums = solo && lifted && drums_on(a, landing, landing + beat) && !sings_after(a, landing - beat);
    if early || drums {
        // A final drum hit can cover the first word. Leave the room
        // up, but get the beat out of the way.
        let (before, after) = if drums { (0.5, 0.25) } else { (0.75, 0.5) };
        m.out_fade_start_ms = ms(lead - before * beat);
        m.out_fade_end_ms = m.out_fade_end_ms.min(ms(lead + after * beat));
        for sweep in [&mut m.low_pass, &mut m.high_pass].into_iter().flatten() {
            sweep.start_ms = m.out_fade_start_ms;
            sweep.end_ms = m.out_fade_end_ms;
        }
        // An isolated hit can fall below the drum threshold for the
        // whole bar. Cutting it here also cuts the tail we counted on.
        if drums && m.reverb.is_none() {
            m.reverb = Some(short_room(Window { start_ms: ms(lead - ROOM_BEATS * beat).max(0), end_ms: ms(lead) }));
            ring_room(&mut m, p.room);
        }
        if let Some(r) = &mut m.reverb {
            r.send.end_ms = r.send.end_ms.min(ms(lead));
            if early {
                r.wet_db = -6.0;
                r.decay_s = 4.0;
            }
        }
    }
    let entrance = if soft && rides && !refrain && m.reverb.is_none() {
        carry_quiet_intro(&mut m, p, b)
    } else if l.cue == Cue::FirstWord && !lifted && rides && m.reverb.is_none() && p.s.bass_swap && p.s.filter_effects {
        Some(handoff::Entrance::FirstWord)
    } else if l.cue == Cue::Hit && (on_grid || opening > 0.0) && !tight && !x.chord && !refrain {
        Some(handoff::Entrance::Hit { at: ms(lead), beat: ms(beat) })
    } else { None };
    let dry_start = rides && m.reverb.is_none() && m.out_fade_start_ms == ms(lead);
    let entrance = entrance.or_else(|| {
        (!refrain && !x.chord && (l.cue == Cue::Start || soft && dry_start))
            .then_some(handoff::Entrance::Start { at: ms(lead), beat: ms(beat) })
    });
    let goes_on = if solo && lifted { (m.out_fade_end_ms as f64 - lead).max(0.0) } else { goes_on };
    let rides = rides && (!solo || !lifted || goes_on >= 500.0);
    let place = if x.on_line { ", on the outro phrase" } else { "" };
    let under = if l.at > l.from { format!(", {:.0} s of its opening under the old song", (l.at - l.from) / 1000.0) } else { String::new() };
    let goes = if early { "the first word over the fading beat".into() }
        else if solo_fill { "the old beat out before the fill".into() }
        else if tight { "holding the room over the slower beat".into() }
        else if matches!(entrance, Some(handoff::Entrance::Quiet { .. })) { "the pickup under the last chord".into() }
        else if matches!(entrance, Some(handoff::Entrance::FirstWord)) { "the ending under the first line".into() }
        else if rides && opening > 0.0 && !soft && !solo && !cross && m.fader_ride.is_some() { "the riff over the fading ending".into() }
        else if rides { format!("the old song's ending over it for {:.0} s", (m.out_fade_end_ms as f64 - lead) / 1000.0) }
        else { "the old song ringing out over it".into() };
    let (how, value) = match l.cue {
        // A drop can still be worth taking after a long intro. Give it
        // the same priority as starting quietly if the cue cuts a line.
        Cue::Hit | Cue::Fill if enters_mid_line(b, l.from) => ("on its hit", SEGUE_SOFT_WORTH),
        Cue::Hit | Cue::Fill => ("on its hit", SEGUE_HIT_WORTH + UNDER_WORTH * opening / 1000.0),
        Cue::FirstWord => ("on its first word", SEGUE_HIT_WORTH),
        Cue::VocalPickup => ("on its vocal pickup", SEGUE_HIT_WORTH + RIDES_WORTH),
        Cue::Pickup => ("after its first line over the bass", SEGUE_HIT_WORTH + RIDES_WORTH),
        Cue::Start => ("from its start", SEGUE_WORTH),
        Cue::Quiet => ("from its quiet start", SEGUE_SOFT_WORTH),
    };
    m.reason = format!("switch {how}{place}{under}, {goes}{}", tail(p.why_not));
    let skips = (l.from - b.silence_start_ms as f64).max(0.0) / 1000.0;
    let carry = if rides { RIDES_WORTH * (goes_on / (2.0 * bar)).min(1.0) } else { 0.0 };
    // Let a resolving guitar or piano phrase reach its last chord.
    // A pulsing riff or drum fill needs a handoff on the beat instead.
    let resolves = solo && rides && a.exit_ms > 0 && (a.exit_ms as f64 - landing).abs() <= 0.5 * beat
        && !sings_after(a, landing - bar) && !drums_on(a, landing - bar, landing)
        && bar_at(&a.outro_bars, landing - beat).is_some_and(|b| b.level_db >= -CUT_UNDER_DB && b.pulse <= KICK_PULSE);
    let phrase = if resolves { PHRASE_START_WORTH } else { 0.0 };
    // Let the old groove carry a long sung opening up to the new beat.
    // Landing several bars after it breaks down leaves the line stranded.
    let late = if answer && opening >= 2.0 * bar && sings_before(b, l.at - bar_ms(b))
        && a.exit_ms > 0 && !sings_after(a, a.exit_ms as f64)
    {
        ((landing - a.exit_ms as f64) / bar).clamp(0.0, 2.0)
    } else { 0.0 };
    // A reverb tail can last several bars even though both faders switch
    // within a beat. Prefer the band's actual stop over a phrase marker
    // that would cut off another bar of playing at full level.
    let stop = a.stop_ms.min(p.room.out_dur);
    let cut = m.out_start_ms + m.out_fade_end_ms;
    let abrupt = opening == 0.0 && !rides && !solo && !soft && !x.chord
        && stop - cut >= ms(beat) && !sings_after(a, landing)
        && bridge::Levels::outro(a).and_then(|levels| levels.db(cut, 3)).is_some_and(|db| db >= a.lufs - CUT_UNDER_DB);
    let lost = if abrupt { RIDES_WORTH * ((stop - cut) as f64 / bar).min(1.0) } else { 0.0 };
    let worth = value + phrase + carry - lost - RIDES_WORTH * late - x.cost - SWITCH_SKIP_COST * skips - if on_grid { 0.0 } else { OFF_GRID_COST };
    Some(Segue { plan: m, worth, entrance })
}

/// If the first chord would arrive with the outgoing fader almost
/// closed, let a sustained instrumental ending carry the quiet pickup.
/// Keep the same length of overlap once both tunes are audible.
fn carry_quiet_intro(m: &mut TransitionPlan, p: &Pair, b: &TrackAnalysis) -> Option<handoff::Entrance> {
    let a = p.a;
    let from = m.out_start_ms + m.in_delay_ms;
    if sings_after(a, from as f64) { return None; }
    let at = bridge::rises_at(b)?;
    let delay = at - m.in_start_ms;
    let fade = m.out_fade_end_ms - m.in_delay_ms;
    if delay < 3 * fade / 4 || delay as f64 > UNDER_BEAT_MS
        || sings_before(b, (at + fade) as f64) || !no_drums(b, m.in_start_ms as f64, at as f64)
        || !bridge::pickup_rise(b, m.in_start_ms, at).is_some_and(|db| db >= 3.0) {
        return None;
    }
    let end = from + fade;
    let mut stop = a.silence_end_ms.min(p.room.out_dur);
    if a.stop_ms > 0 { stop = stop.min(a.stop_ms); }
    if m.duration_ms + delay > p.room.max_len || 2 * (m.duration_ms + delay) > p.room.in_dur - m.in_start_ms
        || end + delay > stop || drums_on(a, from as f64, (end + delay) as f64)
        || !bar_at(&a.outro_bars, (from + delay) as f64).is_some_and(|x| x.level_db >= -CUT_UNDER_DB) {
        // A fading ending can't carry the entire pickup alone. Start it
        // under the lead-in. Let the last chord ring briefly without
        // letting a bright figure compete with the new phrase.
        let advance = delay.min(m.in_delay_ms);
        let start = from - advance;
        if p.s.style == MixStyle::Dj && delay - advance < 3 * fade / 4 && end <= stop
            && bar_at(&a.outro_bars, from as f64).is_some_and(|x| x.level_db < -CUT_UNDER_DB)
            && !sings_after(a, start as f64) && !drums_on(a, start as f64, end as f64)
            && no_drums(b, m.in_start_ms as f64, (m.in_start_ms + advance + fade) as f64) {
            let available = (p.room.max_len - m.out_fade_end_ms).min(stop - end)
                .min((p.room.in_dur - m.in_start_ms) / 2 - m.out_fade_end_ms);
            let mut sustain = (advance * 2 / 5).min(available).max(0);
            if drums_on(a, end as f64, (end + sustain) as f64)
                || !no_drums(b, m.in_start_ms as f64, (m.in_start_ms + advance + fade + sustain) as f64)
                || sings_before(b, (m.in_start_ms + advance + fade + sustain) as f64) {
                sustain = 0;
            }
            return Some(handoff::Entrance::Quiet { advance, sustain });
        }
        return None;
    }
    // Measure the lift over the quiet part, before moving the old fade.
    bridge::lift(m, a, b, p.s.style);
    m.duration_ms += delay;
    m.out_fade_start_ms += delay;
    m.out_fade_end_ms += delay;
    if let Some(swap) = &mut m.bass_swap { swap.at_ms += delay; }
    None
}

/// Look for a second of lead across the cue. A pickup on the hit
/// itself, or a pause between lines, should still get the full score.
pub(super) fn enters_mid_line(b: &TrackAnalysis, cue: f64) -> bool {
    // A pickup can begin just one beat before the first downbeat.
    // Require voice on both sides, including a block well before the
    // hit, so percussion leaking into the vocal estimate cannot veto it.
    // Where nobody has listened for the voice, the lyrics or bars tell.
    sings_before(b, cue - 2.0 * Edge::LEVEL_MS as f64) && [cue - 500.0, cue, cue + 500.0].into_iter()
        .all(|t| heard_singing(b, b.head.as_ref(), false, t).unwrap_or_else(|| lead_at(b, &b.intro_bars, t)))
}

/// When the old beat is already fading, let a clearly audible word
/// start up to two beats before the stop. Leave the bass swap in place.
fn bring_word_forward(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, landing: f64, beat: f64) -> bool {
    let Some(Opening::Lead { window, .. }) = &mut m.opening else { return false };
    let Some(tail) = &a.tail else { return false };
    let step = Edge::LEVEL_MS;
    let first = b.head.as_ref().and_then(|h| h.levels.get((m.in_start_ms / step) as usize));
    if first.is_none_or(|&v| -0.5 * f32::from(v) <= b.lufs - 10.0) || hush(a, landing) < CUT_HUSH_MS
        || a.vocals.iter().any(|v| v.end_ms as f64 > landing - CUT_HUSH_MS) {
        return false;
    }
    let advance = ((2.0 * beat).round() as i64).min(1_600).min(m.in_delay_ms);
    let blocks = (advance / step) as usize;
    let end = (tail.levels.len() as i64 + (landing.round() as i64 - a.duration_ms) / step).max(0) as usize;
    if blocks == 0 || end < blocks || !tail.levels.get(end - blocks..end)
        .is_some_and(|last| last.iter().all(|&v| -0.5 * f32::from(v) < a.lufs - 3.0)) {
        return false;
    }
    m.in_delay_ms -= advance;
    m.in_fade_start_ms -= advance;
    m.in_fade_end_ms -= advance;
    window.start_ms -= advance;
    window.end_ms -= advance;
    true
}

/// Pull back the old snare first and carry just the room through the guitar or keys.
/// Lift a quiet riff only by the measured rise. The new downbeat stays at its own level.
fn clear_fill(m: &mut TransitionPlan, b: &TrackAnalysis, hit: f64, fill: f64, bar: f64) {
    let before = |bars: f64| (hit - fill - bars * bar).max(0.0).round() as i64;
    m.low_pass = Some(Sweep { start_ms: before(2.0), end_ms: before(0.5), from_hz: SWEEP_FROM_HZ, to_hz: 1_600.0 });
    let send = Window { start_ms: before(1.5), end_ms: before(0.75) };
    let decay_s = (1.5 * bar / 1000.0).clamp(2.0, 5.0) as f32;
    m.reverb = Some(Reverb { send, decay_s, wet_db: ROOM_WET_DB, phrase_db: None, landing_db: None, freeze_ms: 0, fill_break: false, low_cut_hz: REVERB_LOW_CUT_HZ });
    if let Some(rise) = bridge::pickup_rise(b, m.in_start_ms, m.in_start_ms + hit.round() as i64).filter(|&db| db > 0.0) {
        let window = Window { start_ms: before(0.0), end_ms: (hit - fill / 4.0).round() as i64 };
        m.fader_ride = Some(FaderRide { outgoing: false, approach: None, window, db: rise.min(4.0) });
    }
}

/// What a landing is worth: on a hit, and more for each second of the opening under the old song; on a song that is loud
/// from its start; on one that is not. And the old song going on by itself over it.
const SEGUE_HIT_WORTH: f64 = 3.0;
const UNDER_WORTH: f64 = 0.03;
const SEGUE_WORTH: f64 = 2.6;
const SEGUE_SOFT_WORTH: f64 = 1.4;
const RIDES_WORTH: f64 = 0.6;
/// How long an ending without drums goes on over the next song, ms, and in a key far from it; the shortest worth it; and how
/// thin it gets.
const RIDES_MS: f64 = 8_000.0;
const RIDES_FAR_MS: f64 = 4_000.0;
const RIDES_LEAST_MS: f64 = 2_500.0;
const RIDES_HP_HZ: f32 = 300.0;
/// The room a song that drums on is left in: how many of its last beats, how loud, and how long it rings, ms.
const ROOM_BEATS: f64 = 4.0;
const ROOM_WET_DB: f32 = 0.0;
const ROOM_DECAY_S: f32 = 9.0;
const ROOM_MS: f64 = 5_500.0;
/// The most of an opening under the old song, ms, and how far under its song a bar of it can still be heard there, dB.
const UNDER_MAX_MS: f64 = 16_000.0;
const UNDER_BEAT_MS: f64 = 9_500.0;
const UNDER_FADE_MS: f64 = 7_000.0;
const UNDER_DB: f32 = -18.0;
/// The most left out of an opening without drums, whatever is in it, ms: sixteen slow bars.
pub(super) const DRUMLESS_MS: f64 = 40_000.0;

pub(super) fn vocal_tail(a: &TrackAnalysis, at: f64, bar: f64) -> bool {
    let Some(tail) = &a.tail else { return false };
    let line = tail.part(ear::VOICE);
    let first = a.duration_ms - line.len() as i64 * Edge::LEVEL_MS;
    let index = |t: f64| (((t - first as f64) / Edge::LEVEL_MS as f64).max(0.0) as usize).min(line.len());
    let sings = |from, to| line[index(from)..index(to)].iter().filter(|&&v| -0.5 * f32::from(v) > a.lufs - 16.0).take(2).count() == 2;
    sings(at - bar, at) && sings(at + 0.25 * bar, at + 2.0 * bar)
}

/// When the last fill gives way to a sustained instrumental coda. A chord can still
/// register a pulse in the bar profile long after the last measured drum hit.
pub(super) fn drums_end(a: &TrackAnalysis) -> Option<i64> {
    let drums = a.tail.as_ref()?.part(ear::DRUMS);
    let quiet = drums.iter().rev().take_while(|&&l| -0.5 * f32::from(l) < a.lufs - 16.0).count();
    let end = a.duration_ms - quiet as i64 * Edge::LEVEL_MS;
    let bar = bar_ms(a);
    if quiet == drums.len() || ((a.silence_end_ms - end) as f64) < 2.0 * bar || sings_after(a, end as f64)
        || a.outro_beats.iter().any(|b| b.sure && b.at_ms > end + Edge::LEVEL_MS)
    {
        return None;
    }
    drums_on(a, end as f64 - 2.0 * bar, end as f64).then_some(end)
}

/// Whether somebody drums in the old song from `from` to `to`, as [`no_drums`] asks it of the next one.
pub(super) fn drums_on(a: &TrackAnalysis, from: f64, to: f64) -> bool {
    let part = a.tail.as_ref().map_or(&[][..], |t| t.part(super::ear::DRUMS));
    let start = a.duration_ms - part.len() as i64 * Edge::LEVEL_MS;
    let at = |t: f64| ((t - start as f64) / Edge::LEVEL_MS as f64).max(0.0) as usize;
    match part.get(at(from)..at(to).min(part.len())).filter(|x| !x.is_empty()) {
        Some(levels) => levels.iter().filter(|&&l| -0.5 * f32::from(l) > a.lufs - NO_DRUMS_DB).count() as f64 > NO_DRUMS_SHARE * levels.len() as f64,
        None => part.is_empty() && !bar_at(&a.outro_bars, 0.5 * (from + to)).is_some_and(beatless),
    }
}

/// Where the next song's drums come in after bars without any.
fn drums_in(b: &TrackAnalysis) -> Option<f64> {
    let bar = bar_ms(b);
    b.head.as_ref().filter(|h| !h.part(super::ear::DRUMS).is_empty())?;
    let quiet = |from: f64| no_drums(b, from, from + bar);
    let before = |t: f64| mean_over(&b.intro_bars, t - 2.5 * bar, t - 0.5 * bar, |x| x.level_db);
    let loud = |x: &BarProfile| x.level_db >= -HIT_UNDER_DB || x.level_db >= -LEAP_UNDER_DB && before(x.start_ms as f64).is_some_and(|db| x.level_db - db >= HIT_RISE_DB);
    let at = b.intro_bars.iter().filter(|x| kick(x) && loud(x)).map(|x| x.start_ms as f64)
        .find(|&t| t >= 2.0 * bar && quiet(t - 2.0 * bar) && quiet(t - bar) && !quiet(t) && !quiet(t + bar))?;
    Some(if grid_ok(b) { Bars::entering(b, 60_000.0 / b.bpm).near(at) } else { at })
}

/// Whether nobody drums in the opening from `from` to `to`: by its drums where they were listened to, else by its beat. A
/// hit or two are no beat.
pub(super) fn no_drums(b: &TrackAnalysis, from: f64, to: f64) -> bool {
    let at = |t: f64| (t / Edge::LEVEL_MS as f64).max(0.0) as usize;
    match b.head.as_ref().and_then(|h| h.part(super::ear::DRUMS).get(at(from)..at(to))).filter(|x| !x.is_empty()) {
        Some(levels) => levels.iter().filter(|&&l| -0.5 * f32::from(l) > b.lufs - NO_DRUMS_DB).count() as f64 <= NO_DRUMS_SHARE * levels.len() as f64,
        None => bar_at(&b.intro_bars, 0.5 * (from + to)).is_some_and(beatless),
    }
}

/// Whether the song swells and sinks from `from` to `to`, ms: under another tempo that is heard as a pulse in both.
fn pulses(b: &TrackAnalysis, from: f64, to: f64) -> bool {
    let at = |t: f64| (t / Edge::LEVEL_MS as f64).max(0.0) as usize;
    let Some(head) = &b.head else { return false };
    let Some(levels) = head.levels.get(at(from)..at(to)) else { return false };
    let mut sorted = levels.to_vec();
    sorted.sort_unstable();
    // A rest between picked chords isn't a second bass pulse. Exclude short rests
    // only when the measured opening has virtually no low end.
    if let Some(bass) = head.bass_percent.get(at(from)..at(to)) {
        let played = sorted.partition_point(|&l| -0.5 * f32::from(l) > b.lufs - 24.0);
        if played * 4 >= 3 * levels.len() && bass.iter().filter(|&&v| v < 10).count() * 4 >= 3 * bass.len() {
            sorted.truncate(played);
        }
    }
    let nth = |share: f64| sorted.get((share * sorted.len() as f64) as usize).map_or(0.0, |&l| 0.5 * f64::from(l));
    nth(0.85) - nth(0.15) > PULSES_DB
}

/// How far, dB.
const PULSES_DB: f64 = 7.0;

/// How far under a song's loudness its drums are none, dB, and the share of the time they may be louder.
const NO_DRUMS_DB: f32 = 12.0;
const NO_DRUMS_SHARE: f64 = 0.3;

/// Whether the song can be cued `from` there, with `opening` ms of it left out whatever is in them.
fn cued(b: &TrackAnalysis, from: f64, opening: f64) -> bool {
    let skips = from - b.silence_start_ms as f64;
    skips <= (0.5 * bar_ms(b)).max(opening) || skips <= MAX_SKIP_MS as f64 && !sings_before(b, from.round()) || cues_past(b, from)
}

/// The most of an opening a mix on one beat plays under the outgoing song, ms: a switch in its place leaves out no more.
const BLENDED_MS: f64 = 24_000.0;

/// How long a song that starts loud is next to silent first, ms, up to the beat it comes up on: a breath, a crackle, a chord
/// that swells. None for one that starts at once.
fn comes_up(b: &TrackAnalysis, from: f64) -> Option<f64> {
    let levels = &b.head.as_ref()?.levels;
    let up = |i: usize| levels.get(i).is_some_and(|&l| -0.5 * f32::from(l) >= b.lufs - UP_DB);
    let first = (from / Edge::LEVEL_MS as f64).round() as usize;
    let at = (first..first + (COMES_UP_MS.1 / Edge::LEVEL_MS as f64) as usize).find(|&i| up(i) && (up(i + 1) || up(i + 2)))? as f64 * Edge::LEVEL_MS as f64;
    let beat = b.intro_beats.iter().map(|x| x.at_ms as f64).filter(|t| (t - at).abs() <= Edge::LEVEL_MS as f64).min_by(|x, y| (x - at).abs().total_cmp(&(y - at).abs()));
    let quiet = beat.unwrap_or(at) - from;
    (quiet >= COMES_UP_MS.0).then_some(quiet)
}

/// How far under its loudness a song may be to have come up, dB, and the shortest and the longest wait for that, ms.
const UP_DB: f32 = 6.0;
const COMES_UP_MS: (f64, f64) = (600.0, 3_600.0);

/// Per second of the quiet opening left out.
const SWITCH_SKIP_COST: f64 = 0.03;

/// Bars the outgoing echo rings on after the exit.
const ECHO_TAIL_BARS: f64 = 2.0;
const ECHO_FEEDBACK: f32 = 0.55;
const ECHO_WET_DB: f32 = -3.0;
const ECHO_LOW_HZ: f32 = 250.0;
const ECHO_HIGH_HZ: f32 = 3_500.0;
const ECHO_DUCK_DB: f32 = -12.0;
const ECHO_HP_FROM_HZ: f32 = 80.0;
const ECHO_HP_TO_HZ: f32 = 1_500.0;

/// Filter out (B11): the incoming music bursts in two bars before a downbeat after the outgoing song's last line (or
/// its last word, where it sings to its end), and the outgoing song plays those bars out under it, thinning through a
/// high-pass rising over them as it falls: its ending heard, filtered away, not cut. The dry move for an ending whose
/// last beat is sung, where an echo would stutter the word; only onto an opening that hits ([`bursts_in`]), and not where
/// the fall itself takes a line away ([`falls_over_line`]).
pub(super) fn filter_out(p: &Pair) -> Option<Move> {
    let (a, b, s) = (p.a, p.b?, p.s);
    let (beat, on_grid) = p.effect_beat()?;
    let bar = bar_beats(a) as f64 * beat;
    let rise = FILTER_OUT_BARS * bar;
    let x = leave(a, p.room.out_dur, beat, beat, 0.0, |x| x - rise >= a.silence_start_ms as f64 && x + beat <= p.room.out_dur as f64 && alive(a, x - rise, x))?;
    // Up to a bar after the exit, within the song, for a loudness match to let go over.
    let dur = rise + bar.min(p.room.out_dur as f64 - x.at);
    let (_, at) = entry(Some(b), p.room.in_dur);
    if !bursts_in(b, at) || dur > p.room.max_len as f64 || (p.room.in_dur as f64) - at < 2.0 * dur {
        return None;
    }
    // The incoming song bursting in on its downbeat, the outgoing one thinning and falling under it to the exit.
    let mut m = handover(TransitionKind::FilterOut, x.at - rise, 0.0, at, dur);
    (m.out_fade_start_ms, m.out_fade_end_ms) = (0, rise.round() as i64);
    (m.in_fade_start_ms, m.in_fade_end_ms) = (0, (0.5 * beat).round() as i64);
    if falls_over_line(&m, a) { return None; }
    m.high_pass = Some(Sweep { start_ms: 0, end_ms: rise.round() as i64, from_hz: FILTER_OUT_FROM_HZ, to_hz: FILTER_OUT_TO_HZ });
    m.in_gain_db = loudness_trim(Some(a), Some(b), s);
    m.reason = format!("filter-out over {FILTER_OUT_BARS} bars{}{}", x.kind.reason(), tail(p.why_not));
    Some(Move { plan: m, worth: FILTER_OUT_WORTH - if on_grid || x.kind == ExitKind::Word { 0.0 } else { OFF_GRID_COST } })
}

/// Whether the old song's singer is still going, by their own measured level, while its fader is under half: a second or
/// more is a line, less can be its last word. The marks can't tell. On a recorded fade they stop at the bar it starts in.
/// Where nobody has listened for the singer they are all there is.
fn falls_over_line(m: &TransitionPlan, a: &TrackAnalysis) -> bool {
    const LINE: usize = (SUNG_LINE_MS / Edge::LEVEL_MS) as usize;
    let Some(sings) = singer(a) else { return false };
    let gains = fader_gains(m, 0.0, 0.0);
    (m.out_fade_start_ms + Edge::LEVEL_MS / 2..m.out_fade_end_ms).step_by(Edge::LEVEL_MS as usize)
        .filter(|&t| gains(t as f64).0 < 0.5)
        .filter(|&t| sings(m.out_start_ms + m.out_heard_ms(t as f64).round() as i64))
        .nth(LINE - 1).is_some()
}

/// The least singing that is a line and not its last word.
const SUNG_LINE_MS: i64 = 1_000;

/// Whether the old song's singer leads at a time of it, ms, by their own measured level. None where nobody has listened.
fn singer(a: &TrackAnalysis) -> Option<impl Fn(i64) -> bool + '_> {
    let tail = a.tail.as_ref().filter(|x| !x.parts.is_empty())?;
    let voice = bridge::Levels::ending(a, tail.part(ear::VOICE));
    Some(move |t| voice.power(t).is_some_and(|p| 10.0 * p.log10() >= f64::from(a.lufs - LEAD_UNDER_DB)))
}

/// How long the line under way as the old fader passes half goes on after that, ms. Two silent blocks are inside a line.
fn line_left(m: &TransitionPlan, sings: impl Fn(i64) -> bool) -> i64 {
    const STEP: i64 = Edge::LEVEL_MS;
    let gains = fader_gains(m, 0.0, 0.0);
    let Some(half) = (m.out_fade_start_ms..=m.out_fade_end_ms).step_by(20).find(|&t| gains(t as f64).0 < 0.5) else { return 0 };
    let from = m.out_start_ms + m.out_heard_ms(half as f64).round() as i64;
    if !sings(from) && !(sings(from - STEP) && sings(from + STEP)) { return 0; }
    let mut end = from;
    while (1..=3).any(|n| sings(end + n * STEP)) { end += STEP; }
    end - from
}

/// The marks can end bars before the singer does. A rise that would let go in the middle of a line is made a bar or two
/// later, once the line is over, with a bar of the old song still to come. The next song keeps its part and its faders.
/// Where the finished mix would then sink further, a cut would only be traded for a hole, so it stays.
fn wait_for_line(m: &mut TransitionPlan, p: &Pair, b: &TrackAnalysis, bar: f64) {
    let a = p.a;
    // Timed words already say where the line ends.
    let Some(sings) = singer(a).filter(|_| a.vocals.is_empty()) else { return };
    if line_left(m, &sings) < SUNG_LINE_MS { return; }
    let sinks = |m: &TransitionPlan| {
        let mut done = m.clone();
        finish_move(&mut done, Some(a), Some(b), p.room, p.s);
        bridge::sag(&done, a, b).unwrap_or(0.0).max(SAG_FREE)
    };
    let (sank, end) = (sinks(m), Ending::of(a, p.room.out_dur).music_end);
    for n in 1..=SUNG_INTO_EXIT_BARS as i64 {
        let mut later = m.clone();
        later.out_start_ms += (n as f64 * bar).round() as i64;
        let cross = (later.out_start_ms + later.out_fade_start_ms) as f64;
        if (later.out_start_ms + later.out_fade_end_ms) as f64 + bar > end || !alive(a, cross - bar / 4.0, cross) { return; }
        if line_left(&later, &sings) < SUNG_LINE_MS && sinks(&later) <= sank {
            later.reason.push_str(", once the line is over");
            *m = later;
            return;
        }
    }
}

const FILTER_OUT_BARS: f64 = 2.0;
const FILTER_OUT_FROM_HZ: f32 = 30.0;
const FILTER_OUT_TO_HZ: f32 = 1_200.0;

/// A high-pass this low has opened.
const OPEN_HP_HZ: f32 = 20.0;

/// Melt, the short blend's filter ride (automix-software.md B6, softened): over the outgoing song's last bars it darkens
/// slowly through a low-pass while the incoming song comes up thin through a high-pass that opens, the lows changing
/// hands over a bar in the middle, so two grooves at different tempos overlap only in bands that do not crowd each
/// other, and nothing moves quickly. Not over two voices.
pub(super) fn melt(p: &Pair) -> Option<Move> {
    let (a, b, s) = (p.a, p.b?, p.s);
    let (beat, on_grid) = p.effect_beat()?;
    let len = (MELT_BEATS * beat).min(MELT_MAX_MS).min(p.room.max_len as f64);
    let x = exits(a, p.room.out_dur, beat, 0.0, 0.0).find(|x| alive(a, x.at - len, x.at))?;
    let (music, _) = entry(Some(b), p.room.in_dur);
    if len < MELT_MIN_MS || (p.room.in_dur as f64) - music < 2.0 * len {
        return None;
    }
    // The outgoing singing done before its low-pass closes far, the incoming one not yet started.
    let start = x.at - len;
    if start < a.silence_start_ms as f64 || vocal_release(a) as f64 > start + MELT_SUNG_SHARE * len || sings_before(b, music + 0.5 * len) {
        return None;
    }
    let mut m = blank(TransitionKind::FilterRide, start.round() as i64, music.round() as i64, len.round() as i64, String::new());
    let ms = |f: f64| (f * len).round() as i64;
    m.in_high_pass = Some(Sweep { start_ms: 0, end_ms: ms(0.6), from_hz: MELT_IN_HZ, to_hz: OPEN_HP_HZ });
    m.low_pass = Some(Sweep { start_ms: ms(0.25), end_ms: ms(1.0), from_hz: SWEEP_FROM_HZ, to_hz: MELT_OUT_HZ });
    if s.bass_swap {
        let bar = bar_beats(a) as f64 * beat;
        let swap = (0.5 * len - 0.5 * bar).max(0.0);
        m.bass_swap = Some(BassSwap { at_ms: swap.round() as i64, len_ms: bar.min(len - swap).round() as i64, cut_hz: BASS_CUT_HZ });
    }
    (m.out_fade_start_ms, m.out_fade_end_ms) = (ms(0.3), ms(1.0));
    (m.in_fade_start_ms, m.in_fade_end_ms) = (0, ms(0.6));
    m.in_gain_db = loudness_trim(Some(a), Some(b), s);
    bridge::lead_melt(&mut m, a, b, p.room);
    m.reason = format!("melt over {:.0} s{}", m.duration_ms as f64 / 1000.0, tail(p.why_not));
    Some(Move { plan: m, worth: MELT_WORTH - if on_grid { 0.0 } else { OFF_GRID_COST } })
}

const MELT_BEATS: f64 = 16.0;
const MELT_MAX_MS: f64 = 10_000.0;
const MELT_MIN_MS: f64 = 5_000.0;
/// The share of a melt the outgoing song may still sing over.
const MELT_SUNG_SHARE: f64 = 0.3;
const MELT_IN_HZ: f32 = 600.0;
const MELT_OUT_HZ: f32 = 800.0;

/// A short blend handover crosses around a downbeat after the last line, or,
/// where the singing runs to the song's stop or end, at its last word.
struct Crossing {
    at: f64,
    fall: f64,
    kind: ExitKind,
    /// What placing it costs: a downbeat off a trusted grid may be wrong; a last word is wherever it falls.
    cost: f64,
}

fn crossing(a: &TrackAnalysis, out_dur: i64, beat: f64, on_grid: bool) -> Option<Crossing> {
    let x = leave(a, out_dur, beat, beat, 2.0 * beat, |_| true)?;
    let at = if x.kind == ExitKind::Word { x.at } else { x.at - beat };
    let mut fall = 2.0 * beat;
    let line = through_line(a) as f64;
    if line > at + fall {
        // At the file's end last_word leaves three beats. Use the
        // third for the release instead of cutting the send early.
        // A timed word still gets the full hold of a plain fade.
        if x.kind != ExitKind::Word || !a.vocals.is_empty() || line > at + 3.0 * beat || line > out_dur as f64 {
            return None;
        }
        fall = (3.0 * beat).min(out_dur as f64 - at);
    }
    let cost = if x.kind == ExitKind::Word || on_grid { 0.0 } else { OFF_GRID_COST };
    Some(Crossing { at, fall, kind: x.kind, cost })
}

/// Where a crossing off the last word starts, where the singing runs to the song's stop or end: just after it, or,
/// where the song ends too soon after it for a tail, up to a bar before (its last line thrown into the reverb). The
/// word still loud (not a sung fade-out), and at most the cap of music after it.
fn last_word(a: &TrackAnalysis, out_dur: i64, beat: f64) -> Option<f64> {
    let v = a.vocal_end_ms as f64;
    // The detector sometimes hears the attack of a final held note.
    // Where a stop follows in the same bar let the note resolve there.
    let release = if a.stop_ms > a.vocal_end_ms && a.stop_ms as f64 <= v + bar_ms(a) { vocal_release(a) as f64 } else { v };
    let cross = release.min(out_dur as f64 - 3.0 * beat);
    let heard = bar_at(&a.outro_bars, v - beat).is_some_and(|b| b.level_db >= EFFECT_SOURCE_DB);
    let fits = v - cross <= bar_beats(a) as f64 * beat && Ending::of(a, out_dur).skipped(cross + 2.0 * beat) <= MAX_SKIP_MS as f64;
    (a.vocal_end_ms > a.silence_start_ms && heard && fits).then_some(cross)
}

/// Which of the short blend's crossings suits a pair: into an opening on a kick, the next song rises from below; into a softer
/// one, the outgoing song glows into a reverb whose tail is heard over it.
#[derive(Clone, Copy, PartialEq)]
enum Suits {
    Rise,
    Glow,
}

fn suits(b: &TrackAnalysis, at: f64) -> Suits {
    let opens_on_kick = mean_over(&b.intro_bars, at - 0.5 * bar_ms(b), at + 2.0 * bar_ms(b), |x| if kick(x) { 1.0 } else { 0.0 }).is_some_and(|k| k >= 0.5);
    if opens_on_kick { Suits::Rise } else { Suits::Glow }
}

/// What one of the short blend's crossings is worth for a pair, `fit` the one that suits it.
fn crossing_worth(fit: bool, x: &Crossing) -> f64 {
    CROSSING_WORTH + if fit { SUITS_WORTH } else { 0.0 } - x.cost
}

/// A transition centred on the crossing `x`: the outgoing song falls over its two beats as the incoming one, coming in
/// at `at`, rises over them, equal-power, with a tail after them within the outgoing song and as much before, so a
/// loudness match glides through evenly. Also what an effect takes in: the last word, or the groove's last beat, and
/// the fall. None where it does not fit.
fn centred(p: &Pair, x: &Crossing, beat: f64, at: f64) -> Option<(TransitionPlan, Window)> {
    let a = p.a;
    let middle = x.at + beat;
    let ring = CROSSING_TAIL_MS.max(bar_beats(a) as f64 * beat).min(p.room.out_dur as f64 - middle);
    let (start, dur) = (middle - ring, 2.0 * ring);
    if ring < 2.0 * beat || dur > p.room.max_len as f64 || (p.room.in_dur as f64) - at < 2.0 * dur || start < a.silence_start_ms as f64 {
        return None;
    }
    let ms = |t: f64| (t - start).round() as i64;
    let mut m = handover(TransitionKind::ReverbWash, start, x.at - start, at, dur);
    let end = ms(x.at + x.fall).min(p.room.out_dur - m.out_start_ms);
    (m.out_fade_start_ms, m.out_fade_end_ms) = (ms(x.at), end);
    (m.in_fade_start_ms, m.in_fade_end_ms) = (ms(x.at), end);
    m.in_gain_db = loudness_trim(Some(a), p.b, p.s);
    let sent = if x.kind == ExitKind::Word { 2.0 * beat } else { beat };
    Some((m, Window { start_ms: ms(x.at - sent), end_ms: end }))
}

/// The tail heard after a centred crossing.
const CROSSING_TAIL_MS: f64 = 4_000.0;

/// Afterglow, the short blend's dissolve (B13, softened): a centred crossing whose outgoing song falls into a long, soft reverb
/// that washes on over the incoming one: the grooves overlap only as one falls and the other comes up. Off a last
/// word, the word rings into the reverb.
pub(super) fn afterglow(p: &Pair) -> Option<Move> {
    let (a, b) = (p.a, p.b?);
    let (beat, on_grid) = p.effect_beat()?;
    let x = crossing(a, p.room.out_dur, beat, on_grid)?;
    let (_, at) = entry(Some(b), p.room.in_dur);
    let (mut m, send) = centred(p, &x, beat, at)?;
    // If the drums leave a reply exposed, let the reverb catch the
    // pickup beat alone and cross the two voices on the downbeat.
    if x.kind != ExitKind::Word && vocal_release(a) as f64 > x.at && sings_before(b, at + 2.0 * beat) {
        let downbeat = m.in_delay_ms + beat.round() as i64;
        m.out_fade_start_ms = downbeat;
        m.in_delay_ms = downbeat;
        m.in_fade_start_ms = downbeat;
    }
    m.reverb = Some(glow_room(send, Some(b), m.in_start_ms));
    ring_room(&mut m, p.room);
    m.reason = format!("afterglow into the next song{}{}", x.kind.reason(), tail(p.why_not));
    Some(Move { plan: m, worth: crossing_worth(suits(b, at) == Suits::Glow, &x) })
}

/// Keep both clocks fixed. Open the pickup sooner if the outgoing
/// recording is already fading, and let the room cover a later pause.
pub(super) fn carry_break(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, s: &AutoMixSettings) {
    if !s.filter_effects || m.echo.is_some() || m.brake.is_some() || m.duration_ms < 1500 {
        return;
    }
    if a.outro_bars.is_empty() || b.intro_bars.is_empty() {
        return;
    }
    // A steady ending can carry a softer groove on its own. Leave the
    // room off unless a bar leaves that level or the pickup is very low.
    let first = m.out_start_ms as f64;
    let last = first + m.out_held_ms();
    let ending = first - bar_ms(a)..=last;
    let uneven = a.outro_bars.iter().any(|b| ending.contains(&(b.start_ms as f64)) && b.level_db.abs() >= 1.5);
    let entry = m.in_start_ms..=m.in_start_ms + m.in_song_ms(m.duration_ms as f64) as i64;
    let quiet = |db| b.intro_bars.iter().any(|b| entry.contains(&b.start_ms) && b.level_db <= db);
    if m.kind.beat_matched() && !quiet(LOUD_DB) {
        return carry_stop(m, a, b);
    }
    if !uneven && !quiet(EFFECT_SOURCE_DB) {
        return;
    }
    if let Some(r) = &mut m.reverb {
        r.fill_break = true;
        return;
    }
    // Advance the fader, filter and bass together. Keep the planned
    // separation if both songs have a line to deliver.
    // A soft bar on the way up isn't a fade. Keep the old bass until
    // the planned swap if the opening is even softer than the ending.
    let weak = bar_at(&a.outro_bars, first).is_some_and(|x| {
        let until = first + m.out_song_ms(m.in_fade_end_ms as f64);
        let returns = a.outro_bars.iter().any(|bar| (first..until).contains(&(bar.start_ms as f64))
            && bar.level_db >= LOUD_DB && bar.level_db >= x.level_db + 3.0);
        let pickup = bar_at(&b.intro_bars, m.in_start_ms as f64).or_else(|| b.intro_bars.first());
        x.level_db < LOUD_DB && !returns && pickup.is_none_or(|bar| bar.level_db >= x.level_db - 3.0)
    });
    let flexible = matches!(m.kind, TransitionKind::FilterRide | TransitionKind::MixRampFade);
    // A much louder opening needs the full glide into its own level.
    let louder = m.in_gain_db < -6.0;
    if weak && flexible && !louder && m.in_fade_end_ms > m.in_fade_start_ms && (!sings_after(a, first) || b.vocal_end_ms == 0) {
        let span = (bar_ms(a) * 0.75) as i64;
        m.in_fade_end_ms = m.in_fade_end_ms.min(m.in_fade_start_ms + span);
        if let Some(hp) = &mut m.in_high_pass {
            hp.start_ms = m.in_fade_start_ms;
            hp.end_ms = m.in_fade_end_ms;
        }
        if let Some(swap) = &mut m.bass_swap {
            swap.at_ms = m.in_fade_start_ms;
            swap.len_ms = m.in_fade_end_ms - m.in_fade_start_ms;
        }
        if let Some(d) = &mut m.held_back {
            d.at_ms = d.at_ms.min(m.in_fade_end_ms);
        }
    }
    let send = Window { start_ms: 0, end_ms: m.duration_ms };
    m.reverb = Some(Reverb { send, decay_s: 6.0, wet_db: 0.0, phrase_db: None, landing_db: None, freeze_ms: 0, fill_break: true, low_cut_hz: REVERB_LOW_CUT_HZ });
}

/// A matched beat usually covers the breakdown. Catch only the last
/// full bar if the other deck will still be down when the beat stops.
fn carry_stop(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) {
    let incoming = |t: i64| bar_at(&b.intro_bars, m.in_start_ms as f64 + m.in_sample_ms(t as f64));
    let outgoing = |t: i64| bar_at(&a.outro_bars, m.out_start_ms as f64 + m.out_heard_ms(t as f64));
    let beat = (bar_ms(a) / bar_beats(a) as f64).round().clamp(250.0, 1000.0) as i64;
    let end = m.out_fade_end_ms.min(m.duration_ms);
    let mut t = beat;
    while t < end {
        let before = outgoing(t - beat);
        let falls = before.zip(outgoing(t)).is_some_and(|(x, y)| x.level_db - y.level_db >= 6.0);
        let closing = t + beat >= end;
        if falls || closing {
            let quiet = incoming(t).into_iter().chain(incoming(t + beat)).any(|x| x.level_db <= -6.0);
            let behind = t < m.in_fade_start_ms + (m.in_fade_end_ms - m.in_fade_start_ms) / 2;
            if (quiet || behind) && before.is_some_and(|x| x.level_db >= EFFECT_SOURCE_DB) {
                let send = Window { start_ms: (t - bar_beats(a) * beat).max(0), end_ms: (t + beat).min(end) };
                m.reverb = Some(Reverb { send, decay_s: 12.0, wet_db: -3.0, phrase_db: None, landing_db: None, freeze_ms: 0, fill_break: true, low_cut_hz: REVERB_LOW_CUT_HZ });
                return;
            }
        }
        t += beat;
    }
}

/// A spacious entrance has room for a long wash. Over a new lead or
/// a strong pulse, let it decay within about one bar of the new song.
fn glow_room(send: Window, b: Option<&TrackAnalysis>, start: i64) -> Reverb {
    let busy = b.filter(|b| sings_before(b, start as f64 + bar_ms(b)) || suits(b, start as f64) == Suits::Rise);
    let (decay_s, wet_db) = busy.map_or((4.5, -8.0), |b| ((bar_ms(b) as f32 * 0.001).clamp(1.4, 2.8), -10.0));
    Reverb { send, decay_s, wet_db, phrase_db: None, landing_db: None, freeze_ms: 0, fill_break: false, low_cut_hz: REVERB_LOW_CUT_HZ }
}

/// Rise, the short blend's way under a last line: the incoming song comes up from below, low-passed, while the outgoing song
/// sings on; the lows change hands over a bar at the middle, and at the crossing the outgoing song falls over two
/// beats as the incoming one opens out. Never into an opening that sings, nor out of a line ([`wait_for_line`]).
pub(super) fn rise(p: &Pair) -> Option<Move> {
    let (a, b, s) = (p.a, p.b?, p.s);
    let (beat, on_grid) = p.effect_beat()?;
    let bar = bar_beats(a) as f64 * beat;
    let x = crossing(a, p.room.out_dur, beat, on_grid)?;
    let (music, at) = entry(Some(b), p.room.in_dur);
    let len = (RISE_BEATS * beat).min(RISE_MAX_MS).min(p.room.max_len as f64 - x.fall);
    let (start, dur) = (x.at - len, len + x.fall);
    if len < RISE_MIN_MS || start < a.silence_start_ms as f64 || sings_before(b, music + dur) || (p.room.in_dur as f64) - music < 2.0 * dur {
        return None;
    }
    let mut m = blank(TransitionKind::FilterRide, start.round() as i64, music.round() as i64, dur.round() as i64, String::new());
    let ms = |t: f64| t.round() as i64;
    m.in_low_pass = Some(Sweep { start_ms: 0, end_ms: ms(dur), from_hz: RISE_IN_HZ, to_hz: SWEEP_FROM_HZ });
    if s.bass_swap {
        let swap = 0.5 * len - 0.5 * bar;
        m.bass_swap = Some(BassSwap { at_ms: ms(swap.max(0.0)), len_ms: ms(bar.min(len)), cut_hz: BASS_CUT_HZ });
    }
    (m.in_fade_start_ms, m.in_fade_end_ms) = (0, ms(0.75 * len));
    (m.out_fade_start_ms, m.out_fade_end_ms) = (ms(len), ms(dur));
    m.in_gain_db = loudness_trim(Some(a), Some(b), s);
    m.reason = format!("rise over {:.0} s{}{}", dur / 1000.0, x.kind.reason(), tail(p.why_not));
    // Off a last word there is nothing to wait for.
    if pickup::under_note(&mut m, p, b, ms(beat)).is_none() && x.kind != ExitKind::Word { wait_for_line(&mut m, p, b, bar); }
    Some(Move { plan: m, worth: crossing_worth(suits(b, at) == Suits::Rise, &x) })
}

/// A rise's length before its crossing: 16 beats, within 5 to 10 s.
const RISE_BEATS: f64 = 16.0;
const RISE_MAX_MS: f64 = 10_000.0;
const RISE_MIN_MS: f64 = 5_000.0;
/// Where the incoming low-pass starts opening from: its bass and kick, under the outgoing voice.
const RISE_IN_HZ: f32 = 250.0;

/// Reverb wash (B13): the outgoing song swells into a reverb on its last bar and falls on a downbeat after its last
/// line, the tail ringing on while a calmer incoming song (an energy drop, or a beatless opening) swells in under it.
pub(super) fn reverb_wash(p: &Pair) -> Option<Move> {
    let (a, b, s) = (p.a, p.b?, p.s);
    let (beat, _) = p.effect_beat()?;
    let bar = bar_beats(a) as f64 * beat;
    let land = bar + beat;
    let dur = (land + REVERB_IN_BARS * bar).max(bar + REVERB_DECAY_S as f64 * 1000.0);
    let x = exits(a, p.room.out_dur, beat, 2.0 * beat, beat).find(|x| x.at - bar + dur <= p.room.out_dur as f64)?;
    let (_, at) = entry(Some(b), p.room.in_dur);
    let calmer = entry_gap(a, Some(b), x.at, beat, at).is_some_and(|g| g <= -DROP_DB) || beatless_head(b).is_some();
    if !calmer || dur > p.room.max_len as f64 || (p.room.in_dur as f64) - at < 2.0 * dur {
        return None;
    }
    // At a cold stop the outgoing fade has no second half. Let an exposed
    // singer enter on the stop instead of waiting a beat over the empty room.
    let stop = s.style == MixStyle::Dj && a.stop_ms > 0 && (a.stop_ms as f64 - x.at).abs() < 0.5 * beat
        && !sings_after(a, x.at - beat) && sings_before(b, at + beat);
    let land = if stop { bar } else { land };
    let fall = if stop { bar - 0.5 * beat } else { bar };
    let mut m = handover(TransitionKind::ReverbWash, x.at - bar, land, at, dur);
    m.reverb = Some(short_room(Window { start_ms: (bar - 2.0 * beat).round() as i64, end_ms: (bar + 2.0 * beat).round() as i64 }));
    (m.out_fade_start_ms, m.out_fade_end_ms) = (fall.round() as i64, (bar + 2.0 * beat).round() as i64);
    (m.in_fade_start_ms, m.in_fade_end_ms) = (land.round() as i64, (land + REVERB_IN_BARS * bar).round() as i64);
    m.in_gain_db = loudness_trim(Some(a), Some(b), s);
    ring_room(&mut m, p.room);
    m.reason = format!("reverb wash into a calmer song{}", tail(p.why_not));
    pickup::after_note(&mut m, p, b, beat.round() as i64);
    Some(Move { plan: m, worth: REVERB_WORTH })
}

const REVERB_DECAY_S: f32 = 3.5;

fn short_room(send: Window) -> Reverb {
    Reverb { send, decay_s: REVERB_DECAY_S, wet_db: REVERB_WET_DB, phrase_db: None, landing_db: None, freeze_ms: 0, fill_break: false, low_cut_hz: REVERB_LOW_CUT_HZ }
}

/// A reverb's room to ring: the mix runs on at least [`RING_MS_PER_DECAY_S`] a second of its decay past its send's end,
/// the outgoing song gone or not, so it rings on by itself before the mixer fades it over the last half of that; within
/// the longest mix and what the incoming song has. Nothing else moves.
fn ring_room(m: &mut TransitionPlan, room: Room) {
    let Some(r) = m.reverb else { return };
    let has = m.in_delay_ms + ((room.in_dur - m.in_start_ms) as f64 / m.tempo_ratio.max(1e-3)).floor() as i64;
    m.lengthen(ring_end(r).min(room.max_len).min(has));
}

pub(super) fn ring_end(r: Reverb) -> i64 {
    r.send.end_ms + r.freeze_ms + (r.decay_s as f64 * RING_MS_PER_DECAY_S).round() as i64
}

const RING_MS_PER_DECAY_S: f64 = 500.0;
const REVERB_WET_DB: f32 = -3.0;
const REVERB_LOW_CUT_HZ: f32 = 250.0;
const REVERB_IN_BARS: f64 = 2.0;

/// A blend at any tempo where one side has no beat (B3): the incoming song comes up under the outgoing song's
/// beatless ending (a pad coda, a held chord), or its own beatless opening comes up under the outgoing song's last
/// bars, the beatful side gone before the other's beat starts. Long, and never two voices at once.
pub(super) fn beatless_blend(p: &Pair) -> Option<Move> {
    let (a, b, s) = (p.a, p.b?, p.s);
    let Room { out_dur, in_dur, max_len, .. } = p.room;
    let ending = Ending::of(a, out_dur);
    let (music, _) = entry(Some(b), in_dur);
    let max = (max_len as f64).min(BEATLESS_MAX_MS);
    let mut best: Option<(TransitionPlan, f64)> = None;
    // The outgoing song's beatless ending carries it: from its start (or later, to fit) to the end of the music.
    if let Some(from) = beatless_tail(a) {
        let end = ending.music_end;
        let start = from.max(end - max);
        // A pad can be only the dying resonance of the last chord.
        // Bring the pickup in under that chord, before its level falls.
        let earlier = (start - bar_ms(a)).max(end - max);
        let start = match (bar_at(&a.outro_bars, earlier), bar_at(&a.outro_bars, start)) {
            (Some(full), Some(tail)) if tail.level_db < EFFECT_SOURCE_DB && full.level_db - tail.level_db >= DROP_DB && !sings_after(a, earlier) => earlier,
            _ => start,
        };
        let dur = end - start;
        if dur >= BEATLESS_MIN_MS && !sings_before(b, music + 0.5 * dur) && in_dur as f64 - music >= 2.0 * dur {
            let mut m = blank(TransitionKind::BeatlessBlend, start.round() as i64, music.round() as i64, dur.round() as i64, String::new());
            (m.out_fade_start_ms, m.out_fade_end_ms) = ((0.4 * dur).round() as i64, dur.round() as i64);
            (m.in_fade_start_ms, m.in_fade_end_ms) = (0, (0.6 * dur).round() as i64);
            m.reason = format!("blend over its beatless ending, {:.0} s", dur / 1000.0);
            best = Some((m, dur));
        }
    }
    // The incoming song's beatless opening carries it: the outgoing song's last bars over it, gone before its beat.
    if let Some(beat_in) = beatless_head(b) {
        let leave = ending.leave(0.0);
        let dur = (beat_in - music).min(max);
        let start = leave - dur;
        let start = if s.filter_effects {
            bridge::last_note(a, b, start.round() as i64, music.round() as i64)
                .filter(|&t| ending.skipped(t as f64 + dur) <= MAX_SKIP_MS as f64)
                .map_or(start, |t| t as f64)
        } else {
            start
        };
        // A free-time opening under a voice sounds off its beat: the outgoing song done singing early in the blend.
        let clear = !sings_after(a, start + BEATLESS_SUNG_SHARE * dur);
        if dur >= BEATLESS_MIN_MS && start >= a.silence_start_ms as f64 && clear && best.as_ref().is_none_or(|(_, d)| dur > *d) {
            let mut m = blank(TransitionKind::BeatlessBlend, start.round() as i64, music.round() as i64, dur.round() as i64, String::new());
            (m.out_fade_start_ms, m.out_fade_end_ms) = ((0.2 * dur).round() as i64, dur.round() as i64);
            (m.in_fade_start_ms, m.in_fade_end_ms) = (0, (0.7 * dur).round() as i64);
            m.reason = format!("blend over its beatless opening, {:.0} s", dur / 1000.0);
            best = Some((m, dur));
        }
    }
    let (mut m, dur) = best?;
    if ending.skipped(m.out_start_ms as f64 + dur) > MAX_SKIP_MS as f64 {
        return None;
    }
    m.in_gain_db = loudness_trim(Some(a), Some(b), s);
    hand_over_bass_in_fade(&mut m, s);
    m.reason += &tail(p.why_not);
    Some(Move { worth: BEATLESS_WORTH + BEATLESS_LENGTH_WORTH * dur / 1000.0, plan: m })
}

/// The share of a blend over a beatless opening the outgoing song may still sing over, while the opening is faint.
const BEATLESS_SUNG_SHARE: f64 = 0.25;

/// The shortest beatless overlap worth it.
const BEATLESS_MIN_MS: f64 = 6_000.0;

pub(super) fn lead_voice(bars: &[BarProfile], at: f64) -> bool {
    // On a sparse ending the singer can carry a bar without the band.
    bar_at(bars, at).is_some_and(|x| {
        (x.voice >= 0.5 && x.level_db >= EFFECT_SOURCE_DB) || (x.voice >= 0.75 && x.level_db >= -18.0)
    })
}

/// A short word can leave most of its bar empty. Use the measured bar only on
/// the deck where no independent phrase timings are available.
pub(super) fn lead_at(song: &TrackAnalysis, bars: &[BarProfile], at: f64) -> bool {
    if song.vocals.is_empty() {
        return lead_voice(bars, at);
    }
    let i = song.vocals.partition_point(|s| s.end_ms as f64 <= at);
    song.vocals.get(i).is_some_and(|s| s.start_ms as f64 <= at)
}

/// Seconds of `m` two grooves are heard together unlocked: both songs in a bar with a beat (not [`beatless`]), each
/// audible on its fader and within [`GROOVE_NEAR_DB`] of the other. A long blend sets one drummer against another for
/// that long; a blend with a beatless side, a quiet head under a full band or a quick crossing does not. None of a
/// beat-matched mix or a loop ramp, locked by their making. Faders only: a filter thins one side, its beat still
/// heard. The loudness match is left out: it brings the two songs to one loudness, which is where their bars' levels
/// are compared already, so the same pair counts the same with it on or off. While the incoming drums are held
/// ([`HeldBack`]) its beat is [`DRUMS_HELD_BEAT_DB`] down, and counts where it is still near the outgoing one.
pub(super) fn grooves_together(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> f64 {
    if m.kind.beat_matched() || m.kind == TransitionKind::LoopRamp {
        return 0.0;
    }
    let gains = fader_gains(m, 0.0, 0.0);
    let groove = |bars: &[BarProfile], at: f64, gain: f64| {
        let heard = |x: &BarProfile| x.level_db as f64 + 20.0 * gain.max(1e-6).log10();
        bar_at(bars, at).filter(|x| x.pulse > BEATLESS_PULSE).map(heard).filter(|&db| db >= AUDIBLE_DB as f64)
    };
    let end = m.out_heard_until_ms().min(m.duration_ms as f64);
    let mut t = m.in_heard_ms() as f64;
    let mut both = 0.0;
    while t < end {
        let step = (end - t).min(GROOVE_STEP_MS);
        let mid = t + 0.5 * step;
        let (out, inc) = gains(mid);
        let old = groove(&a.outro_bars, m.out_start_ms as f64 + m.out_heard_ms(mid), out);
        let new = groove(&b.intro_bars, m.in_start_ms as f64 + m.in_sample_ms(mid), inc);
        if old.zip(new).is_some_and(|(old, new)| (old - new).abs() <= GROOVE_NEAR_DB) {
            both += step;
        }
        t += step;
    }
    both / 1000.0
}

const GROOVE_NEAR_DB: f64 = 9.0;
const GROOVE_STEP_MS: f64 = 100.0;

/// Whether somebody sings at `ms` of a song, by its singers' own level there, about as loud as a lead is; None where nobody
/// has listened for them.
fn heard_singing(song: &TrackAnalysis, end: Option<&Edge>, tail: bool, ms: f64) -> Option<bool> {
    sings_over(song, end, tail, ms, LEAD_UNDER_DB)
}

/// The same, less than `db` under the song's loudness.
pub(super) fn sings_over(song: &TrackAnalysis, end: Option<&Edge>, tail: bool, ms: f64, db: f32) -> Option<bool> {
    let voice = end?.part(super::ear::VOICE);
    let from = if tail { (song.duration_ms - voice.len() as i64 * Edge::LEVEL_MS).max(0) } else { 0 };
    let i = (ms - from as f64) / Edge::LEVEL_MS as f64;
    if i < 0.0 || i as usize >= voice.len() {
        return None;
    }
    // A breath between two words is not the end of the line.
    let near = &voice[(i as usize).saturating_sub(1)..(i as usize + 2).min(voice.len())];
    near.iter().min().map(|&l| -0.5 * f32::from(l) >= song.lufs - db)
}

/// How far under its song's loudness a lead still sings, dB.
pub(super) const LEAD_UNDER_DB: f32 = 13.0;

/// Whether the next song's lead sings at `wall` ms of the mix, told as [`both_lead`] tells it.
pub(super) fn next_leads(m: &TransitionPlan, b: &TrackAnalysis, wall: f64) -> bool {
    let y = m.in_start_ms as f64 + m.in_sample_ms(wall);
    heard_singing(b, b.head.as_ref(), false, y).unwrap_or_else(|| lead_at(b, &b.intro_bars, y))
}

/// Whether both songs' leads sing at `wall` ms of the mix.
pub(super) fn both_lead(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, wall: f64) -> bool {
    both_lead_at(a, b, m.out_start_ms as f64 + m.out_heard_ms(wall), m.in_start_ms as f64 + m.in_sample_ms(wall))
}

/// [`both_lead`] at `x` ms of the outgoing song and `y` ms of the incoming one.
fn both_lead_at(a: &TrackAnalysis, b: &TrackAnalysis, x: f64, y: f64) -> bool {
    if let Some((old, new)) = heard_singing(a, a.tail.as_ref(), true, x).zip(heard_singing(b, b.head.as_ref(), false, y)) {
        return old && new;
    }
    // If only one deck has checked words, count the other one's
    // detected pickup or release even in a mostly empty bar.
    let last = a.vocals.is_empty() && !b.vocals.is_empty() && x >= a.vocal_end_ms as f64 - bar_ms(a);
    let first = b.vocals.is_empty() && !a.vocals.is_empty() && y < b.vocal_start_ms as f64 + bar_ms(b);
    sings_after(a, x) && sings_before(b, y) && (last || lead_at(a, &a.outro_bars, x)) && (first || lead_at(b, &b.intro_bars, y))
}

/// Seconds of simultaneous lead parts on the two decks' playback clocks.
pub(super) fn lead_overlap(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> f64 {
    // A transient alone can trigger the pickup detector. Look for
    // voice in the opening bar before treating the whole line as sung.
    let closing = a.vocals.is_empty() && b.vocals.is_empty() && sung_ending(a)
        && b.intro_bars.iter().any(|bar| (bar.start_ms - b.vocal_start_ms).abs() <= bar_ms(b) as i64 && bar.voice > 0.0);
    // A long breakdown can carry a quiet reply after the detector
    // loses the lead. Keep the same margin as a plain fade there.
    let exposed = closing && a.stop_ms == 0 && a.exit_ms > 0 && a.mixramp_end_ms - a.exit_ms > 2 * bar_ms(a) as i64;
    let release = if exposed { vocal_release(a) } else { a.vocal_end_ms };
    let release = m.out_unsung_from_ms.map_or(release, |t| t.min(release));
    if release <= m.out_start_ms || !sings_before(b, m.in_start_ms as f64 + m.in_song_ms(m.duration_ms as f64)) {
        return 0.0;
    }
    let end = m.out_heard_until_ms().min(m.out_fade_end_ms as f64);
    // A singer held back is not heard until then.
    let from = m.held_back.filter(|h| h.part == Part::Voice).map_or(m.in_heard_ms(), |h| h.at_ms) as f64;
    let mut t = from;
    let mut both = 0.0;
    let clocks = m.clocks();
    let resolution = if a.vocals.is_empty() && b.vocals.is_empty() { 125.0 } else { 50.0 };
    while t < end {
        let step = (end - t).min(resolution);
        let mid = t + step * 0.5;
        let x = m.out_start_ms as f64 + clocks.out_heard_ms(mid);
        if m.out_unsung_from_ms.is_none_or(|from| x < from as f64) && both_lead_at(a, b, x, m.in_start_ms as f64 + clocks.in_sample_ms(mid)) {
            both += step;
        }
        t += step;
    }
    // A partial bar on either side of a sung stop rarely reaches
    // 50% coverage. Count the crossing of the two detected lines too.
    if closing {
        let off = m.wall_of_out_heard((release - m.out_start_ms) as f64);
        let on = m.wall_of_in_song((b.vocal_start_ms - m.in_start_ms) as f64).max(m.in_delay_ms as f64);
        // A pickup over the exposed tail can lead the detected
        // downbeat. Keep one incoming beat clear for it.
        let margin = if exposed { bar_ms(b) / bar_beats(b) as f64 } else { 0.0 };
        both = both.max(off.min(end) - (on - margin).max(from));
    }
    both / 1000.0
}

/// An opening sung from the first beat and a closing line to the end. Trade the leads over
/// one beat after the last word, or across the end of the word if the file ends there.
pub(super) fn last_line(p: &Pair) -> Option<Move> {
    let (a, b) = (p.a, p.b?);
    let start = music_start(Some(b), p.room.in_dur);
    let ending = Ending::of(a, p.room.out_dur);
    let end = ending.music_end.round() as i64;
    let beat = beat_of(a)?.0;
    let dur = (beat.round() as i64).clamp(MIN_FADE_MS, 750).min(p.room.max_len);
    if ending.stop.is_some() || ending.gap.is_some() || end - dur < a.silence_start_ms
        || !sings_before(b, (start + dur) as f64) || !sings_after(a, ending.music_end - bar_ms(a))
        || (a.vocals.is_empty() && !lead_voice(&a.outro_bars, a.vocal_end_ms as f64 - beat))
        || (b.vocals.is_empty() && !lead_voice(&b.intro_bars, start as f64 + 0.5 * bar_ms(b)))
    {
        return None;
    }
    let at = a.vocal_end_ms.min(end - dur);
    let mut plan = blank(TransitionKind::MixRampFade, at, start, dur, "one beat off the last line".into());
    plan.in_gain_db = loudness_trim(Some(a), Some(b), p.s);
    Some(Move { plan, worth: LAST_LINE_WORTH })
}

/// A song that stops cold ([`on_its_stop`]) as a move: the radio's and the rock DJ's answer, end to end. It may also
/// glow: from a beat before it, its last hit rings into the afterglow's reverb under the next song, and the song itself
/// falls over the stop's first bar, the reverb carrying it on: a ring held longer breaks off later, a cut under the
/// next song.
pub(super) fn stop(p: &Pair) -> Vec<Move> {
    let Some(dry) = on_its_stop(p.a, p.b, p.room, p.s, p.why_not) else { return Vec::new() };
    let lead = beat_of(p.a).map_or(STOP_LEAD_MS, |(beat, _)| beat);
    let rings = dry.duration_ms as f64 >= super::bar_ms(p.a);
    let ms = |t: f64| t.round() as i64;
    let at = dry.out_start_ms - ms(lead);
    // The beat before the stop and the whole send have to fit too.
    let need = (ms(lead) + dry.duration_ms).max(ms(2.0 * lead));
    let spare = (p.room.max_len - need).min(at - p.a.silence_start_ms);
    let glow = (p.s.filter_effects && spare >= 0).then(|| {
        let mut m = dry.clone();
        m.kind = TransitionKind::ReverbWash;
        let pre = p.b.and_then(|b| bridge::stop_preroll(p.a, b, at, dry.in_start_ms)).unwrap_or(0).min(spare);
        let delay = ms(lead) + pre;
        m.out_start_ms = dry.out_start_ms - delay;
        m.duration_ms = dry.duration_ms + delay;
        m.in_delay_ms = delay;
        (m.out_fade_start_ms, m.out_fade_end_ms) = (delay, (ms(lead + super::bar_ms(p.a)) + pre).min(m.duration_ms));
        (m.in_fade_start_ms, m.in_fade_end_ms) = (delay, delay + dry.in_fade_end_ms);
        m.reverb = Some(glow_room(Window { start_ms: 0, end_ms: ms(2.0 * lead) + pre }, p.b, m.in_start_ms));
        ring_room(&mut m, p.room);
        m.reason = format!("on its stop, its last hit glowing under the next song{}", tail(p.why_not));
        Move { plan: m, worth: if rings { STOP_GLOW_WORTH } else { CUT_STOP_GLOW_WORTH } }
    });
    let worth = if rings { STOP_WORTH } else { CUT_STOP_WORTH };
    // One song ending and the next beginning is no mix.
    let least = |w: f64| if p.s.style == MixStyle::Dj { w.min(HUSHED_WORTH) } else { w };
    let (glow, dry) = (glow.map(|m| Move { worth: least(m.worth), ..m }), Move { plan: dry, worth: least(worth) });
    glow.into_iter().chain([dry]).collect()
}

/// How far before a stop off any musical tempo its glow starts, ms.
const STOP_LEAD_MS: f64 = 500.0;

/// Keep a busy instrumental hook out of a singer's way. The bar still
/// carries its measured lead even when pitch motion ruled out singing.
/// The mixer has one smooth mid cut, so use the longest shared passage.
pub(super) fn clear_lead(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, s: &AutoMixSettings) {
    let incoming = b.vocal_end_ms == 0;
    if !s.filter_effects || incoming == (a.vocal_end_ms == 0) {
        return;
    }
    let from = m.in_heard_ms().max(m.vocal_duck.map_or(0, |d| d.until_ms));
    let to = m.out_fade_end_ms.min(m.out_heard_until_ms() as i64);
    let mut start = from;
    let mut best = Window { start_ms: from, end_ms: from };
    let mut at = from;
    while at < to {
        let next = (at + 50).min(to);
        let t = (at + next) as f64 * 0.5;
        let x = m.out_start_ms as f64 + m.out_heard_ms(t);
        let y = m.in_start_ms as f64 + m.in_sample_ms(t);
        let singing = if incoming { sings_after(a, x) } else { sings_before(b, y) };
        if !singing || !lead_at(a, &a.outro_bars, x) || !lead_at(b, &b.intro_bars, y) {
            start = next;
        } else if next - start > best.end_ms - best.start_ms {
            best = Window { start_ms: start, end_ms: next };
        }
        at = next;
    }
    if best.end_ms - best.start_ms >= 2 * MIN_FADE_MS {
        m.mid_dip = Some(MidDip { window: best, db: MID_DIP_DB, hz: MID_DIP_HZ, outgoing: !incoming, incoming });
    }
}

/// The mids dipped on both decks, where two songs' bodies would crowd each other (the three-band blend's mid cut).
pub(super) fn dip_mids(m: &mut TransitionPlan, s: &AutoMixSettings) {
    // A delayed deck contributes nothing yet. While its voice is ducked,
    // a second cut on both decks would hollow out the solo singer.
    let start_ms = m.in_heard_ms().max(m.vocal_duck.map_or(0, |d| d.until_ms));
    let end_ms = m.out_fade_end_ms;
    if s.filter_effects && end_ms - start_ms >= 2 * MIN_FADE_MS {
        m.mid_dip = Some(MidDip { window: Window { start_ms, end_ms }, db: MID_DIP_DB, hz: MID_DIP_HZ, outgoing: true, incoming: true });
    }
}

const MID_DIP_DB: f32 = -6.0;
const MID_DIP_HZ: f32 = 1_000.0;

/// How fast a playing song's tempo is moved (DJs ride 2 to 3 % a bar), and how fast the next one eases back to its own
/// after the mix: alone and in front, over half a minute, for a song that picks up speed within bars is heard to.
pub(super) const RAMP_PCT_PER_BAR: f64 = 2.0;
pub(super) const EASE_PCT_PER_BEAT: f64 = 0.15;
/// Most times a loop plays: more often, anything in it heard each time (a backing voice the voice measure misses) turns
/// robotic.
pub(super) const MAX_LOOP_PLAYS: f64 = 3.0;
/// A loopable bar is sung less than this share, next to none: any voice in a loop is heard again each time round.
const LOOP_VOICE: f32 = 0.1;
/// Bars before a loop unsung too: a line's held last note or a backing "ooh" trails it by up to a phrase, and the
/// voice curve, which follows a voice moving, misses a held note.
const LOOP_TAIL_BARS: usize = 4;

/// Whether `n` bars of `bars` from `from` loop without a voice: none of them sung, nor the [`LOOP_TAIL_BARS`] before
/// them, where they are profiled.
pub(super) fn unsung(song: &TrackAnalysis, bars: &[BarProfile], from: f64, n: usize, bar: f64) -> bool {
    if song.vocals.iter().any(|s| (s.start_ms as f64) < from + n as f64 * bar && s.end_ms as f64 > from) {
        return false;
    }
    (-(LOOP_TAIL_BARS as i64)..n as i64).all(|k| bar_at(bars, from + (k as f64 + 0.5) * bar).is_none_or(|x| x.voice < LOOP_VOICE))
}

/// Whether `bars` of the outgoing song from `from` loop without a voice ([`unsung`]), each one profiled and `fits`.
pub(super) fn loopable(a: &TrackAnalysis, from: f64, bars: usize, bar: f64, fits: impl Fn(&BarProfile) -> bool) -> bool {
    unsung(a, &a.outro_bars, from, bars, bar) && (0..bars).all(|i| bar_at(&a.outro_bars, from + (i as f64 + 0.5) * bar).is_some_and(&fits))
}

/// How seamlessly `n` bars of `bars` from `from` go round, 0..1, the best of three measured ways: the bar the song
/// plays after them against their first (LoopMaker's criterion), the bar before them against their last
/// (PyMusicLooper's other way round), and, for a texture that does not change from bar to bar (a drum intro before
/// its drop), how alike each of them is to the next. None when none is measured (an end analysed before bars kept
/// their repeats).
pub(super) fn seam(bars: &[BarProfile], from: f64, n: usize, bar: f64) -> Option<f32> {
    // Repeats count the stored bars: read at another tempo octave they would be the wrong ones.
    let spacing = bars.windows(2).find(|w| w[1].start_ms as f64 > from).map(|w| (w[1].start_ms - w[0].start_ms) as f64)?;
    let is = |times: f64| (spacing * times / bar - 1.0).abs() <= SEAM_BAR_SLACK;
    // Counted at half or twice its tempo beside the other song, the same slice is twice or half as many of its own bars.
    let (n, bar) = if is(1.0) {
        (n, bar)
    } else if is(2.0) {
        (2 * n, spacing)
    } else if is(0.5) && n >= 8 {
        (n / 2, spacing)
    } else {
        return None;
    };
    let at = |k: f64| bar_at(bars, from + (k + 0.5) * bar);
    // A short loop also has to match the first bar after it. Longer ones can
    // instead match across the seam or hold one texture through the slice.
    let mut pairs = (0..if n < 4 { n } else { n - 1 }).map(|i| at(i as f64)?.repeat1)
        .chain((0..if n >= 8 { 4 } else { 0 }).map(|i| at(i as f64)?.repeat4));
    let steady = pairs.next().flatten().and_then(|first| pairs.try_fold(first, |low, next| Some(low.min(next?))));
    if n < 4 {
        return steady;
    }
    let repeat = |x: &BarProfile| if n >= 8 { x.repeat8 } else { x.repeat4 };
    let after = at(0.0).and_then(repeat);
    let before = at(-1.0).and_then(repeat);
    [after, before, steady].into_iter().flatten().reduce(f32::max)
}

/// The stored bars may differ from the planner's by this share before their repeats are not read.
const SEAM_BAR_SLACK: f64 = 0.1;

/// Whether `n` bars from `from` go round seamlessly enough to loop: [`seam`] at [`SEAM_MIN`] (unmeasured, as before
/// bars were measured for it, taken to), at a [`steady`] level.
pub(super) fn seamless(bars: &[BarProfile], from: f64, n: usize, bar: f64) -> bool {
    seam(bars, from, n, bar).is_some_and(|s| s >= SEAM_MIN) && steady(bars, from, n, bar)
}

/// A loop's seam at least this alike ([`seam`]); a typical one (with no seam measured, taken to be it); and what each
/// point of it off the typical is worth to a window, so a more seamless loop gains on the alternatives and a less
/// seamless one loses. Set on the lab's songs and listening: their loopable slices' seams have a median of 0.81;
/// under 0.8 a loop is heard to jump at the join (0.76), and lower the music moves on there (0.2, 0.6 to 0.67).
pub(super) const SEAM_MIN: f32 = 0.8;
pub(super) const SEAM_TYPICAL: f32 = 0.81;
pub(super) const SEAM_WORTH: f64 = 2.0;

/// Whether `n` bars from `from` keep within [`loudness::STEADY_DB`] of one another, and the last within
/// [`LOOP_WRAP_DB`] of the first: a slice of a fade-out or a build jumps back each time round. Taken to where they
/// are not all profiled.
fn steady(bars: &[BarProfile], from: f64, n: usize, bar: f64) -> bool {
    let Some(levels) = (0..n).map(|i| bar_at(bars, from + (i as f64 + 0.5) * bar).map(|x| x.level_db)).collect::<Option<Vec<f32>>>() else { return true };
    let (lo, hi) = levels.iter().fold((f32::MAX, f32::MIN), |(lo, hi), &l| (lo.min(l), hi.max(l)));
    f64::from(hi - lo) <= crate::automix::loudness::STEADY_DB && levels.last().zip(levels.first()).is_none_or(|(l, f)| (l - f).abs() <= LOOP_WRAP_DB)
}

/// The most a loop's last bar may differ in level from its first, dB.
const LOOP_WRAP_DB: f32 = 1.5;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wordless_hook_can_finish_before_the_first_strum() {
        let n = Edge::LEVELS;
        let mut tail = Edge { parts: vec![180; 4 * n], ..Edge::default() };
        tail.parts[..n].fill(32);
        tail.parts[3 * n + 240..3 * n + 253].fill(38);
        let mut a = TrackAnalysis {
            duration_ms: 60_000, silence_end_ms: 59_000, bpm: 120.0, lufs: -14.0, exit_ms: 48_000, tail: Some(tail),
            outro_beats: [50_000, 52_000].map(|at_ms| crate::types::Beat { at_ms, downbeat: true, sure: true }).to_vec(),
            ..Default::default()
        };
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 12_000, slows: None, loose: false, line: None, over: None };
        let mut m = blank(TransitionKind::MixRampFade, 47_800, 100, 7_000, String::new());
        m.in_fade_end_ms = 200;
        m.low_pass = Some(low_pass(200, 4_000, 1_600.0));
        let original = m.clone();
        finish_hum(&mut m, &a, room);
        assert_eq!(m.out_start_ms + m.in_delay_ms + 200, 52_500);
        assert_eq!(m.duration_ms - m.in_delay_ms, original.duration_ms);
        assert!(m.reverb.unwrap().send.end_ms < m.in_fade_end_ms);
        let unchanged = |a: &TrackAnalysis, room| {
            let mut short = original.clone();
            finish_hum(&mut short, a, room);
            assert!(short.sounds_same(&original));
        };
        unchanged(&a, Room { max_len: 8_000, ..room });
        a.tail.as_mut().unwrap().parts[3 * n..].fill(180);
        unchanged(&a, room);
        a.tail.as_mut().unwrap().parts[3 * n..].fill(32);
        unchanged(&a, room);
    }

    #[test]
    fn a_quiet_intro_starts_under_a_fading_ending_without_moving_the_handover() {
        let edge = |level| Edge { levels: vec![level; Edge::LEVELS], parts: vec![180; 4 * Edge::LEVELS], ..Edge::default() };
        let mut a = TrackAnalysis {
            duration_ms: 60_000, silence_end_ms: 58_000, vocal_end_ms: 40_000, lufs: -14.0, tail: Some(edge(40)), key: 1, key_confidence: 1.0,
            outro_bars: (0..5).map(|i| BarProfile { start_ms: 40_000 + i * 3_000, level_db: -8.0, ..Default::default() }).collect(),
            ..Default::default()
        };
        let mut head = edge(52);
        head.levels[..29].fill(72);
        let mut b = TrackAnalysis { silence_start_ms: 100, lufs: -15.0, head: Some(head), key: 7, key_confidence: 1.0, ..Default::default() };
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 6_998, slows: None, loose: false, line: None, over: None };
        let cut = Cut { at: 44_000.0, cost: 0.0, on_line: true, chord: false };
        let quiet = Landing { from: 100.0, at: 100.0, cue: Cue::Quiet };
        let make = |a: &TrackAnalysis, b: &TrackAnalysis, room: Room, bass_swap| {
            let s = AutoMixSettings { style: MixStyle::Dj, bass_swap, ..Default::default() };
            let mut entry = segue(&Pair { a, b: Some(b), room, s: &s, why_not: "" }, b, &cut, &quiet, 749.5, true).unwrap();
            if let Some(entrance) = entry.entrance { entrance.shape(&mut entry.plan, a, b, room, &s); }
            entry.plan
        };
        let mix = |a: &TrackAnalysis, b: &TrackAnalysis, bass_swap| make(a, b, room, bass_swap);
        let m = mix(&a, &b, true);
        assert_eq!((m.in_start_ms, m.in_delay_ms), (100, 0));
        assert_eq!((m.in_fade_start_ms, m.in_fade_end_ms), (0, 1_600));
        assert_eq!((m.out_start_ms, m.out_fade_start_ms, m.out_fade_end_ms), (41_002, 2_998, 6_998));
        assert_eq!(m.duration_ms, room.max_len);
        assert_eq!(m.bass_swap.unwrap().at_ms, 4_998);
        assert!(m.fader_ride.is_none());
        assert!(mix(&a, &b, false).bass_swap.is_none());

        let longer = Room { max_len: 12_000, ..room };
        let held = make(&a, &b, longer, true);
        assert_eq!(held.in_delay_ms, 0);
        assert_eq!(held.bass_swap, m.bass_swap);
        assert_eq!(held.duration_ms, 8_197);
        assert_eq!(held.out_fade_end_ms, held.duration_ms);
        assert!(held.low_pass.is_some_and(|s| s.end_ms < held.out_fade_end_ms));
        a.stop_ms = 48_000;
        assert_eq!(make(&a, &b, longer, true).out_fade_end_ms, 6_998);
        a.stop_ms = 0;

        a.vocal_end_ms = 43_000;
        assert_eq!(mix(&a, &b, true).in_delay_ms, 2_998, "leave the last line exposed");
        a.vocal_end_ms = 40_000;
        b.vocal_start_ms = 6_000;
        b.vocal_end_ms = 10_000;
        assert_eq!(mix(&a, &b, true).in_delay_ms, 2_998, "keep a sung entrance in place");
        b.vocal_end_ms = 0;
        b.head.as_mut().unwrap().parts[..Edge::LEVELS].fill(30);
        assert_eq!(mix(&a, &b, true).in_delay_ms, 2_998, "keep a competing beat out");
    }

    #[test]
    fn a_fading_chord_hangs_between_separate_attacks_only_while_there_is_room() {
        let mut tail = Edge { levels: vec![28; Edge::LEVELS], parts: vec![160; 4 * Edge::LEVELS], ..Edge::default() };
        tail.levels[250..].fill(72);
        let mut a = TrackAnalysis { duration_ms: 60_000, bpm: 120.0, lufs: -14.0, tail: Some(tail), key: 1, key_confidence: 1.0, ..Default::default() };
        let mut head = Edge { levels: vec![28; Edge::LEVELS], parts: vec![160; 4 * Edge::LEVELS], ..Edge::default() };
        head.levels[..8].copy_from_slice(&[28, 72, 72, 30, 72, 72, 28, 28]);
        let mut b = TrackAnalysis { duration_ms: 60_000, bpm: 100.0, lufs: -14.0, head: Some(head), key: 7, key_confidence: 1.0, ..Default::default() };
        let cut = Cut { at: 50_000.0, cost: 0.0, on_line: false, chord: false };
        let start = Landing { from: 0.0, at: 0.0, cue: Cue::Start };
        let mix = |a: &TrackAnalysis, b: &TrackAnalysis, max_len| {
            let room = Room { out_dur: 60_000, in_dur: 60_000, max_len, slows: None, loose: false, line: None, over: None };
            let s = AutoMixSettings { style: MixStyle::Dj, ..Default::default() };
            let mut m = segue(&Pair { a, b: Some(b), room, s: &s, why_not: "" }, b, &cut, &start, 500.0, true).unwrap();
            if let Some(entrance) = m.entrance { entrance.shape(&mut m.plan, a, b, room, &s); }
            m.plan
        };
        let m = mix(&a, &b, 10_000);
        let r = m.reverb.unwrap();
        assert_eq!(m.out_start_ms + m.in_delay_ms, 50_000);
        assert_eq!(r.send.end_ms, m.in_delay_ms);
        assert_eq!(r.freeze_ms, 900);
        assert!(m.duration_ms >= ring_end(r));
        a.vocal_end_ms = 49_500;
        let held = mix(&a, &b, 10_000);
        assert_eq!(held.out_start_ms + held.reverb.unwrap().send.start_ms, a.vocal_end_ms);
        a.vocal_end_ms = 0;
        b.vocal_start_ms = 400;
        b.vocal_end_ms = 3_000;
        assert!(mix(&a, &b, 10_000).reverb.unwrap().wet_db < r.wet_db);
        b.vocal_end_ms = 0;
        assert!(mix(&a, &b, 5_800).reverb.is_none());
        a.vocal_end_ms = 50_200;
        assert!(mix(&a, &b, 10_000).reverb.is_none());
        a.vocal_end_ms = 0;
        b.head.as_mut().unwrap().levels[4..6].fill(28);
        assert!(mix(&a, &b, 10_000).reverb.is_none(), "one breath is not a pattern");
    }

    #[test]
    fn a_slower_exposed_hit_clears_the_old_drum_tail() {
        let edge = || Edge { levels: vec![80; Edge::LEVELS], parts: vec![160; 4 * Edge::LEVELS], ..Edge::default() };
        let mut tail = edge();
        tail.parts[..Edge::LEVELS].fill(32);
        let mut a = TrackAnalysis { duration_ms: 60_000, bpm: 150.0, lufs: -14.0, tail: Some(tail), ..Default::default() };
        let mut head = edge();
        head.levels[20] = 24;
        head.parts[20] = 28;
        let mut b = TrackAnalysis {
            bpm: 110.0, lufs: -14.0, head: Some(head),
            intro_beats: vec![crate::types::Beat { at_ms: 4_000, downbeat: true, sure: true }], ..Default::default()
        };
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 16_000, slows: None, loose: false, line: None, over: None };
        let cut = Cut { at: 55_000.0, cost: 0.0, on_line: false, chord: false };
        let hit = Landing { from: 4_000.0, at: 4_000.0, cue: Cue::Hit };
        let mix = |a: &TrackAnalysis, b: &TrackAnalysis, style| {
            let s = AutoMixSettings { style, ..Default::default() };
            segue(&Pair { a, b: Some(b), room, s: &s, why_not: "" }, b, &cut, &hit, 400.0, true).unwrap().plan
        };
        let p = mix(&a, &b, MixStyle::Dj);
        let r = p.reverb.unwrap();
        assert_eq!(r.send, Window { start_ms: 400, end_ms: 1600 });
        assert_eq!(r.freeze_ms, 2_182);
        assert_eq!(ring_end(r), 4_982);
        assert!(r.decay_s < 3.0 && p.out_fade_end_ms <= p.in_fade_end_ms + 40);
        let original = |a: &TrackAnalysis, b: &TrackAnalysis, style| mix(a, b, style).reverb.unwrap().decay_s == ROOM_DECAY_S;
        assert!(original(&a, &b, MixStyle::ShortBlend));
        a.vocal_end_ms = 55_000;
        assert!(original(&a, &b, MixStyle::Dj));
        a.vocal_end_ms = 0;
        b.head.as_mut().unwrap().levels[21] = 28;
        assert!(original(&a, &b, MixStyle::Dj), "a sustained opening can carry the full room");
    }

    #[test]
    fn a_short_rest_on_the_bar_must_be_clear_on_both_sides() {
        let mut tail = Edge { levels: vec![20; Edge::LEVELS], parts: vec![20; 4 * Edge::LEVELS], ..Edge::default() };
        tail.levels[220..280].fill(34);
        tail.levels[280..].fill(180);
        let voice = 3 * Edge::LEVELS;
        tail.parts[voice + 235..voice + 245].fill(180);
        let mut a = TrackAnalysis {
            duration_ms: 60_000, silence_end_ms: 59_000, vocal_end_ms: 55_000, lufs: -10.0, bpm: 120.0, beats_per_bar: 4,
            outro_bars: (0..30).map(|i| BarProfile { start_ms: 2_000 * i, ..Default::default() }).collect(),
            tail: Some(tail), ..Default::default()
        };
        let offered = |a: &TrackAnalysis| cuts(a, a.duration_ms, 500.0, true).iter().any(|x| x.at == 48_000.);
        assert!(offered(&a), "the gap after a line and before a softer refrain");
        a.vocals.push(crate::types::VocalSpan { start_ms: 49_000, end_ms: 55_000 });
        assert!(!offered(&a), "a timed line is still to come");
        a.vocals.clear();
        a.tail.as_mut().unwrap().parts[voice + 242] = 20;
        assert!(!offered(&a), "the old singer comes back on the next beat");
        let parts = &mut a.tail.as_mut().unwrap().parts;
        parts[voice + 242] = 180;
        parts[voice + 237] = 20;
        a.outro_beats.push(crate::types::Beat { at_ms: 48_320, downbeat: true, sure: true });
        let later = |a: &TrackAnalysis| cuts(a, a.duration_ms, 500.0, true).iter().any(|x| x.at == 48_320.);
        assert!(!offered(&a) && later(&a), "the line ends too late for the fixed grid, before the measured downbeat");
        a.outro_beats[0].sure = false;
        assert!(!later(&a), "don't move the entrance on a guessed beat");
    }

    #[test]
    fn a_singer_is_heard_by_their_own_level_and_a_breath_does_not_end_the_line() {
        // Five minutes long, listened to over its last two seconds: a line, a breath, a line, then a backing voice.
        let voice = [20, 20, 120, 20, 20, 120, 70, 70, 70, 70];
        let edge = Edge { parts: [[120; 10]; 3].concat().into_iter().chain(voice).collect(), ..Edge::default() };
        let song = TrackAnalysis { duration_ms: 300_000, lufs: -10.0, ..TrackAnalysis::default() };
        let at = |ms: f64| heard_singing(&song, Some(&edge), true, ms);
        assert_eq!(at(297_000.0), None, "nobody listened there");
        assert_eq!(at(298_450.0), Some(true), "a breath");
        assert_eq!(at(299_700.0), Some(false), "well under a lead");
        assert_eq!(heard_singing(&song, Some(&edge), false, 100.0), Some(true));
        assert_eq!(heard_singing(&song, Some(&Edge::default()), false, 100.0), None);
        assert_eq!(heard_singing(&song, None, false, 100.0), None);
    }

    /// Sung from 8 s. The voice was listened for up to `until`, and heard from `from` to `to`, ms.
    fn opening(until: usize, from: usize, to: usize) -> TrackAnalysis {
        let n = until / 200;
        let mut parts = vec![160; 4 * n];
        parts[3 * n + from / 200..3 * n + to / 200].fill(28);
        TrackAnalysis { duration_ms: 240_000, lufs: -9.0, vocal_start_ms: 8_000, vocal_end_ms: 200_000, head: Some(Edge { parts, ..Edge::default() }), ..Default::default() }
    }

    fn lines(b: &TrackAnalysis, lines: &[(i64, i64)]) -> TrackAnalysis {
        TrackAnalysis { vocals: lines.iter().map(|&(start_ms, end_ms)| crate::types::VocalSpan { start_ms, end_ms }).collect(), ..b.clone() }
    }

    fn bars_of(b: &TrackAnalysis, voice: f32, level_db: f32) -> TrackAnalysis {
        TrackAnalysis { intro_bars: (0..32).map(|i| BarProfile { start_ms: i * 2_000, voice, level_db, ..Default::default() }).collect(), ..b.clone() }
    }

    #[test]
    fn a_line_across_the_cue_counts_where_nobody_has_listened() {
        let unheard = opening(0, 0, 0);
        let sung = lines(&unheard, &[(8_000, 12_000), (14_000, 18_000)]);
        for head in [None, Some(Edge::default()), Some(Edge { levels: vec![30; Edge::LEVELS], ..Edge::default() })] {
            let b = TrackAnalysis { head, ..sung.clone() };
            assert!(enters_mid_line(&b, 10_000.0));
            assert!(!enters_mid_line(&b, 8_100.0), "the line starts on it");
            assert!(!enters_mid_line(&b, 13_000.0), "between two lines");
        }
        // Without lyrics the bars tell. A quiet or half sung bar is no lead.
        assert!(enters_mid_line(&bars_of(&unheard, 1.0, 0.0), 10_000.0));
        for (voice, level_db) in [(0.3, 0.0), (1.0, -30.0)] { assert!(!enters_mid_line(&bars_of(&unheard, voice, level_db), 10_000.0)); }
        let instrumental = TrackAnalysis { vocal_start_ms: 0, vocal_end_ms: 0, ..bars_of(&unheard, 1.0, 0.0) };
        assert!(!enters_mid_line(&instrumental, 10_000.0));
    }

    #[test]
    fn a_measured_rest_is_no_line_whatever_the_lyrics_and_bars_say() {
        let across = |b: TrackAnalysis| enters_mid_line(&lines(&bars_of(&b, 1.0, 0.0), &[(8_000, 14_000)]), 10_000.0);
        assert!(!across(opening(60_000, 0, 0)));
        // The stems stop at the cue. What they heard before it still counts.
        assert!(across(opening(10_000, 8_000, 10_000)));
        assert!(!across(opening(10_000, 0, 0)));
        // Lyrics timed late leave a rest where the stems stop.
        assert!(!enters_mid_line(&lines(&opening(10_000, 8_000, 10_000), &[(10_300, 14_000)]), 10_000.0));
    }

    #[test]
    fn a_phrase_bonus_cannot_cut_a_loud_band_off_before_its_stop() {
        let mut a = TrackAnalysis {
            duration_ms: 60_000, silence_end_ms: 60_000, stop_ms: 59_000, bpm: 120.0, lufs: -14.0,
            tail: Some(Edge { levels: vec![28; Edge::LEVELS], parts: vec![28; 4 * Edge::LEVELS], ..Default::default() }),
            ..Default::default()
        };
        let b = TrackAnalysis { duration_ms: 120_000, bpm: 90.0, ..Default::default() };
        let s = AutoMixSettings { style: MixStyle::Dj, ..Default::default() };
        let room = Room::new(Some(&a), Some(&b), 0, 0, &s);
        let worth = |a: &TrackAnalysis, at, cost| {
            let pair = Pair { a, b: Some(&b), room, s: &s, why_not: "" };
            let cut = Cut { at, cost, on_line: cost < 0.0, chord: false };
            let cue = Landing { from: 20.0, at: 20.0, cue: Cue::Start };
            segue(&pair, &b, &cut, &cue, 500.0, true).unwrap().worth
        };
        let stop = worth(&a, 59_000., 0.0);
        assert!(worth(&a, 53_000., -CUT_LINE_WORTH) < stop);
        a.tail.as_mut().unwrap().levels[265..].fill(100);
        assert!(worth(&a, 53_000., -CUT_LINE_WORTH) > stop, "the band has already faded");
    }

    #[test]
    fn a_switch_into_an_unheard_line_is_not_worth_a_clean_hit() {
        let a = TrackAnalysis {
            duration_ms: 60_000, silence_end_ms: 58_000, vocal_end_ms: 30_000, bpm: 120.0, lufs: -14.0,
            outro_bars: (0..5).map(|i| BarProfile { start_ms: 40_000 + i * 2_000, ..Default::default() }).collect(), ..Default::default()
        };
        let b = TrackAnalysis { bpm: 90.0, beats_per_bar: 4, ..opening(0, 0, 0) };
        let room = Room { out_dur: 60_000, in_dur: 240_000, max_len: 20_000, slows: None, loose: false, line: None, over: None };
        let s = AutoMixSettings { style: MixStyle::Dj, ..Default::default() };
        let cut = Cut { at: 48_000.0, cost: 0.0, on_line: true, chord: false };
        let to = |b: &TrackAnalysis| {
            let m = segue(&Pair { a: &a, b: Some(b), room, s: &s, why_not: "" }, b, &cut, &Landing { from: 16_000.0, at: 16_000.0, cue: Cue::Hit }, 500.0, true).expect("a switch");
            (m.plan, m.worth)
        };
        let (clear, open) = to(&lines(&b, &[(8_000, 12_000), (18_000, 20_000)]));
        let (sung, worth) = to(&lines(&b, &[(8_000, 20_000)]));
        assert_eq!(clear, sung);
        assert!((open - worth - (SEGUE_HIT_WORTH - SEGUE_SOFT_WORTH)).abs() < 1e-9, "{open} {worth}");
    }
}
