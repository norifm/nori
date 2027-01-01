//! Compare where the two songs start a new section.
//! DJs line these moments up: in 331 of 443 annotated overlaps they fell
//! on the same 32 beats. They line up when they meet, or sound whole groups
//! of four bars apart, or a phrase length either song shows by itself.
//! Where the sections of either song are in doubt, no window gains.

use super::super::{bridge, ear, moves};
use crate::automix::{beats, end_meter, mixer};
use crate::types::{BarProfile, Beat, Edge, TrackAnalysis, TransitionPlan};

/// What a window that doesn't show them lined up costs next to one that
/// does. Enough for a close call, less than a phrase start or a lost drop.
const UNALIGNED_COST: f64 = 0.3;
/// Among sections a song starts within a minute, 86 % are a multiple of
/// four bars apart on the same saved songs. Chance is 25 %.
const GROUP_BARS: f64 = 4.0;
/// How sure the model has to be that a part begins. Half as sure again as
/// the line that finds the most annotated parts.
const PART: f32 = 0.5;
/// A bar nearby this close to the strongest leaves the place in doubt.
const RIVAL: f32 = 0.7;
/// The drums, bass or instruments have to come in or drop out by this much
/// between the two bars before and after. On 1,104 saved songs a tenth of
/// the bars where no part begins do that, and a third of those above PART.
const STEP_DB: f64 = 6.0;
/// Under the song's loudness. A stem this quiet adds nothing audible.
const FLOOR_DB: f32 = 24.0;
/// Both decks have to be this open for the arrival to be heard.
const HEARD: f64 = 0.25;

/// A downbeat where a new section starts, and the bar up to it, in song time.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Arrival { at: i64, bar: i64 }

/// The arrivals both the part model and the levels of the parts agree on.
/// Both are empty unless each song has one.
pub(super) struct Sections {
    closing: Vec<Arrival>,
    opening: Vec<Arrival>,
    /// The old song's measured beats, to count the bars between the two.
    beats: Vec<i64>,
    drop: i64,
    /// Where the old song's singing ends and the new one's starts.
    sung: (i64, i64),
    meter: i64,
}

impl Sections {
    pub(super) fn of(a: &TrackAnalysis, b: &TrackAnalysis) -> Self {
        let none = Self { closing: Vec::new(), opening: Vec::new(), beats: Vec::new(), drop: 0, sung: (0, i64::MAX), meter: 4 };
        let meter = end_meter(a, a.outro_beats_per_bar);
        if meter != end_meter(b, b.intro_beats_per_bar) { return none; }
        let opening = End::intro(b).arrivals(meter);
        if opening.is_empty() { return none; }
        let closing = End::outro(a).arrivals(meter);
        if closing.is_empty() { return none; }
        let sung = (last_sung(a), if b.vocal_end_ms > 0 { b.vocal_start_ms } else { i64::MAX });
        let beats = a.outro_beats.iter().map(|x| x.at_ms).collect();
        Self { closing, opening, beats, drop: b.drop_ms, sung, meter: meter.into() }
    }

    /// Only ever a cost, so a window's upper bound holds. A window that
    /// can't be judged pays it too: leaving a section out, or looping over
    /// it, is no better than missing it.
    pub(super) fn loss(&self, p: &TransitionPlan) -> f64 {
        if self.closing.is_empty() || !p.kind.beat_matched() || self.aligned(p) { 0.0 } else { UNALIGNED_COST }
    }

