//! Compose backwards from a landing. A bar on the incoming deck sets
//! the period. The outgoing deck supplies a phrase that can carry it,
//! even if it takes a different number of beats to fill that bar.

mod groove;

use super::{BASS_CUT_HZ, Room, bridge::Levels, blank, ear, loudness_trim, low_pass, moves};
use crate::automix::end_meter;
use crate::types::{AutoMixSettings, BassSwap, Beat, Edge, OutLoop, Sweep, TrackAnalysis, TransitionKind, TransitionPlan};

/// Timing tolerance for measured attacks, including the last repetition.
/// We do not change either deck's speed to rescue a drifting loop.
const TOLERANCE: u64 = 35;

/// A cheap nomination for shuffle, even when neither fixed grid
/// extends to the junction. The full planner still has to verify the
/// accents, singers, loudness and the cost of the new entry.
#[derive(Clone, Debug, Default)]
pub(in crate::automix) struct Cues {
    drum_ending: bool,
    pad: Option<i64>,
    periods: [Option<i64>; 2],
    pickup: Option<(usize, i64)>,
}

impl Cues {
    pub(in crate::automix) fn of(a: &TrackAnalysis) -> Self {
        if !(-60.0..0.0).contains(&a.lufs) || !super::sound(a) { return Self::default(); }
        let limit = (a.duration_ms / 3).min(60_000);
        let pad = Pad::find(a, limit, a.duration_ms).map(|p| p.hit - p.cue);
        let pickup = Entrance::find(a, limit, a.duration_ms).map(|e| (e.bars as usize / 2 - 1, e.hit - e.cue));
        let drum_ending = a.gap_ms <= 0 && a.outro_bars.iter().rev().take(3).any(moves::kick);
        let periods = [3, 6].map(|count| {
            if a.gap_ms > 0 || a.tail.as_ref()?.waveform.is_empty() || end_meter(a, a.outro_beats_per_bar) != 4 { return None; }
            a.outro_beats.windows(count + 1).rev().find_map(|beats| {
                let (start, end) = (beats[0].at_ms, beats[count].at_ms);
                let period = end - start;
                (beats[0].downbeat && beats.iter().all(|beat| beat.sure) && start >= a.vocal_end_ms
                    && (0..=period / 2).contains(&(a.silence_end_ms - end))).then_some(period)
            })
        });
        Self { drum_ending, pad, periods, pickup }
    }

    pub(in crate::automix) fn leads_to(&self, next: &Self, s: &AutoMixSettings) -> bool {
        let limit = (s.max_transition_s * 1000.0) as i64;
        if self.drum_ending && s.previous != Some(TransitionKind::BeatlessBlend)
            && next.pad.is_some_and(|span| span <= limit) { return true; }
        s.previous != Some(TransitionKind::LoopRamp) && next.pickup.is_some_and(|(i, span)|
            self.periods[i].is_some_and(|period| (2 * period).abs_diff(span) <= TOLERANCE && period + span <= limit))
    }
}

struct Entrance {
    cue: i64,
    hit: i64,
    bars: i64,
}

impl Entrance {
    fn bar(&self) -> i64 { (self.hit - self.cue) / self.bars }

    /// Beats of the opening under one round of the old deck's loop.
    fn pulses(&self) -> i64 { 2 * self.bars }

