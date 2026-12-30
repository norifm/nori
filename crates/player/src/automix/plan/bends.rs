//! The tempo two songs share, and how each gets there and back.
use super::*;

/// Maximum change from a song's own tempo as a fraction, capped at 2% for varispeed.
pub fn tempo_limit(s: &AutoMixSettings) -> f64 {
    let pct = f64::from(s.max_tempo_change_pct);
    if !pct.is_finite() {
        return 0.0;
    }
    pct.clamp(0.0, if s.keep_pitch { 12.0 } else { VARISPEED_MAX_PCT }) / 100.0
}

/// The DJ preset can follow a live beat two percentage points past
/// the shared tempo. A custom limit or varispeed also bounds the
/// corrections, including those made after moving the vocal pickup.
pub(super) fn drift_limit(s: &AutoMixSettings) -> f64 {
    if s.style == MixStyle::Dj && s.keep_pitch && s.max_tempo_change_pct == MixStyle::Dj.tempo_pct() {
        DJ_DRIFT_LIMIT
    } else {
        tempo_limit(s)
    }
}

/// The widest tempo gap (a share) two songs are mixed on the beat over, met halfway past [`tempo_limit`].
pub(in crate::automix) fn tempo_reach(s: &AutoMixSettings) -> f64 {
    let limit = tempo_limit(s);
    match s.style {
        _ if !s.keep_pitch => limit,
        _ if crosses_tempos(s) => (1.0 + drift_limit(s).min(NEXT_LIMIT)) / (1.0 - OLD_SLOWER) - 1.0,
        _ => limit.max((2.0 * limit).min(SPLIT_MAX_PCT / 100.0)),
    }
}

/// Whether tempos are shared out as a DJ does ([`gentle_tempo`]), unless a tighter limit was asked for.
pub(super) fn crosses_tempos(s: &AutoMixSettings) -> bool {
    s.style == MixStyle::Dj && s.keep_pitch && tempo_limit(s) + 1e-6 >= f64::from(MixStyle::Dj.tempo_pct()) / 100.0
}

/// Closest common tempo to the geometric mean within both decks' limits.
/// A 10% slowdown takes an 11.1% speedup to undo. If the faster deck
/// hits the limit, ask the other for the rest and check it can oblige.
pub(super) fn shared_tempo(ratio: f64, limit: f64) -> Option<(f64, f64)> {
    let fastest = 1.0 + limit;
    let incoming = ratio.sqrt().min(fastest).min(ratio * fastest);
    let outgoing = incoming / ratio;
    (incoming.min(outgoing) >= 1.0 - limit - 1e-9).then_some((outgoing, incoming))
}

/// A DJ's common tempo of two songs. The one everybody is listening to hardly moves, least of all faster, and the next one
/// does the rest: from about a tenth on a song is heard to hurry or drag. None for two further apart than that takes.
pub(super) fn gentle_tempo(ratio: f64, faster: f64, limit: f64) -> Option<(f64, f64)> {
    let incoming = ratio.clamp(1.0 - NEXT_FREE, 1.0 + NEXT_FREE);
    let outgoing = (incoming / ratio).clamp(1.0 - OLD_SLOWER, 1.0 + faster);
    let incoming = ratio * outgoing;
    ((incoming - 1.0).abs() <= limit + 1e-9).then_some((outgoing, incoming))
}

/// How far the next song moves before the old one helps, and at most, and how far the old one is slowed down or sped up;
/// each a share of its tempo.
pub(super) const NEXT_FREE: f64 = 0.08;
pub(super) const NEXT_LIMIT: f64 = 0.12;
pub(super) const DJ_DRIFT_LIMIT: f64 = 0.14;
pub(super) const OLD_SLOWER: f64 = 0.08;
pub(super) const OLD_FASTER: f64 = 0.04;
/// A little extra acceleration can carry the groove into a long instrumental opening.
/// Only try it when the usual split would leave the next song playing too slowly.
pub(super) const FASTER_INTO_INTRO: f64 = 0.06;

