//! Judge the settled clocks and deck settings, including the first
//! seconds on the solo deck. Only the planner runs these comparisons.

use super::{Found, Room, bridge::{Levels, takeover}, ear::{self, VOICE}, forecast, moves};
use crate::automix::mixer::deck_gains;
use crate::types::{AutoMixSettings, BandMove, DeckEq, Edge, FaderRide, Reverb, TrackAnalysis, TransitionKind, TransitionPlan, Window};

mod continuity;
pub(super) mod density;
mod foreground;
mod pickup;
mod transfer;
pub(super) mod verse;

const STEP: i64 = Edge::LEVEL_MS;

fn db(power: &[f64]) -> f64 {
    10.0 * (power.iter().sum::<f64>() / power.len() as f64).max(1e-10).log10()
}

struct Records<'a> {
    a: &'a TrackAnalysis,
    b: &'a TrackAnalysis,
    gain: f64,
}

impl<'a> Records<'a> {
    fn new(a: &'a TrackAnalysis, b: &'a TrackAnalysis, glide: bool) -> Option<Self> {
        if !(-60.0..0.0).contains(&a.lufs) || !(-60.0..0.0).contains(&b.lufs) { return None; }
        let gain = if glide { 1.0 } else { 10f64.powf(f64::from(a.lufs - b.lufs) / 10.0) };
        Some(Self { a, b, gain })
    }

    fn listen<const N: usize>(&self, m: &TransitionPlan, start: i64) -> Option<[[f64; N]; 4]> {
        forecast::monitor(m, self.a, self.b, start, None, self.gain)
    }

    fn attack(&self, m: &TransitionPlan, at: i64, delayed: bool) -> Option<(f64, f64, f64, f64)> {
        let [power, mid, high, ..] = forecast::monitor::<30>(m, self.a, self.b, at - 12 * STEP, Some(at), self.gain)?;
        // A late entrance can sit in a rest. Check its local floor so a
        // quieter passage farther away cannot hide a new hole here.
        let floor_window = if delayed { &power[6..21] } else { &power[..] };
        let before = db(&power[if delayed { 7 } else { 6 }..12]);
        let rise = db(&power[12..15]).min(db(&power[15..18])) - before;
        let jump = step(&power[6..21]) + 0.4 * step(&mid[6..21]) + 0.2 * step(&high[6..21]);
        let floor = floor_window.windows(4).map(db).fold(f64::INFINITY, f64::min);
        Some((rise, jump, floor, db(&power[18..27])))
    }

    // Some final syllables, shouts and scratched samples continue
    // past the end of the lyric. Check the unsmoothed part under the
    // actual fader, relative to the music still playing at that time.
    fn release(&self, m: &TransitionPlan, end: i64) -> Option<Release> {
        let start = end - 16 * STEP;
        let [power, _, high, ..] = self.listen::<24>(m, start)?;
        let voice = Levels::ending(self.a, self.a.tail.as_ref()?.part(VOICE));
        let gains = deck_gains(m);
        let mut exposed = 0.0;
        for (i, mixed) in power.iter().enumerate().take(16).skip(12) {
            let at = start + i as i64 * STEP + STEP / 2;
            let source = m.out_start_ms + m.out_heard_ms(at as f64).round() as i64;
            let singing = voice.power(source)? * gains(at as f64).0.powi(2);
            exposed += (singing / mixed.max(1e-9)).min(1.0);
        }
        let fall = |band: &[f64]| band.windows(6).map(|w| db(&w[..3]) - db(&w[3..])).fold(0.0, f64::max);
        let floor = power.windows(4).map(db).fold(f64::INFINITY, f64::min);
        Some(Release { exposed, fall: fall(&power), treble: fall(&high), floor })
    }
}

struct Release {
    exposed: f64,
    fall: f64,
    treble: f64,
    floor: f64,
}

impl Release {
    fn cost(&self) -> f64 {
        4.0 * self.exposed + self.fall + 0.35 * self.treble
    }
}

pub(super) struct Arrival {
    pub(super) lift: f64,
    high: [f64; 50],
}

impl Arrival {
    /// Compare the first three bars of the new groove with the bars
    /// that follow them. Use the actual cue on the incoming clock, even
    /// when it is delayed, repeated or stretched. A stable riff earns
    /// credit only if it comes through the transition cleanly.
    pub(super) fn groove(&self, m: &TransitionPlan, b: &TrackAnalysis, heard: ear::Heard, phrase: f64) -> Option<f64> {
        if heard.voices_s > 0.4 || heard.cut_s > 0.6 || heard.holes_s > 0.8 { return None; }
        // Taper the bonus away on a weak phrase, a rough mix, or a
        // sustained loss of energy. Missing evidence leaves the rank alone.
        let confidence = ((15.0 - heard.cost()) / 5.0).min((phrase + 15.0) / 6.0)
            .min((self.lift + 4.0) / 3.0).min(1.0);
        if confidence <= 0.0 { return None; }
        let swap = m.bass_swap?;
        let hand = swap.at_ms + swap.len_ms;
        let source = m.in_start_ms as f64 + m.in_sample_ms(hand as f64);
        // A repeated backing can score well even as a new lead fights
        // the old riff. Check the next five seconds of the source phrase.
        // Leave the base score alone for a sustained lead under a long exit.
        if m.out_fade_end_ms - hand >= 3_000 {
            let voice = b.head.as_ref()?.part(VOICE);
            let start = (source / STEP as f64) as usize;
            if let Some(line) = voice.get(start..).and_then(|v| v.get(..25)) {
                let sung = line.iter().filter(|&&level| -0.5 * f32::from(level) >= b.lufs - 10.0);
                if sung.take(15).count() == 15 { return None; }
            }
        }
        let distance = |bar: &crate::types::BarProfile| (bar.start_ms as f64 - source).abs();
        let bars = &b.intro_bars;
        let (first, bar) = bars.iter().enumerate().min_by(|(_, x), (_, y)| distance(x).total_cmp(&distance(y)))?;
        if distance(bar) > 1_700.0 { return None; }
        let (mut repeat, mut level) = (0.0, 0.0);
        for bar in bars.get(first..first + 3)? {
            let similarity = bar.repeat1?;
            if !(0.0..=1.0).contains(&similarity) || !bar.level_db.is_finite() { return None; }
            repeat += f64::from(similarity);
            level += f64::from(bar.level_db);
        }
        // Scales from the rated pairs. Limit the effect of a loud
        // entrance or a single treble discontinuity on the whole score.
        let limit = |x: f64| x.clamp(-1.5, 1.5);
        let evidence = 0.25 * limit((repeat / 3.0 - 0.8) * 10.0) + 0.12 * limit(level / 6.0)
            - 0.10 * limit((step(&self.high) - 6.0) / 4.0);
        let bonus = (0.20 + evidence).min(0.45) * confidence;
        (bonus > 0.0).then_some(bonus)
    }
}

fn lift(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, glide: bool) -> Option<f64> {
    Some(landing(m, a, b, glide)?.lift)
}

/// A natural-tempo handoff can beat a forced match. Compare how often
/// the drums are audible and how strongly they articulate each hit.
/// The two rhythms need not be in phase across a reverb tail.
pub(super) fn unaligned(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, glide: bool) -> Option<f64> {
    if m.kind != TransitionKind::ReverbWash || m.brake.is_some() { return None; }
    let hand = m.bass_swap.map_or(m.takeover_ms.unwrap_or(m.in_fade_end_ms), |s| s.at_ms + s.len_ms);
    if hand + STEP / 2 < m.in_delay_ms { return None; }
    let old = Levels::ending(a, a.tail.as_ref()?.part(ear::DRUMS));
    let new = Levels::starting(b.head.as_ref()?.part(ear::DRUMS));
    let activity = |level: f32, lufs: f32| ((level - lufs + 22.0) / 18.0).clamp(0.0, 1.0);
    let mut before = [0.0; 30];
    let mut after = [0.0; 30];
    for i in 0..30 {
        let t = hand + i as i64 * STEP + STEP / 2;
        let prior = t - 30 * STEP;
        let out = if prior < 0 { prior } else { m.out_heard_ms(prior as f64) as i64 };
        before[i] = activity(old.db(m.out_start_ms + out - STEP / 2, 1)?, a.lufs);
        after[i] = activity(new.db(m.in_start_ms + m.in_sample_ms(t as f64) as i64 - STEP / 2, 1)?, b.lufs);
    }
    let distance = pulse_distance(before, after)?;
    if distance > 0.25 { return None; }
    let lift = landing(m, a, b, glide)?.lift;
    if lift < -6.0 { return None; }
    let h = ear::Ear::of(a, b)?.for_shuffle(m, !glide);
    handoff_score(distance, lift, h)
}

fn handoff_score(distance: f32, lift: f64, h: ear::Heard) -> Option<f64> {
    if h.cut_s > 0.4 || h.voices_s > 0.6 || h.cost() > 20.0 { return None; }
    // A natural exchange can carry a groove without a big change in
    // register. Require drums on the way in, drums and bass after the
    // switch, and little simultaneous playing by the two bands.
    if h.drive >= 0.75 && h.blend_s <= 0.6 && h.dip_db >= -5.0
        && h.falls_db <= 2.0 && h.lull_s <= 1.0 && h.cut_s == 0.0 && h.voices_s == 0.0 {
        return Some(0.9 + 0.6 * h.drive - f64::from(distance.max(0.0)));
    }
    (lift >= -4.0).then_some(0.9 - f64::from(distance.max(0.0)))
}

fn pulse_distance(mut a: [f32; 30], mut b: [f32; 30]) -> Option<f32> {
    if a.iter().sum::<f32>().max(b.iter().sum()) < 3.0 { return None; }
    let attacks = |x: &[f32]| x.windows(2).map(|w| (w[1] - w[0]).abs()).sum::<f32>() / 29.0;
    let gain = attacks(&b) - attacks(&a);
    a.sort_unstable_by(f32::total_cmp);
    b.sort_unstable_by(f32::total_cmp);
    let gap = a.iter().zip(b).map(|(x, y)| (x - y).abs()).sum::<f32>() / 30.0;
    Some(gap - 0.5 * gain)
}

/// A change of register can be dramatic without a large change in
/// loudness. Compare three seconds on each side, leaving the pickup
/// and first hit out. A giant volume jump earns no more than a modest lift.
pub(super) fn landing(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, glide: bool) -> Option<Arrival> {
    let records = Records::new(a, b, glide)?;
    let hand = m.bass_swap.map_or(m.takeover_ms.unwrap_or(m.in_fade_end_ms), |s| s.at_ms + s.len_ms);
    let [power, _, high, ..] = records.listen::<50>(m, hand - 25 * STEP)?;
    let change = |p: &[f64]| {
        let mean = |s: &[f64]| s.windows(3).map(db).sum::<f64>() / (s.len() - 2) as f64;
        mean(&p[35..]) - mean(&p[..15])
    };
    let lift = change(&power).clamp(-4.0, 3.0) + 0.4 * change(&high).clamp(-8.0, 6.0);
    Some(Arrival { lift, high })
}

pub(super) fn instrumental_opening(m: &TransitionPlan, b: &TrackAnalysis) -> bool {
    let opening = m.in_start_ms + m.in_song_ms(m.duration_ms as f64).round() as i64;
    b.vocal_start_ms >= opening && b.vocal_end_ms > b.vocal_start_ms && b.vocals.iter().all(|v| v.start_ms >= opening)
}

