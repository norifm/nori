//! Compare the actual handoffs of the shortlisted songs. The preference
//! model ranks alternatives. Independent FIRE and BAD fits estimate upside
//! and risk, including for a natural handoff with no reliable beat score.

use super::super::flow::{RESERVE_MARGIN, Shape};
use super::{before_first_line, bridge::Levels, ear, edge_power, planned, Search};
use crate::automix::mixer::{deck_gains, deck_source_ms};
use crate::types::{AutoMixSettings, Edge, TrackAnalysis, TransitionKind, TransitionPlan};

mod payoff;
use payoff::Payoff;

/// The furthest the learned preference and outcome move a musical grade,
/// down and up. The phrase after the exit has to fit in the same range.
const MOST: (f64, f64) = (-RESERVE_MARGIN - 0.25, RESERVE_MARGIN + 0.20);
/// Below this grade the queue takes any clearly better song. Above it, only
/// an outstanding one.
const USABLE: f64 = 0.25;

/// About eight bars. Long enough that a fill or a lone hit isn't a groove.
const GROOVE_BLOCKS: usize = 16_000 / Edge::LEVEL_MS as usize;
/// A passage at the recording's own loudness, less 1 dB. Intros, breaks
/// and fades fall below it.
const BODY: f64 = 0.7943282347242815;
/// The opening and closing minutes have to agree this closely, dB.
const SETTLED_DB: f64 = 3.0;

#[derive(Clone, Copy)]
pub struct Performance {
    pub(in crate::automix) shape: Shape,
    score: f64,
    /// The learned part alone.
    adjustment: f64,
    outlook: Option<Outlook>,
    can_replace: bool,
    /// The incoming song after the exit. None if it wasn't measured or
    /// could be read either way.
    payoff: Option<Payoff>,
}

/// The two outcomes are not complements. A competent but forgettable
/// exchange can score low on both. These estimates only rank alternatives.
#[derive(Clone, Copy)]
struct Outlook {
    fire: f64,
    bad: f64,
}

impl Outlook {
    // Separate logistic fits on the same 1,134 judgments as the preference
    // model. tools/automix-fire.py reports artist- and genre-held-out results.
    fn estimate(features: [f64; 12]) -> Self {
        let probability = |bias: f64, weights: [f64; 12]| {
            let logit = bias + features.iter().zip(weights).map(|(z, w)| z * w).sum::<f64>();
            1.0 / (1.0 + (-logit).exp())
        };
        Self {
            fire: probability(-1.4996454, [0.1197434, -0.0829192, -0.0254408, -0.0085248, -0.1777912, 0.2104715,
                -0.1332301, -0.0592452, 0.1367771, 0.1942360, -0.0083357, -0.1176946]),
            bad: probability(-2.5766930, [-0.1206418, -0.0116269, 0.0428258, -0.1934102, 0.2505382, 0.0332545,
                0.0616130, 0.0844514, -0.1166596, -0.2772544, -0.0373332, 0.2826037]),
        }
    }

    fn adjustment(&self, safe: bool) -> f64 {
        // The training set contains about 20% outstanding mixes and 8%
        // failures. Require above-average upside and low risk to promote.
        // Leave decisive musical differences to the phrase planner.
        let reward = if safe && self.bad <= 0.08 { (self.fire - 0.20).max(0.0) } else { 0.0 };
        (reward - 2.0 * (self.bad - 0.10).max(0.0)).clamp(-0.25, 0.20)
    }

    fn advantage(&self, current: &Self) -> f64 {
        // Only relax a close preference when both fits favor the challenger.
        // As in adjustment(), a failure costs twice as much as a FIRE earns.
        let upside = self.fire - current.fire;
        let safer = current.bad - self.bad;
        if upside > 0.0 && safer > 0.0 { (upside + 2.0 * safer).min(0.20) } else { 0.0 }
    }
}

fn db(power: f64) -> f64 {
    10.0 * power.max(1e-4).log10()
}

struct Passage<'a> {
    levels: [&'a [u8]; 5],
    from: i64,
    scale: f64,
}

