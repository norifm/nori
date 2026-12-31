//! Which beat grid each end of a song can be mixed on, and how far it holds.
use super::*;

/// The fastest tempo a stored grid may have and still be taken for one.
pub(super) const MAX_BPM: f64 = 1_000.0;
/// Positions beyond this (ms, a hundred hours) are corrupt.
pub(crate) const MAX_MS: f64 = 3.6e8;

/// Whether every number a plan uses is finite and in range. A corrupt row is ignored rather than planned into
/// nonsense or a panic on the engine thread.
pub(super) fn sound(a: &TrackAnalysis) -> bool {
    let tempo = |b: f64| b == 0.0 || (1.0..=MAX_BPM).contains(&b);
    let place = |ms: f64| ms.is_finite() && ms.abs() <= MAX_MS;
    let whole = |ms: i64| (ms as f64).abs() <= MAX_MS;
    let share = |v: f32| v.is_finite();
    [a.bpm, a.intro_bpm, a.outro_bpm].into_iter().all(tempo)
        && a.intro_bars.iter().chain(&a.outro_bars).all(|b| whole(b.start_ms) && [b.level_db, b.low_db, b.pulse, b.voice, b.change].into_iter().all(share))
        && a.intro_beats.iter().chain(&a.outro_beats).all(|b| whole(b.at_ms))
        && [a.beat_offset_ms, a.intro_beat_offset_ms, a.outro_beat_offset_ms].into_iter().all(place)
        && [a.duration_ms, a.silence_start_ms, a.silence_end_ms, a.mixramp_start_ms, a.mixramp_end_ms, a.intro_end_ms, a.outro_start_ms, a.drop_ms, a.exit_ms, a.gap_ms, a.gap_end_ms,
            a.vocal_start_ms, a.vocal_end_ms, a.stop_ms, a.last_drop_ms, a.intro_grid_from_ms, a.intro_grid_to_ms, a.outro_grid_from_ms, a.outro_grid_to_ms]
            .into_iter()
            .all(whole)
        && [
            a.bpm_confidence,
            a.stability,
            a.downbeat_confidence,
            a.lufs,
            a.key_confidence,
            a.outro_centroid,
            a.intro_centroid,
            a.outro_bpm_confidence,
            a.outro_stability,
            a.intro_bpm_confidence,
            a.intro_stability,
            a.drop_runup_tonal_db,
        ]
        .into_iter()
        .all(share)
}

/// Use four beats when the meter is unknown.
pub(in crate::automix) fn bar_beats(a: &TrackAnalysis) -> i64 {
    i64::from(super::super::end_meter(a, 0))
}

/// Bar starts of one end, counted on its constant grid. One count over a minute can be a beat or two out by the time it
/// reaches the mix: a drifting band slips a beat against the grid and a song can drop one. The bar starts stored around
/// a place then say where the bar really is.
pub(super) struct Bars<'a> {
    pub(super) offset: f64,
    pub(super) beat: f64,
    pub(super) meter: i64,
    pub(super) phase: i64,
    pub(super) heard: &'a [crate::types::Beat],
}

/// Bars either side of a place whose stored starts are asked, and the fewest that can move the count.
pub(super) const LOCAL_BARS: f64 = 3.0;
pub(super) const LOCAL_STARTS: usize = 3;

impl<'a> Bars<'a> {
    pub(super) fn new(song: &TrackAnalysis, heard: &'a [crate::types::Beat], beat: f64) -> Self {
        Bars { offset: song.beat_offset_ms, beat, meter: bar_beats(song), phase: i64::from(song.downbeat_phase), heard }
    }

    /// The end of an outgoing song, on beats of `beat` ms.
    pub(super) fn leaving(a: &'a TrackAnalysis, beat: f64) -> Self {
        Self::new(a, &a.outro_beats, beat)
    }

    /// The opening of an incoming one.
    pub(super) fn entering(b: &'a TrackAnalysis, beat: f64) -> Self {
        Self::new(b, &b.intro_beats, beat)
    }

    pub(super) fn at(&self, n: i64) -> f64 {
        self.offset + n as f64 * self.beat
    }

