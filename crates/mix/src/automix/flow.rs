//! What a shuffled queue plays next when AutoMix is on: of the next few songs, the one that mixes best with the song
//! before it. A smooth mix needs two tempos close together, and two songs drawn at random rarely have them (one pair in
//! six over a mixed library): looking [`LOOK`] songs ahead finds one for about half of them. A DJ brings nearly any two
//! together, but not equally well: best where neither is heard to change its tempo, and then where the mix is cleanest.

mod intro;
mod passage;
mod run;
pub use run::Run;
pub(super) use run::Shape;
mod texture;

use intro::Intro;
use passage::Passage;
use super::plan::{at_end, at_start, bar_beats, bar_ms, camelot_dist, grid_ok, tempo_limit, tempo_reach, MAX_SKIP_MS};
use super::structure::harmony_fit;
use super::tempo::match_ratio;
use crate::types::{AutoMixSettings, Edge, MixStyle, TrackAnalysis};

/// The songs looked through for each next one. None is passed over more often than this.
pub const LOOK: usize = 10;
/// Initial shortlist. DJ runs can spend additional auditions on a weak result.
/// Each can check one alternate arrangement on a musical conflict.
const TRIED: usize = 3;
/// How much a reserve has to improve on a shortlisted plan.
pub(super) const RESERVE_MARGIN: f64 = 0.55;
/// The shortest steady run a mix is laid over, bars.
const STEADY_BARS: f64 = 4.0;
/// Keys this far apart on the Camelot wheel are as bad as any.
const KEYS_FAR: i32 = 4;
/// How much the tempos count in [`Ends::carries`]; the keys count for the rest.
const TEMPO_SHARE: f64 = 0.5;

/// A tempo gap this wide counts in full; the wider ones a DJ still crosses, less gladly.
const EASY_GAP: f64 = 0.22;

/// The ends of a song, as far as mixing them on the beat goes: each gridded, when it is steady near enough to the
/// song's first or last music.
#[derive(Clone, Debug)]
pub struct Ends {
    start: Option<TrackAnalysis>,
    end: Option<TrackAnalysis>,
    follows_hits: bool,
    intro: Option<Intro>,
    opening: Option<Passage>,
    closing: Option<Passage>,
    treble: Option<f64>,
    texture: Option<texture::Opening>,
    cues: super::plan::phrases::Cues,
}

/// Live drummers can leave the fixed grid early. A run of measured
/// attacks connecting it to the last playable phrase gives the DJ
/// planner a chance to lock beat by beat. Never extend the grid itself.
fn continues(song: &TrackAnalysis) -> bool {
    let beat = 60_000.0 / song.bpm;
    let mut last = song.outro_grid_to_ms;
    let mut hits = 0;
    for hit in song.outro_beats.iter().filter(|x| x.sure && x.at_ms > song.outro_grid_to_ms) {
        if hit.at_ms > song.silence_end_ms { break; }
        let beats = (hit.at_ms - last) as f64 / beat;
        if !(0.85..=1.15).contains(&beats) && !(1.85..=2.15).contains(&beats) { break; }
        hits += 1;
        last = hit.at_ms;
        if hits >= bar_beats(song) && song.silence_end_ms - last <= MAX_SKIP_MS { return true; }
    }
    false
}

/// Use the same input as opening nomination for the absolute preference
/// model. Missing data must not look like a perfect spectral match.
pub(super) fn texture_fit(out: &TrackAnalysis, inc: &TrackAnalysis) -> Option<f64> {
    Some(texture::Opening::of(inc)?.fit(texture::treble(out.tail.as_ref()?)?))
}

impl Ends {
    pub fn of(a: &TrackAnalysis) -> Ends {
        let bare = |x: TrackAnalysis| TrackAnalysis { intro_bars: Vec::new(), outro_bars: Vec::new(), intro_beats: Vec::new(), outro_beats: Vec::new(), ..x };
        let steady = |x: &TrackAnalysis, from: i64, to: i64| grid_ok(x) && (to <= 0 || (to - from) as f64 >= STEADY_BARS * bar_ms(x));
        let start = at_start(a).0;
        let end = at_end(a).0;
        let fixed = end.outro_grid_to_ms <= 0 || end.silence_end_ms - end.outro_grid_to_ms <= MAX_SKIP_MS;
        let follows_hits = !fixed && grid_ok(&end) && continues(&end);
        Ends {
            follows_hits,
            intro: Intro::of(a),
            opening: Passage::of(a, false),
            closing: Passage::of(a, true),
            treble: a.tail.as_ref().and_then(texture::treble),
            texture: texture::Opening::of(a),
            cues: super::plan::phrases::Cues::of(a),
            start: (steady(&start, start.intro_grid_from_ms, start.intro_grid_to_ms) && start.intro_grid_from_ms - start.silence_start_ms <= MAX_SKIP_MS).then(|| bare(start)),
            end: (steady(&end, end.outro_grid_from_ms, end.outro_grid_to_ms) && (fixed || follows_hits)).then(|| bare(end)),
        }
    }

    /// How likely `next` mixes in over this song's end on the beat, 0 to 1: the closer their tempos and keys the
    /// likelier; None where it cannot.
    pub fn carries(&self, next: &Ends, s: &AutoMixSettings) -> Option<f64> {
        if self.follows_hits && s.style != MixStyle::Dj { return None; }
        let (a, b) = (self.end.as_ref()?, next.start.as_ref()?);
        let (gap, reach) = ((match_ratio(a.bpm, b.bpm) - 1.0).abs(), tempo_reach(s));
        let bars = (bar_beats(a), bar_beats(b));
        // Where a key is not sure, the notes themselves.
        let notes = || Some(0.5 - 0.5 * harmony_fit(&a.tail.as_ref()?.harmony, &b.head.as_ref()?.harmony)?);
        let keys = match camelot_dist(a, b) {
            Some(d) if d < KEYS_FAR => f64::from(d) / f64::from(KEYS_FAR),
            Some(_) => 1.0,
            None => notes().unwrap_or(0.5),
        };
        (gap <= reach && (bars.0 == bars.1 || matches!(bars, (2, 4) | (4, 2)))).then(|| (1.0 - TEMPO_SHARE * gap / reach.min(EASY_GAP) - (1.0 - TEMPO_SHARE) * keys).max(0.01))
    }

    /// If three complete mixes were weak, look for a steady intro
    /// with room before its first line and little tempo correction.
    /// No vocal cue means no evidence for a long instrumental lead-in.
    fn opening(&self, next: &Ends) -> Option<f64> {
        let (a, b) = (self.end.as_ref()?, next.start.as_ref()?);
        if a.outro_bpm <= 0.0 || b.intro_bpm <= 0.0 || !b.intro_stability.is_finite() { return None; }
        let stretch = match_ratio(a.outro_bpm, b.intro_bpm).log2().abs();
        let space = b.vocal_start_ms.clamp(0, 16_000) as f64 / 16_000.0;
        // A two-semitone speed change costs the full credit for space.
        Some(f64::from(b.intro_stability) + space - 6.0 * stretch)
    }

