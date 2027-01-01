//! A short opening can have two attacks. The letter search can attach it
//! to the second one throughout a repeated section.
use super::super::{ms, LyricLine, RATE};
use super::{Evidence, SPACE};
use std::ops::Range;

struct Opening<'a> {
    index: usize,
    word: &'a [u8],
    at: i64,
    lead: i64,
    distance: i64,
    overlap: i64,
    isolated: bool,
}

impl Opening<'_> {
    fn confirmed(&self, others: &[Opening<'_>]) -> bool {
        let mut count = 0;
        let mut clear = 0;
        for other in others {
            if self.word == other.word
                && self.lead.abs_diff(other.lead) <= 135
                && self.distance.abs_diff(other.distance) <= 160
            {
                count += 1;
                clear += usize::from(other.overlap <= 35);
            }
        }
        count >= 3 && clear >= 2
    }
}

impl Evidence<'_> {
    fn opening<'a>(
        &'a self,
        i: usize,
        time: &[Option<i64>],
        release: i64,
        bound: &Range<i64>,
    ) -> Option<Opening<'a>> {
        let t = time[i]?;
        let previous = if i == 0 { 0 } else { time[i - 1]? };
        let word = self.code(i);
        if word.len() > 4
            || t - previous < 380
            || time
                .get(i + 1)
                .copied()
                .flatten()
                .is_some_and(|u| u - t < 200)
        {
            return None;
        }
        let tick = |x: i64| (x as f64 * RATE * 0.001).round() as usize;
        let mut best = None;
        let mut highest = 0.28;
        for k in tick((t - 440).max(previous + 275))..tick(t - 110).min(self.onset.len()) {
            let gap = self.onset[k][0];
            if gap <= highest
                || self.onset[k][1] < 0.69
                || self.audio.letters[k][SPACE as usize].exp() < gap
            {
                continue;
            }
            let low = self.audio.events[k.saturating_sub(12) / 2..=k / 2]
                .iter()
                .map(|x| x[0])
                .fold(f32::INFINITY, f32::min);
            let at = ms(k as u32);
            if low > -0.75 || !bound.contains(&at) || release - at > 210 {
                continue;
            }
            // Two attacks require a dip in the syllable score.
            let stop = (tick(t) / 2).min(self.audio.events.len());
            // A pause in the voice itself indicates two vocalizations.
            let between = &self.audio.events[k / 2 + 1..stop];
            if between.iter().any(|e| e[0] < -1.1) || !between.iter().any(|e| e[1] < -0.65) {
                continue;
            }
            highest = gap;
            best = Some(Opening {
                index: i,
                word,
                at,
                lead: t - at,
                distance: at - previous,
                overlap: release - at,
                isolated: gap >= 0.45
                    && low < -2.
                    && at - release >= 450
                    && at - previous >= 750
                    && t - at <= 260,
            });
        }
        best
    }

    pub(in super::super) fn pickups(
        &self,
        time: &[Option<i64>],
        bounds: &[Range<i64>],
        lines: &[LyricLine],
    ) -> Vec<(usize, i64)> {
        let mut starts = Vec::new();
        let mut index = 0;
        let mut release = 0;
        for (line, row) in lines
            .iter()
            .zip(self.chain.words.chunk_by(|a, b| a.line == b.line))
        {
            if let Some(head) = self.opening(index, time, release, &bounds[index]) {
                starts.push(head);
            }
            index += row.len();
            release = line.end_ms;
        }
        // Bound pairwise comparisons on long or mechanically wrapped text.
        if !(3..=128).contains(&starts.len()) {
            return Vec::new();
        }
        let mut changes = Vec::new();
        let mut isolated = Vec::new();
        for head in &starts {
            if head.confirmed(&starts) {
                changes.push((head.index, head.at));
                if head.isolated {
                    isolated.push(head.lead);
                }
            }
        }
        // Three independent occurrences establish the lag after silence.
        // Another short opening can have different words but the same lag.
        if isolated.len() >= 3 {
            for head in &starts {
                if head.isolated
                    && isolated
                        .iter()
                        .filter(|v| v.abs_diff(head.lead) <= 120)
                        .count()
                        >= 3
                    && !changes.iter().any(|&(i, _)| i == head.index)
                {
                    changes.push((head.index, head.at));
                }
            }
        }
        changes
    }
}
