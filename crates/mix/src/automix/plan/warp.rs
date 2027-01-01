//! The incoming song locked to the outgoing one beat by beat (docs/research/automix-novel.md, section 1): a live band
//! drifts, so one constant ratio leaves the beats apart within bars; a rate per beat follows each one. Where the band's
//! tempo moves within bars, faster than one song may follow, both songs go onto one beat clock between them. The beats
//! are each end's as heard ([`TrackAnalysis::outro_beats`], [`TrackAnalysis::intro_beats`]).

use core::cell::RefCell;
use core::ops::Range;

use super::*;
use super::super::curve::{cleaned, steady_run, Curve};
use crate::types::{Beat, Rate};

/// Why a window is refused whose beats do not stay together.
pub(super) const DRIFT: &str = "the beats drift apart";

/// How far a paired beat may sound from its partner, ms.
const LOCK_SURE_MS: f64 = 20.0;
/// The most a song's speed changes from one beat to the next: 0.4 % a beat, at the edge of what is heard as a tempo
/// change.
const SPEED_STEP: f64 = 0.004;
/// Beat intervals of the two songs this far from their usual ratio mean a beat missed or added: no pairing.
const PAIR_SLACK: f64 = 0.15;
/// The fewest paired beats worth following.
const MIN_PAIRS: usize = 8;
/// Pairs enough to check a mix by, though too few to follow.
const MIN_CHECK_PAIRS: usize = 3;
/// A landing this near the first or last beat measured is among them, ms.
const INSIDE_SLACK_MS: f64 = 50.0;
/// A soft beat (no attack heard, its place where the song's beat runs) is held this close, ms.
const LOCK_SOFT_MS: f64 = 60.0;
/// Beats on either side a tempo followed is read from.
const SMOOTH_BEATS: usize = 6;
/// The most one beat on an attack is off in a mix that holds otherwise.
const LOCK_ONE_MS: f64 = 50.0;
/// Two bars: over as many beats in a row the two songs are this far apart on average at most, one ahead of the other.
const HELD_BEATS: usize = 8;
const HELD_DRIFT_MS: f64 = 15.0;
/// How far the beats of such a mix are apart on average, whichever is ahead.
const HELD_MEAN_MS: f64 = 14.0;
/// Two hits further apart than this are heard as two; so few of them are allowed.
const LOOSE_MS: f64 = 30.0;
const LOOSE_SHARE: f64 = 0.1;
/// The outgoing tempo moving this much a bar inside the mix (its curve, a share) puts both songs on one beat clock:
/// the incoming song following it alone would swing as far, and faster than [`SPEED_STEP`] lets it.
const SHARED_CHANGE: f64 = 0.015;
/// The most either song strays from its own speed on the shared clock, a share.
const SHARED_STRAIN: f64 = 0.06;

/// One beat of each song meant to sound together: the outgoing one's in transition time, the incoming one's in its
/// song time past `in_start_ms`, and whether both sit on attacks heard.
#[derive(Clone, Copy, Debug)]
struct Pair {
    at: f64,
    song: f64,
    sure: bool,
}

/// The two songs' beats over `p` paired outward from the window's landing, where the outgoing song's beat at
/// `out_ms` (its song time) meets the incoming one's at `in_ms`: one to one, or every other beat of the song whose
/// beats fall twice as often (half and double time). Ok(None) where they cannot be paired (no beat near the landing,
/// too few in the window); Err where they can but the pairs do not keep one ratio: the beats drift apart.
fn pairs(p: &TransitionPlan, a: &[Beat], b: &[Beat], out_ms: f64, in_ms: f64) -> Result<Option<Vec<Pair>>, String> {
    pair_up(p, a, b, out_ms, in_ms).map_or(Ok(None), |(out, held)| if held { Ok(Some(out)) } else { Err(DRIFT.into()) })
}

/// The pairs, and whether they keep one ratio; None where none can be made.
fn pair_up(p: &TransitionPlan, a: &[Beat], b: &[Beat], out_ms: f64, in_ms: f64) -> Option<(Vec<Pair>, bool)> {
    let nearest = |beats: &[Beat], t: f64| beats.iter().enumerate().min_by(|x, y| (x.1.at_ms as f64 - t).abs().total_cmp(&(y.1.at_ms as f64 - t).abs())).map(|(i, _)| i);
    let (ia, ib) = (nearest(a, out_ms)?, nearest(b, in_ms)?);
    // The beat's interval: to the next one, or from the one before at the end.
    let gap = |beats: &[Beat], i: usize| match beats.get(i + 1) {
        Some(n) => Some((n.at_ms - beats[i].at_ms) as f64),
        None => i.checked_sub(1).map(|j| (beats[i].at_ms - beats[j].at_ms) as f64),
    };
    // Each anchor within a quarter of a beat of where the window put it; inside the beats, one further off is a window
    // off the beats heard.
    let off = |beats: &[Beat], i: usize, t: f64| Some((beats[i].at_ms as f64 - t).abs() > 0.25 * gap(beats, i)?);
    let inside = |beats: &[Beat], t: f64| (beats[0].at_ms as f64..=beats[beats.len() - 1].at_ms as f64).contains(&t);
    if off(a, ia, out_ms)? || off(b, ib, in_ms)? {
        return (inside(a, out_ms) && inside(b, in_ms)).then(|| (Vec::new(), false));
    }
    // Beats per beat on each side: the incoming song's beat against the outgoing one's, at the speed it plays.
    let level = ((gap(b, ib)? / p.tempo_ratio) / gap(a, ia)?).log2().round() as i32;
    let (step_a, step_b) = match level {
        0 => (1, 1),
        -1 => (1, 2),
        1 => (2, 1),
        _ => return None,
    };
    let mut out = Vec::new();
    for k in -(a.len() as i64)..=(a.len() as i64) {
        let (i, j) = (ia as i64 + step_a * k, ib as i64 + step_b * k);
        let (Some(x), Some(y)) = (usize::try_from(i).ok().and_then(|i| a.get(i)), usize::try_from(j).ok().and_then(|j| b.get(j))) else { continue };
        let at = x.at_ms as f64 - p.out_start_ms as f64;
        let song = y.at_ms as f64 - p.in_start_ms as f64;
        // Heard together: from where the incoming song is first heard.
        if (p.in_heard_ms() as f64..=p.duration_ms as f64).contains(&p.wall_of_out_song(at)) && song >= 0.0 {
            out.push(Pair { at, song, sure: x.sure && y.sure });
        }
    }
    // One to one: each pair's two beat gaps in their usual ratio.
    let mut ratios: Vec<f64> = out.windows(2).map(|w| (w[1].song - w[0].song) / (w[1].at - w[0].at)).collect();
    if out.len() < MIN_CHECK_PAIRS || ratios.iter().any(|r| !r.is_finite() || *r <= 0.0) {
        return None;
    }
    ratios.sort_unstable_by(f64::total_cmp);
    let usual = ratios[ratios.len() / 2];
    let held = out.windows(2).all(|w| (((w[1].song - w[0].song) / (w[1].at - w[0].at)) / usual - 1.0).abs() <= PAIR_SLACK);
    Some((out, held))
}

/// Whether, under `p`'s tempos, the pairs of beats sound together ([`together`]).
fn locked(p: &TransitionPlan, pairs: &[Pair]) -> bool {
    let apart: Vec<(f64, bool)> = pairs.iter().map(|x| (p.wall_of_in_song(x.song) - p.wall_of_out_song(x.at), x.sure)).collect();
    together(&apart)
}