    fn aligned(&self, p: &TransitionPlan) -> bool {
        // A loop, roll or brake plays an arrival twice or not at all.
        if p.in_loop.is_some() || p.out_loop.is_some() || p.roll.is_some() || p.brake.is_some() { return false; }
        // Lining up never pays for a line the old song still had to sing,
        // or one skipped in the new song.
        let halfway = (p.out_fade_start_ms + p.out_fade_end_ms) as f64 / 2.0;
        if self.sung.0 as f64 > p.out_start_ms as f64 + p.out_heard_ms(halfway) || p.in_start_ms > self.sung.1 { return false; }
        let faders = ear::faders(p, 1.0);
        let end = p.out_heard_until_ms();
        // Wall time of an arrival and of the bar after it, on the deck's own clock.
        let heard = |x: Arrival, incoming: bool| -> Option<(f64, f64)> {
            let wall = |t: i64| if incoming { p.wall_of_in_song((t - p.in_start_ms) as f64) } else { p.wall_of_out_song((t - p.out_start_ms) as f64) };
            if incoming && x.at <= p.in_start_ms { return None; }
            let (t, bar) = (wall(x.at), wall(x.at + x.bar) - wall(x.at));
            // The old song plays alone before the mix starts.
            if !t.is_finite() || !(500.0..=5_000.0).contains(&bar) || t >= end || incoming && t < p.in_heard_ms() as f64
                || t >= 0.0 && (mixer::deck_source_ms(p, incoming, t)? - x.at as f64).abs() > 20.0 { return None; }
            // Let the bass exchange on the downbeat finish first. A drop
            // whose bass comes later hasn't arrived.
            let beat = bar / self.meter as f64;
            if incoming && self.drop > 0 && x.at.abs_diff(self.drop) <= 120
                && p.bass_swap.is_some_and(|s| (s.at_ms + s.len_ms) as f64 > t + beat) { return None; }
            let open = faders(t + beat)[usize::from(incoming)];
            (open.into_iter().fold(0.0, f64::max) >= HEARD).then_some((t, bar))
        };
        let (mut missed, mut phrased) = (false, false);
        for (t, bar) in self.opening.iter().filter_map(|&x| heard(x, true)) {
            // Both decks change speed under a bend, so wall time holds no
            // steady bar. Count in the old song's own time.
            let on_old = |t: f64| p.out_start_ms as f64 + p.out_heard_ms(t);
            let (at, bar) = (on_old(t), on_old(t + bar) - on_old(t));
            for &old in self.closing.iter().filter(|&&x| heard(x, false).is_some()) {
                // One song counted at half or double time has no common bar.
                if (bar - old.bar as f64).abs() > 0.08 * old.bar as f64 { continue; }
                let beats = self.beats_between(old, at);
                if beats <= 0.25 { return true; }
                // Between two beats the grids themselves disagree, and the
                // drift checks judge that.
                if (beats - beats.round()).abs() > 0.25 { continue; }
                if self.phrased(beats / self.meter as f64) { phrased = true; } else { missed = true; }
            }
        }
        // Sections that answer both ways settle nothing.
        phrased && !missed
    }

    /// Beats the old song plays between one of its arrivals and `to`, in its
    /// own time. Follow the measured ones, so neither a drummer who drifts
    /// nor one displaced hit adds up over a phrase. A beat the tracker lost
    /// still counts. Outside the grid the last spacing goes on.
    fn beats_between(&self, from: Arrival, to: f64) -> f64 {
        let start = from.at as f64;
        let ahead = to >= start;
        let away = |ms: f64| if ahead { ms - start } else { start - ms };
        let (mut count, mut last, mut beat) = (0.0, 0.0, from.bar as f64 / self.meter as f64);
        for i in 0..self.beats.len() {
            let at = away(self.beats[if ahead { i } else { self.beats.len() - 1 - i }] as f64);
            if at > away(to) { break; }
            // Two beats closer than this are one, counted twice.
            if at - last < 0.75 * beat { continue; }
            let steps = ((at - last) / beat).round();
            beat += ((at - last) / steps - beat) / 4.0;
            (count, last) = (count + steps, at);
        }
        count + (away(to) - last) / beat
    }

    /// Whether `bars` is a whole number of phrases: groups of four, or the
    /// distance between two sections of either song.
    fn phrased(&self, bars: f64) -> bool {
        let whole = |phrase: f64| (bars / phrase).round() >= 1.0 && (bars - (bars / phrase).round() * phrase).abs() * self.meter as f64 <= 0.25;
        whole(GROUP_BARS) || [&self.closing, &self.opening].into_iter().flat_map(|x| x.windows(2))
            .any(|w| whole(((w[1].at - w[0].at) as f64 / w[0].bar as f64).round()))
    }
}

