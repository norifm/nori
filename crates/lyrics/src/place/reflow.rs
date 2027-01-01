//! Treat mechanical text wrapping as a weak hint about musical pauses.
use std::ops::Range;

use super::{evidence, ms, places, starts, Chain, Place, Search, Sung, Word, RATE, SPACE};

pub(super) fn unstructured(chain: &Chain) -> bool {
    if chain.words.len() < 40 {
        return false;
    }
    let mut lines = chain.words.chunk_by(|a, b| a.line == b.line);
    let Some(first) = lines.next() else {
        return false;
    };
    let width = first.len();
    if width == chain.words.len() {
        return true;
    }
    // A word list is sometimes wrapped at a fixed width with a short tail.
    // Leave short refrains and naturally varying line lengths alone.
    if width < 4 || width * 5 >= chain.words.len() {
        return false;
    }
    let mut lines = lines.peekable();
    while let Some(line) = lines.next() {
        if line.len() != width {
            return line.len() < width && lines.peek().is_none();
        }
    }
    true
}

// Replay only plain transcripts which passed the original song check. Pauses
// inside a printed line can now absorb untranscribed vocals. Keep the letter
// path for syllable timing, including when a phrase crosses a printed break.
pub(super) fn refine(chain: &Chain, sung: &Sung, old: &[Place], base: &mut [(u32, u32)]) {
    let starts = starts(sung);
    let mut flexible = Search {
        pause: Some(20),
        ..Search::new(chain, sung, &starts)
    };
    for (i, &code) in chain.codes.iter().enumerate() {
        if !chain.lines[i] {
            flexible.costs.passes[i] = if code == SPACE { 0.9 } else { 0.2 };
        }
    }
    let Some((_, alternative)) = flexible.run() else {
        return;
    };
    merge(chain, old, base, &places(chain, sung, &alternative), &alternative, Pass::Wrapping);

    // A printed break can collect a silence bonus on every frame of a
    // long instrumental, overwhelming even a clearly sung word. Retry
    // without that bonus, keeping the search local to neighboring words.
    let words = &chain.words;
    if !words.windows(2).any(|w| ms(base[w[1].at].0 - base[w[0].at].0) >= 7_000) {
        return;
    }
    let current = places(chain, sung, base);
    let mut windows = Vec::with_capacity(chain.codes.len());
    for (i, w) in words.iter().enumerate() {
        let lo = current[i.saturating_sub(6)].from;
        let hi = current.get(i + 7).map_or(sung.letters.len() as u32, |p| p.from);
        windows.resize(w.at + w.len, (lo, hi));
    }
    let mut runs = calls(chain, sung, &current, &mut windows);
    tails(chain, sung, &current, &mut windows, &mut runs);
    // The pruned search needs ordered start and end bounds.
    if !runs.is_empty() {
        let mut low = 0;
        for w in windows.iter_mut() {
            low = low.max(w.0);
            w.0 = low;
        }
        let mut high = u32::MAX;
        for w in windows.iter_mut().rev() {
            high = high.min(w.1);
            w.1 = high;
        }
    }

    if windows.iter().any(|&(lo, hi)| lo >= hi) {
        return;
    }
    let local = Chain { codes: chain.codes.clone(), lines: chain.lines.clone(), windows: Some(windows), ..Chain::default() };
    if let Some((_, path)) = Search::new(&local, sung, &starts).run() {
        merge(chain, &current, base, &places(chain, sung, &path), &path, Pass::Break(&runs));
    }
}

#[derive(Clone, Copy)]
enum Pass<'a> {
    Wrapping,
    Break(&'a [Range<usize>]),
}