/// Whether beats `apart` (how late one of each pair is, ms, and whether both are on attacks) sound as one. Either every
/// pair is within the lock: [`LOCK_SURE_MS`] on attacks, [`LOCK_SOFT_MS`] where one is soft, and on average within
/// [`LOCK_SURE_MS`], since soft beats all late by 50 ms are one song dragging behind the other. Or a long mix holds:
/// a drummer's single hit lies further off, and so does a beat's measured place, but over any [`HELD_BEATS`] in a row
/// neither song pulls ahead.
fn together(apart: &[(f64, bool)]) -> bool {
    let mean = apart.iter().map(|x| x.0.abs()).sum::<f64>() / apart.len().max(1) as f64;
    let all = |sure: f64| apart.iter().all(|&(ms, on)| ms.abs() <= if on { sure } else { LOCK_SOFT_MS });
    if all(LOCK_SURE_MS) && mean <= LOCK_SURE_MS {
        return true;
    }
    let loose = apart.iter().filter(|x| x.1 && x.0.abs() > LOOSE_MS).count();
    apart.len() >= HELD_BEATS
        && all(LOCK_ONE_MS)
        && mean <= HELD_MEAN_MS
        && loose as f64 <= LOOSE_SHARE * apart.len() as f64
        && apart.windows(HELD_BEATS).all(|w| (w.iter().map(|x| x.0).sum::<f64>() / HELD_BEATS as f64).abs() <= HELD_DRIFT_MS)
}

/// The outgoing beats on attacks heard over `p`'s incoming loop, each against the nearest looped incoming beat on an
/// attack: how far apart they are, ms; None when they do not sound [`together`].
pub(super) fn under_loop(p: &TransitionPlan, a: &[Beat], b: &[Beat]) -> Option<usize> {
    let Some(l) = p.in_loop else { return Some(0) };
    let (delay, len) = (p.in_delay_ms.max(0) as f64, l.ms.max(1) as f64);
    let end = delay + len * (l.repeats.max(0) + 1) as f64;
    // The looped incoming beats, as heard from the loop's start.
    let looped: Vec<f64> = b
        .iter()
        .filter(|y| y.sure)
        .map(|y| (y.at_ms - p.in_start_ms) as f64 / p.tempo_ratio)
        .filter(|t| (0.0..len).contains(t))
        .collect();
    if looped.is_empty() {
        return Some(0);
    }
    let met: Vec<(f64, bool)> = a
        .iter()
        .filter(|x| x.sure)
        .map(|x| (x.at_ms - p.out_start_ms) as f64)
        .filter(|at| (delay..end).contains(at))
        .map(|at| {
            let u = (at - delay).rem_euclid(len);
            let off = looped.iter().flat_map(|t| [t - u, t - u - len, t - u + len]).min_by(|x, y| x.abs().total_cmp(&y.abs()));
            (off.expect("a looped beat"), true)
        })
        .collect();
    together(&met).then_some(met.len())
}

/// Where `p`'s incoming loop is over, transition ms.
fn loop_end(p: &TransitionPlan) -> f64 {
    p.in_loop.map_or(0.0, |l| p.in_delay_ms.max(0) as f64 + (l.ms * (l.repeats as i64 + 1)) as f64)
}

/// `p` with its incoming loop as long as the outgoing bars under it really are, played at the speed that puts its own
/// bars into that length, and the song following the outgoing beats from the loop's end on. None where a beat is
/// missing at an end of either.
fn fit_loop(p: &TransitionPlan, a: &[Beat], b: &TrackAnalysis, beats: &[Beat], all: &[Pair], limit: f64) -> Option<TransitionPlan> {
    let l = p.in_loop.filter(|_| p.in_delay_ms <= 0)?;
    let rounds = (l.repeats + 1) as f64;
    // The beat within a quarter of one from `t`, song ms.
    let near = |beats: &[Beat], t: f64| {
        let i = beats.iter().enumerate().min_by(|x, y| (x.1.at_ms as f64 - t).abs().total_cmp(&(y.1.at_ms as f64 - t).abs()))?.0;
        let gap = (beats.get(i + 1).unwrap_or(&beats[i]).at_ms - beats[i.saturating_sub(1)].at_ms) as f64 / if i > 0 && i + 1 < beats.len() { 2.0 } else { 1.0 };
        let at = beats[i].at_ms as f64;
        ((at - t).abs() <= 0.25 * gap).then_some(at)
    };
    let from = near(a, p.out_start_ms as f64)?;
    let to = near(a, p.out_start_ms as f64 + l.ms as f64 * rounds)?;
    let start = near(beats, p.in_start_ms as f64)?;
    let end = near(beats, p.in_start_ms as f64 + l.ms as f64 * p.tempo_ratio)?;
    let ms = ((to - from) / rounds).round();
    let speed = (end - start) / ms;
    if !(ms > 0.0 && (speed - 1.0).abs() <= limit) {
        return None;
    }
    let mut fitted = p.clone();
    fitted.in_loop = Some(InLoop { ms: ms as i64, ..l });
    fitted.tempo_ratio = speed;
    fitted.in_start_ms = (start - speed * (from - p.out_start_ms as f64)).round() as i64;
    if fitted.in_start_ms < 0 {
        return None;
    }
    let (over, slice, shift) = (loop_end(&fitted), ms * speed, (fitted.in_start_ms - p.in_start_ms) as f64);
    let after: Vec<Pair> = all.iter().filter(|x| x.at > over).map(|x| Pair { at: x.at - over, song: x.song - shift - slice, ..*x }).collect();
    if after.len() >= MIN_PAIRS && !locked(&fitted, &all.iter().filter(|x| x.at > over).map(|x| Pair { song: x.song - shift, ..*x }).collect::<Vec<_>>()) {
        let knots = rates(&smooth(&after), speed, 60_000.0 / b.bpm.max(1.0), limit, SPEED_STEP);
        fitted.in_rates = [0.0, over].map(|at_ms| Rate { at_ms, speed }).into_iter().chain(knots.into_iter().skip(1).map(|k| Rate { at_ms: k.at_ms + over, ..k })).collect();
        (fitted.tempo_ramp_beats, fitted.tempo_ramp_ms) = (0, 0);
    }
    Some(fitted)
}

/// A rate for each pair that lands its song's beat on its time: from the transition's start, each knot's speed is the
/// one the beat intervals around its pair ask for, corrected by half of what still parts it from its beat, changing at
/// most `step` a beat; after the last, an ease back to the song's own tempo at [`moves::EASE_PCT_PER_BEAT`].
/// `first` is the speed the window was laid out at; `beat_ms` the song's own beat.
fn rates(pairs: &[Pair], first: f64, beat_ms: f64, limit: f64, step: f64) -> Vec<Rate> {
    let mut knots = vec![Rate { at_ms: 0.0, speed: first }];
    let (mut t, mut played, mut speed) = (0.0, 0.0, first);
    // Before the first pair the song plays at the first speed, from its start.
    if let Some(x) = pairs.first() {
        (t, played) = (x.at - x.song / first, 0.0);
    }
    let mean = |j: usize| (pairs[j + 1].song - pairs[j].song) / (pairs[j + 1].at - pairs[j].at).max(1e-9);
    let n = pairs.len();
    for (j, x) in pairs.iter().enumerate() {
        let dt = x.at - t;
        if dt <= 0.0 {
            continue;
        }
        // The speed the beats ask for here, and the one that lands this beat exactly from the last speed.
        let wanted = match (j.checked_sub(1), j + 1 < n) {
            (Some(i), true) => (mean(i) + mean(j)) / 2.0,
            (Some(i), false) => mean(i),
            (None, true) => mean(j),
            (None, false) => speed,
        };
        let exact = 2.0 * (x.song - played) / dt - speed;
        // Account for the limit before integrating. The lock check below
        // rejects a window if the bounded speeds leave the beats apart.
        let next = (wanted + 0.5 * (exact - wanted))
            .clamp(speed * (1.0 - step), speed * (1.0 + step))
            .clamp(1.0 - limit, 1.0 + limit);
        played += dt * (speed + next) / 2.0;
        (t, speed) = (x.at, next);
        knots.push(Rate { at_ms: t, speed });
    }
    let beats_back = ((speed - 1.0).abs() * 100.0 / moves::EASE_PCT_PER_BEAT).ceil();
    if beats_back > 0.0 {
        knots.push(Rate { at_ms: t + beats_back * beat_ms / speed, speed: 1.0 });
    }
    knots
}

