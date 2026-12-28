//! A cheap estimate of which untried opening merits one full DJ plan.
//! The fit predicts planner acceptance, never a listener's grade.

use crate::types::{Edge, TrackAnalysis};

#[derive(Clone, Debug)]
pub(super) struct Intro {
    bpm: f64,
    support: f64,
}

impl Intro {
    pub(super) fn of(song: &TrackAnalysis) -> Option<Self> {
        let edge = song.head.as_ref()?;
        let n = edge.levels.len();
        if !(35.0..=250.0).contains(&song.intro_bpm) || !(0.0..=1.0).contains(&song.intro_stability)
            || !(-60.0..0.0).contains(&song.lufs) || !(100..=Edge::LEVELS).contains(&n)
            || edge.parts.len() != 4 * n || !(0..=song.duration_ms).contains(&song.silence_start_ms)
        {
            return None;
        }
        let start = (song.silence_start_ms as f64 / Edge::LEVEL_MS as f64).round_ties_even() as usize;
        let part = |i| edge.part(i).get(start..)?.get(..100);
        let fraction = |v: &[u8], db: f32| {
            let count = v.iter().filter(|&&level| -0.5 * f32::from(level) >= song.lufs - db).count();
            count as f64 / v.len() as f64
        };
        let vocal = part(3)?;
        let bars = song.intro_bars.get(..8)?;
        let mut repeat = 0.0;
        for bar in bars {
            let r = bar.repeat1?;
            if !(0.0..=1.0).contains(&r) { return None; }
            repeat += f64::from(r);
        }
        // Logistic fit on 17,282 fully planned pairs. Compare 20 s of
        // backing and lead occupancy, giving more weight to an early line.
        let support = -3.48 + 1.27 * fraction(part(0)?, 9.0) + 0.38 * fraction(part(1)?, 9.0)
            - 0.98 * fraction(part(2)?, 9.0) - 1.13 * fraction(vocal, 12.0) - fraction(&vocal[..40], 12.0)
            + 1.63 * f64::from(song.intro_stability) + 2.51 * repeat / 8.0;
        Some(Self { bpm: song.intro_bpm, support })
    }

    pub(super) fn chance(&self, ending_bpm: f64) -> Option<f64> {
        if !(35.0..=250.0).contains(&ending_bpm) { return None; }
        let shift = (ending_bpm / self.bpm).log2().abs();
        let logit = self.support - 7.71 * (shift - shift.round()).abs() - if shift > 0.6 { 0.44 } else { 0.0 };
        (logit >= -0.6).then_some(logit)
    }
}