    /// The beat of the bar that starts one around `t`, when enough of the starts stored there say so: two in three on
    /// the same beat. Starts between two beats of the grid are at another tempo or off it, and say nothing.
    pub(super) fn heard_phase(&self, t: f64) -> Option<i64> {
        const MOST: usize = 16;
        if self.meter as usize > MOST {
            return None;
        }
        let reach = LOCAL_BARS * self.meter as f64 * self.beat;
        let from = self.heard.partition_point(|x| (x.at_ms as f64) < t - reach);
        let mut votes = [0usize; MOST];
        for x in self.heard[from..].iter().take_while(|x| x.at_ms as f64 <= t + reach).filter(|x| x.downbeat) {
            let n = (x.at_ms as f64 - self.offset) / self.beat;
            if (n - n.round()).abs() <= 0.25 {
                votes[(n.round() as i64).rem_euclid(self.meter) as usize] += 1;
            }
        }
        let total: usize = votes.iter().sum();
        let (phase, &most) = votes.iter().enumerate().max_by_key(|v| v.1)?;
        (most >= LOCAL_STARTS && 3 * most >= 2 * total).then_some(phase as i64)
    }

    /// That beat, or the whole end's own count.
    pub(super) fn local_phase(&self, t: f64) -> i64 {
        self.heard_phase(t).unwrap_or(self.phase.rem_euclid(self.meter))
    }

    /// The last bar start at or before `t`.
    pub(super) fn before(&self, t: f64) -> f64 {
        let n = ((t - self.offset) / self.beat).floor() as i64;
        self.at(n - (n - self.local_phase(t)).rem_euclid(self.meter))
    }

    /// The first bar start from `t` (a quarter beat early still counts).
    pub(super) fn from(&self, t: f64) -> f64 {
        let n = ((t - self.offset) / self.beat - 0.25).ceil() as i64;
        self.at(n + (self.local_phase(t) - n).rem_euclid(self.meter))
    }

    /// The bar start `bars` bars back from the one at `last`.
    pub(super) fn back(&self, last: f64, bars: i64) -> f64 {
        if bars == 0 { last } else { self.near(last - (bars * self.meter) as f64 * self.beat) }
    }

    /// Round to a beat before choosing the nearest bar. A cue up to
    /// half a beat before the midpoint can still take the later bar.
    pub(super) fn near(&self, t: f64) -> f64 {
        let n = ((t - self.offset) / self.beat).round() as i64;
        let ahead = (self.local_phase(t) - n).rem_euclid(self.meter);
        self.at(n + if 2 * ahead > self.meter { ahead - self.meter } else { ahead })
    }
}

pub(in crate::automix) fn grid_ok(a: &TrackAnalysis) -> bool {
    a.bpm > 0.0 && a.bpm.is_finite() && a.bpm_confidence >= MIN_BPM_CONFIDENCE && a.stability >= MIN_STABILITY
}

/// `a` with its grid replaced by the one measured over one end: live bands drift and songs change tempo, so
/// the whole-song grid is wrong at the ends. The end's grid wins unless only the whole-song grid is usable; `None`
/// keeps the whole-song grid. `meter` is the end's own metre (Beat This!), 0 for none.
pub(super) fn with_grid(a: &TrackAnalysis, bpm: f64, confidence: f32, offset_ms: f64, stability: f32, phase: i32, meter: i32) -> Option<TrackAnalysis> {
    if !bpm.is_finite() || bpm <= 0.0 {
        return None;
    }
    let beats_per_bar = super::super::end_meter(a, meter);
    let w = TrackAnalysis { bpm, bpm_confidence: confidence, beat_offset_ms: offset_ms, stability, downbeat_phase: phase, beats_per_bar, ..a.clone() };
    (grid_ok(&w) || !grid_ok(a)).then_some(w)
}

/// Where the grid a song is mixed on at one end comes from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::automix) enum Gridded {
    /// A constant grid measured over the end (or over the whole song).
    Measured,
    /// The end's beats ([`Curve`]): a beat-matched mix on it must lock to them beat by beat.
    Beats,
}

/// Beats of the curve a grid drawn from it spans, bars: the bars next to the mix.
pub(super) const CURVE_GRID_BARS: usize = 4;
/// Two tempos this close (a share) are the same, at some level.
pub(super) const LEVEL_SLACK: f64 = 0.04;

/// How `bpm` counts the beats of `other`, when at another level.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Level {
    /// Twice or half as fast: the beats still fall together.
    Octave,
    /// Three beats against two: they do not.
    ThreeTwo,
}

pub(super) fn other_level(bpm: f64, other: f64) -> Option<Level> {
    let near = |k: f64| (bpm / (other * k) - 1.0).abs() <= LEVEL_SLACK;
    if near(2.0) || near(0.5) {
        Some(Level::Octave)
    } else if near(1.5) || near(2.0 / 3.0) {
        Some(Level::ThreeTwo)
    } else {
        None
    }
}