/// How a window's beats were found to sound together.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Locked {
    /// Not known: an end without its beats, too few paired, or a loop, bend or glide moving them.
    Unchecked,
    /// Within the lock at the plan's own tempo.
    Held,
    /// Within it once the incoming tempo follows them beat by beat.
    Warped,
}

/// Locks `p`'s incoming song to the outgoing one beat by beat where both ends have their beats: the rates that land
/// each pair together, when they keep every pair within the lock. `swap` (transition ms) is where the window put the
/// two songs' meeting downbeats. Err when the beats are known and drift apart even so: the window does not lock.
/// The two songs' beats heard together in `p`, cleaned (so a beat missed does not break the pairing) and paired
/// outward from the swap, `swap` ms into the transition, or from where the two songs' beats meet when the swap is
/// past either's; None where they cannot be paired, off where one song's beats were measured; Err where both were
/// and they do not pair. All of them are checked: left unchecked, a grid off by a percent drifted a mix 100 ms apart.
fn paired(p: &TransitionPlan, a: &[Beat], b: &[Beat], swap: f64) -> Result<Option<Vec<Pair>>, String> {
    let at_out = |song: f64| p.in_start_ms as f64 + p.in_song_ms(p.wall_of_out_song(song));
    let (a0, a1) = (a[0].at_ms as f64 - p.out_start_ms as f64, a[a.len() - 1].at_ms as f64 - p.out_start_ms as f64);
    let mut anchor = p.out_song_ms(swap).clamp(a0.max(0.0), a1.max(0.0));
    // A swap before the incoming beats start, or after they end: from where the two songs' beats meet.
    let (b0, b1) = (b[0].at_ms as f64, b[b.len() - 1].at_ms as f64);
    let in_at = at_out(anchor);
    if in_at < b0 || in_at > b1 {
        let edge = if in_at < b0 { b0 } else { b1 };
        anchor = p.out_song_ms(p.wall_of_in_song(edge - p.in_start_ms as f64)).clamp(a0.max(0.0), a1.max(0.0));
    }
    let (out_ms, in_ms) = (p.out_start_ms as f64 + anchor, at_out(anchor));
    // Landing where both songs' beats were measured, they pair, or the mix is off them.
    let inside = |beats: &[Beat], t: f64| (beats[0].at_ms as f64 - INSIDE_SLACK_MS..=beats[beats.len() - 1].at_ms as f64 + INSIDE_SLACK_MS).contains(&t);
    match pairs(p, a, b, out_ms, in_ms)? {
        None if inside(a, out_ms) && inside(b, in_ms) => Err("the beats do not pair".into()),
        found => Ok(found),
    }
}

/// The pairs that steer a warp: those on attacks (a soft beat's place is the curve's guess), or all of them where too
/// few are.
fn steering(all: &[Pair]) -> Vec<Pair> {
    let sure: Vec<Pair> = all.iter().copied().filter(|x| x.sure).collect();
    if sure.len() >= MIN_PAIRS { sure } else { all.to_vec() }
}

/// `pairs` with each beat's place taken from the beats around it: a line through [`SMOOTH_BEATS`] of them on either side.
/// A tempo is followed so, not the drummer's every hit.
fn smooth(pairs: &[Pair]) -> Vec<Pair> {
    let line = |i: usize| {
        let near = &pairs[i.saturating_sub(SMOOTH_BEATS)..(i + SMOOTH_BEATS + 1).min(pairs.len())];
        let n = near.len() as f64;
        let (x0, y0) = (near.iter().map(|x| x.at).sum::<f64>() / n, near.iter().map(|x| x.song).sum::<f64>() / n);
        let slope = near.iter().map(|x| (x.at - x0) * (x.song - y0)).sum::<f64>() / near.iter().map(|x| (x.at - x0).powi(2)).sum::<f64>().max(1e-9);
        y0 + slope * (pairs[i].at - x0)
    };
    pairs.iter().enumerate().map(|(i, x)| Pair { song: line(i), ..*x }).collect()
}

/// `pairs` with each beat's place on the calmest way through them all: a string pulled tight through a tube around the
/// beats, `tube` ms wide to either side of one on an attack. A mark is off by some milliseconds and a drummer by some
/// more; a song whose speed follows each of them trembles, and a listener hears that before he hears two hits 10 ms apart.
fn calm(pairs: &[Pair], tube: f64) -> Vec<Pair> {
    if pairs.len() < 3 || pairs.windows(2).any(|w| w[1].at <= w[0].at) {
        return pairs.to_vec();
    }
    let room = |x: &Pair| if x.sure { tube } else { 3.0 * tube };
    let pulled = |first: f64| -> (f64, Vec<f64>) {
        let mut way = vec![first; pairs.len()];
        let (mut from, mut at) = (0, first);
        let (mut bends, mut slope) = (0.0, None::<f64>);
        while from + 1 < pairs.len() {
            // The steepest and the flattest line from here that still pass every tube, and the beat that set each.
            let (mut low, mut high) = ((f64::NEG_INFINITY, from), (f64::INFINITY, from));
            let mut turn = None;
            for (j, x) in pairs.iter().enumerate().skip(from + 1) {
                let dt = x.at - pairs[from].at;
                let (lo, hi) = ((x.song - room(x) - at) / dt, (x.song + room(x) - at) / dt);
                if lo > high.0 { turn = Some((high.1, high.0)); break; }
                if hi < low.0 { turn = Some((low.1, low.0)); break; }
                if lo > low.0 { low = (lo, j); }
                if hi < high.0 { high = (hi, j); }
            }
            let (to, by) = turn.unwrap_or_else(|| (pairs.len() - 1, slope.unwrap_or((low.0 + high.0) / 2.0).clamp(low.0, high.0)));
            for j in from + 1..=to { way[j] = at + by * (pairs[j].at - pairs[from].at); }
            bends += slope.map_or(0.0, |s: f64| (by / s - 1.0).abs());
            (from, at, slope) = (to, way[to], Some(by));
        }
        (bends, way)
    };
    let e = room(&pairs[0]);
    let (_, way) = [0.0, -0.5, 0.5, -1.0, 1.0].map(|k| pulled(pairs[0].song + k * e)).into_iter().min_by(|x, y| x.0.total_cmp(&y.0)).expect("five of them");
    pairs.iter().zip(way).map(|(x, song)| Pair { song, ..*x }).collect()
}

/// The tubes tried, widest first, and how near the beats must still fall in a plan made so, ms: on the whole, and any on
/// an attack.
const CALM_MS: [f64; 3] = [10.0, 6.0, 3.0];
const CALM_HELD_MS: (f64, f64) = (5.5, 18.0);

/// The calmest plan `attempt` makes of `pairs` whose beats, `all` of them, still fall together; else the one in which they
/// do best.
fn calmest(pairs: &[Pair], all: &[Pair], p: &TransitionPlan, attempt: impl Fn(&[Pair]) -> Option<TransitionPlan>) -> Option<TransitionPlan> {
    let mut best: Option<(f64, TransitionPlan)> = None;
    for tube in CALM_MS.into_iter().chain([0.0]) {
        let Some(q) = (if tube > 0.0 { attempt(&calm(pairs, tube)) } else { attempt(pairs) }) else { continue };
        let shift = (q.in_start_ms - p.in_start_ms) as f64;
        let apart = || all.iter().filter(|x| x.sure).map(|x| (q.wall_of_in_song(x.song - shift) - q.wall_of_out_song(x.at)).abs());
        let (mean, most) = (apart().sum::<f64>() / apart().count().max(1) as f64, apart().fold(0.0, f64::max));
        if mean <= CALM_HELD_MS.0 && most <= CALM_HELD_MS.1 {
            return Some(q);
        }
        if best.as_ref().is_none_or(|x| most < x.0) {
            best = Some((most, q));
        }
    }
    best.map(|x| x.1)
}

