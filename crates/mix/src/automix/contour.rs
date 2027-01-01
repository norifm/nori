//! Evidence for a musical handoff that a single key for the record misses.
//! Run on the existing chroma frames, never on a playback buffer.
use super::{BeatSound, Features, chroma_of};
use super::beats::{EndRead, PART_SURE, Parts};
use crate::types::{BarProfile, Beat};

type Notes = [f32; 12];

fn centered(mut notes: Notes) -> Option<Notes> {
    let mean = notes.iter().sum::<f32>() / 12.0;
    for v in &mut notes { *v -= mean; }
    let norm = notes.iter().map(|x| x * x).sum::<f32>().sqrt();
    (norm >= 0.1).then(|| notes.map(|x| x / norm))
}

/// A chord's other third has to stay under this share of its own.
const OTHER_THIRD: f32 = 0.65;

/// Correlation with the 36 centered binary chord templates. A bare
/// fifth, an ambiguous third or a close runner-up should abstain.
fn template(notes: &Notes) -> Option<u8> {
    let c = centered(*notes)?;
    let mut best = (0.0, 0);
    let mut runner = 0.0_f32;
    for root in 0..12 {
        let v = |i: usize| c[(root + i) % 12];
        for (offset, third, seventh) in [(0, 4, false), (12, 3, false), (24, 4, true)] {
            if v(0).min(v(third)).min(v(7)) < 0.10 || v(7 - third) > v(third) * OTHER_THIRD { continue; }
            let triad = v(0) + v(third) + v(7);
            let score = if seventh {
                if v(10) < 0.10 { continue; }
                (triad + v(10)) / (4.0_f32 * 8.0 / 12.0).sqrt()
            } else { triad / 1.5 };
            if score > best.0 {
                runner = best.0;
                best = (score, root as u8 + 1 + offset);
            } else { runner = runner.max(score); }
        }
    }
    (best.0 >= 0.78 && best.0 - runner >= 0.06).then_some(best.1)
}

/// A beat this far under the bar's loudest is only its echo.
const ECHO_DB: f32 = 12.0;

/// The chord a bar states, or 0. A handoff meets it at a bar line, so
/// its first and last beats have to state it. One beat between may be
/// unclear, but none may state another chord.
pub(super) fn chord(notes: &Notes, beats: &[BeatSound]) -> u8 {
    let Some(code) = template(notes) else { return 0 };
    // Taking off the mean makes the quieter of two thirds look weaker than
    // it sounds. With both this close the bar is neither major nor minor.
    let third = if (13..=24).contains(&code) { 3 } else { 4 };
    let note = |i: usize| notes[(code as usize - 1 + i) % 12];
    if note(7 - third) > note(third) * OTHER_THIRD { return 0; }
    let loudest = beats.iter().map(|beat| beat.level_db).fold(f32::MIN, f32::max);
    let mut agree = 0;
    for (i, beat) in beats.iter().enumerate() {
        let states = match template(&beat.chroma) {
            Some(other) if other != code => return 0,
            Some(_) => beat.level_db >= loudest - ECHO_DB,
            None => false,
        };
        if states { agree += 1; } else if i == 0 || i + 1 == beats.len() { return 0; }
    }
    if agree >= 2 && 3 * agree >= 2 * beats.len() { code } else { 0 }
}

const PHRASE: usize = 4;
/// Each bar is also compared in this many parts.
const PARTS: usize = 4;
/// How far a measured bar line may be off the song's grid, in bars.
const OFF_GRID: f64 = 0.05;

fn similar(a: &Notes, b: &Notes) -> f32 { a.iter().zip(b).map(|(x, y)| x * y).sum() }

#[derive(Default)]
struct Bar {
    notes: Notes,
    /// None where no note stands out.
    parts: [Option<Notes>; PARTS],
    /// The bars or downbeats known at an end put this one elsewhere.
    moved: bool,
}

impl Bar {
    fn alike(&self, other: &Bar) -> bool { similar(&self.notes, &other.notes) >= 0.88 }

    /// The same notes in the same order. The song's grid runs through
    /// the middle unchecked. A window that starts a beat late or takes in
    /// a bar of another length can still hold much the same notes.
    fn repeats(&self, other: &Bar) -> bool {
        if self.moved || other.moved || !self.alike(other) { return false; }
        let mut unclear = 0;
        for pair in self.parts.iter().zip(&other.parts) {
            match pair {
                (Some(a), Some(b)) if similar(a, b) < 0.6 => return false,
                (Some(_), None) | (None, Some(_)) => unclear += 1,
                _ => {}
            }
        }
        unclear <= 1
    }
}

