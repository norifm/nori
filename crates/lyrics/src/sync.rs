//! Whether synced lyrics fit the song's audio, checked against its vocal activity curve (AutoMix
//! analysis): a score (lines starting where a voice is heard, less for lines over instrumental stretches
//! and singing with no line), the best global offset within ±[`REACH_MS`] (further only when clearly
//! better) with its confidence, put where the line starts sit nearest the voice's onsets, and drift (two
//! parts of the song wanting different offsets: another version's timing). The result is a
//! [`SyncKind`]; trust.rs weighs the score and a sure offset is applied when the lyrics are shown.
//! Lines the voice's movement places nowhere (a rapped voice the curve loses to a melodic beat) may still be
//! moved by the voice band's loudness ([`LOUD_SCORE`]).

use nori_model::{LyricLine, Lyrics, VocalSpan};
use nori_player::automix::{vocal::VocalCurve, VocalPhrases};

/// How far the lines are slid each way for the best fit.
pub(crate) const REACH_MS: i64 = 3_000;
/// Slid this far when the lines fit clearly better beyond [`REACH_MS`]: another version with a longer intro.
const WIDE_REACH_MS: i64 = 6_000;
/// ...and only when this share of the lines start at an onset there.
const FAR_HITS: f64 = 0.85;
/// Each part is slid further: a version's timing can be off by more than the whole's.
const PART_REACH_MS: i64 = 5_000;
/// Fewer timed lines than this say too little.
const MIN_LINES: usize = 4;
// The thresholds were tuned on 59 songs of a real library (340 service answers), not demoting good ones.
/// A smaller offset is left alone.
pub(crate) const OFFSET_MIN_MS: i64 = 250;
/// An offset is applied only this sure; lower lets another song's lines slide to where they fit.
pub(crate) const OFFSET_SURE: f64 = 0.4;
/// Parts whose offsets are this far apart drift, when each is [`PART_SURE`] of its own...
pub const DRIFT_MS: i64 = 700;
const PART_SURE: f64 = 0.3;
/// ...and they fit this much better apart, per line, than together.
const PART_GAIN: f64 = 0.1;
/// A move is not sure when a smaller one fits this share as well.
const NEAR_TIE: f64 = 0.75;
/// Gain in activity inside the words over the rests. Smaller gains need independent
/// support from both halves. A beat before the singer can fool the onset cue alone.
const SPAN_GAIN: f64 = 0.02;
/// Any move must lift the fit by this many times its spread at shifts over [`NOISE_APART_S`] from the best:
/// less is within the noise of a busy band. Both tuned on 22 songs of real audio (testdata/sync).
const MIN_LIFT_SD: f64 = 1.7;
/// A clear winner among bad offsets can still be a repeating riff. Require
/// both audible words and contrast with the surrounding rests before moving
/// the text. A weak match may rank a candidate but cannot retime it.
const MOVE_SCORE: f64 = 0.55;
const MOVE_FIT: f64 = 0.2;
const NOISE_APART_S: f64 = 1.5;
/// A word counts as sung for at most this long: services that run each word on to the next (KuGou) lay
/// a line's last word over the instrumental stretch after it.
const WORD_MAX_MS: f64 = 2_000.0;
/// Below this score the lines do not fit the voice...
pub(crate) const POOR: f64 = 0.35;
/// ...nor when they fit less than this better than slid far off: with a band as busy as the voice,
/// any timing scores well.
const LIFT: f64 = 0.06;
/// The curve hears a word at its pitched vowel, this long after the timing's first consonant...
const LAG_MS: i64 = 100;
/// ...and services start a line-timed line this much before the voice, to be read.
const LINE_LEAD_MS: i64 = 100;
/// A rise this large is the voice starting: an onset.
const ONSET_RISE: f64 = 0.15;
/// The best fit is refined this far either way, in steps of [`REFINE_STEP_S`]...
const REFINE_S: f64 = 0.5;
const REFINE_STEP_S: f64 = 0.01;
/// ...a line start's miss of its onset counting up to this much: further, no onset is its.
const MISS_CAP_S: f64 = 0.25;
/// How much the voice rising at line starts counts beside the spans being sung.
const ONSET_WEIGHT: f64 = 1.0;
/// Seconds of activity either side of a line's start that show the voice starting.
const RISE_S: f64 = 0.4;
/// A line's first seconds, where the voice should be heard.
const ONSET_S: f64 = 0.6;
/// A line with no end of its own is sung for about this long per character, within [`SPAN_MIN_S`, `SPAN_MAX_S`].
const SECS_PER_CHAR: f64 = 0.09;
const SPAN_MIN_S: f64 = 1.5;
const SPAN_MAX_S: f64 = 6.0;
/// A line that starts this soon after the one before ended needs no rise of its own: the voice ran on.
const RUN_ON_S: f64 = 0.6;
/// Activity (0 to 1) below this is an instrumental stretch...
const QUIET: f32 = 0.2;
/// ...and above this singing.
const SUNG: f32 = 0.5;
/// Stretches of singing with no line count against the lyrics only when at least this long.
const UNCOVERED_S: f64 = 3.0;
/// Lines the voice's movement leaves unsure are moved by the loudness only to where they score this much: the
/// loudness hears a busy band as well as the voice. Over 36 songs (testdata/sync's and 14 rap songs) another
/// song's lines score this on 7 % of 2520 pairs, a song's own lines on two thirds.
const LOUD_SCORE: f64 = 0.8;

/// What the check made of the lyrics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncKind {
    /// Too little to go on: few timed lines, a song with no voice the curve could find, or lines that fit no
    /// better where they are than slid off (a band the curve hears as loud as the voice).
    Unsure,
    /// The lines start where the voice does.
    Fits,
    /// They fit once shifted by the offset, which is applied when they are shown.
    Shifted,
    /// The halves want different offsets: timed for another version of the song.
    Drifts,
    /// The lines do not fit the voice at any offset.
    Poor,
}

/// The check of one set of lyrics against one song's curve.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SyncCheck {
    pub kind: SyncKind,
    /// 0 to 1, at the offset applied (none unless `kind` is `Shifted`).
    pub score: f64,
    /// 0 to 1, at the best offset whether it is applied or not.
    pub best_score: f64,
    /// What to add to the playhead to find the lyrics' time: the lyrics run this much later than the audio.
    /// The best offset found, applied only when `kind` is `Shifted`.
    pub offset_ms: i64,
    /// 0 to 1: how clearly the best offset stands out from every other.
    pub confidence: f64,
    /// The second half's best offset less the first half's; 0 when either half is unsure.
    pub drift_ms: i64,
}

impl SyncCheck {
    /// The offset to show the lyrics with.
    pub(crate) fn applied_ms(&self) -> i64 {
        if self.kind == SyncKind::Shifted {
            self.offset_ms
        } else {
            0
        }
    }
}

/// The timing a check gives lyrics: its offset when it is sure of one, else as they are; not checked
/// without a check.
pub(crate) fn timing(check: Option<SyncCheck>) -> nori_model::LyricsTiming {
    match check.map(|c| (c.kind, c)) {
        Some((SyncKind::Fits | SyncKind::Shifted, c)) => nori_model::LyricsTiming::Automatic { ms: c.applied_ms() },
        Some((SyncKind::Poor | SyncKind::Drifts, _)) => nori_model::LyricsTiming::DoesNotFit,
        Some((SyncKind::Unsure, _)) => nori_model::LyricsTiming::Unsure,
        None => nori_model::LyricsTiming::NotChecked,
    }
}

/// Timed lead lines, in playback order. A backing part can outlast the lead on screen.
fn lead_lines(l: &Lyrics) -> Vec<&LyricLine> {
    let mut lines: Vec<_> = l.lines.iter().filter(|x| {
        x.start_ms >= 0 && !x.background && x.text.chars().any(char::is_alphanumeric) && !crate::credits::is_credit(&x.text, "", "")
    }).collect();
    lines.sort_by_key(|x| x.start_ms);
    lines
}

fn words(line: &LyricLine, timed: bool) -> impl Iterator<Item = VocalSpan> + '_ {
    line.words.iter().filter(move |w| timed && w.start_ms >= 0 && w.end_ms > w.start_ms)
        .map(|w| VocalSpan { start_ms: w.start_ms, end_ms: w.end_ms })
}