    /// The new record establishes its groove after a lighter opening.
    /// Keep the first phrase intact, including a sung or instrumental pickup.
    fn find(b: &TrackAnalysis, limit: i64, duration: i64) -> Option<Self> {
        let start = b.intro_beats.iter().position(|x| x.downbeat && x.at_ms >= 0)?;
        let beats = &b.intro_beats[start..];
        let cue = beats[0].at_ms;
        if cue > super::MAX_SKIP_MS || cue.abs_diff(b.silence_start_ms) > 200 { return None; }
        for bars in [2, 4] {
            let count = bars * 4;
            let hit = beats.get(count)?.at_ms;
            let span = hit - cue;
            if span > limit || !(1_000..=4_000).contains(&(span / bars as i64))
                || hit + 2 * span / bars as i64 > duration { continue; }
            let Some([before, first, after]) = b.intro_bars.windows(3).find(|w| w[1].start_ms.abs_diff(hit) <= 100) else { continue };
            if !moves::kick(first) || !moves::kick(after) || first.low_db - before.low_db < 6.0
                || first.change < 0.4 && b.drop_ms.abs_diff(hit) > 100 { continue; }
            let entrance = Self { cue, hit, bars: bars as i64 };
            let bar = entrance.bar();
            if (first.start_ms - before.start_ms).abs_diff(bar) > 100 || (after.start_ms - first.start_ms).abs_diff(bar) > 100
                || !beats[..=count].iter().enumerate().all(|(i, x)| x.sure && x.downbeat == (i % 4 == 0)
                    && x.at_ms.abs_diff(cue + i as i64 * bar / 4) <= TOLERANCE) { continue; }
            if b.vocals.iter().any(|v| v.start_ms < hit) || super::sings_before(b, hit as f64)
                || !instrumental(b, false, 0, hit) { return None; }
            return Some(entrance);
        }
        None
    }
}

fn instrumental(song: &TrackAnalysis, tail: bool, from: i64, until: i64) -> bool {
    let edge = if tail { &song.tail } else { &song.head };
    (from..until).step_by(Edge::LEVEL_MS as usize).all(|t|
        moves::sings_over(song, edge.as_ref(), tail, t as f64, moves::LEAD_UNDER_DB) == Some(false))
}

struct Loop {
    cue: i64,
    period: i64,
    beats: usize,
}

impl Loop {
    fn capture(a: &TrackAnalysis, b: &TrackAnalysis, beats: &[Beat], entrance: &Entrance, room: Room) -> Option<Self> {
        let cue = beats.first()?.at_ms;
        let end = beats.last()?.at_ms;
        let period = end - cue;
        let count = beats.len() - 1;
        let pulses = entrance.pulses();
        let target = entrance.hit - entrance.cue;
        if !beats[0].downbeat || cue < a.silence_start_ms.max(0) || end > room.out_dur
            || (2 * period).abs_diff(target) > TOLERANCE
            || !moves::unsung(a, &a.outro_bars, cue as f64, 1, period as f64)
            || !beats.iter().enumerate().all(|(i, x)| x.sure && x.downbeat == (i % 4 == 0)
                && x.at_ms.abs_diff(cue + i as i64 * period / count as i64) <= TOLERANCE) { return None; }
        // Never loop away a returning refrain, a fill or a hidden track.
        let remaining = a.silence_end_ms - end;
        if !(0..=period / 2).contains(&remaining) || a.last_drop_ms > cue || a.gap_ms > 0
            || a.vocal_end_ms > cue || a.vocals.iter().any(|v| v.end_ms > cue)
            || !instrumental(a, true, cue, a.silence_end_ms) { return None; }
        let edge = a.tail.as_ref()?;
        if edge.waveform.len() != edge.levels.len() * Edge::WAVE_PER_LEVEL { return None; }
        let from = (a.duration_ms - edge.waveform.len() as i64 * Edge::WAVE_MS).max(0);
        let drums = Levels::ending(a, edge.part(ear::DRUMS));
        let band = Levels::ending(a, edge.part(ear::BAND));
        // A looped lead is much more conspicuous than a looped beat.
        for t in (cue..a.silence_end_ms).step_by(Edge::LEVEL_MS as usize) {
            if band.db(t, 1)? > a.lufs - 12.0 || t >= end && drums.db(t, 1)? > a.lufs - 8.0 { return None; }
        }
        if drums.db(cue, period / Edge::LEVEL_MS)? < a.lufs - 12.0 { return None; }
        // For a three-beat loop the inner attacks are off the old grid.
        // Require the new pulse in the recording itself and reject a
        // competing bass attack on either of the displaced old beats.
        for i in 0..pulses {
            if !groove::accent(edge, cue - from + i * period / pulses)? { return None; }
        }
        if count as i64 != pulses {
            // Regrouping three beats means nothing in an assumed meter.
            let meter = if a.outro_beats_per_bar == 0 { a.beats_per_bar } else { a.outro_beats_per_bar };
            if meter != 4 || !groove::regroups(edge, from, beats, pulses)? { return None; }
            // Four accents can hide a second, incompatible subdivision.
            // A distinct intervening attack must fall on the new beat
            // or on an attack of the new part. Quantization permits
            // one 20 ms bin either side.
            let first = usize::try_from((cue - from) / Edge::WAVE_MS).ok()?;
            let slice = edge.waveform.get(first..first + (period / Edge::WAVE_MS) as usize)?;
            for (i, pair) in slice.windows(2).enumerate() {
                let (prior, here) = (pair[0] >> 3, pair[1] >> 3);
                if here < 10 || here < prior + 3 { continue; }
                // The middle of its step, on the clock of the loop. The
                // cue itself can fall anywhere in the first step.
                let offset = (first + i + 1) as i64 * Edge::WAVE_MS + Edge::WAVE_MS / 2 - (cue - from);
                let phase = (offset * pulses) % period;
                if phase.min(period - phase) <= Edge::WAVE_MS * pulses { continue; }
                // A triplet on the old loop will flam against straight
                // sixteenths. Whatever the feel, hear it in BOTH passes
                // of the new part.
                let head = b.head.as_ref()?;
                if !groove::accent(head, entrance.cue + offset)?
                    || !groove::accent(head, entrance.cue + period + offset)? { return None; }
            }
            for (i, beat) in beats[..count].iter().enumerate() {
                if i % 3 == 0 { continue; }
                let at = usize::try_from((beat.at_ms - from).div_euclid(Edge::WAVE_MS)).ok()?;
                if edge.waveform.get(at.checked_sub(1)?..at + 2)?.iter().any(|v| v >> 3 >= 12 && v & 7 >= 4) {
                    return None;
                }
            }
        }
        let slice = Self { cue, period, beats: count };
        groove::locks(&slice, beats, edge, from, b, entrance).then_some(slice)
    }