/// Leave a long run-up for the incoming record. Check for an unlisted
/// vocal too, allowing up to a second of stray hits in the voice part.
pub(super) fn instrumental_intro(b: &TrackAnalysis) -> bool {
    use crate::types::Edge;
    const RUN_UP_MS: i64 = 30_000;
    let Some(head) = &b.head else { return false };
    let from = (b.silence_start_ms / Edge::LEVEL_MS).max(0) as usize;
    let blocks = (RUN_UP_MS / Edge::LEVEL_MS) as usize;
    !sings_before(b, b.silence_start_ms as f64 + RUN_UP_MS as f64)
        && moves::first_lead(b).is_none_or(|t| t as f64 >= b.silence_start_ms as f64 + 2.0 * bar_ms(b))
        && head.part(ear::VOICE).get(from..from + blocks).is_some_and(|levels| {
            let sung = levels.iter().filter(|&&v| -0.5 * f32::from(v) >= b.lufs - 10.0).count();
            sung as i64 * Edge::LEVEL_MS <= 1_000
        })
}

pub(super) fn room_to_accelerate(mut p: TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, max_change: f64) -> bool {
    // A short alternative grid can be tight even when both sets of drums
    // are audibly apart. Check the marks playback sees across the whole mix.
    let (left, right) = in_one_metre(a, b, p.kind == TransitionKind::BeatMatched);
    warp::settle(&mut p, &left, &right, max_change);
    let hand = p.bass_swap.map_or(p.out_fade_start_ms, |s| s.at_ms + s.len_ms);
    let incoming = |t: i64| p.in_start_ms as f64 + p.in_song_ms(t as f64);
    let last = p.out_start_ms as f64 + p.out_heard_ms(p.out_fade_end_ms as f64);
    if !moves::no_drums(b, incoming(p.in_fade_end_ms), incoming(p.out_fade_end_ms)) && warp::apart_s(&p, a, b) > 2.0 * APART_FREE_S {
        return false;
    }
    // A held note can outlast the word timing. Conversely, an untimed
    // voice estimate can run into silence after the last audible block.
    let played_out = a.vocals.is_empty() && last + super::super::loudness::BLOCK_MS as f64 >= a.silence_end_ms as f64;
    p.in_start_ms - b.silence_start_ms <= MAX_SKIP_MS
        && !sings_before(b, incoming(hand) + 2.0 * bar_ms(b))
        && (played_out || !sings_after(a, last))
        && moves::sings_over(a, a.tail.as_ref(), true, last - 250.0, 10.0) == Some(false)
}

/// The most two tempos are moved together, percent: each by about half, which listeners take as comfortable up to
/// about 10 % a song (Ishizaki et al. 2009).
pub(super) const SPLIT_MAX_PCT: f64 = 22.0;
pub(super) const FAR_TEMPO_BARS: f64 = 4.0;
/// Per percent of a tempo gap past the most either song is moved alone.
pub(super) const FAR_TEMPO_COST: f64 = 0.06;

/// A tempo gap past the limit met halfway (Ishizaki et al. 2009): before the mix the outgoing song alone glides, no
/// faster than [`moves::RAMP_PCT_PER_BAR`], to the tempo between the two, and the incoming one comes in there, so
/// each stays within its limit; after it the incoming one eases back. `p` was laid out with the
/// outgoing song at its own tempo, the incoming one stretched to it; its times become those of the glide and the
/// slower or faster bars after it. False when there is no room before the mix, or a loop would play through it.
pub(super) fn meet_halfway(p: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, k: &Lock, speeds: (f64, f64)) -> bool {
    // A DJ's as gently as the bars before it allow, without starting ahead of what is measured of the ending.
    let met = if k.profile.layers {
        let [gentle @ .., steepest] = DJ_RIDE_PCT;
        gentle.into_iter().any(|rate| {
            let mut ridden = p.clone();
            let fits = glide_ahead(&mut ridden, a, b, k, speeds, rate) && bridge::measured_from(a, ridden.out_start_ms);
            if fits {
                *p = ridden;
            }
            fits
        }) || glide_ahead(p, a, b, k, speeds, steepest)
    } else {
        glide_ahead(p, a, b, k, speeds, moves::RAMP_PCT_PER_BAR)
    };
    if met {
        p.reason += &format!(", meeting halfway at {:.1} BPM", k.bpm_a * speeds.0);
    }
    met
}

/// The next song's way back to its own tempo once it plays alone, slow enough that nobody hears it turn.
pub(super) fn ease_back(p: &mut TransitionPlan, b: &TrackAnalysis) {
    let speed = p.in_rates.iter().rev().find(|r| r.speed != 1.0).map_or(p.tempo_ratio, |r| r.speed);
    let bars = easing_bars(speed);
    if p.tempo_ramp_ms > 0 {
        return_to_tempo(p, b, bars);
    }
    if let [.., from, back] = p.in_rates.as_mut_slice() {
        back.at_ms = from.at_ms + bars * bar_ms(b);
    }
}