/// Compare against distant sections on the same grid. A repeated bed
/// alone says little about where a musical thought begins or ends.
fn distinct_return(song: &[Bar], i: usize) -> bool {
    let Some(phrase) = song.get(i..i + PHRASE) else { return false };
    if !phrase.windows(2).any(|p| similar(&p[0].notes, &p[1].notes) < 0.55) { return false; }
    let mut found = false;
    for (j, other) in song.windows(PHRASE).enumerate() {
        if i == j || !phrase.iter().zip(other).all(|(a, b)| a.alike(b)) { continue; }
        // A loop close by counts even where its bars are off the grid.
        if i.abs_diff(j) < 8 { return false; }
        found |= phrase.iter().zip(other).all(|(a, b)| a.repeats(b));
    }
    found
}

/// Whether the bars or downbeats known at an end start or finish bar `i`
/// of the song's grid somewhere else. They tell nothing past their reach.
fn moved(starts: impl Iterator<Item = f64> + Clone, i: usize) -> bool {
    let i = i as f64;
    let near = |at: f64| starts.clone().any(|s| (s - at).abs() < OFF_GRID);
    let (first, last) = starts.clone().fold((f64::MAX, f64::MIN), |(lo, hi), s| (lo.min(s), hi.max(s)));
    let reached = |at: f64| (first - OFF_GRID..=last + OFF_GRID).contains(&at);
    [i, i + 1.0].into_iter().any(|at| reached(at) && !near(at)) || starts.clone().any(|s| s > i + OFF_GRID && s < i + 1.0 - OFF_GRID)
}

/// The least change in the sound that can start a phrase.
const SOUND_CHANGE: f32 = 0.18;

/// What the rhythm model tells of one end.
pub(super) struct Heard<'a> {
    /// How much the sound changes as each bar starts. The bars hold the
    /// model's own reading by now.
    sound: Vec<f32>,
    parts: &'a Parts,
    /// The end's final beats; none where the model had no say in them.
    beats: &'a [Beat],
}

impl<'a> Heard<'a> {
    pub(super) fn new(sound: Vec<f32>, read: &'a EndRead, beats: &'a [Beat]) -> Self {
        Self { sound, parts: &read.parts, beats: if read.has_beats() { beats } else { &[] } }
    }
}

/// Whether a phrase may start at bar `k`. A change in the sound or a
/// part the model hears is enough, as a tune can come back over a steady
/// band. A surer part inside the four bars is where the phrase starts.
fn opens(bars: &[BarProfile], heard: Option<&Heard>, k: usize) -> bool {
    let part = |bar: &BarProfile| heard.and_then(|h| h.parts.at(bar.start_ms)).unwrap_or(0.0);
    let own = part(&bars[k]);
    let sound = heard.map_or(bars[k].change, |h| h.sound[k]);
    (k == 0 || sound >= SOUND_CHANGE || own >= PART_SURE)
        && !bars[k + 1..].iter().take(PHRASE - 1).map(part).any(|later| later >= PART_SURE && later > own)
}