    fn perform(&self, entrance: &Entrance, trim: f32, reveal: i64) -> TransitionPlan {
        let span = entrance.hit - entrance.cue;
        let beat = entrance.bar() / 4;
        let pivot = self.beats as i64 != entrance.pulses();
        // Establish the new grouping on the old deck alone. When the
        // new record enters, both bass lines are out of the way.
        let delay = if pivot { self.period } else { 0 };
        let hit = delay + span;
        let mut p = blank(TransitionKind::LoopRamp, self.cue, entrance.cue, hit,
            format!("looping {} beats under {}, revealing the pickup {} beats before the change", self.beats, entrance.pulses(), (span - reveal) / beat));
        p.in_gain_db = trim;
        p.out_loop = Some(OutLoop { at_ms: 0, ms: self.period, rounds: None });
        if pivot {
            p.high_pass = Some(Sweep { start_ms: 0, end_ms: delay, from_hz: 24.0, to_hz: 250.0 });
        }
        p.in_delay_ms = delay;
        p.in_fade_start_ms = delay;
        p.in_fade_end_ms = delay + reveal;
        p.in_low_pass = Some(Sweep { start_ms: delay, end_ms: delay + reveal, from_hz: 850.0, to_hz: 18_000.0 });
        p.out_fade_start_ms = hit - beat;
        p.low_pass = Some(low_pass(delay + reveal, hit, 1_200.0));
        p.bass_swap = Some(BassSwap { at_ms: hit - beat / 2, len_ms: beat / 2, cut_hz: BASS_CUT_HZ });
        p.takeover_ms = Some(hit);
        p
    }
}

