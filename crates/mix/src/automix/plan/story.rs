//! Judge where the music is going on both sides of a candidate.
//! A repeated phrase can be left alone or played through. Starting
//! halfway through it or losing its ending costs more.
use super::{bridge, ear, moves};
use crate::automix::{mixer, structure};
use crate::types::{BandMove, BarProfile, Beat, DeckEq, TrackAnalysis, TransitionPlan, Window};

mod sections;

/// How far the nearest measured downbeat is from `at`, ms.
fn attack(beats: &[Beat], at: i64, reach: u64) -> Option<i64> {
    beats.iter().filter(|b| b.sure && b.downbeat).map(|b| b.at_ms - at).min_by_key(|d| d.abs()).filter(|d| d.unsigned_abs() <= reach)
}

/// The incoming fader at a wall time in ms, 1 fully open, with any ride. The loudness glide is left out: it turns both decks
/// by one gap, however much of that it can carry, so it neither opens nor closes this one.
pub(super) fn incoming_fader(p: &TransitionPlan) -> impl Fn(f64) -> f64 + '_ {
    let gains = mixer::fader_gains(p, 0.0, 0.0);
    move |t| gains(t).1
}

const PICKUP_COST: f64 = 1.5;

/// Two attacks further apart than this are heard as two.
pub(super) const TOGETHER_MS: u64 = 35;

#[derive(Clone, Copy)]
struct Build {
    from: i64,
    hit: i64,
    arrival: Option<i64>,
}

impl Build {
    fn find(b: &TrackAnalysis) -> Option<Self> {
        if b.drop_ms <= 0 { return None; }
        let [start, last, first, next] = b.intro_bars.windows(4).find(|bars| bars[2].start_ms.abs_diff(b.drop_ms) <= 120)? else { return None };
        let hit = first.start_ms;
        let bar = hit - last.start_ms;
        // A pad before a kick can be an intentional tempo reset.
        // Leave it to the pad and phrase exchanges at native speed.
        if moves::beatless(start) && moves::beatless(last) { return None; }
        if !(1_000..=4_000).contains(&bar) || (next.start_ms - hit).abs_diff(bar) > 100
            || (last.start_ms - start.start_ms).abs_diff(bar) > 100
            || !moves::kick(first) || !moves::kick(next) || start.level_db.min(last.level_db) < -16.0
            || first.low_db.min(next.low_db) - start.low_db.max(last.low_db) < 6.0 { return None; }
        let downbeat = hit + attack(&b.intro_beats, hit, 80)?;
        let arrival = super::arrival::arrives(b, b.drop_ms).then_some(downbeat);
        Some(Self { from: start.start_ms, hit, arrival })
    }

    fn missed(self, p: &TransitionPlan) -> f64 {
        // A fade over an intact pickup is intentional. Only count
        // source time lost to a late cue or a fully closed fader.
        let heard = p.in_start_ms as f64 + p.in_sample_ms(p.in_heard_ms() as f64);
        ((heard - self.from as f64) / (self.hit - self.from) as f64).clamp(0.0, 1.0)
    }
}

fn inside(bars: &[BarProfile], at: f64) -> bool {
    bars.windows(4).any(|p| {
        if !p[0].reprise { return false; }
        let bar = p[1].start_ms - p[0].start_ms;
        (1_000..=4_000).contains(&bar) && p.windows(2).all(|w| (w[1].start_ms - w[0].start_ms).abs_diff(bar) <= 100)
            && at > p[0].start_ms as f64 + 0.25 * bar as f64 && at < p[3].start_ms as f64 + 0.75 * bar as f64
    })
}

/// Whether trading the middles in `mid` cuts either song's returning
/// phrase. The old song loses its middle from the start of the
/// exchange. The new one has it back only at the end.
pub(super) fn splits(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, mid: Window) -> bool {
    inside(&a.outro_bars, p.out_start_ms as f64 + p.out_heard_ms(mid.start_ms as f64))
        || inside(&b.intro_bars, p.in_start_ms as f64 + p.in_sample_ms(mid.end_ms as f64))
}

/// Bar `i` is as long as the bars beside it. A missing bar line or a
/// change to half or double time makes its downbeats a guess.
fn even(bars: &[BarProfile], i: usize) -> bool {
    let len = |i: usize| Some(bars.get(i + 1)?.start_ms - bars.get(i)?.start_ms);
    let Some(bar) = len(i) else { return false };
    (1_000..=4_000).contains(&bar) && [i.checked_sub(1), Some(i + 1)].into_iter().flatten().filter_map(len).all(|other| other.abs_diff(bar) <= 100)
}