/// The backing vocals that answer `line` as its last word is sung or after it: a voice still to be heard out,
/// unlike those under the lead.
fn answer(line: &LyricLine, timed: bool) -> impl Iterator<Item = VocalSpan> + '_ {
    let last = words(line, timed).map(|w| w.start_ms).max();
    line.backing_words.iter().filter(move |w| w.end_ms > w.start_ms && last.is_some_and(|last| w.start_ms >= last))
        .map(|w| VocalSpan { start_ms: w.start_ms, end_ms: w.end_ms })
}

fn estimated_length_ms(line: &LyricLine) -> i64 {
    let chars = line.text.chars().chain(line.backing.chars()).filter(|c| c.is_alphanumeric()).count() as f64;
    ((chars * SECS_PER_CHAR).clamp(SPAN_MIN_S, SPAN_MAX_S) * 1000.0).round() as i64
}

/// Lead phrases in song time. Only timing checked against the voice or set by the listener
/// can override the audio. Keep rests long enough for a handoff, even within a line.
pub fn sung_phrases(l: &Lyrics, timing: nori_model::LyricsTiming) -> VocalPhrases {
    use nori_model::LyricsTiming::{Automatic, Yours};
    let mut spans = Vec::new();
    if !l.synced || !matches!(timing, Automatic { .. } | Yours { .. }) {
        return VocalPhrases::Timed(spans);
    }
    let lines = lead_lines(l);
    let starts_only = !l.word_timed && lines.len() > 1
        && lines.windows(2).all(|p| p[0].end_ms == p[1].start_ms)
        && lines.last().is_some_and(|x| x.end_ms.saturating_sub(x.start_ms) == crate::formats::LAST_LINE_MS);
    for (i, &line) in lines.iter().enumerate() {
        let before = spans.len();
        spans.extend(words(line, l.word_timed).chain(answer(line, l.word_timed)));
        if spans.len() == before && line.end_ms > line.start_ms {
            let end_ms = if starts_only && i + 1 < lines.len() {
                line.end_ms.min(line.start_ms.saturating_add(estimated_length_ms(line)))
            } else {
                line.end_ms
            };
            spans.push(VocalSpan { start_ms: line.start_ms, end_ms });
        }
    }
    let off = timing.offset_ms();
    for span in &mut spans {
        span.start_ms = span.start_ms.saturating_sub(off);
        span.end_ms = span.end_ms.saturating_sub(off);
    }
    VocalSpan::merge(&mut spans);
    if starts_only && matches!(timing, Automatic { .. }) { VocalPhrases::LineStarts(spans) } else { VocalPhrases::Timed(spans) }
}

/// The timing `lyrics` are shown with against the song's `voice`.
pub fn timing_against(lyrics: &Lyrics, voice: &VocalCurve) -> nori_model::LyricsTiming {
    timing(check(lyrics, voice))
}

/// A timed stretch of the lyrics, in curve frames (fractional): where a voice should sound.
#[derive(Debug, Clone, Copy)]
struct Span {
    start: f64,
    end: f64,
    release: bool,
}

/// The curve made ready: smoothed, scaled to 0..1 between its quiet and its sung level, with running sums.
struct Voice {
    fps: f64,
    t0: f64,
    act: Vec<f32>,
    /// `sum[k]` is the sum of `act[..k]`.
    sum: Vec<f64>,
    /// The activity over a second, for telling instrumental stretches and sung ones.
    slow: Vec<f32>,
}

fn box_mean(x: &[f32], r: usize) -> Vec<f32> {
    let mut c = vec![0f64; x.len() + 1];
    for (i, v) in x.iter().enumerate() {
        c[i + 1] = c[i] + *v as f64;
    }
    (0..x.len())
        .map(|i| {
            let (a, b) = (i.saturating_sub(r), (i + r + 1).min(x.len()));
            ((c[b] - c[a]) / (b - a) as f64) as f32
        })
        .collect()
}

fn percentile(v: &[f32], p: f64) -> f32 {
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    s.get(((s.len() as f64 - 1.0) * p).round() as usize).copied().unwrap_or(0.0)
}

impl Voice {
    /// One of the curve's rows, its movement or its loudness.
    fn new(c: &VocalCurve, row: &[u8]) -> Option<Self> {
        let fps = c.fps as f64;
        if fps.is_nan() || fps <= 0.0 || row.len() < (fps * 20.0) as usize {
            return None;
        }
        let raw: Vec<f32> = row.iter().map(|v| *v as f32).collect();
        let smooth = box_mean(&raw, (0.08 * fps).round() as usize);
        // 0 is the song's quiet stretches, 1 its busiest singing; saturating lower makes a busy band fit anywhere.
        let (lo, hi) = (percentile(&smooth, 0.15), percentile(&smooth, 0.9));
        // A curve that hardly moves has nothing to say: no voice, or voice all through.
        if hi - lo < 12.0 {
            return None;
        }
        let act: Vec<f32> = smooth.iter().map(|v| ((v - lo) / (hi - lo)).clamp(0.0, 1.0)).collect();
        let mut sum = vec![0f64; act.len() + 1];
        for (i, v) in act.iter().enumerate() {
            sum[i + 1] = sum[i] + *v as f64;
        }
        let slow = box_mean(&act, (0.5 * fps).round() as usize);
        Some(Voice { fps, t0: c.t0 as f64, act, sum, slow })
    }

    fn len(&self) -> usize {
        self.act.len()
    }

    /// Frame of `ms`, fractional.
    fn frame(&self, ms: f64) -> f64 {
        (ms / 1000.0 - self.t0) * self.fps
    }

    /// Mean activity over frames `[a, b)`, clipped to the curve; None when nothing of it is on the curve.
    fn mean(&self, a: f64, b: f64) -> Option<f64> {
        let n = self.len() as f64;
        let (a, b) = (a.max(0.0).min(n), b.max(0.0).min(n));
        let (ia, ib) = (a.round() as usize, b.round() as usize);
        (ib > ia).then(|| (self.sum[ib] - self.sum[ia]) / (ib - ia) as f64)
    }

    /// Sum of activity and frames over `[a, b)`, clipped.
    fn total(&self, a: f64, b: f64) -> (f64, f64) {
        let n = self.len() as f64;
        let (ia, ib) = (a.max(0.0).min(n).round() as usize, b.max(0.0).min(n).round() as usize);
        if ib > ia {
            (self.sum[ib] - self.sum[ia], (ib - ia) as f64)
        } else {
            (0.0, 0.0)
        }
    }
}

/// Lines in LRC usually stay on screen until the next starts. Independent release
/// times give a second anchor for alignment when they leave repeated audible rests.
fn timed_rests(lines: &[&LyricLine]) -> bool {
    let rests = lines.windows(2).filter(|p| p[0].end_ms > p[0].start_ms && p[1].start_ms.saturating_sub(p[0].end_ms) >= 250).count();
    rests >= MIN_LINES && rests * 3 >= lines.len()
}

/// Activity intervals and the onsets of lines. Count overlapping parts only once in the
/// contrast, and retain every line start for the independent drift and onset checks.
fn spans(lines: &[&LyricLine], word_timed: bool, timed_ends: bool, v: &Voice) -> (Vec<Span>, Vec<(f64, bool)>) {
    let mut out = Vec::new();
    let mut starts = Vec::with_capacity(lines.len());
    let mut last_end = f64::NEG_INFINITY;
    for (i, line) in lines.iter().enumerate() {
        let before = out.len();
        let mut word_end = None;
        for word in words(line, word_timed) {
            word_end = Some(v.frame(word.end_ms as f64));
            let start = word.start_ms as f64;
            out.push(Span { start: v.frame(start), end: v.frame((word.end_ms as f64).min(start + WORD_MAX_MS)), release: false });
        }
        if before == out.len() {
            let start = line.start_ms as f64;
            let given = (line.end_ms > line.start_ms).then_some(line.end_ms as f64);
            let next = lines.get(i + 1).map(|n| n.start_ms as f64).filter(|n| *n > start);
            let guess = start + estimated_length_ms(line) as f64;
            let end = if timed_ends { given.unwrap_or(guess) } else { [given, next].into_iter().flatten().fold(guess, f64::min) };
            out.push(Span { start: v.frame(start), end: v.frame(end.max(start + 200.0)), release: timed_ends && given.is_some() && next.is_none_or(|t| t - end >= RISE_S * 1000.0) });
        }
        let start = out[before..].iter().map(|s| s.start).fold(f64::INFINITY, f64::min);
        // Some providers pad a final word into the next line. Keep that next attack.
        // Sub-frame overlaps are rounding, long ones can be two simultaneous parts.
        let overlap = last_end - start;
        let padded = word_timed && (1.0..=RUN_ON_S * v.fps).contains(&overlap);
        starts.push((start, !padded && start - last_end <= RUN_ON_S * v.fps));
        last_end = word_end.unwrap_or(out[before].end);
    }
    starts.sort_by(|a, b| a.0.total_cmp(&b.0));
    out.sort_by(|a, b| a.start.total_cmp(&b.start));
    out.dedup_by(|next, prev| {
        if next.start < prev.end {
            if next.end > prev.end {
                prev.end = next.end;
                prev.release = next.release;
            }
            true
        } else {
            false
        }
    });
    (out, starts)
}

