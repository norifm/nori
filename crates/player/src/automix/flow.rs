//! What a shuffled queue plays next when AutoMix is on: of the next few songs, the one that mixes best with the song
//! before it. A smooth mix needs two tempos close together, and two songs drawn at random rarely have them (one pair in
//! six over a mixed library): looking [`LOOK`] songs ahead finds one for about half of them. A DJ brings nearly any two
//! together, but not equally well: best where neither is heard to change its tempo, and then where the mix is cleanest.

mod intro;
mod passage;

use intro::Intro;
use passage::Passage;
use super::plan::{at_end, at_start, bar_beats, bar_ms, camelot_dist, grid_ok, tempo_limit, tempo_reach, MAX_SKIP_MS};
use super::structure::harmony_fit;
use super::tempo::match_ratio;
use crate::types::{AutoMixSettings, Edge, MixStyle, TrackAnalysis};

/// The songs looked through for each next one. None is passed over more often than this.
pub const LOOK: usize = 10;
/// Audition three songs, or a fourth for a weak DJ shortlist.
/// Each can check one alternate arrangement on a musical conflict.
const TRIED: usize = 3;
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
        let carries = self.carries(next, s)?;
        if s.style == MixStyle::Smooth {
            return Some(carries);
        }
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
    if near.first().is_none_or(|w| w.passed >= LOOK) {
        return 0;
    }
    let mut fits: Vec<_> = near.iter().enumerate().filter(|(i, w)| *i == 0 || w.free)
        .filter_map(|(i, w)| Some((i, end.hopes(w.ends?, s)?, 0.0_f64))).collect();
    if s.style == MixStyle::Dj && fits.is_empty() {
        return end.closing.as_ref().map_or(0, |tail| tail.retry(near, worth));
    }
    fits.sort_by(|a, b| b.1.total_cmp(&a.1));
    if s.style == MixStyle::Dj && fits.len() > TRIED {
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
        let bonus = if s.style == MixStyle::Dj && score >= 1.2 && shortlist.len() > 1 {
            0.1 * continuation(i, near, s)
        } else { 0.0 };
        Some((i, score, score + bonus))
    }).max_by(|a, b| a.2.total_cmp(&b.2).then(a.1.total_cmp(&b.1)).then(b.0.cmp(&a.0)))
        .map(|(i, score, _)| (i, score));
    // The first song may have a good handoff despite a distant tempo.
    // Before moving it aside for a weak choice, use a vacant audition
    // slot to compare the two finished plans. Keep the same search cap.
    if s.style == MixStyle::Dj && shortlist.len() < TRIED && near[0].ends.is_some()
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
    if s.style != MixStyle::Dj || best >= 1.2 || fits.len() < TRIED { return pick; }
    // Preserve the one-deck reserve for particularly weak shortlists.
    // The two reserve paths share a single extra song.
    if best < 0.85 {
        let reserve = fits.iter().skip(TRIED).take_while(|(_, fit, _)| *fit > 0.0)
            .filter_map(|&(i, ..)| Some((i, end.opening(near[i].ends?)?)))
            .max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)));
        if let Some((i, _)) = reserve {
            return if worth(i).is_some_and(|score| score > (best + 0.55).max(1.2)) { i } else { pick };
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
        if worth(i).is_some_and(|score| score >= (best + 0.55).max(1.2)) { return i; }
    }
    pick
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
    fn the_likeliest_song_that_mixes_goes_first() {
        let (s, out) = (AutoMixSettings::default(), song(124.0, 1));
        let songs = [song(90.0, 1), song(128.0, 1), song(62.0, 1), song(125.0, 1)];
        let near = waiting(&songs);
        assert_eq!(next(&out, &near, &s, |i| (i == 2).then_some(-1.0)), 2, "half the tempo is the same beat");
        assert_eq!(next(&out, &near, &s, |i| Some([9.0, 5.0, 1.0, 4.0][i])), 1, "the best mix; the song out of reach is not asked about");
        assert_eq!(next(&out, &near, &s, |_| Some(2.0)), 1, "of mixes as good, the song first in turn");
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
        let (s, out) = (AutoMixSettings::default(), song(124.0, 1));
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
            AutoMixSettings::default(),
        ] {
            assert_eq!(check(settings, 1., Some(2.)), (0, vec![0, 1, 2]));
        }
        near[5].free = false;
        assert_eq!(next(&out, &near, &dj, |i| { assert!(i < 3); Some(1.) }), 0);
        track.intro_bars[0].repeat1 = Some(f32::NAN);
        assert!(Intro::of(&track).is_none());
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