    /// Estimate the finished arrangement before paying for the full
    /// search. The two fits differ most in how much a tempo change
    /// costs when the incoming deck cannot take it alone.
    fn estimate(&self, next: &Ends, one_deck: bool) -> Option<f64> {
        let (a, b) = (self.end.as_ref()?, next.start.as_ref()?);
        const VOICE: usize = 3;
        let voice = b.head.as_ref()?.part(VOICE);
        let blocks = 20_000 / Edge::LEVEL_MS as usize;
        let voice = voice.get(..blocks)?;
        if !(-60.0..0.0).contains(&b.lufs) { return None; }
        let clear = voice.iter().filter(|&&v| -0.5 * f32::from(v) <= b.lufs - 12.0).count() as f64 / blocks as f64;
        let space = if b.vocal_end_ms > b.vocal_start_ms {
            b.vocal_start_ms.saturating_sub(b.silence_start_ms).clamp(0, 16_000) as f64 / 16_000.0
        } else { 0.5 };
        let same_pulse = f64::from((a.bpm / b.bpm).log2().abs() < 0.6);
        let close = (1.0 - 4.0 * match_ratio(a.bpm, b.bpm).log2().abs()).max(0.0);
        // Positive ridge fits to the full planner's worth on 3,045
        // ordered pairs. Only compare within one tempo class, so the
        // constant cancels. No artist, title or recording identifiers.
        let [speed, pulse, steady, intro, open] = if one_deck {
            [0.092, 0.438, 0.620, 0.435, 0.525]
        } else {
            [1.809, 0.309, 0.444, 0.387, 0.490]
        };
        Some(speed * close + pulse * same_pulse + steady * f64::from(b.stability) + intro * space + open * clear)
    }

    /// How soon `next` is tried after this song, the higher the sooner; None where the two cannot be on one beat.
    fn hopes(&self, next: &Ends, s: &AutoMixSettings) -> Option<f64> {
        self.carries(next, s)?;
        // Try songs that need a tempo change on only one deck first.
        let gap = (match_ratio(self.end.as_ref()?.bpm, next.start.as_ref()?.bpm) - 1.0).abs();
        Some(if gap <= tempo_limit(s) { 1.0 } else { 0.0 })
    }
}

/// A song waiting its turn.
#[derive(Clone, Copy, Debug)]
pub struct Waiting<'a> {
    /// None for a song not analysed.
    pub ends: Option<&'a Ends>,
    /// How often another song went before it.
    pub passed: usize,
    /// It may go before the songs ahead of it.
    pub free: bool,
}

/// Among strong DJ mixes within a tenth of a point, favor the one
/// with an easier next transition. Compare the cached ends only.
/// A due song must follow even if a later one would fit better.
fn continuation(pick: usize, near: &[Waiting], s: &AutoMixSettings) -> f64 {
    let Some(end) = near[pick].ends else { return 0.0 };
    let mut remaining = near.iter().take(LOOK).enumerate().filter(|(i, _)| *i != pick);
    let Some((i, first)) = remaining.next() else { return 0.0 };
    let due = first.passed >= LOOK - usize::from(i < pick);
    let later = remaining.filter(|(_, w)| !due && w.free).map(|(_, w)| w);
    std::iter::once(first).chain(later).filter_map(|w| {
        let next = w.ends?;
        let fit = end.carries(next, s)?;
        // A change of pace or texture can spoil a good key match.
        let distance = end.closing.as_ref().zip(next.opening.as_ref())
            .map_or(0.0, |(a, b)| a.distance(b));
        Some(fit / (1.0 + distance / 20.0))
    }).fold(0.0, f64::max)
}

/// Which of `near`, the next songs in their shuffled order, plays after the song ending in `end`: of the few likeliest to
/// mix well the one whose mix is worth the most (`worth`, None without a reliable score), else the first in turn. A song
/// that has waited long enough goes first.
pub fn next(end: &Ends, near: &[Waiting], s: &AutoMixSettings, worth: impl Fn(usize) -> Option<f64>) -> usize {
    choose(end, near, s, &worth)
}

/// Each score plans a transition. Share the search and sorting code across all scoring callbacks.
type Worth<'a> = dyn Fn(usize) -> Option<f64> + 'a;
/// What the mix after that one is worth, by the entry before it and the two it is between.
type Following<'a> = dyn Fn(Option<usize>, usize, usize) -> Option<f64> + 'a;

fn choose(end: &Ends, near: &[Waiting], s: &AutoMixSettings, worth: &Worth) -> usize {
    if s.style != MixStyle::Dj || near.first().is_none_or(|w| w.passed >= LOOK) {
        return 0;
    }
    let mut fits: Vec<_> = near.iter().enumerate().filter(|(i, w)| *i == 0 || w.free)
        .filter_map(|(i, w)| Some((i, end.hopes(w.ends?, s)?, 0.0_f64))).collect();
    if fits.is_empty() {
        return end.closing.as_ref().map_or(0, |tail| tail.retry(near, worth));
    }
    fits.sort_by(|a, b| b.1.total_cmp(&a.1));
    if fits.len() > TRIED {
        // Keep the first tempo-compatible song in contention. Within
        // each class, replace queue order only with comparable evidence.
        let rest = &mut fits[1..];
        let split = rest.partition_point(|&(_, fit, _)| fit > 0.0);
        let (one, both) = rest.split_at_mut(split);
        for group in [one, both] {
            if group.len() > 1 && group.iter_mut().all(|(i, tier, weight)| {
                let Some(score) = near[*i].ends.and_then(|b| end.estimate(b, *tier > 0.0)) else { return false };
                *weight = score;
                true
            }) {
                group.sort_by(|a, b| b.2.total_cmp(&a.2));
            }
        }
    }
    let shortlist = &fits[..fits.len().min(TRIED)];
    let winner = shortlist.iter().filter_map(|&(i, ..)| {
        let score = worth(i)?;
        let bonus = if score >= 1.2 && shortlist.len() > 1 {
            0.1 * continuation(i, near, s)
        } else { 0.0 };
        Some((i, score, score + bonus))
    }).max_by(|a, b| a.2.total_cmp(&b.2).then(a.1.total_cmp(&b.1)).then(b.0.cmp(&a.0)))
        .map(|(i, score, _)| (i, score));
    // The first song may have a good handoff despite a distant tempo.
    // Before moving it aside for a weak choice, use a vacant audition
    // slot to compare the two finished plans. Keep the same search cap.
    if shortlist.len() < TRIED && near[0].ends.is_some()
        && !shortlist.iter().any(|r| r.0 == 0) {
        let Some((pick, best)) = winner else { return 0 };
        if best < 1.2 && worth(0).is_some_and(|first| first >= best) { return 0; }
        return pick;
    }
    let (pick, best) = match winner {
        Some(pair) => pair,
        // Three rejected plans merit the same reserve as a weak mix,
        // but only if we know the first song cannot mix either.
        None if shortlist.iter().any(|r| r.0 == 0) => (0, 0.0),
        None => return 0,
    };
    if best >= 1.2 || fits.len() < TRIED { return pick; }
    // Preserve the one-deck reserve for particularly weak shortlists.
    // The two reserve paths share a single extra song.
    if best < 0.85 {
        let reserve = fits.iter().skip(TRIED).take_while(|(_, fit, _)| *fit > 0.0)
            .filter_map(|&(i, ..)| Some((i, end.opening(near[i].ends?)?)))
            .max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)));
        if let Some((i, _)) = reserve {
            return if worth(i).is_some_and(|score| score > (best + RESERVE_MARGIN).max(1.2)) { i } else { pick };
        }
    }
    // An earlier phrase may work even when the fixed grids do not.
    // Leave custom tempo limits and varispeed on the conservative path.
    if !s.keep_pitch || s.max_tempo_change_pct != MixStyle::Dj.tempo_pct() { return pick; }
    let Some(tail) = &end.end else { return pick };
    let reserve = near.iter().enumerate()
        .filter(|(i, w)| (*i == 0 || w.free) && !shortlist.iter().any(|r| r.0 == *i))
        .filter_map(|(i, w)| Some((i, w.ends?.intro.as_ref()?.chance(tail.outro_bpm)?)))
        .max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)));
    if let Some((i, _)) = reserve {
        if worth(i).is_some_and(|score| score >= (best + RESERVE_MARGIN).max(1.2)) { return i; }
    }
    pick
}

