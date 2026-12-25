//! Moves for a pair that is not beat-matched, or whose beat-matched mix lets the outgoing singing go, and blends that
//! need no lock: each a plan and what it is worth, or none where the pair does not allow it; [`super::plan`] keeps the
//! best. Recipes and their sources:
//! docs/research/automix-dj.md and automix-software.md (B6 to B14).

use super::*;
use crate::automix::mixer::fader_gains;
use crate::types::{Edge, Band, BarProfile, Brake, Roll, HeldBack, Duck, Glide, HighsIn, MidDip, NoiseSweep, OutLoop, Part, Reverb, Window};

/// A plan and its worth; the higher wins.
pub(super) struct Move {
    pub plan: TransitionPlan,
    pub worth: f64,
}

/// What each move reads: the outgoing song at its end, the incoming one at its start, the room, the settings and
/// why the pair is not beat-matched (for the log).
pub(super) struct Pair<'a> {
    pub a: &'a TrackAnalysis,
    pub b: Option<&'a TrackAnalysis>,
    pub room: Room,
    pub s: &'a AutoMixSettings,
    pub why_not: &'a str,
    /// An end is gridded by its beats ([`super::Gridded::Beats`]): nothing that holds one tempo on both may lock to it.
    pub by_beats: bool,
}

/// Worth of each move before what it costs, roughly how good it sounds when it fits: a loop ramp, the one long locked
/// blend across a tempo gap (its repeat cost puts it under a stop the next time); a song that stops on a last hit
/// ringing out a bar or more ends on its stop, the next song coming in under the ring; then the other long blends (a
/// beatless blend, a ride, more the longer it runs); the marked effects (brake, reverb) for variety where they fit; a
/// stop with no ring to start under where none of those does, before the quick handovers (echo, filter-out), heard as
/// cuts.
const LOOP_RAMP_WORTH: f64 = 2.9;
/// Two confirmed attacks beat a long, unlocked ride. A clean loop that
/// locks both drummers still wins.
const ECHO_BRIDGE_WORTH: f64 = 2.85;
const STOP_GLOW_WORTH: f64 = 2.8;
const STOP_WORTH: f64 = 2.7;
const CUT_STOP_GLOW_WORTH: f64 = 0.87;
const CUT_STOP_WORTH: f64 = 0.85;
const BEATLESS_WORTH: f64 = 2.0;
const HANDOFF_WORTH: f64 = 1.5;
const RIDE_WORTH: f64 = 1.4;
const BRAKE_WORTH: f64 = 1.3;
const REVERB_WORTH: f64 = 1.3;
const ECHO_WORTH: f64 = 0.9;
const FILTER_OUT_WORTH: f64 = 0.8;
/// Onto a hit over a ride, under a loop ramp, a bridge and a stop that rings; onto any other opening about a ride's.
const SWITCH_HIT_WORTH: f64 = 2.0;
const SWITCH_WORTH: f64 = 1.1;
/// The most a DJ makes of an ending left alone, ringing out or quiet.
pub(super) const HUSHED_WORTH: f64 = 0.8;
const SWITCH_SOFT_WORTH: f64 = 1.0;
const MELT_WORTH: f64 = 1.0;
/// Each of Smooth's crossings (afterglow, rise), and more for the one that suits the pair ([`Suits`]).
const CROSSING_WORTH: f64 = 0.85;
const SUITS_WORTH: f64 = 0.15;
pub(super) const FADE_WORTH: f64 = 0.4;
/// Per second of beatless overlap, up to [`BEATLESS_MAX_MS`].
const BEATLESS_LENGTH_WORTH: f64 = 0.03;
/// An effect handover off a trusted grid, on the song's tempo alone.
const OFF_GRID_COST: f64 = 0.3;

/// What the same kind twice in a row costs: a marked move is heard as a tic, a plain one as a machine. Smooth's reverb
/// is a soft glow, heard again sooner than a fade.
pub(super) fn repeat_cost(kind: TransitionKind, style: MixStyle) -> f64 {
    match kind {
        TransitionKind::ReverbWash if style == MixStyle::Smooth => 0.4,
        TransitionKind::Brake | TransitionKind::ReverbWash => 2.0,
        TransitionKind::EchoOut | TransitionKind::FilterOut => 0.6,
        TransitionKind::FilterRide => 1.3,
        TransitionKind::LoopRamp => 0.8,
        TransitionKind::BeatlessBlend => 0.2,
        _ => 0.0,
    }
}