/// A slow count can mark two pulses per bar, a fast one eight.
/// If both readings agree on four consecutive bars, keep the grid
/// that already puts the four beats of each bar in the right place.
pub(super) fn confirms_bars(m: &TrackAnalysis, c: &Curve, outro: bool) -> bool {
    if bar_beats(m) != 4 { return false; }
    let period = 60_000.0 / m.bpm;
    let first = m.beat_offset_ms + f64::from(m.downbeat_phase) * period;
    let mut previous = None;
    let mut count = 0;
    for i in 0..c.points.len() {
        let p = c.points[if outro { c.points.len() - 1 - i } else { i }];
        if !p.downbeat || !p.sure || p.filled || p.outlier { continue; }
        let beats = (p.heard_ms - first) / period;
        let bar = (beats / 4.0).round() as i64;
        if (beats - 4.0 * bar as f64).abs() > 0.15
            || previous.is_some_and(|last: i64| last.abs_diff(bar) != 1) { return false; }
        previous = Some(bar);
        count += 1;
        if count > CURVE_GRID_BARS { return true; }
    }
    false
}

/// `a` gridded at one end (`outro`, else its opening). The end's measured grid, unless the beat model's beats, keeping
/// to one tempo, count it at another level (the model knows which beat better than the classical tracker): then their
/// curve's grid where it holds, keeping the measured four-count when both agree on the bars. Otherwise keep the
/// measured grid when the two only differ by an octave, none at three against
/// two. Beats that wander off one tempo say nothing of the level. An end without a confident grid takes its curve's
/// where it holds, or over its steady bars nearest the mix; its beats following none, it has no grid; without beats it
/// takes the whole song's.
pub(super) fn end_grid(a: &TrackAnalysis, outro: bool) -> (TrackAnalysis, Gridded, Option<Curve>) {
    let (bpm, confidence, offset, stability, phase, meter, beats, source) = if outro {
        (a.outro_bpm, a.outro_bpm_confidence, a.outro_beat_offset_ms, a.outro_stability, a.outro_downbeat_phase, a.outro_beats_per_bar, &a.outro_beats, a.outro_grid_source)
    } else {
        (a.intro_bpm, a.intro_bpm_confidence, a.intro_beat_offset_ms, a.intro_stability, a.intro_downbeat_phase, a.intro_beats_per_bar, &a.intro_beats, a.intro_grid_source)
    };
    let unspanned = |x: TrackAnalysis| if outro { TrackAnalysis { outro_grid_from_ms: 0, outro_grid_to_ms: 0, ..x } } else { TrackAnalysis { intro_grid_from_ms: 0, intro_grid_to_ms: 0, ..x } };
    let bars = super::super::end_meter(a, meter) as usize;
    let curve = Curve::of(beats);
    let from_curve = |c: &Curve| curve_grid(a, outro, c, confidence, stability, bars, CURVE_GRID_BARS * bars);
    let mut measured = with_grid(a, bpm, confidence, offset, stability, phase, meter);
    let models = source >= super::super::beats::GRID_CHECKED;
    if let Some(m) = measured.take_if(|m| grid_ok(m)) {
        // Beats that wander off one tempo themselves say nothing of its level.
        let level = curve.as_ref().filter(|c| models && c.steady(bars)).and_then(|c| Some((c, other_level(m.bpm, 60_000.0 / c.period(!outro, CURVE_GRID_BARS * bars))?)));
        let (end, by) = match level {
            None => (m, Gridded::Measured),
            Some((c, Level::Octave)) if confirms_bars(&m, c, outro) => (m, Gridded::Measured),
            Some((c, level)) => match (c.holds(bars).then(|| from_curve(c)).flatten(), level) {
                (Some(w), _) => (w, Gridded::Beats),
                (None, Level::Octave) => (m, Gridded::Measured),
                (None, Level::ThreeTwo) => (unspanned(TrackAnalysis { bpm_confidence: 0.0, stability: 0.0, ..m }), Gridded::Measured),
            },
        };
        return (end, by, curve);
    }
    let (end, by) = match &curve {
        Some(c) => match c.held(!outro, bars).and_then(|c| from_curve(&c)) {
            Some(w) => (w, Gridded::Beats),
            None => (unspanned(TrackAnalysis { bpm_confidence: 0.0, stability: 0.0, ..measured.unwrap_or_else(|| a.clone()) }), Gridded::Measured),
        },
        None => (measured.unwrap_or_else(|| unspanned(a.clone())), Gridded::Measured),
    };
    (end, by, curve)
}