/// The last check before displacing the current shuffle choice.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Audition {
    /// Compare already measured openings for a recurring pattern.
    Contrast { current: usize },
    Pickup,
    Compare { current: usize, texture_gain: f64 },
}

/// Choose the next entry of a DJ run. Keep decisive matches cheap. For a
/// weak opening audition up to three more songs, then compare the way out of
/// two close choices. A large treble change can nominate two more openings.
/// One remaining challenger can displace a weak result on the sound of
/// the actual handoff. All callbacks operate on queue positions in `near`.
/// The first argument to `following` is the preceding entry on this
/// route, or None when the route leads straight from the playing song.
/// `prepared` identifies the winner's exit from the preceding draw.
/// Its full assessment is available through `worth` at no extra cost.
pub fn next_in_run(
    end: &Ends, near: &[Waiting], s: &AutoMixSettings, prepared: Option<usize>,
    worth: impl Fn(usize) -> Option<f64>, following: impl Fn(Option<usize>, usize, usize) -> Option<f64>,
    accept: impl Fn(usize, Audition) -> bool,
) -> usize {
    choose_in_run(end, near, s, prepared, &worth, &following, &accept)
}

fn choose_in_run(
    end: &Ends, near: &[Waiting], s: &AutoMixSettings, prepared: Option<usize>,
    worth: &Worth, following: &Following, accept: &dyn Fn(usize, Audition) -> bool,
) -> usize {
    if s.style != MixStyle::Dj || !s.keep_pitch || s.max_tempo_change_pct != MixStyle::Dj.tempo_pct()
        || near.len() < 3 || near.len() > LOOK || near[0].passed >= LOOK || near.iter().any(|w| w.ends.is_none())
    {
        return choose(end, near, s, worth);
    }
    // A second opinion can revisit the same pair. Cache refusals as well
    // as scores by queue position within this decision.
    let memo = std::cell::Cell::new([None; LOOK]);
    let probe = |i: usize| {
        let mut scores = memo.get();
        if let Some(value) = scores[i] { return value; }
        let value = worth(i);
        scores[i] = Some(value);
        memo.set(scores);
        value
    };
    let mut first = choose(end, near, s, &probe);
    // Compare the exit again at its new position. Leave the first
    // song in place if its opening was never examined. A continuation
    // bonus is at most a tenth, so require a larger lead to overrule it.
    if let Some(i) = prepared.filter(|&i| i < near.len() && (i == 0 || near[i].free) && i != first) {
        if let Some(Some(current)) = memo.get()[first] {
            if probe(i).is_some_and(|v| v >= 1.2 && v > current + 0.1) { first = i; }
        }
    }
    let mut scores = memo.get();
    let pick = expand(end, near, s, &probe, first, &mut scores).unwrap_or_else(||
        choose_route(near, s, first, &scores, following, &|i, current| accept(i, Audition::Contrast { current })));
    let Some(last) = end.treble else { return pick };
    if let Some(i) = texture::compare(last, near, pick, &probe) {
        return if accept(i, Audition::Pickup) { i } else { pick };
    }
    if !s.filter_effects || !s.beat_match || s.gapless { return pick; }
    let Some((i, texture_gain)) = texture::alternative(last, near, pick) else { return pick };
    // A failed beat match can be an excellent exchange at the original
    // speeds. Keep a solid result, including one found by lookahead.
    if probe(pick).is_some_and(|score| score >= 0.85) { return pick; }
    if accept(i, Audition::Compare { current: pick, texture_gain }) { i } else { pick }
}

type Trials = [Option<Option<f64>>; LOOK];

/// Try up to three more openings. A decisive win needs no tie-break.
fn expand(
    end: &Ends, near: &[Waiting], s: &AutoMixSettings,
    worth: &Worth, pick: usize, scores: &mut Trials,
) -> Option<usize> {
    // Reserve one of the three extra auditions for a change of
    // pulse. A musical bridge may be invisible to the tempo shortlist.
    let mut budget = 3;
    if s.filter_effects && s.beat_match && s.bass_swap && !s.gapless && scores[pick].flatten().is_none_or(|v| v < 1.2) {
        let bridge = near.iter().enumerate().find(|(i, w)| *i != pick && (*i == 0 || w.free)
            && scores[*i].is_none() && w.ends.is_some_and(|b| end.cues.leads_to(&b.cues, s)));
        if let Some((i, _)) = bridge {
            if scores[pick].is_none() { budget -= 1; }
            let current = *scores[pick].get_or_insert_with(|| worth(pick));
            let score = worth(i);
            scores[i] = Some(score);
            budget -= 1;
            if score.is_some_and(|v| v >= (current.unwrap_or(0.0) + RESERVE_MARGIN).max(1.2)) { return Some(i); }
        }
    }
    let best = scores[pick].flatten();
    if let Some(current) = best.filter(|v| *v >= 0.25) {
        // For a usable opening prefer songs within one deck's reach.
        // Keep the remaining budget when that class is exhausted.
        let mut candidates: Vec<_> = near.iter().enumerate()
            .filter(|(i, w)| (*i == 0 || w.free) && scores[*i].is_none())
            .filter_map(|(i, w)| {
                let song = w.ends?;
                if end.hopes(song, s)? <= 0.0 { return None; }
                Some((i, end.estimate(song, true)?))
            }).collect();
        candidates.sort_by(|a, b| b.1.total_cmp(&a.1));
        for (i, _) in candidates.into_iter().take(budget) {
            let trial = worth(i);
            budget -= 1;
            if trial.is_some_and(|v| v >= (current + RESERVE_MARGIN).max(1.2)) { return Some(i); }
            scores[i] = Some(trial);
        }
    }

    // A weak opening can exhaust the tempo shortlist without using
    // all its probes. Try the closest sounding untested passage. Keep
    // the wider search for known failures below a quarter grade.
    if budget == 0 || best.is_some_and(|v| v >= 0.85) || !s.beat_match || !s.filter_effects || s.gapless {
        return None;
    }
    let tail = end.closing.as_ref()?;
    let mut candidates: Vec<_> = near.iter().enumerate()
        .filter(|(i, w)| *i != pick && (*i == 0 || w.free) && scores[*i].is_none())
        .filter_map(|(i, w)| Some((i, tail.distance(w.ends?.opening.as_ref()?))))
        .collect();
    candidates.sort_by(|a, b| a.1.total_cmp(&b.1));
    // If even the first song has no comparable grade, keep one
    // challenger. For a known weak grade, stop at the first clear win.
    if best.is_none() { budget = 1; }
    for (i, _) in candidates.into_iter().take(budget) {
        let trial = worth(i);
        scores[i] = Some(trial);
        if let Some(current) = best.filter(|v| *v >= 0.25) {
            if trial.is_some_and(|v| v >= (current + RESERVE_MARGIN).max(1.2)) { return Some(i); }
        }
    }
    // When the grid search abstained, pay for the original opening
    // only if one of the alternatives could overtake it.
    if scores[pick].is_none() && scores.iter().flatten().flatten().any(|v| *v >= 1.2) {
        scores[pick] = Some(worth(pick));
    }
    None
}