/// Each end's beats a lock goes by: cleaned, and only their steady run (a stray beat a stretch away from the rest
/// pairs with nothing).
pub(super) struct Kept {
    pub out: Vec<Beat>,
    pub inc: Vec<Beat>,
    /// Whether the outgoing tempo moves over the beats from one place in `out` to another ([`Kept::moving`]): many
    /// windows hold the same ones.
    pub moves: RefCell<Vec<(Range<usize>, bool)>>,
}

impl Kept {
    pub fn of(a: &TrackAnalysis, b: &TrackAnalysis) -> Kept {
        Kept { out: steady_run(&cleaned(&a.outro_beats)).to_vec(), inc: steady_run(&cleaned(&b.intro_beats)).to_vec(), moves: RefCell::default() }
    }

    /// Whether the tempo of the outgoing beats within `first..=last` ms moves within bars of `meter` beats, the same for
    /// every call.
    fn moving(&self, first: i64, last: i64, meter: usize) -> bool {
        let from = self.out.partition_point(|x| x.at_ms < first);
        let heard = from..self.out.partition_point(|x| x.at_ms <= last).max(from);
        if let Some((_, known)) = self.moves.borrow().iter().find(|(r, _)| *r == heard) {
            return *known;
        }
        let moving = Curve::of(&self.out[heard.clone()]).is_some_and(|c| c.tempo_change(meter) > SHARED_CHANGE);
        self.moves.borrow_mut().push((heard, moving));
        moving
    }
}

/// Moving a whole intro later needs positive evidence after the fader
/// opens. The cue itself sits at song position zero throughout the delay.
pub(super) fn entrance_holds(p: &TransitionPlan, beats: &Kept, swap: f64) -> bool {
    let inc = &beats.inc[beats.inc.partition_point(|x| x.at_ms <= p.in_start_ms)..];
    !beats.out.is_empty() && !inc.is_empty()
        && matches!(paired(p, &beats.out, inc, swap), Ok(Some(pairs)) if locked(p, &pairs))
}

/// The last hit or two are too few to fit a tempo curve. A pickup
/// can still take them on the existing clock if the preceding beats
/// have the same spacing and every shared hit meets its partner.
pub(super) fn last_hits(p: &TransitionPlan, beats: &Kept) -> bool {
    let at = |x: &Beat| p.wall_of_out_song((x.at_ms - p.out_start_ms) as f64);
    let first = beats.out.partition_point(|x| at(x) < p.in_delay_ms as f64);
    let left = &beats.out[first..];
    if first < 2 || !(1..MIN_CHECK_PAIRS).contains(&left.len()) || !left.iter().any(|x| x.sure)
        || at(&left[left.len() - 1]) > p.out_heard_until_ms() {
        return false;
    }
    let right = &beats.inc[beats.inc.partition_point(|x| x.at_ms <= p.in_start_ms)..];
    if right.len() < left.len() + 2 || !right.iter().take(5).any(|x| x.sure) { return false; }
    let time = |x: &Beat| p.wall_of_in_song((x.at_ms - p.in_start_ms) as f64);
    let step = time(&right[1]) - time(&right[0]);
    if beats.out[first - 2..].windows(2).any(|s| (at(&s[1]) - at(&s[0]) - step).abs() > LOCK_SOFT_MS) {
        return false;
    }
    let mut apart = [(0.0, false); MIN_CHECK_PAIRS - 1];
    for ((gap, x), y) in apart.iter_mut().zip(left).zip(right) {
        *gap = (time(y) - at(x), x.sure && y.sure);
    }
    together(&apart[..left.len()])
}

/// Fit the last two live hits to a double-time pickup. A slowing
/// final beat can lie outside the steady run used to set the tempo.
/// Intersect the two allowed start windows on the original clock.
pub(super) fn last_pair(p: &TransitionPlan, old: &TrackAnalysis, new: &TrackAnalysis, cue: i64, delay: i64) -> Option<i64> {
    let [.., previous, first, last] = old.outro_beats.as_slice() else { return None };
    let [down, _, next, ..] = new.intro_beats.as_slice() else { return None };
    let out = |t| p.wall_of_out_song((t - p.out_start_ms) as f64);
    if !first.downbeat || !last.sure || !down.downbeat || !down.sure || down.at_ms < cue
        || out(last.at_ms) > p.out_heard_until_ms() || out(previous.at_ms) >= delay as f64 {
        return None;
    }
    let window = |a: &Beat, b: &Beat| {
        let room = if a.sure { LOCK_SURE_MS } else { LOCK_SOFT_MS };
        let start = |d| p.wall_of_in_song(p.in_song_ms(out(a.at_ms) + d) - (b.at_ms - cue) as f64);
        (start(-room).ceil() as i64, start(room).floor() as i64)
    };
    let (a, b) = window(first, down);
    let (x, y) = window(last, next);
    let lo = a.max(x).max(delay - 2 * LOCK_SOFT_MS as i64);
    let hi = b.min(y).min(delay + 2 * LOCK_SOFT_MS as i64);
    (lo <= hi && out(previous.at_ms) < lo as f64).then(|| delay.clamp(lo, hi))
}

/// A pickup on the last downbeat may leave just one shared beat,
/// too few for a lock. Check the two attacks leading to it and the
/// first two beats of the double-time answer on the playback clock.
pub(super) fn last_downbeat(p: &TransitionPlan, beats: &Kept, at: i64, beat: f64) -> bool {
    let [first, second, ..] = beats.inc.as_slice() else { return false };
    let near = |x: f64, y: f64| (x - y).abs() <= LOCK_SURE_MS;
    let at = at as f64;
    let end = p.out_heard_until_ms() - at;
    if !(0.5 * beat..=1.5 * beat).contains(&end) || !first.downbeat || !first.sure || !second.sure
        || !near(first.at_ms as f64 / p.tempo_ratio, 0.5 * beat)
        || !near(second.at_ms as f64 / p.tempo_ratio, beat) {
        return false;
    }
    (-2..=1).all(|n| {
        let t = at + f64::from(n) * beat;
        beats.out.iter().any(|b| (n >= 0 || b.sure) && (n != 0 || b.downbeat)
            && near(p.wall_of_out_song((b.at_ms - p.out_start_ms) as f64), t))
    })
}

/// A plan laid out after its lock (the outgoing song gliding alone to meet the other, or a bend): its beats heard
/// together still within the lock; Err where they drift apart. False where there are none to check it by.
pub(super) fn check(p: &TransitionPlan, beats: &Kept, swap: f64) -> Result<bool, String> {
    if beats.out.is_empty() || beats.inc.is_empty() || p.out_loop.is_some() {
        return Ok(false);
    }
    match paired(p, &beats.out, &beats.inc, swap)? {
        Some(all) if !locked(p, &all) => Err(DRIFT.into()),
        found => Ok(found.is_some()),
    }
}