/// How much the voice rises at frame `f`: the activity over the [`RISE_S`] after it less the one before.
fn rise(v: &Voice, f: f64) -> f64 {
    let r = RISE_S * v.fps;
    match (v.mean(f - r, f), v.mean(f, f + r)) {
        (Some(b), Some(a)) => a - b,
        _ => 0.0,
    }
}

/// How well `spans` (and `starts`) fit the voice shifted by `shift` frames: the mean activity inside the
/// spans less the mean around them, plus the mean rise at the starts ([`ONSET_WEIGHT`]).
fn fit(v: &Voice, spans: &[Span], starts: &[(f64, bool)], shift: f64) -> f64 {
    let (contrast, onsets) = cues(v, spans, starts, shift);
    contrast + ONSET_WEIGHT * onsets
}

/// The two parts of [`fit`]: how much more active the spans are than around them, and the mean rise at
/// the starts.
fn cues(v: &Voice, spans: &[Span], starts: &[(f64, bool)], shift: f64) -> (f64, f64) {
    let (Some(first), Some(last)) = (spans.first(), spans.last()) else { return (0.0, 0.0) };
    let margin = 2.0 * v.fps;
    let (all, all_n) = v.total(first.start + shift - margin, last.end + shift + margin);
    let (mut inside, mut inside_n) = (0.0, 0.0);
    let mut falls = 0.0;
    for s in spans {
        if s.release {
            falls -= rise(v, s.end + shift);
        }
        let (a, n) = v.total(s.start + shift, s.end + shift);
        inside += a;
        inside_n += n;
    }
    let out_n = all_n - inside_n;
    if inside_n < 1.0 || out_n < 1.0 {
        return (0.0, 0.0);
    }
    let contrast = inside / inside_n - (all - inside) / out_n;
    let rises = starts.iter().filter(|(_, run_on)| !run_on).map(|(f, _)| rise(v, f + shift)).sum::<f64>();
    let onsets = (rises + falls) / starts.len().max(1) as f64;
    (contrast, onsets)
}

/// The fit at every whole-frame shift from `-reach` to `reach`.
fn slide(v: &Voice, spans: &[Span], starts: &[(f64, bool)], reach: i64) -> Vec<f64> {
    (-reach..=reach).map(|s| fit(v, spans, starts, s as f64)).collect()
}

/// The best of `fits` (from [`slide`]) within `within` frames of no shift: the shift in frames (to a
/// fraction of a frame), its fit, and how clearly it beats every shift within `within` more than half a
/// second from it (0 to 1).
fn peak(v: &Voice, fits: &[f64], within: usize) -> (f64, f64, f64) {
    let reach = fits.len() / 2;
    let (lo, hi) = (reach - within.min(reach), (reach + within).min(fits.len() - 1));
    let (i, best) = (lo..=hi).fold((lo, f64::MIN), |b, i| if fits[i] > b.1 { (i, fits[i]) } else { b });
    // A parabola through the best and its neighbors puts the peak between frames.
    let frac = match (i.checked_sub(1).and_then(|j| fits.get(j)), fits.get(i + 1)) {
        (Some(a), Some(c)) => {
            let d = a - 2.0 * best + c;
            if d < -1e-12 {
                (0.5 * (a - c) / d).clamp(-0.5, 0.5)
            } else {
                0.0
            }
        }
        _ => 0.0,
    };
    let apart = (0.5 * v.fps).ceil() as usize;
    let rival = (lo..=hi).filter(|j| j.abs_diff(i) > apart).map(|j| fits[j]).fold(f64::MIN, f64::max);
    let confidence = if best <= 0.0 {
        0.0
    } else if rival == f64::MIN {
        1.0
    } else {
        ((best - rival) / (0.3 * best)).clamp(0.0, 1.0)
    };
    (i as f64 - reach as f64 + frac, best, confidence)
}

/// The mean and spread of `fits` (from [`slide`]) at the shifts more than [`NOISE_APART_S`] from `around` (frames):
/// what the lines score slid off.
fn noise(v: &Voice, fits: &[f64], around: f64) -> (f64, f64) {
    let center = (fits.len() / 2) as f64;
    let far: Vec<f64> = fits.iter().enumerate().filter(|(i, _)| (*i as f64 - center - around).abs() > NOISE_APART_S * v.fps).map(|(_, f)| *f).collect();
    let n = far.len().max(1) as f64;
    let mean = far.iter().sum::<f64>() / n;
    (mean, (far.iter().map(|f| (f - mean).powi(2)).sum::<f64>() / n).sqrt())
}

/// How much better `spans` fit at `shift` than at `at` (frames), in standard deviations of `fits` (from
/// [`slide`]) more than [`NOISE_APART_S`] from `shift`.
fn lift(v: &Voice, fits: &[f64], spans: &[Span], starts: &[(f64, bool)], at: f64, shift: f64) -> f64 {
    let (_, sd) = noise(v, fits, shift);
    (fit(v, spans, starts, shift) - fit(v, spans, starts, at)) / sd.max(1e-9)
}

/// A peak of `fits` (from [`slide`]) more than half a second nearer no shift than `shift` (frames) that fits
/// within [`NEAR_TIE`] as well: in a song that repeats itself, lines a line off fit about as well.
fn nearer_peak(v: &Voice, fits: &[f64], shift: f64) -> Option<f64> {
    let center = (fits.len() / 2) as f64;
    let at = fits.get((center + shift).round() as usize).copied().filter(|f| *f > 0.0)?;
    let apart = (0.5 * v.fps).ceil();
    (1..fits.len() - 1)
        .filter(|&j| (j as f64 - center).abs() + apart < shift.abs() && fits[j] >= fits[j - 1] && fits[j] >= fits[j + 1] && fits[j] >= NEAR_TIE * at)
        .max_by(|a, b| fits[*a].total_cmp(&fits[*b]))
        .map(|j| j as f64 - center)
}

/// Where the voice starts, in frames (fractional): each rise above [`ONSET_RISE`] that is the largest
/// within [`RISE_S`] either side.
fn onsets(v: &Voice) -> Vec<f64> {
    let rises: Vec<f64> = (0..v.len()).map(|k| rise(v, k as f64)).collect();
    let w = (RISE_S * v.fps).round() as usize;
    (1..rises.len().saturating_sub(1))
        .filter(|&k| rises[k] >= ONSET_RISE && rises[k.saturating_sub(w)..k].iter().all(|r| *r < rises[k]) && rises[k + 1..(k + w + 1).min(rises.len())].iter().all(|r| *r <= rises[k]))
        .map(|k| {
            let (a, b, c) = (rises[k - 1], rises[k], rises[k + 1]);
            let d = a - 2.0 * b + c;
            k as f64 + if d < -1e-12 { (0.5 * (a - c) / d).clamp(-0.5, 0.5) } else { 0.0 }
        })
        .collect()
}

/// How far the line starts `starts` (frames) shifted by `shift` sit from the nearest onset, each at most
/// `cap` frames, summed, with how many come within it.
fn misses(onsets: &[f64], starts: &[f64], shift: f64, cap: f64) -> (f64, usize) {
    starts.iter().fold((0.0, 0), |(sum, hit), s| {
        let f = s + shift;
        let i = onsets.partition_point(|o| *o < f);
        let near = [i.checked_sub(1).map(|j| onsets[j]), onsets.get(i).copied()].into_iter().flatten().map(|o| (o - f).abs()).fold(f64::INFINITY, f64::min);
        if near < cap {
            (sum + near, hit + 1)
        } else {
            (sum + cap, hit)
        }
    })
}