/// `a` gridded at one end by the beats of `c`, over the stretch they span, at the tempo of the `over` nearest the edge.
pub(super) fn curve_grid(a: &TrackAnalysis, outro: bool, c: &Curve, confidence: f32, stability: f32, bars: usize, over: usize) -> Option<TrackAnalysis> {
    let (bpm, at, phase) = c.grid(!outro, over, bars);
    let mut span = (c.points[0].heard_ms.round() as i64, c.points[c.points.len() - 1].heard_ms.round() as i64);
    let first_bar = (span.0 - a.silence_start_ms) as f64 <= bars as f64 * 60_000.0 / bpm;
    if !outro && (first_bar || counts_back(a, span.0, 60_000.0 / bpm)) {
        span.0 = a.silence_start_ms.max(1);
    }
    let w = with_grid(a, bpm, confidence.max(MIN_BPM_CONFIDENCE), at, stability.max(MIN_STABILITY), phase, bars as i32)?;
    Some(if outro { TrackAnalysis { outro_grid_from_ms: span.0, outro_grid_to_ms: span.1, ..w } } else { TrackAnalysis { intro_grid_from_ms: span.0, intro_grid_to_ms: span.1, ..w } })
}

/// The other stretches an end of `a` can be mixed on, each gridded by its own beats alone: a band that drifts, a tracker
/// that slips half a beat or a bar without a beat breaks an end in two, and the mix may want either. None where one
/// grid holds all through. `evened`: first the whole of it at the one tempo its beats scatter around.
pub(super) fn other_grids(a: &TrackAnalysis, outro: bool, evened: bool) -> Vec<TrackAnalysis> {
    let (beats, meter, from, to) = if outro {
        (&a.outro_beats, a.outro_beats_per_bar, a.outro_grid_from_ms, a.outro_grid_to_ms)
    } else {
        (&a.intro_beats, a.intro_beats_per_bar, a.intro_grid_from_ms, a.intro_grid_to_ms)
    };
    if grid_ok(a) && (from, to) == (0, 0) {
        return Vec::new();
    }
    let bars = super::super::end_meter(a, meter) as usize;
    // The grid in use says nothing of another stretch.
    let ungridded = std::cell::LazyCell::new(|| TrackAnalysis { bpm_confidence: 0.0, ..a.clone() });
    let mut found = Vec::new();
    for piece in super::super::curve::pieces(beats) {
        let Some(curve) = Curve::of(piece) else { continue };
        for c in curve.held_runs(!outro, bars) {
            let (first, last) = (c.points[0].heard_ms, c.points[c.points.len() - 1].heard_ms);
            // Most of it the grid already in use.
            if grid_ok(a) && last.min(to as f64) - first.max(from as f64) > 0.8 * (last - first) {
                continue;
            }
            let own: Vec<crate::types::Beat> = beats.iter().filter(|b| (first..=last).contains(&(b.at_ms as f64))).copied().collect();
            found.extend(curve_grid(&ungridded, outro, &c, MIN_BPM_CONFIDENCE, MIN_STABILITY, bars, CURVE_GRID_BARS * bars).map(|g| if outro { TrackAnalysis { outro_beats: own, ..g } } else { TrackAnalysis { intro_beats: own, ..g } }));
        }
    }
    if outro {
        found.reverse();
    }
    if evened {
        let whole = super::super::curve::pieces(beats).max_by_key(|x| x.len()).and_then(|x| Curve::evened(x, bars)).and_then(|c| {
            let g = curve_grid(&ungridded, outro, &c, MIN_BPM_CONFIDENCE, MIN_STABILITY, bars, c.points.len())?;
            Some(if outro { TrackAnalysis { outro_beats: c.beats(), ..g } } else { TrackAnalysis { intro_beats: c.beats(), ..g } })
        });
        found.splice(0..0, whole);
    }
    found.truncate(OTHER_GRIDS);
    found
}

/// Other stretches tried at each end, those nearest the mix first.
pub(super) const OTHER_GRIDS: usize = 3;

/// Whether the beat that starts at `from` ms, one every `beat` ms, counts back through what comes before it: music with
/// no beat to follow, a synth or a riff before the drums, what few beats were heard in it falling on the count.
pub(super) fn counts_back(b: &TrackAnalysis, from: i64, beat: f64) -> bool {
    let beats = ((from - b.silence_start_ms) as f64 / beat).round();
    let before = &b.intro_beats[..b.intro_beats.partition_point(|x| x.at_ms < from)];
    (4.0..=COUNTED_BACK_MS / beat).contains(&beats)
        && before.len() as f64 <= 0.4 * beats
        && before.iter().all(|x| {
            let n = (from - x.at_ms) as f64 / beat;
            (n - n.round()).abs() <= 0.15
        })
}