pub(super) struct Story<'a> {
    closing: &'a [BarProfile],
    opening: &'a [BarProfile],
    build: Option<Build>,
    sections: sections::Sections,
}

impl<'a> Story<'a> {
    pub(super) fn of(a: &'a TrackAnalysis, b: &'a TrackAnalysis) -> Self {
        let phrases = |bars: &'a [BarProfile]| if bars.iter().any(|bar| bar.reprise) { bars } else { &[] };
        Self { closing: phrases(&a.outro_bars), opening: phrases(&b.intro_bars), build: Build::find(b), sections: sections::Sections::of(a, b) }
    }

    pub(super) fn loss(&self, p: &TransitionPlan) -> f64 {
        self.broken(p) + self.build.map_or(0.0, |build| PICKUP_COST * build.missed(p)) + self.sections.loss(p)
    }

    /// Polishing can close the deck over a sustained attack. The window
    /// already pays for the part of the pickup lost to its cue and fade.
    pub(super) fn hidden_pickup(&self, window: &TransitionPlan, played: &TransitionPlan) -> f64 {
        let Some(build) = self.build else { return 0.0 };
        let Some(hit) = build.arrival else { return 0.0 };
        if played.in_loop.is_some() || played.out_loop.is_some() || played.roll.is_some()
            || played.in_heard_ms() <= window.in_heard_ms() || hit < played.in_start_ms { return 0.0; }
        let lost = build.missed(played) - build.missed(window);
        if lost <= 0.0 { return 0.0; }
        let at = played.wall_of_in_song((hit - played.in_start_ms) as f64).max(played.in_delay_ms as f64);
        if at >= played.duration_ms as f64 || incoming_fader(played)(at) >= mixer::SWAP_HEARD { return 0.0; }
        PICKUP_COST * lost
    }

    /// The two bars before a measured attack that `p` skips or plays with the fader still closed: from where, and to the attack.
    pub(super) fn missing(&self, p: &TransitionPlan) -> Option<(i64, i64)> {
        let build = self.build?;
        let hit = build.arrival?;
        if p.in_loop.is_some() || p.out_loop.is_some() || p.roll.is_some() { return None; }
        if hit >= p.in_start_ms {
            let at = p.wall_of_in_song((hit - p.in_start_ms) as f64).max(p.in_delay_ms as f64);
            if at >= p.duration_ms as f64 || incoming_fader(p)(at) >= mixer::SWAP_HEARD { return None; }
        }
        Some((build.from, hit))
    }

    pub(super) fn broken(&self, p: &TransitionPlan) -> f64 {
        let mut cost = 0.0;
        if !self.closing.is_empty() {
            let at = p.out_start_ms as f64 + p.out_heard_ms(p.out_heard_until_ms());
            if inside(self.closing, at) { cost += 2.0; }
        }
        if !self.opening.is_empty() && inside(self.opening, p.in_start_ms as f64 + p.in_sample_ms(p.in_heard_ms() as f64)) {
            cost += 2.0;
        }
        cost
    }