fn choose_route(
    near: &[Waiting], s: &AutoMixSettings, pick: usize, scores: &Trials,
    following: &Following, contrast: &dyn Fn(usize, usize) -> bool,
) -> usize {
    let Some(original) = scores[pick] else { return pick };
    let Some(best) = original else {
        // There is no comparable grade for a clean ending or an unsteady
        // live take. Only a proven strong opening may replace it.
        return scores.iter().enumerate().filter_map(|(i, trial)| {
            let v = (*trial).flatten()?;
            (v >= 1.2 && (i == 0 || near[i].free)).then_some((i, v))
        }).max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0))).map_or(pick, |x| x.0);
    };

    // A weak opening can leave a much stronger reserve idle even after
    // we paid for its full plan. Require the same margin over a neutral
    // score and over the current pick.
    let upgrade = if best < 0.25 { best.max(0.0) + RESERVE_MARGIN } else { (best + RESERVE_MARGIN).max(1.2) };
    let mut ranked: Vec<_> = scores.iter().enumerate().filter_map(|(i, trial)| {
        let score = (*trial).flatten()?;
        (i == pick || score >= upgrade || (score <= best && score >= best - 0.1 && score > 0.0))
            .then_some((i, score))
    }).collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| (b.0 == pick).cmp(&(a.0 == pick))));
    let (leader, score) = ranked[0];
    if s.previous.is_some() && score >= 0.85 && s.filter_effects && !s.gapless && s.beat_match {
        // Compare both exits on their own route. Beyond a tenth of a
        // grade the exit must make up the whole difference.
        // Reuse the two exit probes instead of adding another pass.
        let alternate = scores.iter().enumerate().filter_map(|(i, trial)| {
            let rival = (*trial).flatten()?;
            (i != leader && rival >= 0.85 && rival >= score - 0.2
                && (i == 0 || near[i].free) && contrast(i, leader)).then_some((i, rival))
        }).max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)));
        if let Some((other, rival)) = alternate {
            let (Some(to), Some(alt)) = (exit_for(near, s, leader), exit_for(near, s, other)) else { return leader };
            let Some(exit) = following(None, leader, to) else { return leader };
            let Some(second) = following(None, other, alt) else { return leader };
            let tolerance = if rival >= score - 0.1 { 0.1 } else { 0.0 };
            if second >= 0.85 && second + rival >= exit + score - tolerance { return other; }
            return leader;
        }
    }
    let Some(&(other, rival)) = ranked.get(1) else { return leader };
    if rival <= 0.0 || score - rival > 0.1 { return leader; }

    // Keep an outstanding first transition. Only consider taking the
    // other route when the openings are close and the first exit is weak.
    let Some(to) = successor(near, s, leader, None) else { return leader };
    let Some(exit) = following(None, leader, to).filter(|v| *v < 1.2) else { return leader };
    let Some(alt) = successor(near, s, other, None) else { return leader };
    let Some(second) = following(None, other, alt) else { return leader };
    let advantage = second - exit - (score - rival);
    if second >= 1.2 && advantage > 0.5 { return other; }

    // A comparable second transition can hide a dead end one song later.
    // Probe at most one more link per branch and require positive evidence
    // for both. Never trade two worse mixes for a speculative third.
    if advantage < 0.0 || second < 0.5 || near.len() < 4 { return leader; }
    let third = |start, next| following(Some(start), next, successor(near, s, next, Some(start))?);
    if let Some(a) = third(leader, to).filter(|v| *v < 0.75) {
        if third(other, alt).is_some_and(|b| b >= 1.2 && b - a > 0.75) { return other; }
    }
    leader
}

/// A change of pace can lead off the beat grid. In that case compare
/// the closest passage, still requiring a full plan for each exit.
/// A due entry has already won in `successor`.
fn exit_for(near: &[Waiting], s: &AutoMixSettings, from: usize) -> Option<usize> {
    if let Some(i) = successor(near, s, from, None) { return Some(i); }
    let tail = near[from].ends?.closing.as_ref()?;
    let first = usize::from(from == 0);
    near.iter().enumerate().filter(|(i, w)| *i != from && (*i == first || w.free))
        .filter_map(|(i, w)| Some((i, tail.distance(w.ends?.opening.as_ref()?))))
        .min_by(|a, b| a.1.total_cmp(&b.1)).map(|x| x.0)
}