fn merge(chain: &Chain, old: &[Place], base: &mut [(u32, u32)], new: &[Place], alternative: &[(u32, u32)], pass: Pass<'_>) {
    // Compare whole runs of disagreement. Switching at a shared separator
    // preserves ordering on the right. Check the preceding letter on the left.
    let mut i = 0;
    while i < old.len() {
        if old[i].from == new[i].from {
            i += 1;
            continue;
        }
        // A word may start at the shared separator but finish on the
        // other side of a break. Keep its letters with the new path.
        let start = match pass {
            Pass::Wrapping => i,
            Pass::Break(_) => i.saturating_sub(1),
        };
        while i < old.len() && old[i].from != new[i].from {
            i += 1;
        }
        let lo = chain.words[start].at;
        let hi = chain.words.get(i).map_or(chain.codes.len(), |w| w.at);
        if lo > 0 && base[lo - 1].1 > alternative[lo].0 {
            continue;
        }
        let words = &chain.words[start..i];
        let margin = match pass {
            Pass::Wrapping => 0.1,
            Pass::Break(runs) if runs.iter().any(|r| start <= r.start && i == r.end && r.start - start <= 6) => {
                // A small loss in individual letter scores is acceptable
                // only with independent evidence for the new positions.
                -0.25
            }
            Pass::Break(_) => {
                let mut moved = (start..i).filter(|&k| ms(old[k].from.abs_diff(new[k].from)) >= 5_000).peekable();
                // A single letter or a word stretched across a second gap
                // is too weak to justify moving a phrase by several seconds.
                if moved.peek().is_none() || moved.any(|k| {
                    chain.words[k].len < 3 || new[k].heard <= old[k].heard || ms(new[k].to - new[k].from) >= 4_000
                }) {
                    continue;
                }
                0.5
            }
        };
        if evidence(words, &new[start..i]) > evidence(words, &old[start..i]) + margin {
            base[lo..hi].copy_from_slice(&alternative[lo..hi]);
        }
    }
}

// Several identical calls after an instrumental can be mistaken for
// the end of the preceding verse. Only anchor them when the recording
// supplies the same number of distinct, regularly spaced calls.
fn calls(chain: &Chain, sung: &Sung, current: &[Place], windows: &mut [(u32, u32)]) -> Vec<Range<usize>> {
    let frames = |ms: usize| (RATE * ms as f64 / 1000.).round() as usize;
    let spelling = |w: &Word| &chain.codes[w.at + 1..w.at + w.len];
    let mut runs = Vec::new();
    let mut end = 0;
    for run in chain.words.chunk_by(|a, b| spelling(a) == spelling(b)) {
        let start = end;
        end += run.len();
        if !(4..=12).contains(&run.len()) || !(2..=4).contains(&spelling(&run[0]).len()) || end == current.len() {
            continue;
        }
        let Some(gap) = (start.saturating_sub(6).max(1)..start).rev().find(|&j| ms(current[j].from - current[j - 1].from) >= 7_000) else {
            continue;
        };
        let first = current[gap].from.saturating_sub(frames(150) as u32) as usize;
        let last = current[end].from as usize;
        let score = |t: usize| sung.letters[t][SPACE as usize];
        let mut peaks = Vec::with_capacity(run.len());
        let mut previous: Option<usize> = None;
        for t in first..last {
            if score(t) < -1.25 {
                continue;
            }
            if previous.is_none_or(|p| t - p > frames(750)) {
                peaks.push(t);
                if peaks.len() > run.len() {
                    break;
                }
            } else if let Some(peak) = peaks.last_mut() {
                if score(t) > score(*peak) {
                    *peak = t;
                }
            }
            previous = Some(t);
        }
        if peaks.len() != run.len() || peaks[0] + frames(5_000) >= current[start].from as usize {
            continue;
        }
        let period = (peaks[peaks.len() - 1] - peaks[0]) / (peaks.len() - 1);
        if period < frames(1_500) || peaks.windows(2).any(|p| (p[1] - p[0]).abs_diff(period) > period / 6) {
            continue;
        }
        let matches = |&t: &usize| {
            let mut rows = sung.letters[t + 1..(t + frames(500)).min(last)].iter();
            spelling(&run[0]).iter().enumerate().all(|(i, &code)| {
                let least = if i == 0 { -1.5 } else { -3.2 };
                rows.any(|row| row[code as usize] >= least)
            })
        };
        if !peaks.iter().all(matches) {
            continue;
        }
        let radius = frames(70) as u32;
        for (word, peak) in run.iter().zip(peaks) {
            windows[word.at] = ((peak as u32).saturating_sub(radius), peak as u32 + radius + 1);
        }
        // Keep the first different word in place.
        let next = current[end].from;
        windows[chain.words[end].at] = (next, next + 1);
        runs.push(gap..end);
    }
    runs
}