pub(super) fn lock(p: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, k: &Lock, swap: f64) -> Result<Locked, String> {
    let (a_beats, b_beats) = (&k.beats.out[..], &k.beats.inc[..]);
    // An outgoing loop repeats bars picked as steady; a bend or glide moves the outgoing beats themselves.
    if a_beats.is_empty() || b_beats.is_empty() || p.out_loop.is_some() || p.bend.is_some() || p.out_glide.is_some() {
        return Ok(Locked::Unchecked);
    }
    let Some(all) = paired(p, a_beats, b_beats, swap)? else { return Ok(Locked::Unchecked) };
    // An incoming loop's repeats are copies of its first round: they and the pairs after them hold as laid out, or the
    // loop fitted to the two songs' bars and the song following from there.
    if p.in_loop.is_some() {
        let held = |p: &TransitionPlan, all: &[Pair]| -> Result<Locked, String> {
            let after: Vec<Pair> = all.iter().copied().filter(|x| x.at >= loop_end(p)).collect();
            let under = under_loop(p, a_beats, b_beats).ok_or("the beats drift apart under the loop")?;
            match under + after.len() < MIN_CHECK_PAIRS {
                true => Ok(Locked::Unchecked),
                false if locked(p, &after) => Ok(Locked::Held),
                false => Err("the beats drift apart after the loop".into()),
            }
        };
        return held(p, &all).or_else(|why| {
            let fitted = fit_loop(p, a_beats, b, b_beats, &all, k.limit).ok_or(why)?;
            let shift = (fitted.in_start_ms - p.in_start_ms) as f64;
            let all: Vec<Pair> = all.iter().map(|x| Pair { song: x.song - shift, ..*x }).collect();
            held(&fitted, &all)?;
            *p = fitted;
            Ok(Locked::Warped)
        });
    }
    if locked(p, &all) {
        return Ok(Locked::Held);
    }
    if all.len() < MIN_PAIRS {
        return Err(DRIFT.into());
    }
    // An outgoing tempo moving within bars (its beats in the mix as a curve): both songs onto one clock, else the
    // incoming song follows alone. Steered by the beats on attacks, all of them where those leave a soft one off.
    let moving = k.beats.moving(p.out_start_ms, p.out_start_ms + p.duration_ms, bar_beats(a) as usize);
    let attempt = |pairs: &[Pair]| {
        let at: Vec<f64> = pairs.iter().map(|x| x.at).collect();
        let try_clock = |clock: &[f64]| follow(p, a, b, pairs, clock, &all, k.limit);
        if moving { try_clock(&shared_clock(p, pairs)).or_else(|| try_clock(&at)) } else { try_clock(&at) }
    };
    let steer = steering(&all);
    let warped = calmest(&steer, &all, p, attempt).or_else(|| (steer.len() < all.len()).then(|| attempt(&all)).flatten()).or_else(|| attempt(&smooth(&steer)));
    *p = warped.ok_or(DRIFT)?;
    Ok(Locked::Warped)
}

/// The beat clock both songs share where the outgoing tempo moves (docs/research/automix-novel.md, section 1, step 5):
/// a beat for each pair, each interval the geometric mean of the two songs' (the incoming one's at the plan's speed),
/// so each takes half the difference in tempo. It starts on the first outgoing beat paired, which plays at its own
/// speed until then.
fn shared_clock(p: &TransitionPlan, pairs: &[Pair]) -> Vec<f64> {
    let mut clock = vec![pairs[0].at];
    for w in pairs.windows(2) {
        let out = (w[1].at - w[0].at).max(1.0);
        let inc = ((w[1].song - w[0].song) / p.tempo_ratio).max(1.0);
        clock.push(clock[clock.len() - 1] + (out * inc).sqrt());
    }
    clock
}

/// `p` with each pair's beats landing on `clock` (a time for each pair): the outgoing song warped onto it where it is
/// not its own beats, the incoming one always; None when any of `all` (every pair heard together) misses the lock, a song strays past [`SHARED_STRAIN`] from
/// its own speed, or more of a song is wanted than it has.
fn follow(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, pairs: &[Pair], clock: &[f64], all: &[Pair], limit: f64) -> Option<TransitionPlan> {
    let mut warped = p.clone();
    let own = pairs.iter().zip(clock).all(|(x, t)| (x.at - t).abs() < 1e-6);
    if !own {
        let on_clock: Vec<Pair> = pairs.iter().zip(clock).map(|(x, &t)| Pair { at: t, song: x.at, sure: true }).collect();
        warped.out_rates = rates(&on_clock, 1.0, (clock[clock.len() - 1] - clock[0]) / (clock.len() - 1).max(1) as f64, limit, SPEED_STEP);
        let strays = warped.out_rates.iter().any(|r| (r.speed - 1.0).abs() > SHARED_STRAIN);
        if strays || p.out_start_ms as f64 + warped.out_song_ms(p.duration_ms as f64) > a.duration_ms as f64 {
            return None;
        }
    }
    // The incoming song starts where its first paired beat lands on its partner: its start is the warp's other freedom.
    let lead = pairs[0].song - p.tempo_ratio * (clock[0] - p.in_delay_ms as f64).max(0.0);
    let start = p.in_start_ms as f64 + lead;
    if start - b.silence_start_ms as f64 > MAX_SKIP_MS as f64 {
        return None;
    }
    // Wanted before the song's start: it starts later instead, from its start.
    if start < 0.0 {
        warped.in_delay_ms = p.in_delay_ms + (-start / p.tempo_ratio).round() as i64;
    }
    warped.in_start_ms = start.max(0.0).round() as i64;
    let shift = warped.in_start_ms as f64 - p.in_start_ms as f64;
    let shifted: Vec<Pair> = pairs.iter().map(|x| Pair { song: x.song - shift, ..*x }).collect();
    let on_clock: Vec<Pair> = shifted.iter().zip(clock).map(|(x, &t)| Pair { at: t, ..*x }).collect();
    warped.in_rates = rates(&on_clock, p.tempo_ratio, 60_000.0 / b.bpm.max(1.0), limit, SPEED_STEP);
    (warped.tempo_ramp_beats, warped.tempo_ramp_ms) = (0, 0);
    let strays = !own && warped.in_rates.iter().filter(|r| r.at_ms <= p.duration_ms as f64).any(|r| (r.speed / p.tempo_ratio - 1.0).abs() > SHARED_STRAIN);
    // Every pair heard together held, not only those steered by.
    let all: Vec<Pair> = all.iter().map(|x| Pair { song: x.song - shift, ..*x }).collect();
    (!strays && locked(&warped, &all)).then_some(warped)
}

/// A plan whose outgoing song glides alone to meet the other: the incoming one follows that song's beats at the tempo
/// they are played at from there on, each as heard, for a band drifts at any tempo. Err where they part even so.
pub(super) fn follow_met(p: &mut TransitionPlan, b: &TrackAnalysis, beats: &Kept, swap: f64, max_change: f64) -> Result<(), String> {
    if p.in_loop.is_some() {
        return Err(DRIFT.into());
    }
    let Some(all) = paired(p, &beats.out, &beats.inc, swap)? else { return Ok(()) };
    if all.len() < MIN_PAIRS {
        return Err(DRIFT.into());
    }
    let attempt = |pairs: &[Pair]| -> Option<TransitionPlan> {
        let heard = |x: &Pair| p.wall_of_out_song(x.at);
        let start = p.in_start_ms as f64 + pairs[0].song - p.tempo_ratio * (heard(&pairs[0]) - p.in_delay_ms as f64).max(0.0);
        let cued = (p.in_start_ms - b.silence_start_ms).max(MAX_SKIP_MS);
        if start - b.silence_start_ms as f64 > (cued + 1_000) as f64 {
            return None;
        }
        let mut met = p.clone();
        // Wanted before the song's start: it starts later instead, from its start.
        if start < 0.0 {
            met.in_delay_ms = p.in_delay_ms + (-start / p.tempo_ratio).round() as i64;
        }
        met.in_start_ms = start.max(0.0).round() as i64;
        let shift = (met.in_start_ms - p.in_start_ms) as f64;
        let on_clock: Vec<Pair> = pairs.iter().map(|x| Pair { at: heard(x), song: x.song - shift, ..*x }).collect();
        met.in_rates = rates(&on_clock, p.tempo_ratio, 60_000.0 / b.bpm.max(1.0), max_change, SPEED_STEP);
        (met.tempo_ramp_beats, met.tempo_ramp_ms) = (0, 0);
        let strays = met.in_rates.iter().filter(|r| r.at_ms <= p.duration_ms as f64).any(|r| (r.speed / p.tempo_ratio - 1.0).abs() > SHARED_STRAIN);
        let all: Vec<Pair> = all.iter().map(|x| Pair { song: x.song - shift, ..*x }).collect();
        (!strays && locked(&met, &all)).then_some(met)
    };
    let steer = steering(&all);
    *p = calmest(&steer, &all, p, attempt).or_else(|| attempt(&steer)).or_else(|| attempt(&smooth(&steer))).ok_or(DRIFT)?;
    Ok(())
}