/// The shift within [`REFINE_S`] of `coarse` under which the starts of lines that follow a rest (`starts`,
/// frames) sit nearest the voice's onsets, in steps of [`REFINE_STEP_S`]: their summed miss, each capped,
/// is least at about the median line's, so a few lines no onset is near (a spoken intro, an ad-lib) do not
/// pull it. `coarse` when too few lines meet an onset to say. With the share of the lines that meet one.
fn refine(fps: f64, onsets: &[f64], starts: &[f64], coarse: f64) -> (f64, f64) {
    let (step, half, cap) = (REFINE_STEP_S * fps, (REFINE_S / REFINE_STEP_S).round() as i64, MISS_CAP_S * fps);
    let mut best = (f64::INFINITY, 0, coarse, coarse);
    for k in -half..=half {
        let shift = coarse + k as f64 * step;
        let (miss, hit) = misses(onsets, starts, shift, cap);
        if miss < best.0 - 1e-9 {
            best = (miss, hit, shift, shift);
        } else if miss < best.0 + 1e-9 && best.3 + 1.5 * step > shift {
            best.3 = shift;
        }
    }
    let (_, hit, from, to) = best;
    let share = hit as f64 / starts.len().max(1) as f64;
    if hit >= MIN_LINES && 2 * hit >= starts.len() {
        (0.5 * (from + to), share)
    } else {
        (coarse, share)
    }
}

/// The score under a shift of `shift` frames: see the module's comment.
fn score_at(v: &Voice, spans: &[Span], starts: &[(f64, bool)], shift: f64) -> f64 {
    if starts.is_empty() {
        return 0.0;
    }
    let on = ONSET_S * v.fps;
    // Lines that start where the voice is heard, having risen (or run on from the line before).
    let hits: f64 = starts
        .iter()
        .map(|(f, run_on)| {
            let f = f + shift;
            let present = v.mean(f, f + on).map_or(0.0, |a| (a / 0.5).clamp(0.0, 1.0));
            let risen = if *run_on { 1.0 } else { (0.5 + 2.0 * rise(v, f)).clamp(0.0, 1.0) };
            present * risen
        })
        .sum::<f64>()
        / starts.len() as f64;
    // Sung stretches laid over instrumental ones.
    let n = v.len() as f64;
    let (mut quiet, mut total) = (0.0, 0.0);
    let mut near = vec![false; v.len()];
    let pad = v.fps as usize;
    for s in spans {
        let (a, b) = ((s.start + shift).max(0.0).min(n) as usize, (s.end + shift).max(0.0).min(n) as usize);
        if b > a {
            total += (b - a) as f64;
            quiet += v.slow[a..b].iter().filter(|x| **x < QUIET).count() as f64;
            near[a.saturating_sub(pad)..(b + pad).min(v.len())].fill(true);
        }
    }
    let instrumental = if total > 0.0 { quiet / total } else { 1.0 };
    // Singing with no line, over the lyrics' own stretch of the song, in runs long enough to matter.
    let (first, last) = (spans.first().map_or(0.0, |s| s.start + shift), spans.last().map_or(0.0, |s| s.end + shift));
    let (a, b) = (first.max(0.0).min(n) as usize, last.max(0.0).min(n) as usize);
    let (mut sung, mut bare, mut run) = (0.0, 0.0, 0usize);
    let long = (UNCOVERED_S * v.fps) as usize;
    for (slow, near) in v.slow[a..b.max(a)].iter().zip(&near[a..b.max(a)]) {
        let loud = *slow > SUNG;
        sung += f64::from(loud);
        if loud && !near {
            run += 1;
        } else {
            if run >= long {
                bare += run as f64;
            }
            run = 0;
        }
    }
    if run >= long {
        bare += run as f64;
    }
    let uncovered = if sung > 0.0 { bare / sung } else { 0.0 };
    (hits * (1.0 - instrumental) * (1.0 - 0.5 * uncovered)).clamp(0.0, 1.0)
}

/// A part of the lyrics slid on its own: its best shift, how sure it is of it, and its fit there and at the
/// whole's shift, each times its lines.
type Part = (f64, f64, f64, f64);

/// How much later the lyrics after some line run than those before it: the line cut at is the one under which
/// the two parts, each slid on its own, fit the voice best together (each part at least [`MIN_LINES`] lines).
/// Only when both parts are sure of their own offsets and fit clearly better apart than together at the
/// whole's offset `whole` (frames); 0 otherwise.
fn drift(v: &Voice, spans: &[Span], starts: &[(f64, bool)], whole: f64) -> Option<Drift> {
    let n = starts.len();
    if n < 2 * MIN_LINES {
        return None;
    }
    let reach = (PART_REACH_MS as f64 / 1000.0 * v.fps).round().max(whole.abs().ceil()) as i64;
    // Every line a cut for up to 40 lines, then 40 cuts spread over them.
    let step = ((n - 2 * MIN_LINES) / 40).max(1);
    let part = |sp: &[Span], st: &[(f64, bool)]| -> Part {
        let (shift, best, sure) = peak(v, &slide(v, sp, st, reach), reach as usize);
        let k = st.len() as f64;
        (shift, sure, best * k, fit(v, sp, st, whole) * k)
    };
    let mut best: Option<(f64, Part, Part)> = None;
    for c in (MIN_LINES..=n - MIN_LINES).step_by(step) {
        let split = spans.partition_point(|s| s.start < starts[c].0);
        let (a, b) = (part(&spans[..split], &starts[..c]), part(&spans[split..], &starts[c..]));
        if best.is_none_or(|x| a.2 + b.2 > x.0) {
            best = Some((a.2 + b.2, a, b));
        }
    }
    let (apart, a, b) = best?;
    Some(Drift { ms: -((b.0 - a.0) / v.fps * 1000.0).round() as i64, sure: a.1.min(b.1), gain: (apart - a.3 - b.3) / n as f64 })
}

/// A long shift can also be supported by two independent, unambiguous peaks.
fn halves_agree(v: &Voice, spans: &[Span], starts: &[(f64, bool)], shift: f64) -> bool {
    if starts.len() < 2 * MIN_LINES {
        return false;
    }
    let mid = starts.len() / 2;
    let split = spans.partition_point(|s| s.start < starts[mid].0);
    let reach = (WIDE_REACH_MS as f64 / 1000.0 * v.fps).round() as i64;
    [(&spans[..split], &starts[..mid]), (&spans[split..], &starts[mid..])].into_iter().all(|(sp, st)| {
        let (part, _, sure) = peak(v, &slide(v, sp, st, reach), reach as usize);
        sure >= OFFSET_SURE && (part - shift).abs() <= MISS_CAP_S * v.fps
    })
}

/// The best cut's parts: the second's offset less the first's, the less sure part's confidence, and how
/// much better per line the parts fit apart than together.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Drift {
    ms: i64,
    sure: f64,
    gain: f64,
}

/// Checks timed lyrics against a song's vocal curve; none for untimed lyrics. Unsure for a curve too short or
/// too flat to say anything.
pub fn check(l: &Lyrics, curve: &VocalCurve) -> Option<SyncCheck> {
    if !l.synced {
        return None;
    }
    let lines = lead_lines(l);
    if lines.len() < MIN_LINES {
        return Some(UNSURE);
    }
    let timed_ends = !l.word_timed && timed_rests(&lines);
    let against = |row: &[u8]| Voice::new(curve, row).map_or((UNSURE, 0.0), |v| check_voice(&lines, l.word_timed, timed_ends, &v));
    let (moved, given) = against(&curve.level);
    // A repeating riff can move more than the singer. Check a proposed shift
    // against the center band's loudness before moving the words.
    if moved.kind == SyncKind::Shifted {
        if let Some(v) = Voice::new(curve, &curve.loudness) {
            let (spans, starts) = spans(&lines, l.word_timed, timed_ends, &v);
            let reach = (WIDE_REACH_MS as f64 / 1000.0 * v.fps).round() as i64;
            let (shift, _, sure) = peak(&v, &slide(&v, &spans, &starts, reach), reach as usize);
            let offset = bias_ms(&v, l.word_timed, timed_ends) - (shift / v.fps * 1000.0).round() as i64;
            if offset.abs_diff(moved.offset_ms) >= DRIFT_MS as u64 && sure >= OFFSET_SURE
                && (sure >= moved.confidence || halves_agree(&v, &spans, &starts, shift))
            {
                return Some(SyncCheck { kind: SyncKind::Unsure, score: given, confidence: 0.0, ..moved });
            }
        }
        return Some(moved);
    }
    if moved.kind != SyncKind::Unsure {
        return Some(moved);
    }
    let (loud, _) = against(&curve.loudness);
    Some(if loud.kind == SyncKind::Shifted && loud.score >= LOUD_SCORE { loud } else { moved })
}

const UNSURE: SyncCheck = SyncCheck { kind: SyncKind::Unsure, score: 0.0, best_score: 0.0, offset_ms: 0, confidence: 0.0, drift_ms: 0 };