/// Project the pass limit by position, even for duplicate recordings.
/// Both earlier picks displaced each waiting entry that preceded them.
fn successor(near: &[Waiting], s: &AutoMixSettings, from: usize, earlier: Option<usize>) -> Option<usize> {
    let end = near[from].ends?;
    let remaining = |i: usize| i != from && Some(i) != earlier;
    let first = (0..near.len()).find(|&i| remaining(i))?;
    let passes = usize::from(first < from) + usize::from(earlier.is_some_and(|i| first < i));
    if near[first].passed >= LOOK - passes { return Some(first); }
    near.iter().enumerate().filter(|(i, w)| remaining(*i) && (*i == first || w.free))
        .filter_map(|(i, w)| Some((i, end.carries(w.ends?, s)?)))
        .max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0))).map(|x| x.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(bpm: f64, key: i32) -> Ends {
        Ends::of(&TrackAnalysis {
            duration_ms: 200_000, silence_end_ms: 200_000, bpm, bpm_confidence: 0.9, stability: 0.9, beats_per_bar: 4, key, key_confidence: 0.9, ..Default::default()
        })
    }

    fn waiting<'a>(songs: &'a [Ends]) -> Vec<Waiting<'a>> {
        songs.iter().map(|e| Waiting { ends: Some(e), passed: 0, free: true }).collect()
    }

    #[test]
    fn dj_rechecks_a_large_treble_jump_without_repeating_probes() {
        let style = MixStyle::Dj;
        let s = AutoMixSettings { style, max_tempo_change_pct: style.tempo_pct(), ..Default::default() };
        let mut end = song(120., 1);
        end.treble = Some(-30.);
        let songs = [104, 60, 62, 64].map(|high| {
            let mut item = song(120., 1);
            item.texture = texture::Opening::of(&TrackAnalysis {
                head: Some(Edge { highs: vec![high; Edge::LEVELS], bass_percent: vec![40; Edge::LEVELS], ..Default::default() }),
                intro_bars: vec![crate::types::BarProfile { repeat8: Some(0.7), ..Default::default() }],
                ..Default::default()
            });
            item
        });
        let mut near = waiting(&songs);
        near[1].free = false;
        let decide = |near: &[Waiting], best, clear| {
            let tried = std::cell::RefCell::new(Vec::new());
            next_in_run(&end, near, &s, None, |i| {
                assert_ne!(i, 1);
                assert!(!tried.borrow().contains(&i));
                tried.borrow_mut().push(i);
                [Some(best), Some(1.5), None, Some(0.58)][i]
            }, |_, _, _| None, |i, check| { assert_eq!(i, 3); assert_eq!(check, Audition::Pickup); clear })
        };
        assert_eq!(decide(&near, 0.7, true), 3);
        assert_eq!(decide(&near, 0.7, false), 0);
        assert_eq!(decide(&near, 0.9, true), 0);
        assert_eq!(decide(&near, 1.3, true), 0);
        let weak = |near: &[Waiting], s: &AutoMixSettings, accept| {
            let attempts = std::cell::Cell::new([false; 4]);
            next_in_run(&end, near, s, None, |i| {
                assert_ne!(i, 1);
                let mut tried = attempts.get();
                assert!(!tried[i]);
                tried[i] = true;
                attempts.set(tried);
                None
            }, |_, _, _| None, |i, check| {
                assert_eq!(i, 2);
                assert!(matches!(check, Audition::Compare { current: 0, texture_gain } if texture_gain > 0.25));
                accept
            })
        };
        assert_eq!(weak(&near, &s, true), 2);
        assert_eq!(weak(&near, &s, false), 0);
        assert_eq!(weak(&near, &AutoMixSettings { filter_effects: false, ..s.clone() }, true), 0);
        assert_eq!(weak(&near, &AutoMixSettings { gapless: true, ..s.clone() }, true), 0);
        near[0].passed = LOOK;
        assert_eq!(weak(&near, &s, true), 0);
        assert_eq!(decide(&near, 0.7, true), 0);
    }

    #[test]
    fn dj_checks_both_exits_only_for_a_close_opening() {
        let style = MixStyle::Dj;
        let s = AutoMixSettings { style, max_tempo_change_pct: style.tempo_pct(), ..Default::default() };
        let songs = [song(120., 1), song(120., 1), song(120., 1)];
        let mut near = waiting(&songs);
        let decide = |near: &[Waiting], best, exit| {
            let tried = std::cell::RefCell::new(Vec::new());
            let pick = next_in_run(&songs[0], near, &s, None, |i| Some([best, 0.9, 0.3][i]), |prior, i, j| {
                assert_eq!(prior, None);
                assert_ne!(i, j);
                tried.borrow_mut().push((i, j));
                if i == 0 { exit } else { Some(1.7) }
            }, |_, _| unreachable!());
            (pick, tried.into_inner())
        };
        assert_eq!(decide(&near, 0.95, Some(0.1)), (1, vec![(0, 1), (1, 0)]));
        assert_eq!(decide(&near, 0.95, None), (0, vec![(0, 1)]));
        assert_eq!(decide(&near, 1.4, Some(0.1)), (0, vec![]));
        near[0].passed = LOOK;
        assert_eq!(decide(&near, 0.95, Some(0.1)), (0, vec![]));
    }

    #[test]
    fn the_previous_exit_competes_again_only_when_still_eligible() {
        let style = MixStyle::Dj;
        let s = AutoMixSettings { style, max_tempo_change_pct: style.tempo_pct(), ..Default::default() };
        let songs = vec![song(120., 1); 5];
        let mut near = waiting(&songs);
        let decide = |near: &[Waiting], prepared, score| {
            let tried = std::cell::RefCell::new(Vec::new());
            let pick = next_in_run(&songs[0], near, &s, Some(prepared), |i| {
                assert!(!tried.borrow().contains(&i));
                tried.borrow_mut().push(i);
                Some([1.5, 0.6, 0.7, 0.1, score][i])
            }, |_, _, _| None, |_, _| false);
            (pick, tried.into_inner())
        };
        assert_eq!(decide(&near, 4, 1.8), (4, vec![0, 1, 2, 4]));
        assert_eq!(decide(&near, 4, 1.55).0, 0);
        assert_eq!(decide(&near, 10, 2.), (0, vec![0, 1, 2]));
        near[4].free = false;
        assert_eq!(decide(&near, 4, 1.8), (0, vec![0, 1, 2]));
        near[4].free = true;
        near[0].passed = LOOK;
        assert_eq!(decide(&near, 4, 1.8), (0, vec![]));
    }

    #[test]
    fn a_change_of_shape_needs_a_close_opening_and_a_good_exit() {
        let style = MixStyle::Dj;
        let s = AutoMixSettings { style, previous: Some(crate::types::TransitionKind::BeatMatched),
            max_tempo_change_pct: style.tempo_pct(), ..Default::default() };
        let songs = [song(120., 1), song(120., 1), song(120., 1)];
        let mut near = waiting(&songs);
        let decide = |near: &[Waiting], rival, exit| {
            let probes = std::cell::RefCell::new(Vec::new());
            let pick = next_in_run(&songs[0], near, &s, None, |i| Some([1.5, rival, 0.3][i]), |prior, i, j| {
                assert!(prior.is_none());
                probes.borrow_mut().push((i, j));
                if i == 0 { Some(1.35) } else { exit }
            }, |i, check| i == 1 && check == Audition::Contrast { current: 0 });
            (pick, probes.into_inner())
        };
        assert_eq!(decide(&near, 1.45, Some(1.4)), (1, vec![(0, 1), (1, 0)]));
        assert_eq!(decide(&near, 1.45, Some(0.9)).0, 0);
        assert_eq!(decide(&near, 1.45, None).0, 0);
        assert_eq!(decide(&near, 1.35, Some(1.45)).0, 0);
        assert_eq!(decide(&near, 1.35, Some(1.55)).0, 1);
        assert_eq!(decide(&near, 1.25, Some(2.0)), (0, vec![]));
        near[1].free = false;
        assert_eq!(decide(&near, 1.45, Some(1.4)), (0, vec![]));
        near[1].free = true;
        near[0].passed = LOOK;
        assert_eq!(decide(&near, 1.45, Some(1.4)), (0, vec![]));
    }

    #[test]
    fn third_transition_can_break_a_tie_but_missing_evidence_cannot() {
        let style = MixStyle::Dj;
        let s = AutoMixSettings { style, max_tempo_change_pct: style.tempo_pct(), ..Default::default() };
        let songs = [song(120., 1), song(120., 1), song(120., 1), song(120., 1)];
        let mut near = waiting(&songs);
        let decide = |near: &[Waiting], final_score| {
            next_in_run(&songs[0], near, &s, None, |i| Some([1.3, 1.25, 0.3, 0.2][i]), |prior, i, j| {
                assert_eq!(prior, (j == 2).then_some(1 - i));
                match (i, j) {
                    (0, 1) => Some(0.7),
                    (1, 0) => Some(0.8),
                    (1, 2) => Some(0.2),
                    (0, 2) => final_score,
                    _ => panic!("unexpected route {i} to {j}"),
                }
            }, |_, _| unreachable!())
        };
        assert_eq!(decide(&near, Some(1.7)), 1);
        assert_eq!(decide(&near, None), 0);
        assert_eq!(decide(&near, Some(0.5)), 0);
        near[0].passed = LOOK - 2;
        near[0].ends = None;
        assert_eq!(successor(&near, &s, 2, Some(1)), Some(0));
        assert_eq!(successor(&near, &s, 2, None), Some(1));
    }

    #[test]
    fn dj_expands_a_poor_shortlist_without_repeating_a_plan_or_bypassing_artist_rules() {
        let style = MixStyle::Dj;
        let s = AutoMixSettings { style, max_tempo_change_pct: style.tempo_pct(), ..Default::default() };
        let mut out = song(120., 1);
        let passage = Ends::of(&unsteady(120.));
        out.opening = passage.opening;
        out.closing = passage.closing;
        let songs = vec![out.clone(); LOOK];
        let mut near = waiting(&songs);
        near[3].free = false;
        let tried = std::cell::RefCell::new(Vec::new());
        let pick = next_in_run(&out, &near, &s, None, |i| {
            assert_ne!(i, 3);
            assert!(!tried.borrow().contains(&i));
            tried.borrow_mut().push(i);
            Some(if i == 5 { 1.3 } else { 0.1 })
        }, |_, _, _| unreachable!(), |_, _| unreachable!());
        assert_eq!(pick, 5);
        assert!(tried.into_inner().len() <= 7);
        let pick = |current, reserve| next_in_run(&out, &near, &s, None, |i| {
            assert_ne!(i, 3);
            Some(if i == 5 { reserve } else { current })
        }, |_, _, _| None, |_, _| unreachable!());
        assert_eq!(pick(0.05, 0.65), 5);
        assert_eq!(pick(0.15, 0.65), 0);
        assert_eq!(pick(-0.5, 0.40), 0);
        near[8].ends = None;
        assert_eq!(next_in_run(&out, &near, &s, None, |i| { assert!(i < 3); Some(0.1) }, |_, _, _| unreachable!(), |_, _| unreachable!()), 0);
    }

    #[test]
    fn dj_stops_after_the_first_clear_upgrade_within_one_decks_reach() {
        let style = MixStyle::Dj;
        let s = AutoMixSettings { style, max_tempo_change_pct: style.tempo_pct(), ..Default::default() };
        let mut out = song(120., 1);
        let b = out.start.as_mut().unwrap();
        b.lufs = -12.0;
        b.head = Some(Edge { parts: vec![100; 4 * 100], ..Default::default() });
        let songs = vec![out.clone(); LOOK];
        let near = waiting(&songs);
        let tried = std::cell::RefCell::new(Vec::new());
        let pick = next_in_run(&out, &near, &s, None, |i| {
            tried.borrow_mut().push(i);
            Some([0.95, 0.3, 0.3, 1.49, 1.55][i])
        }, |_, _, _| unreachable!(), |_, _| unreachable!());
        assert_eq!(pick, 4);
        assert_eq!(tried.into_inner(), [0, 1, 2, 3, 4]);
    }

    #[test]
    fn the_likeliest_song_that_mixes_goes_first() {
        let (s, out) = (AutoMixSettings { style: MixStyle::Dj, ..Default::default() }, song(124.0, 1));
        let songs = [song(90.0, 1), song(128.0, 1), song(62.0, 1), song(125.0, 1)];
        let near = waiting(&songs);
        assert_eq!(next(&out, &near, &s, |i| (i == 2).then_some(-1.0)), 2, "half the tempo is the same beat");
        assert_eq!(next(&out, &near, &s, |i| Some([9.0, 5.0, 1.0, 4.0][i])), 1, "the best mix; the song out of reach is not asked about");
        assert_eq!(next(&out, &near, &s, |_| Some(2.0)), 2, "a closer next transition breaks a tie between strong mixes");
        let equal = [songs[0].clone(), songs[1].clone(), songs[1].clone()];
        assert_eq!(next(&out, &waiting(&equal), &s, |_| Some(2.0)), 1, "equal continuations keep queue order");
        assert_eq!(next(&out, &near, &s, |_| None), 0, "none does: the shuffled order stands");
        assert!(out.carries(&songs[0], &s).is_none(), "90 against 124 is out of reach");
    }

    #[test]
    fn a_dj_tries_the_songs_of_about_one_tempo_first() {
        let (style, out) = (MixStyle::Dj, song(124.0, 1));
        let s = AutoMixSettings { max_transition_s: style.longest_s() as f32, max_tempo_change_pct: style.tempo_pct(), style, ..Default::default() };
        let songs = [song(100.0, 1), song(150.0, 1), song(118.0, 6), song(130.0, 6), song(62.0, 6), song(124.0, 1)];
        let near = waiting(&songs);
        let tried = std::cell::RefCell::new(Vec::new());
        assert_eq!(next(&out, &near, &s, |i| { tried.borrow_mut().push(i); Some([9.0, 9.0, 1.0, 1.4, 1.2, 9.0][i]) }), 3, "the best of those tried");
        assert_eq!(*tried.borrow(), [2, 3, 4], "in turn; the keys do not matter");
    }

    #[test]
    fn similarly_good_dj_openings_leave_a_beat_for_the_next_song() {
        let style = MixStyle::Dj;
        let s = AutoMixSettings { style, max_transition_s: style.longest_s() as f32, max_tempo_change_pct: style.tempo_pct(), ..Default::default() };
        let steady = TrackAnalysis {
            duration_ms: 200_000, silence_end_ms: 200_000, mixramp_end_ms: 200_000, lufs: -12.0,
            bpm: 120., bpm_confidence: 0.9, stability: 0.9, beats_per_bar: 4,
            intro_bpm: 120., intro_bpm_confidence: 0.9, intro_stability: 0.9,
            outro_bpm: 120., outro_bpm_confidence: 0.9, outro_stability: 0.9, ..Default::default()
        };
        let slows = TrackAnalysis { outro_bpm: 85., ..steady.clone() };
        let tracks = [&slows, &steady];
        let songs = tracks.map(Ends::of);
        let worth = |i: usize| crate::automix::plan::worth(&steady, tracks[i], steady.duration_ms, tracks[i].duration_ms, &s);
        let matched = |a: &TrackAnalysis, b: &TrackAnalysis| {
            crate::automix::plan::plan(Some(a), Some(b), a.duration_ms, b.duration_ms, &s).kind.beat_matched()
        };
        assert_eq!(worth(0).unwrap(), worth(1).unwrap());
        assert!(matched(&steady, &steady) && matched(&steady, &slows));
        assert!(!matched(&slows, &steady));
        let mut near = waiting(&songs);
        let out = Ends::of(&steady);
        assert_eq!(next(&out, &near, &s, worth), 1);
        assert_eq!(next(&out, &near, &s, |i| Some([1.51, 1.50][i])), 1);
        assert_eq!(next(&out, &near, &s, |i| Some([1.62, 1.50][i])), 0, "a clearly better opening still wins");
        near[1].free = false;
        assert_eq!(next(&out, &near, &s, worth), 0);
    }

    #[test]
    fn dj_lookahead_cannot_skip_a_song_due_next_or_reuse_the_pick() {
        let s = AutoMixSettings { style: MixStyle::Dj, ..Default::default() };
        let songs = [song(85., 1), song(120., 1), song(120., 1)];
        let mut near = waiting(&songs);
        assert!(continuation(1, &near, &s) > 0.0);
        near[0].passed = LOOK - 1;
        assert_eq!(continuation(1, &near, &s), 0.0);
        near[0].passed = 0;
        near[2].free = false;
        assert_eq!(continuation(1, &near, &s), 0.0);
    }

    #[test]
    fn shortlist_keeps_the_first_and_compares_pulse_and_vocal_space() {
        let style = MixStyle::Dj;
        let s = AutoMixSettings { style, max_tempo_change_pct: style.tempo_pct(), ..Default::default() };
        let out = song(120.0, 1);
        let mut songs = vec![out.clone(), song(60.0, 1), out.clone(), out.clone(), out.clone()];
        for (i, song) in songs.iter_mut().enumerate() {
            let b = song.start.as_mut().unwrap();
            b.lufs = -12.0;
            b.head = Some(Edge { parts: vec![if i < 3 { 30 } else { 100 }; 4 * 100], ..Default::default() });
            b.vocal_start_ms = if i < 3 { 0 } else { 12_000 };
            b.vocal_end_ms = 80_000;
        }
        let tried = |songs: &[Ends]| {
            let mut near = waiting(songs);
            near[4].free = false;
            let order = std::cell::RefCell::new(Vec::new());
            let pick = next(&out, &near, &s, |i| {
                order.borrow_mut().push(i);
                Some(if i == 2 { 2.0 } else { 1.0 })
            });
            assert_eq!(pick, 2, "the finished mix has the last word");
            order.into_inner()
        };
        assert_eq!(tried(&songs), [0, 3, 2]);
        songs[2].start.as_mut().unwrap().head = None;
        assert_eq!(tried(&songs), [0, 1, 2], "partial analysis keeps queue order");
    }

    #[test]
    fn a_weak_match_competes_with_the_first_song_in_a_spare_slot() {
        let s = AutoMixSettings { style: MixStyle::Dj, ..Default::default() };
        let out = song(120.0, 1);
        let songs = [song(85.0, 1), out.clone(), out.clone()];
        let mut near = waiting(&songs);
        near[2].free = false;
        let choose = |score, near: &[Waiting]| {
            let tried = std::cell::RefCell::new(Vec::new());
            let pick = next(&out, near, &s, |i| {
                tried.borrow_mut().push(i);
                [Some(0.8), Some(score), Some(3.0)][i]
            });
            (pick, tried.into_inner())
        };
        assert_eq!(choose(0.65, &near), (0, vec![1, 0]));
        assert_eq!(choose(1.0, &near), (1, vec![1, 0]));
        assert_eq!(choose(1.5, &near), (1, vec![1]));
        near[0].passed = LOOK;
        assert_eq!(choose(1.5, &near), (0, vec![]));
    }

    #[test]
    fn only_a_weak_dj_shortlist_gets_one_extra_audition() {
        let s = AutoMixSettings { style: MixStyle::Dj, ..Default::default() };
        let mut out = song(120.0, 1);
        out.end.as_mut().unwrap().outro_bpm = 120.0;
        let mut songs = vec![out.clone(); 6];
        for (i, song) in songs.iter_mut().enumerate() {
            let b = song.start.as_mut().unwrap();
            b.intro_bpm = 120.0;
            b.intro_stability = 0.9;
            b.vocal_start_ms = i as i64 * 2_000;
        }
        let mut near = waiting(&songs);
        near[5].free = false;
        let choose = |score, reserve| {
            let tried = std::cell::RefCell::new(Vec::new());
            let pick = next(&out, &near, &s, |i| {
                tried.borrow_mut().push(i);
                [Some(0.1), Some(score), None, Some(2.5), reserve, Some(3.0)][i]
            });
            (pick, tried.into_inner())
        };
        assert_eq!(choose(1.0, Some(2.5)), (1, vec![0, 1, 2]));
        assert_eq!(choose(0.8, Some(1.32)), (1, vec![0, 1, 2, 4]));
        assert_eq!(choose(0.5, None), (1, vec![0, 1, 2, 4]));
        assert_eq!(choose(0.4, Some(1.8)), (4, vec![0, 1, 2, 4]));
    }

    #[test]
    fn a_rejected_shortlist_can_still_use_the_dj_reserve() {
        let style = MixStyle::Dj;
        let s = AutoMixSettings { style, max_transition_s: style.longest_s() as f32, max_tempo_change_pct: style.tempo_pct(), ..Default::default() };
        let track = |duration_ms| TrackAnalysis {
            duration_ms, silence_end_ms: duration_ms, mixramp_end_ms: duration_ms, lufs: -12.0,
            bpm: 120., bpm_confidence: 0.9, stability: 0.9, beats_per_bar: 4, intro_bpm: 120., outro_bpm: 120.,
            intro_stability: 0.9, outro_stability: 0.9, ..Default::default()
        };
        // Short interludes can have a solid grid, but play whole.
        let out = track(200_000);
        let tracks = [10_000, 12_000, 14_000, 200_000, 220_000].map(track);
        let songs = tracks.each_ref().map(Ends::of);
        let worth = |i: usize| crate::automix::plan::worth(&out, &tracks[i], out.duration_ms, tracks[i].duration_ms, &s);
        assert!(worth(3).is_some_and(|score| score > 1.2));
        let tried = std::cell::RefCell::new(Vec::new());
        let pick = next(&Ends::of(&out), &waiting(&songs), &s, |i| {
            tried.borrow_mut().push(i);
            worth(i)
        });
        assert_eq!((pick, tried.into_inner()), (3, vec![0, 1, 2, 3]));
        let mut near = waiting(&songs);
        assert_eq!(next(&Ends::of(&out), &near, &s, |i| (i == 3).then_some(1.19)), 0);
        near[0].ends = None;
        assert_eq!(next(&Ends::of(&out), &near, &s, |i| (i == 4).then_some(2.0)), 0);
    }

    #[test]
    fn the_extra_choice_cannot_force_a_two_deck_tempo_change() {
        let style = MixStyle::Dj;
        let s = AutoMixSettings { style, max_tempo_change_pct: style.tempo_pct(), ..Default::default() };
        let mut out = song(120.0, 1);
        out.end.as_mut().unwrap().outro_bpm = 120.0;
        let mut songs = vec![out.clone(), out.clone(), out.clone(), song(136.0, 1)];
        songs[3].start.as_mut().unwrap().intro_bpm = 136.0;
        assert_eq!(out.hopes(&songs[3], &s), Some(0.0));
        assert_eq!(next(&out, &waiting(&songs), &s, |i| Some([0.1, 0.4, 0.3][i])), 1);
    }

    #[test]
    fn songs_keep_their_turn_without_a_better_one() {
        let (s, out) = (AutoMixSettings { style: MixStyle::Dj, ..Default::default() }, song(124.0, 1));
        let songs = [song(90.0, 1), song(124.0, 1)];
        let mut near = waiting(&songs);
        near[0].passed = LOOK;
        assert_eq!(next(&out, &near, &s, |_| Some(1.0)), 0, "passed over often enough");
        near[0].passed = 0;
        near[1].free = false;
        assert_eq!(next(&out, &near, &s, |_| Some(1.0)), 0, "not to be moved ahead");
        near[1] = Waiting { ends: None, passed: 0, free: true };
        assert_eq!(next(&out, &near, &s, |_| Some(1.0)), 0, "not analysed");
        assert_eq!(next(&out, &[], &s, |_| Some(1.0)), 0);
        // A song whose beat was not found mixes with none.
        assert_eq!(next(&Ends::of(&TrackAnalysis::default()), &waiting(&songs), &s, |_| Some(1.0)), 0);
    }

    fn unsteady(bpm: f64) -> TrackAnalysis {
        let edge = Edge {
            levels: vec![24; 300], mids: vec![28; 300], highs: vec![38; 300],
            parts: vec![50; 1200], ..Default::default()
        };
        TrackAnalysis {
            duration_ms: 100_000, silence_end_ms: 100_000, lufs: -12.0, intro_bpm: bpm, outro_bpm: bpm,
            head: Some(edge.clone()), tail: Some(edge), ..Default::default()
        }
    }

    #[test]
    fn a_strong_opening_can_earn_one_full_plan_after_a_weak_shortlist() {
        let style = MixStyle::Dj;
        let dj = AutoMixSettings { style, max_tempo_change_pct: style.tempo_pct(), ..Default::default() };
        let mut out = song(120., 1);
        out.end.as_mut().unwrap().outro_bpm = 120.;
        let mut track = unsteady(120.);
        track.intro_stability = 0.96;
        track.intro_bars = vec![crate::types::BarProfile { repeat1: Some(0.95), ..Default::default() }; 8];
        let head = track.head.as_mut().unwrap();
        head.parts[..300].fill(28);
        let strong = Ends::of(&track);
        track.head.as_mut().unwrap().parts[600..].fill(24);
        let busy = Ends::of(&track);
        let songs = [out.clone(), out.clone(), out.clone(), busy, strong.clone(), strong];
        let mut near = waiting(&songs);
        near[4].free = false;
        let check = |settings, best, reserve| {
            let tried = std::cell::RefCell::new(Vec::new());
            let pick = next(&out, &near, &settings, |i| {
                tried.borrow_mut().push(i);
                [Some(best), None, Some(0.1), Some(3.), Some(3.), reserve][i]
            });
            (pick, tried.into_inner())
        };
        assert_eq!(check(dj.clone(), 1., Some(1.7)), (5, vec![0, 1, 2, 5]));
        assert_eq!(check(dj.clone(), 1., Some(1.54)).0, 0);
        assert_eq!(check(dj.clone(), 1., None).0, 0);
        assert_eq!(check(dj.clone(), 1.2, Some(2.)), (0, vec![0, 1, 2]));
        for settings in [
            AutoMixSettings { keep_pitch: false, ..dj.clone() },
            AutoMixSettings { max_tempo_change_pct: 5., ..dj.clone() },
        ] {
            assert_eq!(check(settings, 1., Some(2.)), (0, vec![0, 1, 2]));
        }
        assert_eq!(check(AutoMixSettings::default(), 1., Some(2.)), (0, vec![]), "a short blend never rearranges a queue");
        near[5].free = false;
        assert_eq!(next(&out, &near, &dj, |i| { assert!(i < 3); Some(1.) }), 0);
        track.intro_bars[0].repeat1 = Some(f32::NAN);
        assert!(Intro::of(&track).is_none());
    }

    #[test]
    fn a_change_of_pulse_can_have_an_ungridded_exit_but_a_due_entry_still_goes_first() {
        let s = AutoMixSettings { style: MixStyle::Dj, ..Default::default() };
        let songs = [85., 120., 122., 116.].map(|bpm| Ends::of(&unsteady(bpm)));
        let mut near = waiting(&songs);
        assert!(successor(&near, &s, 1, None).is_none());
        assert_eq!(exit_for(&near, &s, 1), Some(2));
        near[2].free = false;
        assert_eq!(exit_for(&near, &s, 1), Some(3));
        near[0].passed = LOOK - 1;
        assert_eq!(exit_for(&near, &s, 1), Some(0));
    }

    #[test]
    fn stop_at_a_clear_win_when_the_tempo_shortlist_runs_dry() {
        let style = MixStyle::Dj;
        let s = AutoMixSettings { style, max_tempo_change_pct: style.tempo_pct(), ..Default::default() };
        let mut end = song(120., 1);
        end.closing = Ends::of(&unsteady(120.)).closing;
        let songs = [song(120., 1), Ends::of(&unsteady(121.)), Ends::of(&unsteady(130.)), Ends::of(&unsteady(135.))];
        let mut near = waiting(&songs);
        near[1].free = false;
        let decide = |first, alternate| {
            let tried = std::cell::RefCell::new(Vec::new());
            let pick = next_in_run(&end, &near, &s, None, |i| {
                tried.borrow_mut().push(i);
                match i { 0 => first, 2 => Some(alternate), 3 => None, _ => unreachable!() }
            }, |_, _, _| None, |_, _| false);
            (pick, tried.into_inner())
        };
        assert_eq!(decide(Some(0.6), 1.5), (2, vec![0, 2]));
        assert_eq!(decide(Some(0.7), 1.21), (0, vec![0, 2, 3]));
        assert_eq!(decide(Some(1.3), 2.), (0, vec![0]));
        assert_eq!(decide(None, 1.19), (0, vec![0, 2]));
        assert_eq!(decide(None, 1.5), (2, vec![0, 2]));
    }

    #[test]
    fn without_a_fixed_grid_only_a_convincing_full_plan_can_change_the_shuffle() {
        let dj = AutoMixSettings { style: MixStyle::Dj, ..Default::default() };
        let out = Ends::of(&unsteady(120.0));
        let songs = [85., 120., 122., 116., 60.].map(|bpm| Ends::of(&unsteady(bpm)));
        let mut near = waiting(&songs);
        near[1].free = false;
        assert!(songs.iter().all(|song| out.carries(song, &dj).is_none()));
        let tried = std::cell::RefCell::new(Vec::new());
        assert_eq!(next(&out, &near, &dj, |i| {
            tried.borrow_mut().push(i);
            [None, Some(9.), Some(1.3), Some(1.5), Some(8.)][i]
        }), 3);
        assert_eq!(tried.into_inner(), [2, 3, 0]);
        assert_eq!(next(&out, &near, &dj, |_| None), 0);
        assert_eq!(next(&out, &near, &dj, |i| {
            assert_ne!(i, 0, "no need to score the first song without a challenger");
            Some(1.19)
        }), 0);
        assert_eq!(next(&out, &near, &dj, |i| Some(if i == 0 { 1. } else { 1.54 })), 0);
        assert_eq!(next(&out, &near, &dj, |i| Some(if i == 0 { 1. } else { 1.56 })), 2);
        assert_eq!(next(&out, &near, &AutoMixSettings::default(), |_| unreachable!()), 0);
        near[0].passed = LOOK;
        assert_eq!(next(&out, &near, &dj, |_| unreachable!()), 0);
        near[0] = Waiting { ends: None, passed: 0, free: true };
        assert_eq!(next(&out, &near, &dj, |_| unreachable!()), 0);
    }

    #[test]
    fn a_partial_or_silent_analysis_cannot_nominate_a_song() {
        let mut track = unsteady(120.);
        track.head.as_mut().unwrap().parts.pop();
        track.tail.as_mut().unwrap().levels.fill(200);
        let ends = Ends::of(&track);
        assert!(ends.opening.is_none() && ends.closing.is_none());
        let mut track = unsteady(120.);
        track.silence_start_ms = 61_000;
        track.silence_end_ms = 62_000;
        assert!(Ends::of(&track).opening.is_none());
        assert!(Ends::of(&unsteady(f64::NAN)).closing.is_none());
    }

    #[test]
    fn only_a_continuing_pulse_can_bridge_the_last_grid_to_a_dj_exit() {
        let mut a = TrackAnalysis {
            duration_ms: 200_000, silence_end_ms: 200_000, bpm: 120.0, bpm_confidence: 0.9, stability: 0.9, beats_per_bar: 4,
            outro_bpm: 120.0, outro_bpm_confidence: 0.9, outro_stability: 0.9, outro_grid_from_ms: 140_000, outro_grid_to_ms: 182_000,
            outro_beats: (1..=7).map(|i| crate::types::Beat { at_ms: 182_000 + i * 510, downbeat: i % 4 == 0, sure: true }).collect(),
            ..Default::default()
        };
        let next = song(122.0, 1);
        let dj = AutoMixSettings { style: MixStyle::Dj, ..Default::default() };
        assert!(Ends::of(&a).carries(&next, &dj).is_some());
        assert!(Ends::of(&a).carries(&next, &AutoMixSettings::default()).is_none());
        a.outro_beats[1].sure = false;
        assert!(Ends::of(&a).carries(&next, &dj).is_some(), "one missed hit");
        a.outro_beats[2].sure = false;
        assert!(Ends::of(&a).carries(&next, &dj).is_none(), "a break in the measured pulse");
    }

    #[test]
    fn a_beat_that_ends_long_before_the_song_carries_nothing() {
        let a = TrackAnalysis {
            duration_ms: 200_000, silence_end_ms: 200_000, bpm: 120.0, bpm_confidence: 0.9, stability: 0.9, beats_per_bar: 4,
            outro_bpm: 120.0, outro_bpm_confidence: 0.9, outro_stability: 0.9, outro_grid_from_ms: 120_000, outro_grid_to_ms: 170_000,
            ..Default::default()
        };
        let next = song(120.0, 1);
        assert!(Ends::of(&a).carries(&next, &AutoMixSettings::default()).is_none(), "30 s of the song would go unheard");
        let nearer = TrackAnalysis { outro_grid_to_ms: 190_000, ..a };
        assert!(Ends::of(&nearer).carries(&next, &AutoMixSettings::default()).is_some());
    }
}
