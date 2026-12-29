//! When the grid does not reach the end, a phrase a little earlier
//! may still mix. Use the dynamics and arrangement at the two ends
//! to choose which alternatives deserve a full plan.

use super::{TRIED, Waiting};
use crate::automix::loudness::{db, edge_power};
use crate::types::{Edge, TrackAnalysis};

#[derive(Clone, Debug)]
pub(super) struct Passage {
    bpm: f64,
    range: f64,
    level: f64,
    mids: f64,
    highs: f64,
    drums: f64,
    bass: f64,
    band: f64,
    singing: f64,
}

impl Passage {
    pub(super) fn of(song: &TrackAnalysis, ending: bool) -> Option<Self> {
        let (edge, bpm, offset) = if ending {
            (song.tail.as_ref()?, song.outro_bpm, song.silence_end_ms.checked_sub(song.duration_ms)?)
        } else {
            (song.head.as_ref()?, song.intro_bpm, song.silence_start_ms)
        };
        let n = edge.levels.len();
        if !(35.0..=250.0).contains(&bpm) || !(-60.0..0.0).contains(&song.lufs)
            || !(60..=Edge::LEVELS).contains(&n) || edge.mids.len() != n || edge.highs.len() != n
            || edge.parts.len() != 4 * n || !(0..=song.duration_ms).contains(&song.silence_start_ms)
            || !(song.silence_start_ms..=song.duration_ms).contains(&song.silence_end_ms)
        {
            return None;
        }
        // Six seconds inside the audible boundary. Compare the 90th
        // and 10th percentiles so one crash or rest has little effect.
        let boundary = offset as f64 / Edge::LEVEL_MS as f64;
        let start = boundary.round_ties_even() as i64 + if ending { n as i64 - 30 } else { 0 };
        let mut levels: [u8; 30] = edge.levels.get(usize::try_from(start).ok()?..)?.get(..30)?.try_into().ok()?;
        levels.sort_unstable();
        let range = 0.45 * (f64::from(levels[26]) - f64::from(levels[3]))
            + 0.05 * (f64::from(levels[27]) - f64::from(levels[2]));

        // Estimate the balance over twelve seconds of the original
        // recording. A long silent tail must not count as a soft band.
        let from = (boundary.floor() as i64 + if ending { n as i64 - 60 } else { 0 }).max(0) as usize;
        let until = n.min(from + 60);
        let loudness = f64::from(song.lufs);
        let mut power = [0.0; 6];
        let parts = [&edge.levels[..], &edge.mids, &edge.highs, edge.part(0), edge.part(1), edge.part(2)];
        let voice = edge.part(3);
        let (mut sung, mut count) = (0, 0);
        for i in from..until {
            if -0.5 * f64::from(edge.levels[i]) < loudness - 20.0 { continue; }
            for (p, values) in power.iter_mut().zip(parts) { *p += edge_power(values[i]); }
            if -0.5 * f64::from(voice[i]) >= loudness - 9.0 { sung += 1; }
            count += 1;
        }
        if count < 20 { return None; }
        let count = f64::from(count);
        let total = db(power[0] / count);
        let relative = |p: f64| (db(p / count) - total).clamp(-24.0, 0.0);
        Some(Self {
            bpm, range, level: total - loudness, mids: relative(power[1]), highs: relative(power[2]),
            drums: relative(power[3]), bass: relative(power[4]), band: relative(power[5]), singing: f64::from(sung) / count,
        })
    }

    pub(super) fn distance(&self, next: &Self) -> f64 {
        // Keep the perceived pace here. Two tempos an octave apart
        // can share a grid yet still feel like a sudden change of speed.
        let balance = 0.45 * (self.level - next.level).abs() + 0.5 * (self.mids - next.mids).abs()
            + 0.65 * (self.highs - next.highs).abs() + 0.35 * (self.drums - next.drums).abs()
            + 0.25 * (self.bass - next.bass).abs() + 0.35 * (self.band - next.band).abs()
            + 6.0 * next.singing + 10.0 * self.singing.min(next.singing) + (-10.0 - next.level).max(0.0);
        0.5 * balance + (self.range - next.range).abs() + 12.0 * (self.bpm / next.bpm).log2().abs()
    }

    pub(super) fn retry(&self, near: &[Waiting], worth: impl Fn(usize) -> Option<f64>) -> usize {
        if near.first().and_then(|w| w.ends).is_none() { return 0; }
        let mut choices = [(0, f64::INFINITY); TRIED - 1];
        for (i, w) in near.iter().enumerate().skip(1).filter(|(_, w)| w.free) {
            let Some(start) = w.ends.and_then(|e| e.opening.as_ref()) else { continue };
            let mut candidate = (i, self.distance(start));
            for slot in &mut choices {
                if candidate.1 < slot.1 { std::mem::swap(slot, &mut candidate); }
            }
        }
        // A rough match can nominate a song but cannot change the order.
        // Only pay for the first song's full plan if a challenger clears
        // the minimum. It may have an earlier phrase the grid missed too.
        let best = choices.into_iter().filter(|&(i, _)| i != 0)
            .filter_map(|(i, _)| Some((i, worth(i)?))).filter(|&(_, score)| score >= 1.2)
            .max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)));
        let Some((i, score)) = best else { return 0 };
        if score >= worth(0).unwrap_or(0.0) + 0.55 { i } else { 0 }
    }
}
