//! An end's beats as a tempo curve (docs/research/automix-novel.md, section 1, steps 2 and 3): a beat missed is filled
//! and one added is dropped by a dynamic program over the beats heard, then a Whittaker smoother draws the tempo
//! through them, as stiff as cross-validation allows. A live band's slow drift stays in the curve; its looseness from
//! hit to hit is left over as each beat's residual.

use crate::types::Beat;

/// The fewest beats a curve is drawn through.
const MIN_BEATS: usize = 8;
/// Beats each side whose intervals give a beat its local period.
const PERIOD_SPAN: usize = 8;
/// How far back a beat may follow the one before it, skipping the extra ones between.
const LOOK_BACK: usize = 5;
/// Beats at most filled into one gap.
const MAX_FILLED: usize = 2;
/// What a gap off the local period costs, per squared octave: a gap 10 % long costs about two beats heard.
const TIGHTNESS: f64 = 100.0;
/// A beat filled in costs as much as one heard on an attack.
const FILL_COST: f64 = 1.0;
/// What a beat kept is worth: one on an attack, one without.
const SURE_WORTH: f64 = 1.0;
const UNSURE_WORTH: f64 = 0.3;
/// The smoother's weight of a beat on an attack, one without, and one filled in.
const SURE_WEIGHT: f64 = 1.0;
const UNSURE_WEIGHT: f64 = 0.3;
const FILLED_WEIGHT: f64 = 0.05;
/// Stiffnesses tried, as powers of ten, in quarter steps.
const LAMBDA_POWERS: (i32, i32) = (0, 28);
/// The bisquare's reach, in robust deviations of the beats off their neighbours' middle, and never under this many ms.
const BISQUARE_SPREAD: f64 = 4.685;
const BISQUARE_MIN_MS: f64 = 15.0;
/// What makes a curve one the next song can follow: enough beats, few filled in, most on attacks, the hits within
/// this many ms of the curve (robust deviation), and the tempo changing at most this share over any four bars.
const HOLD_MIN_BEATS: usize = 16;
const HOLD_MAX_FILLED: f64 = 0.2;
const HOLD_MIN_SURE: f64 = 0.5;
const HOLD_SCATTER_MS: f64 = 15.0;
const HOLD_TEMPO_CHANGE: f64 = 0.06;
/// The same deviation from a curve evened out ([`Curve::evened`]).
const EVEN_SCATTER_MS: f64 = 30.0;
/// And how much of it a curve may leave that is stiffer than one tempo takes: more could be the band.
const EVEN_SLACK_MS: f64 = 22.0;
/// The fewest bars of one tempo worth mixing over in an end that does not keep to it throughout: an ending, an opening.
const RUN_MIN_BARS: [usize; 2] = [8, 6];
/// A song slows to its end when its last bar is this much slower than the bars before its last four.
pub(crate) const SLOWS_BY: f64 = 0.03;
/// By which no beat can be set against it at all; less is a band easing off, whose beats can be followed.
pub(crate) const SLOWS_FAR: f64 = 0.07;
/// Where slowing starts: the first beat this much slower than before.
const SLOWING: f64 = 0.01;

/// One beat on the curve.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Point {
    /// Where it was heard, ms; for a beat filled in, where the beats around it put it.
    pub heard_ms: f64,
    /// Where the curve puts it, ms.
    pub smooth_ms: f64,
    /// It sits on an attack heard.
    pub sure: bool,
    /// Filled into a gap where a beat was missed.
    pub filled: bool,
    pub downbeat: bool,
    /// Too far off the curve to steer it (a push, a fill, a misplaced peak).
    pub outlier: bool,
}

/// An end's cleaned beats and the curve through them.
#[derive(Clone, Debug)]
pub(crate) struct Curve {
    pub points: Vec<Point>,
}

impl Curve {
    /// The curve through `beats` (in order); None for fewer than [`MIN_BEATS`].
    pub fn of(beats: &[Beat]) -> Option<Curve> {
        if beats.len() < MIN_BEATS {
            return None;
        }
        let mut points = clean(beats);
        if points.len() < MIN_BEATS {
            return None;
        }
        smooth(&mut points, LAMBDA_POWERS.0);
        Some(Curve { points })
    }