impl<'a> Passage<'a> {
    fn new(edge: &'a Edge, from: i64, lufs: f32) -> Option<Self> {
        let levels = [edge.part(ear::DRUMS), edge.part(ear::BAND), edge.part(ear::VOICE), &edge.highs, &edge.levels];
        if edge.parts.len() != 4 * Edge::LEVELS
            || !(-60.0..0.0).contains(&lufs)
            || levels.iter().any(|x| x.len() != Edge::LEVELS)
        {
            return None;
        }
        Some(Self { levels, from, scale: 10f64.powf(-0.1 * f64::from(lufs)) })
    }

    fn at(&self, ms: Option<f64>, gain: f64) -> [f64; 5] {
        let Some(ms) = ms else { return [0.0; 5] };
        let index = (ms.round() as i64 - self.from).div_euclid(Edge::LEVEL_MS);
        let factor = gain * gain * self.scale;
        self.levels.map(|part| part.get(index as usize).map_or(0.0, |&level| factor * edge_power(level)))
    }

    /// The most drums kept up while the whole mix plays at full strength.
    /// None where this minute never gets there.
    fn groove_db(&self, from: usize) -> Option<f64> {
        let [drums, _, _, _, mix] = self.levels.map(|part| part.get(from..).unwrap_or_default());
        let mut sums = [0.0; 2];
        let mut most: Option<f64> = None;
        for i in 0..mix.len() {
            for (sum, part) in sums.iter_mut().zip([drums, mix]) {
                *sum += edge_power(part[i]);
                if i >= GROOVE_BLOCKS { *sum -= edge_power(part[i - GROOVE_BLOCKS]); }
            }
            let [drums, mix] = sums.map(|sum| self.scale * sum / GROOVE_BLOCKS as f64);
            if i + 1 >= GROOVE_BLOCKS && mix >= BODY { most = Some(most.map_or(drums, |x| x.max(drums))); }
        }
        most.map(db)
    }
}

/// How strong the drums of the incoming song are once it plays in full,
/// relative to the recording. Unlike the change at a handoff, this can be
/// compared from song to song. None for a song that is still opening up
/// when its first minute ends, or that closes at a different level.
fn settled_groove(b: &TrackAnalysis, new: &Passage, heard_from: f64) -> Option<f64> {
    let opening = new.groove_db((heard_from.max(0.0) / Edge::LEVEL_MS as f64).ceil() as usize)?;
    let closing = Passage::new(b.tail.as_ref()?, 0, b.lufs)?.groove_db(0)?;
    ((opening - closing).abs() <= SETTLED_DB).then_some((opening + closing) / 2.0)
}

/// A smooth summed level can hide a riff drowning out a singer. Count
/// seconds on the deck clocks, so a held note is different from a pickup.
#[derive(Default)]
struct Competition {
    closing: u8,
    opening: u8,
    duet: u8,
}

impl Competition {
    fn observe(&mut self, old_band: f64, old_voice: f64, new_band: f64, new_voice: f64) {
        // Powers relative to each track. Count a singer above -18 dB
        // and a competing band within 4 dB of that singer.
        const SUNG: f64 = 0.015848931924611134;
        const CLOSE: f64 = 0.3981071705534972;
        self.closing += u8::from(old_voice > SUNG && new_band > old_voice * CLOSE);
        self.opening += u8::from(new_voice > SUNG && old_band > new_voice * CLOSE);
        self.duet += u8::from(old_voice > SUNG && new_voice > SUNG);
    }

    fn sustained(&self) -> bool {
        // More than half the observation, or several seconds of two
        // simultaneous lines. Don't let a favorable level curve sell it.
        self.closing > 8 || self.opening > 8 || self.duet >= 3
    }

    fn cost(&self) -> f64 {
        // Short answers are often musical. Give the incoming lyric more
        // space than the outgoing one and charge double for dueling voices.
        f64::from(self.closing.saturating_sub(5) + self.opening.saturating_sub(3) + 2 * self.duet.saturating_sub(1))
    }
}