pub(super) fn compose(a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings, mut offer: impl FnMut(TransitionPlan)) {
    if !s.beat_match || !s.bass_swap || !(-60.0..0.0).contains(&a.lufs) || !(-60.0..0.0).contains(&b.lufs) { return; }
    if s.previous != Some(TransitionKind::BeatlessBlend) {
        if let Some(pad) = Pad::find(b, room.max_len, room.in_dur) { pad.cross(a, b, room, s, &mut offer); }
    }
    if s.previous == Some(TransitionKind::LoopRamp)
        || end_meter(a, a.outro_beats_per_bar) != 4 || end_meter(b, b.intro_beats_per_bar) != 4
        || a.outro_beats.len() < 4 || b.intro_beats.len() < 9
        || a.tail.as_ref().is_none_or(|edge| edge.waveform.is_empty()) { return; }
    let Some(entrance) = Entrance::find(b, room.max_len, room.in_dur) else { return };
    for group in [3, 4] {
        let count = group * entrance.bars as usize / 2;
        let Some(slice) = a.outro_beats.windows(count + 1).rev().find_map(|beats| Loop::capture(a, b, beats, &entrance, room)) else { continue };
        let trim = loudness_trim(Some(a), Some(b), s);
        let hit = entrance.hit - entrance.cue;
        for reveal in [hit / 2, hit - entrance.bar() / 2] {
            let p = slice.perform(&entrance, trim, reveal);
            if p.duration_ms <= room.max_len { offer(p); }
        }
    }
}

/// A stretch with audible harmony and no running drums. The first
/// *confirmed* new groove sets the deadline, never a projected beat
/// inside the pad. Neither side needs a tempo estimate for the blend.
struct Pad {
    cue: i64,
    hit: i64,
    beat: i64,
}

impl Pad {
    fn find(b: &TrackAnalysis, limit: i64, duration: i64) -> Option<Self> {
        let cue = b.silence_start_ms;
        if !(0..=super::MAX_SKIP_MS).contains(&cue) { return None; }
        let bars = &b.intro_bars;
        let i = bars.iter().position(moves::kick)?;
        let first = &bars[i];
        let next = bars.get(i + 1)?;
        let hit = b.intro_beats.iter().find(|beat| beat.sure && beat.downbeat && beat.at_ms.abs_diff(first.start_ms) <= 100)?.at_ms;
        let meter = i64::from(end_meter(b, b.intro_beats_per_bar));
        let beat = (next.start_ms - first.start_ms) / meter;
        if i == 0 || !moves::kick(next) || !(250..=1_000).contains(&beat)
            || !(2_500..=limit).contains(&(hit - cue)) || hit + 2 * meter * beat > duration
            || !bars[..=i].windows(2).all(|w| w[0].voice < 0.1
                && (w[0].pulse <= 0.3 || !groove::beats(b, w[0].start_ms, w[1].start_ms.min(hit - Edge::LEVEL_MS))))
            || b.vocals.iter().any(|line| line.start_ms < hit) || super::sings_before(b, hit as f64) { return None; }
        let head = b.head.as_ref()?;
        let drums = Levels::starting(head.part(ear::DRUMS));
        let pad = Levels::starting(head.part(ear::BAND));
        // Ignore the block straddling the downbeat. The last second
        // must be carried by a real part, not just missing beat labels.
        let end = hit - Edge::LEVEL_MS;
        if !instrumental(b, false, cue, end) || drums.db(hit, 4)? < b.lufs - 12.0
            || (cue..end).step_by(Edge::LEVEL_MS as usize).any(|t|
                drums.db(t, 1).is_none_or(|db| db > b.lufs - 14.0))
            || (end - 1_000..end).step_by(Edge::LEVEL_MS as usize).any(|t|
                pad.db(t, 1).is_none_or(|db| db < b.lufs - 12.0)) { return None; }
        Some(Self { cue, hit, beat })
    }