    /// The curve through `beats` drawn as stiff as they allow, for a tracker that puts each beat a little early or late
    /// over music that keeps to one tempo: None where they then lie off it ([`EVEN_SCATTER_MS`]), or do not keep to one.
    pub fn evened(beats: &[Beat], meter: usize) -> Option<Curve> {
        let mut curve = Curve::of(beats)?;
        let filled = curve.points.iter().filter(|p| p.filled).count();
        if curve.points.len() < RUN_MIN_BARS[0] * meter || filled as f64 > HOLD_MAX_FILLED * curve.points.len() as f64 {
            return None;
        }
        let mut found: Option<(f64, Curve)> = None;
        for stiff in (LAMBDA_POWERS.0..=LAMBDA_POWERS.1).step_by(4) {
            smooth(&mut curve.points, stiff);
            let scatter = curve.scatter_ms();
            if curve.steady(meter) && scatter <= found.as_ref().map_or(EVEN_SCATTER_MS, |(first, _)| EVEN_SLACK_MS.max(*first)) {
                found = Some((found.map_or(scatter, |(first, _)| first), curve.clone()));
            }
        }
        found.map(|(_, curve)| curve)
    }

    /// Its beats where the curve puts them.
    pub fn beats(&self) -> Vec<Beat> {
        self.points.iter().map(|p| Beat { at_ms: p.smooth_ms.round() as i64, downbeat: p.downbeat, sure: p.sure && !p.filled }).collect()
    }

    /// Beat interval `k`, ms, on the curve.
    fn ibi(&self, k: usize) -> f64 {
        self.points[k + 1].smooth_ms - self.points[k].smooth_ms
    }

    /// The median beat interval over the first `n` beats (`first`), else the last, ms.
    pub fn period(&self, first: bool, n: usize) -> f64 {
        let m = self.points.len() - 1;
        let n = n.clamp(1, m);
        let range = if first { 0..n } else { m - n..m };
        let mut ibis: Vec<f64> = range.map(|k| self.ibi(k)).collect();
        ibis.sort_unstable_by(f64::total_cmp);
        ibis[ibis.len() / 2]
    }

    /// The most the tempo changes over any `span` beats, as a share.
    pub fn tempo_change(&self, span: usize) -> f64 {
        let m = self.points.len() - 1;
        let mut most: f64 = 0.0;
        for i in 0..m {
            for j in i + 1..m.min(i + span + 1) {
                most = most.max((self.ibi(j) / self.ibi(i)).ln().abs());
            }
        }
        most.exp() - 1.0
    }

    /// The robust deviation of the beats heard on attacks from the curve, ms.
    pub fn scatter_ms(&self) -> f64 {
        let r: Vec<f64> = self.points.iter().filter(|p| p.sure && !p.filled && !p.outlier).map(|p| p.heard_ms - p.smooth_ms).collect();
        robust_deviation(&r)
    }

    /// Whether the next song can follow these beats one by one: see [`HOLD_TEMPO_CHANGE`] and the rest.
    pub fn holds(&self, meter: usize) -> bool {
        let n = self.points.len();
        let filled = self.points.iter().filter(|p| p.filled).count();
        let sure = self.points.iter().filter(|p| p.sure && !p.filled).count();
        n >= HOLD_MIN_BEATS
            && (filled as f64) <= HOLD_MAX_FILLED * n as f64
            && (sure as f64) >= HOLD_MIN_SURE * (n - filled) as f64
            && self.scatter_ms() <= HOLD_SCATTER_MS
            && self.steady(meter)
    }

    /// The beats the next song can follow: all of them where they hold; else the run of one tempo nearest the edge of
    /// the song (`first`, its opening), drawn anew. A band stopping, slowing or losing the beat for a bar somewhere in
    /// its last minute says nothing of the bars around it.
    pub fn held(&self, first: bool, meter: usize) -> Option<Curve> {
        let mut runs = self.held_runs(first, meter);
        if first { runs.next() } else { runs.last() }
    }