/// Joint boundaries mark frame edges. An onset alone follows the first
/// consonant, and a line without its own end also has a reading lead.
fn bias_ms(v: &Voice, word_timed: bool, timed_ends: bool) -> i64 {
    if timed_ends { (500.0 / v.fps).round() as i64 } else if word_timed { LAG_MS } else { LAG_MS + LINE_LEAD_MS }
}

/// The check against one row and the score at the supplied timing.
fn check_voice(lines: &[&LyricLine], word_timed: bool, timed_ends: bool, v: &Voice) -> (SyncCheck, f64) {
    let (spans, starts) = spans(lines, word_timed, timed_ends, v);
    let frames = |ms: i64| (ms as f64 / 1000.0 * v.fps).round() as i64;
    let fits = slide(v, &spans, &starts, frames(WIDE_REACH_MS));
    let (near, _, near_sure) = peak(v, &fits, frames(REACH_MS) as usize);
    let (wide, _, wide_sure) = peak(v, &fits, fits.len() / 2);
    let onsets = onsets(v);
    let rested: Vec<f64> = starts.iter().filter(|(_, run_on)| !run_on).map(|(f, _)| *f).collect();
    let refine = |coarse| {
        let (shift, hits) = refine(v.fps, &onsets, &rested, coarse);
        // Where both edges are timed, keep their joint peak. A nearby drum hit
        // can attract all the starts even when the releases disagree.
        (if timed_ends { coarse } else { shift }, hits)
    };
    // Beyond the reach only when it clearly fits better and the lines start at the voice's onsets there;
    // while it fits better, nothing nearer is sure.
    let (shift, confidence) = if wide.abs() <= frames(REACH_MS) as f64 + 0.5 {
        (refine(near).0, near_sure)
    } else {
        match refine(wide) {
            (shift, hits) if wide_sure >= OFFSET_SURE && (hits >= FAR_HITS || halves_agree(v, &spans, &starts, shift)) => (shift, wide_sure),
            _ => (refine(near).0, 0.0),
        }
    };
    // Neither is sure when a smaller move fits nearly as well.
    let (shift, confidence) = nearer_peak(v, &fits, shift).map_or((shift, confidence), |s| (refine(s).0, 0.0));
    let bias_ms = bias_ms(v, word_timed, timed_ends);
    let offset_ms = bias_ms - (shift / v.fps * 1000.0).round() as i64;
    let at = bias_ms as f64 / 1000.0 * v.fps;
    let given = score_at(v, &spans, &starts, at);
    let best_score = score_at(v, &spans, &starts, shift).max(given);
    // Some services run words through rests. A small positive contrast gain needs
    // both a large score improvement and independent support in both halves.
    let contrast_gain = cues(v, &spans, &starts, shift).0 - cues(v, &spans, &starts, at).0;
    let contrast = !(word_timed || timed_ends) || contrast_gain >= SPAN_GAIN
        || (contrast_gain > 0.0 && best_score - given >= 0.25 && halves_agree(v, &spans, &starts, shift));
    let clear_move = contrast && lift(v, &fits, &spans, &starts, at, shift) >= MIN_LIFT_SD;
    // What any timing scores here: the lines slid 7 to 23 s off.
    let far = [-23.0, -19.0, -17.0, -13.0, -11.0, -7.0, 7.0, 11.0, 13.0, 17.0, 19.0, 23.0];
    let null = far.iter().map(|s| score_at(v, &spans, &starts, shift + s * v.fps)).sum::<f64>() / far.len() as f64;
    let drift_ms = drift(v, &spans, &starts, shift).filter(|d| d.sure >= PART_SURE && d.gain >= PART_GAIN).map_or(0, |d| d.ms);
    let kind = if best_score < POOR || best_score - null < LIFT {
        SyncKind::Poor
    } else if drift_ms.abs() >= DRIFT_MS {
        SyncKind::Drifts
    } else if offset_ms.abs() >= OFFSET_MIN_MS && confidence >= OFFSET_SURE && (word_timed || best_score > given) && clear_move {
        if best_score >= MOVE_SCORE && fit(v, &spans, &starts, shift) >= MOVE_FIT {
            SyncKind::Shifted
        } else if given + LIFT < null {
            // The suggested move is unreliable and the supplied timing
            // scores below chance. Prefer another service that fits.
            SyncKind::Poor
        } else {
            SyncKind::Unsure
        }
    } else if fit(v, &spans, &starts, at) > noise(v, &fits, at).0 {
        SyncKind::Fits
    } else {
        SyncKind::Unsure
    };
    let score = if kind == SyncKind::Shifted { best_score } else { given };
    (SyncCheck { kind, score, best_score, offset_ms, confidence, drift_ms }, given)
}

#[cfg(test)]
pub(crate) mod tests {
    //! Synthetic songs with a sung line at known times (nori-player's AutoMix evaluation songs), and made-up
    //! lyric timings over them: exact, shifted, drifted, another song's, at random. The words are invented
    //! placeholders.

    use super::*;
    use nori_model::{LyricWord, LyricsTiming};

    fn sung_span(l: &Lyrics, timing: LyricsTiming) -> Option<(i64, i64)> {
        let phrases = sung_phrases(l, timing);
        let spans = phrases.spans();
        Some((spans.first()?.start_ms, spans.last()?.end_ms))
    }

    #[test]
    fn word_times_bound_the_lead_inside_a_display_line() {
        let line = LyricLine {
            start_ms: 2_000, end_ms: 20_000, text: "two words".into(),
            words: vec![
                LyricWord { start_ms: 2_700, end_ms: 3_050, ..Default::default() },
                LyricWord { start_ms: 6_000, end_ms: 6_250, ..Default::default() },
            ],
            ..Default::default()
        };
        let backing = LyricLine { start_ms: 9_000, end_ms: 11_000, background: true, text: "oh".into(), ..Default::default() };
        let marker = LyricLine { start_ms: 30_000, end_ms: 35_000, text: "[Instrumental]".into(), ..Default::default() };
        let l = Lyrics { synced: true, word_timed: true, lines: vec![line, backing, marker], ..Default::default() };
        assert_eq!(sung_phrases(&l, LyricsTiming::Automatic { ms: 500 }).spans(), [
            VocalSpan { start_ms: 2_200, end_ms: 2_550 }, VocalSpan { start_ms: 5_500, end_ms: 5_750 },
        ]);
    }

    #[test]
    fn an_adlib_after_the_lead_is_sung_whether_or_not_it_has_moved_to_the_backing() {
        for lrc in ["[00:12.00]<00:12.00>Hey <00:13.00>you <00:14.00>(hey) <00:15.00>\n", "[00:12.00]Hey you (hey you)\n[00:30.00]Next\n"] {
            let flat = crate::lyrics::from_lrc(lrc);
            let mut shown = flat.clone();
            crate::voices::arrange(&mut shown);
            assert_ne!(shown, flat);
            let phrases = |l| sung_phrases(l, LyricsTiming::Automatic { ms: 0 });
            assert_eq!(phrases(&shown).spans(), phrases(&flat).spans());
        }
    }

    #[test]
    fn line_starts_leave_space_for_an_instrumental_break() {
        let l = crate::formats::from_lines(true, vec![(2_000, "one".into()), (16_000, "two".into()), (19_000, "three".into())]);
        let phrases = sung_phrases(&l, LyricsTiming::Automatic { ms: 500 });
        let phrases = phrases.spans();
        assert!(phrases.iter().all(|s| s.end_ms <= 6_000 || s.start_ms >= 15_500), "{phrases:?}");
        assert_eq!(phrases.first().unwrap().start_ms, 1_500);
        assert!(phrases.last().unwrap().end_ms > 18_500);
    }

    #[test]
    fn a_riff_cannot_pull_the_words_off_a_clear_voice() {
        let mut curve = VocalCurve { fps: 20.0, t0: 0.025, level: vec![10; 2_000], loudness: vec![10; 2_000] };
        let mut lines = Vec::new();
        for start in [6, 10, 18, 27, 35, 40, 52, 59, 64, 71, 79, 87] {
            let frame = start * 20;
            curve.loudness[frame..frame + 32].fill(200);
            curve.level[frame + 22..frame + 54].fill(200);
            let start_ms = start as i64 * 1_000;
            lines.push(LyricLine { start_ms, end_ms: start_ms + 1_600, text: "a short phrase".into(), ..Default::default() });
        }
        let l = Lyrics { synced: true, lines, ..Default::default() };
        let result = check(&l, &curve).unwrap();
        assert_eq!(result.applied_ms(), 0, "{result:?}");
    }

