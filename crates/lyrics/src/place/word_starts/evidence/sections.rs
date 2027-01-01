//! When two performances share a clock, several words can all be a beat out
//! in one of them. Check which performance to trust before moving the group.
use super::{median, Evidence};
use std::ops::Range;

const ANCHORS: usize = 12;
const WINDOW: u64 = 110;

struct Move {
    gain: f32,
    target: Range<usize>,
    source: Range<usize>,
    shift: i64,
}

impl Move {
    fn fits(&self, times: &[Option<i64>]) -> bool {
        // Only interior disagreements reach here. The notes enclosing the
        // change can themselves have moved since the proposal was scored.
        let (Some(mut last), Some(right)) = (times[self.target.start - 1], times[self.target.end])
        else {
            return false;
        };
        let mut gap = 75;
        for &t in &times[self.source.clone()] {
            let Some(t) = t else {
                return false;
            };
            if t + self.shift - last < gap {
                return false;
            }
            last = t + self.shift;
            gap = 55;
        }
        right - last >= 75
    }
}

impl Evidence<'_> {
    // Find the typical delay twice so that a skipped beat on one side
    // of the section doesn't pull the center toward its outliers.
    fn consensus(&self, start: usize, delays: &[Option<i64>]) -> Option<i64> {
        let mut offsets: Vec<_> = delays.iter().flatten().copied().collect();
        let paired = offsets.len();
        if paired < ANCHORS {
            return None;
        }
        let first = median(&mut offsets);
        offsets.retain(|t| t.abs_diff(first) <= WINDOW);
        if offsets.len() < ANCHORS / 2 {
            return None;
        }
        let shift = median(&mut offsets);
        let mut spellings = Vec::with_capacity(5);
        offsets.clear();
        for (i, &d) in delays.iter().enumerate() {
            if let Some(t) = d.filter(|t| t.abs_diff(shift) <= WINDOW) {
                offsets.push((t - shift).abs());
                let code = self.code(start + i);
                if spellings.len() < 5 && !spellings.contains(&code) {
                    spellings.push(code);
                }
            }
        }
        (spellings.len() >= 5
            && offsets.len() >= ANCHORS
            && offsets.len() * 100 >= paired * 58
            && median(&mut offsets) <= 42)
            .then_some(shift)
    }

    fn direction(&self, edit: &mut Move, times: &[Option<i64>], support: &[f32]) -> bool {
        let mean =
            |range: Range<usize>| support[range.clone()].iter().sum::<f32>() / range.len() as f32;
        let from = mean(edit.source.clone());
        let to = mean(edit.target.clone());
        if from < 0.55 || from <= to || !edit.fits(times) {
            return false;
        }
        // A quick pickup in another performance needs much stronger
        // evidence to replace a sustained note.
        let span = |r: &Range<usize>| Some(times[r.end - 1]? - times[r.start]?);
        let (Some(source), Some(target)) = (span(&edit.source), span(&edit.target)) else {
            return false;
        };
        if target > 3 * source && from < 0.8 {
            return false;
        }
        let mut before = 0.;
        let mut after = 0.;
        let mut reverse = 0.;
        for (i, j) in edit.target.clone().zip(edit.source.clone()) {
            let (Some(t), Some(u)) = (times[i], times[j]) else {
                return false;
            };
            before += self.onset_match(u, t);
            after += self.onset_match(u, u + edit.shift);
            reverse += self.onset_match(t, t - edit.shift);
        }
        let n = edit.target.len() as f32;
        // The fit must improve relative to the current pair. Reversing
        // the roles tests whether it was the other performance that slipped.
        edit.gain = (after - reverse) / n + 0.5 * (from - to);
        // Several attacks supporting the same shift carry more evidence.
        // Cap the weight because adjacent beats can be correlated. Keep
        // the original margin for short phrases and the ranking unchanged.
        let weight = (n.clamp(3., 8.) / 3.).sqrt();
        after >= 0.25 * n && after - before > 0.12 * n && edit.gain * weight > 0.22
    }

    pub(in super::super) fn sections(&self, times: &mut [Option<i64>], support: &[f32]) {
        let min = ANCHORS + 2;
        let n = times.len();
        let mut edits = Vec::new();
        let mut checks = 0;
        let mut patches = 0;
        // A pasted transcript can contain thousands of identical words.
        // Bound both spelling comparisons and the costlier sound matches.
        'search: for a in 0..n.saturating_sub(2 * min - 1) {
            let Some(group) = self.groups.get(self.code(a)) else {
                continue;
            };
            for &b in &group[group.partition_point(|&j| j < a + min)..] {
                checks += 1;
                if checks > 48000 {
                    break 'search;
                }
                if b + min > n {
                    break;
                }
                if a > 0 && self.code(a - 1) == self.code(b - 1) {
                    continue;
                }
                let mut len = 1;
                while b + len < n
                    && len <= b - a
                    && len <= 192
                    && self.code(a + len) == self.code(b + len)
                {
                    len += 1;
                }
                checks += len;
                if len < min || len > b - a || len > 192 {
                    continue;
                }
                let delays: Vec<_> = (0..len)
                    .map(|k| Some(times[a + k]? - times[b + k]?))
                    .collect();
                let Some(shift) = self.consensus(a, &delays) else {
                    continue;
                };
                // Require a shared anchor immediately before and after the
                // disagreement. A missing line can create two equally plausible
                // repetitions on either side of the edit.
                let anchor = |d: Option<i64>| d.is_some_and(|t| t.abs_diff(shift) <= WINDOW);
                let mut lo = 0;
                for block in delays.chunk_by(|x, y| anchor(*x) == anchor(*y)) {
                    let i = lo + block.len();
                    if lo > 0
                        && i < len
                        && !anchor(block[0])
                        && !block.contains(&None)
                        && (2..=14).contains(&block.len())
                        && block.iter().flatten().any(|d| d.abs_diff(shift) > 200)
                    {
                        patches += 6 * (i - lo);
                        if patches > 768 {
                            break 'search;
                        }
                        for (x, y, delay) in [(a, b, shift), (b, a, -shift)] {
                            let mut edit = Move {
                                target: x + lo..x + i,
                                source: y + lo..y + i,
                                shift: delay,
                                gain: 0.,
                            };
                            if self.direction(&mut edit, times, support) {
                                edits.push(edit);
                            }
                        }
                    }
                    lo = i;
                }
            }
        }
        if edits.is_empty() {
            return;
        }
        edits.sort_by(|x, y| y.gain.total_cmp(&x.gain));
        // Do not feed a correction back as evidence for another one.
        let mut used = vec![false; n];
        for edit in edits {
            if used[edit.target.clone()].contains(&true)
                || used[edit.source.clone()].contains(&true)
                || !edit.fits(times)
            {
                continue;
            }
            for (i, j) in edit.target.zip(edit.source) {
                times[i] = times[j].map(|t| t + edit.shift);
                used[i] = true;
                used[j] = true;
            }
        }
    }
}