    /// Every run of them the next song can follow, in order: see [`Curve::held`].
    pub fn held_runs(&self, first: bool, meter: usize) -> impl Iterator<Item = Curve> + '_ {
        let whole = self.holds(meter);
        let runs = if whole { Vec::new() } else { self.runs(meter) };
        let long = move |r: &(usize, usize)| r.1 - r.0 >= RUN_MIN_BARS[usize::from(first)] * meter;
        let run = move |(from, to): (usize, usize)| {
            let drawn = |points: &[Point]| {
                let mut points = points.to_vec();
                smooth(&mut points, LAMBDA_POWERS.0);
                Curve { points }
            };
            let mut run = drawn(&self.points[from..=to]);
            // Cut to the limit on the whole curve, a run drawn anew can land just over it. It is cut again, not lost: every
            // cut leaves fewer beats, and what is left meets the same limit.
            while !run.steady(meter) {
                let all = run.points.len() - 1;
                let (from, to) = run.runs(meter).into_iter().filter(|r| long(r) && r.1 - r.0 < all).max_by_key(|r| r.1 - r.0)?;
                run = drawn(&run.points[from..=to]);
            }
            Some(run).filter(|c| c.holds(meter))
        };
        whole.then(|| self.clone()).into_iter().chain(runs.into_iter().filter(long).filter_map(run))
    }

    /// The longest runs of beats, first to last, over which the tempo changes by [`HOLD_TEMPO_CHANGE`] at most within
    /// any four bars.
    fn runs(&self, meter: usize) -> Vec<(usize, usize)> {
        let most = HOLD_TEMPO_CHANGE.ln_1p();
        let m = self.points.len() - 1;
        let (mut runs, mut from) = (Vec::new(), 0);
        for j in 1..m {
            let apart = (from.max(j.saturating_sub(4 * meter))..j).rev().find(|&i| (self.ibi(j) / self.ibi(i)).ln().abs() > most);
            if let Some(i) = apart {
                runs.push((from, j));
                from = i + 1;
            }
        }
        runs.push((from, m));
        runs
    }

    /// Whether the beats keep to one tempo, however loose: see [`HOLD_TEMPO_CHANGE`].
    pub fn steady(&self, meter: usize) -> bool {
        self.tempo_change(4 * meter) <= HOLD_TEMPO_CHANGE
    }

    /// Where an ending starts to slow (a ritardando), ms on the curve: its last bar `by` slower than the bars
    /// before its last four, from the first beat [`SLOWING`] slower than them.
    pub fn slows_from(&self, meter: usize, by: f64) -> Option<f64> {
        let m = self.points.len() - 1;
        let (last, before) = (meter, 4 * meter);
        if m < before + 2 * meter {
            return None;
        }
        let mut base: Vec<f64> = (m.saturating_sub(before + 8 * meter)..m - before).map(|k| self.ibi(k)).collect();
        base.sort_unstable_by(f64::total_cmp);
        let base = base[base.len() / 2];
        let end = (m - last..m).map(|k| self.ibi(k)).sum::<f64>() / last as f64;
        if end < base * (1.0 + by) {
            return None;
        }
        let from = (0..m).rev().take_while(|&k| self.ibi(k) > base * (1.0 + SLOWING)).last()?;
        Some(self.points[from].smooth_ms)
    }

    /// A constant grid for the stretch next to one end (`first`, else the last), `n` beats long: (bpm, a beat's place
    /// ms, the phase of the downbeats counted from it in `meter`).
    pub fn grid(&self, first: bool, n: usize, meter: usize) -> (f64, f64, i32) {
        let period = self.period(first, n);
        let k = if first { 0 } else { self.points.len() - 1 };
        let at = self.points[k].smooth_ms;
        // The downbeat nearest the anchor; the bars counted from it.
        let down = (0..self.points.len()).filter(|&j| self.points[j].downbeat).min_by_key(|&j| j.abs_diff(k));
        let phase = down.map_or(0, |j| (j as i64 - k as i64).rem_euclid(meter as i64) as i32);
        (60_000.0 / period, at, phase)
    }
}

/// `beats` cleaned as a curve's are: a beat missed filled in (not sure), one added dropped. Too few to clean are kept.
pub(crate) fn cleaned(beats: &[Beat]) -> Vec<Beat> {
    if beats.len() < MIN_BEATS {
        return beats.to_vec();
    }
    clean(beats).iter().map(|p| Beat { at_ms: p.heard_ms.round() as i64, downbeat: p.downbeat, sure: p.sure && !p.filled }).collect()
}