    fn cross(&self, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings, offer: &mut impl FnMut(TransitionPlan)) {
        let hit = self.hit - self.cue;
        let end = a.silence_end_ms.min(room.out_dur);
        if a.gap_ms > 0 || end <= 0 || !a.outro_bars.iter().rev().take(3).any(moves::kick) { return; }
        // Try two lengths of exposed harmony. The whole outro plays in
        // either case. Let the listener lose the old pulse before the
        // first new kick without creating a silent gap.
        for space in [self.beat, 2 * self.beat] {
            let release = hit - space;
            let start = end - release;
            let fade = release - (release / 2).min(2 * self.beat);
            if start < a.silence_start_ms.max(0) || fade < 500 || release < 1_500
                || a.vocal_end_ms > start + fade || a.vocals.iter().any(|v| v.end_ms > start + fade)
                || !instrumental(a, true, start + fade, end) { continue; }
            let mut p = blank(TransitionKind::BeatlessBlend, start, self.cue, hit,
                format!("leaving {space} ms of the opening pad alone before the new pulse"));
            p.in_gain_db = loudness_trim(Some(a), Some(b), s);
            p.in_fade_end_ms = fade;
            p.out_fade_start_ms = fade;
            p.out_fade_end_ms = release;
            p.high_pass = Some(Sweep { start_ms: fade, end_ms: release, from_hz: 24.0, to_hz: 500.0 });
            p.takeover_ms = Some(release);
            offer(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{BarProfile, MixStyle, VocalSpan};
    use crate::transitions::{Parting, plans};

    pub(super) const DURATION: i64 = 120_000;
    pub(super) const PERIOD: i64 = 1_395;
    const HIT: i64 = 2 * PERIOD;

    fn edge() -> Edge {
        let n = Edge::LEVELS;
        let mut parts = vec![120; 4 * n];
        parts[..2 * n].fill(32);
        Edge {
            levels: vec![28; n], bass_percent: vec![30; n], parts,
            mids: vec![34; n], highs: vec![40; n], ..Edge::default()
        }
    }

    pub(super) fn pair() -> (TrackAnalysis, TrackAnalysis, AutoMixSettings) {
        let record = TrackAnalysis {
            duration_ms: DURATION, silence_end_ms: DURATION, mixramp_end_ms: DURATION,
            lufs: -12.0, beats_per_bar: 4, ..TrackAnalysis::default()
        };
        let full = BarProfile { pulse: 0.9, ..BarProfile::default() };
        let mut tail = edge();
        tail.waveform = vec![15 << 3; Edge::LEVELS * Edge::WAVE_PER_LEVEL];
        for i in 0..4 {
            let at = (60_000 - PERIOD + i * PERIOD / 4) / Edge::WAVE_MS;
            tail.waveform[at as usize] = 23 << 3;
        }
        let a = TrackAnalysis {
            tail: Some(tail), outro_bpm: 129.0, bpm: 129.0,
            outro_beats: (0..=3).map(|i| Beat { at_ms: DURATION - PERIOD + i * PERIOD / 3, sure: true, downbeat: i == 0 }).collect(),
            outro_bars: vec![BarProfile { start_ms: DURATION - PERIOD, ..full }],
            ..record.clone()
        };
        let b = TrackAnalysis {
            head: Some(edge()), drop_ms: HIT, bpm: 172.0, intro_bpm: 172.0,
            intro_beats: (0..=16).map(|i| Beat { at_ms: i * PERIOD / 4, sure: true, downbeat: i % 4 == 0 }).collect(),
            intro_bars: (0..=4).map(|i| BarProfile { start_ms: i * PERIOD, low_db: if i < 2 { -10.0 } else { 0.0 }, ..full }).collect(),
            ..record
        };
        let s = AutoMixSettings { style: MixStyle::Dj, max_tempo_change_pct: MixStyle::Dj.tempo_pct(), ..Default::default() };
        (a, b, s)
    }

    pub(super) fn options(a: &TrackAnalysis, b: &TrackAnalysis, s: &AutoMixSettings) -> Vec<TransitionPlan> {
        let mut result = Vec::new();
        compose(a, b, Room::new(Some(a), Some(b), DURATION, DURATION, s), s, |p| result.push(p));
        result
    }

    #[test]
    fn loop_reinterprets_three_beats_as_four_with_both_decks_at_native_speed() {
        let (a, b, s) = pair();
        let proposals = options(&a, &b, &s);
        assert_eq!(proposals.len(), 2);
        assert!(!proposals[0].sounds_same(&proposals[1]));
        for p in proposals {
            assert_eq!(p.out_held_ms(), PERIOD as f64);
            assert_eq!(p.out_heard_ms(PERIOD as f64), 0.0);
            assert_eq!(p.in_delay_ms, PERIOD);
            assert_eq!(p.in_sample_ms(p.duration_ms as f64), HIT as f64);
            assert_eq!(p.in_ratio_at(HIT as f64), 1.0);
            assert_eq!(p.out_ratio_at(HIT as f64), 1.0);
            assert_eq!(p.out_fade_end_ms, PERIOD + HIT);
            assert_eq!(p.takeover_ms, Some(PERIOD + HIT));
        }
        let (p, _) = plans(Some(&a), Some(&b), DURATION, DURATION, &s, Parting::Refused);
        assert_eq!(p.kind, TransitionKind::LoopRamp, "{p:?}");
        assert_eq!(p.out_loop.unwrap().ms, PERIOD);
        let trial = super::super::assess(&a, &b, DURATION, DURATION, &s);
        assert!(trial.musical_fit.is_some_and(f64::is_finite));
        assert_eq!(trial.playback.unwrap().kind, p.kind);
        let again = AutoMixSettings { previous: Some(p.kind), ..s.clone() };
        let (next, _) = plans(Some(&a), Some(&b), DURATION, DURATION, &again, Parting::Ready);
        assert_ne!(next.kind, p.kind);
    }

    #[test]
    fn ratio_is_insufficient_without_audible_accents_or_a_safe_loop() {
        let (a, b, s) = pair();
        let mut changed = a.clone();
        changed.tail.as_mut().unwrap().waveform.fill(16 << 3);
        assert!(options(&changed, &b, &s).is_empty());
        changed.tail.as_mut().unwrap().waveform.clear();
        assert!(options(&changed, &b, &s).is_empty());
        let mut changed = a.clone();
        let old_kick = (60_000 - PERIOD + PERIOD / 3) / Edge::WAVE_MS;
        changed.tail.as_mut().unwrap().waveform[old_kick as usize] = (22 << 3) | 7;
        assert!(options(&changed, &b, &s).is_empty());
        let mut changed = b.clone();
        changed.intro_beats[5].at_ms += 90;
        assert!(options(&a, &changed, &s).is_empty());
        changed = b.clone();
        changed.vocals.push(VocalSpan { start_ms: 100, end_ms: 720 });
        assert!(options(&a, &changed, &s).is_empty());
        assert!(options(&a, &b, &AutoMixSettings { max_transition_s: 2.5, ..s.clone() }).is_empty());
        assert!(options(&a, &b, &AutoMixSettings { previous: Some(TransitionKind::LoopRamp), ..s }).is_empty());
    }

    #[test]
    fn a_pad_carries_a_change_of_tempo_only_while_something_is_playing() {
        let (mut a, mut b, s) = pair();
        a.outro_beats.clear();
        a.bpm = 95.0;
        a.outro_bpm = 95.0;
        for bar in &mut b.intro_bars[..2] { bar.pulse = 0.0; }
        let head = b.head.as_mut().unwrap();
        head.parts[..13].fill(120);
        head.parts[2 * Edge::LEVELS..3 * Edge::LEVELS].fill(32);
        let proposals = options(&a, &b, &s);
        assert_eq!(proposals.len(), 2);
        for p in proposals {
            assert_eq!(p.kind, TransitionKind::BeatlessBlend);
            assert!(p.out_fade_end_ms < HIT);
            assert_eq!(p.out_start_ms + p.out_fade_end_ms, DURATION);
            assert_eq!(p.in_sample_ms(HIT as f64), HIT as f64);
        }
        let (p, _) = plans(Some(&a), Some(&b), DURATION, DURATION, &s, Parting::Open);
        assert_eq!(p.kind, TransitionKind::BeatlessBlend, "{p:?}");
        assert!(super::super::assess(&a, &b, DURATION, DURATION, &s).musical_fit.is_some_and(f64::is_finite));
        b.head.as_mut().unwrap().parts[2 * Edge::LEVELS..3 * Edge::LEVELS].fill(120);
        assert!(options(&a, &b, &s).is_empty());
    }

    /// A real opening read as pulsing in five of its eight bars, with
    /// no sure beat and at most one attack in any of them.
    #[test]
    fn a_shimmer_in_the_pad_is_not_a_beat() {
        let (mut a, mut b, s) = pair();
        a.outro_beats.clear();
        for beat in b.intro_beats.iter_mut().filter(|beat| beat.at_ms < HIT) { beat.sure = false; }
        let head = b.head.as_mut().unwrap();
        head.parts[..13].fill(120);
        head.parts[2 * Edge::LEVELS..3 * Edge::LEVELS].fill(32);
        assert!(options(&a, &b, &s).is_empty(), "without an envelope the bars' word stands");
        b.head.as_mut().unwrap().waveform = vec![18 << 3; 100];
        assert!(options(&a, &b, &s).is_empty(), "the envelope has to reach the kick");
        b.head.as_mut().unwrap().waveform = vec![18 << 3; Edge::LEVELS * Edge::WAVE_PER_LEVEL];
        assert!(b.intro_bars[..2].iter().all(|bar| bar.pulse > 0.3));
        assert_eq!(options(&a, &b, &s).len(), 2);
        let with = |attacks: &[usize]| {
            let mut b = b.clone();
            for &t in attacks { b.head.as_mut().unwrap().waveform[t] = 23 << 3; }
            options(&a, &b, &s).len()
        };
        assert_eq!(with(&[90]), 2, "a lone accent");
        assert_eq!(with(&[20]), 0, "the first note already is one");
        assert_eq!(with(&[(HIT / Edge::WAVE_MS) as usize - 1]), 2, "the kick itself, a step early");
        assert_eq!(with(&[90, 107]), 0, "a plucked part keeps time without drums");
        let mut counted = b.clone();
        counted.intro_beats[2].sure = true;
        assert!(options(&a, &counted, &s).is_empty());
        b.head.as_mut().unwrap().parts[5] = 32;
        assert!(options(&a, &b, &s).is_empty());
    }

    #[test]
    fn pivot_checks_the_subdivision_on_each_pass() {
        let (mut a, mut b, s) = pair();
        let start = ((60_000 - PERIOD) / Edge::WAVE_MS) as usize;
        let wave = &mut a.tail.as_mut().unwrap().waveform;
        wave[start + 6] = 23 << 3;
        assert!(options(&a, &b, &s).is_empty());
        b.head.as_mut().unwrap().waveform = vec![15 << 3; Edge::LEVELS * Edge::WAVE_PER_LEVEL];
        b.head.as_mut().unwrap().waveform[6] = 23 << 3;
        assert!(options(&a, &b, &s).is_empty());
        b.head.as_mut().unwrap().waveform[(PERIOD / Edge::WAVE_MS) as usize + 6] = 23 << 3;
        assert!(!options(&a, &b, &s).is_empty());
        a.tail.as_mut().unwrap().waveform[start + 9] = 23 << 3;
        assert!(options(&a, &b, &s).is_empty());
    }

    #[test]
    fn shuffle_auditions_a_pivot_outside_the_tempo_shortlist() {
        use crate::automix::flow::{Ends, Waiting, next_in_run};
        let (mut a, b, s) = pair();
        // Leave the measured beats, but no BPM for the older texture
        // shortlist. Only the changing pulse can nominate this song.
        a.outro_bpm = 0.0;
        let end = Ends::of(&a);
        let opening = Ends::of(&b);
        let normal = Ends::of(&TrackAnalysis::default());
        let mut near = [&normal, &normal, &opening].map(|song| Waiting { ends: Some(song), free: true, passed: 0 });
        let choose = |near: &[Waiting], s: &AutoMixSettings| {
            let tried = std::cell::RefCell::new(Vec::new());
            let winner = next_in_run(&end, near, s, None, |i| {
                tried.borrow_mut().push(i);
                if i == 2 { super::super::assess(&a, &b, DURATION, DURATION, s).score() } else { Some(0.1) }
            }, |_, _, _| None, |_, _| false);
            (winner, tried.into_inner())
        };
        let (winner, tried) = choose(&near, &s);
        assert!(tried.contains(&2), "{tried:?}");
        assert_eq!(winner, 2, "{:?}", super::super::assess(&a, &b, DURATION, DURATION, &s).score());
        let repeated = AutoMixSettings { previous: Some(TransitionKind::LoopRamp), ..s.clone() };
        assert!(!choose(&near, &repeated).1.contains(&2));
        near[2].free = false;
        assert!(!choose(&near, &s).1.contains(&2));
    }
}