/// A slow fade can sound smooth on the meters while losing the final
/// refrain. Confirm the timing against the source before lowering a score.
/// A long reverb tail or an isolated backing shout is insufficient.
fn loses_refrain(a: &TrackAnalysis, p: &TransitionPlan) -> bool {
    if !p.kind.beat_matched() || p.out_unsung_from_ms.is_some() { return false; }
    let halfway = (p.out_fade_start_ms + p.out_fade_end_ms) as f64 / 2.0;
    let from = p.out_start_ms + p.out_heard_ms(halfway).round() as i64;
    let end = a.vocal_end_ms.min(a.duration_ms);
    if end - from < 4_000 { return false; }
    let Some(tail) = a.tail.as_ref() else { return false };
    let voice = Levels::ending(a, tail.part(ear::VOICE));
    let start = from.max(a.duration_ms - Edge::LEVEL_MS * Edge::LEVELS as i64);
    (start..=end - 800).step_by(800)
        .filter(|&t| voice.db(t, 4).is_some_and(|db| db > a.lufs - 8.0))
        .nth(3).is_some()
}

impl Performance {
    pub fn of(a: &TrackAnalysis, b: &TrackAnalysis, out_ms: i64, in_ms: i64, s: &AutoMixSettings) -> Option<Self> {
        let selection = planned(Some(a), Some(b), out_ms, in_ms, s, Search::Playback, None);
        Self::scored(a, b, &selection.plan, selection.grade(a, b, s))
    }

    pub(super) fn adjustment(&self) -> f64 {
        // Not part of the learned fits, which only heard the handoff.
        // Settle close calls. A weak arrival costs more than a lasting
        // one earns, and leaves the plan available as a last resort.
        let story = match self.payoff {
            Some(Payoff::Sustains | Payoff::PaysOff) => 0.08,
            Some(Payoff::Collapses) => -0.25,
            None => return self.adjustment,
        };
        (self.adjustment + story).clamp(MOST.0, MOST.1)
    }

    #[cfg(test)]
    fn measure(a: &TrackAnalysis, b: &TrackAnalysis, p: &TransitionPlan) -> Option<Self> {
        Self::scored(a, b, p, None)
    }