/// `beats` parted where the tracker lost the count: at a gap that is no whole number of the beats around it.
pub(crate) fn pieces(beats: &[Beat]) -> impl Iterator<Item = &[Beat]> {
    let t: Vec<f64> = beats.iter().map(|b| b.at_ms as f64).collect();
    let period = periods(&t);
    let mut i = 0;
    beats.chunk_by(move |a, b| {
        i += 1;
        let gap = (b.at_ms - a.at_ms) as f64 / period[i].max(1.0);
        gap < 2.5 && (gap - gap.round()).abs() <= SLIP
    })
}

/// How far off a whole number of beats a gap parts them.
const SLIP: f64 = 0.3;

/// The longest run of `beats` with no gap past [`RUN_GAP`] of their median gap, nor under [`RUN_EARLY`] of it: where
/// they were measured beat by beat, not a stray beat a stretch of unbeaten music away from the rest, nor a tracker
/// losing the beat.
pub(crate) fn steady_run(beats: &[Beat]) -> &[Beat] {
    if beats.len() < 2 {
        return beats;
    }
    let mut gaps: Vec<i64> = beats.windows(2).map(|w| w[1].at_ms - w[0].at_ms).collect();
    gaps.sort_unstable();
    let median = gaps[gaps.len() / 2] as f64;
    let (mut best, mut start) = ((0, 1), 0);
    for i in 1..beats.len() {
        let gap = (beats[i].at_ms - beats[i - 1].at_ms) as f64;
        if gap > RUN_GAP * median || gap < RUN_EARLY * median {
            start = i;
        }
        if i + 1 - start > best.1 - best.0 {
            best = (start, i + 1);
        }
    }
    &beats[best.0..best.1]
}

/// A gap past this many of a run's usual beats breaks it.
const RUN_GAP: f64 = 1.6;
/// A beat this much of a usual one after the last breaks it: a quarter of a beat early or more.
const RUN_EARLY: f64 = 0.75;

/// The local period at each beat: the median gap within [`PERIOD_SPAN`] beats.
fn periods(t: &[f64]) -> Vec<f64> {
    let gaps: Vec<f64> = t.windows(2).map(|w| w[1] - w[0]).collect();
    (0..t.len())
        .map(|j| {
            let mut near = [0.0; 2 * PERIOD_SPAN];
            let mut n = 0;
            for &gap in &gaps[j.saturating_sub(PERIOD_SPAN)..(j + PERIOD_SPAN).min(gaps.len())] {
                if gap > 0.0 {
                    near[n] = gap;
                    n += 1;
                }
            }
            let near = &mut near[..n];
            near.sort_unstable_by(f64::total_cmp);
            near.get(near.len() / 2).copied().unwrap_or(0.0)
        })
        .collect()
}

/// The beats kept, missed ones filled in (Ellis's dynamic program, made local): each kept beat follows one of the
/// [`LOOK_BACK`] before it, with up to [`MAX_FILLED`] filled between, at a cost for each gap off the local period.
fn clean(beats: &[Beat]) -> Vec<Point> {
    let n = beats.len();
    let t: Vec<f64> = beats.iter().map(|b| b.at_ms as f64).collect();
    let period = periods(&t);
    let worth = |b: &Beat| if b.sure { SURE_WORTH } else { UNSURE_WORTH };
    // Best score of a path ending on beat j, the beat before it and how many filled between.
    let mut score = vec![f64::NEG_INFINITY; n];
    let mut from: Vec<Option<(usize, usize)>> = vec![None; n];
    for j in 0..n {
        if j < LOOK_BACK {
            score[j] = worth(&beats[j]);
        }
        let p = period[j];
        if p <= 0.0 {
            continue;
        }
        for i in j.saturating_sub(LOOK_BACK)..j {
            let gap = t[j] - t[i];
            if gap <= 0.0 || !score[i].is_finite() {
                continue;
            }
            for filled in 0..=MAX_FILLED {
                let off = (gap / ((filled + 1) as f64 * p)).log2();
                let s = score[i] + worth(&beats[j]) - TIGHTNESS * off * off - FILL_COST * filled as f64;
                if s > score[j] {
                    (score[j], from[j]) = (s, Some((i, filled)));
                }
            }
        }
    }
    let Some(mut j) = (n.saturating_sub(LOOK_BACK)..n).max_by(|&x, &y| score[x].total_cmp(&score[y])) else { return Vec::new() };
    let point = |b: &Beat| Point { heard_ms: b.at_ms as f64, smooth_ms: b.at_ms as f64, sure: b.sure, filled: false, downbeat: b.downbeat, outlier: false };
    let mut out = vec![point(&beats[j])];
    while let Some((i, filled)) = from[j] {
        for f in (1..=filled).rev() {
            let at = t[i] + (t[j] - t[i]) * f as f64 / (filled + 1) as f64;
            out.push(Point { heard_ms: at, smooth_ms: at, sure: false, filled: true, downbeat: false, outlier: false });
        }
        out.push(point(&beats[i]));
        j = i;
    }
    out.reverse();
    out
}

