//! What a shuffled queue plays next when AutoMix is on: of the next few songs, the one that mixes best with the song
//! before it. A smooth mix needs two tempos close together, and two songs drawn at random rarely have them (one pair in
//! six over a mixed library): looking [`LOOK`] songs ahead finds one for about half of them. A DJ brings nearly any two
//! together, but not equally well, and how close their tempos and keys are says nothing of how well.

use super::plan::{at_end, at_start, bar_beats, bar_ms, camelot_dist, grid_ok, tempo_limit, tempo_reach, MAX_SKIP_MS};
use super::structure::harmony_fit;
use super::tempo::match_ratio;
use crate::types::{AutoMixSettings, MixStyle, TrackAnalysis};

/// The songs looked through for each next one. None is passed over more often than this.
pub const LOOK: usize = 10;
/// The likeliest of them tried in full, at most. Planning a DJ's mix keeps a phone busy for 80 ms, or half a second on
/// its slow cores, and all ten tried make the order no better.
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
}

impl Ends {
    pub fn of(a: &TrackAnalysis) -> Ends {
        let bare = |x: TrackAnalysis| TrackAnalysis { intro_bars: Vec::new(), outro_bars: Vec::new(), intro_beats: Vec::new(), outro_beats: Vec::new(), ..x };
        let steady = |x: &TrackAnalysis, from: i64, to: i64| grid_ok(x) && (to <= 0 || (to - from) as f64 >= STEADY_BARS * bar_ms(x));
        let start = at_start(a).0;
        let end = at_end(a).0;
        Ends {
            start: (steady(&start, start.intro_grid_from_ms, start.intro_grid_to_ms) && start.intro_grid_from_ms - start.silence_start_ms <= MAX_SKIP_MS).then(|| bare(start)),
            end: (steady(&end, end.outro_grid_from_ms, end.outro_grid_to_ms) && (end.outro_grid_to_ms <= 0 || end.silence_end_ms - end.outro_grid_to_ms <= MAX_SKIP_MS)).then(|| bare(end)),
        }
    }

    /// How likely `next` mixes in over this song's end on the beat, 0 to 1: the closer their tempos and keys the
    /// likelier; None where it cannot.
    pub fn carries(&self, next: &Ends, s: &AutoMixSettings) -> Option<f64> {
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

    /// How soon `next` is tried after this song, the higher the sooner; None where the two cannot be on one beat.
    fn hopes(&self, next: &Ends, s: &AutoMixSettings) -> Option<f64> {
        let carries = self.carries(next, s)?;
        if s.style == MixStyle::Smooth {
            return Some(carries);
        }
        // This song brought down to a slower one is what a DJ's listeners like most (`plan::worth`). Up to the limit the
        // next song alone changes its speed.
        let slower = match_ratio(self.end.as_ref()?.bpm, next.start.as_ref()?.bpm) - 1.0;
        Some(if slower > tempo_limit(s) { 1.0 } else { 0.0 })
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

/// Which of `near`, the next songs in their shuffled order, plays after the song ending in `end`: of the few likeliest to
/// mix well the one whose mix is worth the most (`worth`, None for one not on the beat), else the first in turn. A song
/// that has waited long enough goes first.
pub fn next(end: &Ends, near: &[Waiting], s: &AutoMixSettings, worth: impl Fn(usize) -> Option<f64>) -> usize {
    if near.first().is_none_or(|w| w.passed >= LOOK) {
        return 0;
    }
    let mut fits: Vec<(usize, f64)> = near.iter().enumerate().filter(|(i, w)| *i == 0 || w.free).filter_map(|(i, w)| Some((i, end.hopes(w.ends?, s)?))).collect();
    fits.sort_by(|a, b| b.1.total_cmp(&a.1));
    let worth = |&(i, _): &(usize, f64)| Some((i, worth(i)?));
    fits.iter().take(TRIED).filter_map(worth).max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0))).map_or(0, |f| f.0)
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
    fn a_dj_tries_the_slower_songs_first() {
        let (style, out) = (MixStyle::Dj, song(124.0, 1));
        let s = AutoMixSettings { max_transition_s: style.longest_s() as f32, max_tempo_change_pct: style.tempo_pct(), style, ..Default::default() };
        let songs = [song(124.0, 1), song(150.0, 1), song(125.0, 1), song(118.0, 1), song(100.0, 6), song(52.0, 6)];
        let near = waiting(&songs);
        let tried = std::cell::RefCell::new(Vec::new());
        assert_eq!(next(&out, &near, &s, |i| { tried.borrow_mut().push(i); Some([1.0, 9.0, 9.0, 9.0, 1.4, 1.2][i]) }), 4, "the best of those tried");
        assert_eq!(*tried.borrow(), [4, 5, 0], "slower by more than one song's stretch, then in turn; the keys do not matter");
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