fn tail(why_not: &str) -> String {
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

/// Each of the outgoing bars from `from` to `to` holds that much music.
fn sounding(a: &TrackAnalysis, from: f64, to: f64) -> bool {
    a.outro_bars.iter().filter(|b| (from - bar_ms(a) + 1.0..to).contains(&(b.start_ms as f64))).all(|b| b.level_db >= EFFECT_SOURCE_DB)
}
/// Loud enough at the exit for a brake, and a "bursting in" entry.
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

/// Where the outgoing song's closing run of beatless bars starts, ms, when it is at least [`BEATLESS_MIN_BARS`]
/// long and reaches its end.
fn beatless_tail(a: &TrackAnalysis) -> Option<f64> {
    let bars = &a.outro_bars;
    let audible: Vec<&BarProfile> = bars.iter().rev().skip_while(|b| b.level_db < AUDIBLE_DB).collect();
    let n = audible.iter().take_while(|b| beatless(b)).count();
    (n >= BEATLESS_MIN_BARS).then(|| audible[n - 1].start_ms as f64)
}

/// Where the incoming song's opening run of beatless bars ends, ms, when it is at least [`BEATLESS_MIN_BARS`] long.
fn beatless_head(b: &TrackAnalysis) -> Option<f64> {
    let bars: Vec<&BarProfile> = b.intro_bars.iter().skip_while(|x| x.level_db < AUDIBLE_DB).collect();
    let n = bars.iter().take_while(|x| beatless(x)).count();
    let end = match bars.get(n) {
        Some(x) => x.start_ms as f64,
        None => bars.last().map(|x| x.start_ms as f64 + bar_ms(b))?,
    };
    (n >= BEATLESS_MIN_BARS).then_some(end)
}

const BEATLESS_MIN_BARS: usize = 4;
/// The longest beatless overlap.
const BEATLESS_MAX_MS: f64 = 30_000.0;

/// A downbeat the outgoing song leaves on.
#[derive(Clone, Copy, Debug)]
struct Exit {
    at: f64,
    on_line: bool,
    /// Off the last word ([`last_word`]), not a downbeat.
    word: bool,
}

/// Downbeats of `a` to leave on, best first: the latest before its music ends or turns quiet (an effect on a dying
/// fade-out leaves a hole), else a four-bar line of its outro within four bars of that, with nothing sung from
/// `unsung` before it, enough left in it to work on, and the skip cap kept when its dry sound falls over `fall`.
fn exits(a: &TrackAnalysis, out_dur: i64, beat: f64, fall: f64, unsung: f64) -> Vec<Exit> {
    let bpb = bar_beats(a);
    let bar = bpb as f64 * beat;
    let ending = Ending::of(a, out_dur);
    let end = if ending.breakdown { ending.music_end } else { ending.leave(0.0) };
    let quiet = (a.mixramp_end_ms > a.silence_start_ms).then_some(a.mixramp_end_ms as f64 + beat);
    let limit = quiet.map_or(end, |q| q.min(end));
    let bars = Bars::leaving(a, beat);
    let last = bars.before(limit);
    let on_line = |x: f64| {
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
    lined.into_iter().chain(all.iter().copied().filter(|&x| Some(x) != lined)).map(|x| Exit { at: x, on_line: on_line(x), word: false }).collect()
}

/// Where a handover leaves: the best of [`exits`] that `fits`, else, where the singing runs to the song's stop or
/// end, off its last word ([`last_word`]).
fn leave(a: &TrackAnalysis, out_dur: i64, beat: f64, fall: f64, unsung: f64, fits: impl Fn(f64) -> bool) -> Option<Exit> {
    exits(a, out_dur, beat, fall, unsung)
        .into_iter()
        .find(|x| fits(x.at))
        .or_else(|| last_word(a, out_dur, beat).filter(|&at| fits(at)).map(|at| Exit { at, on_line: false, word: true }))
}

/// Where a transition takes the incoming song from, ms: where its music is first heard, within its first third.
pub(super) fn music_start(b: Option<&TrackAnalysis>, in_dur: i64) -> i64 {
    b.map_or(0, |b| heard_from(b).clamp(0, in_dur / 3))
}

/// Where the incoming song's music is first heard: its start, past opening bars all under [`AUDIBLE_DB`] against
/// the song, skipped like silence (as far as [`MAX_SKIP_MS`]): a mix over them would hand over to near silence.
fn heard_from(b: &TrackAnalysis) -> i64 {
    let start = b.silence_start_ms;
    let bars: Vec<&BarProfile> = b.intro_bars.iter().filter(|x| x.start_ms as f64 + bar_ms(b) > start as f64).collect();
    let heard = match bars.iter().position(|x| x.level_db >= AUDIBLE_DB) {
        Some(i) if i > 0 && bars[i].start_ms - start <= MAX_SKIP_MS => bars[i].start_ms,
        _ => start,
    };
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

/// A tempo change between two driving grooves. Bring in just the top of the new
/// rhythm, line up one pair of downbeats, and throw the old accent into the
/// spaces between the new kicks. Neither drummer has to change speed.
pub(super) fn echo_bridge(p: &Pair) -> Option<Move> {
    let (a, b, s) = (p.a, p.b?, p.s);
    if !s.filter_effects || !s.bass_swap || s.previous == Some(TransitionKind::EchoOut) || p.by_beats {
        return None;
    }
    let ((beat, true), (next, true)) = (beat_of(a)?, beat_of(b)?) else { return None };
    // Two kicks would drift by at least half a beat in two bars. Octave
    // readings can still denote the same pulse.
    let bar = bar_ms(b);
    let delay = 0.75 * next;
    if 2.0 * bar * (beat - next).abs() / next < 0.5 * beat || other_level(a.bpm, b.bpm) == Some(Level::Octave) || !(150.0..=1_000.0).contains(&delay) {
        return None;
    }
    let music = music_start(Some(b), p.room.in_dur) as f64;
    let first = Bars::entering(b, next).from(music);
    let drives = |bars: &[BarProfile], at| bar_at(bars, at).is_some_and(|x| kick(x) && x.level_db >= EFFECT_SOURCE_DB && x.voice < 0.5);
    // Keep the pickup. Prefer a section change, then the earliest strong
    // downbeat after two bars. The repeats need a clear bar of their own.
    let section = |t: f64| [b.drop_ms, b.intro_end_ms].iter().any(|&x| (x as f64 - t).abs() < 0.5 * next);
    let land = (2..=4).filter_map(|n| attack(&b.intro_beats, first + n as f64 * bar)).filter(|&t| {
        t - music + bar <= p.room.max_len as f64 && t + bar < p.room.in_dur as f64
            && !sings_before(b, t + bar) && in_grid((b.intro_grid_from_ms, b.intro_grid_to_ms), t - bar, t + bar, next)
            && drives(&b.intro_bars, t + 0.5 * next)
            // A bar can have strong lows because the band enters halfway
            // through it. Keep the old kick until the new groove is there.
            && (section(t) || bar_at(&b.intro_bars, t - next).is_some_and(kick))
            && (1..bar_beats(b)).any(|k| attack(&b.intro_beats, t + k as f64 * next).is_some())
    }).min_by_key(|&t| !section(t))?;
    let lead = land - music;
    let fall = beat.min(next) * 0.5;
    let ending = Ending::of(a, p.room.out_dur);
    let x = exits(a, p.room.out_dur, beat, fall, beat).into_iter().filter_map(|x| attack(&a.outro_beats, x.at)).find(|&x| {
        x - lead >= a.silence_start_ms as f64 && x + fall <= p.room.out_dur as f64
            && ending.skipped(x + fall) <= MAX_SKIP_MS as f64 && x - beat >= vocal_release(a) as f64
            && in_grid((a.outro_grid_from_ms, a.outro_grid_to_ms), x - beat, x, beat)
            && drives(&a.outro_bars, x - beat) && drives(&a.outro_bars, x + 0.25 * fall)
    })?;
    let ms = |t: f64| t.round() as i64;
    let mut m = blank(TransitionKind::EchoOut, ms(x - lead), ms(music), ms(lead + bar), String::new());
    m.fade_curve = FadeCurve::SineSquared;
    (m.in_fade_start_ms, m.in_fade_end_ms) = (0, ms(lead));
    (m.out_fade_start_ms, m.out_fade_end_ms) = (ms(lead), ms(lead + fall));
    // Open the filter before the first kick so it hits at full strength.
    m.in_high_pass = Some(Sweep { start_ms: ms(lead - next), end_ms: ms(lead - 0.25 * next), from_hz: RIDE_IN_HZ, to_hz: OPEN_HP_HZ });
    m.bass_swap = Some(BassSwap { at_ms: ms(lead - fall), len_ms: ms(fall), cut_hz: RIDE_SWAP_HZ });
    m.echo = Some(Echo {
        delay_ms: ms(delay),
        feedback: 0.52,
        wet_db: -6.0,
        send: Some(Window { start_ms: ms(lead) - 25, end_ms: ms(lead + fall) }),
        band: Some(Band { low_hz: ECHO_LOW_HZ, high_hz: 5_000.0 }),
        duck: Some(Duck { at_ms: ms(lead + 2.0 * next), len_ms: ms(next), db: ECHO_DUCK_DB }),
    });
    m.in_gain_db = loudness_trim(Some(a), Some(b), s);
    m.reason = format!("echo bridge on the downbeat, dotted eighth at {:.1} BPM{}", b.bpm, tail(p.why_not));
    Some(Move { plan: m, worth: ECHO_BRIDGE_WORTH })
}

/// The build a DJ makes of the last bars before a drop: a beat of the outgoing song goes round, half of it, a quarter, an
/// eighth, the filter closing it in ([`super::RISER_BARS`]), and the next song hits without a pause, alone: the outgoing one
/// is gone. Of beats with a kick that nobody sings over, on either side. False where there are none.
pub(super) fn roll(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, beat: f64, again: bool) -> bool {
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
    // Two bars where the mix has them, not twice in a row; else one.
    if roll_out(m, a, beat, if !again && at >= 24.0 * beat { &[8.0, 4.0] } else { &[4.0] }) {
        return true;
    }
    // The outgoing song sings to the last: the next one's own bar before its drop, a drum roll under the last words.
    let start = at - 4.0 * beat;
    let song = m.in_start_ms as f64 + m.in_song_ms(start);
    let Some(hit) = attack(&b.intro_beats, song).filter(|_| b.stability >= ROLL_STABILITY && start >= 4.0 * beat && start >= m.in_heard_ms() as f64 && m.in_loop.is_none()) else { return false };
    let from = m.wall_of_in_song(hit - m.in_start_ms as f64) - ROLL_AHEAD_MS;
    let clear = bar_at(&b.intro_bars, song + 0.5 * beat).is_some_and(|x| x.pulse >= KICK_PULSE && x.voice < 0.3 && x.level_db >= EFFECT_SOURCE_DB);
    if !clear || (from + ROLL_AHEAD_MS - start).abs() > 35.0 {
        return false;
    }
    m.roll = Some(Roll { start_ms: from.round() as i64, end_ms: at.round() as i64, beat_ms: beat, incoming: true });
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
        if (from + ROLL_AHEAD_MS - start).abs() > 35.0 || vocal_release(a) as f64 > hit {
            continue;
        }
        m.roll = Some(Roll { start_ms: from.round() as i64, end_ms: at.round() as i64, beat_ms: beat, incoming: false });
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
/// bar and held down after it, and before its singing starts. Never over a sung beat, which would stutter; only
/// onto an opening that hits ([`bursts_in`]).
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
    // Held down once the incoming song is in, or as its singing starts if that is sooner.
    let sung = (b.vocal_end_ms > 0).then_some(beat + b.vocal_start_ms as f64 - at);
    let duck_at = sung.map_or(beat + bar, |v| v.clamp(beat, beat + bar) - 0.5 * beat);
    m.echo = Some(Echo {
        delay_ms: delay.round() as i64,
        feedback: ECHO_FEEDBACK,
        wet_db: ECHO_WET_DB,
        send: Some(Window { start_ms: 0, end_ms: (beat + fall).round() as i64 }),
        band: Some(Band { low_hz: ECHO_LOW_HZ, high_hz: ECHO_HIGH_HZ }),
        duck: Some(Duck { at_ms: duck_at.round() as i64, len_ms: (0.5 * beat).round() as i64, db: ECHO_DUCK_DB }),
    });
    if s.filter_effects {
        // The lows going from half a beat before the exit, the repeats thinning after it.
        m.high_pass = Some(Sweep { start_ms: (0.5 * beat).round() as i64, end_ms: (beat + bar).round() as i64, from_hz: ECHO_HP_FROM_HZ, to_hz: ECHO_HP_TO_HZ });
    }
    m.in_gain_db = loudness_trim(Some(a), Some(b), s);
    let line = if x.word { "off its last word" } else if x.on_line { "on the outro phrase" } else if a.vocal_end_ms > 0 { "after its last line" } else { "on its last bars" };
    let by = if on_grid { "on its downbeat" } else { "by its tempo" };
    m.reason = format!("echo-out {by}, {line}{}", tail(p.why_not));
    Some(Move { plan: m, worth: ECHO_WORTH - if on_grid { 0.0 } else { OFF_GRID_COST } })
}

/// Where a quiet opening first hits: its drop, where it fills out or the end of its intro, ms, the first of them that
/// comes in loud, and over the bars before it.
fn hit(b: &TrackAnalysis) -> Option<f64> {
    all_hits(b).into_iter().min_by(f64::total_cmp)
}

/// Every place where it does.
fn all_hits(b: &TrackAnalysis) -> Vec<f64> {
    let bar = bar_ms(b);
    let level = |from: f64, to: f64| mean_over(&b.intro_bars, from - 0.5 * bar, to - 0.5 * bar, |x| x.level_db);
    let marked = |t: i64| (t > 0).then_some(t as f64);
    // The end of an intro may be no more than the first word: it has to come in louder than a drop does.
    let marks = [(marked(b.drop_ms), DROP_RISE_DB), (fills_out(b), DROP_RISE_DB), (marked(b.intro_end_ms), HIT_RISE_DB)];
    marks.into_iter().filter_map(|(t, rise)| Some((if grid_ok(b) { Bars::entering(b, 60_000.0 / b.bpm).near(t?) } else { t? }, rise)))
        .filter(|&(t, rise)| level(t - HIT_BARS * bar, t).zip(level(t, t + HIT_BARS * bar)).is_some_and(|(before, after)| {
            let up = after - before;
            up >= if rise < HIT_RISE_DB || bursts_in(b, t + 0.25 * bar) { rise } else { 1.5 * rise } && after >= if up >= HIT_RISE_DB { -LEAP_UNDER_DB } else { -HIT_UNDER_DB }
        }))
        .map(|(t, _)| t)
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
    /// The song has finished, and its last note is still there from here on.
    rings_from: Option<f64>,
    /// Its last beat is sung.
    sung: bool,
    on_line: bool,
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
    let word = (ending.music_end - a.vocal_end_ms as f64 <= bar && a.vocal_end_ms as f64 > last).then(|| (a.vocal_end_ms as f64).min(out_dur as f64 - beat));
    // Without a grid to trust, the bars it was measured in.
    let measured = a.outro_bars.iter().rev().map(|b| b.start_ms as f64).skip_while(|&t| t > loud + 0.5 * beat);
    let measured: Vec<f64> = measured.collect();
    let back_from = |t: f64| -> Vec<f64> {
        if on_grid { (0..=CUT_BARS_BACK).map(|n| bars.back(t, n)).collect() } else { measured.iter().copied().skip_while(|&x| x > t + 0.5 * beat).take(CUT_BARS_BACK as usize + 1).collect() }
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
    let heard = bridge::loud_to(a, RING_UNDER_DB).map(|t| t as f64).filter(|t| t + 1_000.0 < out_dur as f64).map_or(ending.music_end, |t| t.min(ending.music_end));
    // A song that ends on its last word is not cut off.
    let hushed = |x: f64| if x >= heard - 0.5 * beat { 0.0 } else { CUT_HUSH_COST * (1.0 - hush(a, x) / CUT_HUSH_MS).max(0.0) };
    let mut cuts: Vec<Cut> = downbeats.chain(word.map(|t| (t, 0)))
        .filter(|&(x, _)| x - bar >= a.silence_start_ms as f64 && ending.skipped(x + beat) <= most(x))
        .map(|(x, n)| {
            let line = on_line(x);
            Cut {
                at: x,
                cost: CUT_BAR_COST * n as f64 + CUT_SUNG_COST * sung(x) + hushed(x) - if line { CUT_LINE_WORTH } else { 0.0 } + if sunk(x) { CUT_SUNK_COST } else { 0.0 },
                rings_from: None,
                sung: sings_after(a, x - beat),
                on_line: line,
            }
        })
        .collect();
    // Left to finish: its last chord or its last word is heard to its end, and the next song hits on a downbeat of it or on
    // the first beat after it.
    if full.is_none() && ending.skipped(last + beat) <= MAX_SKIP_MS as f64 {
        let rings = (1..).map(|n| last + n as f64 * bar).take_while(|&t| on_grid && t < heard);
        let over = if on_grid { last + ((heard - last) / beat).ceil().max(1.0) * beat } else { heard };
        cuts.extend(rings.chain([over, over + beat]).filter(|&x| !sings_after(a, x)).map(|x| Cut {
            at: x,
            cost: CUT_RING_COST * (x.min(heard) - last) / bar + hushed(x) + CUT_PAUSE_COST * ((x - heard) / 1000.0).max(0.0)
                + CUT_WAIT_COST * ((x - loud - CUT_WAIT_MS) / 1000.0).max(0.0),
            rings_from: Some(heard.min(x)),
            sung: false,
            on_line: false,
        }));
    }
    // Never in the middle of a line where it can be left anywhere else.
    let mid_line = |x: f64| sings_after(a, x) && hush(a, x) < CUT_BREATH_MS;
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
const CUT_HUSH_COST: f64 = 1.5;
/// A rest shorter than this is a breath in the line, ms.
const CUT_BREATH_MS: f64 = 600.0;
/// How far under its song a last note is over, dB.
const RING_UNDER_DB: f32 = 20.0;
/// Per bar of a ring-out, and per second of silence after it.
const CUT_RING_COST: f64 = 0.03;
const CUT_PAUSE_COST: f64 = 0.5;
/// How long a song may be down before the hit, ms, and what each second more costs: a breath, not a wait.
const CUT_WAIT_MS: f64 = 3_000.0;
const CUT_WAIT_COST: f64 = 0.15;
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

/// The switch down to a song that is never loud: it starts under the outgoing one, which has finished or is left whole on a
/// loud downbeat and rings on in a long room that carries the floor down to it.
pub(super) fn switch_down(p: &Pair) -> Vec<Move> {
    let Some(b) = p.b else { return Vec::new() };
    let Some((beat, on_grid)) = beat_of(p.a).filter(|_| p.s.filter_effects) else { return Vec::new() };
    let down = entrance(b, p.room, hit(b), 0.0);
    let Some(x) = cuts(p.a, p.room.out_dur, beat, on_grid).into_iter().next().filter(|_| down.soft) else { return Vec::new() };
    switch_at(p, b, &x, down, beat, on_grid)
}

/// The switch: what a DJ does between two songs that share no tempo. The outgoing one has finished, or is left whole on a loud
/// downbeat with its last beat ringing on in an echo, or in a room where it is sung, for an echo would stutter the word; and
/// the next one is there. Its first hit lands on that beat, the last bars of a quiet opening thin under the outgoing song's
/// last ones and more of it left out ([`cues_past`]); or an opening that hits by itself starts there. Every one of them: from
/// each place the outgoing song may be left, into each hit of the next one and its start.
pub(super) fn switches(p: &Pair) -> Vec<Move> {
    let Some(b) = p.b else { return Vec::new() };
    let Some((beat, on_grid)) = beat_of(p.a).filter(|_| p.s.filter_effects) else { return Vec::new() };
    let mut into: Vec<Entrance> = all_hits(b).into_iter().map(Some).chain([None]).map(|hit| entrance(b, p.room, hit, BLENDED_MS)).filter(|e| !e.soft).collect();
    // A hit that cannot be cued is the start again.
    into.dedup_by_key(|e| (e.from.round() as i64, e.pickup.round() as i64));
    let at = |x: &Cut, e: &Entrance| if x.rings_from.is_some() { e.at_its_hit() } else { *e };
    cuts(p.a, p.room.out_dur, beat, on_grid).iter().flat_map(|x| into.iter().flat_map(move |e| switch_at(p, b, x, at(x, e), beat, on_grid))).collect()
}

/// Where a switch comes in, ms into the song: from there, so much of it heard under the outgoing song; what that is worth
/// and what it is called.
#[derive(Clone, Copy)]
struct Entrance {
    from: f64,
    pickup: f64,
    /// That is music leading up to the hit, and no silence.
    leads_in: bool,
    /// Down to a song that is never loud.
    soft: bool,
    worth: f64,
    how: &'static str,
}

impl Entrance {
    /// Without what leads up to it: at another tempo over a last note and alone in the pause after it, a bar of drum fill and
    /// chopped voices is heard as a fault.
    fn at_its_hit(self) -> Self {
        if self.leads_in { Entrance { from: self.from + self.pickup, pickup: 0.0, leads_in: false, ..self } } else { self }
    }
}

/// Into its `hit` if it can be cued there, else from where it starts. `opening` is how much of the song may be left out
/// whatever is in it, ms.
fn entrance(b: &TrackAnalysis, room: Room, hit: Option<f64>, opening: f64) -> Entrance {
    let bar_in = bar_ms(b);
    let (music, start) = entry(Some(b), room.in_dur);
    let cued = |from: f64| {
        let skips = from - b.silence_start_ms as f64;
        skips <= (0.5 * bar_in).max(opening) || skips <= MAX_SKIP_MS as f64 && !sings_before(b, from.round()) || cues_past(b, from)
    };
    let landed = hit.filter(|t| t - music >= 0.75 * bar_in).and_then(|hit| {
        // All of a short opening, else its last bar.
        let pickup = if hit - music <= SWITCH_PICKUP_MS { hit - music } else { bar_in.min(SWITCH_PICKUP_MS) };
        cued(hit - pickup).then_some(Entrance { from: hit - pickup, pickup, leads_in: true, soft: false, worth: SWITCH_HIT_WORTH, how: "into its first hit" })
    });
    landed.unwrap_or_else(|| {
        let level = mean_over(&b.intro_bars, start - 0.5 * bar_in, start + 3.5 * bar_in, |x| x.level_db).unwrap_or(0.0);
        // Drums alone are softer than the song and still there at once.
        let beats = level >= LOUD_DB - 2.0 && bar_at(&b.intro_bars, start + 0.25 * bar_in).is_some_and(kick);
        if bursts_in(b, start) || level >= LOUD_DB || beats {
            Entrance { from: start, pickup: comes_up(b, start).unwrap_or(0.0), leads_in: false, soft: false, worth: SWITCH_WORTH, how: "into the next song" }
        } else {
            // As much of it as is not sung under the outgoing song.
            let sings = if b.vocal_end_ms > 0 { b.vocal_start_ms as f64 - music } else { f64::MAX };
            Entrance { from: music, pickup: SWITCH_PICKUP_MS.min(sings).max(0.0), leads_in: false, soft: true, worth: SWITCH_SOFT_WORTH, how: "down to a quiet song" }
        }
    })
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

fn switch_at(p: &Pair, b: &TrackAnalysis, x: &Cut, Entrance { from, pickup, soft, worth, how, .. }: Entrance, beat: f64, on_grid: bool) -> Vec<Move> {
    let (a, s) = (p.a, p.s);
    let bar = bar_beats(a) as f64 * beat;
    // A DJ builds into a hit: the outgoing song thins out over the bars before it, after its last word.
    let builds = s.style == MixStyle::Dj && !soft;
    let riser = (1..=((RISER_MS / bar).round() as i64).max(1)).rev().map(|n| n as f64 * bar).find(|&ms| builds && !sings_after(a, x.at - ms) && x.at - ms >= a.silence_start_ms as f64 && ms + ECHO_TAIL_BARS * bar <= p.room.max_len as f64);
    // The mix starts while there is still something of the song to hear.
    let lead = pickup.max(x.rings_from.map_or(0.0, |rings| x.at - rings) + beat).max(riser.unwrap_or(0.0));
    let dur = lead + ECHO_TAIL_BARS * bar;
    if x.at - lead < a.silence_start_ms as f64 || dur > p.room.max_len as f64 || (p.room.in_dur as f64) - from < 2.0 * dur {
        return Vec::new();
    }
    let ms = |t: f64| t.round() as i64;
    let left = p.room.out_dur as f64 - (x.at - lead);
    let skips = (from - b.silence_start_ms as f64).max(0.0) / 1000.0;
    let worth = worth - x.cost - SWITCH_SKIP_COST * skips - if on_grid { 0.0 } else { OFF_GRID_COST };
    let place = if x.rings_from.is_some() { ", once it has finished" } else if x.on_line { ", on the outro phrase" } else { "" };
    let made = |echo: bool| {
        let mut m = handover(if echo { TransitionKind::EchoOut } else { TransitionKind::ReverbWash }, x.at - lead, lead - pickup, from, dur);
        // A song whose file is over before the hit, or soon after, goes by itself.
        let gone = (lead + if soft { bar } else if echo { beat } else { 2.0 * beat }).min(left);
        (m.out_fade_start_ms, m.out_fade_end_ms) = (ms(lead.min(gone - DECLICK_MS)), ms(gone));
        (m.in_fade_start_ms, m.in_fade_end_ms) = (ms(lead - pickup), ms(lead - 0.5 * pickup));
        if pickup > 0.0 {
            // Only the top of it before the outgoing song leaves.
            m.in_high_pass = Some(Sweep { start_ms: ms(lead - pickup), end_ms: ms(lead), from_hz: SWITCH_HP_HZ, to_hz: OPEN_HP_HZ });
        }
        if echo {
            m.echo = Some(Echo {
                delay_ms: ms(echo_delay(beat)),
                feedback: ECHO_FEEDBACK,
                wet_db: ECHO_WET_DB,
                send: Some(Window { start_ms: ms(lead - beat), end_ms: ms(lead + beat) }),
                band: Some(Band { low_hz: ECHO_LOW_HZ, high_hz: ECHO_HIGH_HZ }),
                duck: Some(Duck { at_ms: ms(lead + bar - 0.5 * beat), len_ms: ms(0.5 * beat), db: ECHO_DUCK_DB }),
            });
            m.high_pass = Some(Sweep { start_ms: ms(lead - 0.5 * beat), end_ms: ms(lead + bar), from_hz: ECHO_HP_FROM_HZ, to_hz: ECHO_HP_TO_HZ });
        } else if let Some(rings) = x.rings_from {
            // Its last note carries on in the room up to the hit.
            let send = Window { start_ms: ms(lead - (x.at - rings) - 2.0 * beat).max(0), end_ms: ms(lead + beat) };
            m.reverb = Some(Reverb { send, decay_s: REVERB_DECAY_S, wet_db: REVERB_WET_DB, phrase_db: None, landing_db: None, fill_break: false, low_cut_hz: REVERB_LOW_CUT_HZ });
            ring_room(&mut m, p.room);
        } else if soft {
            m.reverb = Some(Reverb { send: Window { start_ms: ms(lead - 2.0 * beat).max(0), end_ms: ms(lead + 2.0 * beat) }, decay_s: REVERB_DECAY_S, wet_db: REVERB_WET_DB, phrase_db: None, landing_db: None, fill_break: false, low_cut_hz: REVERB_LOW_CUT_HZ });
            ring_room(&mut m, p.room);
        } else {
            m.reverb = Some(glow_room(Window { start_ms: ms(lead - beat), end_ms: ms(lead + beat) }, Some(b), m.in_start_ms));
            ring_room(&mut m, p.room);
        }
        if let Some(rise) = riser {
            let window = Window { start_ms: ms(lead - rise), end_ms: ms(lead) };
            // An echo goes on thinning from there, no faster.
            let end_ms = m.high_pass.map_or(window.end_ms, |h| h.end_ms);
            let to_hz = RISER_FROM_HZ * (RISER_TO_HZ / RISER_FROM_HZ).powf((end_ms - window.start_ms) as f32 / (window.end_ms - window.start_ms).max(1) as f32);
            m.high_pass = Some(Sweep { start_ms: window.start_ms, end_ms, from_hz: RISER_FROM_HZ, to_hz });
            m.noise = Some(NoiseSweep { window, from_hz: NOISE_FROM_HZ, to_hz: NOISE_TO_HZ, db: SWITCH_NOISE_DB });
        }
        m.in_gain_db = loudness_trim(Some(a), Some(b), s);
        m.reason = format!("switch {how}, {}{place}{}{}", if echo { "echoing out" } else { "ringing out in a room" }, if riser.is_some() { ", a riser into it" } else { "" }, tail(p.why_not));
        Move { plan: m, worth }
    };
    (!x.sung && !soft && x.rings_from.is_none()).then(|| made(true)).into_iter().chain([made(false)]).collect()
}

/// The most of an opening heard under the outgoing song, ms, and how thin.
const SWITCH_PICKUP_MS: f64 = 3_000.0;
const SWITCH_HP_HZ: f32 = 300.0;
/// A file's last sample is no fade: the shortest one, ms.
const DECLICK_MS: f64 = 20.0;
/// The riser of a switch is most of what is heard before its hit, dB against the music.
const SWITCH_NOISE_DB: f32 = -10.0;
/// Per second of the quiet opening left out.
const SWITCH_SKIP_COST: f64 = 0.015;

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
/// last beat is sung, where an echo would stutter the word; only onto an opening that hits ([`bursts_in`]).
pub(super) fn filter_out(p: &Pair) -> Option<Move> {
    let (a, b, s) = (p.a, p.b?, p.s);
    if !s.filter_effects {
        return None;
    }
    let (beat, on_grid) = beat_of(a)?;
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
    m.high_pass = Some(Sweep { start_ms: 0, end_ms: rise.round() as i64, from_hz: FILTER_OUT_FROM_HZ, to_hz: FILTER_OUT_TO_HZ });
    m.in_gain_db = loudness_trim(Some(a), Some(b), s);
    let place = if x.word { ", off its last word" } else if x.on_line { ", on the outro phrase" } else { "" };
    m.reason = format!("filter-out over {FILTER_OUT_BARS} bars{place}{}", tail(p.why_not));
    Some(Move { plan: m, worth: FILTER_OUT_WORTH - if on_grid || x.word { 0.0 } else { OFF_GRID_COST } })
}

const FILTER_OUT_BARS: f64 = 2.0;
const FILTER_OUT_FROM_HZ: f32 = 30.0;
const FILTER_OUT_TO_HZ: f32 = 1_200.0;

/// The filter ride (B6), or the bass hand-off where both songs carry a kick at the join (B7): a DJ's blend for two
/// songs that cannot be locked. Over the outgoing song's last music, under its last lines too, the incoming one comes
/// up thin and low, its high-pass opening over the second half (its kick only at the end, so one kick plays at a
/// time), done as the outgoing song leaves after its last line or off its last word, the incoming drop or end of
/// intro landing there where its opening allows. The lows change hands over a bar there, the faders crossing from a
/// bar before it so the two never sound louder than one, and the outgoing song plays out its outro, darkening through
/// a low-pass. Two voices take turns at the exit.
///
/// Three rides, the best kept. The long one ([`Reach::Long`], up to [`RIDE_BARS`]), worth more the longer it runs, is
/// for an opening with no beat of its own to set against the outgoing one: two grooves heard together unlocked cost
/// ([`grooves_together`]). Where the opening drives, the same ride holds its drums back until the exit
/// ([`Reach::Held`], [`HeldBack`]): its notes come up under the outgoing band, and its band arrives as that one
/// leaves. The tight one ([`Reach::Tight`]) is the same hand-off over the last [`TIGHT_LEAD_MS`], where there is no
/// room for a long one: a DJ who cannot lock two drummers swaps them at the end of a phrase.
pub(super) fn filter_ride(p: &Pair) -> Vec<Move> {
    [Reach::Long, Reach::Held, Reach::Tight].into_iter().filter_map(|reach| ride(p, reach)).collect()
}

/// How far a ride reaches back under the outgoing song.
#[derive(Clone, Copy, PartialEq)]
enum Reach {
    Long,
    /// As long, the incoming drums held until the exit.
    Held,
    Tight,
}

impl Reach {
    /// Bars of lead at most, and the most to start on a new outgoing section, of `bar` ms each. A tight ride takes the
    /// whole bars nearest [`TIGHT_LEAD_MS`].
    fn bars(self, bar: f64) -> (f64, f64) {
        match self {
            Reach::Long | Reach::Held => (RIDE_BARS, RIDE_SECTION_BARS),
            Reach::Tight => {
                let bars = (TIGHT_LEAD_MS / bar).round().clamp(1.0, TIGHT_MAX_BARS);
                (bars, bars)
            }
        }
    }

    /// The lead's length, ms: the least and the most.
    fn span_ms(self) -> (f64, f64) {
        match self {
            Reach::Long | Reach::Held => (RIDE_MIN_MS, RIDE_MAX_MS),
            Reach::Tight => (TIGHT_MIN_MS, TIGHT_MAX_MS),
        }
    }

    /// Bars of outro the outgoing song plays out after it leaves, at most.
    fn tail_bars(self) -> f64 {
        match self {
            Reach::Long | Reach::Held => RIDE_TAIL_BARS,
            Reach::Tight => 1.0,
        }
    }

    /// The most of the incoming opening left out for its arrival to land on the exit, ms: a tight ride plays an
    /// opening whole unless it is about as long as the lead.
    fn skip_ms(self, bar: f64) -> f64 {
        match self {
            Reach::Long | Reach::Held => MAX_SKIP_MS as f64,
            Reach::Tight => bar.min(MAX_SKIP_MS as f64),
        }
    }
}

/// Even when no words were timed, a sustained foreground part can be
/// a singer. One bright hit or a quiet backing part isn't enough.
fn drum_limit(b: &TrackAnalysis) -> Option<f64> {
    if b.vocal_end_ms > 0 {
        return Some(b.vocal_start_ms as f64);
    }
    b.intro_bars.windows(2)
        .find(|bars| bars.iter().all(|bar| bar.voice >= 0.75 && bar.level_db >= EFFECT_SOURCE_DB))
        .map(|bars| bars[0].start_ms as f64)
}

fn ride(p: &Pair, reach: Reach) -> Option<Move> {
    let (a, b, s) = (p.a, p.b?, p.s);
    if !s.filter_effects {
        return None;
    }
    let (beat, on_grid) = beat_of(a)?;
    let bar = bar_beats(a) as f64 * beat;
    let (tight, held) = (reach == Reach::Tight, reach == Reach::Held);
    let ((bars, section_bars), (mut min_ms, max_ms)) = (reach.bars(bar), reach.span_ms());
    let (music, _) = entry(Some(b), p.room.in_dur);
    let arrival = [(b.drop_ms, "its drop"), (b.intro_end_ms, "the end of its intro")].into_iter().find(|&(t, _)| t as f64 > music);
    // A quiet pickup has little beat to line up. Let it run its full
    // length so the first strong bar lands exactly as the old one leaves.
    let pickup = arrival.is_some_and(|(t, _)| !tight && (TIGHT_MAX_MS..=max_ms).contains(&(t as f64 - music))
        && bridge::pickup_rise(b, music as i64, t).is_some_and(|db| db >= DROP_DB));
    if pickup {
        min_ms = TIGHT_MAX_MS;
    }
    // The separator also takes the consonants out of a voice. Let the instrumental lead
    // finish a bar early when that gives us the first line intact.
    let first = if held { drum_limit(b) } else { None };
    if first.is_some_and(|t| t - music < min_ms + bar) {
        min_ms = (min_ms - bar).max(TIGHT_MAX_MS);
    }
    let ending = Ending::of(a, p.room.out_dur);
    // A quick hand-off needs the band still playing in every bar it works on, not only on the whole.
    let playing = |x: f64| if tight { sounding(a, x - min_ms, x) } else { alive(a, x - min_ms, x) };
    let mut x = leave(a, p.room.out_dur, beat, 0.0, 0.0, |x| x - min_ms >= a.silence_start_ms as f64 && x + beat <= p.room.out_dur as f64 && playing(x))?;
    // A reverb crossing needs three beats of tail. A quiet pickup
    // already plays under the last word. Leave its first hit until
    // the word ends, even in an incomplete final bar.
    if pickup && x.word {
        x.at = x.at.max(a.vocal_end_ms.min(p.room.out_dur - MIN_FADE_MS) as f64);
    }
    // Leave one beat between the two lines to allow for pickups and the word detector's resolution.
    let room = |bars: f64| (bars * bar).min(max_ms).min(p.room.max_len as f64 - bar).min(x.at - a.silence_start_ms as f64);
    let voices = |from: f64| {
        let room = match (a.vocal_end_ms > 0, b.vocal_end_ms > 0) {
            (true, true) => b.vocal_start_ms as f64 - from - beat + (x.at - vocal_release(a) as f64),
            _ => f64::MAX,
        };
        first.map_or(room, |t| room.min(t - from))
    };
    let whole = |ms: f64| (ms / bar).floor() * bar;
    // The ride starts where a new section of the outgoing song does, as it moves into it, when one starts from
    // [`RIDE_PHRASE_BARS`] short of the `most` a ride takes to `upto` before the exit and `fits`: the longest such
    // lead; else `most` itself.
    let phrases: Vec<f64> = phrase::sections(&a.outro_bars, false).into_iter().map(|i| x.at - a.outro_bars[i].start_ms as f64).collect();
    let phrased = |most: f64, upto: f64, fits: &dyn Fn(f64) -> bool| {
        let near = |l: f64| l >= min_ms.max(most - RIDE_PHRASE_BARS * bar - 0.5 * beat) && l <= upto.max(most) + 0.5 * beat;
        phrases.iter().copied().filter(|&l| near(l) && fits(l)).fold(None, |m: Option<f64>, l| Some(m.map_or(l, |m| m.max(l)))).unwrap_or(most)
    };
    // Where the incoming song arrives (its drop, else the end of its intro) lands on the exit, the song started that
    // far before it, when its opening holds the lead with no more than the skip cap of it left out.
    let landed = arrival.and_then(|(t, what)| {
        let t = t as f64;
        let fits = |lead: f64| t - lead - music <= reach.skip_ms(bar) && !sings_before(b, (t - lead).round()) && voices(t - lead) >= lead;
        if pickup && t - music <= room(section_bars) && fits(t - music) {
            return Some((music, t - music, what));
        }
        let lead = phrased(whole(room(bars).min(t - music)), room(section_bars).min(t - music), &fits);
        // A lead on a section may be up to half a beat more than the song has before it arrives: it starts at its top.
        (lead >= min_ms && fits(lead)).then_some(((t - lead).max(0.0), lead, what))
    });
    let (from, lead, lands) = match landed {
        Some((from, lead, what)) => (from, lead, Some(what)),
        None => (music, phrased(whole(room(bars).min(voices(music))), room(section_bars).min(voices(music)), &|l| l <= voices(music)), None),
    };
    if lead < min_ms || (p.room.in_dur as f64) - from < 2.0 * lead {
        return None;
    }
    // The outro after the exit, played out: to the end of the music, a beat to two bars.
    let tail_bars = if pickup && landed.is_some() { 1.0 } else { reach.tail_bars() };
    let outro = (ending.music_end - x.at).clamp(beat, tail_bars * bar).min(p.room.out_dur as f64 - x.at);
    // A section marker may still be in the quiet pickup. Start that
    // pickup earlier by whole outgoing bars so the band arrives near
    // the exchange. Keep explicit drops, the cue and both lines intact.
    let rise = if landed.is_some() && b.drop_ms as f64 <= music && !tight {
        let limit = room(bars).min(voices(from)).min(p.room.max_len as f64 - outro);
        let at = from + lead;
        bar_at(&b.intro_bars, at).filter(|x| x.level_db <= EFFECT_SOURCE_DB).and_then(|pickup| {
            let loud = b.intro_bars.iter().find(|y| y.start_ms as f64 > at && y.level_db >= EFFECT_SOURCE_DB && y.level_db - pickup.level_db >= DROP_DB)?;
            let target = loud.start_ms as f64 - from;
            // Allow one more bar if the outgoing band itself fades
            // before the exit. The vocal and duration limits still apply.
            let fading = bar_at(&a.outro_bars, x.at - beat).is_some_and(|b| b.level_db < LOUD_DB);
            let longer = lead + whole((target + bar * if fading { 1.5 } else { 0.5 }).min(limit) - lead);
            (longer > lead && (longer - target).abs() <= bar && (p.room.in_dur as f64) - from >= 2.0 * longer).then_some(longer)
        })
    } else {
        None
    };
    let (lead, lands) = rise.map_or((lead, lands), |len| (len, Some("the rise out of its intro")));
    // A long ride can put the incoming kick anywhere in the outgoing
    // bar. Keep an existing drop/section cue. Otherwise shorten the lead
    // to the preceding downbeat, never skipping any more of either song.
    let landing = from + lead;
    let outgoing_kick = bar_at(&a.outro_bars, x.at - beat).is_some_and(kick);
    let downbeat = beat_of(b).filter(|&(_, grid)| grid && on_grid && s.bass_swap && outgoing_kick && !x.word && !p.by_beats).and_then(|(next, _)| {
        let grid = Bars::entering(b, next).before(landing + 1.0);
        let old = attack(&a.outro_beats, x.at)?;
        let new = attack(&b.intro_beats, grid)?;
        // Keep the outgoing exit fixed, adjusting the length of the lead
        // for the two attacks' offsets from their predicted positions.
        let at = new - (old - x.at);
        let keeps_cue = (grid - landing).abs() <= 2.0 || lands.is_none();
        (keeps_cue && at - from >= min_ms && at <= landing + 1.0
            && in_grid((a.outro_grid_from_ms, a.outro_grid_to_ms), x.at - beat, x.at, beat)
            && in_grid((b.intro_grid_from_ms, b.intro_grid_to_ms), at - next, at + next, next)
            && bar_at(&b.intro_bars, at + 0.5 * next).is_some_and(kick)).then_some((at, next))
    });
    let lead = downbeat.map_or(lead, |(at, _)| (at - from).min(lead));
    let start = x.at - lead;
    let kicks = downbeat.is_some() || (s.bass_swap && outgoing_kick
        && mean_over(&b.intro_bars, from + lead - bar, from + lead + bar, |x| if kick(x) { 1.0 } else { 0.0 }).is_some_and(|k| k >= 0.5));
    // The lead reserves one bar for the exit. A long tail may use a
    // second bar only if the chosen phrase left room for it.
    let dur = (lead + outro).min(p.room.max_len as f64);
    let mut m = blank(TransitionKind::FilterRide, start.round() as i64, from.round() as i64, dur.round() as i64, String::new());
    let ms = |t: f64| t.round() as i64;
    // Over the outgoing voice the incoming one stays thinner, longer.
    let over_voice = sings_after(a, start);
    let from = if kicks { HANDOFF_IN_HZ } else if over_voice { RIDE_IN_SUNG_HZ } else { RIDE_IN_HZ };
    // Thin and low at first, so its groove is heard against the outgoing one only in the last bars: the fader on a
    // sine-squared curve, the high-pass opening as its beat arrives (its first bar with a kick, in the lead's middle
    // half), else over the second half.
    let start_in = m.in_start_ms as f64;
    let beat_in = b.intro_bars.iter().filter(|x| kick(x)).map(|x| x.start_ms as f64 - start_in).find(|&d| d >= -0.5 * bar);
    let opens = beat_in.filter(|&d| d >= 0.25 * lead && d <= 0.75 * lead).unwrap_or((0.5 * lead / bar).floor() * bar);
    // Across a tempo gap the two kick trains line up only once. Give the
    // new one the whole downbeat and close the old hats over the next beat.
    let (len, swap, open, close) = if let Some((_, next)) = downbeat {
        let len = 0.75 * beat.min(next);
        (len, lead - len, lead - 0.25 * next, (lead + next).min(dur))
    } else {
        let len = bar.min(2.0 * (dur - lead));
        (len, (lead - 0.5 * len).max(0.0), lead, dur)
    };
    m.in_high_pass = Some(Sweep { start_ms: ms(opens.min(open)), end_ms: ms(open), from_hz: from, to_hz: OPEN_HP_HZ });
    (m.in_fade_start_ms, m.in_fade_end_ms) = (0, ms(lead));
    m.fade_curve = FadeCurve::SineSquared;
    if s.bass_swap {
        m.bass_swap = Some(BassSwap { at_ms: ms(swap), len_ms: ms(swap + len) - ms(swap), cut_hz: RIDE_SWAP_HZ });
    }
    m.low_pass = Some(Sweep { start_ms: ms(lead), end_ms: ms(close), from_hz: SWEEP_FROM_HZ, to_hz: RIDE_OUT_TO_HZ });
    (m.out_fade_start_ms, m.out_fade_end_ms) = (ms(lead - bar), ms(dur));
    m.in_gain_db = loudness_trim(Some(a), Some(b), s);
    if held {
        // The drums come in at the exit: on the incoming song's own beat nearest it where one was measured, a moment
        // ahead so the hit is whole.
        let exit = start_in + lead;
        let near = beat_of(b).map_or(0.0, |(next, _)| 0.5 * next);
        let beats = b.intro_beats.iter().filter(|x| x.sure).map(|x| x.at_ms as f64)
            .filter(|&t| (t - exit).abs() <= near && !sings_before(b, t));
        let on_beat = beats.min_by(|x, y| (x - exit).abs().total_cmp(&(y - exit).abs()));
        let at = on_beat.map_or(lead, |t| t - start_in - DRUMS_AHEAD_MS);
        let at = first.map_or(at, |t| at.min(t - start_in - DRUMS_AHEAD_MS));
        m.held_back = Some(HeldBack { part: Part::Drums, from_ms: 0, at_ms: ms(at), db: DRUMS_HELD_DB });
    }
    let what = match (downbeat, kicks, tight) {
        (Some(_), _, _) => "downbeat bass hand-off",
        (_, true, _) => "bass hand-off",
        (_, _, true) => "tight filter ride",
        _ => "filter ride",
    };
    let place = if x.word { ", off its last word" } else if x.on_line { ", on the outro phrase" } else { "" };
    let landing = lands.map_or(String::new(), |what| format!(", {what} on the exit"));
    m.reason = format!("{what} over {:.0} bars{place}{landing}{}", lead / bar, tail(p.why_not));
    // Notes in clashing keys are not blended for bars: the incoming song plays in a key that fits and glides back to
    // its own after, where it can. Where it cannot, its drums are not held: what the hold leaves is all notes.
    if let Some(st) = key_shift(a, b).filter(|_| !tight && s.keep_pitch) {
        in_key(&mut m, st, b, p.room.in_dur, p.s.style);
    }
    if held && m.in_key.is_none() && camelot_dist(a, b).is_some_and(|d| d >= KEY_CLASH) {
        return None;
    }
    let worth = if kicks { HANDOFF_WORTH } else { RIDE_WORTH } + RIDE_LENGTH_WORTH * lead / 1000.0 + if lands.is_some() { RIDE_LANDING_WORTH } else { 0.0 };
    Some(Move { plan: m, worth: worth - if on_grid { 0.0 } else { OFF_GRID_COST } })
}

/// Decide on the final faders. Opening a quiet pickup sooner or carrying the ending on
/// under it can change which drummer is louder and whether the hold helps at all.
pub(super) fn score_grooves(m: &mut Move, a: &TrackAnalysis, b: &TrackAnalysis) -> f64 {
    let (held, whole) = groove_times(&m.plan, a, b);
    if m.plan.held_back.is_none() {
        return whole;
    }
    if whole - held < DRUMS_HELD_MIN_S {
        m.plan.held_back = None;
        return whole;
    }
    m.plan.reason += ", incoming drums held to the handoff";
    m.worth += DRUMS_HELD_WORTH;
    held
}

/// A ride's lead under the outgoing song: up to eight bars (twelve to start on a section), within 8 to 20 s.
const RIDE_BARS: f64 = 8.0;
const RIDE_MAX_MS: f64 = 20_000.0;
const RIDE_MIN_MS: f64 = 8_000.0;
/// The floor a held drum hit is taken to ([`HeldBack`]).
const DRUMS_HELD_DB: f32 = -24.0;
/// What the hold takes off the opening's beat as it is heard: on 36 library songs its hits fell 12 dB (the middle
/// half 10 to 13) for 4 dB of level.
const DRUMS_HELD_BEAT_DB: f64 = -12.0;
/// The drums come in this long before the beat they come in on, its attack with them.
const DRUMS_AHEAD_MS: f64 = 15.0;
/// The hold against the same ride without it: for it where it takes this long of two grooves together away, against
/// it where the opening has no beat in the way. A song whole is better than one held for nothing.
const DRUMS_HELD_WORTH: f64 = 0.05;
const DRUMS_HELD_MIN_S: f64 = 1.0;
/// A tight ride's lead: the whole bars nearest 4 s (two at 120 BPM), four at most, within 2.5 to 6 s.
const TIGHT_LEAD_MS: f64 = 4_000.0;
const TIGHT_MAX_BARS: f64 = 4.0;
const TIGHT_MAX_MS: f64 = 6_000.0;
const TIGHT_MIN_MS: f64 = 2_500.0;
/// Bars a ride may be shorter than its room to start on a new outgoing section, and the most it may take to.
const RIDE_PHRASE_BARS: f64 = 2.0;
const RIDE_SECTION_BARS: f64 = 12.0;
/// Bars of outro the outgoing song plays out after a long ride leaves, at most.
const RIDE_TAIL_BARS: f64 = 2.0;
/// Per second of lead: the longer two songs ride together, the more it sounds like one set.
const RIDE_LENGTH_WORTH: f64 = 0.05;
/// The incoming song arriving (its drop, the end of its intro) as the outgoing one leaves.
const RIDE_LANDING_WORTH: f64 = 0.3;
/// Where the outgoing low-pass closes, two octaves over the swap's cut: lower, what is left between the two is a lone
/// band, heard as a tone.
const RIDE_OUT_TO_HZ: f32 = 800.0;
const RIDE_IN_HZ: f32 = 1_200.0;
/// The incoming high-pass under the outgoing voice: the incoming song kept thinner, longer.
const RIDE_IN_SUNG_HZ: f32 = 2_400.0;
const HANDOFF_IN_HZ: f32 = 900.0;
/// A high-pass this low has opened.
const OPEN_HP_HZ: f32 = 20.0;
const RIDE_SWAP_HZ: f32 = 200.0;

/// Melt, Smooth's filter ride (automix-software.md B6, softened): over the outgoing song's last bars it darkens
/// slowly through a low-pass while the incoming song comes up thin through a high-pass that opens, the lows changing
/// hands over a bar in the middle, so two grooves at different tempos overlap only in bands that do not crowd each
/// other, and nothing moves quickly. Not over two voices.
pub(super) fn melt(p: &Pair) -> Option<Move> {
    let (a, b, s) = (p.a, p.b?, p.s);
    if !s.filter_effects {
        return None;
    }
    let (beat, on_grid) = beat_of(a)?;
    let len = (MELT_BEATS * beat).min(MELT_MAX_MS).min(p.room.max_len as f64);
    let x = exits(a, p.room.out_dur, beat, 0.0, 0.0).into_iter().find(|x| alive(a, x.at - len, x.at))?;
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

/// A Smooth handover crosses around a downbeat after the last line, or,
/// where the singing runs to the song's stop or end, at its last word.
struct Crossing {
    at: f64,
    fall: f64,
    word: bool,
    on_line: bool,
    /// What placing it costs: a downbeat off a trusted grid may be wrong; a last word is wherever it falls.
    cost: f64,
}

fn crossing(a: &TrackAnalysis, out_dur: i64, beat: f64, on_grid: bool) -> Option<Crossing> {
    let x = leave(a, out_dur, beat, beat, 2.0 * beat, |_| true)?;
    let at = if x.word { x.at } else { x.at - beat };
    let mut fall = 2.0 * beat;
    let line = through_line(a) as f64;
    if line > at + fall {
        // At the file's end last_word leaves three beats. Use the
        // third for the release instead of cutting the send early.
        // A timed word still gets the full hold of a plain fade.
        if !x.word || !a.vocals.is_empty() || line > at + 3.0 * beat || line > out_dur as f64 {
            return None;
        }
        fall = (3.0 * beat).min(out_dur as f64 - at);
    }
    let cost = if x.word || on_grid { 0.0 } else { OFF_GRID_COST };
    Some(Crossing { at, fall, word: x.word, on_line: x.on_line, cost })
}

impl Crossing {
    fn reason(&self) -> &'static str {
        match (self.word, self.on_line) {
            (true, _) => ", off its last word",
            (false, true) => ", on the outro phrase",
            (false, false) => "",
        }
    }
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

/// Which of Smooth's crossings suits a pair: into an opening on a kick, the next song rises from below; into a softer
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

/// What one of Smooth's crossings is worth for a pair, `fit` the one that suits it.
fn crossing_worth(fit: bool, x: &Crossing) -> f64 {
    CROSSING_WORTH + if fit { SUITS_WORTH } else { 0.0 } - x.cost
}

/// A transition centred on the crossing `x`: the outgoing song falls over its two beats as the incoming one, coming in
/// at `at`, rises over them, equal-power, with a tail after them within the outgoing song and as much before, so a
/// loudness match glides through evenly. Also what an effect takes in: the last word, or the groove's last beat, and
/// the fall. None where it does not fit.
fn centred(p: &Pair, kind: TransitionKind, x: &Crossing, beat: f64, at: f64) -> Option<(TransitionPlan, Window)> {
    let a = p.a;
    let middle = x.at + beat;
    let ring = CROSSING_TAIL_MS.max(bar_beats(a) as f64 * beat).min(p.room.out_dur as f64 - middle);
    let (start, dur) = (middle - ring, 2.0 * ring);
    if ring < 2.0 * beat || dur > p.room.max_len as f64 || (p.room.in_dur as f64) - at < 2.0 * dur || start < a.silence_start_ms as f64 {
        return None;
    }
    let ms = |t: f64| (t - start).round() as i64;
    let mut m = handover(kind, start, x.at - start, at, dur);
    let end = ms(x.at + x.fall).min(p.room.out_dur - m.out_start_ms);
    (m.out_fade_start_ms, m.out_fade_end_ms) = (ms(x.at), end);
    (m.in_fade_start_ms, m.in_fade_end_ms) = (ms(x.at), end);
    m.in_gain_db = loudness_trim(Some(a), p.b, p.s);
    let sent = if x.word { 2.0 * beat } else { beat };
    Some((m, Window { start_ms: ms(x.at - sent), end_ms: end }))
}

/// The tail heard after a centred crossing.
const CROSSING_TAIL_MS: f64 = 4_000.0;

/// Afterglow, Smooth's dissolve (B13, softened): a centred crossing whose outgoing song falls into a long, soft reverb
/// that washes on over the incoming one: the grooves overlap only as one falls and the other comes up. Off a last
/// word, the word rings into the reverb.
pub(super) fn afterglow(p: &Pair) -> Option<Move> {
    let (a, b) = (p.a, p.b?);
    if !p.s.filter_effects {
        return None;
    }
    let (beat, on_grid) = beat_of(a)?;
    let x = crossing(a, p.room.out_dur, beat, on_grid)?;
    let (_, at) = entry(Some(b), p.room.in_dur);
    let (mut m, send) = centred(p, TransitionKind::ReverbWash, &x, beat, at)?;
    // If the drums leave a reply exposed, let the reverb catch the
    // pickup beat alone and cross the two voices on the downbeat.
    if !x.word && vocal_release(a) as f64 > x.at && sings_before(b, at + 2.0 * beat) {
        let downbeat = m.in_delay_ms + beat.round() as i64;
        m.out_fade_start_ms = downbeat;
        m.in_delay_ms = downbeat;
        m.in_fade_start_ms = downbeat;
    }
    m.reverb = Some(glow_room(send, Some(b), m.in_start_ms));
    ring_room(&mut m, p.room);
    m.reason = format!("afterglow into the next song{}{}", x.reason(), tail(p.why_not));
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
    m.reverb = Some(Reverb { send, decay_s: 6.0, wet_db: 0.0, phrase_db: None, landing_db: None, fill_break: true, low_cut_hz: REVERB_LOW_CUT_HZ });
}

/// A matched beat usually covers the breakdown. Catch only the last
/// full bar if the other deck will still be down when the beat stops.
fn carry_stop(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) {
    let incoming = |t: i64| bar_at(&b.intro_bars, m.in_start_ms as f64 + m.in_song_ms(t as f64));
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
                m.reverb = Some(Reverb { send, decay_s: 12.0, wet_db: -3.0, phrase_db: None, landing_db: None, fill_break: true, low_cut_hz: REVERB_LOW_CUT_HZ });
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
    Reverb { send, decay_s, wet_db, phrase_db: None, landing_db: None, fill_break: false, low_cut_hz: REVERB_LOW_CUT_HZ }
}

/// Rise, Smooth's way under a last line: the incoming song comes up from below, low-passed, while the outgoing song
/// sings on; the lows change hands over a bar at the middle, and at the crossing the outgoing song falls over two
/// beats as the incoming one opens out. Never into an opening that sings.
pub(super) fn rise(p: &Pair) -> Option<Move> {
    let (a, b, s) = (p.a, p.b?, p.s);
    if !s.filter_effects {
        return None;
    }
    let (beat, on_grid) = beat_of(a)?;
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
    m.reason = format!("rise over {:.0} s{}{}", dur / 1000.0, x.reason(), tail(p.why_not));
    Some(Move { plan: m, worth: crossing_worth(suits(b, at) == Suits::Rise, &x) })
}

/// A rise's length before its crossing: 16 beats, within 5 to 10 s.
const RISE_BEATS: f64 = 16.0;
const RISE_MAX_MS: f64 = 10_000.0;
const RISE_MIN_MS: f64 = 5_000.0;
/// Where the incoming low-pass starts opening from: its bass and kick, under the outgoing voice.
const RISE_IN_HZ: f32 = 250.0;

/// Brake (B14): a loud outgoing song stops like a turntable switched off, on a downbeat after its last line, over
/// four beats, and the incoming song comes in under its last one, its highs opening over its first bar, so it rises
/// out of the stop rather than slamming in. Only into an opening that hits.
pub(super) fn brake(p: &Pair) -> Option<Move> {
    let (a, b, s) = (p.a, p.b?, p.s);
    let (beat, on_grid) = beat_of(a)?;
    if !on_grid {
        return None;
    }
    let bar = bar_beats(a) as f64 * beat;
    let stop = BRAKE_BEATS * beat;
    let land = beat + stop - beat;
    // A bar after it lands at least, up to BRAKE_IN_BARS within the song, for the loudness match to let go over.
    let shortest = land + bar;
    if shortest > p.room.max_len as f64 {
        return None;
    }
    let fits = |x: &Exit| x.at - beat + shortest <= p.room.out_dur as f64 && bar_at(&a.outro_bars, x.at - beat).is_some_and(|b| b.level_db >= LOUD_DB);
    let x = exits(a, p.room.out_dur, beat, stop, beat).into_iter().find(fits)?;
    let dur = (land + BRAKE_IN_BARS * bar).min(p.room.out_dur as f64 - (x.at - beat)).min(p.room.max_len as f64);
    let (_, at) = entry(Some(b), p.room.in_dur);
    // The bar it bursts in on hits, not one after it.
    if !bursts_in(b, at) || (p.room.in_dur as f64) - at < 2.0 * dur {
        return None;
    }
    let mut m = handover(TransitionKind::Brake, x.at - beat, land, at, dur);
    m.brake = Some(Brake { start_ms: beat.round() as i64, len_ms: stop.round() as i64 });
    (m.out_fade_start_ms, m.out_fade_end_ms) = (beat.round() as i64, (beat + stop).round() as i64);
    (m.in_fade_start_ms, m.in_fade_end_ms) = (land.round() as i64, (land + 0.5 * beat).round() as i64);
    m.in_low_pass = Some(Sweep { start_ms: land.round() as i64, end_ms: (land + bar).round() as i64, from_hz: BRAKE_IN_HZ, to_hz: SWEEP_FROM_HZ });
    m.in_gain_db = loudness_trim(Some(a), Some(b), s);
    m.reason = format!("brake over {BRAKE_BEATS:.0} beats into a hit{}", tail(p.why_not));
    Some(Move { plan: m, worth: BRAKE_WORTH })
}

const BRAKE_BEATS: f64 = 4.0;
/// The incoming low-pass after a brake opens from here, Hz, and the mix runs on up to this many bars after it lands.
const BRAKE_IN_HZ: f32 = 800.0;
const BRAKE_IN_BARS: f64 = 2.0;

/// Reverb wash (B13): the outgoing song swells into a reverb on its last bar and falls on a downbeat after its last
/// line, the tail ringing on while a calmer incoming song (an energy drop, or a beatless opening) swells in under it.
pub(super) fn reverb_wash(p: &Pair) -> Option<Move> {
    let (a, b, s) = (p.a, p.b?, p.s);
    if !s.filter_effects {
        return None;
    }
    let (beat, _) = beat_of(a)?;
    let bar = bar_beats(a) as f64 * beat;
    let land = bar + beat;
    let dur = (land + REVERB_IN_BARS * bar).max(bar + REVERB_DECAY_S as f64 * 1000.0);
    let x = exits(a, p.room.out_dur, beat, 2.0 * beat, beat).into_iter().find(|x| x.at - bar + dur <= p.room.out_dur as f64)?;
    let (_, at) = entry(Some(b), p.room.in_dur);
    let calmer = entry_gap(a, Some(b), x.at, beat, at).is_some_and(|g| g <= -DROP_DB) || beatless_head(b).is_some();
    if !calmer || dur > p.room.max_len as f64 || (p.room.in_dur as f64) - at < 2.0 * dur {
        return None;
    }
    let mut m = handover(TransitionKind::ReverbWash, x.at - bar, land, at, dur);
    m.reverb = Some(Reverb { send: Window { start_ms: (bar - 2.0 * beat).round() as i64, end_ms: (bar + 2.0 * beat).round() as i64 }, decay_s: REVERB_DECAY_S, wet_db: REVERB_WET_DB, phrase_db: None, landing_db: None, fill_break: false, low_cut_hz: REVERB_LOW_CUT_HZ });
    (m.out_fade_start_ms, m.out_fade_end_ms) = (bar.round() as i64, (bar + 2.0 * beat).round() as i64);
    (m.in_fade_start_ms, m.in_fade_end_ms) = (land.round() as i64, (land + REVERB_IN_BARS * bar).round() as i64);
    m.in_gain_db = loudness_trim(Some(a), Some(b), s);
    ring_room(&mut m, p.room);
    m.reason = format!("reverb wash into a calmer song{}", tail(p.why_not));
    Some(Move { plan: m, worth: REVERB_WORTH })
}

const REVERB_DECAY_S: f32 = 3.5;

/// A reverb's room to ring: the mix runs on at least [`RING_MS_PER_DECAY_S`] a second of its decay past its send's end,
/// the outgoing song gone or not, so it rings on by itself before the mixer fades it over the last half of that; within
/// the longest mix and what the incoming song has. Nothing else moves.
fn ring_room(m: &mut TransitionPlan, room: Room) {
    let Some(r) = m.reverb else { return };
    let has = m.in_delay_ms + ((room.in_dur - m.in_start_ms) as f64 / m.tempo_ratio.max(1e-3)).floor() as i64;
    m.lengthen(ring_end(r).min(room.max_len).min(has));
}

pub(super) fn ring_end(r: Reverb) -> i64 {
    r.send.end_ms + (r.decay_s as f64 * RING_MS_PER_DECAY_S).round() as i64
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
    groove_times(m, a, b).0
}

/// Seconds together as planned and with the full incoming beat. Use the same
/// clocks and faders for both, including when a hold brings the beats closer.
fn groove_times(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> (f64, f64) {
    if m.kind.beat_matched() || m.kind == TransitionKind::LoopRamp {
        return (0.0, 0.0);
    }
    let gains = fader_gains(m, 0.0, 0.0);
    let groove = |bars: &[BarProfile], at: f64, gain: f64| {
        let heard = |x: &BarProfile| x.level_db as f64 + 20.0 * gain.max(1e-6).log10();
        bar_at(bars, at).filter(|x| x.pulse > BEATLESS_PULSE).map(heard).filter(|&db| db >= AUDIBLE_DB as f64)
    };
    let end = m.out_heard_until_ms().min(m.duration_ms as f64);
    let mut t = m.in_heard_ms() as f64;
    let (mut planned, mut whole) = (0.0, 0.0);
    while t < end {
        let step = (end - t).min(GROOVE_STEP_MS);
        let mid = t + 0.5 * step;
        let (out, inc) = gains(mid);
        let old = groove(&a.outro_bars, m.out_start_ms as f64 + m.out_heard_ms(mid), out);
        let new = groove(&b.intro_bars, m.in_start_ms as f64 + m.in_song_ms(mid), inc);
        if let Some((old, new)) = old.zip(new) {
            let near = |db: f64| db >= AUDIBLE_DB as f64 && (old - db).abs() <= GROOVE_NEAR_DB;
            let held = m.held_back.is_some_and(|d| d.part == Part::Drums && mid < d.at_ms as f64);
            if near(new) {
                whole += step;
            }
            if near(if held { new + DRUMS_HELD_BEAT_DB } else { new }) {
                planned += step;
            }
        }
        t += step;
    }
    (planned / 1000.0, whole / 1000.0)
}

const GROOVE_NEAR_DB: f64 = 9.0;
const GROOVE_STEP_MS: f64 = 100.0;

/// Whether somebody sings at `ms` of a song, by its singers' own level there, about as loud as a lead is; None where nobody
/// has listened for them.
fn heard_singing(song: &TrackAnalysis, end: Option<&Edge>, tail: bool, ms: f64) -> Option<bool> {
    let voice = end?.part(super::ear::VOICE);
    let from = if tail { (song.duration_ms - voice.len() as i64 * Edge::LEVEL_MS).max(0) } else { 0 };
    let i = (ms - from as f64) / Edge::LEVEL_MS as f64;
    if i < 0.0 || i as usize >= voice.len() {
        return None;
    }
    // A breath between two words is not the end of the line.
    let near = &voice[(i as usize).saturating_sub(1)..(i as usize + 2).min(voice.len())];
    near.iter().min().map(|&l| -0.5 * f32::from(l) >= song.lufs - LEAD_UNDER_DB)
}

/// How far under its song's loudness a lead still sings, dB.
const LEAD_UNDER_DB: f32 = 13.0;

/// Whether the next song's lead sings at `wall` ms of the mix, told as [`both_lead`] tells it.
pub(super) fn next_leads(m: &TransitionPlan, b: &TrackAnalysis, wall: f64) -> bool {
    let y = m.in_start_ms as f64 + m.in_song_ms(wall);
    heard_singing(b, b.head.as_ref(), false, y).unwrap_or_else(|| lead_at(b, &b.intro_bars, y))
}

/// Whether both songs' leads sing at `wall` ms of the mix.
pub(super) fn both_lead(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, wall: f64) -> bool {
    let x = m.out_start_ms as f64 + m.out_heard_ms(wall);
    let y = m.in_start_ms as f64 + m.in_song_ms(wall);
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
    if release <= m.out_start_ms || !sings_before(b, m.in_start_ms as f64 + m.in_song_ms(m.duration_ms as f64)) {
        return 0.0;
    }
    let end = m.out_heard_until_ms().min(m.out_fade_end_ms as f64);
    // A singer held back is not heard until then.
    let from = m.held_back.filter(|h| h.part == Part::Voice).map_or(m.in_heard_ms(), |h| h.at_ms) as f64;
    let mut t = from;
    let mut both = 0.0;
    let resolution = if a.vocals.is_empty() && b.vocals.is_empty() { 125.0 } else { 50.0 };
    while t < end {
        let step = (end - t).min(resolution);
        let mid = t + step * 0.5;
        if both_lead(m, a, b, mid) {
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
    Some(Move { plan, worth: HANDOFF_WORTH })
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
        let y = m.in_start_ms as f64 + m.in_song_ms(t);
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

/// The loop tempo ramp (automix-software.md B8, BitChord's loop mix done the Ishizaki way): for tempos too far apart
/// to stretch one to the other, the outgoing song loops its last clean bars (instrumental, steady, with drums) and,
/// alone, glides at most [`RAMP_PCT_PER_BAR`] a bar to a tempo between the two, where neither is more than half the
/// gap from its own; the incoming song comes in on a downbeat of the loop at that tempo, locked, over
/// [`RAMP_BLEND_BARS`], the loop darkening as it comes (a low-pass rolling to [`RAMP_ROLL_HZ`], each play unlike the
/// last), the lows changing hands on a downbeat at the middle and the loop draining through a rising high-pass; after it, the incoming song eases back to its own tempo at [`EASE_PCT_PER_BEAT`].
pub(super) fn loop_ramp(p: &Pair) -> Option<Move> {
    let (a, b, s) = (p.a, p.b?, p.s);
    if p.by_beats || !grid_ok(a) || !grid_ok(b) || !s.keep_pitch || !s.beat_match || bar_beats(a) != bar_beats(b) {
        return None;
    }
    // Two tempos, the incoming one folded to the outgoing one's octave, far enough apart that a stretch cannot meet
    // them and near enough to glide; clashing keys only where a key shift brings them together.
    let b_bpm = fold(a.bpm, b.bpm);
    let gap = (b_bpm.max(a.bpm) / b_bpm.min(a.bpm) - 1.0) * 100.0;
    let shift = key_shift(a, b);
    if !(RAMP_MIN_GAP_PCT..=super::SPLIT_MAX_PCT).contains(&gap) || camelot_dist(a, b).is_some_and(|d| d >= KEY_CLASH) && shift.is_none() {
        return None;
    }
    let (to_a, to_b) = shared_tempo(a.bpm / b_bpm, tempo_limit(s))?;
    let meet = a.bpm * to_a;
    let (beat, bpb) = (60_000.0 / a.bpm, bar_beats(a));
    let bar = bpb as f64 * beat;
    // A clean loop of 8 bars after the last line, before the song leaves or turns quiet, or of 4, where its plays allow
    // (a shorter loop repeats more).
    let ending = Ending::of(a, p.room.out_dur);
    let quiet = (a.mixramp_end_ms > a.silence_start_ms).then_some(a.mixramp_end_ms as f64);
    let end = quiet.map_or(ending.leave(0.0), |q| q.min(ending.leave(0.0)));
    let last = Bars::leaving(a, beat).before(end);
    // Where the outgoing grid holds and its beats were measured: a constant grid laid over bars it does not hold for
    // drifts off them.
    let out_kept = steady_run(&cleaned(&a.outro_beats)).to_vec();
    let gridded = |from: f64, to: f64| {
        in_grid((a.outro_grid_from_ms, a.outro_grid_to_ms), from, to, beat) && measured_or_beatless(&a.outro_bars, &a.outro_beats, &out_kept, from, to, bar, |_, _| false)
    };
    let clean = |from: f64, bars: usize| {
        !sings_after(a, from)
            && loopable(a, from, bars, bar, |x| x.pulse >= KICK_PULSE && x.level_db >= LOOP_LEVEL_DB)
            && seamless(&a.outro_bars, from, bars, bar)
            && gridded(from, from + bars as f64 * bar)
    };
    // The glide, in whole bars at the outgoing tempo; then the first downbeat of the loop after it, and the blend. The
    // song glides over as many of its own bars before the loop as the glide reads (in its grid, and unsung unless the
    // glide stretches a voice no more than [`SUNG_STRETCH_PCT`]); then the loop is heard at most [`MAX_LOOP_PLAYS`]
    // times up to the bass swap, halfway through the blend; after the swap it darkens, drains and fades.
    let glide_bars = ((to_a - 1.0).abs() * 100.0 / RAMP_PCT_PER_BAR).ceil().max(2.0);
    let glide_ms = glide_bars * bar;
    let glided = glide_bars * (1.0 + to_a) / 2.0;
    let played = glided + 1.0 + 0.5 * RAMP_BLEND_BARS;
    let sung_ok = (to_a - 1.0).abs() * 100.0 <= SUNG_STRETCH_PCT;
    let own = |from: f64| {
        (0..=glided.floor() as usize).rev().find(|&k| {
            let start = from - k as f64 * bar;
            start >= a.silence_start_ms as f64 && gridded(start, from) && (sung_ok || !sings_after(a, start))
        })
    };
    // Of the clean slices that skip no more than allowed, the one that goes round most seamlessly; an eight-bar one
    // (heard fewer times) first, as before where seams are not measured, and one nearer the end (less of the song
    // skipped) breaking near ties.
    let rank = |from: f64, l: usize| {
        let back = (last - from) / bar - l as f64;
        seam(&a.outro_bars, from, l, bar).unwrap_or(SEAM_TYPICAL) as f64 + if l == 8 { RAMP_LONG_WORTH } else { 0.0 } - RAMP_BACK_COST * back
    };
    let (from, looped, own) = [8usize, 4]
        .into_iter()
        .flat_map(|l| (l..=EXIT_BARS_BACK as usize + l).map(move |back| (last - back as f64 * bar, l)))
        .filter(|&(from, l)| from >= a.silence_start_ms as f64 && clean(from, l) && ending.skipped(from + l as f64 * bar) <= MAX_SKIP_MS as f64)
        .filter_map(|(from, l)| Some((from, l, own(from)?)))
        .filter(|&(_, l, k)| (played - k as f64) / l as f64 <= MAX_LOOP_PLAYS)
        .max_by(|x, y| rank(x.0, x.1).total_cmp(&rank(y.0, y.1)))?;
    let (loop_ms, own_ms) = (looped as f64 * bar, own as f64 * bar);
    let start = from - own_ms;
    // The incoming song locks on its first downbeat, its pickup (up to a bar) played before it.
    let music = music_start(Some(b), p.room.in_dur) as f64;
    let (beat_b, bar_b) = (60_000.0 / b.bpm, bar_ms(b));
    let at = first_downbeat(b, music, beat_b);
    let pickup = (at - music).min(bar_b);
    if at - music > MAX_SKIP_MS as f64 {
        return None;
    }
    let mut m = blank(TransitionKind::LoopRamp, start.round() as i64, (at - pickup).round() as i64, 0, String::new());
    m.out_loop = Some(OutLoop { at_ms: own_ms.round() as i64, ms: loop_ms.round() as i64, rounds: None });
    m.out_glide = Some(Glide { window: Window { start_ms: 0, end_ms: glide_ms.round() as i64 }, to: to_a });
    let downbeat = (m.out_song_ms(glide_ms) / bar).ceil() * bar;
    let delay = glide_ms + (downbeat - m.out_song_ms(glide_ms)) / to_a;
    let bar_wall = bar / to_a;
    let blend = RAMP_BLEND_BARS * bar_wall;
    let dur = delay + blend;
    if dur > p.room.max_len as f64 || (p.room.in_dur as f64) - at < 2.0 * dur {
        return None;
    }
    // The incoming blend inside its grid, as the outgoing loop is.
    let in_kept = steady_run(&cleaned(&b.intro_beats)).to_vec();
    let in_end = at + blend * to_b;
    if !in_grid((b.intro_grid_from_ms, b.intro_grid_to_ms), at, in_end, beat_b)
        || !measured_or_beatless(&b.intro_bars, &b.intro_beats, &in_kept, at, in_end, bar_b, |_, g1| g1 <= b.silence_start_ms as f64)
    {
        return None;
    }
    m.duration_ms = dur.round() as i64;
    m.in_delay_ms = (delay - pickup / to_b).round() as i64;
    (m.tempo_ratio, m.keep_pitch) = (to_b, true);
    // Back to its own tempo after the mix, no faster than the ease.
    let beats_back = ((to_b - 1.0).abs() * 100.0 / EASE_PCT_PER_BEAT).ceil();
    (m.tempo_ramp_beats, m.tempo_ramp_ms) = (beats_back as i32, (beats_back * 60_000.0 / b.bpm).round() as i64);
    m.fade_curve = FadeCurve::SineSquared;
    let half = delay + 0.5 * blend;
    (m.in_fade_start_ms, m.in_fade_end_ms) = (m.in_delay_ms, (half - bar_wall).round() as i64);
    (m.out_fade_start_ms, m.out_fade_end_ms) = (half.round() as i64, m.duration_ms);
    if s.bass_swap {
        m.bass_swap = Some(BassSwap { at_ms: (half - 0.25 * beat / to_a).round() as i64, len_ms: (0.5 * beat / to_a).round() as i64, cut_hz: BASS_CUT_HZ });
        m.highs_in = Some(HighsIn { at_ms: m.in_delay_ms, len_ms: (half - bar_wall - delay).max(0.0).round() as i64, db: RAMP_HIGHS_DB, hz: RAMP_HIGHS_HZ });
    }
    if s.filter_effects {
        m.low_pass = Some(Sweep { start_ms: m.in_delay_ms, end_ms: half.round() as i64, from_hz: SWEEP_FROM_HZ, to_hz: RAMP_ROLL_HZ });
        let drain = RAMP_DRAIN_BARS * bar_wall;
        m.high_pass = Some(Sweep { start_ms: (dur - drain).round() as i64, end_ms: m.duration_ms, from_hz: RAMP_DRAIN_FROM_HZ, to_hz: RAMP_DRAIN_TO_HZ });
    }
    m.in_gain_db = loudness_trim(Some(a), Some(b), s);
    m.reason = format!(
        "loop ramp: {looped}-bar loop{}{} gliding {:.1} -> {:.1} BPM over {glide_bars:.0} bars, in locked for {RAMP_BLEND_BARS:.0}, back to {:.1} over {beats_back:.0} beats{}",
        if own > 0 { format!(" after {own} bars of its own") } else { String::new() },
        seam(&a.outro_bars, from, looped, bar).map_or(String::new(), |s| format!(", seam {s:.2}")),
        a.bpm,
        meet,
        b.bpm,
        tail(p.why_not)
    );
    if shift.is_some_and(|st| !in_key(&mut m, st, b, p.room.in_dur, p.s.style)) {
        return None;
    }
    Some(Move { plan: m, worth: LOOP_RAMP_WORTH })
}

/// A loop ramp's slice ranks by its seam, this much more for eight bars, this much less a bar further from the end.
const RAMP_LONG_WORTH: f64 = 0.1;
const RAMP_BACK_COST: f64 = 0.01;

/// The least tempo gap a loop ramp crosses, percent; under it a stretch meets them. The most is the most two tempos are
/// moved together ([`super::SPLIT_MAX_PCT`]): further, the outgoing song races or drags.
const RAMP_MIN_GAP_PCT: f64 = 8.0;
/// The outgoing glide's rate (DJs ride 2 to 3 % a bar; BitChord 2.5 BPM a bar), and the incoming ease back after
/// (BitChord: below about 1 % a beat it reads as the groove, not the song changing speed).
pub(super) const RAMP_PCT_PER_BAR: f64 = 2.0;
pub(super) const EASE_PCT_PER_BEAT: f64 = 0.75;
const RAMP_BLEND_BARS: f64 = 8.0;
/// Most times a loop ramp's slice plays: more often, anything in it heard each time (a backing voice the voice
/// measure misses) turns robotic.
pub(super) const MAX_LOOP_PLAYS: f64 = 3.0;
/// Where the loop's low-pass closes to by the swap: each play darker than the last, so no two sound the same.
const RAMP_ROLL_HZ: f32 = 2_000.0;
const RAMP_DRAIN_BARS: f64 = 2.0;
const RAMP_DRAIN_FROM_HZ: f32 = 30.0;
const RAMP_DRAIN_TO_HZ: f32 = 1_500.0;
const RAMP_HIGHS_DB: f32 = -15.0;
const RAMP_HIGHS_HZ: f32 = 3_000.0;
/// A loopable bar is sung less than this share, next to none: any voice in a loop is heard again each time round. A
/// loop ramp's bar also has its beat and is no quieter than this against the song.
const LOOP_VOICE: f32 = 0.1;
const LOOP_LEVEL_DB: f32 = -8.0;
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
    // A bar or two goes round where each bar is like the next, the one after the loop among them.
    if n < 4 {
        return (0..n).map(|k| at(k as f64).and_then(|x| x.repeat1)).collect::<Option<Vec<f32>>>()?.into_iter().reduce(f32::min);
    }
    let repeat = |x: &BarProfile| if n >= 8 { x.repeat8 } else { x.repeat4 };
    let after = at(0.0).and_then(repeat);
    let before = at(-1.0).and_then(repeat);
    // One texture: each bar like the next, and in eight bars the first four like the four after them, so a slow build
    // (a riser, a filter opening) that drifts a little each bar is not taken for one.
    let alike = |k: usize, r: &dyn Fn(&BarProfile) -> Option<f32>| at(k as f64).and_then(r);
    let mut pairs = (0..n.saturating_sub(1)).map(|k| alike(k, &|x| x.repeat1)).collect::<Vec<_>>();
    if n >= 8 {
        pairs.extend((0..4).map(|k| alike(k, &|x| x.repeat4)));
    }
    let steady = pairs.into_iter().collect::<Option<Vec<f32>>>().and_then(|r| r.into_iter().reduce(f32::min));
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
}