    pub(super) fn scored(a: &TrackAnalysis, b: &TrackAnalysis, p: &TransitionPlan, musical_fit: Option<f64>) -> Option<Self> {
        if !(0.0..=1.0).contains(&b.intro_stability) || musical_fit.is_some_and(|fit| !fit.is_finite()) {
            return None;
        }
        if p.kind == TransitionKind::Gapless || a.duration_ms < 60_000 || b.duration_ms < 60_000 {
            return None;
        }
        let old = Passage::new(a.tail.as_ref()?, a.duration_ms - 60_000, a.lufs)?;
        let new = Passage::new(b.head.as_ref()?, 0, b.lufs)?;
        let hand = p.bass_swap.map_or(p.takeover_ms.unwrap_or(p.in_fade_end_ms), |swap| swap.at_ms + swap.len_ms);
        let gains = deck_gains(p);
        let mut ends = [[0.0; 5]; 2];
        let mut drums = [0.0; 8];
        let mut band = [0.0; 8];
        let mut voice = [0.0; 8];
        let mut competition = Competition::default();
        let mut second = [0.0; 4];
        let mut motion = 0.0;
        let mut previous = None;
        // Eight seconds on each side, relative to each recording's own
        // loudness. Use the same deck clocks for loops, rolls and bends.
        for i in 0..80 {
            let at = hand + (i - 40) * Edge::LEVEL_MS + Edge::LEVEL_MS / 2;
            let t = at as f64;
            let (left, right) = gains(t);
            let x = old.at(
                deck_source_ms(p, false, t),
                if at < 0 {
                    1.0
                } else if at >= p.out_fade_end_ms {
                    0.0
                } else {
                    left
                },
            );
            let y = new.at(deck_source_ms(p, true, t), right);
            for (sum, power) in second.iter_mut().zip([x[1], x[2], y[1], y[2]]) {
                *sum += power / 5.0;
            }
            if i % 5 == 4 {
                competition.observe(second[0], second[1], second[2], second[3]);
                second.fill(0.0);
            }
            if !(30..50).contains(&i) {
                let side = usize::from(i >= 50);
                for (sum, power) in ends[side].iter_mut().zip([x, y][side]) {
                    *sum += power / 30.0;
                }
            }
            if (20..60).contains(&i) {
                let group = (i as usize - 20) / 5;
                drums[group] += (x[0] + y[0]) / 5.0;
                band[group] += (x[1] + y[1]) / 5.0;
                // Training averages power in one-second blocks before
                // taking logs. A brief rest is not a silent second.
                voice[group] += y[2] / 5.0;
            }
            if i >= 40 {
                let level = db(y[0]);
                if let Some(last) = previous {
                    motion += f64::abs(level - last) / 39.0;
                }
                previous = Some(level);
            }
        }
        let gap = |i: usize| (db(ends[0][i]) - db(ends[1][i])).abs();
        let drums = drums.map(db);
        let mean = drums.iter().sum::<f64>() / 8.0;
        let spread = (drums.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / 8.0).sqrt();
        let step = band.map(db).windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f64::max);
        let overlap = (p.out_fade_end_ms - p.in_delay_ms).clamp(0, 36_000) as f64 * 0.001;
        // Ridge fit on differences within 489 listening draws. A grade
        // difference only has meaning for two choices from the same song.
        let voice = voice.map(db).iter().sum::<f64>() / 8.0;
        let z = |x: f64, center: f64, scale: f64| ((x - center) / scale).clamp(-2.5, 2.5);
        let features = [
            z(gap(2), 12.3563777, 9.1545265),
            z(gap(3), 6.2488871, 5.6509442),
            z(motion, 5.6296363, 2.9349721),
            z(voice, -26.2114118, 7.9570364),
            z(overlap, 16.9263898, 10.5410497),
            z(step, 4.9381868, 3.3345420),
            z(spread, 4.2327154, 3.3966514),
            z(f64::from(b.intro_stability), 0.7884566, 0.1933553),
        ];
        let weights = [-0.0554724, -0.0822282, 0.0437441, -0.0958061, 0.0128381, -0.0870587, -0.0830821, 0.0494796];
        let score: f64 = features.iter().zip(weights).map(|(v, w)| v * w).sum();
        let texture = super::super::flow::texture_fit(a, b).map(|fit| z(fit, 0.7838841, 0.3204684));
        let outlook = texture.map(|opening| {
            let mut input = [0.0; 12];
            input[0] = opening;
            input[1..9].copy_from_slice(&features);
            // Do not feed the adjusted score back into the predictor.
            input[9] = z(musical_fit.unwrap_or(0.0), 0.5678310, 0.7203477);
            input[10] = z(f64::from(musical_fit.is_some()), 0.7539683, 0.4306973);
            input[11] = z(competition.cost(), 0.9576720, 2.3756496);
            Outlook::estimate(input)
        });
        // A better average score cannot justify jumping past the intro,
        // starting a different key or exchanging radically different drums
        // or treble. Compare the passages that survive the actual fades.
        let cuts_line = loses_refrain(a, p);
        let payoff = payoff::after(p, b, hand, &gains)
            // A good phrase later doesn't make up for a buried lead or a
            // lost refrain on the way in.
            .filter(|&next| next == Payoff::Collapses || !cuts_line && !competition.sustained());
        let can_replace = matches!(p.kind, TransitionKind::ReverbWash | TransitionKind::BeatMatched)
            && !cuts_line && !competition.sustained() && payoff != Some(Payoff::Collapses)
            && p.in_key.is_none()
            && p.brake.is_none()
            && a.vocal_end_ms <= p.out_start_ms + p.out_heard_ms(hand as f64).round() as i64
            && gap(0) <= 9.0
            && gap(3) <= 9.0
            && gap(4) <= 8.0
            && p.in_start_ms.saturating_sub(b.silence_start_ms) <= 12_000
            && spread <= 10.0
            && (b.vocal_end_ms <= b.vocal_start_ms || before_first_line(p, b.vocal_start_ms));
        // The raw musical grade is on a wider scale than paired preferences.
        // Limit the change to less than one grade and leave incomplete inputs
        // alone. The fallback comparison supplies its own texture difference.
        let adjustment = texture.zip(outlook).map_or(0.0, |(opening, outcome)| {
            let preference = score + 0.0691660 * opening;
            // The preference alone can shift a plan by at most the
            // margin for a reserve song. An exposed lead can only lose.
            let ceiling = if competition.sustained() { 0.0 } else { RESERVE_MARGIN };
            let change = (2.0 * preference).clamp(-RESERVE_MARGIN, ceiling) + outcome.adjustment(can_replace);
            // Give an intact ending a full reserve margin. Keep the plan
            // available when all the remaining choices are difficult.
            if cuts_line { change.min(-RESERVE_MARGIN) } else { change }
        });
        // A lasting groove settles close calls. It doesn't make a weak match
        // usable, or the queue would pass over a much better one.
        let weak = musical_fit.is_some_and(|fit| fit + adjustment < USABLE);
        let payoff = payoff.filter(|&next| next == Payoff::Collapses || !weak);
        let groove = deck_source_ms(p, true, hand.max(p.in_delay_ms) as f64).and_then(|from| settled_groove(b, &new, from));
        let shape = Shape::of(p, db(ends[1][0]) - db(ends[0][0]), voice).settling(groove);
        Some(Self { score, adjustment, can_replace, outlook, shape, payoff })
    }

    /// A different shape is only useful when it preserves the song.
    /// Leave uncertain or higher-risk choices to the regular ranking.
    pub(in crate::automix) fn safe_change_from(self, current: Self) -> bool {
        self.can_replace && self.outlook.zip(current.outlook)
            .is_some_and(|(new, old)| new.bad <= 0.10 && new.bad <= old.bad + 0.02 && new.fire + 0.05 >= old.fire)
    }

    /// Reject a risky invitation before paying for the other plan.
    pub fn preferred(&self, texture_gain: f64, current: impl FnOnce() -> Option<Self>) -> bool {
        self.can_replace && current().is_some_and(|old| {
            // These are raw preference scores, independent of the earlier
            // shortlist adjustment. Even the full bonus requires a positive preference.
            let bonus = match (&self.outlook, &old.outlook) {
                (Some(new), Some(previous)) => new.advantage(previous),
                _ => 0.0,
            };
            self.score - old.score + (0.0691660 / 0.3204684) * texture_gain + bonus >= 0.25
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::blank;
    use super::*;

    #[test]
    fn only_sustained_masking_counts_and_a_duet_costs_more() {
        let mut mask = Competition::default();
        for _ in 0..5 { mask.observe(1.0, 0.10, 0.05, 0.0); }
        for _ in 0..3 { mask.observe(0.05, 0.0, 1.0, 0.10); }
        mask.observe(0.0, 0.10, 0.0, 0.10);
        mask.observe(1.0, 0.01, 1.0, 0.01);
        mask.observe(0.03, 0.0, 1.0, 0.10);
        assert_eq!(mask.cost(), 0.0);
        mask.observe(0.0, 0.10, 0.05, 0.0);
        assert_eq!(mask.cost(), 1.0);
        mask.observe(0.05, 0.0, 0.0, 0.10);
        assert_eq!(mask.cost(), 2.0);
        mask.observe(0.0, 0.10, 0.0, 0.10);
        assert_eq!(mask.cost(), 4.0);
        assert!(!mask.sustained());
        mask.observe(0.0, 0.10, 0.0, 0.10);
        assert!(mask.sustained());
        for closing in [true, false] {
            let mut lead = Competition::default();
            for second in 1..=9 {
                if closing { lead.observe(0.0, 0.10, 0.05, 0.0); }
                else { lead.observe(0.05, 0.0, 0.0, 0.10); }
                assert_eq!(lead.sustained(), second > 8);
            }
        }
        let mut input = [0.0; 12];
        let clear = Outlook::estimate(input);
        input[11] = 2.5;
        let masked = Outlook::estimate(input);
        assert!(masked.bad > clear.bad && masked.fire < clear.fire);
    }

    #[test]
    fn prefer_outstanding_mixes_only_when_the_entry_is_safe() {
        let clean = Outlook::estimate([1., -1., -1., 1., -1., 1., -1., -1., 1., 1., 1., -1.]);
        assert!(clean.adjustment(true) > 0.1);
        assert_eq!(clean.adjustment(false), 0.0);
        let risky = Outlook { fire: 0.7, bad: 0.3 };
        assert_eq!(risky.adjustment(true), -0.25);
        assert_eq!(Outlook::estimate([0.; 12]).adjustment(true), 0.0);
    }

    #[test]
    fn both_outcomes_must_support_a_closer_preference() {
        let current = || Some(Performance {
            shape: Shape::default(),
            score: 0.0,
            adjustment: 0.0,
            can_replace: false,
            payoff: None,
            outlook: Some(Outlook { fire: 0.2, bad: 0.10 }),
        });
        let mut trial = Performance { shape: Shape::default(), score: 0.10, adjustment: 0.0, can_replace: true, payoff: None, outlook: Some(Outlook { fire: 0.26, bad: 0.07 }) };
        // Preference alone is 0.165. FIRE alone or BAD alone adds 0.06.
        assert!(trial.preferred(0.3, current));
        assert!(!trial.preferred(0.3, || Some(Performance { shape: Shape::default(), score: 0.0, adjustment: 0.0, can_replace: false, payoff: None, outlook: None })));
        for (fire, bad) in [(0.8, 0.11), (0.8, 0.10), (0.20, 0.01), (0.12, 0.01)] {
            trial.outlook = Some(Outlook { fire, bad });
            assert!(!trial.preferred(0.3, current));
            assert!(trial.preferred(1.0, current));
        }
        trial.outlook = Some(Outlook { fire: 0.9, bad: 0.01 });
        trial.score = -0.02;
        assert!(!trial.preferred(0.3, current));
        trial.can_replace = false;
        assert!(!trial.preferred(1.6, || unreachable!()));
    }

    #[test]
    fn a_repeated_build_only_invites_a_safe_alternative() {
        use super::super::PlaybackCheck;
        use crate::automix::flow::Run;
        let p = blank(TransitionKind::BeatMatched, 75_000, 0, 15_000, String::new());
        let check = |drums, voice, bad, clear_pickup| Some(PlaybackCheck {
            kind: p.kind,
            clear_pickup,
            performance: Some(Performance {
                shape: Shape::of(&p, drums, voice), score: 0.1, adjustment: 0.0, can_replace: true, payoff: None,
                outlook: Some(Outlook { fire: 0.3, bad }),
            }),
        });
        let mut run = Run::default();
        let lift = check(6., -28., 0.04, true);
        let reset = check(-1., -30., 0.04, true);
        run.record(0, 1, check(4., -12., 0.04, true));
        assert!(!run.contrasts(lift, reset));
        run.record(1, 2, check(5., -15., 0.04, true));
        assert!(run.contrasts(lift, reset));
        assert!(!run.contrasts(lift, lift));
        assert!(!run.contrasts(lift, check(-1., -30., 0.15, true)));
        assert!(!run.contrasts(lift, check(-1., -30., 0.04, false)));
        assert!(!run.contrasts(lift, None));
        run.record(2, 3, None);
        assert!(!run.contrasts(lift, reset));
    }

    fn recording() -> TrackAnalysis {
        let edge = Edge {
            levels: vec![30; Edge::LEVELS],
            highs: vec![52; Edge::LEVELS],
            parts: vec![44; Edge::LEVELS * 4],
            ..Default::default()
        };
        TrackAnalysis {
            duration_ms: 90_000,
            lufs: -14.,
            head: Some(edge.clone()),
            tail: Some(edge),
            ..Default::default()
        }
    }

    #[test]
    fn only_playback_searches_can_supply_the_final_shuffle_check() {
        use super::super::{assess, clear_pickup};
        use crate::types::MixStyle;

        let a = recording();
        let mut b = recording();
        let style = MixStyle::Dj;
        let mut s = AutoMixSettings { style, max_tempo_change_pct: style.tempo_pct(), ..Default::default() };
        for start in [0, 1_000, 20_000] {
            b.vocal_start_ms = start;
            b.vocal_end_ms = 80_000;
            let check = assess(&a, &b, a.duration_ms, b.duration_ms, &s).playback.unwrap();
            assert_eq!(check.clear_pickup, clear_pickup(&a, &b, a.duration_ms, b.duration_ms, &s));
            let original = Performance::of(&a, &b, a.duration_ms, b.duration_ms, &s);
            assert_eq!(check.performance.map(|m| m.score), original.map(|m| m.score));
        }
        s.filter_effects = false;
        assert!(assess(&a, &b, a.duration_ms, b.duration_ms, &s).playback.is_none());
    }

    #[test]
    fn missing_analysis_never_becomes_a_weak_beat_or_a_neutral_grade() {
        let a = recording();
        let mut b = recording();
        let p = blank(TransitionKind::ReverbWash, 82_000, 0, 8_000, String::new());
        assert_eq!(Performance::measure(&a, &b, &p).unwrap().adjustment(), 0.0);
        assert!(Performance::scored(&a, &b, &p, Some(f64::NAN)).is_none());
        b.intro_stability = f32::NAN;
        assert!(Performance::measure(&a, &b, &p).is_none());
    }

    #[test]
    fn a_fade_over_a_returning_singer_needs_evidence_in_the_recording() {
        let mut a = recording();
        let mut p = blank(TransitionKind::BeatMatched, 76_000, 0, 12_000, String::new());
        p.out_fade_start_ms = 0;
        p.out_fade_end_ms = 12_000;
        a.vocal_end_ms = 89_000;
        let voice = ear::VOICE * Edge::LEVELS;
        let levels = &mut a.tail.as_mut().unwrap().parts[voice..voice + Edge::LEVELS];
        levels.fill(120);
        levels[270..274].fill(30);
        assert!(!loses_refrain(&a, &p));
        a.tail.as_mut().unwrap().parts[voice + 270..voice + 290].fill(30);
        assert!(loses_refrain(&a, &p));
        assert!(!Performance::measure(&a, &a, &p).unwrap().can_replace);
        p.out_fade_start_ms = 11_000;
        assert!(!loses_refrain(&a, &p));
    }

    #[test]
    fn only_a_clear_advantage_can_move_the_next_song() {
        let a = recording();
        let p = blank(TransitionKind::ReverbWash, 82_000, 0, 8_000, String::new());
        // The default fixture has continuous singing in both recordings.
        let overlap = Performance::measure(&a, &a, &p).unwrap();
        assert!(!overlap.preferred(1.6, || unreachable!()));
        let mut a = a;
        let voices = ear::VOICE * Edge::LEVELS;
        a.head.as_mut().unwrap().parts[voices..voices + Edge::LEVELS].fill(120);
        a.tail.as_mut().unwrap().parts[voices..voices + Edge::LEVELS].fill(120);
        let next = Performance::measure(&a, &a, &p).unwrap();
        assert!(!next.preferred(0.3, || Performance::measure(&a, &a, &p)));
        assert!(!next.preferred(1.6, || None));
        assert!(next.preferred(1.6, || Performance::measure(&a, &a, &p)));
        let mut late = blank(TransitionKind::ReverbWash, 82_000, 13_000, 8_000, String::new());
        assert!(!Performance::measure(&a, &a, &late).unwrap().can_replace);
        late.in_start_ms = 0;
        late.in_key = Some(crate::types::KeyShift { semitones: 1., ramp_ms: 500 });
        assert!(!Performance::measure(&a, &a, &late).unwrap().can_replace);
        let mut b = a.clone();
        b.head.as_mut().unwrap().highs.fill(22);
        assert!(!Performance::measure(&a, &b, &p).unwrap().can_replace);
        b = a.clone();
        b.vocal_start_ms = 1_000;
        b.vocal_end_ms = 30_000;
        assert!(!Performance::measure(&a, &b, &p).unwrap().preferred(1.6, || unreachable!()));
        b = a.clone();
        let drums = ear::DRUMS * Edge::LEVELS;
        b.head.as_mut().unwrap().parts[drums..drums + Edge::LEVELS].fill(90);
        assert!(!Performance::measure(&a, &b, &p).unwrap().preferred(1.6, || unreachable!()));
    }

    /// The settled level heard from 8 s into a mix over a song whose drums, `(from s, half dB down)`, play in both ends.
    fn groove(opening: &[(usize, u8)], closing: &[(usize, u8)], whole: u8) -> Option<f64> {
        let mut b = recording();
        for (edge, drums) in [(b.head.as_mut().unwrap(), opening), (b.tail.as_mut().unwrap(), closing)] {
            edge.levels.fill(whole);
            for &(from, level) in drums {
                edge.parts[5 * from..Edge::LEVELS].fill(level);
                // Before the drums the mix is quieter too.
                edge.levels[5 * from..].fill(if level > 60 { whole + 20 } else { whole });
            }
        }
        settled_groove(&b, &Passage::new(b.head.as_ref().unwrap(), 0, b.lufs).unwrap(), 8_000.)
    }

    #[test]
    fn a_groove_is_measured_where_the_song_plays_in_full() {
        // Drums at -20 dB in a recording at -14 LUFS.
        let near = |level: Option<f64>, db: f64| level.is_some_and(|x| (x - db).abs() < 1e-6);
        assert!(near(groove(&[(0, 40)], &[(0, 40)], 28), -6.));
        // A quiet intro, a break or a fading outro does not make the song any lighter.
        assert!(near(groove(&[(0, 100), (30, 40)], &[(0, 40)], 28), -6.));
        assert!(near(groove(&[(0, 40), (30, 100)], &[(0, 40), (25, 100)], 28), -6.));
        assert!(near(groove(&[(0, 60)], &[(0, 60)], 28), -16.));
        // The two ends agree to 3 dB, or the level is unknown.
        assert!(near(groove(&[(0, 40)], &[(0, 34)], 28), -4.5));
        assert_eq!(groove(&[(0, 60)], &[(0, 40)], 28), None);
        // The song never gets going within its first minute, or only for a few bars.
        assert_eq!(groove(&[(0, 100)], &[(0, 40)], 28), None);
        assert_eq!(groove(&[(0, 100), (50, 40)], &[(0, 40)], 28), None);
        assert_eq!(groove(&[(0, 40)], &[(0, 40)], 31), None);
    }

    #[test]
    fn a_handoff_remembers_the_groove_and_not_the_intro() {
        let a = recording();
        let mut b = recording();
        for edge in [&mut b.head, &mut b.tail] { edge.as_mut().unwrap().levels.fill(28); }
        let p = blank(TransitionKind::ReverbWash, 82_000, 0, 8_000, String::new());
        let shape = |b: &TrackAnalysis| format!("{:?}", Performance::measure(&a, b, &p).unwrap().shape);
        assert!(shape(&b).contains("groove_db: Some(-8.0"), "{}", shape(&b));
        let intro = b.head.as_mut().unwrap();
        intro.parts[..100].fill(120);
        intro.levels[..100].fill(60);
        assert!(shape(&b).contains("groove_db: Some(-8.0"), "{}", shape(&b));
        // Without the closing minute the handoff counts and the level is unknown.
        b.tail = None;
        assert!(shape(&b).contains("groove_db: None"));
    }

    #[test]
    fn do_not_score_an_unmeasured_exchange() {
        let a = recording();
        let mut b = recording();
        let mut p = blank(TransitionKind::Gapless, 90_000, 0, 0, String::new());
        assert!(Performance::measure(&a, &b, &p).is_none());
        p.kind = TransitionKind::ReverbWash;
        b.head.as_mut().unwrap().parts.pop();
        assert!(Performance::measure(&a, &b, &p).is_none());
        b = a.clone();
        b.lufs = f32::NAN;
        assert!(Performance::measure(&a, &b, &p).is_none());
    }
}
