//! When the first plan is weak, compare how the endings and openings sound.
//! The summary uses a minute rather than one beat so breaks and fills can
//! contribute without a single crash determining the result.

use super::{Edge, TrackAnalysis, Waiting};

pub(super) fn treble(edge: &Edge) -> Option<f64> {
    (edge.highs.len() == Edge::LEVELS).then(|| {
        -0.5 * edge.highs.iter().map(|&v| f64::from(v)).sum::<f64>() / Edge::LEVELS as f64
    })
}

#[derive(Clone, Debug)]
pub(super) struct Opening {
    treble: f64,
    movement: f64,
    repeat: f64,
}

impl Opening {
    pub(super) fn of(a: &TrackAnalysis) -> Option<Self> {
        let head = a.head.as_ref()?;
        let treble = treble(head)?;
        if head.bass_percent.len() != Edge::LEVELS { return None; }
        // Silent windows are marked 255 and must not register as kick hits.
        let mut changes = 0;
        let mut total = 0;
        for pair in head.bass_percent.windows(2) {
            if pair[0] <= 100 && pair[1] <= 100 {
                total += u32::from(pair[0].abs_diff(pair[1]));
                changes += 1;
            }
        }
        if changes < Edge::LEVELS / 2 { return None; }
        let mut repeats = 0;
        let mut sum = 0.0;
        for r in a.intro_bars.iter().filter_map(|bar| bar.repeat8) {
            if !(0.0..=1.0).contains(&r) { return None; }
            sum += f64::from(r);
            repeats += 1;
        }
        if repeats == 0 { return None; }
        Some(Self { treble, movement: f64::from(total) / changes as f64, repeat: sum / f64::from(repeats) })
    }

    pub(super) fn fit(&self, ending: f64) -> f64 {
        // Pairwise logistic fit on 609 unequal listener grades. Limit each
        // feature to roughly 2.5 training standard deviations from its mean.
        -0.0407 * (ending - self.treble).abs().min(25.6)
            + 0.0686 * self.movement.min(8.17) + 1.234 * self.repeat.clamp(0.51, 0.91)
    }
}

pub(super) fn compare(
    ending: f64, near: &[Waiting], chosen: usize, worth: impl Fn(usize) -> Option<f64>,
) -> Option<usize> {
    let first = near[chosen].ends?.texture.as_ref()?;
    // A preference for stronger percussion alone can displace an already
    // good mix. Only revisit a large tonal jump with a much closer match.
    if (ending - first.treble).abs() < 10.0 { return None; }
    let bar = first.fit(ending) + 0.42;
    let mut choices = [(0, bar); 2];
    for (i, song) in near.iter().enumerate() {
        if i == chosen || (i != 0 && !song.free) { continue; }
        let Some(opening) = song.ends.and_then(|e| e.texture.as_ref()) else { continue };
        if (ending - opening.treble).abs() > 6.0 { continue; }
        let score = opening.fit(ending);
        let mut candidate = (i, score);
        for slot in &mut choices {
            if candidate.1 > slot.1 { std::mem::swap(slot, &mut candidate); }
        }
    }
    if choices[0].1 <= bar { return None; }
    let best = worth(chosen);
    if best.is_some_and(|v| v >= 1.2) { return None; }
    for (i, score) in choices {
        if score <= bar { break; }
        if worth(i).is_some_and(|v| v >= 0.25 && best.is_none_or(|b| v >= b - 0.15)) { return Some(i); }
    }
    None
}

/// Only the strongest eligible opening earns a second playback plan.
/// The difference is a nomination margin, not a probability.
pub(super) fn alternative(ending: f64, near: &[Waiting], chosen: usize) -> Option<(usize, f64)> {
    // Clip each score to the range used by the preference fit before
    // subtracting. A single outlier should not decide the comparison.
    let fit = |i: usize| {
        let score = near[i].ends?.texture.as_ref()?.fit(ending);
        Some(score.clamp(-0.01729, 1.58505))
    };
    let current = fit(chosen)?;
    near.iter().enumerate()
        .filter(|(i, song)| *i != chosen && (*i == 0 || song.free))
        .filter_map(|(i, _)| Some((i, fit(i)? - current)))
        .filter(|&(_, gain)| gain >= 0.25)
        .max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::BarProfile;

    #[test]
    fn silence_does_not_count_as_bass_motion() {
        let mut a = TrackAnalysis {
            head: Some(Edge { highs: vec![80; Edge::LEVELS], bass_percent: vec![30; Edge::LEVELS], ..Default::default() }),
            intro_bars: vec![BarProfile { repeat8: Some(0.7), ..Default::default() }],
            ..Default::default()
        };
        a.head.as_mut().unwrap().bass_percent[20] = u8::MAX;
        let intro = Opening::of(&a).unwrap();
        assert_eq!((intro.treble, intro.movement), (-40.0, 0.0));
        a.intro_bars[0].repeat8 = Some(f32::NAN);
        assert!(Opening::of(&a).is_none());
        a.intro_bars[0].repeat8 = Some(0.5);
        a.head.as_mut().unwrap().bass_percent.fill(u8::MAX);
        assert!(Opening::of(&a).is_none());
    }
}