/// An early window is scored on a shortened recording. Check the
/// original timeline before it can win. A sustained last line is worth
/// waiting for when the next record has a long instrumental opening.
pub(super) fn loses_ending(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> bool {
    let end = m.out_start_ms + m.out_held_ms().round() as i64;
    if a.silence_end_ms - end <= super::MAX_SKIP_MS { return false; }
    let Some(last) = a.vocals.last() else {
        // The shortened analysis clears later vocal bars. Without timed
        // lyrics, check for a sustained return on the original timeline.
        // Leave an early exit available if it actually separates the leads.
        if a.vocal_end_ms - end < 4_000 || m.out_unsung_from_ms.is_some() { return false; }
        let Some(tail) = a.tail.as_ref() else { return false };
        let voice = Levels::ending(a, tail.part(VOICE));
        let until = a.vocal_end_ms.min(a.duration_ms);
        let from = end.max(until - Edge::LEVELS as i64 * STEP);
        let strong = |&t: &i64| voice.db(t, 4).is_some_and(|db| db > a.lufs - 8.0);
        return (from..=until - 800).step_by(800).filter(strong).nth(4).is_some()
            && (instrumental_opening(m, b)
                || ear::Ear::of(a, b).is_some_and(|ear| ear.hear(m).voices_s > super::CLASH_FREE_S));
    };
    if last.end_ms - last.start_ms < 4_000 || last.end_ms - end < 4_000 || !instrumental_opening(m, b) {
        return false;
    }
    let Some(tail) = a.tail.as_ref() else { return false };
    let voice = Levels::ending(a, tail.part(VOICE));
    let up = |&t: &i64| voice.db(t, 4).is_some_and(|db| db > a.lufs - 12.0);
    (last.start_ms.max(end)..last.end_ms - 700).step_by(800).filter(up).nth(2).is_some()
}

/// A short, isolated attack can look like a voice in two consecutive
/// blocks. Check the dry recording again after the cues have settled.
/// Require both lyric timelines and a complete measurement of the
/// incoming part before overriding the separation decision.
fn no_answering_voice(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> Option<bool> {
    let end = m.in_start_ms + m.in_sample_ms(m.out_heard_until_ms()).ceil() as i64;
    let start = m.in_start_ms;
    if a.vocals.is_empty() || b.vocals.is_empty() || a.vocal_end_ms + 1_000 > m.out_start_ms
        || b.vocal_start_ms < end + 1_000 || m.in_loop.is_some() || m.out_loop.is_some()
        || a.vocals.iter().any(|v| v.end_ms > m.out_start_ms) || b.vocals.iter().any(|v| v.start_ms < end) { return None; }
    let voice = b.head.as_ref()?.part(VOICE).get(usize::try_from(start / STEP).ok()?..usize::try_from((end + STEP - 1) / STEP).ok()?)?;
    let up = |&&v: &&u8| -0.5 * f32::from(v) >= b.lufs - super::moves::LEAD_UNDER_DB;
    Some(voice.len() >= 5 && voice.windows(5).all(|w| w.iter().filter(up).count() < 3))
}

/// Two short pickups with long rests are easy to mistake for a
/// continuous bright riff when the drop straddles the last block.
/// Leave the attack audible if it can sit over the old band.
fn open_pickup(m: &mut TransitionPlan, records: &Records, at: i64, original: bool) {
    let Some(h) = m.highs_in.filter(|h| h.db <= -6.0 && h.at_ms + h.len_ms == at) else { return };
    let Some(head) = &records.b.head else { return };
    let start = m.in_heard_ms();
    let run = at - start;
    if !(6_000..=30_000).contains(&run) || m.in_loop.is_some() { return; }
    let level = Levels::starting(&head.levels);
    let floor = 10f64.powf(f64::from(records.b.lufs - 16.0) / 10.0);
    let mut rests = 0;
    for t in (start..at - STEP).step_by(STEP as usize) {
        let ms = m.in_start_ms + m.in_sample_ms(t as f64) as i64;
        let Some(power) = level.power(ms) else { return };
        if power < floor { rests += STEP; }
    }
    if 2 * rests < run { return; }
    // Compare the second before the shelf opens. If the pickup
    // remains below the outgoing treble, remove the shelf altogether.
    let mut next = m.clone();
    next.highs_in = None;
    // Without a vocal exchange the riser filters the only sustained
    // instrument. Keep the recorded highs across the rests instead.
    if original && next.noise.is_some() && next.high_pass.is_some() {
        next.noise = None;
        next.high_pass = None;
        next.low_pass = None;
    }
    let Some([level, _, high, ..]) = records.listen::<10>(&next, h.at_ms - 2_000) else { return };
    let Some([held, _, dull, ..]) = records.listen::<10>(m, h.at_ms - 2_000) else { return };
    if db(&level) <= db(&held) + 1.5 && db(&high) <= db(&dull) + 3.0 {
        *m = next;
        m.reason += ", open highs on the sparse pickup";
    }
}

/// A long instrumental bed can bury several lines even with the
/// outgoing singer removed. Look for an exit in the rest *between*
/// the last complete line and its next repetition.
fn clear_verse(m: &TransitionPlan, records: &Records, hit: i64) -> Option<TransitionPlan> {
    let (a, b) = (records.a, records.b);
    let muted = m.out_unsung_from_ms?;
    if m.held_back.is_some() || m.out_eq.is_some() || m.in_eq.is_some() || m.vocal_duck.is_some()
        || m.fader_ride.is_some_and(|r| r.outgoing || r.db < 0.0 || r.approach.is_some())
        || m.out_fade_start_ms < hit + 4_000 || b.vocals.len() < 2 { return None; }
    let wall = |source| m.wall_of_out_heard((source - m.out_start_ms) as f64).round() as i64;
    let last = wall(a.vocals.iter().filter(|v| v.end_ms <= muted).map(|v| v.end_ms).max()?);
    let returns = wall(a.vocals.iter().filter(|v| v.start_ms >= muted).map(|v| v.start_ms).min()?);
    if a.vocals.iter().any(|v| v.start_ms < muted && v.end_ms > muted) { return None; }
    let first = m.wall_of_in_song((b.vocals.first()?.start_ms - m.in_start_ms) as f64).round() as i64;
    if first.abs_diff(hit) > 800 || last >= first || returns < hit + 3_000 || returns > m.out_fade_end_ms { return None; }
    let tempo = if a.outro_bpm > 0.0 { a.outro_bpm } else { a.bpm };
    let beat = (60_000.0 / tempo / m.out_ratio_at(hit as f64)).round().clamp(320.0, 720.0) as i64;
    let start = (hit - 3 * beat).max(last + 100);
    let end = (returns - beat).min(hit + 12 * beat);
    if start <= m.in_fade_end_ms || start > first || end < start + 4 * beat || end > m.out_fade_end_ms { return None; }

    // Compare the upper bands during the first line and its answer.
    // The old guitar must recede without a new hole or a louder peak.
    let measure = |p: &TransitionPlan| {
        let [power, mid, high, incoming] = records.listen::<60>(p, first - 6_000)?;
        let margin = |from: usize, to: usize| {
            let other = (from..to).map(|i| (mid[i] + 2.0 * high[i] - incoming[i]).max(0.0)).sum::<f64>();
            let lead = incoming[from..to].iter().sum::<f64>();
            10.0 * ((lead + 1e-10) / (other + 1e-10)).log10()
        };
        let peak = power.windows(4).map(db).fold(f64::NEG_INFINITY, f64::max);
        // Do not charge a pause in the solo line to the fader.
        let step = power.windows(8).zip(incoming.windows(8)).map(|(mix, solo)| {
            let fall = |s: &[f64]| db(&s[..4]) - db(&s[4..]);
            fall(mix) - fall(solo).max(0.0)
        }).fold(0.0, f64::max);
        Some((margin(30, 35).min(margin(40, 55)), peak, step))
    };
    let (margin, peak, step) = measure(m)?;
    if margin > 3.0 { return None; }
    let mut next = m.clone();
    next.out_unsung_from_ms = None;
    next.out_fade_start_ms = start;
    next.out_fade_end_ms = end;
    let window = Window { start_ms: (start - 2 * beat).max(last), end_ms: start + 4 * beat };
    let cut = |db| Some(BandMove { window, db });
    next.out_eq = Some(DeckEq { low: None, mid: cut(-8.0), high: cut(-4.0) });
    if super::Ending::of(a, a.duration_ms).skipped(m.out_start_ms as f64 + next.out_held_ms()) > super::MAX_SKIP_MS as f64 { return None; }
    let release = Window { start_ms: hit + 4 * beat, end_ms: (hit + 20 * beat).min(m.duration_ms) };
    for db in [4.5, 3.0, 1.5] {
        next.fader_ride = Some(FaderRide { window: release, outgoing: false, approach: None, db });
        let (lead, top, change) = measure(&next)?;
        if lead >= margin + 4.0 && top <= peak + 1.0 && change <= step.max(4.0) + 1.0 {
            next.takeover_ms = takeover(&next, a, b).or(m.takeover_ms);
            next.reason += ", clearing the backing for the first verse";
            return Some(next);
        }
    }
    None
}

/// A strong first hit can hide an empty following phrase. Only try
/// another cue if the recording actually has sustained drums AND bass
/// in reach. Six of ten blocks allow for rests between the kicks.
fn groove_available(b: &TrackAnalysis) -> bool {
    let Some(head) = &b.head else { return false };
    let (drums, bass) = (head.part(ear::DRUMS), head.part(ear::BASS));
    let loud = -2.0 * (b.lufs - 11.0);
    let mut heard = 0u16;
    for (&hit, &low) in drums.iter().zip(bass).take(30_000 / STEP as usize) {
        heard = ((heard << 1) & 0x3ff) | u16::from(f32::from(hit.max(low)) < loud);
        if heard.count_ones() >= 6 { return true; }
    }
    false
}

fn stronger(before: ear::Heard, after: ear::Heard) -> bool {
    after.drive >= 0.4 && after.drive > before.drive + 0.15 && after.cost() < before.cost()
        && after.holes_s <= before.holes_s && after.cut_s <= before.cut_s + 0.2
        && after.voices_s <= before.voices_s.max(0.8)
        && after.no_bass_s <= before.no_bass_s + STEP as f64 / 1000.0
}

/// Re-run the complete planner once with room for a shorter phrase.
/// This changes which cues can win, never truncates the first mix, and
/// cannot feed the alternate back into the search.
pub(super) fn try_phrase(
    first: &TransitionPlan, alternatives: &mut super::Alternatives, s: &AutoMixSettings,
) -> Option<(TransitionPlan, Found)> {
    let (a, b, room) = (alternatives.a, alternatives.b, alternatives.room);
    let plain = |m: &TransitionPlan| m.kind == TransitionKind::BeatMatched && m.bass_swap.is_some()
        && m.out_unsung_from_ms.is_none() && m.in_loop.is_none() && m.out_loop.is_none() && m.roll.is_none();
    if !plain(first) || first.duration_ms - first.in_delay_ms < 10_000 || !groove_available(b) { return None; }
    let ear = ear::Ear::of(a, b)?;
    let before = ear.for_shuffle(first, !s.match_loudness);
    // A deliberate rest on one beat is not a reason to move the cue.
    if before.drive > 0.25 || before.no_bass_s < 1.0 || before.dip_db > -5.0 || before.cost() < 9.0 { return None; }
    let lift_before = lift(first, a, b, s.match_loudness)?;
    // Allow a longer pickup when each beat takes more than 600 ms.
    let max_len = if (60.0..100.0).contains(&b.intro_bpm) { 22_000 } else { 13_000 };
    if room.max_len <= max_len { return None; }
    let shorter = AutoMixSettings { max_transition_s: max_len as f32 / 1000.0, ..s.clone() };
    let (mut other, found) = alternatives.try_mix(&shorter)?;
    let found = found?;
    if !plain(&other) || other.in_key.is_some() || !stronger(before, ear.for_shuffle(&other, !s.match_loudness)) { return None; }
    let end = |m: &TransitionPlan| m.out_start_ms as f64 + m.out_held_ms();
    if end(&other) + (STEP as f64) < end(first).min(a.silence_end_ms as f64)
        || super::sung_cut_s(&other, a, s.style) > super::sung_cut_s(first, a, s.style) + 0.2
        || super::warp::apart_s(&other, a, b) > 0.2 { return None; }
    let lift_after = lift(&other, a, b, s.match_loudness)?;
    if lift_after < 0.25 || lift_after - lift_before < 1.0 { return None; }
    other.reason += ", landing on a sustained groove";
    Some((other, found))
}

/// Two instrumental hooks can sit at full gain for bars while the
/// incoming drums are still silent. Open the fader into the actual
/// drum entrance and let the outgoing lead recede from the bass swap.
fn stagger_hooks(m: &TransitionPlan, r: &Records, hit: i64) -> Option<TransitionPlan> {
    let (a, b) = (r.a, r.b);
    if hit - m.in_fade_end_ms < 8_000 || m.out_fade_start_ms - hit < 4_000
        || m.out_tail.is_some() || m.fader_ride.is_some() || m.held_back.is_some()
        || m.in_eq.is_some() || m.out_eq.is_some() || m.out_unsung_from_ms.is_some()
        || m.low_pass?.start_ms.abs_diff(hit) > STEP as u64
        || a.vocal_end_ms > m.out_start_ms || b.vocal_end_ms != 0 || !b.vocals.is_empty() { return None; }
    let head = b.head.as_ref()?;
    let drums = Levels::starting(head.part(ear::DRUMS));
    let band = Levels::starting(head.part(ear::BAND));
    let cue = m.in_start_ms + m.in_sample_ms(hit as f64).round() as i64;
    if drums.db(cue - 6_000, 25)? > b.lufs - 16.0 || band.db(cue - 6_000, 25)? < b.lufs - 10.0
        || drums.db(cue + STEP, 10)? < b.lufs - 10.0 { return None; }
    let mut next = m.clone();
    next.in_fade_end_ms = hit - 1_000;
    next.out_fade_start_ms = hit;
    let [before, ..] = r.listen::<30>(m, hit - 2_000)?;
    let [after, ..] = r.listen::<30>(&next, hit - 2_000)?;
    if step(&after) > step(&before) + 0.5 || db(&after) < db(&before) - 1.0 { return None; }
    next.takeover_ms = takeover(&next, a, b);
    next.reason += ", building the new hook into its first drums";
    Some(next)
}

pub(super) fn repair(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, glide: bool) {
    if m.kind != TransitionKind::BeatMatched { return; }
    let Some(records) = Records::new(a, b, glide) else { return };
    let original = m.out_unsung_from_ms.is_some() && no_answering_voice(m, a, b) == Some(true);
    if original {
        m.out_unsung_from_ms = None;
        m.reason += ", keeping the original outro";
    }
    let Some(swap) = m.bass_swap else { return };
    open_pickup(m, &records, swap.at_ms, original);
    if m.in_loop.is_some() {
        if let Some(next) = continuity::surface(m, &records) { *m = next; }
        return;
    }
    if m.out_loop.is_some() || m.reverb.is_some() || m.echo.is_some()
        || m.brake.is_some() || m.roll.is_some() || m.opening.is_some() { return; }
    if let Some(next) = answer_line(m, &records).or_else(|| continuity::shape(m, &records, swap.at_ms + swap.len_ms)) {
        *m = next;
        return;
    }
    if let Some(next) = foreground::support(m, &records, swap.at_ms + swap.len_ms)
        .or_else(|| foreground::early(m, &records, swap.at_ms + swap.len_ms))
        .or_else(|| foreground::last_line(m, &records)) {
        *m = next;
        return;
    }
    if m.out_tail.is_some() { return; }
    if m.out_unsung_from_ms.is_some() {
        if let Some(clear) = clear_verse(m, &records, swap.at_ms + swap.len_ms) { *m = clear; }
        return;
    }
    let hit = swap.at_ms + swap.len_ms;
    if let Some(next) = finish_riff(m, &records).or_else(|| trade_leads(m, &records, hit))
        .or_else(|| stagger_hooks(m, &records, hit)) {
        *m = next;
    } else {
        ease_vocal(m, &records);
        if let Some(next) = carry_chord(m, &records) { *m = next; }
    }
}

/// Keep the final beat intact when the room would go quiet as the
/// fader closes. Feed only the outgoing deck and leave the new bass dry.
fn carry_chord(m: &TransitionPlan, records: &Records) -> Option<TransitionPlan> {
    let end = m.out_fade_end_ms;
    if end - m.out_fade_start_ms > 800 || end - m.in_fade_end_ms < 1_000
        || m.reverb.is_some() || m.held_back.is_some() || m.vocal_duck.is_some() || m.mid_dip.is_some()
        || m.noise.is_some() || m.room_tail_ms != 0 { return None; }
    let [power, mid, high, incoming] = records.listen::<10>(m, end - 5 * STEP)?;
    let upper: [f64; 10] = std::array::from_fn(|i| mid[i] + 2.0 * high[i]);
    let phrase = db(&power[..5]);
    let landing = db(&power[5..]);
    // A kick alone can change the total. Require the old record to
    // own the upper bands and a loss that persists beyond the attack.
    if phrase - landing < 1.0 || db(&upper[..5]) - db(&upper[5..]) < 3.0
        || db(&upper[..5]) - db(&incoming[..5]) < 3.1 || phrase < f64::from(records.a.lufs) - 8.0
        || landing < f64::from(records.a.lufs) - 15.0 { return None; }
    if !records.a.bpm.is_finite() || records.a.bpm <= 0.0 { return None; }
    let beat = (60_000.0 / records.a.bpm).round().clamp(300.0, 800.0) as i64;
    let extra = (3 * beat - (m.duration_ms - end)).max(0);
    if m.in_start_ms + m.in_sample_ms(m.duration_ms as f64) as i64 + extra >= records.b.duration_ms { return None; }
    let mut next = m.clone();
    next.room_tail_ms = extra;
    next.reverb = Some(Reverb {
        send: Window { start_ms: (end - 3 * beat).max(m.in_delay_ms), end_ms: end },
        decay_s: (beat as f32 * 0.008).clamp(3.0, 5.0), wet_db: -4.0, low_cut_hz: 300.0,
        phrase_db: None, landing_db: None, freeze_ms: 0, fill_break: false,
    });
    next.reason += ", letting the last chord ring";
    Some(next)
}

/// A short answer can start halfway through the incoming fade while
/// the last shout is still ringing. Give the shout one beat of space
/// and bring up the backing first. Leave the bass exchange in place.
fn answer_line(m: &TransitionPlan, records: &Records) -> Option<TransitionPlan> {
    let (a, b) = (records.a, records.b);
    if m.in_delay_ms != 0 || m.fader_ride.is_some() || m.out_tail.is_some() || m.out_unsung_from_ms.is_some()
        || m.in_key.is_some() || m.highs_in.is_some() || m.held_back.is_some() || m.vocal_duck.is_some()
        || m.bend.is_some() || m.out_glide.is_some() || m.noise.is_some() || m.in_eq.is_some()
        || a.vocal_end_ms <= m.out_start_ms || b.vocal_start_ms <= m.in_start_ms { return None; }
    let beat = (60_000.0 / (b.intro_bpm * m.in_ratio_at(0.0))).round() as i64;
    if !(300..=800).contains(&beat) || m.in_fade_start_ms < beat || m.in_fade_start_ms > 3 * beat { return None; }
    let end = m.wall_of_out_heard((a.vocal_end_ms - m.out_start_ms) as f64);
    let first = (b.vocal_start_ms - m.in_start_ms) as f64;
    let at = m.wall_of_in_song(first);
    if !(0.0..=beat as f64).contains(&(at - end)) || at < m.in_fade_start_ms as f64
        || at >= m.in_fade_end_ms as f64 || at < (2 * beat) as f64 { return None; }
    let voice = Levels::ending(a, a.tail.as_ref()?.part(VOICE));
    if voice.db(a.vocal_end_ms, 1)? < a.lufs - 7.0 { return None; }
    let swap = m.bass_swap?;
    let mut next = m.clone();
    next.in_delay_ms = beat;
    next.in_fade_start_ms = beat;
    next.in_fade_end_ms = 3 * beat;
    let word = next.wall_of_in_song(first);
    if word < next.in_fade_end_ms as f64 || word > m.out_fade_start_ms.min(swap.at_ms) as f64
        || !super::warp::entrance_holds(&next, &super::warp::Kept::of(a, b), (swap.at_ms + swap.len_ms) as f64) { return None; }
    let check = |p: &TransitionPlan| {
        let [power, ..] = records.listen::<16>(p, 0)?;
        Some((power.windows(3).map(db).fold(f64::INFINITY, f64::min), step(&power)))
    };
    let (floor, jump) = check(m)?;
    let (after, change) = check(&next)?;
    if after < floor - 1.0 || change > jump + 1.0 {
        // The extra space can leave a hole after a loud shout. Try
        // carrying just its upper bands into the gap, never its kick.
        let start_ms = end.round() as i64;
        next.reverb = Some(Reverb {
            send: Window { start_ms, end_ms: start_ms + beat }, decay_s: 3.6,
            wet_db: -6.0, low_cut_hz: 550.0, freeze_ms: 0, fill_break: false,
            phrase_db: None, landing_db: None,
        });
        let (filled, edge) = check(&next)?;
        if filled <= after || edge > change || filled < floor - 3.0
            || filled < f64::from(a.lufs) - 8.0 || edge > jump + 2.0 { return None; }
    }
    next.takeover_ms = takeover(&next, a, b);
    next.reason += ", backing before the answering line";
    Some(next)
}

fn ease_vocal(m: &mut TransitionPlan, records: &Records) {
    let (a, b) = (records.a, records.b);
    let beat = (60_000.0 / a.bpm).round().clamp(300.0, 800.0) as i64;
    let end = m.out_fade_end_ms;
    if end - m.out_fade_start_ms > 800 || end - m.in_fade_end_ms < 2 * beat { return; }
    let Some(original) = records.release(m, end).filter(|r| r.exposed > 0.32) else { return };
    let first = m.in_start_ms + m.in_sample_ms(end as f64) as i64;
    let answer = b.head.as_ref().and_then(|h| Levels::starting(h.part(VOICE)).db(first - 400, 4));
    let last = m.out_start_ms + m.out_heard_ms(end as f64) as i64;
    let stops = last.abs_diff(a.vocal_end_ms) < 400;
    let mut best = original.cost() - 0.75;
    let mut choice = None;
    if stops || !answer.is_some_and(|x| x > b.lufs - 12.0) { return; }
    for beats in [2, 4] {
        let start = end - beats * beat;
        if start < m.in_fade_end_ms || start >= m.out_fade_start_ms { continue; }
        let mut next = m.clone();
        next.out_fade_start_ms = start;
        if original.fall >= 4.0 || original.treble >= 8.0 {
            let send = Window { start_ms: (start - beat).max(0), end_ms: end };
            next.reverb = Some(Reverb { send, decay_s: 2.8, wet_db: -5.0, low_cut_hz: 350.0,
                phrase_db: None, landing_db: None, freeze_ms: 0, fill_break: false });
        }
        let Some(trial) = records.release(&next, end) else { continue };
        if trial.cost() < best && trial.exposed < original.exposed * 0.6 && trial.floor >= original.floor - 1.0
            && trial.fall <= original.fall + 0.5 && trial.treble <= original.treble + 1.5 {
            best = trial.cost();
            choice = Some(next);
        }
    }
    if let Some(mut next) = choice {
        next.takeover_ms = takeover(&next, a, b).or(m.takeover_ms);
        next.reason += ", easing out the final vocal";
        *m = next;
    }
}

/// Worst change between adjacent 600 ms windows. Short enough to catch a
/// fader changing hands on one beat, long enough to ignore individual hits.
fn step(p: &[f64]) -> f64 {
    p.windows(6).map(|w| (db(&w[..3]) - db(&w[3..])).abs()).fold(0.0, f64::max)
}

/// A gain release, a deep mid cut and a bass swap can sound like a
/// single hard cut even in a long blend. If the singer is already
/// answering the guitar, give the voice space *before* moving the lows.
fn trade_leads(m: &TransitionPlan, records: &Records, hit: i64) -> Option<TransitionPlan> {
    let (a, b) = (records.a, records.b);
    let mid = m.out_eq?.mid?;
    let ride = m.fader_ride?;
    let cue = m.in_heard_ms();
    let beat = (60_000.0 / a.outro_bpm / m.out_ratio_at(hit as f64)).round().clamp(300.0, 700.0) as i64;
    if mid.db > -8.0 || mid.window.start_ms > hit || mid.window.end_ms < hit
        || mid.window.end_ms - mid.window.start_ms > 5 * beat || m.out_eq?.low.is_some()
        || ride.outgoing || ride.approach.is_some() || !(0.0..=4.5).contains(&ride.db)
        || ride.window.end_ms.abs_diff(hit) > (3 * beat) as u64 || m.in_eq.is_some()
        || m.vocal_duck.is_some() || m.held_back.is_some() || m.highs_in.is_some()
        || a.vocal_end_ms > m.out_start_ms || b.vocal_start_ms < m.in_start_ms
        || b.vocal_start_ms > m.in_start_ms + m.in_sample_ms(m.in_fade_end_ms as f64) as i64
        || m.in_fade_end_ms < cue + 3 * beat || hit < cue + 9 * beat
        || hit + 8 * beat > m.out_fade_end_ms || hit + 11 * beat > m.duration_ms
        || moves::lead_from(b, m.in_start_ms)? > b.vocal_start_ms + 800 { return None; }

    let measure = |p: &TransitionPlan| {
        let [power, mid, high, lead] = records.listen::<50>(p, hit - 5_000)?;
        let share = db(&lead[6..21]) - db(&power[6..21]);
        let peak = power.windows(4).map(db).fold(f64::NEG_INFINITY, f64::max);
        Some((share, peak, step(&power[14..36]) + step(&mid[14..36]) + 0.3 * step(&high[14..36])))
    };
    let (share, peak, jump) = measure(m)?;
    let window = |from: i64, to: i64| Window { start_ms: hit + from * beat, end_ms: hit + to * beat };
    for boost in [3.5, 2.5] {
        let mut next = m.clone();
        let eq = next.out_eq.as_mut()?;
        eq.mid = Some(BandMove { window: window(-9, 5), db: -10.0 });
        eq.high = Some(BandMove { window: window(-2, 8), db: -5.0 });
        next.in_fade_end_ms = m.in_fade_end_ms.min(cue + 4 * beat);
        let swap = next.bass_swap.as_mut()?;
        swap.at_ms = hit - 3 * beat;
        swap.len_ms = 5 * beat;
        next.fader_ride = Some(FaderRide { window: window(1, 11), db: boost, ..ride });
        let low = Some(BandMove { window: window(-1, 11), db: -3.0 });
        next.in_eq = Some(DeckEq { low, mid: None, high: None });
        let (lead, top, change) = measure(&next)?;
        if lead > share + 1.0 && top <= peak + 1.5 && change < jump {
            next.takeover_ms = takeover(&next, a, b).or(m.takeover_ms);
            next.reason += ", bringing the vocal in ahead of the bass";
            return Some(next);
        }
    }
    None
}

/// If a riff plays at full strength right up to a recorded stop, a
/// long filter sweep discards its resolution. Try starting a whole
/// number of bars later so the first word answers the final accent.
fn finish_riff(m: &TransitionPlan, records: &Records) -> Option<TransitionPlan> {
    let (a, b) = (records.a, records.b);
    let ride = m.fader_ride?;
    if ride.outgoing || ride.db > -5.0 || ride.approach.is_some() || m.in_key.is_some()
        || m.noise.is_none() || m.high_pass.is_none() || m.out_eq.is_some() || m.in_eq.is_some()
        || m.held_back.is_some() || m.vocal_duck.is_some() || m.in_delay_ms != 0
        || m.bend.is_some() || m.out_glide.is_some() || !m.out_rates.is_empty()
        || a.vocal_end_ms > m.out_start_ms || a.stop_ms <= 0 || b.vocal_end_ms <= b.vocal_start_ms
        || m.out_start_ms + m.out_fade_end_ms > a.stop_ms
        || m.out_start_ms + m.out_fade_start_ms > a.stop_ms - 4_000 { return None; }
    let beat = 60_000.0 / a.outro_bpm;
    if !(0.95..=1.05).contains(&m.tempo_ratio) || !(300.0..=750.0).contains(&beat) || a.outro_beats_per_bar != 4 { return None; }
    let tail = Levels::outro(a)?;
    if tail.db(a.stop_ms - 1_200, 5)? < a.lufs - 3.0 || tail.db(a.stop_ms + 400, 4)? > a.lufs - 15.0 { return None; }
    let first = (b.vocal_start_ms - m.in_start_ms) as f64 / m.tempo_ratio;
    if !(4_000.0..=14_000.0).contains(&first) || first > m.out_fade_end_ms as f64 - 3_000.0 { return None; }
    let bars = ((a.stop_ms - m.out_start_ms) as f64 - first) / (4.0 * beat);
    let start = m.out_start_ms + (bars.round() * 4.0 * beat).round() as i64;
    let end = a.stop_ms - start;
    if end as f64 > first + 100.0 || (end as f64) < first - beat || start <= m.out_start_ms
        || end >= m.duration_ms || end < 8 * beat as i64
        || !a.outro_beats.iter().any(|b| b.downbeat && b.sure && b.at_ms.abs_diff(start) < 90)
        || !b.intro_beats.iter().any(|b| b.downbeat && b.sure && b.at_ms.abs_diff(m.in_start_ms) < 90) { return None; }
    let mut next = m.clone();
    // The old beat corrections were measured at a different cue.
    // Use the common tempo only where the new downbeats still line up.
    next.in_rates.clear();
    if m.tempo_ratio != 1.0 {
        super::return_to_tempo(&mut next, b, super::easing_bars(m.tempo_ratio));
    }
    next.out_start_ms = start;
    next.duration_ms = end;
    next.highs_in = None;
    next.high_pass = None;
    next.low_pass = None;
    next.noise = None;
    let beat = beat.round() as i64;
    next.out_fade_end_ms = end;
    next.out_fade_start_ms = end - 3 * beat;
    next.in_fade_end_ms = end - 5 * beat;
    next.fader_ride = Some(FaderRide { window: Window { start_ms: end - 5 * beat, end_ms: end }, db: -8.0, ..ride });
    let swap = next.bass_swap.as_mut()?;
    swap.at_ms = end - 4 * beat;
    swap.len_ms = 3 * beat;
    let at = m.wall_of_in_song((b.vocal_start_ms - m.in_start_ms) as f64).round() as i64;
    let margin = |p: &TransitionPlan, at| {
        let [power, _, _, inc] = records.listen::<20>(p, at - 2_000)?;
        Some((db(&inc[10..15]) - db(&power[10..15]), step(&power), db(&power[6..12])))
    };
    let (old, jump, level) = margin(m, at)?;
    // A real drum stop has more contrast than two full bands playing
    // over each other. Bound both the sharpest accent and the average
    // level through the stop, and prefer the gentler release.
    for gain in [-4.0, -6.0, -8.0] {
        next.fader_ride.as_mut()?.db = gain;
        let (new, change, body) = margin(&next, first.round() as i64)?;
        if new < old + 3.0 || change > jump.max(7.5) || body < level - 3.0 { continue; }
        next.takeover_ms = takeover(&next, a, b);
        next.reason = "beat-matched through the last riff, first line after the stop".into();
        return Some(next);
    }
    None
}

/// Keep the final drum phrase when a reverb switch would chop it
/// just before a measured stop. Give a quiet incoming pickup one beat
/// under the last stroke, with no extra drum hits after the handoff.
fn release_groove(m: &TransitionPlan, records: &Records, room: Room) -> Option<TransitionPlan> {
    let (a, b) = (records.a, records.b);
    let at = m.in_fade_end_ms;
    let hit = m.out_start_ms + at;
    let ring = m.reverb?;
    if ring.fill_break || ring.freeze_ms != 0 || ring.send.end_ms != m.out_fade_end_ms
        || m.bass_swap.is_some() || m.high_pass.is_some() || m.low_pass.is_some()
        || m.out_fade_end_ms - m.out_fade_start_ms > 500 || m.out_fade_start_ms > at
        || !(0..=STEP).contains(&(m.out_fade_end_ms - at)) || !(60.0..=190.0).contains(&a.outro_bpm)
        || a.vocal_end_ms > hit || a.vocals.iter().any(|v| v.end_ms > hit) { return None; }
    let beat = (60_000.0 / a.outro_bpm).round() as i64;
    let stop = a.stop_ms;
    let lead = at - m.in_delay_ms;
    if !(2 * beat..=6 * beat).contains(&(stop - hit)) || stop + 2 * STEP > room.out_dur
        || beat > at || lead > beat || m.in_start_ms + lead - beat < b.silence_start_ms
        || m.duration_ms - at + beat > room.max_len || m.in_fade_start_ms != m.in_delay_ms
        || moves::lead_from(b, m.in_start_ms + lead - beat).is_some_and(|t| t < m.in_start_ms + lead + beat)
        || super::sings_before(b, (m.in_start_ms + lead) as f64) { return None; }
    let drums = Levels::ending(a, a.tail.as_ref()?.part(ear::DRUMS));
    let pickup = Levels::starting(b.head.as_ref()?.part(ear::DRUMS));
    let pulse = drums.db(stop - 3 * STEP, 3)? - a.lufs;
    if pulse < -6.0 || drums.db(stop, 2)? - a.lufs > pulse - 8.0
        || pickup.db(m.in_start_ms + lead - beat, beat / STEP)? - b.lufs > pulse - 6.0 { return None; }
    let mut next = m.clone();
    next.out_start_ms = stop - at;
    next.in_start_ms -= beat - lead;
    next.in_delay_ms = at - beat;
    next.in_fade_start_ms = next.in_delay_ms;
    next.out_fade_start_ms = at - beat / 2;
    let [before, ..] = records.listen::<10>(m, at - beat)?;
    let [after, ..] = records.listen::<10>(&next, at - beat)?;
    if step(&after) > step(&before) + 0.5 || (db(&after) - db(&before)).abs() > 2.0 { return None; }
    next.takeover_ms = takeover(&next, a, b);
    next.reason = "keeping the last drum phrase and bringing the pickup into its stop".into();
    Some(next)
}

/// A change of pace can be intentional. Intervene only if the new
/// band stays far above the previous phrase, well past the first kick.
/// Keep the beat, the filter clocks and the end of the old song fixed.
fn ease_hit(m: &TransitionPlan, records: &Records, room: Room) -> Option<TransitionPlan> {
    let (a, b) = (records.a, records.b);
    let at = m.in_delay_ms;
    let cue = m.in_start_ms;
    // Only reconsider plain cuts. A freeze or fill needs its original timing.
    if let Some(r) = m.reverb {
        if r.fill_break || r.freeze_ms != 0 || !(0..=STEP).contains(&(m.out_fade_end_ms - at)) { return None; }
    } else if m.bass_swap.is_none() || m.out_fade_end_ms < at + STEP { return None; }
    if m.in_fade_end_ms - at > 100 || m.highs_in.is_some() || m.noise.is_some() || m.mid_dip.is_some() { return None; }
    let measure = |p: &TransitionPlan| records.attack(p, at, false);
    let (rise, jump, floor, later) = measure(m)?;
    if m.reverb.is_some() && rise >= 2.0 {
        if let Some(next) = closing_phrase(m, records, room) { return Some(next); }
        // If the dry estimate would overcorrect, still try the gentler
        // move based on the combined level below.
        if let Some(next) = ease_ring(m, records, rise, jump, floor) { return Some(next); }
    }
    if rise < 6.0 { return None; }
    let beat = (60_000.0 / b.intro_bpm).round().clamp(320.0, 750.0) as i64;
    let lead = (2 * beat).min(at).min(cue - b.silence_start_ms);
    let from = cue - lead;
    let exit = m.out_start_ms + at;
    let pickup = m.reverb.is_none() && lead >= 3 * STEP && m.duration_ms - at + lead <= room.max_len
        && !super::sings_before(b, cue as f64) && !moves::enters_mid_line(b, from as f64)
        && moves::lead_from(b, from).is_none_or(|t| t >= cue)
        && moves::no_drums(b, from as f64, cue as f64)
        && !super::sings_after(a, (exit - lead) as f64)
        && Levels::intro(b)?.db(cue - 3 * STEP, 2)? > b.lufs - 14.0;
    let mut best = jump - 1.5;
    let mut choice = None;
    for preview in [false, true] {
        if preview && !pickup { continue; }
        let mut next = m.clone();
        if preview {
            next.in_start_ms -= lead;
            next.in_delay_ms -= lead;
            next.in_fade_start_ms = next.in_delay_ms;
            next.in_fade_end_ms = at;
        }
        let window = Window { start_ms: at, end_ms: (at + 6 * beat).min(m.duration_ms + crate::automix::mixer::SOLO_RELEASE_MS) };
        let cut = (rise - 3.0).min(4.5).min((window.end_ms - at) as f64 / 600.0);
        next.fader_ride = Some(FaderRide { window, db: -cut as f32, outgoing: false, approach: None });
        let (after, change, low, body) = measure(&next)?;
        if change < best && after >= 0.0 && low >= floor - 0.5 && body >= later - 2.5 {
            best = change;
            next.takeover_ms = takeover(&next, a, b).or(m.takeover_ms);
            next.reason += if preview { ", easing in the pickup before the hit" } else { ", easing in the louder band" };
            choice = Some(next);
        }
    }
    choice
}

/// A quiet beat before a closing line can look like the place to cut.
/// If the bass has dropped out, let the line finish above four bars of
/// the new low end. Open the rest of the new record at the recorded stop.
fn closing_phrase(m: &TransitionPlan, records: &Records, room: Room) -> Option<TransitionPlan> {
    let (a, b) = (records.a, records.b);
    let cut = m.out_start_ms + m.in_delay_ms;
    let stop = a.stop_ms;
    let cue = m.in_start_ms;
    if stop <= cut || stop > a.silence_end_ms || cue < 0 || a.gap_ms > 0 || a.vocal_end_ms > stop
        || m.bass_swap.is_some() || m.high_pass.is_some() || m.low_pass.is_some()
        || !(0..=STEP).contains(&(cue - b.silence_start_ms)) || !(80.0..=200.0).contains(&b.intro_bpm) {
        return None;
    }
    let mut bars = b.intro_beats.iter().filter(|x| x.sure && x.downbeat).map(|x| x.at_ms);
    let mut line = bars.next()?;
    if !(cue..=cue + STEP).contains(&line) { return None; }
    let bar = (240_000.0 / b.intro_bpm).round() as i64;
    for _ in 0..4 {
        let next = bars.next()?;
        if (next - line - bar).abs() > bar / 12 { return None; }
        line = next;
    }
    let lead = line - cue;
    let start = stop - lead;
    let len = lead + 2 * STEP;
    if start < m.out_start_ms || start > cut + bar || len > room.max_len
        || start + len > room.out_dur || cue + len > room.in_dur || super::sings_before(b, (cue + len) as f64)
        || moves::lead_from(b, cue).is_some_and(|t| t < cue + len) || (1..cue + len).contains(&b.drop_ms) {
        return None;
    }
    // Require a real closing phrase followed by a stop. A sparse
    // percussion tail or two active bass lines should keep the switch.
    let tail = a.tail.as_ref()?;
    let head = b.head.as_ref()?;
    let n = lead / STEP;
    let old = (stop - (a.duration_ms - tail.levels.len() as i64 * STEP).max(0)) / STEP;
    let last = tail.bass_percent.get((old - n / 2) as usize..old as usize)?;
    let opening = head.bass_percent.get((cue / STEP) as usize..(cue / STEP + n) as usize)?;
    if last.iter().any(|&v| v > 20) || opening.iter().any(|&v| !(50..=100).contains(&v))
        || head.part(VOICE).is_empty() || moves::sings_over(a, Some(tail), true, (stop - STEP) as f64, moves::LEAD_UNDER_DB) != Some(true) {
        return None;
    }
    let ending = Levels::outro(a)?;
    let body = ending.db(stop - 1_000, 5)?;
    let new = Levels::intro(b)?.db(cue, n)?;
    if body < a.lufs - 5.0 || ending.db(stop + STEP, 3)? > body - 10.0 || (new - b.lufs - (body - a.lufs)).abs() > 5.0 {
        return None;
    }
    let mut next = super::blank(TransitionKind::MixRampFade, start, cue, len, "bring the bass under the final line, open on its stop".into());
    next.in_gain_db = m.in_gain_db;
    next.out_gain_db = m.out_gain_db;
    next.keep_pitch = m.keep_pitch;
    next.in_fade_end_ms = lead - bar / 3;
    next.out_fade_start_ms = lead - bar / 2;
    next.in_low_pass = Some(crate::types::Sweep { start_ms: lead - 3 * bar / 2, end_ms: lead + STEP, from_hz: super::BASS_CUT_HZ, to_hz: super::SWEEP_FROM_HZ });
    next.takeover_ms = takeover(&next, a, b);
    Some(next)
}

/// A short cut with a reverb send has almost no direct overlap. The
/// perceived jump can hide behind the estimated reflections, especially
/// on a bass-heavy entrance. Check both the dry recordings and the mix.
fn ease_ring(m: &TransitionPlan, records: &Records, heard: f64, jump: f64, floor: f64) -> Option<TransitionPlan> {
    let at = m.in_delay_ms;
    let old = Levels::outro(records.a)?;
    let new = Levels::intro(records.b)?;
    let mut power = [0.0; 12];
    let gains = deck_gains(m);
    for (i, p) in power.iter_mut().enumerate() {
        let dt = (i as i64 - 6) * STEP + STEP / 2;
        let (x, y) = gains((at + dt) as f64);
        *p = if dt < 0 { x * x * old.power(m.out_start_ms + at + dt)? }
            else { y * y * records.gain * new.power(m.in_start_ms + dt)? };
    }
    let rise = db(&power[6..9]).min(db(&power[9..])) - db(&power[..6]);
    if rise < 4.5 { return None; }
    // A single continuous return avoids riding individual kicks. Keep
    // the release slow even when the first hit is far louder than the tail.
    let available = (m.duration_ms - at + crate::automix::mixer::SOLO_RELEASE_MS).min(4_800);
    let cut = (rise - 2.5).min(available as f64 / 600.0);
    let mut next = m.clone();
    let beat = (60_000.0 / records.b.intro_bpm).clamp(320.0, 750.0);
    let release = (6.0 * beat).max(cut * 600.0).round() as i64;
    let window = Window { start_ms: at, end_ms: at + release.min(available) };
    let mut listen = |db: f64| {
        next.fader_ride = Some(FaderRide { window, db: -db as f32, outgoing: false, approach: None });
        records.attack(&next, at, false)
    };
    let mut result = listen(cut)?;
    // If the dry estimate overshoots, leave a dB of the mixed rise
    // and check that smaller move on the same clocks.
    let dips = |rise: f64, low: f64| rise < -0.5 || low < floor - 0.5;
    if dips(result.0, result.2) && heard - 1.0 < cut {
        result = listen(heard - 1.0)?;
    }
    let (after, change, low, _) = result;
    if dips(after, low) || change > jump - 1.0 { return None; }
    next.takeover_ms = takeover(&next, records.a, records.b).or(m.takeover_ms);
    next.reason += ", easing in the louder band";
    Some(next)
}

/// A short fade can finish in silence. Look for an abrupt first entrance
/// within the next three seconds. Keep the pickup and both cue points.
fn late_attack(m: &TransitionPlan, records: &Records) -> Option<TransitionPlan> {
    let (a, b) = (records.a, records.b);
    if m.in_fade_end_ms - m.in_delay_ms > STEP { return None; }
    let swap = m.bass_swap?;
    let head = Levels::intro(b)?;
    let cue = m.in_start_ms;
    let first = cue - cue.rem_euclid(STEP);
    if head.db(first, 1)? >= b.lufs - 12.0 { return None; }
    let mut start = first + STEP;
    while head.db(start, 1)? < b.lufs - 12.0 {
        start += STEP;
        if start > first + 3_000 { return None; }
    }
    let db = head.db(start, 1)?;
    if db < b.lufs - 8.0 || db - head.db(start - STEP, 1)? < 9.0 { return None; }
    let at = m.in_delay_ms + start - cue;
    if at + STEP >= m.out_fade_end_ms { return None; }
    let (rise, jump, floor, body) = records.attack(m, at, true)?;
    if rise < 4.0 { return None; }
    let mut next = m.clone();
    if swap.at_ms + swap.len_ms < at {
        next.bass_swap = Some(crate::types::BassSwap { at_ms: at - swap.len_ms, ..swap });
    }
    let beat = (60_000.0 / b.intro_bpm).round().clamp(320.0, 750.0) as i64;
    let end = (at + beat * 6).min(m.duration_ms + crate::automix::mixer::SOLO_RELEASE_MS);
    let cut = (rise - 1.0).min(6.0).min((end - at) as f64 / 520.0);
    next.fader_ride = Some(FaderRide {
        window: Window { start_ms: at, end_ms: end }, db: -cut as f32, outgoing: false, approach: None,
    });
    let (after, change, low, later) = records.attack(&next, at, true)?;
    if after < -1.0 || change > jump - 1.0 || low < floor - 1.0 || later < body - 3.5 { return None; }
    next.takeover_ms = takeover(&next, a, b).or(m.takeover_ms);
    next.reason += ", easing the first audible attack";
    Some(next)
}

/// If the old recording stops before its planned fade, the new deck may
/// still be near silence. Advance only the quiet instrumental pickup,
/// retaining its first sample, or let its level settle over the next phrase.
pub(super) fn catch_stop(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, glide: bool) -> Option<TransitionPlan> {
    if m.in_fade_end_ms - m.in_delay_ms < 500 || m.tempo_ratio != 1.0 || m.in_delay_ms < 0
        || m.fader_ride.is_some() || m.in_loop.is_some() || m.out_loop.is_some() || m.reverb.is_some()
        || m.opening.is_some() || m.in_high_pass.is_some() || m.in_low_pass.is_some()
        || m.out_unsung_from_ms.is_some() || m.in_key.is_some() || m.held_back.is_some()
        || m.out_tail.is_some() || m.in_eq.is_some() || m.out_eq.is_some()
        || m.highs_in.is_some() || m.mid_dip.is_some() || m.noise.is_some()
        || m.echo.is_some() || m.roll.is_some() || m.brake.is_some() { return None; }
    let swap = m.bass_swap?;
    let records = Records::new(a, b, glide)?;
    let stop = a.silence_end_ms - m.out_start_ms;
    if stop < m.in_delay_ms || stop > m.out_fade_end_ms + 2 * STEP || stop < 600 { return None; }
    let at = stop.min(m.out_fade_end_ms);
    let measure = |p: &TransitionPlan| {
        let [power, _, high, ..] = records.listen::<30>(p, at - 3_000)?;
        let change = power.windows(6).map(|w| db(&w[..3]) - db(&w[3..])).fold(0.0, f64::max);
        let floor = power[10..23].windows(3).map(db).fold(f64::INFINITY, f64::min);
        let peak = power.windows(3).map(db).fold(f64::NEG_INFINITY, f64::max);
        Some((change, floor, peak, step(&high)))
    };
    let (fall, low, top, bright) = measure(m)?;
    if fall < 6.0 || top - low < 8.0 { return None; }
    let head = Levels::intro(b)?;
    let move_by = (m.in_fade_end_ms - at + STEP).clamp(0, m.in_delay_ms);
    let mut next = m.clone();
    let overlap = m.duration_ms - m.in_delay_ms + move_by;
    if overlap <= room.max_len && m.in_start_ms + overlap <= room.in_dur
        && move_by >= 400 && swap.at_ms >= move_by && m.vocal_duck.is_none() && m.in_fade_start_ms == m.in_delay_ms
        && b.vocal_start_ms > m.in_start_ms + at - m.in_delay_ms + move_by + 1_000
        && a.vocal_end_ms <= m.out_start_ms + m.in_delay_ms - move_by {
        next.in_delay_ms -= move_by;
        next.in_fade_start_ms -= move_by;
        next.in_fade_end_ms -= move_by;
        next.bass_swap = Some(crate::types::BassSwap { at_ms: swap.at_ms - move_by, ..swap });
    }
    let ride = super::quiet::lift(&next, b, at, &head);
    // A lift can improve the floor yet overshoot on the next beat.
    // Back it off before giving up on the earlier entrance.
    for factor in [1.0, 0.6, 0.3, 0.0] {
        if factor > 0.0 && ride.is_none() { continue; }
        if factor == 0.0 && m.in_delay_ms == next.in_delay_ms { break; }
        next.fader_ride = ride.filter(|_| factor > 0.0).map(|r| FaderRide { db: r.db * factor, ..r });
        let (after, floor, peak, high) = measure(&next)?;
        let gentler = after <= fall - 1.5 || (after <= fall + 0.75 && floor >= low + 2.5);
        if !gentler || floor < low + 1.5 || peak > top + 0.8 || high > bright + 1.0 { continue; }
        next.takeover_ms = takeover(&next, a, b).or(m.takeover_ms);
        next.reason += ", carrying a quiet opening through the recorded stop";
        return Some(next);
    }
    None
}

/// A recorded fade shortens the grid's vocal span. A quick switch on
/// that boundary can still split a word. Check the original vocal stem
/// for a release on a later beat before bringing in a loud opening.
pub(super) fn finish_word(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, glide: bool) -> Option<TransitionPlan> {
    let ring = m.reverb?;
    let at = m.in_fade_end_ms;
    let hit = m.out_start_ms + at;
    if m.kind != TransitionKind::ReverbWash || ring.fill_break || ring.freeze_ms != 0
        || ring.send.end_ms != m.out_fade_end_ms || m.bass_swap.is_some() || m.fader_ride.is_some()
        || m.out_tail.is_some() || m.opening.is_some() || m.echo.is_some() || m.brake.is_some()
        || m.tempo_ratio != 1.0 || m.in_loop.is_some() || m.out_loop.is_some()
        || m.out_unsung_from_ms.is_some() || m.held_back.is_some() || m.out_eq.is_some()
        || m.bend.is_some() || m.out_glide.is_some() || !m.in_rates.is_empty() || !m.out_rates.is_empty()
        || at < STEP || m.in_fade_start_ms != m.in_delay_ms || !(1..=STEP).contains(&(at - m.in_delay_ms))
        || m.out_fade_start_ms > at || !(1..=500).contains(&(m.out_fade_end_ms - at))
        || a.vocal_end_ms < hit + 2_000 || a.silence_end_ms < hit + 4_000
        || a.stop_ms > 0 || a.gap_ms > 0 || !a.vocals.is_empty() || !(60.0..=200.0).contains(&a.outro_bpm) {
        return None;
    }
    let voice = Levels::ending(a, a.tail.as_ref()?.part(VOICE));
    let tail = Levels::outro(a)?;
    let line = voice.db(hit - 2 * STEP, 5)?;
    if line < a.lufs - 11.0 || line < tail.db(hit - 2 * STEP, 5)? - 6.0
        || voice.db(hit, 2)? < line - 4.0 || Levels::intro(b)?.db(m.in_start_ms, 4)? < b.lufs - 5.0 { return None; }
    let records = Records::new(a, b, glide)?;
    let beat = (60_000.0 / a.outro_bpm).round() as i64;
    let before = records.listen::<20>(m, at - 1_600)?;
    // A long wait can catch the *next* line instead. When a vocal
    // runs through the bar, let its syllable ring over an instrumental
    // entrance. Never use that overlap to introduce a second voice.
    let mut pause = None;
    for beats in 1..=super::bar_beats(a) {
        let t = hit + beat * beats;
        if t + beat > a.silence_end_ms { break; }
        if voice.db(t - STEP, 3)? <= (line - 5.0).min(a.lufs - 11.0) {
            pause = Some(beat * beats);
            break;
        }
    }
    let shift = pause.unwrap_or(beat);
    if hit + shift + beat > a.silence_end_ms || m.out_start_ms + shift + m.duration_ms > room.out_dur { return None; }
    let last = tail.db(hit + shift - 3 * STEP, 3)?;
    if last < a.lufs - 9.0 { return None; }
    let mut next = m.clone();
    next.out_start_ms += shift;
    next.out_fade_end_ms = at + beat;
    let ring = next.reverb.as_mut()?;
    ring.send.end_ms = next.out_fade_end_ms;
    if moves::ring_end(*ring) > m.duration_ms { return None; }
    let (cut, release) = if pause.is_some() {
        next.out_fade_start_ms = at - STEP;
        ((last - a.lufs - 1.0).clamp(-8.0, -2.0), 4 * beat)
    } else {
        let until = m.in_start_ms + 2 * beat;
        if last < a.lufs - 5.0 || b.vocal_start_ms < until
            || (m.in_start_ms..until).step_by(STEP as usize).any(|t|
                moves::sings_over(b, b.head.as_ref(), false, t as f64, moves::LEAD_UNDER_DB) != Some(false)) {
            return None;
        }
        next.out_fade_start_ms = at;
        ring.wet_db = ring.wet_db.min(-4.5);
        (-4.0, 3 * beat)
    };
    next.fader_ride = Some(FaderRide { outgoing: false, approach: None, db: cut,
        window: Window { start_ms: at, end_ms: (at + release).min(m.duration_ms) } });
    let after = records.listen::<20>(&next, at - 1_600)?;
    if step(&after[0]) > step(&before[0]) + 0.5 || step(&after[2]) > step(&before[2]) + 1.0 { return None; }
    next.takeover_ms = takeover(&next, a, b);
    next.reason += ", answering the fading line";
    Some(next)
}

fn plain_switch(m: &TransitionPlan) -> bool {
    m.kind == TransitionKind::ReverbWash && m.in_fade_end_ms - m.in_heard_ms() <= STEP
        && m.tempo_ratio == 1.0 && m.in_key.is_none() && m.out_unsung_from_ms.is_none()
        && m.in_loop.is_none() && m.out_loop.is_none() && m.opening.is_none() && m.out_tail.is_none()
        && m.held_back.is_none() && m.brake.is_none() && m.roll.is_none() && m.echo.is_none()
        && m.fader_ride.is_none() && m.in_eq.is_none() && m.out_eq.is_none()
        && m.vocal_duck.is_none() && m.in_low_pass.is_none() && m.in_high_pass.is_none()
        && m.bend.is_none() && m.out_glide.is_none() && m.room_tail_ms <= 0
        && m.in_rates.is_empty() && m.out_rates.is_empty()
}

pub(super) fn transfer(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, glide: bool) -> Option<TransitionPlan> {
    if !plain_switch(m) { return None; }
    transfer::blend(m, &Records::new(a, b, glide)?, room)
}

pub(super) fn check_switch(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, glide: bool) -> Option<TransitionPlan> {
    if !plain_switch(m) { return None; }
    let records = Records::new(a, b, glide)?;
    if m.reverb.is_some() {
        return ease_hit(m, &records, room).or_else(|| release_groove(m, &records, room));
    }
    let restart = pickup::restart(m, &records, room);
    if !glide {
        if let Some(next) = pickup::ease_capped(restart.as_ref().unwrap_or(m), a, b) { return Some(next); }
    }
    restart.or_else(|| pickup::finish(m, &records, room))
        .or_else(|| pickup::answer(m, &records, room))
        .or_else(|| pickup::restore(m, &records, room))
        .or_else(|| ride_fades(m, &records, room))
        .or_else(|| ease_hit(m, &records, room))
        .or_else(|| late_attack(m, &records))
        .or_else(|| pickup::fill(m, &records, room))
}

/// A hard switch into the first loud beat throws away a recorded
/// crescendo. When the old track is already fading, try overlapping
/// those two natural slopes, with no overlapping lines or extra gain.
fn ride_fades(m: &TransitionPlan, records: &Records, room: Room) -> Option<TransitionPlan> {
    let (a, b) = (records.a, records.b);
    if m.in_start_ms - b.silence_start_ms < 6_000 || m.out_fade_end_ms - m.in_heard_ms() > 2_500
        || !(70.0..=180.0).contains(&b.intro_bpm) { return None; }
    let beat = (60_000.0 / b.intro_bpm).round() as i64;
    let hit = m.out_start_ms + m.in_heard_ms();
    let start = hit - 11 * beat;
    let duration = 18 * beat;
    let end = start + duration;
    if start < 0 || duration > room.max_len || end > room.out_dur.min(a.silence_end_ms)
        || end < m.out_start_ms + m.out_fade_end_ms || a.gap_ms > 0 { return None; }
    let tail = Levels::outro(a)?;
    let head = Levels::intro(b)?;
    let from = tail.db(start, 5)?;
    let to = tail.db(end - 1_000, 5)?;
    if from < a.lufs - 4.0 || to > from - 10.0 || tail.db(hit - 400, 4)? > from - 4.0 { return None; }
    let change = |p: &TransitionPlan, t: i64| {
        let [power, mid, high, ..] = records.listen::<20>(p, t - 2_000)?;
        Some(step(&power) + 0.5 * step(&mid) + 0.3 * step(&high))
    };
    let original = change(m, m.in_heard_ms())?;
    if original < 6.0 { return None; }
    for beats in [20, 16, 12] {
        let cue = m.in_start_ms - beats * beat;
        if cue < b.silence_start_ms || cue + duration > room.in_dur
            || head.db(cue, 5)? > b.lufs - 9.0 || head.db(cue + duration - 1_000, 5)? < b.lufs - 8.0
            || super::sings_before(b, (cue + duration) as f64)
            || moves::lead_from(b, cue).is_some_and(|x| x < cue + duration - STEP) { continue; }
        let mut next = super::blank(m.kind, start, cue, duration, "overlap the recorded fade and crescendo".into());
        next.in_gain_db = m.in_gain_db;
        next.out_gain_db = m.out_gain_db;
        next.fade_curve = m.fade_curve;
        next.keep_pitch = m.keep_pitch;
        next.in_fade_end_ms = 11 * beat;
        next.out_fade_start_ms = 11 * beat;
        next.bass_swap = m.bass_swap.map(|s| crate::types::BassSwap { at_ms: 10 * beat, len_ms: 4 * beat, ..s });
        let at = takeover(&next, a, b)?;
        let [power, ..] = records.listen::<30>(&next, at - 3_000)?;
        let floor = power.windows(4).map(db).fold(f64::INFINITY, f64::min);
        if floor >= f64::from(a.lufs) - 12.0 && change(&next, at)? + 1.0 < original {
            next.takeover_ms = Some(at);
            return Some(next);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{BassSwap, Beat, HighsIn, NoiseSweep, Sweep, VocalSpan};

    fn pair() -> (TransitionPlan, TrackAnalysis, TrackAnalysis) {
        let n = Edge::LEVELS;
        let edge = Edge {
            levels: vec![24; n], bass_percent: vec![30; n], mids: vec![32; n],
            highs: vec![50; n], parts: vec![160; 4 * n], ..Default::default()
        };
        let a = TrackAnalysis {
            duration_ms: 60_000, silence_end_ms: 59_000, lufs: -12.0, bpm: 120.0, outro_bpm: 120.0,
            outro_beats_per_bar: 4, tail: Some(edge.clone()), ..Default::default()
        };
        let b = TrackAnalysis { head: Some(edge), tail: None, intro_bpm: 120.0, ..a.clone() };
        let mut m = super::super::blank(TransitionKind::BeatMatched, 40_000, 0, 20_000, String::new());
        m.out_fade_start_ms = 9_000;
        m.in_fade_end_ms = 2_000;
        m.bass_swap = Some(BassSwap { at_ms: 4_000, len_ms: 1_000, cut_hz: 180.0 });
        (m, a, b)
    }

    #[test]
    fn a_drumless_hook_builds_to_the_first_kick_without_moving_either_deck() {
        let (mut m, a, mut b) = pair();
        m.out_fade_start_ms = 16_000;
        m.bass_swap = Some(BassSwap { at_ms: 10_000, len_ms: 200, cut_hz: 180.0 });
        m.low_pass = Some(Sweep { start_ms: 10_200, end_ms: 20_000, from_hz: 18_000., to_hz: 800. });
        let band = ear::BAND * Edge::LEVELS;
        let drums = ear::DRUMS * Edge::LEVELS;
        let head = b.head.as_mut().unwrap();
        head.parts[band..band + 51].fill(30);
        head.parts[drums + 51..drums + 65].fill(28);
        repair(&mut m, &a, &b, false);
        assert_eq!((m.in_fade_end_ms, m.out_fade_start_ms), (9_200, 10_200));
        assert_eq!((m.in_start_ms, m.out_start_ms, m.out_fade_end_ms), (0, 40_000, 20_000));
        m.in_fade_end_ms = 2_000;
        m.out_fade_start_ms = 16_000;
        b.head.as_mut().unwrap().parts[drums..drums + 51].fill(28);
        repair(&mut m, &a, &b, false);
        assert_eq!(m.in_fade_end_ms, 2_000);
    }

    #[test]
    fn reverb_keeps_the_last_drum_phrase_only_at_a_verified_stop() {
        let (mut m, mut a, b, room) = dry_switch();
        a.stop_ms = 54_000;
        m.out_start_ms = 50_000;
        m.bass_swap = None;
        m.high_pass = None;
        m.low_pass = None;
        m.in_delay_ms = 1_980;
        m.in_fade_start_ms = 1_980;
        m.in_fade_end_ms = 2_000;
        m.out_fade_start_ms = 1_800;
        m.out_fade_end_ms = 2_100;
        m.reverb = Some(Reverb {
            send: Window { start_ms: 0, end_ms: 2_100 }, decay_s: 6.0, wet_db: 0.0, low_cut_hz: 250.0,
            freeze_ms: 0, fill_break: false, phrase_db: None, landing_db: None,
        });
        let drums = ear::DRUMS * Edge::LEVELS;
        a.tail.as_mut().unwrap().parts[drums + 255..drums + 270].fill(26);
        let check = |a: &TrackAnalysis| release_groove(&m, &Records::new(a, &b, false).unwrap(), room);
        let next = check(&a).unwrap();
        assert_eq!(next.out_start_ms + next.in_fade_end_ms, a.stop_ms);
        assert_eq!(next.in_start_ms - next.in_delay_ms, m.in_start_ms - m.in_delay_ms);
        assert_eq!(next.reverb, m.reverb);
        a.tail.as_mut().unwrap().parts[drums + 270..drums + 275].fill(26);
        assert!(check(&a).is_none());
    }

    #[test]
    fn a_repeated_riff_cannot_promote_a_crowded_vocal_entrance() {
        let (mut m, _, mut b) = pair();
        b.intro_bars = (0..8).map(|i| crate::types::BarProfile {
            start_ms: 1_000 + i * 2_000, repeat1: Some(0.9), ..Default::default()
        }).collect();
        let heard = ear::Heard { moment: 4.0, ..Default::default() };
        let arrival = Arrival { lift: 0.0, high: [0.01; 50] };
        let bonus = |m: &TransitionPlan, b: &TrackAnalysis| arrival.groove(m, b, heard, 1.0);
        // The new figure begins five seconds into the mix, seven into the record.
        m.in_start_ms = 2_000;
        m.out_fade_end_ms = 8_000;
        let start = VOICE * Edge::LEVELS + 35;
        b.head.as_mut().unwrap().parts[start..start + 14].fill(32);
        assert!(bonus(&m, &b).is_some());
        b.head.as_mut().unwrap().parts[start + 14] = 32;
        assert_eq!(bonus(&m, &b), None);
        m.out_fade_end_ms = 7_000;
        assert!(bonus(&m, &b).is_some());
    }

    #[test]
    fn only_a_clear_and_sustained_incoming_pattern_earns_a_shuffle_bonus() {
        let (m, _, mut b) = pair();
        b.intro_bars = (0..8).map(|i| crate::types::BarProfile {
            start_ms: 1_000 + i * 2_000, repeat1: Some(if i < 2 { 0.4 } else { 0.9 }),
            ..Default::default()
        }).collect();
        let heard = ear::Heard { moment: 4.0, ..Default::default() };
        let mut arrival = Arrival { lift: 0.0, high: [0.01; 50] };
        let full = arrival.groove(&m, &b, heard, 1.0).unwrap();
        assert_eq!(full, 0.45);
        assert!(arrival.groove(&m, &b, heard, -12.0).unwrap() < full);
        assert_eq!(arrival.groove(&m, &b, heard, -16.0), None);
        for risky in [
            ear::Heard { voices_s: 0.6, ..heard },
            ear::Heard { holes_s: 1.0, ..heard },
            ear::Heard { cut_s: 0.8, ..heard },
        ] {
            assert_eq!(arrival.groove(&m, &b, risky, 1.0), None);
        }
        arrival.high[25..].fill(0.0001);
        assert!(arrival.groove(&m, &b, heard, 1.0).unwrap() < full);
        b.intro_bars[3].repeat1 = Some(0.1);
        assert_eq!(arrival.groove(&m, &b, heard, 1.0), None);
        for missing in [None, Some(f32::NAN), Some(1.2)] {
            b.intro_bars[3].repeat1 = missing;
            assert_eq!(arrival.groove(&m, &b, heard, 1.0), None);
        }
        b.intro_bars.truncate(4);
        assert_eq!(arrival.groove(&m, &b, heard, 1.0), None);
    }

    #[test]
    fn carry_a_short_exit_only_when_the_old_record_leaves_a_hole() {
        let (mut m, a, mut b) = pair();
        m.out_fade_start_ms = 19_800;
        let check = |m: &TransitionPlan, b: &TrackAnalysis| carry_chord(m, &Records::new(&a, b, true).unwrap());
        assert!(check(&m, &b).is_none());
        let head = b.head.as_mut().unwrap();
        head.levels.fill(38);
        head.mids.fill(46);
        head.highs.fill(64);
        let mut next = m.clone();
        repair(&mut next, &a, &b, true);
        let room = next.reverb.unwrap();
        assert_eq!((room.send.start_ms, room.send.end_ms), (18_500, 20_000));
        assert!(!room.fill_break);
        assert_eq!(next.room_tail_ms, 1_500);
        assert_eq!(next.out_fade_start_ms, m.out_fade_start_ms);
        assert_eq!(next.in_start_ms, m.in_start_ms);
        assert!(check(&next, &b).is_none());
        m.out_fade_start_ms = 18_000;
        assert!(check(&m, &b).is_none());
        m.out_fade_start_ms = 19_800;
        b.head.as_mut().unwrap().highs.truncate(100);
        assert!(check(&m, &b).is_none());
    }

    fn line(start_ms: i64, end_ms: i64) -> VocalSpan { VocalSpan { start_ms, end_ms } }

    #[test]
    fn let_the_last_words_finish_over_a_loud_incoming_riff() {
        let (m, mut a, mut b) = pair();
        let n = Edge::LEVELS;
        a.vocal_end_ms = 48_000;
        b.vocal_start_ms = 13_000;
        let old = a.tail.as_mut().unwrap();
        old.parts[VOICE * n + 220..VOICE * n + 240].fill(32);
        let head = b.head.as_mut().unwrap();
        head.parts[ear::BAND * n..(ear::BAND + 1) * n].fill(30);
        let mix = |b: &TrackAnalysis| {
            let mut next = m.clone();
            repair(&mut next, &a, b, true);
            next
        };
        let next = mix(&b);
        let eq = next.in_eq.expect("the riff masks four seconds of the final line");
        let mid = eq.mid.unwrap();
        assert_eq!(mid.window.start_ms, 8_000);
        assert!(mid.window.end_ms <= 13_000 && mid.db < 0.0);
        assert!(eq.low.is_none() && eq.high.is_none());
        assert_eq!(next.bass_swap, m.bass_swap);
        assert_eq!(next.out_fade_start_ms, m.out_fade_start_ms);
        b.head.as_mut().unwrap().parts[VOICE * n + 24] = 24;
        assert!(mix(&b).in_eq.is_none(), "never bury the other singer");
        b.head.as_mut().unwrap().parts[VOICE * n + 24] = 160;
        b.head.as_mut().unwrap().parts[ear::BAND * n + 22..(ear::BAND + 1) * n].fill(160);
        assert!(mix(&b).in_eq.is_none(), "a short pickup can answer the singer");
    }

    #[test]
    fn make_room_for_a_quieter_verse_before_the_bass_changes_hands() {
        let (mut m, mut a, mut b) = pair();
        let n = Edge::LEVELS;
        m.out_fade_start_ms = 15_000;
        m.bass_swap.as_mut().unwrap().at_ms = 12_000;
        b.vocal_start_ms = 6_000;
        let old = a.tail.as_mut().unwrap();
        old.parts[ear::BAND * n..(ear::BAND + 1) * n].fill(26);
        let head = b.head.as_mut().unwrap();
        head.mids.fill(40);
        head.levels.fill(32);
        let check = |a: &TrackAnalysis, b: &TrackAnalysis, at| foreground::early(&m, &Records::new(a, b, false)?, at);
        assert!(check(&a, &b, 13_000).is_none(), "a timestamp cannot stand in for singing");
        b.head.as_mut().unwrap().parts[VOICE * n + 30..VOICE * n + 50].fill(44);
        assert!(check(&a, &b, 8_000).is_none(), "the bass is already on its way");
        let mut next = check(&a, &b, 13_000).unwrap();
        let eq = next.out_eq.take().unwrap();
        assert_eq!(eq.mid.unwrap().window.end_ms, 6_000);
        assert!(eq.mid.unwrap().db < eq.high.unwrap().db && eq.low.is_none());
        next.takeover_ms = m.takeover_ms;
        next.reason = m.reason.clone();
        assert_eq!(next, m);
        a.tail.as_mut().unwrap().parts[VOICE * n + 232] = 28;
        assert!(check(&a, &b, 13_000).is_none(), "old singer still active");
        a.tail.as_mut().unwrap().parts[VOICE * n + 232] = 160;
        a.tail.as_mut().unwrap().mids.fill(78);
        a.tail.as_mut().unwrap().highs.fill(80);
        assert!(check(&a, &b, 13_000).is_none(), "the old riff is already quiet in the mix");
    }

    #[test]
    fn let_a_sustained_verse_through_the_riff_without_moving_either_deck() {
        let (m, mut a, mut b) = pair();
        let voice = 3 * Edge::LEVELS;
        let support = |a: &TrackAnalysis, b: &TrackAnalysis| foreground::support(&m, &Records::new(a, b, false)?, 5_000);
        // No timed lyrics. An isolated shout isn't a verse.
        b.head.as_mut().unwrap().parts[voice + 25..voice + 30].fill(32);
        assert!(support(&a, &b).is_none());
        b.head.as_mut().unwrap().parts[voice + 30..voice + 50].fill(32);
        let mut next = support(&a, &b).unwrap();
        let eq = next.out_eq.take().unwrap();
        assert!(eq.low.is_none() && eq.high.is_none());
        let mid = eq.mid.unwrap();
        assert!(mid.db < 0.0 && mid.window.start_ms < 5_000 && mid.window.end_ms > 5_000);
        next.reason = m.reason.clone();
        next.takeover_ms = m.takeover_ms;
        assert_eq!(next, m);
        // A final answer on the old deck needs its midrange too.
        a.tail.as_mut().unwrap().parts[voice + 246] = 28;
        assert!(support(&a, &b).is_none());
        a.tail.as_mut().unwrap().parts[voice + 246] = 160;
        a.vocals.push(line(48_000, 50_000));
        assert!(support(&a, &b).is_none());
        a.vocals.clear();
        a.tail.as_mut().unwrap().mids.fill(80);
        assert!(support(&a, &b).is_none(), "no cut if the verse is already clear");
    }

    #[test]
    fn one_hit_or_a_drum_solo_is_not_a_sustained_bass_return() {
        let (_, _, mut b) = pair();
        let edge = b.head.as_mut().unwrap();
        edge.parts[..Edge::LEVELS].fill(32);
        edge.parts[Edge::LEVELS + 2] = 28;
        assert!(!groove_available(&b));
        let bass = Edge::LEVELS;
        b.head.as_mut().unwrap().parts[bass + 5..bass + 11].fill(32);
        assert!(groove_available(&b));
        b.head.as_mut().unwrap().parts.clear();
        assert!(!groove_available(&b));
    }

    #[test]
    fn the_new_groove_must_leave_the_words_and_the_beat_intact() {
        let before = ear::Heard { drive: 0.1, moment: 1.0, no_bass_s: 4.0, ..Default::default() };
        let full = ear::Heard { drive: 0.8, moment: 4.0, ..Default::default() };
        assert!(stronger(before, full));
        assert!(!stronger(before, ear::Heard { drive: 0.15, ..full }));
        assert!(!stronger(before, ear::Heard { cut_s: 0.4, ..full }));
        assert!(!stronger(before, ear::Heard { voices_s: 1.0, ..full }));
        assert!(!stronger(before, ear::Heard { holes_s: 0.2, ..full }));
        assert!(!stronger(before, ear::Heard { no_bass_s: 4.8, ..full }));
    }

    #[test]
    fn answer_an_exposed_last_word_only_on_a_locked_beat() {
        let (mut m, mut a, mut b) = pair();
        a.vocal_end_ms = 41_000;
        b.vocal_start_ms = 1_350;
        b.vocal_end_ms = 45_000;
        m.in_fade_start_ms = 1_000;
        let beats = |at: i64| (0i64..40).map(|i| Beat { at_ms: at + 500 * i, sure: true, downbeat: i % 4 == 0 }).collect();
        a.outro_beats = beats(40_000);
        b.intro_beats = beats(0);
        let answer = |a: &TrackAnalysis, b: &TrackAnalysis| answer_line(&m, &Records::new(a, b, false).unwrap());
        assert!(answer(&a, &b).is_none());
        a.tail.as_mut().unwrap().parts[VOICE * Edge::LEVELS..].fill(28);
        let next = answer(&a, &b).unwrap();
        assert_eq!((next.in_delay_ms, next.in_fade_end_ms), (500, 1_500));
        assert_eq!(next.wall_of_in_song(1_350.0), 1_850.0);
        assert_eq!(next.bass_swap, m.bass_swap);
        b.intro_beats = beats(150);
        assert!(answer(&a, &b).is_none());
        b.intro_beats.clear();
        assert!(answer(&a, &b).is_none());
    }

    #[test]
    fn loop_surfaces_in_stages_without_retiming_the_first_word() {
        let (mut m, mut a, mut b) = pair();
        m.out_start_ms = 34_000;
        m.duration_ms = 26_000;
        m.out_fade_start_ms = 20_000;
        m.out_fade_end_ms = 26_000;
        m.in_loop = Some(crate::types::InLoop { ms: 8_000, repeats: 1 });
        m.bass_swap = Some(BassSwap { at_ms: 18_000, len_ms: 2_000, cut_hz: 180.0 });
        m.fader_ride = Some(FaderRide {
            outgoing: false, approach: None, window: Window { start_ms: 15_000, end_ms: 18_000 }, db: -9.0,
        });
        m.highs_in = Some(HighsIn { at_ms: 15_000, len_ms: 3_000, db: -8.0, hz: 2500.0 });
        b.vocal_start_ms = 12_000;
        b.vocal_end_ms = 55_000;
        let old = m.clone();
        repair(&mut m, &a, &b, false);
        assert_eq!(m.in_loop, old.in_loop);
        assert_eq!(m.bass_swap, old.bass_swap);
        assert_eq!(m.wall_of_in_song(12_000.0), old.wall_of_in_song(12_000.0));
        assert!(m.highs_in.unwrap().at_ms < m.fader_ride.unwrap().window.start_ms);
        assert!(m.fader_ride.unwrap().window.start_ms < old.fader_ride.unwrap().window.start_ms);
        let mut plain = old.clone();
        plain.highs_in = None;
        repair(&mut plain, &a, &b, false);
        assert_eq!(plain.fader_ride, old.fader_ride);
        a.vocal_end_ms = 53_000;
        let mut sung = old.clone();
        repair(&mut sung, &a, &b, false);
        assert_eq!(sung.fader_ride, old.fader_ride);
        assert_eq!(sung.highs_in, old.highs_in);
    }

    #[test]
    fn reveal_a_buried_pickup_without_dropping_the_old_kick() {
        let (mut m, mut a, mut b) = pair();
        m.out_fade_start_ms = 14_000;
        m.bass_swap.as_mut().unwrap().at_ms = 7_000;
        m.fader_ride = Some(FaderRide {
            outgoing: false, approach: None, window: Window { start_ms: 3_000, end_ms: 7_500 }, db: -6.0,
        });
        let h = b.head.as_mut().unwrap();
        h.levels.fill(34);
        h.mids.fill(44);
        h.highs.fill(64);
        a.tail.as_mut().unwrap().parts[..Edge::LEVELS].fill(29);
        let rec = Records::new(&a, &b, false).unwrap();
        let next = continuity::shape(&m, &rec, 8_000).unwrap();
        assert_eq!(next.bass_swap, m.bass_swap);
        assert!(next.out_eq.unwrap().mid.unwrap().db < 0.0);
        a.vocal_end_ms = 50_000;
        assert!(continuity::shape(&m, &Records::new(&a, &b, false).unwrap(), 8_000).is_none());
    }

    #[test]
    fn protect_a_returning_chorus_when_the_opening_leaves_room_or_the_singers_clash() {
        let (mut m, mut a, mut b) = pair();
        m.out_start_ms = 20_000;
        a.vocal_end_ms = 55_000;
        let voice = 3 * Edge::LEVELS;
        b.head.as_mut().unwrap().parts[..Edge::LEVELS].fill(30);
        let tail = &mut a.tail.as_mut().unwrap().parts;
        tail[..Edge::LEVELS].fill(30);
        tail[voice + 120..voice + 145].fill(28);
        tail[voice + 220..voice + 260].fill(28);
        assert!(!loses_ending(&m, &a, &b), "no vocal timing for the next song");
        b.vocal_start_ms = 30_000;
        b.vocal_end_ms = 50_000;
        assert!(loses_ending(&m, &a, &b), "the opening leaves time for the chorus to finish");
        b.vocal_start_ms = 4_000;
        assert!(!loses_ending(&m, &a, &b), "the earlier exit keeps the voices apart");
        b.head.as_mut().unwrap().parts[voice + 20..voice + 45].fill(28);
        assert!(loses_ending(&m, &a, &b));
        m.out_unsung_from_ms = Some(22_000);
        assert!(!loses_ending(&m, &a, &b));
        m.out_unsung_from_ms = None;
        a.tail.as_mut().unwrap().parts[voice + 222..].fill(160);
        assert!(!loses_ending(&m, &a, &b), "a single later attack is insufficient");
    }

    #[test]
    fn early_candidate_must_account_for_the_last_line_on_the_full_recording() {
        let (mut m, mut a, mut b) = pair();
        m.out_start_ms = 20_000;
        a.vocals = vec![line(42_000, 48_000)];
        b.vocal_start_ms = 30_000;
        b.vocal_end_ms = 50_000;
        assert!(!loses_ending(&m, &a, &b));
        a.tail.as_mut().unwrap().parts[3 * Edge::LEVELS + 210..].fill(32);
        assert!(loses_ending(&m, &a, &b));
        m.out_start_ms = 29_000;
        assert!(!loses_ending(&m, &a, &b));
    }

    #[test]
    fn a_sparse_instrumental_pickup_needs_neither_separation_nor_a_treble_cut() {
        let (mut m, mut a, mut b) = pair();
        a.vocals = vec![line(10_000, 35_000)];
        a.vocal_end_ms = 35_000;
        b.vocals = vec![line(30_000, 40_000)];
        b.vocal_start_ms = 30_000;
        b.vocal_end_ms = 40_000;
        let head = b.head.as_mut().unwrap();
        head.levels[..39].fill(85);
        head.highs[..39].fill(100);
        head.parts[3 * Edge::LEVELS + 5..3 * Edge::LEVELS + 7].fill(32);
        m.out_unsung_from_ms = Some(41_000);
        m.bass_swap.as_mut().unwrap().at_ms = 8_000;
        m.highs_in = Some(HighsIn { at_ms: 6_000, len_ms: 2_000, db: -10.0, hz: 2_500.0 });
        let mut clear = m.clone();
        repair(&mut clear, &a, &b, true);
        assert!(clear.out_unsung_from_ms.is_none() && clear.highs_in.is_none());
        b.head.as_mut().unwrap().parts[3 * Edge::LEVELS + 7] = 32;
        repair(&mut m, &a, &b, true);
        assert!(m.out_unsung_from_ms.is_some(), "a sustained measured voice overrides the lyric gap");
    }

    #[test]
    fn loud_backing_releases_between_repetitions_for_a_quiet_first_verse() {
        let (mut m, mut a, mut b) = pair();
        a.silence_end_ms = 55_000;
        a.vocals = vec![line(25_000, 33_700), line(42_000, 49_000)];
        b.vocals = vec![line(8_000, 9_800), line(10_500, 13_000)];
        m.out_start_ms = 20_000;
        m.duration_ms = 34_000;
        m.out_fade_end_ms = 34_000;
        m.out_fade_start_ms = 24_000;
        m.out_unsung_from_ms = Some(38_000);
        m.bass_swap.as_mut().unwrap().at_ms = 15_000;
        m.in_delay_ms = 8_000;
        m.in_fade_start_ms = 8_000;
        m.in_fade_end_ms = 12_000;
        let h = b.head.as_mut().unwrap();
        h.levels.fill(32);
        h.mids.fill(40);
        h.highs.fill(58);
        let mut uncertain = m.clone();
        a.vocals.push(line(37_000, 39_000));
        repair(&mut uncertain, &a, &b, true);
        assert!(uncertain.out_unsung_from_ms.is_some());
        a.vocals.pop();
        repair(&mut m, &a, &b, true);
        assert!(m.out_unsung_from_ms.is_none());
        assert!(m.out_fade_start_ms >= 13_700 && m.out_fade_end_ms < 22_000);
        assert!(m.out_eq.is_some());
    }

    #[test]
    fn spread_the_mid_cut_bass_change_and_gain_release_over_the_phrase() {
        let (mut m, a, mut b) = pair();
        b.vocal_start_ms = 600;
        b.vocal_end_ms = 40_000;
        let h = b.head.as_mut().unwrap();
        h.parts[3 * Edge::LEVELS + 3..].fill(36);
        h.levels.fill(34);
        h.mids.fill(42);
        h.highs.fill(68);
        let window = Window { start_ms: 4_000, end_ms: 6_000 };
        let cut = |db| Some(BandMove { window, db });
        m.out_eq = Some(DeckEq { low: None, mid: cut(-10.0), high: cut(-4.0) });
        m.fader_ride = Some(FaderRide { window: Window { start_ms: 5_000, end_ms: 6_000 }, outgoing: false, db: 2.5, approach: None });
        let mut unknown = b.clone();
        unknown.head.as_mut().unwrap().highs.clear();
        let mut before = m.clone();
        repair(&mut before, &a, &unknown, true);
        assert_eq!(before.out_eq, m.out_eq);
        repair(&mut m, &a, &b, true);
        assert!(m.out_eq.unwrap().mid.unwrap().window.start_ms < 3_000);
        assert!(m.fader_ride.unwrap().window.end_ms > 9_000);
        assert!(m.bass_swap.unwrap().len_ms >= 2_000);
    }

    #[test]
    fn an_unfiltered_riff_can_finish_before_the_first_sung_word() {
        let (mut m, mut a, mut b) = pair();
        a.stop_ms = 55_000;
        a.outro_beats.push(Beat { at_ms: 48_000, downbeat: true, sure: true });
        a.tail.as_mut().unwrap().levels[275..].fill(120);
        b.vocal_start_ms = 7_200;
        b.vocal_end_ms = 50_000;
        b.intro_beats.push(Beat { at_ms: 0, downbeat: true, sure: true });
        m.out_fade_end_ms = 15_000;
        let window = Window { start_ms: 7_000, end_ms: 10_000 };
        m.fader_ride = Some(FaderRide { window, outgoing: false, approach: None, db: -9.0 });
        m.noise = Some(NoiseSweep { window, from_hz: 500.0, to_hz: 9_000.0, db: -18.0 });
        m.high_pass = Some(Sweep { start_ms: 3_000, end_ms: 7_000, from_hz: 40.0, to_hz: 300.0 });
        let mut next = m.clone();
        repair(&mut next, &a, &b, true);
        assert_eq!(next.out_start_ms, 48_000);
        assert_eq!(next.out_start_ms + next.out_fade_end_ms, a.stop_ms);
        assert!(next.duration_ms < b.vocal_start_ms && next.noise.is_none() && next.high_pass.is_none());
        a.tail.as_mut().unwrap().levels.fill(24);
        repair(&mut m, &a, &b, true);
        assert_eq!(m.out_start_ms, 40_000, "a stop marker alone is insufficient");
    }

    fn dry_switch() -> (TransitionPlan, TrackAnalysis, TrackAnalysis, Room) {
        let (mut m, a, b) = pair();
        m.kind = TransitionKind::ReverbWash;
        m.in_start_ms = 9_980;
        m.in_delay_ms = 1_980;
        m.in_fade_start_ms = m.in_delay_ms;
        m.in_fade_end_ms = 2_000;
        m.out_fade_start_ms = 2_000;
        m.out_fade_end_ms = 8_000;
        m.duration_ms = 8_000;
        m.bass_swap = Some(BassSwap { at_ms: 1_875, len_ms: 125, cut_hz: 180.0 });
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 10_000, slows: None, loose: false, line: None, over: None };
        (m, a, b, room)
    }

    #[test]
    fn a_level_cut_can_still_hand_over_the_entire_riff_at_once() {
        let (m, a, mut b, mut room) = dry_switch();
        let apply = |b: &TrackAnalysis, room| {
            transfer::blend(&m, &Records::new(&a, b, false).unwrap(), room)
        };
        let next = apply(&b, room).unwrap();
        assert!(next.in_fade_end_ms - next.in_fade_start_ms >= 500);
        assert_eq!((next.out_start_ms, next.out_fade_end_ms), (m.out_start_ms, m.out_fade_end_ms));
        assert_eq!(next.in_fade_end_ms, m.in_fade_end_ms);
        assert_eq!(next.bass_swap, m.bass_swap);
        assert_eq!(next.in_start_ms - next.in_delay_ms, m.in_start_ms - m.in_delay_ms);

        room.max_len = m.duration_ms - m.in_delay_ms;
        assert!(apply(&b, room).is_none());
        room.max_len = 10_000;
        b.head.as_mut().unwrap().parts[VOICE * Edge::LEVELS..].fill(32);
        assert!(apply(&b, room).is_none());
        b.head.as_mut().unwrap().parts.clear();
        assert!(apply(&b, room).is_none());
    }

    #[test]
    fn never_reopen_a_second_drum_part_or_a_marked_word_at_the_cut() {
        let (m, mut a, mut b, room) = dry_switch();
        let apply = |a: &TrackAnalysis, b: &TrackAnalysis| transfer(&m, a, b, room, false);
        assert!(apply(&a, &b).is_some());
        b.vocals.push(VocalSpan { start_ms: 9_700, end_ms: 10_400 });
        assert!(apply(&a, &b).is_none());
        b.vocals.clear();
        a.tail.as_mut().unwrap().parts[..Edge::LEVELS].fill(24);
        b.head.as_mut().unwrap().parts[..Edge::LEVELS].fill(24);
        assert!(apply(&a, &b).is_none());
        b.head.as_mut().unwrap().parts[..Edge::LEVELS].fill(160);
        assert!(apply(&a, &b).is_some());
        b.head.as_mut().unwrap().levels.fill(12);
        assert!(apply(&a, &b).is_none());
    }

    #[test]
    fn keep_a_live_cadence_clear_even_when_the_drummer_has_stopped() {
        let (m, mut a, mut b, room) = dry_switch();
        let hits = |at, pulse| [at - pulse, at].map(|at_ms| Beat { at_ms, downbeat: false, sure: true }).to_vec();
        let exit = m.out_start_ms + m.in_delay_ms;
        b.head.as_mut().unwrap().parts[..Edge::LEVELS].fill(24);
        b.intro_beats = hits(m.in_start_ms, 500);
        a.outro_beats = hits(exit, 600);
        assert!(transfer(&m, &a, &b, room, false).is_none());
        a.outro_beats = hits(exit, 1_000);
        assert!(transfer(&m, &a, &b, room, false).is_some());
        a.vocal_end_ms = exit - 200;
        assert!(transfer(&m, &a, &b, room, false).is_none());
        a.vocal_end_ms = exit - 1_500;
        assert!(transfer(&m, &a, &b, room, false).is_some());
    }

    #[test]
    fn let_a_chord_answer_the_singer_before_the_new_drums_enter() {
        let (m, mut a, mut b, room) = dry_switch();
        let exit = m.out_start_ms + m.in_delay_ms;
        a.vocal_end_ms = exit - 1_500;
        b.head.as_mut().unwrap().parts[..Edge::LEVELS].fill(24);
        let hit = ear::BAND * Edge::LEVELS + (exit / STEP) as usize - 3;
        a.tail.as_mut().unwrap().parts[hit] = 24;
        assert!(transfer(&m, &a, &b, room, false).is_some());
        a.tail.as_mut().unwrap().parts[hit + 1] = 28;
        assert!(transfer(&m, &a, &b, room, false).is_none());
        b.head.as_mut().unwrap().parts[..Edge::LEVELS].fill(160);
        assert!(transfer(&m, &a, &b, room, false).is_some());
    }

    #[test]
    fn only_a_real_hole_can_pull_the_start_of_the_record_forward() {
        let (mut m, mut a, b, room) = dry_switch();
        m.in_start_ms = 0;
        let apply = |a: &TrackAnalysis| transfer(&m, a, &b, room, false);
        assert!(apply(&a).is_none());
        let edge = a.tail.as_mut().unwrap();
        for band in [&mut edge.levels, &mut edge.mids, &mut edge.highs] {
            band[207..].fill(160);
        }
        let next = apply(&a).unwrap();
        assert_eq!(next.in_start_ms, 0);
        assert!(next.in_delay_ms < m.in_delay_ms);
        assert_eq!(next.out_fade_end_ms, m.out_fade_end_ms);
        assert_eq!(next.bass_swap, m.bass_swap);
        a.vocal_end_ms = 42_500;
        assert!(apply(&a).is_none());
    }

    #[test]
    fn answer_a_recorded_stop_with_the_instrumental_opening_instead_of_two_rests() {
        let (mut m, mut a, mut b, room) = dry_switch();
        m.in_start_ms = 19_980;
        b.vocal_start_ms = 20_200;
        b.vocal_end_ms = 52_000;
        let head = b.head.as_mut().unwrap();
        let tail = a.tail.as_mut().unwrap();
        for band in [&mut head.levels, &mut head.mids, &mut head.highs] {
            band[90..101].fill(130);
        }
        for band in [&mut tail.levels, &mut tail.mids, &mut tail.highs] {
            band[209..].fill(130);
        }
        let next = transfer(&m, &a, &b, room, false).unwrap();
        assert_eq!(next.in_start_ms, 0);
        assert!(next.out_fade_end_ms > m.in_delay_ms);
        assert_eq!(next.out_start_ms, m.out_start_ms);
        // Keep a returning line, even if the band goes quiet before it.
        a.vocal_end_ms = 43_000;
        assert!(transfer(&m, &a, &b, room, false).is_none());
    }

    #[test]
    fn forecast_hears_the_quiet_tail_until_its_own_fader_closes() {
        let (mut m, a, mut b) = pair();
        m.out_fade_end_ms = 10_000;
        m.out_tail = Some(crate::types::Tail { db: -9.0, end_ms: 14_000 });
        b.head.as_mut().unwrap().mids.fill(240);
        let [_, mids, ..] = Records::new(&a, &b, false).unwrap().listen::<21>(&m, 10_000).unwrap();
        assert!(mids[0] > mids[10] && mids[10] > mids[20] * 100.0);
    }

    #[test]
    fn switch_after_an_isolated_prelude_respects_the_gain_ceiling_and_any_singing() {
        let (m, mut a, mut b, room) = dry_switch();
        a.lufs = -36.0;
        a.tail.as_mut().unwrap().levels.fill(72);
        b.vocal_start_ms = 24_000;
        b.vocal_end_ms = 48_000;
        let head = b.head.as_mut().unwrap();
        head.levels[60..70].fill(240);
        let next = check_switch(&m, &a, &b, room, false).unwrap();
        assert_eq!((next.in_start_ms, next.in_fade_end_ms), (14_000, m.in_delay_ms + 2_000));
        assert_eq!(next.out_start_ms, m.out_start_ms);
        let matched = check_switch(&m, &a, &b, room, true).unwrap();
        assert_eq!((matched.in_start_ms, matched.in_fade_end_ms), (14_000, m.in_fade_end_ms));
        b.head.as_mut().unwrap().parts[3 * Edge::LEVELS + 53] = 24;
        let next = check_switch(&m, &a, &b, room, false).unwrap();
        assert_eq!(next.in_start_ms, m.in_start_ms, "keep a sung prelude");
        b.head.as_mut().unwrap().parts.fill(160);
        b.head.as_mut().unwrap().levels[61..70].fill(24);
        assert!(pickup::restart(&m, &Records::new(&a, &b, false).unwrap(), room).is_none());
    }

    #[test]
    fn bass_can_take_over_under_the_last_line_without_cutting_it_off() {
        let (mut m, mut a, mut b, mut room) = dry_switch();
        a.stop_ms = 58_000;
        m.out_start_ms = 49_500;
        m.in_start_ms = 0;
        m.bass_swap = None;
        m.out_fade_start_ms = 1_800;
        m.out_fade_end_ms = 2_100;
        m.reverb = Some(Reverb {
            send: Window { start_ms: 0, end_ms: 2_100 }, decay_s: 6.0, wet_db: 0.0, low_cut_hz: 250.0,
            freeze_ms: 0, fill_break: false, phrase_db: None, landing_db: None,
        });
        let tail = a.tail.as_mut().unwrap();
        tail.levels[..265].fill(42);
        tail.mids[..265].fill(48);
        tail.highs[..265].fill(64);
        tail.levels[290..].fill(80);
        tail.bass_percent[270..].fill(8);
        tail.parts[VOICE * Edge::LEVELS + 280..VOICE * Edge::LEVELS + 290].fill(32);
        b.intro_bpm = 150.;
        b.intro_beats = (0..=16).map(|i| Beat { at_ms: 400 * i, sure: true, downbeat: i % 4 == 0 }).collect();
        b.head.as_mut().unwrap().bass_percent.fill(75);
        let next = check_switch(&m, &a, &b, room, true).unwrap();
        assert_eq!(next.kind, TransitionKind::MixRampFade);
        assert_eq!(next.out_start_ms + 6_400, a.stop_ms);
        assert_eq!(next.in_start_ms, 0);
        assert!(next.out_start_ms + next.out_fade_end_ms > a.stop_ms);
        assert!(next.reverb.is_none() && next.in_low_pass.unwrap().end_ms <= next.duration_ms);
        let blends = |a: &TrackAnalysis, b: &TrackAnalysis, room| closing_phrase(&m, &Records::new(a, b, true).unwrap(), room).is_some();
        room.max_len = 6_000;
        assert!(!blends(&a, &b, room));
        room.max_len = 10_000;
        b.vocal_start_ms = 3_000;
        b.vocal_end_ms = 5_000;
        assert!(!blends(&a, &b, room));
        b.vocal_end_ms = 0;
        a.tail.as_mut().unwrap().bass_percent.fill(65);
        assert!(!blends(&a, &b, room));
    }

    #[test]
    fn reflections_do_not_hide_a_sudden_loud_entrance() {
        let (mut m, mut a, mut b, room) = dry_switch();
        m.out_fade_start_ms = 1_750;
        m.out_fade_end_ms = 2_020;
        m.bass_swap = None;
        m.reverb = Some(Reverb {
            send: Window { start_ms: 0, end_ms: 2_020 }, decay_s: 6.0, wet_db: 0.0, low_cut_hz: 250.0,
            freeze_ms: 0, fill_break: false, phrase_db: None, landing_db: None,
        });
        let old = a.tail.as_mut().unwrap();
        old.levels.fill(44);
        old.mids.fill(52);
        old.highs.fill(70);
        let r = Records::new(&a, &b, true).unwrap();
        let next = check_switch(&m, &a, &b, room, true).expect("a sustained ten dB step");
        let before = r.attack(&m, m.in_delay_ms, false).unwrap();
        let after = r.attack(&next, m.in_delay_ms, false).unwrap();
        assert!(after.0 < before.0 - 4.0 && after.2 >= before.2 - 0.5);
        let ride = next.fader_ride.unwrap();
        assert!(ride.db < -5.0 && (ride.window.end_ms - ride.window.start_ms) as f32 >= -600.0 * ride.db);
        assert!(ride.approach.is_none() && !ride.outgoing);
        assert_eq!(next.reverb, m.reverb);
        assert_eq!((next.in_start_ms, next.in_delay_ms), (m.in_start_ms, m.in_delay_ms));
        assert_eq!(next.out_fade_end_ms, m.out_fade_end_ms);
        let new = b.head.as_mut().unwrap();
        new.levels[51..].fill(44);
        new.mids[51..].fill(52);
        new.highs[51..].fill(70);
        assert!(check_switch(&m, &a, &b, room, true).is_none(), "keep an isolated accent");
    }

    #[test]
    fn a_quick_switch_waits_for_the_singers_release_in_a_recorded_fade() {
        let (mut m, mut a, b, mut room) = dry_switch();
        m.out_fade_start_ms = 1_750;
        m.out_fade_end_ms = 2_125;
        m.bass_swap = None;
        m.reverb = Some(Reverb {
            send: Window { start_ms: 0, end_ms: 2_125 }, decay_s: 6.0, wet_db: 0.0, low_cut_hz: 250.0,
            freeze_ms: 0, fill_break: false, phrase_db: None, landing_db: None,
        });
        a.vocal_end_ms = a.silence_end_ms;
        let edge = a.tail.as_mut().unwrap();
        let hit = ((m.out_start_ms + m.in_fade_end_ms) / STEP) as usize;
        let voice = VOICE * Edge::LEVELS;
        edge.parts[voice + hit - 4..voice + hit + 5].fill(32);
        edge.levels[hit - 4..].fill(34);
        edge.mids[hit - 4..].fill(42);
        edge.highs[hit - 4..].fill(60);
        let next = finish_word(&m, &a, &b, room, false).unwrap();
        assert_eq!(next.out_start_ms, m.out_start_ms + 1_500);
        assert_eq!(next.in_start_ms, m.in_start_ms);
        assert_eq!(next.duration_ms, m.duration_ms);
        assert_eq!(next.reverb.unwrap().send.end_ms, next.out_fade_end_ms);
        assert!(next.fader_ride.unwrap().db < 0.0);
        room.out_dur = m.out_start_ms + m.duration_ms;
        assert!(finish_word(&m, &a, &b, room, false).is_none());
        room.out_dur = a.duration_ms;
        a.tail.as_mut().unwrap().parts[voice + hit..voice + hit + 25].fill(32);
        assert!(finish_word(&m, &a, &b, room, false).is_none());
        let mut b = b;
        b.vocal_start_ms = 15_000;
        let next = finish_word(&m, &a, &b, room, false).unwrap();
        assert_eq!(next.out_start_ms, m.out_start_ms + 500);
        assert_eq!(next.out_fade_start_ms, m.in_fade_end_ms);
        b.head.as_mut().unwrap().parts[voice + 50] = 28;
        assert!(finish_word(&m, &a, &b, room, false).is_none());
        b.head.as_mut().unwrap().parts = vec![160; 4 * 51];
        assert!(finish_word(&m, &a, &b, room, false).is_none());
    }

    #[test]
    fn bring_a_quiet_pickup_to_the_recorded_stop_within_the_overlap_limit() {
        let (mut m, mut a, mut b, mut room) = dry_switch();
        let stop = 2_400;
        a.silence_end_ms = m.out_start_ms + stop;
        let edge = a.tail.as_mut().unwrap();
        let silent = (a.silence_end_ms / STEP) as usize;
        for band in [&mut edge.levels, &mut edge.mids, &mut edge.highs] { band[silent..].fill(200); }
        m.in_fade_end_ms = 3_600;
        b.vocal_start_ms = 20_000;
        let edge = b.head.as_mut().unwrap();
        for band in [&mut edge.levels, &mut edge.mids, &mut edge.highs] {
            for x in band.iter_mut() { *x += 16; }
        }
        let next = catch_stop(&m, &a, &b, room, false).unwrap();
        assert_eq!((next.out_start_ms, next.in_start_ms), (m.out_start_ms, m.in_start_ms));
        assert!(next.in_fade_end_ms <= stop && next.in_delay_ms < m.in_delay_ms);
        assert!(next.fader_ride.is_some_and(|r| r.db > 0.0 && !r.outgoing));
        room.max_len = m.duration_ms - m.in_delay_ms;
        assert!(catch_stop(&m, &a, &b, room, false).is_none_or(|p| p.in_delay_ms == m.in_delay_ms));
        room.max_len = 10_000;
        a.vocal_end_ms = a.silence_end_ms;
        assert!(catch_stop(&m, &a, &b, room, false).is_none_or(|p| p.in_delay_ms == m.in_delay_ms));
        b.head = None;
        assert!(catch_stop(&m, &a, &b, room, false).is_none());
    }

    #[test]
    fn a_pause_before_the_last_line_is_not_the_end_of_the_song() {
        let (m, mut a, mut b, room) = dry_switch();
        let voice = VOICE * Edge::LEVELS;
        a.vocal_end_ms = 47_000;
        let check = |a: &TrackAnalysis, b: &TrackAnalysis, room| {
            pickup::finish(&m, &Records::new(a, b, true)?, room)
        };
        assert!(check(&a, &b, room).is_none());
        a.tail.as_mut().unwrap().parts[voice + 211..voice + 221].fill(32);
        // An isolated leak in a sax solo is not a closing phrase.
        a.tail.as_mut().unwrap().parts[voice + 232] = 38;
        assert!(check(&a, &b, room).is_none());
        let mut fade = a.clone();
        fade.tail.as_mut().unwrap().levels[235..].fill(90);
        assert!(check(&fade, &b, room).is_none());
        a.tail.as_mut().unwrap().parts[voice + 222..voice + 235].fill(32);
        let next = check_switch(&m, &a, &b, room, true).unwrap();
        assert_eq!(next.out_start_ms + next.in_delay_ms, a.vocal_end_ms);
        assert_eq!(next.in_start_ms, m.in_start_ms);
        assert_eq!(next.bass_swap, m.bass_swap);
        assert!(check(&a, &b, Room { out_dur: 53_000, ..room }).is_none());
        a.tail.as_mut().unwrap().parts[voice + 236] = 30;
        assert!(check(&a, &b, room).is_none());
        a.tail.as_mut().unwrap().parts[voice + 236] = 48;
        b.head.as_mut().unwrap().parts[voice + 50..voice + 55].fill(30);
        let spaced = check(&a, &b, room).unwrap();
        assert_eq!(spaced.out_start_ms + spaced.in_delay_ms, a.vocal_end_ms + 600);
        a.tail.as_mut().unwrap().parts.clear();
        assert!(check(&a, &b, room).is_none());
    }

    #[test]
    fn a_masked_first_line_can_follow_the_final_crash_on_the_same_grid() {
        let (mut m, mut a, mut b) = pair();
        m.out_start_ms = 30_000;
        m.bend = Some(crate::types::Bend { start_ms: 1_000, end_ms: 15_000 });
        m.tempo_ratio = 0.96;
        a.exit_ms = 42_000;
        a.outro_stability = 0.95;
        let n = Edge::LEVELS;
        let tail = a.tail.as_mut().unwrap();
        tail.parts[ear::BAND * n..ear::BAND * n + 210].fill(30);
        tail.levels[210..].fill(70);
        tail.mids[210..].fill(74);
        tail.highs[210..].fill(80);
        b.vocal_start_ms = 400;
        b.vocal_end_ms = 20_000;
        b.head.as_mut().unwrap().parts[VOICE * n + 2..VOICE * n + 25].fill(30);
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 20_000, slows: None, loose: false, line: None, over: None };
        let resolve = |a: &TrackAnalysis, b: &TrackAnalysis, room| verse::resolve(&m, a, b, room, true);
        let next = resolve(&a, &b, room).unwrap();
        assert_eq!(next.out_start_ms, a.exit_ms);
        assert_eq!(next.in_start_ms, m.in_start_ms);
        assert_eq!(next.bend, m.bend);
        assert_eq!(next.out_start_ms + next.duration_ms, a.silence_end_ms);
        assert!(next.in_fade_end_ms <= 500);
        assert!(resolve(&a, &b, Room { out_dur: 56_000, ..room }).is_none());
        for part in [ear::DRUMS, VOICE] {
            a.tail.as_mut().unwrap().parts[part * n + 240] = 30;
            assert!(resolve(&a, &b, room).is_none());
            a.tail.as_mut().unwrap().parts[part * n + 240] = 160;
        }
        a.exit_ms += 600;
        assert!(resolve(&a, &b, room).is_none());
        a.exit_ms -= 600;
        b.head.as_mut().unwrap().parts.clear();
        assert!(resolve(&a, &b, room).is_none());
    }

    #[test]
    fn only_a_clear_groove_can_carry_a_quieter_exchange() {
        let clean = ear::Heard { drive: 0.9, moment: 3.0, ..Default::default() };
        let score = |h| handoff_score(0.1, -5.0, h);
        assert!(score(clean).is_some_and(|s| s > 1.2));
        for problem in [
            ear::Heard { drive: 0.4, ..clean },
            ear::Heard { blend_s: 2.0, ..clean },
            ear::Heard { dip_db: -6.0, ..clean },
            ear::Heard { falls_db: 3.0, ..clean },
            ear::Heard { lull_s: 2.0, ..clean },
            ear::Heard { cut_s: 0.2, ..clean },
            ear::Heard { voices_s: 0.2, ..clean },
        ] {
            assert_eq!(score(problem), None);
            assert!(handoff_score(0.1, 0.0, problem).is_none_or(|s| s <= 0.9));
        }
    }

    #[test]
    fn swapping_pulses_uses_drum_density_and_articulation_without_a_grid() {
        let a = core::array::from_fn(|i| (i % 2) as f32);
        let b = core::array::from_fn(|i| 1.0 - a[i]);
        assert_eq!(pulse_distance(a, b), Some(0.0), "the two pulses need not be in phase");
        assert!(pulse_distance(a, [0.5; 30]).unwrap() > 0.25, "all the drum attacks disappear");
        assert_eq!(pulse_distance([0.0; 30], [0.05; 30]), None);
        let (m, mut old, mut new, _) = dry_switch();
        let n = Edge::LEVELS;
        for track in [old.tail.as_mut().unwrap(), new.head.as_mut().unwrap()] {
            track.parts[ear::DRUMS * n..(ear::DRUMS + 1) * n].fill(32);
            track.parts[ear::BAND * n..(ear::BAND + 1) * n].fill(35);
            track.parts[ear::BASS * n..(ear::BASS + 1) * n].fill(35);
        }
        let score = |a: &TrackAnalysis, b: &TrackAnalysis| unaligned(&m, a, b, false);
        assert!(score(&old, &new).is_some_and(|s| (0.65..=0.9).contains(&s)));
        new.head.as_mut().unwrap().parts[..n].fill(160);
        assert!(score(&old, &new).is_none());
        new.head.as_mut().unwrap().parts[..n].fill(32);
        old.tail.as_mut().unwrap().parts[VOICE * n..].fill(24);
        new.head.as_mut().unwrap().parts[VOICE * n..].fill(24);
        assert!(score(&old, &new).is_none(), "two competing lines");
        old.tail.as_mut().unwrap().parts.clear();
        assert!(score(&old, &new).is_none());
    }

    #[test]
    fn a_fading_last_note_has_room_before_a_vocal_answer() {
        let (m, mut a, mut b, room) = dry_switch();
        let voice = VOICE * Edge::LEVELS;
        a.vocal_end_ms = 56_000;
        a.tail.as_mut().unwrap().parts[voice + 206..voice + 212].fill(32);
        let answer = |a: &TrackAnalysis, b: &TrackAnalysis, room| pickup::answer(&m, &Records::new(a, b, true)?, room);
        assert!(answer(&a, &b, room).is_none(), "instrumental pickup");
        b.head.as_mut().unwrap().parts[voice + 50..voice + 56].fill(30);
        let next = check_switch(&m, &a, &b, room, true).unwrap();
        assert_eq!(next.out_start_ms, m.out_start_ms + 800);
        assert_eq!(next.in_start_ms, m.in_start_ms);
        assert_eq!(next.bass_swap, m.bass_swap);
        assert!(answer(&a, &b, Room { out_dur: 48_400, ..room }).is_none());
        a.tail.as_mut().unwrap().parts[voice + 227..voice + 230].fill(32);
        assert!(answer(&a, &b, room).is_none(), "another phrase follows");
    }

    #[test]
    fn a_fill_leads_into_the_same_hit_without_a_second_line_or_beat() {
        let (m, mut a, mut b, room) = dry_switch();
        let n = Edge::LEVELS;
        let fill = |a: &TrackAnalysis, b: &TrackAnalysis, r| pickup::fill(&m, &Records::new(a, b, true)?, r);
        assert!(fill(&a, &b, room).is_none(), "old band still loud");
        a.tail.as_mut().unwrap().levels.fill(36);
        let next = check_switch(&m, &a, &b, room, true).unwrap();
        assert_eq!(next.in_start_ms, m.in_start_ms - 1_800);
        assert_eq!(next.in_start_ms - next.in_delay_ms, m.in_start_ms - m.in_delay_ms);
        assert_eq!(next.in_fade_start_ms, next.in_delay_ms);
        assert_eq!(next.in_fade_end_ms, m.in_fade_end_ms);
        assert_eq!(next.bass_swap, m.bass_swap);
        assert_eq!(next.out_start_ms, m.out_start_ms);
        assert!(fill(&a, &b, Room { max_len: 7_000, ..room }).is_none());
        let mut sung = a.clone();
        sung.vocal_end_ms = 42_200;
        sung.tail.as_mut().unwrap().parts[VOICE * n + 196..VOICE * n + 211].fill(32);
        assert_eq!(fill(&sung, &b, room).unwrap().out_start_ms, m.out_start_ms, "no reliable pulse");
        sung.outro_bpm_confidence = 0.9;
        sung.outro_stability = 0.9;
        let delayed = fill(&sung, &b, room).unwrap();
        assert!(delayed.out_start_ms + delayed.in_delay_ms >= sung.vocal_end_ms);
        assert_eq!(delayed.out_start_ms - m.out_start_ms, 5 * 500, "preserve the outgoing beat");
        assert_eq!(delayed.in_start_ms, next.in_start_ms);
        sung.outro_beats.push(crate::types::Beat { at_ms: 44_430, downbeat: true, sure: true });
        assert_eq!(fill(&sung, &b, room).unwrap().out_start_ms + m.in_delay_ms, 44_430);
        let parts = &mut b.head.as_mut().unwrap().parts;
        parts[VOICE * n + 47] = 30;
        assert!(fill(&a, &b, room).is_none());
        b.head.as_mut().unwrap().parts[VOICE * n + 47] = 160;
        b.head.as_mut().unwrap().parts[ear::DRUMS * n + 47] = 30;
        a.tail.as_mut().unwrap().parts[ear::DRUMS * n + 207] = 30;
        assert!(fill(&a, &b, room).is_none());
        a.tail.as_mut().unwrap().parts.clear();
        assert!(fill(&a, &b, room).is_none());
    }

    #[test]
    fn a_downbeat_inside_a_sung_pickup_keeps_the_whole_word() {
        let (m, mut a, mut b, room) = dry_switch();
        b.vocal_start_ms = 9_640;
        b.vocal_end_ms = 32_000;
        let voice = VOICE * Edge::LEVELS;
        b.head.as_mut().unwrap().parts[voice + 46..voice + 60].fill(32);
        let next = check_switch(&m, &a, &b, room, true).expect("the singer starts before the downbeat");
        assert_eq!(next.in_start_ms - next.in_delay_ms, m.in_start_ms - m.in_delay_ms);
        assert!(next.in_start_ms + next.in_fade_end_ms - next.in_delay_ms <= 9_200);
        assert_eq!(next.bass_swap, m.bass_swap);
        assert_eq!(next.out_start_ms, m.out_start_ms);
        assert!(check_switch(&m, &a, &b, Room { max_len: 6_100, ..room }, true).is_none());
        let mut clash = a.clone();
        clash.tail.as_mut().unwrap().parts[voice + 205..voice + 211].fill(30);
        assert!(check_switch(&m, &clash, &b, room, true).is_none());
        a.vocal_end_ms = 42_100;
        assert!(check_switch(&m, &a, &b, room, true).is_none());
        a.vocal_end_ms = 0;
        b.head.as_mut().unwrap().parts[voice..voice + 46].fill(32);
        assert!(check_switch(&m, &a, &b, room, true).is_none(), "no clean beginning before the cue");
    }

    #[test]
    fn a_quiet_pickup_can_hide_a_loud_entrance_after_the_fade() {
        let (mut m, mut a, mut b, room) = dry_switch();
        m.in_start_ms = 8_000;
        let tail = a.tail.as_mut().unwrap();
        tail.levels.fill(44);
        tail.mids.fill(52);
        tail.highs.fill(70);
        let head = b.head.as_mut().unwrap();
        for band in [&mut head.levels, &mut head.mids, &mut head.highs] {
            band[40..45].fill(100);
        }
        let next = check_switch(&m, &a, &b, room, true).unwrap();
        let hit = m.in_delay_ms + 1_000;
        let swap = next.bass_swap.unwrap();
        assert_eq!(swap.at_ms + swap.len_ms, hit);
        assert_eq!(next.in_start_ms, m.in_start_ms);
        assert_eq!(next.out_fade_end_ms, m.out_fade_end_ms);
        let ride = next.fader_ride.unwrap();
        assert_eq!(ride.window.start_ms, hit);
        assert!((-6.0..0.0).contains(&ride.db));
        assert!(deck_gains(&next)(hit as f64).1 < deck_gains(&m)(hit as f64).1);
        assert_eq!(deck_gains(&next)(7_000.0), deck_gains(&m)(7_000.0));
        let head = b.head.as_mut().unwrap();
        for band in [&mut head.levels, &mut head.mids, &mut head.highs] {
            band[46..].fill(100);
        }
        assert!(check_switch(&m, &a, &b, room, true).is_none(), "isolated kick");
        b.head.as_mut().unwrap().levels.truncate(45);
        assert!(check_switch(&m, &a, &b, room, true).is_none());
    }

    #[test]
    fn ease_a_sustained_level_jump_without_flattening_an_isolated_kick() {
        let (mut m, mut a, b) = pair();
        m.kind = TransitionKind::ReverbWash;
        m.in_start_ms = 8_000;
        m.in_delay_ms = 1_500;
        m.in_fade_start_ms = 1_500;
        m.in_fade_end_ms = 1_520;
        m.out_fade_start_ms = 1_400;
        m.out_fade_end_ms = 4_000;
        m.duration_ms = 4_000;
        m.bass_swap = Some(BassSwap { at_ms: 1_400, len_ms: 100, cut_hz: 180.0 });
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 20_000, slows: None, loose: false, line: None, over: None };
        let mut kick = b.clone();
        let head = kick.head.as_mut().unwrap();
        head.levels[40] = 4;
        head.mids[40] = 8;
        assert!(check_switch(&m, &a, &kick, room, true).is_none());
        let tail = a.tail.as_mut().unwrap();
        tail.levels.fill(44);
        tail.mids.fill(52);
        tail.highs.fill(70);
        let next = check_switch(&m, &a, &b, room, true).unwrap();
        assert_eq!(next.bass_swap, m.bass_swap);
        assert!(next.fader_ride.unwrap().db < 0.0);
        assert_eq!(next.in_start_ms - next.in_delay_ms, m.in_start_ms - m.in_delay_ms);
        assert_eq!(next.out_fade_end_ms, m.out_fade_end_ms);
        assert!(deck_gains(&next)(1_700.0).1 < deck_gains(&m)(1_700.0).1);
    }

    #[test]
    fn overlap_natural_fades_instead_of_slamming_in_the_opening_band() {
        let (mut m, mut a, mut b) = pair();
        m.kind = TransitionKind::ReverbWash;
        m.out_start_ms = 48_000;
        m.in_start_ms = 18_000;
        m.in_delay_ms = 1_500;
        m.in_fade_start_ms = 1_500;
        m.in_fade_end_ms = 1_520;
        m.out_fade_start_ms = 1_500;
        m.out_fade_end_ms = 3_000;
        m.duration_ms = 3_500;
        m.bass_swap.as_mut().unwrap().at_ms = 1_500;
        for (edge, start, rising) in [(a.tail.as_mut().unwrap(), 220, false), (b.head.as_mut().unwrap(), 40, true)] {
            for i in start..Edge::LEVELS {
                let fade = (i - start).min(50) as u8;
                let down = if rising { 50 - fade } else { fade };
                edge.levels[i] += down;
                edge.mids[i] += down;
                edge.highs[i] += down;
            }
        }
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 20_000, slows: None, loose: false, line: None, over: None };
        let p = check_switch(&m, &a, &b, room, true).unwrap();
        assert!(p.in_start_ms < m.in_start_ms && p.in_fade_end_ms > 3_000);
        assert!(p.out_start_ms + p.out_fade_end_ms >= m.out_start_ms + m.out_fade_end_ms);
        let short = check_switch(&m, &a, &b, Room { max_len: 4_000, ..room }, true).unwrap();
        assert_eq!(short.out_start_ms, m.out_start_ms);
        assert!(short.duration_ms <= 4_000 && short.fader_ride.is_some());
    }
}