    #[test]
    fn timed_rests_anchor_both_ends_of_a_phrase() {
        let mut level = vec![10; 80 * 20];
        let mut lines = Vec::new();
        for (i, start) in [5, 9, 15, 23, 26, 34, 39, 43, 53, 58, 61, 69].into_iter().enumerate() {
            let from = start * 20;
            let to = from + 24 + i % 4 * 5;
            level[from..to].fill(200);
            lines.push(LyricLine {
                start_ms: from as i64 * 50 + 1_200, end_ms: to as i64 * 50 + 1_200,
                text: "a phrase with a clear end".into(), ..Default::default()
            });
        }
        let curve = VocalCurve { fps: 20.0, t0: 0.025, level, loudness: vec![] };
        let l = Lyrics { synced: true, lines, ..Default::default() };
        let c = check(&l, &curve).unwrap();
        assert!((c.applied_ms() - 1_200).abs() <= 60, "{c:?}");
    }

    #[test]
    fn words_are_sung_from_the_first_line_to_the_last_where_they_fit() {
        let line = |start_ms, end_ms, text: &str| LyricLine { start_ms, end_ms, text: text.into(), ..Default::default() };
        let l = Lyrics { synced: true, lines: vec![line(1_000, 3_000, "♪"), line(12_000, 15_000, "lomira teshvan"), line(80_000, 83_500, "korupel"), line(90_000, 95_000, "...")], ..Default::default() };
        // Shown 500 ms later than the playhead: the song sings them 500 ms sooner.
        assert_eq!(sung_span(&l, LyricsTiming::Automatic { ms: 500 }), Some((11_500, 83_000)));
        assert_eq!(sung_span(&l, LyricsTiming::Yours { ms: -200, automatic: None }), Some((12_200, 83_700)));
        for unheard in [LyricsTiming::NotChecked, LyricsTiming::DoesNotFit, LyricsTiming::Unsure] {
            assert_eq!(sung_span(&l, unheard), None, "{unheard:?}");
        }
        assert_eq!(sung_span(&Lyrics { synced: false, ..l }, LyricsTiming::Automatic { ms: 0 }), None);
    }
    use nori_player::automix::analysis::Analyzer;
    use nori_player::automix::eval::{Rng, Song, Style, FULL, SUNG};

    /// Invented words, one per sung note: about as many letters a second as a sung line has.
    const SYLLABLES: [&str; 12] = ["lomira", "teshvan", "korupel", "sumidah", "netori", "falquen", "birosa", "mekanu", "dovelin", "saruto", "pemial", "quorest"];

    /// A song's curve and its sung phrases: each a run of notes with no gap of a breath, as (start, end) of
    /// every note, seconds.
    pub(crate) fn sung(song: &Song) -> (VocalCurve, Vec<Vec<(f64, f64)>>, f64) {
        let (x, truth) = song.render();
        let mut a = Analyzer::new(song.rate, 0);
        a.feed(&x);
        let curve = a.take_features().voice_curve();
        let mut phrases: Vec<Vec<(f64, f64)>> = Vec::new();
        for n in truth.voice {
            match phrases.last_mut() {
                Some(p) if n.0 - p.last().unwrap().1 < 0.15 => p.push(n),
                _ => phrases.push(vec![n]),
            }
        }
        (curve, phrases, x.len() as f64 / song.rate as f64)
    }

    /// A word is timed from its first consonant, this long before the synthetic voice's pitched note (the
    /// synthetic voice has no consonants; a real one does, and real word timings start with it).
    const CONSONANT_S: f64 = LAG_MS as f64 / 1000.0;

    /// Lines over `phrases` (a line per phrase, or two when `split`: the second starting mid-phrase with no
    /// breath), every time mapped through `at` (seconds to seconds), timed by word or by line, as real
    /// services time them: words from their consonant ([`CONSONANT_S`]), and a line-timed line a little
    /// before its first word ([`LINE_LEAD_MS`]). A line-timed line ends where the next starts, as LRC has it.
    pub(crate) fn lyrics(phrases: &[Vec<(f64, f64)>], split: bool, word_timed: bool, at: &dyn Fn(f64) -> f64) -> Lyrics {
        let mut groups: Vec<&[(f64, f64)]> = Vec::new();
        for p in phrases {
            if split && p.len() >= 4 {
                let (a, b) = p.split_at(p.len() / 2);
                groups.extend([a, b]);
            } else {
                groups.push(p);
            }
        }
        let mut lines: Vec<LyricLine> = Vec::new();
        for (g, notes) in groups.iter().enumerate() {
            let mut text = String::new();
            let mut words = Vec::new();
            for (k, (a, b)) in notes.iter().enumerate() {
                if !text.is_empty() {
                    text.push(' ');
                }
                let start = text.encode_utf16().count() as u32;
                text.push_str(SYLLABLES[(g * 5 + k) % SYLLABLES.len()]);
                let end = text.encode_utf16().count() as u32;
                words.push(LyricWord { start_ms: ((at(*a) - CONSONANT_S) * 1000.0).round() as i64, end_ms: (at(*b) * 1000.0).round() as i64, start, end });
            }
            let start_ms = words[0].start_ms - if word_timed { 0 } else { LINE_LEAD_MS };
            lines.push(LyricLine { start_ms, end_ms: words.last().unwrap().end_ms, text, words: if word_timed { words } else { Vec::new() }, ..Default::default() });
        }
        if !word_timed {
            for i in 0..lines.len().saturating_sub(1) {
                lines[i].end_ms = lines[i + 1].start_ms;
            }
        }
        Lyrics { synced: true, word_timed, lines, ..Default::default() }
    }

    /// Lines at random times over `secs`, as many as `n`: lyrics that are nobody's timing of this song.
    fn random(n: usize, secs: f64, seed: u64) -> Lyrics {
        let mut rng = Rng(seed);
        let mut t: Vec<f64> = (0..n).map(|_| 5.0 + rng.unit() * (secs - 10.0)).collect();
        t.sort_by(f64::total_cmp);
        let phrases: Vec<Vec<(f64, f64)>> = t.iter().map(|a| vec![(*a, a + 1.0), (a + 1.0, a + 2.0), (a + 2.0, a + 3.0)]).collect();
        lyrics(&phrases, false, false, &|x| x)
    }

    fn song() -> Song {
        Song { sections: vec![(4, FULL), (12, SUNG), (6, FULL), (12, SUNG), (4, FULL)], ..Song::new("sync", Style::Backbeat, 112.0, 2, false) }
    }

    #[test]
    fn fits() {
        let (curve, phrases, _) = sung(&song());
        let exact = check(&lyrics(&phrases, false, false, &|t| t), &curve).unwrap();
        assert_eq!(exact.kind, SyncKind::Fits, "{exact:?}");
        // The curve hears this voice up to 150 ms late: its notes have no consonant, and the curve waits for their
        // harmonics to last. Real voices it hears on time (`real_songs_are_moved_only_when_right`).
        let heard = exact.offset_ms;
        assert!(exact.score > 0.7 && (-150..=0).contains(&heard) && exact.applied_ms() == 0, "{exact:?}");
        for late in [-2.0, -1.0, 1.0, 2.0] {
            let c = check(&lyrics(&phrases, false, false, &|t| t + late), &curve).unwrap();
            assert_eq!(c.kind, SyncKind::Shifted, "{late}: {c:?}");
            assert!(((c.applied_ms() - heard) as f64 - late * 1000.0).abs() < 120.0, "{late} s late read as {c:?}");
            assert!(c.score > exact.score - 0.1, "put right, they fit as well as the exact ones: {c:?}");
        }
        let words = check(&lyrics(&phrases, true, true, &|t| t + 0.5), &curve).unwrap();
        assert!((words.offset_ms - heard - 500).abs() < 120 && words.kind == SyncKind::Shifted, "word-timed: {words:?}");

        // Drift and poor fit.
        let (curve, phrases, secs) = sung(&song());
        let mid = phrases[phrases.len() / 2][0].0;
        let edit = check(&lyrics(&phrases, true, false, &|t| if t < mid - 0.1 { t } else { t + 2.0 }), &curve).unwrap();
        assert_eq!(edit.kind, SyncKind::Drifts, "{edit:?}");
        assert!((edit.drift_ms - 2000).abs() < 250 && edit.applied_ms() == 0, "{edit:?}");
        let wrong = check(&random(2 * phrases.len(), secs, 7), &curve).unwrap();
        // Poor or drifting, demoted the same either way (trust.rs): at random, some part of it fits somewhere.
        assert!(matches!(wrong.kind, SyncKind::Poor | SyncKind::Drifts), "{wrong:?}");
        assert_eq!(timing(Some(wrong)), nori_model::LyricsTiming::DoesNotFit, "never shown as checked and on time");
        assert_eq!(timing(Some(edit)), nori_model::LyricsTiming::DoesNotFit, "another version's timing does not fit either");
        let at_once = check(&lyrics(&phrases, false, false, &|_| 0.2), &curve);
        assert_eq!(timing(at_once), nori_model::LyricsTiming::DoesNotFit, "every line at one time: {at_once:?}");
        let mut plain = lyrics(&phrases, false, false, &|t| t);
        plain.synced = false;
        assert_eq!(check(&plain, &curve), None, "untimed words are not checked");
        let few = Lyrics { lines: plain.lines[..3].to_vec(), synced: true, ..plain.clone() };
        assert_eq!(check(&few, &curve).map(|c| c.kind), Some(SyncKind::Unsure), "three lines say too little");
        let flat = VocalCurve { fps: curve.fps, t0: curve.t0, level: vec![40; curve.level.len()], ..Default::default() };
        let unsure = check(&lyrics(&phrases, false, false, &|t| t), &flat);
        assert_eq!(unsure.map(|c| c.kind), Some(SyncKind::Unsure), "a curve with no voice in it says nothing");
        assert_eq!(timing(unsure), nori_model::LyricsTiming::Unsure, "checked, not left as not checked yet");
    }