// A weak separator in a long instrumental can steal the tail of a
// sung phrase. Retry at the edge only with a voiced letter there and
// neither singing nor a convincing spelling at the isolated position.
fn tails(chain: &Chain, sung: &Sung, current: &[Place], windows: &mut [(u32, u32)], runs: &mut Vec<Range<usize>>) {
    let voiced = |t: u32| sung.events.get(t as usize / 2).is_some_and(|e| e[0] > 0.);
    for (i, section) in current.windows(3).enumerate() {
        let [prev, word, next] = section else { continue };
        let w = &chain.words[i + 1];
        if ms(word.from - prev.to) < 7_000 || ms(next.from - word.from) < 7_000
            || w.len < 3 || word.heard > -4. * (w.len - 1) as f32
            || (word.from.saturating_sub(20)..word.to + 20).any(voiced) {
            continue;
        }
        let letters = &chain.codes[w.at + 1..w.at + w.len];
        let near = prev.to.saturating_sub(20).max(prev.from);
        if (near..prev.to + 20).any(|t| voiced(t) && letters.iter().any(|&code| sung.letters[t as usize][code as usize] > -2.)) {
            windows[w.at].0 = near;
            windows[w.at + w.len - 1].1 = prev.to + 45;
            windows[chain.words[i + 2].at] = (next.from, next.from + 1);
            runs.push(i + 1..i + 2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::place::{LyricLine, Lyrics, KINDS};

    #[test]
    fn an_isolated_word_needs_a_voiced_letter_at_the_phrase_edge() {
        let lyrics = Lyrics {
            lines: vec![LyricLine { text: "extraordinary moments together afterwards again".into(), ..Default::default() }],
            ..Default::default()
        };
        let chain = Chain::of(&lyrics).unwrap();
        let current: Vec<_> = [0, 1000, 2000, 2100, 2200].into_iter().map(|from| Place { from, to: from + 100, heard: -50. }).collect();
        let mut sung = Sung { letters: vec![[-8.; KINDS]; 2300], events: vec![[-5.; 2]; 1150], ..Default::default() };
        let at = chain.words[1].at;
        sung.letters[93][chain.codes[at + 2] as usize] = -0.5;
        let mut windows = vec![(0, 2300); chain.codes.len()];
        let mut runs = Vec::new();
        tails(&chain, &sung, &current, &mut windows, &mut runs);
        assert!(runs.is_empty());
        sung.events[46][0] = 1.;
        sung.events[500][0] = 1.;
        tails(&chain, &sung, &current, &mut windows, &mut runs);
        assert!(runs.is_empty());
        sung.events[500][0] = -5.;
        tails(&chain, &sung, &current, &mut windows, &mut runs);
        assert_eq!(runs, vec![1..2]);
        assert_eq!(windows[at].0, 80);
    }

    #[test]
    fn repeated_calls_need_each_opening_and_its_own_letters() {
        let lyrics = Lyrics {
            lines: vec![LyricLine {
                text: "another summer morning beside the river go go go go before sunset".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let chain = Chain::of(&lyrics).unwrap();
        let current: Vec<_> = [0, 40, 80, 120, 160, 1000, 1600, 1700, 1850, 1900, 2000, 2100]
            .into_iter()
            .map(|from| Place { from, to: from + 10, heard: -1. })
            .collect();
        let mut sung = Sung { letters: vec![[-8.; KINDS]; 2200], events: Vec::new(), ..Default::default() };
        let code = chain.words[6].at;
        for t in [1000, 1300, 1600, 1900] {
            for j in 0..3 {
                sung.letters[t + j][chain.codes[code + j] as usize] = -0.1;
            }
        }
        let mut windows = vec![(0, 2200); chain.codes.len()];
        assert_eq!(calls(&chain, &sung, &current, &mut windows), vec![5..10]);
        assert!(windows[code].0 < 1000 && windows[code].1 < 1100);
        assert_eq!(windows[chain.words[10].at], (2000, 2001));
        for t in [1300, 1302] {
            let mut missing = sung.clone();
            missing.letters[t].fill(-8.);
            let mut windows = vec![(0, 2200); chain.codes.len()];
            assert!(calls(&chain, &missing, &current, &mut windows).is_empty());
            assert!(windows.iter().all(|&w| w == (0, 2200)));
        }
    }
}