/// The finished mix put on the beats as they are played. A grid laid over a stretch of them, or a lock that holds, can
/// leave every one the same 15 ms from its partner, or drift by as much over the bars, and two kicks that far apart are
/// heard as one sloppy kick. So the incoming song is moved until its beats fall on the outgoing one's, then follows them
/// ([`follow_drift`]).
pub(super) fn settle(p: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, max_change: f64) {
    if p.out_loop.is_some() {
        return;
    }
    // While both are up.
    let half = ((p.out_fade_start_ms + p.out_fade_end_ms) / 2) as f64;
    let mut late = lateness(p, a, b);
    late.retain(|x| x.at < half && x.sure);
    if late.len() < MIN_PAIRS {
        return;
    }
    // Late, it starts that much further in; early, sooner, or later in the mix where there is nothing before it.
    let middle = late.len() / 2;
    let by = late.select_nth_unstable_by(middle, |x, y| x.song.total_cmp(&y.song)).1.song;
    // A grid through many beats knows better than their middle where the two are near.
    let by = if by.abs() < SETTLED_MS.0 { 0.0 } else { by };
    let start = p.in_start_ms as f64 + by * p.tempo_ratio;
    p.in_start_ms = start.max(0.0).round() as i64;
    p.in_delay_ms += (-start.min(0.0) / p.tempo_ratio).round() as i64;
    for _ in 0..FOLLOW_ROUNDS {
        let Some(followed) = follow_drift(p, a, b, max_change) else { break };
        *p = followed;
    }
}

/// Each round brings the beats about half as far apart.
const FOLLOW_ROUNDS: usize = 3;

/// A swelling chord without drums can be marked late. Only trust an attack on a beat.
fn hit(x: &Beat, bars: &[crate::types::BarProfile]) -> bool {
    x.sure && moves::bar_at(bars, x.at_ms as f64).is_none_or(|bar| !moves::beatless(bar))
}