    /// Every line of `l` moved by `by(line index)` ms.
    fn moved(l: &Lyrics, by: &dyn Fn(usize) -> i64) -> Lyrics {
        let mut l = l.clone();
        for (i, line) in l.lines.iter_mut().enumerate() {
            let d = by(i);
            line.start_ms += d;
            line.end_ms += d;
            for w in &mut line.words {
                w.start_ms += d;
                w.end_ms += d;
            }
        }
        l
    }

    /// The one offset put on timings that are off as real ones are: every line within 20 ms of where the
    /// curve hears the exact timing (each song's curve hears its voice a little early or late, the same
    /// for every timing of it), and parts timed apart read as another version, not a compromise. Over the
    /// busy band, a move no clearer than the fit's noise may be passed up, never made wrong.
    #[test]
    fn offset_fits_the_line_starts() {
        let verses = |intro| vec![(intro, FULL), (16, SUNG), (4, FULL), (16, SUNG), (4, FULL), (16, SUNG), (4, FULL)];
        // A pop song, and a busy band: a noisy funk groove under the voice, hardly a bar without it.
        let songs = [
            Song { sections: verses(4), ..Song::new("pop", Style::Backbeat, 112.0, 2, false) },
            Song { sections: vec![(2, FULL), (16, SUNG), (2, FULL), (16, SUNG), (2, FULL), (16, SUNG), (2, FULL)], noise: 0.05, ..Song::new("busy", Style::Funk, 104.0, 10, false) },
        ];
        for song in &songs {
            let (curve, phrases, _) = sung(song);
            let exact = lyrics(&phrases, false, false, &|t| t);
            let heard = check(&exact, &curve).unwrap().offset_ms;
            // Lines the movement leaves unsure are moved by the loudness, which hears this voice (no consonant)
            // sooner: such a move is measured from where the loudness hears the exact lines.
            let movement = VocalCurve { loudness: Vec::new(), ..curve.clone() };
            let loudness = VocalCurve { level: curve.loudness.clone(), loudness: Vec::new(), ..curve.clone() };
            let heard_loud = check(&exact, &loudness).unwrap().offset_ms;
            if song.name == "pop" {
                assert!((-150..=0).contains(&heard), "the pop song's curve hears the voice at most 150 ms late (see `fits`): {heard}");
            }
            let mut rng = Rng(song.seed);
            let jitter: Vec<i64> = (0..exact.lines.len()).map(|_| (rng.gauss() * 40.0).round() as i64).collect();
            let mut sorted = jitter.clone();
            sorted.sort();
            let median = (sorted[(sorted.len() - 1) / 2] + sorted[sorted.len() / 2]) / 2;
            let reworded = |late: i64, text: &dyn Fn(&str) -> String| {
                let mut l = moved(&exact, &|_| late);
                l.lines.iter_mut().for_each(|x| x.text = text(&x.text));
                l
            };
            // (what, lyrics, how late, how close the offset must come)
            let cases: Vec<(&str, Lyrics, i64, i64)> = vec![
                ("early", moved(&exact, &|_| -2600), -2600, 20),
                ("a little early", moved(&exact, &|_| -1370), -1370, 20),
                ("a little late", moved(&exact, &|_| 310), 310, 20),
                ("late", moved(&exact, &|_| 1900), 1900, 20),
                ("word-timed", lyrics(&phrases, true, true, &|t| t - 1.2), -1200, 20),
                // The median line's own onset is heard a little off too.
                ("noisy line starts", moved(&exact, &|i| 1100 + jitter[i]), 1100 + median, 25),
                ("a few lines far off", moved(&exact, &|i| -700 + [0, 0, 0, 1500, 0, -1800, 0][i % 7]), -700, 20),
                // The lines' sung spans are guessed from their length, so wordy or terse lines must not move it.
                ("wordy lines", reworded(600, &|t| format!("{t} {t} {t}")), 600, 20),
                ("terse lines", reworded(-400, &|_| "oh".into()), -400, 20),
                ("a version with a longer intro", moved(&exact, &|_| 4200), 4200, 20),
            ];
            for (name, l, late, within) in cases {
                let c = check(&l, &curve).unwrap();
                let want = if c.offset_ms.abs() >= OFFSET_MIN_MS { SyncKind::Shifted } else { SyncKind::Fits };
                // The busy band may pass a move up: left as it is, unsure where the lines fit no better than slid off.
                let passed_up = song.name == "busy" && want == SyncKind::Shifted && matches!(c.kind, SyncKind::Fits | SyncKind::Unsure);
                assert!(c.kind == want || passed_up, "{}, {name}: {c:?}", song.name);
                let from = if check(&l, &movement).unwrap().kind == SyncKind::Unsure { heard_loud } else { heard };
                assert!(passed_up || (c.offset_ms - from - late).abs() <= within, "{}, {name}: {late} ms late read as {c:?}", song.name);
            }
            let mid = phrases[phrases.len() / 2][0].0;
            for late in [-1.2, 1.5] {
                let half = check(&lyrics(&phrases, true, false, &|t| if t < mid - 0.1 { t } else { t + late }), &curve).unwrap();
                assert_eq!(half.kind, SyncKind::Drifts, "{}, second half {late} s late: {half:?}", song.name);
                assert_eq!(half.applied_ms(), 0, "{}: {half:?}", song.name);
            }
        }
    }

    /// A song that repeats itself: a line every 3.6 s, the first heard faintly, and sung once more after
    /// the last (no line of its own). Lyrics half a second late fit nearly as well a line later, and must
    /// not be moved there.
    #[test]
    fn a_line_off_is_not_taken() {
        let (fps, period, first, lines) = (20.0, 3.6, 10.0, 6);
        let mut level = vec![40u8; 130 * 20];
        for k in 0..=lines {
            let a = ((first + k as f64 * period) * fps) as usize;
            level[a..a + 48].fill(if k == 0 { 50 } else { 200 });
        }
        let line = |k: usize| {
            let start_ms = ((first + k as f64 * period) * 1000.0) as i64 - LAG_MS - LINE_LEAD_MS + 500;
            LyricLine { start_ms, end_ms: start_ms + 3_600, text: "lomira teshvan korupel".into(), ..Default::default() }
        };
        let late = Lyrics { synced: true, lines: (0..lines).map(line).collect(), ..Default::default() };
        let c = check(&late, &VocalCurve { fps: fps as f32, t0: 0.0, level, ..Default::default() }).unwrap();
        assert!((0..=500).contains(&c.applied_ms()), "half a second late, not a line early: {c:?}");
    }