/// The robust standard deviation (1.4826 times the median absolute deviation) of `r`.
fn robust_deviation(r: &[f64]) -> f64 {
    if r.is_empty() {
        return 0.0;
    }
    let mut v = r.to_vec();
    v.sort_unstable_by(f64::total_cmp);
    let med = v[v.len() / 2];
    let mut dev: Vec<f64> = v.iter().map(|x| (x - med).abs()).collect();
    dev.sort_unstable_by(f64::total_cmp);
    1.4826 * dev[dev.len() / 2]
}

/// How far each beat sits off the middle of its neighbours, ms: a beat pushed or pulled on its own stands out, while a
/// tempo changing beat by beat moves it little.
fn off_middle(t: &[f64]) -> Vec<f64> {
    (0..t.len()).map(|k| if k == 0 || k + 1 == t.len() { 0.0 } else { t[k] - (t[k - 1] + t[k + 1]) / 2.0 }).collect()
}

/// The Whittaker smoother (Eilers 2003) through `points`' heard times: beats off the middle of their neighbours by far
/// more than the band's usual looseness weighed down (Tukey's bisquare) and marked outliers, then the stiffness of the
/// lowest generalized cross-validation score, `least` ([`LAMBDA_POWERS`]) or more.
fn smooth(points: &mut [Point], least: i32) {
    let t: Vec<f64> = points.iter().map(|p| p.heard_ms).collect();
    let off = off_middle(&t);
    let reach = (BISQUARE_SPREAD * robust_deviation(&off)).max(BISQUARE_MIN_MS);
    let w: Vec<f64> = points
        .iter()
        .zip(&off)
        .map(|(p, o)| (if p.filled { FILLED_WEIGHT } else if p.sure { SURE_WEIGHT } else { UNSURE_WEIGHT }) * (1.0 - (o / reach).powi(2)).max(0.0).powi(2))
        .collect();
    let n = t.len() as f64;
    // Every trial fits the same beats. Keep the best fit on the
    // points and reuse the matrix bands across all stiffnesses.
    let mut work = std::array::from_fn(|_| vec![0.0; t.len()]);
    let mut best = None;
    for q in least..=LAMBDA_POWERS.1 {
        let (y, trace) = whittaker(&t, &w, 10f64.powf(q as f64 / 4.0), &mut work);
        let rss: f64 = t.iter().zip(y).zip(&w).map(|((a, b), w)| w * (a - b).powi(2)).sum();
        let gcv = n * rss / (n - trace).max(1e-9).powi(2);
        if best.is_none_or(|b| gcv < b) {
            best = Some(gcv);
            for (p, &at) in points.iter_mut().zip(y) {
                p.smooth_ms = at;
            }
        }
    }
    for (p, w) in points.iter_mut().zip(w) {
        p.outlier = w == 0.0 && !p.filled;
    }
}