/// The longest opening counted back through: at the tempo of the beats after it, a percent off is a tenth of a second.
pub(super) const COUNTED_BACK_MS: f64 = 16_000.0;

/// The outgoing song, gridded over its last seconds, and the curve through its last beats. Gridded over the whole
/// song, the end's span says nothing.
pub(in crate::automix) fn at_end(a: &TrackAnalysis) -> (TrackAnalysis, Gridded, Option<Curve>) {
    end_grid(a, true)
}

/// The incoming song, gridded over its first seconds, a spoken opening ([`spoken_head`]) taken as silence: its music
/// starts where the band comes in, its singing where it first sings after that.
pub(in crate::automix) fn at_start(b: &TrackAnalysis) -> (TrackAnalysis, Gridded) {
    let (mut g, gridded, _) = end_grid(b, false);
    if let Some((band, sung)) = spoken_head(&g) {
        g.silence_start_ms = band;
        g.mixramp_start_ms = g.mixramp_start_ms.max(band);
        if g.vocal_end_ms > 0 && g.vocal_start_ms < band {
            g.vocal_start_ms = sung;
        }
    }
    (g, gridded)
}

/// An opening spoken over no band, as a live recording's talk to the crowd or a count-in: bars with no lows and voice
/// in them, the voice stopping as the band comes in, within [`MAX_SKIP_MS`]. Where the band comes in, ms, and where
/// the singing starts after it (past the opening's bars when none of them is sung). A sung opening sings on as the
/// band comes in, so it is not one.
pub(super) fn spoken_head(b: &TrackAnalysis) -> Option<(i64, i64)> {
    let bar = bar_ms(b) as i64;
    let bars: Vec<&crate::types::BarProfile> = b.intro_bars.iter().filter(|x| x.start_ms + bar > b.silence_start_ms).collect();
    let band = bars.iter().position(|x| x.low_db >= BAND_LOW_DB).filter(|&i| i > 0)?;
    let head = &bars[..band];
    let spoken = head.iter().all(|x| x.low_db <= SPOKEN_LOW_DB) && head.iter().any(|x| x.voice >= SPOKEN_VOICE);
    let stops = bars[band..].iter().take(2).all(|x| x.voice <= SPOKEN_AFTER);
    let at = bars[band].start_ms;
    if !spoken || !stops || at - b.silence_start_ms > MAX_SKIP_MS || (!b.vocals.is_empty() && b.vocal_start_ms < at) {
        return None;
    }
    let sung = bars[band..].iter().find(|x| x.voice >= SPOKEN_VOICE).map_or(bars[bars.len() - 1].start_ms + bar, |x| x.start_ms);
    Some((at, sung))
}

/// A band's bar: its lows at least this loud against the song's, dB; a spoken opening's lows at most this, its voice
/// at least this share, and the bars after it at most this one.
pub(super) const BAND_LOW_DB: f32 = -6.0;
pub(super) const SPOKEN_LOW_DB: f32 = -18.0;
pub(super) const SPOKEN_VOICE: f32 = 0.4;
pub(super) const SPOKEN_AFTER: f32 = 0.1;

/// Whether a machine's count goes on through `[from, to)` ms where its beat is not heard: nothing heard there, of `stored`
/// beats outside the steady run `kept`, falls off it.
pub(super) fn counts_on(x: &TrackAnalysis, stored: &[crate::types::Beat], kept: &[crate::types::Beat], from: f64, to: f64) -> bool {
    let beat = 60_000.0 / x.bpm;
    let steady = kept.first().zip(kept.last()).map_or(0..0, |(a, b)| a.at_ms..b.at_ms + 1);
    x.stability >= MACHINE_STABILITY && stored.iter().filter(|b| b.sure && (from..to).contains(&(b.at_ms as f64)) && !steady.contains(&b.at_ms)).all(|b| {
        let n = (b.at_ms as f64 - x.beat_offset_ms) / beat;
        (n - n.round()).abs() <= COUNT_SLACK
    })
}

/// How far off the count a beat is still on it, beats.
pub(super) const COUNT_SLACK: f64 = 0.15;

/// This many beats heard on attacks past the steady ones: the band plays on at a tempo of its own.
pub(super) const PLAYING_BEATS: usize = 3;