/// How late (`song`, ms) each incoming beat sounds after the outgoing one nearest to it, by when it sounds (`at`), while
/// both songs are heard. Nothing where most have none near: the two are on other beats there, and the nearest says
/// nothing.
fn lateness(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> Vec<Pair> {
    let Some(beat) = beat_between(&b.intro_beats).map(|ms| ms / p.tempo_ratio) else { return Vec::new() };
    let olds: Vec<_> = a.outro_beats.iter().map(|x| (p.wall_of_out_song((x.at_ms - p.out_start_ms) as f64), x)).collect();
    let heard = loop_end(p).max(p.in_heard_ms() as f64)..p.out_fade_end_ms as f64;
    let mut count = 0;
    let mut near = Vec::with_capacity(b.intro_beats.len());
    for new in b.intro_beats.iter().filter(|x| x.at_ms >= p.in_start_ms) {
        let at = p.wall_of_in_song((new.at_ms - p.in_start_ms) as f64);
        if !heard.contains(&at) {
            continue;
        }
        count += 1;
        // In order, so the nearest is one of the two around it.
        let next = olds.partition_point(|x| x.0 < at);
        let pair = &olds[next.saturating_sub(1)..(next + 1).min(olds.len())];
        if let Some(old) = pair.iter().min_by(|x, y| (at - x.0).abs().total_cmp(&(at - y.0).abs())) {
            let song = at - old.0;
            if song.abs() <= FOLLOWED_BEATS * beat {
                near.push(Pair { at, song, sure: hit(new, &b.intro_bars) && hit(old.1, &a.outro_bars) });
            }
        }
    }
    if near.len() * 3 >= count { near } else { Vec::new() }
}

/// The usual time from one of `beats` to the next, ms.
fn beat_between(beats: &[Beat]) -> Option<f64> {
    let mut gaps = Vec::with_capacity(beats.len());
    gaps.extend(beats.windows(2).map(|w| w[1].at_ms - w[0].at_ms).filter(|&ms| ms > 0));
    let middle = gaps.len() / 2;
    (!gaps.is_empty()).then(|| *gaps.select_nth_unstable(middle).1 as f64)
}

/// How far from its partner a beat is still taken for it.
const FOLLOWED_BEATS: f64 = 0.25;
/// How far off the beats of a mix may stay on the whole, and any of them, ms: a melody over a breakdown is marked as far
/// from its beat as this.
const SETTLED_MS: (f64, f64) = (5.0, 15.0);

/// `late` by the beats around each: a line through them, so a drummer's one loose hit moves nothing, and a soft beat's
/// place, only the curve's guess, little.
fn drift(late: &[Pair]) -> Vec<Pair> {
    let kept: Vec<Pair> = (0..late.len()).map(|i| {
        let near = &late[i.saturating_sub(3)..(i + 4).min(late.len())];
        let mut by = [0.; 7];
        for (v, x) in by.iter_mut().zip(near) {
            *v = x.song;
        }
        let middle = *by[..near.len()].select_nth_unstable_by(near.len() / 2, f64::total_cmp).1;
        Pair { song: late[i].song.clamp(middle - LOOSE_HIT_MS, middle + LOOSE_HIT_MS), ..late[i] }
    }).collect();
    let weight = |x: &Pair| if x.sure { 1.0 } else { SOFT_WEIGHT };
    (0..kept.len()).map(|i| {
        let near = &kept[i.saturating_sub(DRIFT_BEATS)..(i + DRIFT_BEATS + 1).min(kept.len())];
        let sum = |of: &dyn Fn(&Pair) -> f64| near.iter().map(|x| weight(x) * of(x)).sum::<f64>();
        let n = sum(&|_| 1.0);
        let (x0, y0) = (sum(&|x| x.at) / n, sum(&|x| x.song) / n);
        let slope = sum(&|x| (x.at - x0) * (x.song - y0)) / sum(&|x| (x.at - x0).powi(2)).max(1e-9);
        Pair { song: y0 + slope * (kept[i].at - x0), ..kept[i] }
    }).collect()
}

const LOOSE_HIT_MS: f64 = 12.0;
const DRIFT_BEATS: usize = 4;
const SOFT_WEIGHT: f64 = 0.25;

/// `p` with the incoming song sped up and slowed down by the hair that keeps its beats on the outgoing ones through the
/// mix, and at its own speeds after them. None where they stay together as it is, or are not brought nearer.
fn follow_drift(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, max_change: f64) -> Option<TransitionPlan> {
    let mean = |x: &[Pair]| x.iter().map(|x| x.song.abs()).sum::<f64>() / x.len().max(1) as f64;
    let late = drift(&lateness(p, a, b));
    if p.in_loop.is_some() || late.len() < 2 * MIN_PAIRS || mean(&late) < SETTLED_MS.0 && late.iter().all(|x| x.song.abs() < SETTLED_MS.1) {
        return None;
    }
    let mut q = p.clone();
    // Its own speeds; a bend, which ties the two songs' together, told for each.
    let own: Vec<Rate> = if !p.in_rates.is_empty() {
        p.in_rates.clone()
    } else {
        let (from, to) = p.bend.map_or((p.duration_ms, p.duration_ms + p.tempo_ramp_ms.max(0)), |x| (x.start_ms, x.end_ms));
        vec![Rate { at_ms: from as f64, speed: p.tempo_ratio }, Rate { at_ms: to as f64, speed: 1.0 }]
    };
    if let Some(x) = q.bend.take() {
        q.out_rates = vec![Rate { at_ms: x.start_ms as f64, speed: 1.0 }, Rate { at_ms: x.end_ms as f64, speed: 1.0 / p.tempo_ratio }];
    }
    // What is left of it where the rates are not played, for a stream shorter than planned.
    q.tempo_ramp_ms = p.bend.map_or(p.tempo_ramp_ms, |x| (x.end_ms - x.start_ms).max(0));
    let wanted: Vec<Pair> = late.iter().map(|x| Pair { song: p.in_song_ms(x.at) + x.song * p.in_ratio_at(x.at), ..*x }).collect();
    let start = p.in_start_ms as f64 + wanted[0].song - p.tempo_ratio * (wanted[0].at - p.in_delay_ms as f64).max(0.0);
    let cue = start.max(0.0).round() as i64;
    let delay = p.in_delay_ms + (-start.min(0.0) / p.tempo_ratio).round() as i64;
    let shift = (cue - p.in_start_ms) as f64;
    let wanted: Vec<Pair> = wanted.iter().map(|x| Pair { song: x.song - shift, ..*x }).collect();
    let beat = beat_between(&b.intro_beats)?;
    let last = late[late.len() - 1].at;
    let back = last + EASED_BEATS * beat;
    let mut kept = None;
    for tube in &CALM_MS[1..] {
        let path = calm(&wanted, *tube);
        let mut knots = rates(&path, p.tempo_ratio, beat, max_change, FOLLOW_STEP);
        knots.retain(|k| k.at_ms <= last);
        knots.push(Rate { at_ms: back, speed: p.in_ratio_at(back) });
        knots.extend(own.iter().copied().filter(|k| k.at_ms > back));
        q.in_rates = knots;
        (q.in_start_ms, q.in_delay_ms) = (cue, delay);
        // When splitting a bend, smoothing can put the first soft mark
        // before the cue, so rates skips its knot. Only for sustained drift
        // on steady grids, anchor it to the ramp the deck actually plays.
        let first = path[0];
        let target = cue as f64 + first.song;
        if p.bend.is_some() && !first.sure && wanted[0].song > 0.0 && first.song <= 0.0 && target >= 0.0
            && a.outro_stability >= MIN_STABILITY && b.intro_stability >= MIN_STABILITY
            && a.outro_bpm_confidence >= MIN_BPM_CONFIDENCE && b.intro_bpm_confidence >= MIN_BPM_CONFIDENCE
            && bar_beats(a) == bar_beats(b)
            && late.windows(2).all(|w| ((w[1].at - w[0].at) * p.tempo_ratio / beat - 1.0).abs() <= PAIR_SLACK)
            && apart_s(p, a, b) > APART_FREE_S
        {
            q.in_delay_ms = p.in_delay_ms;
            let start = target - q.in_song_ms(first.at);
            q.in_start_ms = start.max(0.0).round() as i64;
            if start < 0.0 {
                q.in_delay_ms = q.wall_of_in_song(-start).round() as i64;
            }
        }
        let strays = q.in_rates.iter().any(|r| (r.speed / p.in_ratio_at(r.at_ms) - 1.0).abs() > FOLLOWS_BY);
        let now = drift(&lateness(&q, a, b));
        if strays || now.len() * 4 < late.len() * 3 || mean(&now) >= 0.8 * mean(&late) {
            continue;
        }
        kept = Some(q.clone());
        if mean(&now) <= CALM_HELD_MS.0 {
            break;
        }
    }
    kept
}

/// The most it strays from its own speed for that, a share, and the beats it takes to be back at it.
const FOLLOWS_BY: f64 = 0.05;
/// Its tempo may change faster than a song's by itself could unnoticed: the song on top of it does the same.
const FOLLOW_STEP: f64 = 0.01;
const EASED_BEATS: f64 = 4.0;

/// How far a warped plan's tempos stray from the speeds they start at, percent at most; 0 unwarped.
pub(super) fn strain_pct(p: &TransitionPlan) -> f64 {
    let first = p.tempo_ratio.max(1e-9);
    let within = |r: &&Rate| r.at_ms <= p.duration_ms as f64;
    let inc = p.in_rates.iter().filter(within).map(|r| (r.speed / first - 1.0).abs());
    let out = p.out_rates.iter().filter(within).map(|r| (r.speed - 1.0).abs());
    inc.chain(out).fold(0.0, f64::max) * 100.0
}

/// Time without a convincing lock while both decks are up. The last
/// trusted hit also bounds the evidence: a run of unmatched hits
/// beyond it costs as much as a run of hits out of time.
pub(super) fn apart_s(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> f64 {
    let heard = (loop_end(p).max(p.in_heard_ms() as f64) + APART_FROM_MS)..(p.out_fade_start_ms as f64 + 0.7 * (p.out_fade_end_ms - p.out_fade_start_ms) as f64);
    if heard.is_empty() || a.outro_beats.len() < 2 || b.intro_beats.len() < 2 {
        return 0.0;
    }
    let olds: Vec<_> = a.outro_beats.iter().map(|x| (p.wall_of_out_song((x.at_ms - p.out_start_ms) as f64), x)).collect();
    let news: Vec<_> = b.intro_beats.iter().map(|x| (p.wall_of_in_song((x.at_ms - p.in_start_ms) as f64), x)).collect();
    let mut gaps = Vec::with_capacity(olds.len().max(news.len()));
    let mut gap = |x: &[(f64, &Beat)]| {
        gaps.clear();
        gaps.extend(x.windows(2).filter(|w| heard.contains(&w[0].0)).map(|w| w[1].0 - w[0].0).filter(|g| *g > 0.0));
        let mid = gaps.len() / 2;
        (!gaps.is_empty()).then(|| *gaps.select_nth_unstable_by(mid, f64::total_cmp).1)
    };
    let (Some(old), Some(new)) = (gap(&olds), gap(&news)) else { return 0.0 };
    // Against the one that beats twice as often, if either does.
    let (few, few_bars, many, many_bars, every) = if old >= new {
        (&olds, &a.outro_bars, &news, &b.intro_bars, old)
    } else {
        (&news, &b.intro_bars, &olds, &a.outro_bars, new)
    };
    let ordered = many.is_sorted_by(|x, y| x.0 <= y.0);
    let mut i = 0;
    let mut late = gaps; // Reuse the buffer now that both medians are known.
    late.clear();
    late.extend(few.iter().filter(|&&(at, beat)| heard.contains(&at) && hit(beat, few_bars)).filter_map(|&(at, _)| {
        let near = if ordered {
            // Walk up to the beat, then back to the first closest mark, even at repeated times.
            while i + 1 < many.len() && many[i].0 < at {
                i += 1;
            }
            while i > 0 && (many[i - 1].0 - at).abs() <= (many[i].0 - at).abs() {
                i -= 1;
            }
            &many[i]
        } else {
            many.iter().min_by(|y, z| (y.0 - at).abs().total_cmp(&(z.0 - at).abs()))?
        };
        hit(near.1, many_bars).then_some(near.0 - at)
    }));
    // The median is past the threshold if a majority is past it on the same side.
    let off = late.windows(APART_BEATS).filter(|w| {
        w.iter().filter(|&&ms| ms > APART_MS).count() > APART_BEATS / 2
            || w.iter().filter(|&&ms| ms < -APART_MS).count() > APART_BEATS / 2
    });
    off.count() as f64 * every / 1000.0
}

/// How long after it comes in the next song is hardly heard, ms, over how many beats, and from how far apart, two hits are
/// heard as two.
const APART_FROM_MS: f64 = 1_500.0;
const APART_BEATS: usize = 5;
const APART_MS: f64 = 22.0;

/// How far the incoming song's speed goes up and down again while the outgoing one is heard, percent: a glide one way is
/// not heard, a song that hurries and drags is.
pub(super) fn sway_pct(p: &TransitionPlan) -> f64 {
    let mut speeds = p.in_rates.iter().filter(|r| r.at_ms <= p.out_fade_end_ms as f64).map(|r| r.speed);
    let Some(first) = speeds.next() else { return 0.0 };
    let (last, moved) = speeds.fold((first, 0.0), |(was, moved), v| (v, moved + (v - was).abs()));
    50.0 * (moved - (last - first).abs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smoothing_a_pickup_past_the_cue_keeps_the_rest_of_the_beats_in_time() {
        // The soft pickup is six milliseconds into the mix. After five beats
        // the band's beat interval changes from 502 to 498 ms.
        let mut p = blank(TransitionKind::BeatMatched, 10_000, 1000, 23_000, String::new());
        p.out_fade_start_ms = 20_000;
        p.tempo_ratio = 0.98;
        p.bend = Some(crate::types::Bend { start_ms: 12_000, end_ms: 20_000 });
        let beats = |incoming: bool| (0..40).map(|i: i64| {
            let drift = 2 * i.min(5) - 2 * (i - 5).max(0) - if i < 3 { 15 } else { 0 };
            let at_ms = if incoming { 1006 + 490 * i } else { 10_006 + 500 * i + drift };
            Beat { at_ms, downbeat: i % 4 == 0, sure: i > 0 }
        }).collect();
        let mut a = TrackAnalysis { outro_beats: beats(false), outro_bpm_confidence: 1.0, outro_stability: 0.9, ..Default::default() };
        let mut b = TrackAnalysis { intro_beats: beats(true), intro_bpm_confidence: 1.0, intro_stability: 0.9, ..Default::default() };
        // The narrow path moves the first soft mark back by 9 ms. The
        // actual deck clock should land there to the nearest millisecond.
        let check = |p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis| {
            let first = drift(&lateness(p, a, b))[0];
            let target = b.intro_beats[0].at_ms as f64 + first.song * p.tempo_ratio - 9.0;
            let followed = follow_drift(p, a, b, 0.1).unwrap();
            let played = followed.in_start_ms as f64 + followed.in_song_ms(first.at);
            assert!((played - target).abs() <= 0.5, "played {played} instead of {target}");
            assert!(lateness(&followed, a, b).len() >= 39);
            followed
        };
        check(&p, &a, &b);
        let mut settled = p.clone();
        settle(&mut settled, &a, &b, 0.1);
        assert!(apart_s(&p, &a, &b) > APART_FREE_S);
        assert_eq!(apart_s(&settled, &a, &b), 0.0);

        // Only six milliseconds before the beat. Move the old band 15 ms
        // later as well, so the correction needs delay instead of a seek.
        p.in_start_ms = 0;
        p.in_delay_ms = 1500;
        for x in &mut a.outro_beats { x.at_ms += 1515; }
        for x in &mut b.intro_beats { x.at_ms -= 1000; }
        let followed = check(&p, &a, &b);
        assert_eq!(followed.in_start_ms, 0);
        assert!(followed.in_delay_ms > p.in_delay_ms);
    }

    /// A mix of forty bars holds with a drummer's loose hits in it, but not while one song runs ahead of the other.
    #[test]
    fn a_long_mix_holds_through_a_loose_hit_but_not_through_a_drift() {
        let played = |ms: &dyn Fn(usize) -> f64| (0..160).map(|i| (ms(i), true)).collect::<Vec<_>>();
        let jitter = |i: usize| [6.0, -9.0, 3.0, 11.0, -7.0, -2.0, 8.0][i % 7];
        assert!(together(&played(&jitter)));
        assert!(together(&played(&|i| if i == 70 { 45.0 } else { jitter(i) })), "one hit 45 ms off");
        assert!(!together(&played(&|i| if i == 70 { 65.0 } else { jitter(i) })), "too far to pass for a loose one");
        assert!(!together(&played(&|i| if i % 8 == 0 { 40.0 } else { jitter(i) })), "every eighth beat is heard twice");
        assert!(!together(&played(&|i| if (60..70).contains(&i) { 24.0 } else { jitter(i) })), "two bars of one song ahead");
        assert!(!together(&played(&|i| i as f64 * 0.3)), "a slow drift");
        assert!(!together(&[(5.0, true), (45.0, true), (5.0, true)]), "a short mix has no beats to spare");
        assert!(together(&[(6.0, true), (-6.0, true), (45.0, false)]));
    }

    #[test]
    fn the_calmest_way_through_loose_beats_is_straight_and_keeps_a_real_tempo_change() {
        let trembling: Vec<Pair> = (0..32).map(|i| Pair { at: 500.0 * i as f64, song: 500.0 * i as f64 + if i % 2 == 0 { 5.0 } else { -5.0 }, sure: true }).collect();
        let speeds = |beats: &[Pair]| {
            let way = calm(beats, 6.0);
            assert_eq!(way.len(), beats.len());
            for (x, y) in way.iter().zip(beats) {
                assert_eq!(x.at, y.at);
                assert!((x.song - y.song).abs() <= 6.0 + 1e-6, "beat at {} ms moved more than 6 ms", y.at);
            }
            way.windows(2).map(|w| (w[1].song - w[0].song) / (w[1].at - w[0].at)).collect::<Vec<_>>()
        };
        let way = speeds(&trembling);
        assert!(way.iter().all(|v| (v - 1.0).abs() < 1e-3), "{way:?}");
        // Half of it 4 % faster.
        let bent: Vec<Pair> = (0..32).map(|i| Pair { at: 500.0 * i as f64, song: 500.0 * i as f64 + 20.0 * (i as f64 - 16.0).max(0.0), sure: true }).collect();
        let way = speeds(&bent);
        assert!((way[2] - 1.0).abs() < 2e-3 && (way[29] - 1.04).abs() < 2e-3, "{way:?}");
    }

    #[test]
    fn a_glide_one_way_does_not_sway_and_a_song_that_hurries_and_drags_does() {
        let mix = |speeds: &[f64]| {
            let mut p = super::super::blank(crate::types::TransitionKind::BeatMatched, 0, 0, 10_000, String::new());
            p.in_rates = speeds.iter().enumerate().map(|(i, &speed)| Rate { at_ms: 1000.0 * i as f64, speed }).collect();
            sway_pct(&p)
        };
        assert_eq!(mix(&[]), 0.0);
        assert!(mix(&[0.95, 0.97, 1.0]) < 1e-9);
        assert!((mix(&[1.0, 1.02, 1.0]) - 2.0).abs() < 1e-9);
    }

    #[test]
    fn an_unmeasured_ending_cannot_win_as_a_perfect_lock() {
        let mut p = super::super::blank(crate::types::TransitionKind::BeatMatched, 0, 0, 30_000, String::new());
        (p.in_fade_end_ms, p.out_fade_start_ms, p.out_fade_end_ms) = (1000, 24_000, 30_000);
        let beats = |range: std::ops::Range<i64>, step: i64| range.map(|i| Beat {
            at_ms: i * step, downbeat: i % 4 == 0, sure: true,
        }).collect::<Vec<_>>();
        let mut a = TrackAnalysis { outro_beats: beats(0..60, 500), ..Default::default() };
        let mut b = TrackAnalysis { intro_beats: beats(0..60, 500), ..Default::default() };
        assert_eq!(apart_s(&p, &a, &b), 0.0);
        b.intro_beats.truncate(40);
        assert!(apart_s(&p, &a, &b) > 5.0);
        a.outro_beats.truncate(40);
        assert_eq!(apart_s(&p, &a, &b), 0.0, "no more hits on either deck");
    }

    #[test]
    fn beats_heard_beside_each_other_are_counted_for_as_long_as_they_last() {
        let beats = |off: &dyn Fn(i64) -> i64| (0..60).map(|i| Beat { at_ms: 500 * i + off(i), downbeat: i % 4 == 0, sure: true }).collect::<Vec<_>>();
        let song = |beats| TrackAnalysis { outro_beats: beats, ..TrackAnalysis::default() };
        let a = song(beats(&|_| 0));
        let next = |off: &dyn Fn(i64) -> i64| TrackAnalysis { intro_beats: beats(off), ..TrackAnalysis::default() };
        let mut p = super::super::blank(crate::types::TransitionKind::BeatMatched, 0, 0, 30_000, String::new());
        (p.in_fade_end_ms, p.out_fade_start_ms, p.out_fade_end_ms) = (1000, 24_000, 30_000);
        assert_eq!(apart_s(&p, &a, &next(&|_| 0)), 0.0);
        assert_eq!(apart_s(&p, &a, &next(&|i| if i == 20 { 60 } else { 0 })), 0.0, "one loose hit");
        let late = apart_s(&p, &a, &next(&|i| if (20..40).contains(&i) { 40 } else { 0 }));
        assert!((8.0..=11.0).contains(&late), "twenty beats of half a second: {late}");
    }
}