pub(super) fn easing_bars(speed: f64) -> f64 {
    ((speed - 1.0).abs() * 100.0 / EASED_PCT_PER_BAR).max(EASED_LEAST_BARS)
}

pub(super) fn return_to_tempo(p: &mut TransitionPlan, b: &TrackAnalysis, bars: f64) {
    p.tempo_ramp_beats = (bars * f64::from(bar_beats(b) as i32)).ceil() as i32;
    p.tempo_ramp_ms = (bars * bar_ms(b)).round() as i64;
}

/// Percent a bar of it, over four bars at least.
pub(super) const EASED_PCT_PER_BAR: f64 = 1.0;
pub(super) const EASED_LEAST_BARS: f64 = 4.0;

/// Percent a bar a DJ rides the old song to the tempo the two meet at, the gentlest first.
pub(super) const DJ_RIDE_PCT: [f64; 4] = [0.8, 1.5, 2.5, 4.0];

/// The outgoing song glides alone to `to_a` of its tempo before the mix, by `rate` percent a bar at most, and the
/// incoming one comes in at `to_b` of its own.
pub(super) fn glide_ahead(p: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, k: &Lock, (to_a, to_b): (f64, f64), rate: f64) -> bool {
    if p.out_loop.is_some() {
        return false;
    }
    let bars = ((to_a - 1.0).abs() * 100.0 / rate).ceil().max(2.0);
    let song = bars * k.bar;
    let glide = song * 2.0 / (1.0 + to_a);
    let start = p.out_start_ms as f64 - song;
    // A glide holds the entire run-up. Leave sound to play while it
    // buffers, and do not stretch a fade into several bars of dead air.
    if start < (a.silence_start_ms + MIN_FADE_MS) as f64 || bridge::fades_away(a, start as i64, p.out_start_ms) {
        return false;
    }
    let at = |ms: &mut i64| *ms = (glide + *ms as f64 / to_a).round() as i64;
    let len = |ms: &mut i64| *ms = (*ms as f64 / to_a).round() as i64;
    for ms in [&mut p.out_fade_start_ms, &mut p.out_fade_end_ms, &mut p.in_fade_start_ms, &mut p.in_fade_end_ms, &mut p.duration_ms] {
        at(ms);
    }
    if let Some(sw) = p.bass_swap.as_mut() {
        at(&mut sw.at_ms);
        len(&mut sw.len_ms);
    }
    if let Some(h) = p.highs_in.as_mut() {
        at(&mut h.at_ms);
        len(&mut h.len_ms);
    }
    if let Some(d) = p.held_back.as_mut() {
        if d.from_ms > 0 { at(&mut d.from_ms); }
        at(&mut d.at_ms);
    }
    for sw in [p.low_pass.as_mut(), p.high_pass.as_mut(), p.in_low_pass.as_mut(), p.in_high_pass.as_mut()].into_iter().flatten() {
        at(&mut sw.start_ms);
        at(&mut sw.end_ms);
    }
    for w in [p.out_eq.as_mut(), p.in_eq.as_mut()].into_iter().flatten().flat_map(DeckEq::windows_mut).chain(p.noise.as_mut().map(|n| &mut n.window)) {
        at(&mut w.start_ms);
        at(&mut w.end_ms);
    }
    if let Some(d) = p.vocal_duck.as_mut() {
        at(&mut d.until_ms);
        len(&mut d.release_ms);
    }
    if let Some(l) = p.in_loop.as_mut() {
        len(&mut l.ms);
    }
    p.out_start_ms = start.round() as i64;
    p.in_delay_ms = glide.round() as i64;
    p.out_glide = Some(Glide { window: crate::types::Window { start_ms: 0, end_ms: p.in_delay_ms }, to: to_a });
    (p.tempo_ratio, p.bend) = (to_b, None);
    let beats = ((to_b - 1.0).abs() * 100.0 / moves::EASE_PCT_PER_BEAT).ceil();
    (p.tempo_ramp_beats, p.tempo_ramp_ms) = (beats as i32, (beats * 60_000.0 / b.bpm).round() as i64);
    true
}