/// Mark the phrases at both ends that also occur elsewhere in the song.
/// `None` for an end the model has not read.
pub(super) fn returns(f: &Features, song: (f64, f64), bar_s: f64, ends: [(&mut [BarProfile], Option<Heard>); 2]) {
    let Some(first) = ends[0].0.first() else { return };
    let start = first.start_ms as f64 / 1000.0;
    let count = (song.1 - start) / bar_s;
    if !(1.0..=5.0).contains(&bar_s) || !(11.99..=512.0).contains(&count) || start < song.0 - 0.001 { return; }
    let place = |ms: i64| (ms as f64 / 1000.0 - start) / bar_s;
    let bars: Vec<_> = (0..(count + 0.001) as usize).map(|i| {
        let at = start + i as f64 * bar_s;
        let part = bar_s / PARTS as f64;
        Bar {
            notes: centered(chroma_of(f, at, at + bar_s)).unwrap_or_default(),
            parts: core::array::from_fn(|k| centered(chroma_of(f, at + k as f64 * part, at + (k + 1) as f64 * part))),
            moved: ends.iter().any(|(bars, heard)| {
                let beats = heard.as_ref().map_or(&[][..], |h| h.beats);
                moved(bars.iter().map(|bar| place(bar.start_ms)), i) || moved(beats.iter().filter(|b| b.downbeat).map(|b| place(b.at_ms)), i)
            }),
        }
    }).collect();
    for (end, heard) in ends {
        let mut next = 0;
        for k in 0..end.len() {
            if k < next || end[k].level_db < -8.0 || !opens(end, heard.as_ref(), k) { continue; }
            let pos = place(end[k].start_ms);
            if pos >= 0.0 && pos <= count && (pos - pos.round()).abs() < OFF_GRID && distinct_return(&bars, pos.round() as usize) {
                end[k].reprise = true;
                next = k + PHRASE;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::automix::analysis;

    fn tones(root: usize, intervals: &[usize]) -> Notes {
        let mut v = [0.0; 12];
        for &i in intervals { v[(root + i) % 12] = 1.0 / intervals.len() as f32; }
        v
    }

    #[test]
    fn hears_a_stable_third_and_seventh_in_every_key() {
        for root in 0..12 {
            for (offset, intervals) in [(1, &[0,4,7][..]), (13, &[0,3,7]), (25, &[0,4,7,10])] {
                let v = tones(root, intervals);
                let mut beats: [_; 4] = std::array::from_fn(|_| BeatSound { chroma: v, timbre: [0.0; analysis::EDGE_BANDS], level_db: -12.0 });
                assert_eq!(chord(&v, &beats), offset + root as u8);
                beats[3].chroma = tones(root + 2, intervals);
                assert_eq!(chord(&v, &beats), 0);
            }
        }
        for v in [tones(0, &[0,7]), tones(0, &[0,3,4,7]), [0.0; 12], [1.0/12.0; 12]] {
            assert_eq!(template(&v), None);
        }
    }

    /// The chord heard in one held sound of MIDI notes and their levels.
    fn heard(notes: &[(usize, f64)]) -> u8 {
        const RATE: f64 = 22_050.0;
        let mut pcm = vec![0.0f32; (3.0 * RATE) as usize];
        for &(midi, level) in notes {
            for h in 1..=4 {
                let turn = std::f64::consts::TAU * 440.0 * ((midi as f64 - 69.0) / 12.0).exp2() * h as f64 / RATE;
                for (i, v) in pcm.iter_mut().enumerate() { *v += (0.05 * level / h as f64 * (turn * i as f64).sin()) as f32; }
            }
        }
        let mut analyzer = analysis::Analyzer::new(RATE as u32, 3_000);
        analyzer.feed(&pcm);
        let f = analyzer.take_features();
        let beats: [_; 4] = std::array::from_fn(|k| crate::automix::beat_sound(&f, 0.5 * (k + 1) as f64, 0.5 * (k + 2) as f64));
        chord(&chroma_of(&f, 0.5, 2.5), &beats)
    }

    #[test]
    fn two_close_thirds_are_neither_major_nor_minor() {
        for root in 60..72 {
            let own = (root % 12) as u8;
            let with = |major: f64, minor: f64| heard(&[(root, 1.0), (root + 3, minor), (root + 4, major), (root + 7, 1.0)]);
            assert_eq!((with(1.0, 0.0), with(0.0, 1.0)), (own + 1, own + 13), "one third over {root}");
            assert_eq!((with(1.0, 0.75), with(0.75, 1.0)), (0, 0), "both thirds over {root}");
        }
    }

    #[test]
    fn a_return_needs_contrast_distance_and_four_complete_bars() {
        let mut f = analysis::Analyzer::new(44_100, 32_000).take_features();
        f.chroma_t0 = 0.0;
        f.chroma_step = 2.0;
        f.chroma = (0..16).map(|i| tones(if !(4..12).contains(&i) { i % 4 } else { 9 }, &[0])).collect();
        let bars = |i: i64| [BarProfile { start_ms: i * 2_000, ..Default::default() }];
        let (mut intro, mut outro) = (bars(0), bars(12));
        returns(&f, (0.0, 32.0), 2.0, [(&mut intro, None), (&mut outro, None)]);
        assert!(intro[0].reprise && outro[0].reprise);
        let mut fresh = bars(0);
        returns(&f, (0.0, 30.0), 2.0, [(&mut fresh, None), (&mut [], None)]);
        assert!(!fresh[0].reprise);
        f.chroma.copy_within(0..4, 4);
        returns(&f, (0.0, 32.0), 2.0, [(&mut fresh, None), (&mut [], None)]);
        assert!(!fresh[0].reprise);
    }

    fn beats(chords: [Notes; 4]) -> [BeatSound; 4] {
        chords.map(|chroma| BeatSound { chroma, timbre: [0.0; analysis::EDGE_BANDS], level_db: -12.0 })
    }

    #[test]
    fn a_chord_has_to_hold_at_both_bar_lines() {
        let g = tones(7, &[0, 4, 7, 10]);
        let flat = [1.0 / 12.0; 12];
        assert_eq!(chord(&g, &beats([g, g, flat, g])), 32, "a drum fill inside the bar");
        assert_eq!(chord(&g, &beats([g, g, g, flat])), 0, "gone before the next downbeat");
        assert_eq!(chord(&g, &beats([flat, g, g, g])), 0, "a late chord is no downbeat");
    }

    #[test]
    fn a_stab_and_its_echo_are_not_a_held_chord() {
        let g = tones(7, &[0, 4, 7, 10]);
        let mut sounds = beats([g; 4]);
        for (beat, db) in sounds.iter_mut().zip([-10.0, -26.0, -32.0, -38.0]) { beat.level_db = db; }
        assert_eq!(chord(&g, &sounds), 0);
        for (beat, db) in sounds.iter_mut().zip([-10.0, -14.0, -12.0, -16.0]) { beat.level_db = db; }
        assert_eq!(chord(&g, &sounds), 32);
    }

    /// A phrase of four chords from `at` seconds in eighth-second frames.
    /// The rest is one held note.
    fn phrases(at: &[(f64, f64)]) -> Features {
        let mut f = analysis::Analyzer::new(44_100, 32_000).take_features();
        (f.chroma_t0, f.chroma_step) = (0.0, 0.125);
        f.chroma = (0..320).map(|k| {
            let t = k as f64 * 0.125;
            let root = at.iter().find(|(from, bar)| (*from..from + 4.0 * bar).contains(&t)).map(|(from, bar)| [0, 5, 9, 7][((t - from) / bar) as usize]);
            root.map_or(tones(2, &[0]), |root| tones(root, &[0, 4, 7]))
        }).collect();
        f
    }

    fn profile(starts: &[i64]) -> Vec<BarProfile> {
        starts.iter().map(|&start_ms| BarProfile { start_ms, change: 0.5, ..Default::default() }).collect()
    }

    fn marked(f: &Features, intro: &[i64], outro: &[i64]) -> (Vec<i64>, Vec<i64>) {
        let (mut intro, mut outro) = (profile(intro), profile(outro));
        returns(f, (0.0, 40.0), 2.0, [(&mut intro, None), (&mut outro, None)]);
        let starts = |bars: &[BarProfile]| bars.iter().filter(|b| b.reprise).map(|b| b.start_ms).collect();
        (starts(&intro), starts(&outro))
    }

    const FIRST: [i64; 6] = [0, 2_000, 4_000, 6_000, 8_000, 10_000];
    const LAST: [i64; 5] = [30_000, 32_000, 34_000, 36_000, 38_000];

    #[test]
    fn a_return_is_compared_bar_for_bar() {
        let f = phrases(&[(0.0, 2.0), (32.0, 2.0)]);
        assert_eq!(marked(&f, &FIRST, &LAST), (vec![0], vec![32_000]));
        // The song grid runs on at one speed. The bars measured at the
        // ends say where it no longer holds.
        for (what, outro) in [
            ("a late bar", [30_000, 32_000, 34_000, 36_300, 38_000]),
            ("a missing bar line", [30_000, 32_000, 34_000, 38_000, 40_000]),
            ("half a bar off", [29_000, 31_000, 33_000, 35_000, 37_000]),
            ("bars counted twice as fast", [32_000, 33_000, 34_000, 35_000, 36_000]),
            ("bars counted half as fast", [28_000, 32_000, 36_000, 40_000, 44_000]),
        ] {
            assert_eq!(marked(&f, &FIRST, &outro), (vec![], vec![]), "{what}");
        }
        for (what, intro) in [
            ("a short second bar", [0, 2_000, 3_500, 5_500, 7_500, 9_500]),
            ("a long last bar", [0, 2_000, 4_000, 6_000, 8_500, 10_500]),
            ("half time after two bars", [0, 2_000, 4_000, 8_000, 12_000, 16_000]),
        ] {
            assert_eq!(marked(&f, &intro, &LAST).0, vec![], "{what}");
        }
    }

    #[test]
    fn a_phrase_off_the_beat_or_at_another_speed_is_no_return() {
        // Nothing measured the bars in the middle of the song. The notes
        // inside each bar have to come in the same order.
        for (what, at, bar) in [("a beat late", 20.5, 2.0), ("a beat early", 19.5, 2.0), ("half a bar late", 21.0, 2.0), ("half time", 20.0, 4.0), ("double time", 20.0, 1.0)] {
            assert_eq!(marked(&phrases(&[(0.0, 2.0), (at, bar)]), &FIRST, &[]).0, vec![], "{what}");
        }
        assert_eq!(marked(&phrases(&[(0.0, 2.0), (20.0, 2.0)]), &FIRST, &[]).0, vec![0]);
        assert_eq!(marked(&phrases(&[(0.0, 2.0), (20.125, 2.0)]), &FIRST, &[]).0, vec![0], "a loose player");
        let mut turned = phrases(&[(0.0, 2.0), (20.0, 2.0)]);
        for bar in turned.chroma.chunks_mut(16) { bar[..8].iter_mut().for_each(|v| v[11] += 0.2); }
        assert_eq!(marked(&turned, &FIRST, &[]).0, vec![0]);
        for bar in turned.chroma[160..224].chunks_mut(16) { bar.rotate_left(8); }
        assert_eq!(marked(&turned, &FIRST, &[]).0, vec![0], "a passing note may move");
        // The same notes in another order are another tune.
        let mut tune = phrases(&[]);
        for (k, v) in tune.chroma.iter_mut().enumerate() {
            let (bar, part) = (k / 16, k % 16 / 8);
            if bar < 4 { *v = tones([[0, 4], [5, 9], [7, 11], [2, 6]][bar][part], &[0]); }
            if (10..14).contains(&bar) { *v = tones([[4, 0], [9, 5], [11, 7], [6, 2]][bar - 10][part], &[0]); }
        }
        assert_eq!(marked(&tune, &FIRST, &[]).0, vec![], "the melody runs backwards");
    }

    /// The marks at the start of `f`, in bars of two seconds, once the
    /// model has read `parts` (a bar and how sure) and these downbeats.
    fn marked_after(f: &Features, sound: f32, parts: &[(usize, f32)], downbeats: &[i64]) -> Vec<i64> {
        let mut intro = profile(&FIRST);
        let mut read = EndRead::default();
        if !parts.is_empty() { read.parts.sure = vec![Some(0.02); 600]; }
        for &(bar, sure) in parts { read.parts.sure[bar * 100] = Some(sure); }
        read.beats = downbeats.iter().flat_map(|&at| (0..4).map(move |i| Beat { at_ms: at + 500 * i, downbeat: i == 0, sure: true })).collect();
        let heard = Heard::new(vec![sound; intro.len()], &read, &read.beats);
        returns(f, (0.0, 40.0), 2.0, [(&mut intro, Some(heard)), (&mut [], None)]);
        intro.iter().filter(|b| b.reprise).map(|b| b.start_ms).collect()
    }

    #[test]
    fn a_part_the_model_hears_places_the_phrase() {
        // The same two bars lead into the tune and out of it both times,
        // so the bars from the very start and its end come back as well.
        let f = phrases(&[(4.0, 2.0), (28.0, 2.0)]);
        assert_eq!(marked(&f, &FIRST, &[]).0, vec![0, 8_000], "the sound alone");
        assert_eq!(marked_after(&f, 0.5, &[], &[]), vec![0, 8_000], "nothing read");
        assert_eq!(marked_after(&f, 0.5, &[(2, 0.9)], &[]), vec![4_000], "the part starts inside those four bars");
        assert_eq!(marked_after(&f, 0.0, &[(2, 0.9)], &[]), vec![4_000], "over a steady sound");
        assert_eq!(marked_after(&f, 0.5, &[(0, 0.9), (2, 0.5)], &[]), vec![0, 8_000], "a less sure part inside");
        assert_eq!(marked_after(&f, 0.5, &[(2, 0.2)], &[]), vec![0, 8_000], "too unsure to tell");
        assert_eq!(marked_after(&f, 0.5, &[(4, 0.9)], &[]), vec![0, 8_000], "the next phrase starts after four bars");
        // The part has to come back too.
        assert_eq!(marked_after(&phrases(&[(0.0, 2.0), (32.0, 2.0)]), 0.5, &[(1, 0.9)], &[]), vec![]);
    }

    #[test]
    fn a_phrase_starts_on_the_final_downbeats() {
        let f = phrases(&[(0.0, 2.0), (20.0, 2.0)]);
        let late = |ms: i64| FIRST.map(|at| at + ms).to_vec();
        for (what, downbeats) in [("the same bars", late(0)), ("a loose player", late(40)), ("another tempo after it", vec![0, 2_000, 4_000, 6_000, 8_000, 9_500])] {
            assert_eq!(marked_after(&f, 0.5, &[(0, 0.9)], &downbeats), vec![0], "{what}");
        }
        for (what, downbeats) in [
            ("a beat late", late(500)),
            ("half a bar late", late(1_000)),
            ("twice as fast", (0..11).map(|i| 1_000 * i).collect()),
            ("half as fast", vec![0, 4_000, 8_000, 12_000, 16_000, 20_000]),
            ("a short bar inside", vec![0, 2_000, 3_500, 5_500, 7_500, 9_500]),
        ] {
            assert_eq!(marked_after(&f, 0.5, &[(0, 0.9)], &downbeats), vec![], "{what}");
        }
        assert_eq!(marked_after(&f, 0.5, &[(0, 0.9)], &[1_000]), vec![0], "too few beats to have a say");
    }

    #[test]
    fn a_whole_song_is_marked_on_its_final_bars() {
        use crate::automix::{beats::{EndGrid, Parts}, finish, finish_read, synth::Synth};
        // Sixteen bars that come round, in two-second bars from 0.25 s.
        let chords = [0, 5, 9, 7, 2, 10, 3, 8, 1, 6, 11, 4, 9, 2, 7, 0].map(|root| (root, false)).to_vec();
        let x = Synth { secs: 96.0, chords, ..Synth::new(120.0) }.render();
        let features = || {
            let mut a = analysis::Analyzer::new(44_100, 96_000);
            a.feed(&x);
            a.take_features()
        };
        let marks = |bars: &[BarProfile]| -> Vec<i64> { bars.iter().filter(|b| b.reprise).map(|b| b.start_ms).collect() };
        let own = finish("s", &features()).track;
        assert!(!marks(&own.intro_bars).is_empty() && !marks(&own.outro_bars).is_empty());
        let unread = finish_read("s", features(), &EndRead::default(), &EndRead::default());
        assert_eq!((&unread.intro_bars, &unread.outro_bars), (&own.intro_bars, &own.outro_bars), "nothing read");

        // Both ends as the model reads them: bars from beat `first` on,
        // a part at beat `part`, and a grid or only the beats.
        let read = |from: i64, first: i64, part: i64, steady: bool| {
            let at = |i: i64| 250 + 500 * i;
            let grid = EndGrid { bpm: 120.0, offset_ms: 250.0, downbeat_phase: first as i32, confidence: 1.0, stability: 1.0, beats_per_bar: 4, ..Default::default() };
            let mut parts = Parts { from_ms: at(from), sure: vec![Some(0.02); 2_000] };
            parts.sure[(part - from) as usize * 25] = Some(0.95);
            EndRead {
                grid: steady.then_some(grid),
                beats: (from..from + 80).map(|i| Beat { at_ms: at(i), downbeat: i % 4 == first, sure: true }).collect(),
                parts,
                ..Default::default()
            }
        };
        let near = |bars: &[BarProfile], ms: i64| marks(bars).iter().any(|at| at.abs_diff(ms) <= 40);
        let track = finish_read("s", features(), &read(0, 0, 8, true), &read(104, 0, 136, true));
        assert!(near(&track.intro_bars, 4_250) && !near(&track.intro_bars, 250), "{:?}", marks(&track.intro_bars));
        assert!(near(&track.outro_bars, 68_250), "{:?}", marks(&track.outro_bars));
        // The beats alone move the bar lines, and the bars stay where the
        // sound put them.
        let track = finish_read("s", features(), &read(0, 2, 10, false), &read(104, 2, 138, false));
        assert!(track.intro_bars[0].start_ms.abs_diff(250) <= 40 && track.intro_beats.iter().any(|b| b.downbeat && b.at_ms.abs_diff(1_250) <= 40));
        assert_eq!((marks(&track.intro_bars), marks(&track.outro_bars)), (vec![], vec![]));
    }

    #[test]
    fn missing_notes_never_make_a_return() {
        let mut f = phrases(&[(0.0, 2.0), (20.0, 2.0)]);
        f.chroma[176..192].fill([0.0; 12]);
        assert!(!marked(&f, &FIRST, &[]).0.contains(&0));
        f.chroma.truncate(176);
        assert!(!marked(&f, &FIRST, &[]).0.contains(&0));
    }
}