    /// Keep the drummer and pickup running, but ease the old bass
    /// out over the last beat of a measured two-bar breakdown.
    pub(super) fn breath(&self, p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> Option<TransitionPlan> {
        let build = self.build?;
        let swap = p.bass_swap?;
        if !p.kind.beat_matched() || p.roll.is_some() || p.high_pass.is_some() || p.in_high_pass.is_some()
            || p.in_loop.is_some() || p.out_loop.is_some() || p.held_back.is_some()
            || p.out_eq.and_then(|eq| eq.low).is_some() || p.in_eq.and_then(|eq| eq.low).is_some()
            || build.missed(p) > 0.25 { return None; }
        let hit = swap.at_ms + swap.len_ms;
        let at = p.in_start_ms as f64 + p.in_sample_ms(hit as f64);
        let meter = crate::automix::end_meter(b, b.intro_beats_per_bar);
        let source_beat = (build.hit - build.from) as f64 / (2 * meter) as f64;
        let beat = hit - p.wall_of_in_song(at - source_beat - p.in_start_ms as f64).round() as i64;
        if (at - build.hit as f64).abs() > 80.0 || !(300..=850).contains(&beat)
            || swap.len_ms * 2 > beat || hit - beat < p.in_heard_ms() { return None; }
        let old = p.out_start_ms as f64 + p.out_heard_ms((hit - beat) as f64);
        if !moves::kick(moves::bar_at(&a.outro_bars, old)?) { return None; }
        let bass = bridge::Levels::starting(b.head.as_ref()?.part(ear::BASS));
        if bass.db(build.hit, 3)? - bass.db(build.hit - 600, 3)? < 6.0 { return None; }
        let mut mix = p.clone();
        mix.bass_swap = Some(crate::types::BassSwap { at_ms: hit - beat, len_ms: beat, ..swap });
        mix.takeover_ms = bridge::takeover(&mix, a, b).or(p.takeover_ms);
        mix.reason += ", bass clears for the downbeat";
        Some(mix)
    }
}

/// A major dominant or dominant seventh can lead up a fourth into
/// either tonic. The incoming bar has to state the key itself.
fn resolves(old: u8, new: u8, b: &TrackAnalysis) -> bool {
    if !matches!(old, 1..=12 | 25..=36) || !(1..=24).contains(&new) || b.key_confidence < 0.4 { return false; }
    let root = (new - 1) % 12;
    (old - 1 + 5) % 12 == root && b.key == structure::camelot(root as usize, new > 12)
}

fn cadence(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> Option<i64> {
    if !p.keep_pitch || p.in_key.is_some() || p.roll.is_some() || p.out_loop.is_some() || p.in_loop.is_some()
        || p.brake.is_some() || p.echo.is_some() || p.reverb.is_some() || p.held_back.is_some() || !p.kind.beat_matched() { return None; }
    let swap = p.bass_swap?;
    let hit = swap.at_ms + swap.len_ms;
    let x = mixer::deck_source_ms(p, false, hit as f64)?.round() as i64;
    let y = mixer::deck_source_ms(p, true, hit as f64)?.round() as i64;
    let i = a.outro_bars.iter().position(|bar| bar.start_ms.abs_diff(x) <= 80)?.checked_sub(1)?;
    let j = b.intro_bars.iter().position(|bar| bar.start_ms.abs_diff(y) <= 80)?;
    let (old, new) = (&a.outro_bars[i], &b.intro_bars[j]);
    if !resolves(old.chord, new.chord, b) || old.voice > 0.1 || new.voice > 0.1
        || !even(&a.outro_bars, i) || !even(&b.intro_bars, j)
        || attack(&a.outro_beats, x, 80)?.abs_diff(attack(&b.intro_beats, y, 80)?) > TOGETHER_MS { return None; }
    let (tail, head) = (a.tail.as_ref()?, b.head.as_ref()?);
    if !((tail.tuning - head.tuning).abs() <= 0.2
        && bridge::Levels::ending(a, tail.part(ear::BAND)).db(x - 600, 3)? >= a.lufs - 12.0
        && bridge::Levels::starting(head.part(ear::BAND)).db(y, 3)? >= b.lufs - 12.0) { return None; }
    Some(hit)
}

/// A downbeat on either side can be a better harmonic answer. Moving
/// the bass requires two running grooves and no competing drop or sweep.
/// Keep the deck clocks, vocal timing and both phrase lengths intact.
fn nearby(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, mut offer: impl FnMut(i64)) {
    let Some(swap) = p.bass_swap else { return };
    let hit = swap.at_ms + swap.len_ms;
    let at = p.in_start_ms + p.in_sample_ms(hit as f64).round() as i64;
    let Some(i) = b.intro_bars.iter().position(|v| v.start_ms.abs_diff(at) <= 80) else { return };
    if p.high_pass.is_some() || p.noise.is_some() || b.intro_bars[i].reprise
        || b.drop_ms > 0 && b.drop_ms.abs_diff(at) <= 120 { return; }
    for j in [i.checked_sub(1), i.checked_add(1)].into_iter().flatten() {
        let Some(next) = b.intro_bars.get(j) else { continue };
        if !(1..=24).contains(&next.chord) || !(1_000..=4_000).contains(&next.start_ms.abs_diff(at)) { continue; }
        let target = p.wall_of_in_song((next.start_ms - p.in_start_ms) as f64).round() as i64;
        if target <= p.in_heard_ms() || target >= p.out_fade_end_ms
            || p.low_pass.is_some_and(|s| s.start_ms < target) { continue; }
        let y = p.in_start_ms + p.in_sample_ms(target as f64).round() as i64;
        let x = p.out_start_ms + p.out_heard_ms(target as f64).round() as i64;
        let (Some(dx), Some(dy)) = (attack(&a.outro_beats, x, TOGETHER_MS), attack(&b.intro_beats, y, TOGETHER_MS)) else { continue };
        if dx.abs_diff(dy) > TOGETHER_MS { continue; }
        // The entire bar switching owners must have a pulse on both decks.
        let mid = (hit + target) as f64 / 2.0;
        let old = p.out_start_ms as f64 + p.out_heard_ms(mid);
        let new = p.in_start_ms as f64 + p.in_sample_ms(mid);
        if moves::bar_at(&a.outro_bars, old).is_some_and(moves::kick)
            && moves::bar_at(&b.intro_bars, new).is_some_and(moves::kick) { offer(target); }
    }
}

/// Keep the old midrange intact until the last syllable finishes and
/// fully restore the new one before the first pickup. Each deck can
/// still sing on its own side of the exchange.
pub(super) fn exchanges(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, open: Window, mut offer: impl FnMut(TransitionPlan)) {
    let Some(swap) = p.bass_swap else { return };
    if !p.keep_pitch || p.in_key.is_some() || b.key_confidence < 0.4 || !b.intro_bars.iter().any(|bar| bar.chord != 0)
        || p.high_pass.is_some_and(|s| s.to_hz > 300.0) { return; }
    let original = swap.at_ms + swap.len_ms;
    let mut propose = |hit: i64| {
        let y = p.in_start_ms + p.in_sample_ms(hit as f64).round() as i64;
        let Some(bars) = b.intro_bars.windows(2).find(|bars| bars[0].start_ms.abs_diff(y) <= 80) else { return };
        let meter = crate::automix::end_meter(b, b.intro_beats_per_bar);
        let source = (bars[1].start_ms - bars[0].start_ms) as f64 / meter as f64;
        let beat = p.wall_of_in_song((y - p.in_start_ms) as f64 + source).round() as i64 - hit;
        if !(250..=1_000).contains(&beat) || hit - open.start_ms < beat || open.end_ms - hit < beat
            || p.low_pass.is_some_and(|s| s.start_ms < hit) { return; }
        let mut plan = p.clone();
        // Moving a long crossfade one bar earlier could leave the
        // dominant without its root for most of the outgoing bar.
        let len_ms = if hit == original { swap.len_ms } else { swap.len_ms.min(beat) };
        plan.bass_swap = Some(crate::types::BassSwap { at_ms: hit - len_ms, len_ms, ..swap });
        let mid = BandMove { window: Window { start_ms: hit - beat / 4, end_ms: hit }, db: -15.0 };
        if splits(&plan, a, b, mid.window) { return; }
        let eq = DeckEq { mid: Some(mid), ..Default::default() };
        plan.in_eq = Some(eq);
        plan.out_eq = Some(eq);
        if resolution(&plan, a, b) > 0.0 {
            plan.takeover_ms = bridge::takeover(&plan, a, b).or(p.takeover_ms);
            plan.reason += if hit < original { ", dominant resolves one bar earlier" }
                else if hit > original { ", dominant resolves one bar later" }
                else { ", dominant resolves on the downbeat" };
            offer(plan);
        }
    };
    propose(original);
    nearby(p, a, b, propose);
}

/// Require the intended part to lead in the recording as well as on
/// the knobs. A quiet chord can still be buried under a loud riff.
pub(super) fn resolution(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> f64 {
    let Some(hit) = cadence(p, a, b) else { return 0.0 };
    let (Some(tail), Some(head)) = (&a.tail, &b.head) else { return 0.0 };
    let left = bridge::Levels::ending(a, tail.part(ear::BAND));
    let right = bridge::Levels::starting(head.part(ear::BAND));
    let faders = ear::faders(p, 1.0);
    for (time, owner) in [(hit - 200, 0), (hit + 200, 1)] {
        let t = time as f64;
        let x = p.out_start_ms + p.out_heard_ms(t).round() as i64;
        let y = p.in_start_ms + p.in_sample_ms(t).round() as i64;
        let (Some(l), Some(r)) = (left.db(x - 100, 1), right.db(y - 100, 1)) else { return 0.0 };
        let [old, new] = faders(t);
        let gain = |v: f64| 20.0 * v.max(1e-6).log10();
        let db = [f64::from(l - a.lufs) + gain(old[1]), f64::from(r - b.lufs) + gain(new[1])];
        if db[owner] < -16.0 || db[owner] - db[1 - owner] < 9.0 { return 0.0; }
    }
    0.8
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{BassSwap, Edge, TransitionKind, VocalSpan};
    use super::super::{blank, voicing};

    fn fixture() -> (TrackAnalysis, TrackAnalysis, TransitionPlan) {
        let n = Edge::LEVELS;
        let mut parts = vec![32; 4 * n];
        parts[ear::VOICE * n..].fill(120);
        let edge = Edge { levels: vec![28; n], bass_percent: vec![30; n], mids: vec![34; n], highs: vec![40; n], parts, ..Default::default() };
        let bars = |start: i64, chord| (0..6_i64).map(|i| BarProfile { start_ms: start + 2_000 * i, chord, pulse: 1.0, ..Default::default() }).collect();
        let beat = |at_ms| vec![Beat { at_ms, downbeat: true, sure: true }];
        let song = TrackAnalysis { duration_ms: 120_000, bpm: 120.0, lufs: -12.0, beats_per_bar: 4, ..Default::default() };
        let a = TrackAnalysis { tail: Some(edge.clone()), outro_bars: bars(108_000, 32), outro_beats: beat(114_000), ..song.clone() };
        let b = TrackAnalysis { head: Some(edge), intro_bars: bars(0, 1), intro_beats: beat(6_000), key: structure::camelot(0, false), key_confidence: 0.8, ..song };
        let mut p = blank(TransitionKind::BeatMatched, 108_000, 0, 12_000, String::new());
        p.bass_swap = Some(BassSwap { at_ms: 5_900, len_ms: 100, cut_hz: 180.0 });
        (a, b, p)
    }

    #[test]
    fn tonic_must_be_present_audible_and_on_both_downbeats() {
        let (mut a, mut b, mut p) = fixture();
        let offers = |p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis| {
            let mut offered = false;
            voicing::variations(p, a, b, |v| {
                if v.in_eq.unwrap().high.is_some() { return; }
                assert_eq!(v.in_eq.unwrap().mid.unwrap().window.end_ms, 6_000);
                assert!(resolution(&v, a, b) > 0.0);
                assert_eq!(v.bass_swap, p.bass_swap);
                offered = true;
            });
            offered
        };
        assert_eq!(resolution(&p, &a, &b), 0.0);
        assert!(offers(&p, &a, &b));
        assert!(resolves(8, 1, &b));
        assert!(!resolves(20, 1, &b));
        assert!(!resolves(6, 1, &b));
        assert!(!resolves(32, 13, &b));
        b.key = structure::camelot(0, true);
        b.intro_bars[3].chord = 13;
        assert!(offers(&p, &a, &b));
        b.intro_beats[0].sure = false;
        assert!(!offers(&p, &a, &b));
        b.intro_beats[0].sure = true;
        p.keep_pitch = false;
        assert!(!offers(&p, &a, &b));
        p.keep_pitch = true;
        p.in_delay_ms = 250;
        assert!(!offers(&p, &a, &b));
        p.in_delay_ms = 0;
        b.key_confidence = 0.2;
        assert!(!offers(&p, &a, &b));
        b.key_confidence = 0.8;
        a.vocals.push(VocalSpan { start_ms: 111_000, end_ms: 113_920 });
        assert!(!offers(&p, &a, &b));
        a.vocals.clear();
        a.tail.as_mut().unwrap().parts[ear::BAND * Edge::LEVELS..].fill(120);
        assert!(!offers(&p, &a, &b));
    }

    #[test]
    fn search_one_bar_either_side_without_moving_the_sources_or_a_drop() {
        for target in [4_000, 8_000] {
            let (mut a, mut b, mut p) = fixture();
            p.bass_swap = Some(BassSwap { at_ms: 4_000, len_ms: 2_000, cut_hz: 180.0 });
            a.outro_beats[0].at_ms = p.out_start_ms + target;
            b.intro_beats[0].at_ms = target;
            b.intro_bars[3].chord = 0;
            a.vocals.push(VocalSpan { start_ms: 108_000, end_ms: 111_000 });
            b.vocals.push(VocalSpan { start_ms: 9_000, end_ms: 11_000 });
            let offers = |a: &TrackAnalysis, b: &TrackAnalysis| {
                let mut hits = Vec::new();
                voicing::variations(&p, a, b, |v| {
                    if v.in_eq.unwrap().high.is_some() { return; }
                    assert_eq!((v.out_start_ms, v.in_start_ms, v.duration_ms), (p.out_start_ms, p.in_start_ms, p.duration_ms));
                    let swap = v.bass_swap.unwrap();
                    assert_eq!(swap.len_ms, 500);
                    assert_eq!(v.in_eq.unwrap().mid.unwrap().window.end_ms, target);
                    hits.push(swap.at_ms + swap.len_ms);
                });
                hits
            };
            assert_eq!(offers(&a, &b), [target]);
            b.drop_ms = 6_000;
            assert!(offers(&a, &b).is_empty());
            b.drop_ms = 0;
            b.intro_bars[3].reprise = true;
            assert!(offers(&a, &b).is_empty());
            b.intro_bars[3].reprise = false;
            a.outro_beats[0].at_ms += 30;
            b.intro_beats[0].at_ms -= 30;
            assert!(offers(&a, &b).is_empty(), "the two measured attacks are 60 ms apart");
            a.outro_beats[0].at_ms -= 30;
            b.intro_beats[0].at_ms += 30;
            b.vocals[0].start_ms = target - 40;
            assert!(offers(&a, &b).is_empty(), "do not bury a pickup");
        }
    }

    #[test]
    fn a_loud_old_riff_can_still_cover_a_new_chord_after_eq() {
        let (mut a, mut b, p) = fixture();
        let n = Edge::LEVELS;
        let mut candidate = None;
        voicing::variations(&p, &a, &b, |v| if v.in_eq.unwrap().high.is_none() { candidate = Some(v) });
        let mix = candidate.unwrap();
        a.tail.as_mut().unwrap().parts[ear::BAND * n..ear::VOICE * n].fill(12);
        b.head.as_mut().unwrap().parts[ear::BAND * n..ear::VOICE * n].fill(46);
        assert!(cadence(&mix, &a, &b).is_some());
        assert_eq!(resolution(&mix, &a, &b), 0.0);
    }

    #[test]
    fn the_second_window_keeps_the_pickup_charge_when_its_ear_score_is_replaced() {
        use super::super::{Room, beat_matched, end_lines, last_line::tests::{Pair, dj}, second};
        let (mut a, mut b) = Pair { thin: 0, band: 30, sung: 0, stops: false, last_drop_ms: 0, rest: 1, drop: 4, voice: 10, bpm: 120.0 }.songs();
        let beats = |from: i64| (0..128).map(|i| Beat { at_ms: from + 500 * i, downbeat: i % 4 == 0, sure: true }).collect();
        a.outro_beats = beats(176_000);
        b.intro_beats = beats(0);
        b.intro_end_ms = 4_000;
        // The voice in the pickup competes with the old singer. Polishing
        // delays the incoming fade until after the downbeat at eight seconds.
        let voice = ear::VOICE * Edge::LEVELS;
        b.head.as_mut().unwrap().parts[voice + 10..voice + 40].fill(32);
        let mut s = dj();
        s.part_singers = true;
        let mut room = Room::new(Some(&a), Some(&b), a.duration_ms, b.duration_ms, &s);
        room.loose = true;
        let other = |b| beat_matched(&a, b, room, &s, None, false, true).unwrap().second.into_iter().max_by(|x, y| x.worth.total_cmp(&y.worth)).unwrap();
        let mut m = other(&b);
        let story = Story::of(&a, &b);
        assert_eq!(story.loss(&m.plan), 0.0);
        let mut control = b.clone();
        control.intro_bars[3].low_db = -7.99; // Same buildup, just below the sustained arrival threshold.
        let c = other(&control);
        assert_eq!(c.plan, m.plan);
        assert!(m.ear.is_some() && m.ear == c.ear);
        end_lines(&mut m.plan, &a, &b, room, &s);
        let played = m.finished(&a, &b, room, &s);
        assert_eq!(story.loss(&played), 1.5);
        assert!((c.worth - m.worth - 1.5).abs() < 1e-9);
        // Replacing both ear costs by the same finished score still
        // leaves the control ahead by more than the selection margin.
        assert!(second::gains((m.found(true), 0.0), (c.found(true), 0.0)));
    }

    #[test]
    fn only_charge_the_rest_of_a_pickup_hidden_by_the_finished_fade() {
        use crate::types::{InLoop, OutLoop, Roll};
        let (a, mut b, mut window) = fixture();
        b.drop_ms = 6_000;
        for bar in &mut b.intro_bars[1..3] { bar.low_db = -12.0; bar.level_db = -6.0; }
        window.in_fade_end_ms = 2_000;
        let played = TransitionPlan { in_fade_start_ms: 7_000, in_fade_end_ms: 9_000, ..window.clone() };
        let half = TransitionPlan { in_fade_start_ms: 4_000, in_fade_end_ms: 5_000, ..window.clone() };
        let story = Story::of(&a, &b);
        assert_eq!(story.hidden_pickup(&window, &played), 1.5);
        assert_eq!(story.loss(&half), 0.75);
        assert_eq!(story.hidden_pickup(&half, &played), 0.75);
        assert_eq!(story.hidden_pickup(&played, &played), 0.0);
        assert_eq!(story.hidden_pickup(&window, &half), 0.0, "the attack is clear");
        for p in [
            TransitionPlan { in_loop: Some(InLoop { ms: 2_000, repeats: 1 }), ..played.clone() },
            TransitionPlan { out_loop: Some(OutLoop { at_ms: 0, ms: 2_000, rounds: None }), ..played.clone() },
            TransitionPlan { roll: Some(Roll { start_ms: 4_000, end_ms: 6_000, beat_ms: 500.0, incoming: true, solo_finish: false }), ..played.clone() },
        ] { assert_eq!(story.hidden_pickup(&window, &p), 0.0); }
        b.intro_bars[2].level_db = -1.0;
        let weak = Story::of(&a, &b);
        assert!(weak.build.is_some());
        assert_eq!(weak.hidden_pickup(&window, &played), 0.0);
    }

    #[test]
    fn a_loudness_glide_neither_plays_nor_hides_an_attack() {
        use crate::types::FaderRide;
        let (a, mut b, mut window) = fixture();
        b.drop_ms = 6_000;
        for bar in &mut b.intro_bars[1..3] { bar.low_db = -12.0; bar.level_db = -6.0; }
        window.in_fade_end_ms = 2_000;
        let story = Story::of(&a, &b);
        // The widest gap a glide carries, either way.
        for in_gain_db in [-9.0, 0.0, 9.0] {
            // Just off its stop on the attack, then just heard, then held down again by a ride.
            let closed = TransitionPlan { in_gain_db, in_fade_start_ms: 5_900, in_fade_end_ms: 7_900, ..window.clone() };
            let heard = TransitionPlan { in_fade_start_ms: 5_800, in_fade_end_ms: 7_800, ..closed.clone() };
            let held = Window { start_ms: 7_000, end_ms: 9_000 };
            let ridden = TransitionPlan { fader_ride: Some(FaderRide { outgoing: false, approach: None, window: held, db: -6.0 }), ..heard.clone() };
            for (p, hidden) in [(&closed, true), (&heard, false), (&ridden, true)] {
                assert_eq!(story.missing(p), hidden.then_some((2_000, 6_000)), "{in_gain_db} {p:?}");
                assert_eq!(story.hidden_pickup(&window, p) > 0.0, hidden, "{in_gain_db} {p:?}");
            }
        }
    }

    #[test]
    fn price_source_time_but_check_the_fader_at_the_measured_attack_in_wall_time() {
        use crate::types::Rate;
        let (a, mut b, mut window) = fixture();
        b.drop_ms = 6_000;
        for bar in &mut b.intro_bars[1..3] { bar.low_db = -12.0; bar.level_db = -6.0; }
        window.in_start_ms = 800;
        window.in_delay_ms = 1_200;
        window.in_rates = vec![Rate { at_ms: 0.0, speed: 1.04 }];
        let mut played = TransitionPlan { in_fade_start_ms: 6_100, in_fade_end_ms: 8_100, ..window.clone() };
        let extra = |b: &TrackAnalysis, p: &TransitionPlan| Story::of(&a, b).hidden_pickup(&window, p);
        // At +6.1 s the source has reached 5.896 s. The attack at +6.2 s is still faint.
        assert!((extra(&b, &played) - 1.5 * 3_896.0 / 4_000.0).abs() < 1e-9);
        b.intro_beats[0].at_ms += 60;
        assert_eq!(extra(&b, &played), 0.0, "the actual attack clears the threshold");
        b.intro_beats[0].at_ms = 6_000;
        played.in_delay_ms = 3_000;
        assert_eq!(extra(&b, &played), 0.0, "the deck waited too");
        played.in_delay_ms = 1_200;
        played.duration_ms = 6_200;
        played.in_fade_start_ms = 6_200;
        played.in_fade_end_ms = 6_200;
        assert_eq!(extra(&b, &played), 0.0, "at the end of the mix");
        b.intro_beats[0].at_ms -= 60;
        played.in_start_ms = 5_950;
        assert_eq!(extra(&b, &played), 0.0, "before the cue");
    }

    #[test]
    fn leave_a_beat_for_a_real_bass_return_but_keep_the_pickup() {
        let (a, mut b, p) = fixture();
        b.drop_ms = 6_000;
        for bar in &mut b.intro_bars[1..3] { bar.low_db = -12.0; }
        let bass = ear::BASS * Edge::LEVELS;
        let story = Story::of(&a, &b);
        assert!(story.breath(&p, &a, &b).is_none());
        b.head.as_mut().unwrap().parts[bass..bass + 30].fill(60);
        let story = Story::of(&a, &b);
        let mix = story.breath(&p, &a, &b).unwrap();
        let swap = mix.bass_swap.unwrap();
        assert_eq!((swap.at_ms, swap.len_ms), (5_500, 500));
        assert_eq!(p.in_start_ms, mix.in_start_ms);
        assert!(ear::faders(&mix, 1.0)(5_750.0)[0][0] < ear::faders(&p, 1.0)(5_750.0)[0][0]);
        let late = TransitionPlan { in_start_ms: 4_000, ..p.clone() };
        assert!(story.loss(&late) > story.loss(&p));
        assert!(story.breath(&late, &a, &b).is_none());
        b.intro_bars[4].pulse = 0.0;
        assert!(Story::of(&a, &b).build.is_none());
        b.intro_bars[4].pulse = 1.0;
        for bar in &mut b.intro_bars[1..3] { bar.pulse = 0.25; }
        assert_eq!(Story::of(&a, &b).loss(&late), 0.0, "a pad can be traded at native tempo");
    }

    #[test]
    fn keep_both_ends_of_a_returning_phrase() {
        let (mut a, mut b, mut p) = fixture();
        a.outro_bars[1].reprise = true;
        b.intro_bars[0].reprise = true;
        let story = Story::of(&a, &b);
        assert_eq!(story.loss(&p), 0.0);
        p.out_fade_end_ms = 8_000;
        assert_eq!(story.loss(&p), 2.0);
        p.in_start_ms = 2_000;
        assert_eq!(story.loss(&p), 4.0);
        p.in_start_ms = 8_000;
        p.out_fade_end_ms = 10_000;
        assert_eq!(story.loss(&p), 0.0);
    }

    fn resolves_with(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> bool {
        let mut offered = false;
        voicing::variations(p, a, b, |v| offered |= v.in_eq.unwrap().high.is_none());
        offered
    }

    #[test]
    fn an_answer_needs_even_bars_and_one_attack() {
        let (a, b, p) = fixture();
        assert!(resolves_with(&p, &a, &b));
        // A bar line is missing, so the dominant ended a bar too soon.
        let mut gap = a.clone();
        gap.outro_bars.remove(2);
        gap.outro_bars[1].chord = 32;
        assert!(!resolves_with(&p, &gap, &b));
        // The count changes speed where the songs meet.
        for late in [1_000, 4_000] {
            let mut turn = b.clone();
            for (i, bar) in turn.intro_bars[3..].iter_mut().enumerate() { bar.start_ms = 6_000 + i as i64 * late; }
            assert!(!resolves_with(&p, &a, &turn), "{late}");
            let mut turn = a.clone();
            for (i, bar) in turn.outro_bars[3..].iter_mut().enumerate() { bar.start_ms = 114_000 + i as i64 * late; }
            assert!(!resolves_with(&p, &turn, &b), "{late}");
        }
        // Each is near the bar line, on either side of it.
        let (mut late, mut early) = (a.clone(), b.clone());
        late.outro_beats[0].at_ms += 40;
        early.intro_beats[0].at_ms -= 40;
        assert!(!resolves_with(&p, &late, &early), "two attacks 80 ms apart");
        early.intro_beats[0].at_ms += 80;
        assert!(resolves_with(&p, &late, &early), "one attack beside the bar line");
    }

    #[test]
    fn an_answer_leaves_a_returning_phrase_whole() {
        let (a, b, p) = fixture();
        for (at, whole) in [(0, false), (1, false), (2, false), (3, true)] {
            let mut hook = b.clone();
            hook.intro_bars.extend((6..9).map(|i| BarProfile { start_ms: 2_000 * i, chord: 1, pulse: 1.0, ..Default::default() }));
            hook.intro_bars[at].reprise = true;
            assert_eq!(resolves_with(&p, &a, &hook), whole, "incoming {at}");
            let mut hook = a.clone();
            hook.outro_bars.extend((6..9).map(|i| BarProfile { start_ms: 108_000 + 2_000 * i, chord: 32, pulse: 1.0, ..Default::default() }));
            hook.outro_bars[at].reprise = true;
            assert_eq!(resolves_with(&p, &hook, &b), whole, "outgoing {at}");
        }
    }
}