/// Whether `[from, to)` ms of an end lies where its beats were measured and held up, `kept` of its `stored` ones (the
/// steady run once cleaned), within `slack` (a bar: where the beats stop with the music, its last one comes up to a
/// bar before its end) or a quarter of it where stored beats go on unsteady, what is outside them beatless bars or
/// `silent`; an end that stored no beats passes.
pub(super) fn measured_or_beatless(bars: &[crate::types::BarProfile], stored: &[crate::types::Beat], kept: &[crate::types::Beat], from: f64, to: f64, slack: f64, silent: impl Fn(f64, f64) -> bool) -> bool {
    let (Some(s0), Some(s1)) = (stored.first(), stored.last()) else { return true };
    let (first, last) = kept.first().zip(kept.last()).map_or((f64::MAX, f64::MIN), |(f, l)| (f.at_ms as f64, l.at_ms as f64));
    let beatless = |g0: f64, g1: f64| {
        // A quiet ending can still keep time while it slows down.
        if stored.iter().filter(|b| b.sure && (g0..g1).contains(&(b.at_ms as f64))).nth(PLAYING_BEATS - 1).is_some() {
            return false;
        }
        let mut inside = bars.iter().filter(|b| (b.start_ms as f64) < g1 && b.start_ms as f64 + slack > g0).peekable();
        silent(g0, g1) || (inside.peek().is_some() && inside.all(|b| moves::beatless(b) || b.level_db < moves::AUDIBLE_DB))
    };
    let past = |unsteady: bool| if unsteady { 0.25 * slack } else { slack };
    let (before, after) = if first <= last {
        ((from, first - past((s0.at_ms as f64) < first)), (last + past((s1.at_ms as f64) > last), to))
    } else {
        ((from, to), (to, to))
    };
    [before, after].into_iter().all(|(g0, g1)| g1 <= g0 || beatless(g0, g1))
}

/// Where the outgoing song's fade-out from `t` (ms) is still heard, when it fades out: every bar from the one at `t`
/// no louder than the one before (but for [`FADE_RISE_DB`]), down to [`FADE_HEARD_DB`] against the song or to its
/// last bar, falling [`FADE_MIN_DB`] at least. A studio fade is the band playing on, quieter: its grid carries on through it.
pub(super) fn fades_out(a: &TrackAnalysis, t: f64) -> Option<f64> {
    let bars = &a.outro_bars;
    let i = bars.iter().rposition(|b| b.start_ms as f64 <= t)?;
    let top = bars[i].level_db;
    let mut prev = top;
    for b in &bars[i + 1..] {
        if b.level_db < FADE_HEARD_DB {
            return (top - prev >= FADE_MIN_DB).then_some(b.start_ms as f64);
        }
        if b.level_db > prev + FADE_RISE_DB {
            return None;
        }
        prev = prev.min(b.level_db);
    }
    // Faded to the end of the song.
    let last = bars.last()?;
    (top - prev >= FADE_MIN_DB).then_some(last.start_ms as f64 + bar_ms(a))
}

/// A fade-out: bars rising no more than this, dB, falling this far at least before they turn too quiet to mix over.
pub(super) const FADE_RISE_DB: f32 = 1.0;
pub(super) const FADE_MIN_DB: f32 = 6.0;
pub(super) const FADE_HEARD_DB: f32 = -18.0;

/// Whether song time `from` to `to` lies in the stretch `(start, end)` ms an end's grid holds over (both 0: all of
/// it), give or take half a `beat`.
pub(super) fn in_grid((start, end): (i64, i64), from: f64, to: f64, beat: f64) -> bool {
    end <= 0 || (from >= start as f64 - 0.5 * beat && to <= end as f64 + 0.5 * beat)
}

/// The analysis BPM, halved or doubled when that lands within 4 % of the tag BPM.
pub(super) fn bpm_with_tag(analysis: f64, tag: f32) -> f64 {
    if !(analysis > 0.0 && analysis.is_finite()) {
        return analysis;
    }
    let tag = tag as f64;
    if !(tag > 0.0 && tag.is_finite()) {
        return analysis;
    }
    let mut best = analysis;
    let mut best_err = (analysis - tag).abs() / tag;
    for c in [analysis * 2.0, analysis / 2.0] {
        let err = (c - tag).abs() / tag;
        if err < best_err {
            best = c;
            best_err = err;
        }
    }
    if best_err <= 0.04 {
        best
    } else {
        analysis
    }
}