/// Bars of tempo glide at the end of a DJ mix, at most and at least.
pub(super) const BEND_BARS: f64 = 8.0;
/// The most a bend inside the mix moves the outgoing tempo a bar, percent, where a glide before the mix can take its
/// place, and the gentler rate of that one.
pub(super) const BEND_PCT_PER_BAR: f64 = 1.3;
pub(super) const RIDE_PCT_PER_BAR: f64 = 1.0;
pub(super) const BEND_MIN_BARS: f64 = 2.0;
/// Tempo gaps under this are left to the ramp after the mix, percent.
pub(super) const BEND_MIN_PCT: f64 = 0.5;

impl Lock {
    /// A mix's bars as its length caps count them: with [`Profile::bar_tail`], the fade's first bar as a beat.
    pub(super) fn held_bars(&self, dur: f64) -> f64 {
        let slack = if self.profile.bar_tail { self.bar - self.beat } else { 0.0 };
        (dur - slack) / self.bar
    }

    pub(super) fn together_worth(&self) -> f64 {
        TOGETHER_WORTH[if self.far { 2 } else { usize::from(self.mild_clash) }]
    }

    /// A bend's length in outgoing bars, as it reads in the outgoing song.
    pub(super) fn profile_bars(&self, b: Bend) -> f64 {
        let r = self.ratio;
        (b.end_ms - b.start_ms) as f64 * (r + 1.0) / (2.0 * r) / self.bar
    }
}

/// Moves the tempo change into the mix: over its last bars (after the incoming loop, from `from` ms) both decks
/// glide to the incoming tempo, so the incoming song is at its own once the mix is over. The plan's times, laid out
/// in the outgoing song's time, become wall-clock: from the bend's start the outgoing song plays at a changing
/// speed, so each later time is where that song time is reached.
pub(super) fn bend(p: &mut TransitionPlan, k: &Lock, from: f64) {
    let dur = p.duration_ms as f64;
    let span = (BEND_BARS * k.bar).min(dur - from);
    let min_bars = if k.pct <= moves::RAMP_PCT_PER_BAR { 1.0 } else { BEND_MIN_BARS };
    if k.ratio == 1.0 || k.pct < BEND_MIN_PCT || span < min_bars * k.bar - 1.0 {
        return;
    }
    let (r, start) = (k.ratio, dur - span);
    // The outgoing speed goes 1 -> 1/r linearly over `len` wall ms, playing `span` of its song.
    let len = span * 2.0 * r / (r + 1.0);
    let c = 1.0 / r - 1.0;
    let wall = |song: f64| -> f64 {
        if song <= start {
            return song;
        }
        let x = (song - start).min(span);
        start + if c.abs() < 1e-12 { x } else { ((1.0 + 2.0 * c * x / len).sqrt() - 1.0) * len / c }
    };
    let at = |ms: i64| wall(ms as f64).round() as i64;
    for ms in [&mut p.out_fade_start_ms, &mut p.out_fade_end_ms, &mut p.in_fade_start_ms, &mut p.in_fade_end_ms] {
        *ms = at(*ms);
    }
    if let Some(sw) = p.bass_swap.as_mut() {
        let end = at(sw.at_ms + sw.len_ms);
        sw.at_ms = at(sw.at_ms);
        sw.len_ms = end - sw.at_ms;
    }
    if let Some(h) = p.highs_in.as_mut() {
        let end = at(h.at_ms + h.len_ms);
        h.at_ms = at(h.at_ms);
        h.len_ms = end - h.at_ms;
    }
    if let Some(d) = p.held_back.as_mut() {
        d.from_ms = at(d.from_ms);
        d.at_ms = at(d.at_ms);
    }
    for sw in [p.low_pass.as_mut(), p.high_pass.as_mut(), p.in_low_pass.as_mut(), p.in_high_pass.as_mut()].into_iter().flatten() {
        (sw.start_ms, sw.end_ms) = (at(sw.start_ms), at(sw.end_ms));
    }
    for w in [p.out_eq.as_mut(), p.in_eq.as_mut()].into_iter().flatten().flat_map(DeckEq::windows_mut).chain(p.noise.as_mut().map(|n| &mut n.window)) {
        (w.start_ms, w.end_ms) = (at(w.start_ms), at(w.end_ms));
    }
    if let Some(d) = p.vocal_duck.as_mut() {
        let until = at(d.until_ms);
        d.release_ms = until - at(d.until_ms - d.release_ms);
        d.until_ms = until;
    }
    p.duration_ms = (start + len).round() as i64;
    p.bend = Some(Bend { start_ms: start.round() as i64, end_ms: p.duration_ms });
    (p.tempo_ramp_beats, p.tempo_ramp_ms) = (0, 0);
}