/// Where the last line ends, but for a second of ad-libs. A copy of the
/// song made to leave a phrase sooner forgets the lyrics after its exit.
/// The measured voice still has them.
fn last_sung(a: &TrackAnalysis) -> i64 {
    const SPARE: usize = (1_000 / Edge::LEVEL_MS) as usize;
    let Some(tail) = &a.tail else { return a.vocal_end_ms };
    let voice = tail.part(ear::VOICE);
    let from = (a.duration_ms - voice.len() as i64 * Edge::LEVEL_MS).max(0);
    let sung = |v: u8| -0.5 * f32::from(v) >= a.lufs - moves::LEAD_UNDER_DB;
    let last = (0..voice.len()).rev().filter(|&i| sung(voice[i])).nth(SPARE);
    a.vocal_end_ms.max(last.map_or(0, |i| from + (i as i64 + 1) * Edge::LEVEL_MS))
}

/// What was measured at one end of a song.
struct End<'a> {
    song: &'a TrackAnalysis,
    bars: &'a [BarProfile],
    beats: &'a [Beat],
    grid: (i64, i64),
    parts: Option<[bridge::Levels<'a>; 3]>,
}

impl<'a> End<'a> {
    fn intro(b: &'a TrackAnalysis) -> Self {
        let read = b.head.as_ref().filter(|e| b.intro_grid_source >= beats::GRID_CHECKED && !e.parts.is_empty());
        let parts = read.map(|e| [ear::DRUMS, ear::BASS, ear::BAND].map(|k| bridge::Levels::starting(e.part(k))));
        Self { song: b, bars: &b.intro_bars, beats: &b.intro_beats, grid: (b.intro_grid_from_ms, b.intro_grid_to_ms), parts }
    }

    fn outro(a: &'a TrackAnalysis) -> Self {
        let read = a.tail.as_ref().filter(|e| a.outro_grid_source >= beats::GRID_CHECKED && !e.parts.is_empty());
        let parts = read.map(|e| [ear::DRUMS, ear::BASS, ear::BAND].map(|k| bridge::Levels::ending(a, e.part(k))));
        Self { song: a, bars: &a.outro_bars, beats: &a.outro_beats, grid: (a.outro_grid_from_ms, a.outro_grid_to_ms), parts }
    }

    fn arrivals(&self, meter: i32) -> Vec<Arrival> {
        // Before the model has listened, a bar's change is read from the
        // same levels. It cannot confirm itself.
        if self.parts.is_none() { return Vec::new(); }
        self.bars.windows(5).filter(|w| {
            let sure = w[2].change;
            sure >= PART && w.iter().enumerate().all(|(i, x)| i == 2 || x.change < RIVAL * sure)
        }).filter_map(|w| self.arrival(w[2].start_ms, meter as usize)).collect()
    }