/// Solves `(W + lambda D'D) y = W t`, D the second difference: the fit, and the trace of its hat matrix
/// (`sum w_k (A^-1)_kk`, from the band of the inverse, Takahashi's recursion).
fn whittaker<'a>(t: &[f64], w: &[f64], lambda: f64, work: &'a mut [Vec<f64>; 10]) -> (&'a [f64], f64) {
    let n = t.len();
    let [a0, a1, a2, d, l1, l2, y, s0, s1, s2] = work;
    // The pentadiagonal A by bands: a0 the diagonal, a1 and a2 the first and second off it.
    a0.fill(0.0);
    a1.fill(0.0);
    for k in 0..n.saturating_sub(2) {
        // Row k of D is (1, -2, 1) at k, k + 1, k + 2.
        let d = [1.0, -2.0, 1.0];
        for i in 0..3 {
            a0[k + i] += lambda * d[i] * d[i];
            if i < 2 {
                a1[k + i] += lambda * d[i] * d[i + 1];
            }
        }
        a2[k] = lambda * d[0] * d[2];
    }
    for k in 0..n {
        a0[k] += w[k];
    }
    // LDL': L unit lower with bands l1, l2.
    for k in 0..n {
        if k >= 2 {
            l2[k - 2] = a2[k - 2] / d[k - 2];
        }
        if k >= 1 {
            let back = if k >= 2 { l2[k - 2] * l1[k - 2] * d[k - 2] } else { 0.0 };
            l1[k - 1] = (a1[k - 1] - back) / d[k - 1];
        }
        let mut dk = a0[k];
        if k >= 1 {
            dk -= l1[k - 1] * l1[k - 1] * d[k - 1];
        }
        if k >= 2 {
            dk -= l2[k - 2] * l2[k - 2] * d[k - 2];
        }
        d[k] = dk.max(1e-12);
    }
    // L z = W t, then D L' y = z.
    for k in 0..n {
        y[k] = t[k] * w[k];
        if k >= 1 {
            y[k] -= l1[k - 1] * y[k - 1];
        }
        if k >= 2 {
            y[k] -= l2[k - 2] * y[k - 2];
        }
    }
    for k in (0..n).rev() {
        y[k] /= d[k];
        if k + 1 < n {
            y[k] -= l1[k] * y[k + 1];
        }
        if k + 2 < n {
            y[k] -= l2[k] * y[k + 2];
        }
    }
    // The inverse's band from the bottom: s0 its diagonal, s1 and s2 the entries one and two off it.
    for k in (0..n).rev() {
        let (l1k, l2k) = (if k + 1 < n { l1[k] } else { 0.0 }, if k + 2 < n { l2[k] } else { 0.0 });
        let (s11, s12, s22) = (
            if k + 1 < n { s0[k + 1] } else { 0.0 },
            if k + 2 < n { s1[k + 1] } else { 0.0 },
            if k + 2 < n { s0[k + 2] } else { 0.0 },
        );
        if k + 1 < n {
            s1[k] = -l1k * s11 - l2k * s12;
        }
        if k + 2 < n {
            s2[k] = -l1k * s12 - l2k * s22;
        }
        s0[k] = 1.0 / d[k] - l1k * s1[k] - l2k * s2[k];
    }
    let trace = s0.iter().zip(w).map(|(s, w)| s * w).sum();
    (y, trace)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn beats(times: impl IntoIterator<Item = f64>) -> Vec<Beat> {
        times.into_iter().enumerate().map(|(i, t)| Beat { at_ms: t.round() as i64, downbeat: i % 4 == 0, sure: true }).collect()
    }

    /// A tracker losing an ending puts beats a quarter or more early, then anywhere: the steady run stops at the first
    /// of them, as at a hole.
    #[test]
    fn a_steady_run_stops_where_beats_come_early() {
        let mut t: Vec<f64> = (0..40).map(|k| 1_000.0 + 410.0 * k as f64).collect();
        t.extend([t[39] + 250.0, t[39] + 540.0, t[39] + 1_570.0]);
        let b = beats(t.iter().copied());
        assert_eq!(steady_run(&b).len(), 40);
    }

    /// A tracker that puts each beat of a machine a little early or late loses its hold on it; evened out, the whole
    /// opening is one tempo. Not a band that speeds up.
    #[test]
    fn scattered_beats_are_evened_out() {
        let off = |k: usize| [18.0, -14.0, 4.0, -20.0, 11.0, 21.0, -7.0][k % 7];
        let scattered = beats((0..96).map(|k| 480.0 * k as f64 + off(k)));
        assert!(!Curve::of(&scattered).unwrap().holds(4));
        let even = Curve::evened(&scattered, 4).expect("one tempo");
        assert!((even.period(true, 90) - 480.0).abs() < 1.0);
        assert!(even.beats().iter().all(|b| ((b.at_ms as f64 / 480.0).round() * 480.0 - b.at_ms as f64).abs() < 8.0));
        let mut t = 0.0;
        let rushing = beats((0..96).map(|k| { t += 600.0 * 0.985f64.powi(k); t }));
        assert!(Curve::evened(&rushing, 4).is_none_or(|c| c.period(true, 8) > 1.1 * c.period(false, 8)));
    }

    /// The smoother solves its system: the fit against a dense solve, and the trace against the inverse's diagonal.
    #[test]
    fn whittaker_solves_its_system() {
        let n = 12;
        let t: Vec<f64> = (0..n).map(|i| 500.0 * i as f64 + [0.0, 7.0, -4.0][i % 3]).collect();
        let w: Vec<f64> = (0..n).map(|i| [1.0, 0.3, 0.05][i % 3]).collect();
        let lambda = 3.0;
        let mut a = vec![vec![0.0; n]; n];
        for k in 0..n - 2 {
            let d = [1.0, -2.0, 1.0];
            for i in 0..3 {
                for j in 0..3 {
                    a[k + i][k + j] += lambda * d[i] * d[j];
                }
            }
        }
        for k in 0..n {
            a[k][k] += w[k];
        }
        // Gauss-Jordan for the inverse.
        let mut inv: Vec<Vec<f64>> = (0..n).map(|i| (0..n).map(|j| if i == j { 1.0 } else { 0.0 }).collect()).collect();
        let mut m = a.clone();
        for c in 0..n {
            let p = m[c][c];
            for j in 0..n {
                m[c][j] /= p;
                inv[c][j] /= p;
            }
            for r in 0..n {
                if r != c {
                    let f = m[r][c];
                    for j in 0..n {
                        m[r][j] -= f * m[c][j];
                        inv[r][j] -= f * inv[c][j];
                    }
                }
            }
        }
        let mut work = std::array::from_fn(|_| vec![0.0; n]);
        let (y, trace) = whittaker(&t, &w, lambda, &mut work);
        for i in 0..n {
            let want: f64 = (0..n).map(|j| inv[i][j] * w[j] * t[j]).sum();
            assert!((y[i] - want).abs() < 1e-6, "y[{i}] {} against {want}", y[i]);
        }
        let want: f64 = (0..n).map(|k| inv[k][k] * w[k]).sum();
        assert!((trace - want).abs() < 1e-9, "trace {trace} against {want}");
    }

    /// A beat missed is filled in, one added between two is dropped, and a steady band's curve holds.
    #[test]
    fn missed_and_added_beats_are_mended() {
        let mut times: Vec<f64> = (0..40).map(|i| 1_000.0 + 500.0 * i as f64).collect();
        times.remove(17);
        times.push(1_000.0 + 500.0 * 29.5 + 40.0);
        times.sort_unstable_by(f64::total_cmp);
        let c = Curve::of(&beats(times)).expect("a curve");
        assert_eq!(c.points.len(), 40, "{:?}", c.points.iter().map(|p| p.heard_ms).collect::<Vec<_>>());
        assert!(c.points[17].filled && (c.points[17].heard_ms - 9_500.0).abs() < 1.0);
        assert!(c.points.iter().all(|p| (p.heard_ms - 1_000.0).rem_euclid(500.0) < 1.0));
        assert!(c.holds(4) && (c.period(false, 16) - 500.0).abs() < 0.5);
    }

    /// A band drifting slowly around its tempo with loose hits: the curve follows the drift, the looseness is left
    /// over, and it holds; at twice the drift and a quick swing it does not.
    #[test]
    fn a_drifting_band_is_drawn_through() {
        let drift = |amp: f64, cycle: f64| {
            (0..120).map(move |k| {
                let k = k as f64;
                1_000.0 + 500.0 * k + amp * (std::f64::consts::TAU * k / cycle).sin() + 8.0 * ((k * 12.9898).sin() * 43_758.545_3).fract()
            })
        };
        let c = Curve::of(&beats(drift(60.0, 60.0))).expect("a curve");
        let off = c.points.iter().enumerate().map(|(k, p)| (p.smooth_ms - (1_000.0 + 500.0 * k as f64 + 60.0 * (std::f64::consts::TAU * k as f64 / 60.0).sin())).abs()).fold(0.0, f64::max);
        assert!(off < 10.0, "the curve is {off:.1} ms off the drift");
        assert!(c.holds(4), "scatter {:.1} ms, change {:.3}", c.scatter_ms(), c.tempo_change(16));
        let wild = Curve::of(&beats(drift(150.0, 16.0))).expect("a curve");
        assert!(!wild.holds(4), "change {:.3}", wild.tempo_change(16));
    }

    /// A band stopping for a moment, or slowing at the very end, keeps the steady bars on the side of the mix. One
    /// steady for a few bars only has none.
    #[test]
    fn the_steady_bars_next_to_the_mix_are_kept() {
        let (mut t, mut times) = (1_000.0, Vec::new());
        for k in 0..140 {
            times.push(t);
            t += match k {
                59 => 1_170.0,
                125.. => 500.0 + 25.0 * (k - 124) as f64,
                _ => 500.0,
            };
        }
        let c = Curve::of(&beats(times.iter().copied())).expect("a curve");
        assert!(!c.holds(4));
        let span = |first| {
            let run = c.held(first, 4).expect("a run");
            assert!((run.period(first, 16) - 500.0).abs() < 2.0);
            (run.points[0].heard_ms, run.points[run.points.len() - 1].heard_ms)
        };
        let (opening, ending) = (span(true), span(false));
        assert!(opening.0 == times[0] && opening.1 <= times[59] && opening.1 >= times[52], "{opening:?}");
        assert!(ending.0 >= times[60] && ending.0 <= times[67] && ending.1 >= times[122] && ending.1 <= times[130], "{ending:?}");
        let wandering = Curve::of(&beats((0..120).scan(0.0, |t, k| {
            *t += if k / 12 % 2 == 0 { 500.0 } else { 600.0 };
            Some(*t)
        })))
        .expect("a curve");
        assert!(wandering.held(false, 4).is_none());
    }

    /// Steady bars after an opening that eases into them stay on offer however the beats fall by a few ms, and none offered
    /// changes tempo by more than the limit. A real change of tempo still parts the two.
    #[test]
    fn a_run_on_the_edge_of_one_tempo_is_not_lost() {
        let easing = |seed: usize| {
            let mut t = 0.0;
            beats((0..110).map(move |k| {
                t += 460.0 * (1.0 + 0.09 * (1.0 - (k as f64 - 24.0).max(0.0) / 20.0).clamp(0.0, 1.0));
                t + 9.0 * ((((k + 131 * seed) as f64) * 12.9898).sin() * 43_758.545_3).fract()
            }))
        };
        for seed in 0..200 {
            let c = Curve::of(&easing(seed)).expect("a curve");
            let runs: Vec<Curve> = c.held_runs(true, 4).collect();
            let last = runs.last().unwrap_or_else(|| panic!("no run for {seed}"));
            assert!(last.points.len() >= 60 && (last.period(false, 16) - 460.0).abs() < 4.0, "{seed}: {} beats", last.points.len());
            assert!(runs.iter().all(|r| r.steady(4) && r.holds(4)));
        }
        let mut t = 0.0;
        let step = beats((0..120).map(|k| { t += if k < 60 { 500.0 } else { 440.0 }; t }));
        let runs: Vec<f64> = Curve::of(&step).expect("a curve").held_runs(true, 4).map(|r| r.period(true, 80)).collect();
        assert!(runs.len() == 2 && (runs[0] - 500.0).abs() < 2.0 && (runs[1] - 440.0).abs() < 2.0, "{runs:?}");
    }

    /// An ending slowing over its last bars is found where it starts slowing; a steady one is not.
    #[test]
    fn a_slowing_ending_is_found() {
        let mut t = 0.0;
        let mut times = Vec::new();
        for k in 0..64 {
            times.push(t);
            t += if k < 52 { 500.0 } else { 500.0 * (1.0 + 0.012 * (k - 51) as f64) };
        }
        let c = Curve::of(&beats(times.clone())).expect("a curve");
        let from = c.slows_from(4, SLOWS_BY).expect("it slows");
        assert!((from - times[52]).abs() <= 1_000.0, "slows from {from:.0}, not {:.0}", times[52]);
        let steady = Curve::of(&beats((0..64).map(|k| 500.0 * k as f64))).expect("a curve");
        assert_eq!(steady.slows_from(4, SLOWS_BY), None);
    }
}