    /// A band that swells a beat before every line (strings, a chord held into the verse), the curve
    /// hearing the voice over it hardly at all, as on Radiohead's Climbing Up the Walls: the lines rise
    /// with the swell slid 1.1 s early, and their words sit inside the loud stretch either way. Word-timed
    /// lyrics timed right are left alone.
    #[test]
    fn a_swell_before_the_voice_is_not_taken() {
        let fps = 17.2;
        let mut rng = Rng(5);
        let mut level: Vec<u8> = (0..(150.0 * fps) as usize).map(|_| (60.0 + 20.0 * rng.unit()) as u8).collect();
        let mut lines = Vec::new();
        for k in 0..16 {
            let start = 20.0 + k as f64 * 6.4 + if k >= 8 { 10.0 } else { 0.0 };
            let (swell, voice, end) = (((start - 1.1) * fps) as usize, (start * fps) as usize, ((start + 4.5) * fps) as usize);
            for (i, x) in level[swell..end].iter_mut().enumerate() {
                *x = (100.0 + 20.0 * rng.unit() + if swell + i >= voice { 5.0 } else { 0.0 }) as u8;
            }
            let start_ms = (start * 1000.0) as i64 - LAG_MS;
            let words = (0..5).map(|w| LyricWord { start_ms: start_ms + w * 900, end_ms: start_ms + w * 900 + 800, start: 7 * w as u32, end: 7 * w as u32 + 6 }).collect();
            lines.push(LyricLine { start_ms, end_ms: start_ms + 4_400, text: "lomira teshva korupe sumida netori".into(), words, ..Default::default() });
        }
        let c = check(&Lyrics { synced: true, word_timed: true, lines, ..Default::default() }, &VocalCurve { fps: fps as f32, t0: 0.0, level, ..Default::default() }).unwrap();
        assert_eq!(c.applied_ms(), 0, "{c:?}");
    }

    /// Songs whose truth is itself in doubt: on Teardrop every service's timing, Apple's included, reads
    /// about 400 ms late against this recording's voice.
    const DOUBTFUL: [&str; 1] = ["teardrop"];

    fn testdata() -> String {
        format!("{}/testdata", std::env::var("CARGO_MANIFEST_DIR").unwrap())
    }

    /// A real song's vocal curve (testdata/`path`) and each service's answer: the service, its lines with the words
    /// left out, and how late it truly runs.
    pub(crate) fn real_song(path: &str) -> (VocalCurve, Vec<(String, Lyrics, i64)>) {
        let curve = VocalCurve::decode(&std::fs::read(format!("{}/{path}.curve", testdata())).unwrap()).unwrap();
        let answers: Vec<serde_json::Value> = serde_json::from_str(&std::fs::read_to_string(format!("{}/{path}.json", testdata())).unwrap()).unwrap();
        let answers = answers.iter().map(|a| {
            let lines = a["lines"].as_array().unwrap().iter().map(|l| {
                let ms = |v: &serde_json::Value| v.as_i64().unwrap();
                let words = l[4].as_array().unwrap().iter().map(|w| LyricWord { start_ms: ms(&w[0]), end_ms: ms(&w[1]), start: 0, end: 0 }).collect();
                LyricLine { start_ms: ms(&l[0]), end_ms: ms(&l[1]), text: "x".repeat(l[2].as_u64().unwrap() as usize), background: l[3].as_bool().unwrap(), words, ..Default::default() }
            });
            let lyrics = Lyrics { synced: true, word_timed: a["word_timed"].as_bool().unwrap(), lines: lines.collect(), ..Default::default() };
            (a["service"].as_str().unwrap().to_string(), lyrics, a["truth_ms"].as_i64().unwrap())
        });
        (curve, answers.collect())
    }

    #[test]
    fn a_repeating_beat_cannot_move_a_nearly_aligned_rap() {
        let (curve, answers) = real_song("rap/venom");
        let (_, lines, truth) = answers.iter().find(|(service, _, _)| service == "Lrclib").unwrap();
        let result = check(lines, &curve).unwrap();
        // The strongest peak is a second late, but the measured service
        // timing was already within the normal reading tolerance.
        assert!(truth.abs() < OFFSET_MIN_MS);
        assert_eq!(result.kind, SyncKind::Poor);
        assert_eq!(result.applied_ms(), 0, "{result:?}");
    }

    #[test]
    fn padded_releases_keep_the_next_attack() {
        for (song, service) in [("rehab", "Kugou"), ("shake", "BetterLyrics")] {
            let (curve, answers) = real_song(&format!("sync/{song}"));
            let (_, lyrics, truth) = answers.iter().find(|(s, _, _)| s == service).unwrap();
            let c = check(lyrics, &curve).unwrap();
            assert!(matches!(c.kind, SyncKind::Fits | SyncKind::Shifted) && c.applied_ms().abs_diff(*truth) <= 150, "{song}: {c:?}");
        }
    }

    /// On X Gon' Give It To Ya (testdata/rap/xgon, YouTube Music's Opus stream) the curve's movement follows the
    /// beat's riff more often than the rapped voice, so Kugou's lines (about 450 ms late against the vocals alone,
    /// through HT-Demucs, word onset by word onset) fit no better where they are than slid off: unsure. The voice
    /// band's loudness places them.
    #[test]
    fn rap_the_movement_cannot_place_is_placed_by_the_loudness() {
        let (curve, answers) = real_song("rap/xgon");
        let (_, kugou, truth) = &answers[0];
        let moved = VocalCurve { loudness: Vec::new(), ..curve.clone() };
        assert_eq!(timing(check(kugou, &moved)), nori_model::LyricsTiming::Unsure, "by the movement alone: {:?}", check(kugou, &moved));
        let c = check(kugou, &curve).unwrap();
        assert!(c.kind == SyncKind::Shifted && (c.offset_ms - truth).abs() <= 150, "{truth} ms late read as {c:?}");
    }

    /// 22 real songs (testdata/sync): each one's vocal curve, and every lyrics service's answer for it as
    /// line and word times with the words left out, with how late it truly runs (its lines against Apple
    /// Music's word timing of the same words; on Smells Like Teen Spirit, Unison's, as BiniLyrics' runs a second
    /// before the voice the spectrogram shows). A move more than 300 ms from the truth is wrong.
    #[test]
    fn real_songs_are_moved_only_when_right() {
        let mut keys: Vec<String> = std::fs::read_dir(format!("{}/sync", testdata())).unwrap().filter_map(|e| e.ok()?.file_name().to_str()?.strip_suffix(".curve").map(str::to_string)).collect();
        keys.sort();
        let next = std::sync::atomic::AtomicUsize::new(0);
        let parts: Vec<_> = std::thread::scope(|s| {
            let workers: Vec<_> = (0..4)
                .map(|_| {
                    s.spawn(|| {
                        let (mut errors, mut wrong, mut doubtful_wrong, mut right, mut missed) = (Vec::new(), Vec::new(), 0, 0, 0);
                        while let Some(key) = keys.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                            let (curve, answers) = real_song(&format!("sync/{key}"));
                            for (service, lyrics, truth) in answers {
                                let c = check(&lyrics, &curve);
                                let applied = c.map_or(0, |c| c.applied_ms());
                                let off = (applied - truth).abs();
                                // Another version's timing, beyond any move: nothing to measure.
                                if truth.abs() <= WIDE_REACH_MS {
                                    errors.push(off);
                                }
                                match c.map(|c| c.kind) {
                                    Some(SyncKind::Shifted) if off > 300 && DOUBTFUL.contains(&key.as_str()) => doubtful_wrong += 1,
                                    Some(SyncKind::Shifted) if off > 300 => wrong.push(format!("{key} {service}: {truth} ms late, moved {applied}")),
                                    Some(SyncKind::Shifted) if truth.abs() > 300 => right += 1,
                                    Some(SyncKind::Shifted) => {}
                                    _ if truth.abs() > 300 && truth.abs() <= WIDE_REACH_MS => missed += 1,
                                    _ => {}
                                }
                            }
                        }
                        (errors, wrong, doubtful_wrong, right, missed)
                    })
                })
                .collect();
            workers.into_iter().map(|w| w.join().unwrap()).collect()
        });
        let (mut errors, mut wrong, mut doubtful_wrong, mut right, mut missed) = (Vec::new(), Vec::new(), 0, 0, 0);
        for (e, w, d, r, m) in parts {
            errors.extend(e);
            wrong.extend(w);
            doubtful_wrong += d;
            right += r;
            missed += m;
        }
        errors.sort();
        let median = errors[errors.len() / 2];
        assert!(wrong.is_empty(), "wrong moves: {wrong:#?}");
        assert!(doubtful_wrong <= 3, "{doubtful_wrong} moves against a doubtful truth");
        assert!(right >= 13, "only {right} answers off by more than 300 ms moved right");
        assert!(missed <= 12, "{missed} answers off by more than 300 ms left alone");
        assert!(median <= 17, "median error {median} ms");
    }
}