    fn arrival(&self, bar_ms: i64, meter: usize) -> Option<Arrival> {
        let i = (0..self.beats.len()).filter(|&i| self.beats[i].downbeat).min_by_key(|&i| self.beats[i].at_ms.abs_diff(bar_ms))?;
        let bar = self.beats.get(i.checked_sub(meter)?..=i + meter)?;
        let at = bar[meter].at_ms;
        // A bar cut short, a pickup counted as a bar or a guessed downbeat
        // leaves the start of the section open.
        if !bar[meter].sure || at.abs_diff(bar_ms) > 80 || !bar.iter().enumerate().all(|(k, x)| x.downbeat == (k % meter == 0)) { return None; }
        let (before, after) = (at - bar[0].at_ms, bar[2 * meter].at_ms - at);
        if !(1_000..=4_000).contains(&before) || before.abs_diff(after) > 100
            || self.grid.1 > 0 && !(self.grid.0 - 80..=self.grid.1 + 80).contains(&at) { return None; }
        // A line sung across the downbeat hides where the section starts.
        if self.song.vocals.iter().any(|v| v.start_ms < at - 250 && v.end_ms > at + 250) { return None; }
        let blocks = 2 * before / Edge::LEVEL_MS;
        let power = |db: f32| 10f64.powf(f64::from(db) / 10.0);
        let floor = power(self.song.lufs - FLOOR_DB);
        let stepped = self.parts.as_ref()?.iter().any(|part| {
            let (Some(old), Some(new)) = (part.db(at - 2 * before, blocks), part.db(at, blocks)) else { return false };
            (10.0 * ((power(new) + floor) / (power(old) + floor)).log10()).abs() >= STEP_DB
        });
        stepped.then_some(Arrival { at, bar: before })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::super::{blank, plan};
    use super::super::Story;
    use crate::types::{AutoMixSettings, BassSwap, Bend, InLoop, MixStyle, OutLoop, Rate, TransitionKind, VocalSpan};

    /// A song of `length` ms on one tempo, `meter` beats to the bar. New
    /// parts start on `intro` and `outro`: the model hears them and the
    /// instruments come up by 12 dB for the two bars after.
    fn song(length: i64, beat: i64, meter: i64, intro: &[i64], outro: &[i64]) -> TrackAnalysis {
        let bar = beat * meter;
        let bars = |from: i64, to: i64, parts: &[i64]| (from / bar..to / bar).map(|k| BarProfile {
            start_ms: k * bar, pulse: 1.0, change: if parts.contains(&(k * bar)) { 0.9 } else { 0.0 }, ..Default::default()
        }).collect();
        let beats = |from: i64, to: i64| (from / beat..to / beat).map(|k| Beat { at_ms: k * beat, downbeat: k % meter == 0, sure: true }).collect();
        let edge = |from: i64, parts: &[i64]| {
            let n = Edge::LEVELS;
            let band = (0..n as i64).map(|i| from + i * Edge::LEVEL_MS).map(|t| if parts.iter().any(|&x| (x..x + 2 * bar).contains(&t)) { 28 } else { 52 });
            let parts = [vec![28; 2 * n], band.collect(), vec![160; n]].concat();
            Some(Edge { levels: vec![22; n], bass_percent: vec![30; n], mids: vec![30; n], highs: vec![36; n], parts, ..Default::default() })
        };
        let bpm = 60_000.0 / beat as f64;
        TrackAnalysis {
            song_id: "t".into(), duration_ms: length, silence_end_ms: length, lufs: -12.0, beats_per_bar: meter as i32,
            bpm, bpm_confidence: 0.9, stability: 0.9, downbeat_confidence: 0.9, key: 8, key_confidence: 0.8,
            intro_grid_source: beats::GRID_CHECKED, outro_grid_source: beats::GRID_CHECKED,
            intro_bars: bars(0, 60_000, intro), outro_bars: bars(length - 60_000, length, outro),
            intro_beats: beats(0, 60_000), outro_beats: beats(length - 60_000, length),
            head: edge(0, intro), tail: edge(length - 60_000, outro), ..Default::default()
        }
    }

    /// The old song's section starts 8 s into the mix, the new one's 8 s into its song.
    fn pair() -> (TrackAnalysis, TrackAnalysis, TransitionPlan) {
        let mut p = blank(TransitionKind::BeatMatched, 100_000, 0, 16_000, String::new());
        (p.in_fade_end_ms, p.out_fade_start_ms) = (2_000, 12_000);
        (song(120_000, 500, 4, &[], &[108_000]), song(120_000, 500, 4, &[8_000], &[]), p)
    }

    fn cue(p: &TransitionPlan, in_start_ms: i64) -> TransitionPlan { TransitionPlan { in_start_ms, ..p.clone() } }

    #[test]
    fn two_arrivals_should_meet_or_keep_a_phrase_apart() {
        let (a, b, p) = pair();
        let sections = Sections::of(&a, &b);
        assert_eq!((&sections.closing[..], &sections.opening[..]), (&[Arrival { at: 108_000, bar: 2_000 }][..], &[Arrival { at: 8_000, bar: 2_000 }][..]));
        assert!(sections.aligned(&p));
        // One to three bars early, a beat off the bar and between two beats.
        for early in [2_000, 4_000, 6_000, 500, 250] { assert!(!sections.aligned(&cue(&p, early)), "{early}"); }
        // Four bars later is another phrase, five is a miss again.
        let four = TransitionPlan { out_start_ms: 94_000, ..cue(&p, 2_000) };
        assert!(sections.aligned(&four));
        assert!(!sections.aligned(&cue(&four, 4_000)));
        // Unless the song itself moves on after five bars.
        let five = TransitionPlan { out_start_ms: 106_000, ..cue(&p, 2_000) };
        let aligned = |intro: &[i64]| Sections::of(&a, &song(120_000, 500, 4, intro, &[])).aligned(&five);
        assert_eq!((aligned(&[14_000]), aligned(&[14_000, 24_000])), (false, true));
        // Never a gain, or the search would stop before it saw this window.
        let story = Story::of(&a, &b);
        assert_eq!([story.loss(&p), story.loss(&four), story.loss(&cue(&p, 2_000))], [0.0, 0.0, UNALIGNED_COST]);
    }

    #[test]
    fn follow_each_deck_through_a_tempo_change_and_any_meter() {
        let (a, b, p) = pair();
        let sections = Sections::of(&a, &b);
        // Played 5 % faster, eight seconds of the new song pass in 7,619 ms.
        let fast = TransitionPlan { tempo_ratio: 1.05, out_start_ms: 100_381, ..p.clone() };
        assert!(sections.aligned(&fast));
        assert!(!sections.aligned(&TransitionPlan { out_start_ms: 100_000, ..fast }));
        // Both decks follow a drummer who drifts.
        let rates = |speed| vec![Rate { at_ms: 0.0, speed: 1.0 }, Rate { at_ms: 8_000.0, speed }];
        assert!(sections.aligned(&TransitionPlan { in_rates: rates(0.99), out_rates: rates(1.01), ..p.clone() }));
        // A waltz counts in bars of three.
        let (a, b) = (song(120_000, 500, 3, &[], &[108_000]), song(120_000, 500, 3, &[9_000], &[]));
        let waltz = Sections::of(&a, &b);
        assert!(waltz.aligned(&cue(&p, 1_000)));
        assert!(!waltz.aligned(&cue(&p, 2_500)));
        assert!(waltz.aligned(&TransitionPlan { out_start_ms: 98_000, ..cue(&p, 5_000) }), "four bars of three");
        assert!(Sections::of(&a, &pair().1).closing.is_empty(), "three against four");
        // Counted at half the tempo there is no bar in common.
        let half = Sections::of(&pair().0, &song(120_000, 1_000, 4, &[8_000], &[]));
        assert_eq!((half.opening.len(), half.aligned(&p)), (1, false));
    }

    #[test]
    fn doubt_about_either_song_leaves_every_window_alone() {
        let (a, b, p) = pair();
        let late = cue(&p, 2_000);
        assert_eq!(Story::of(&a, &b).loss(&late), UNALIGNED_COST);
        type Doubt = fn(&mut TrackAnalysis, &mut TrackAnalysis);
        let doubts: [(&str, Doubt); 12] = [
            ("the model hasn't listened", |_, b| b.intro_grid_source = beats::GRID_CLASSICAL),
            ("nor to the ending", |a, _| a.outro_grid_source = beats::GRID_CLASSICAL),
            ("no parts", |a, _| a.tail.as_mut().unwrap().parts.clear()),
            ("no opening", |_, b| b.head = None),
            ("no part comes in", |_, b| b.head.as_mut().unwrap().parts.fill(28)),
            ("a stem nobody hears", |a, _| a.tail.as_mut().unwrap().parts.iter_mut().for_each(|v| *v = v.saturating_add(100))),
            ("the model isn't sure", |a, _| a.outro_bars.iter_mut().for_each(|x| x.change *= 0.4)),
            ("the next bar could be it", |_, b| b.intro_bars[5].change = 0.8),
            ("a guessed downbeat", |_, b| b.intro_beats[16].sure = false),
            ("a bar of five", |_, b| { b.intro_beats[12].downbeat = false; b.intro_beats[11].downbeat = true }),
            ("off the measured grid", |a, _| (a.outro_grid_from_ms, a.outro_grid_to_ms) = (60_000, 104_000)),
            ("a sung pickup", |_, b| b.vocals.push(VocalSpan { start_ms: 7_400, end_ms: 10_000 })),
        ];
        for (why, change) in doubts {
            let (mut a, mut b) = (a.clone(), b.clone());
            change(&mut a, &mut b);
            assert_eq!(Story::of(&a, &b).loss(&late), 0.0, "{why}");
        }
    }

    #[test]
    fn a_window_gains_nothing_by_hiding_a_section() {
        let (a, mut b, p) = pair();
        let sections = Sections::of(&a, &b);
        let hidden = [
            TransitionPlan { in_loop: Some(InLoop { ms: 2_000, repeats: 1 }), ..p.clone() },
            TransitionPlan { out_loop: Some(OutLoop { at_ms: 0, ms: 4_000, rounds: None }), ..p.clone() },
            TransitionPlan { out_fade_start_ms: 4_000, out_fade_end_ms: 7_000, ..p.clone() },
            TransitionPlan { in_fade_start_ms: 9_000, in_fade_end_ms: 10_000, ..p.clone() },
        ];
        for p in hidden { assert_eq!(sections.loss(&p), UNALIGNED_COST, "{p:?}"); }
        assert_eq!(sections.loss(&TransitionPlan { kind: TransitionKind::ReverbWash, ..p.clone() }), 0.0);
        // Nor by cutting a singer.
        let sung = |end, start| {
            let a = TrackAnalysis { vocal_start_ms: 20_000, vocal_end_ms: end, ..a.clone() };
            let b = TrackAnalysis { vocal_start_ms: start, vocal_end_ms: 90_000, ..b.clone() };
            Sections::of(&a, &b).aligned(&TransitionPlan { out_start_ms: 102_000, ..cue(&p, 2_000) })
        };
        assert_eq!([sung(114_000, 4_000), sung(118_000, 4_000), sung(114_000, 1_000)], [true, false, false]);
        // The copy that leaves sooner only has the measured voice.
        let mut line = a.clone();
        line.tail.as_mut().unwrap().parts[ear::VOICE * Edge::LEVELS..][280..290].fill(30);
        assert!(!Sections::of(&line, &b).aligned(&p));
        // A drop needs its bass. Another section can wait for the exchange.
        let swap = |at_ms| TransitionPlan { bass_swap: Some(BassSwap { at_ms, len_ms: 100, cut_hz: 180.0 }), ..p.clone() };
        assert!(sections.aligned(&swap(9_900)));
        b.drop_ms = 8_000;
        let sections = Sections::of(&a, &b);
        assert_eq!((sections.aligned(&swap(7_900)), sections.aligned(&swap(9_900))), (true, false));
    }

    #[test]
    fn a_close_choice_goes_to_the_window_where_the_sections_line_up() {
        let style = MixStyle::Dj;
        let s = AutoMixSettings { max_transition_s: style.longest_s() as f32, max_tempo_change_pct: style.tempo_pct(), style, ..Default::default() };
        let play = |a: &TrackAnalysis, b: &TrackAnalysis| plan(Some(a), Some(b), 240_000, 240_000, &s);
        for (out, inc) in [(208_000, 12_000), (212_000, 20_000), (216_000, 28_000)] {
            let (a, b) = (song(240_000, 500, 4, &[], &[out]), song(240_000, 500, 4, &[inc], &[]));
            // The planner reads nothing else from who counted the grid here.
            let unread = TrackAnalysis { intro_grid_source: beats::GRID_CLASSICAL, ..b.clone() };
            let (with, without) = (play(&a, &b), play(&a, &unread));
            let sections = Sections::of(&a, &b);
            assert_eq!((sections.aligned(&without), sections.aligned(&with)), (false, true), "{out} {inc}");
            assert_eq!((with.kind, with.duration_ms, with.tempo_ratio), (without.kind, without.duration_ms, without.tempo_ratio));
        }
    }

    /// The old song's section is 4 s into the mix. The new song's comes 32
    /// shared beats later, `beat` ms each in its own time.
    fn apart(beat: i64) -> (TrackAnalysis, TrackAnalysis, TransitionPlan) {
        let mut p = blank(TransitionKind::BeatMatched, 140_000, 0, 40_000, String::new());
        (p.in_fade_end_ms, p.out_fade_start_ms, p.out_fade_end_ms) = (2_000, 26_000, 30_000);
        (song(160_000, 500, 4, &[], &[144_000]), song(160_000, beat, 4, &[40 * beat], &[]), p)
    }

    #[test]
    fn a_tempo_bend_keeps_the_count_between_two_sections() {
        for (ratio, beat) in [(0.9, 450), (0.94, 470), (1.04, 520)] {
            let (a, b, p) = apart(beat);
            let sections = Sections::of(&a, &b);
            for (start_ms, end_ms) in [(0, 16_000), (4_000, 20_000), (8_000, 28_000)] {
                let bent = TransitionPlan { tempo_ratio: ratio, bend: Some(Bend { start_ms, end_ms }), ..p.clone() };
                // Both decks play their sections on beats 8 and 40 of one clock.
                let wall = [bent.wall_of_out_song(4_000.0), bent.wall_of_in_song((40 * beat) as f64)];
                assert!((bent.out_heard_ms(wall[1]) - 20_000.0).abs() < 1.0 && wall[0] < wall[1]);
                assert!(sections.aligned(&bent), "{ratio} {start_ms}");
                for early in 1..4 { assert!(!sections.aligned(&cue(&bent, early * beat)), "{ratio} {start_ms} {early}"); }
            }
        }
    }

    #[test]
    fn a_moved_or_lost_beat_keeps_the_count() {
        let (a, b, p) = apart(500);
        let section = a.outro_beats.iter().position(|x| x.at_ms == 144_000).unwrap();
        let aligned = |a: &TrackAnalysis, p: &TransitionPlan| Sections::of(a, &b).aligned(p);
        for ms in [-30, 30] {
            for k in [section - 4, section, section + 4, section + 31] {
                let mut a = a.clone();
                if let Some(x) = a.outro_beats.get_mut(k) { x.at_ms += ms; }
                assert!(aligned(&a, &p), "beat {k} by {ms}");
                assert!(!aligned(&a, &cue(&p, 500)), "beat {k} by {ms}");
            }
        }
        let mut lost = a.clone();
        lost.outro_beats.remove(section + 9);
        assert!(aligned(&lost, &p) && !aligned(&lost, &cue(&p, 500)));
        // One heard twice, and a grid that ends before the new section.
        let mut twice = a.clone();
        twice.outro_beats.insert(section + 9, Beat { at_ms: 148_250, downbeat: false, sure: false });
        assert!(aligned(&twice, &p) && !aligned(&twice, &cue(&p, 500)));
        let mut short = a.clone();
        short.outro_beats.truncate(section + 12);
        assert!(aligned(&short, &p) && !aligned(&short, &cue(&p, 500)));
    }

    #[test]
    fn a_drifting_drummer_still_plays_whole_bars() {
        for longer in [-1, 1] {
            let (mut a, b, p) = apart(500);
            let section = a.outro_beats.iter().position(|x| x.at_ms == 144_000).unwrap();
            for (n, x) in (0i64..).zip(&mut a.outro_beats[section..]) { x.at_ms += longer * n * n / 4 }
            // The new song is ridden to each of these beats.
            let (mut in_rates, mut out) = (vec![Rate { at_ms: 4_000.0, speed: 1.0 }], 144_000);
            for n in 1..32 {
                let at = a.outro_beats[section + n].at_ms;
                in_rates.push(Rate { at_ms: (at - 140_000) as f64, speed: 2.0 * 500.0 / (at - out) as f64 - in_rates[n - 1].speed });
                out = at;
            }
            let ridden = TransitionPlan { in_rates, ..p };
            let sections = Sections::of(&a, &b);
            assert!(sections.aligned(&ridden), "{longer}");
            assert!(!sections.aligned(&cue(&ridden, 500)), "{longer}");
        }
    }

    #[test]
    fn a_deck_that_waits_is_counted_from_its_entrance() {
        let (a, _, p) = apart(500);
        let b = song(160_000, 500, 4, &[12_000], &[]);
        let sections = Sections::of(&a, &b);
        let after = |ms| TransitionPlan { in_delay_ms: ms, in_fade_start_ms: ms, in_fade_end_ms: ms + 1_000, ..p.clone() };
        assert_eq!([8_000, 6_000, 8_500].map(|ms| sections.aligned(&after(ms))), [true, false, false]);
    }
}
