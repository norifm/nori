//! Recover vocals across long instrumentals in arbitrarily wrapped plain text.
//! The existing path supplies both the anchors and the line acceptance scores.
use super::acoustic::{patch, refit, similarity, FRAMES};
use super::{evidence, ms, places, starts, Chain, Place, Search, Sung, Word, SPACE};

pub(super) fn refine(chain: &Chain, sung: &Sung, old: &[Place], path: &mut [(u32, u32)]) -> bool {
    if sung.events.len() * 2 != sung.letters.len() {
        return false;
    }
    // Each retry uses the same original anchors. Stop after a successful
    // change so an inferred position cannot justify a second move.
    if !sung.acoustic.is_empty()
        && sung.acoustic.len() == sung.events.len()
        && (reprise(chain, sung, old, path) || compact(chain, sung, old, path) || ending(chain, sung, old, path))
    {
        return true;
    }
    breaks(chain, sung, old, path)
}

// Keep the neighboring words fixed and rerun the letter search for
// syllable boundaries. Times and the exclusive limit are in letter frames.
pub(super) fn place_at(chain: &Chain, sung: &Sung, path: &mut [(u32, u32)], first: usize, times: &[u32], limit: u32, radius: u32) -> bool {
    let words = &chain.words[first..first + times.len()];
    let start = words[0].at;
    let previous = if start == 0 { 0 } else { path[start - 1].1 };
    let base = times[0].saturating_sub(8).max(previous).next_multiple_of(2);
    if base > times[0] || limit as usize > sung.letters.len() {
        return false;
    }
    let mut windows = Vec::new();
    for (j, &t) in times.iter().enumerate() {
        let low = (t - base).saturating_sub(radius);
        windows.push((low, t - base + radius + 1));
        let high = times.get(j + 1).map_or(limit, |&next| next + radius);
        windows.resize(windows.len() + words[j].len - 1, (low, high - base));
    }
    refit(chain, sung, path, start..start + windows.len(), windows, base..limit)
}

// A quiet reprise after an instrumental may have weak letters but a
// distinct cluster of attacks leading into one sustained final vocal.
fn ending(chain: &Chain, sung: &Sung, old: &[Place], path: &mut [(u32, u32)]) -> bool {
    let words = &chain.words;
    let weak = old.iter().zip(words).rev().take_while(|(p, w)| p.heard < -4. * (w.len - 1) as f32).count();
    if !(3..=8).contains(&weak) || weak >= words.len() {
        return false;
    }
    let i = words.len() - weak;
    let suffix = &words[i..];
    let code = |w: &Word| &chain.codes[w.at..w.at + w.len];

    let Some(last) = sung.events.iter().rposition(|e| e[0] > 0.) else { return false };
    if ms((last as u32 * 2).saturating_sub(old[i].from)) < 15_000 || last < 172 {
        return false;
    }
    if sung.events[last - 43..=last].iter().filter(|e| e[0] > 0.).count() < 20 {
        return false;
    }
    // The event rate is about 43 Hz. Inspect the final four seconds.
    let lo = (last - 172) * 2;
    let limit = last * 2;
    if lo < path[suffix[0].at - 1].1 as usize || sung.events[(old[i].from / 2) as usize..lo / 2].iter().any(|e| e[0] > 0.) {
        return false;
    }
    let sep = |k: usize| sung.letters[k][SPACE as usize];
    let mut peaks = Vec::new();
    for k in lo.max(1)..limit {
        if sep(k) < -3. || sep(k) < sep(k - 1) || sep(k) <= sep(k + 1) {
            continue;
        }
        if let Some(t) = peaks.last_mut().filter(|t| k - **t < 10) {
            if sep(k) > sep(*t) {
                *t = k;
            }
        } else {
            peaks.push(k);
        }
    }
    if peaks.len() < weak {
        return false;
    }
    let peaks = &peaks[peaks.len() - weak..];
    if peaks.windows(2).any(|p| p[1] - p[0] > 65) || limit - peaks[weak - 1] > 215 {
        return false;
    }
    // A weak separator alone could be a drum. Compare the sound at
    // the first proposed word with two previous renditions.
    let mut votes = 0;
    let mut budget = 16;
    for (k, other) in words[..i].windows(weak).enumerate() {
        if !other.iter().zip(suffix).all(|(a, b)| code(a) == code(b)) {
            continue;
        }
        if budget == 0 {
            break;
        }
        budget -= 1;
        let at = old[k].from as usize / 2;
        let Some(rows) = sung.acoustic.get(at..at + FRAMES) else { continue };
        let template = patch(rows);
        let score = |u: usize| {
            (u.saturating_sub(4)..=u + 4)
                .filter_map(|j| sung.acoustic.get(j..j + FRAMES))
                .map(|w| similarity(&template, &patch(w)))
                .fold(-1., f32::max)
        };
        let best = score(peaks[0] / 2);
        if best > 0.12 && best > score(old[i].from as usize / 2) + 0.05 {
            votes += 1;
        }
        if votes == 2 {
            break;
        }
    }
    if votes < 2 {
        return false;
    }
    let times: Vec<_> = peaks.iter().map(|&t| t as u32).collect();
    let end = (limit + 86).min(sung.letters.len()) as u32;
    place_at(chain, sung, path, i, &times, end, 0)
}

// An outro over backing vocals can spread the last lyric across several
// unrelated attacks. Require a matching lead-in and two earlier performances
// that agree on all the offsets, plus local sound matching the new position.
fn compact(chain: &Chain, sung: &Sung, old: &[Place], path: &mut [(u32, u32)]) -> bool {
    let words = &chain.words;
    let code = |w: &Word| &chain.codes[w.at..w.at + w.len];
    let feature = |at: u32| {
        let start = at as usize / 2;
        sung.acoustic.get(start..start + FRAMES).map(patch)
    };
    let mut budget = 32;
    for i in words.len().saturating_sub(12).max(4)..words.len().saturating_sub(2) {
        let origin = old[i - 1].from;
        if ms(old[i].from - origin) < 15_000 || ms(old.last().unwrap().from - old[i].from) < 7_000 {
            continue;
        }
        let Some(present) = feature(old[i].from) else { continue };
        let suffix = &words[i..];
        let mut offsets: Vec<Vec<u32>> = Vec::new();
        for (k, other) in words[..i].windows(suffix.len() + 4).enumerate() {
            if !other.iter().zip(&words[i - 4..]).all(|(a, b)| code(a) == code(b)) {
                continue;
            }
            if budget == 0 {
                return false;
            }
            budget -= 1;
            let anchor = old[k + 3].from;
            if (0..3).any(|j| (anchor - old[k + j].from).abs_diff(origin - old[i + j - 4].from) > 10) {
                continue;
            }
            let times: Vec<_> = old[k + 4..k + other.len()].iter().map(|p| p.from - anchor).collect();
            if ms(*times.last().unwrap()) > 7000 || origin + times[0] < path[words[i].at - 1].1 {
                continue;
            }
            let Some(template) = feature(anchor + times[0]) else { continue };
            let t = origin + times[0];
            let best = (t.saturating_sub(8)..=t + 8).filter_map(feature).map(|p| similarity(&template, &p)).fold(-1., f32::max);
            if best < 0.16 || best < similarity(&template, &present) + 0.08 {
                continue;
            }
            if offsets.iter().any(|r| r.iter().zip(&times).all(|(a, b)| a.abs_diff(*b) <= 8)) {
                let starts: Vec<_> = times.iter().map(|&d| origin + d).collect();
                let end = origin + times.last().unwrap() + 86;
                return place_at(chain, sung, path, i, &starts, end, 3);
            }
            offsets.push(times);
            if offsets.len() >= 8 {
                break;
            }
        }
    }
    false
}

// At a reprise a syllable can be held through a long break. Check the
// three words just before the next anchor against another performance.
// The lyric may change in the lead-in, so require a separate sound
// match before extending the correction by one word.
fn reprise(chain: &Chain, sung: &Sung, old: &[Place], path: &mut [(u32, u32)]) -> bool {
    let words = &chain.words;
    let code = |w: &Word| &chain.codes[w.at..w.at + w.len];
    let mut budget = 64;
    let mut scans = 32;
    let mut changed = false;
    for end in 4..words.len() {
        let at = |i: usize| path[words[i].at].0;
        if ms(at(end) - at(end - 4)) < 15_000 {
            continue;
        }
        if scans == 0 {
            break;
        }
        scans -= 1;
        let mut winner = None;
        for (k, phrase) in words.windows(5).enumerate() {
            if k.abs_diff(end - 4) < 5
                || !(40..=300).contains(&(at(k + 4) - at(k)))
                || !phrase[1..4].iter().zip(&words[end - 3..end]).all(|(a, b)| code(a) == code(b))
            {
                continue;
            }
            if budget == 0 {
                return changed;
            }
            budget -= 1;
            let mut times = [0; 4];
            let mut count = 0;
            for j in (0..4).rev() {
                let Some(t) = at(end).checked_sub(at(k + 4) - at(k + j)) else { break };
                let start = at(k + j) as usize / 2;
                let Some(rows) = sung.acoustic.get(start..start + FRAMES) else { break };
                let template = patch(rows);
                let peak = (t.saturating_sub(12) / 2..=t / 2 + 6)
                    .filter_map(|u| {
                        let r = sung.acoustic.get(u as usize..u as usize + FRAMES)?;
                        Some((similarity(&template, &patch(r)), 2 * u))
                    })
                    .max_by(|a, b| a.0.total_cmp(&b.0));
                let Some((score, hit)) = peak else { break };
                let minimum = if j == 0 { 0.2 } else { 0.32 };
                if score < minimum || hit + 6 >= times.get(j + 1).copied().unwrap_or(at(end)) {
                    break;
                }
                count += 1;
                times[j] = hit;
            }
            // A clear three-word match does not prove that the preceding
            // word moved too. Require an isolated, poorly recognized lead-in.
            if count == 4 {
                let j = end - 4;
                if j == 0 || ms(at(j) - at(j - 1)) < 3000 || old[j].heard > -3. * (words[j].len - 1) as f32 {
                    count = 3;
                }
            }
            // A partial overlap with a different rhythm is ambiguous.
            if count == 4 && (1..4).any(|j| (200..10_000).contains(&ms(times[j].abs_diff(at(end - 4 + j))))) {
                count = 3;
            }
            if count < 3 || ms(times[4 - count].saturating_sub(at(end - count))) < 10_000 {
                continue;
            }
            if winner.is_some() {
                winner = None;
                break;
            }
            winner = Some((times, count));
        }
        let Some((times, count)) = winner else { continue };
        // Preserve the tail if its timing already has a clear boundary
        // and it disagrees with the template by less than a full break.
        let first = end - count;
        let stop = (first + 1..end)
            .find(|&j| {
                let frame = at(j);
                (300..10_000).contains(&ms(times[4 + j - end].abs_diff(frame))) && sung.letters[frame as usize][SPACE as usize] > -1.
            })
            .unwrap_or(end);
        let limit = at(stop);
        if times[3 + stop - end] + 6 < limit {
            changed |= place_at(chain, sung, path, first, &times[4 - count..4 + stop - end], limit, 0);
        }
    }
    changed
}

fn neutral(chain: &Chain, sung: &Sung, windows: Vec<(u32, u32)>) -> Option<Vec<(u32, u32)>> {
    let local = Chain { codes: chain.codes.clone(), lines: chain.lines.clone(), windows: Some(windows), ..Chain::default() };
    let starts = starts(sung);
    let mut neutral = Search { pause: Some(20), ..Search::new(&local, sung, &starts) };
    for (i, &c) in chain.codes.iter().enumerate() {
        neutral.costs.passes[i] = if c == SPACE { 1. } else { 0. };
    }
    neutral.run().map(|(_, candidate)| candidate)
}

// A printed wrap can earn a pause bonus for thousands of consecutive
// frames. Check long gaps with identical costs at every word boundary.
fn breaks(chain: &Chain, sung: &Sung, old: &[Place], path: &mut [(u32, u32)]) -> bool {
    if !old.windows(2).any(|p| ms(p[1].from - p[0].from) >= 15_000) {
        return false;
    }
    let mut windows = Vec::with_capacity(chain.codes.len());
    for (i, w) in chain.words.iter().enumerate() {
        let lo = old[i.saturating_sub(8)].from;
        let hi = old.get(i + 9).map_or(sung.letters.len() as u32, |p| p.from);
        windows.resize(w.at + w.len, (lo, hi));
    }
    let Some(candidate) = neutral(chain, sung, windows) else { return false };
    let proposed = places(chain, sung, &candidate);
    let mut changed = false;
    let mut i = 0;
    while i < old.len() {
        if old[i].from == proposed[i].from {
            i += 1;
            continue;
        }
        let start = i.saturating_sub(1);
        while i < old.len() && old[i].from != proposed[i].from {
            i += 1;
        }
        let sep = |p: &Place| sung.letters[p.from as usize][SPACE as usize];
        let far = |j: usize| ms(old[j].from.abs_diff(proposed[j].from)) >= 10_000;
        // Keep only a prefix supported at every distant new boundary.
        let stop = (start..i).find(|&j| far(j) && sep(&proposed[j]) < -2.).unwrap_or(i);
        if stop <= start || stop - start > 32 {
            continue;
        }
        let words = &chain.words[start..stop];
        let mut moved = (start..stop).filter(|&j| far(j));
        if !moved.any(|j| {
            sep(&proposed[j]) > sep(&old[j]) || (sep(&proposed[j]) > -1. && proposed[j].heard - old[j].heard > (chain.words[j].len - 1) as f32)
        }) {
            continue;
        }
        let margin = evidence(words, &proposed[start..stop]) - evidence(words, &old[start..stop]);
        if margin < 0.15 {
            continue;
        }
        let lo = words[0].at;
        let hi = chain.words.get(stop).map_or(chain.codes.len(), |w| w.at);
        if lo > 0 && path[lo - 1].1 > candidate[lo].0 {
            continue;
        }
        if hi < path.len() && candidate[hi - 1].1 > path[hi].0 {
            continue;
        }
        path[lo..hi].copy_from_slice(&candidate[lo..hi]);
        changed = true;
    }
    changed
}

// Look for the first occurrence of a repeated phrase inside an apparent
// instrumental break. A later copy can attract several preceding words.
pub(super) fn bridge(chain: &Chain, sung: &Sung, path: &mut [(u32, u32)]) -> bool {
    if sung.acoustic.is_empty() || sung.acoustic.len() != sung.events.len() || sung.letters.len() != sung.events.len() * 2 {
        return false;
    }
    let mut scans = 48;
    let words = &chain.words;
    let code = |w: &Word| &chain.codes[w.at..w.at + w.len];
    let at = |i: usize| path[words[i].at].0;
    let mut budget = 0;
    for gap in 1..words.len().saturating_sub(3) {
        if !(20_000..=90_000).contains(&ms(at(gap) - at(gap - 1))) {
            continue;
        }
        let lo = at(gap - 1) as usize / 2 + 43;
        let hi = at(gap) as usize / 2 - 43;
        for i in gap..(gap + 9).min(words.len() - 3) {
            if scans == 0 {
                return false;
            }
            scans -= 1;
            let triple = &words[i..i + 3];
            if code(&triple[0]) == code(&triple[1]) {
                continue;
            }
            let (copies, _) = super::acoustic::templates(chain, sung, path, i);
            if copies.len() < 4 {
                continue;
            }
            budget += (hi - lo) * copies.len();
            if budget > 64_000 {
                return false;
            }
            let Some(hit) = super::acoustic::locate_phrase(&sung.acoustic[lo..hi], &copies, true) else { continue };
            let t = 2 * (lo + hit) as u32;
            let mut windows = Vec::with_capacity(chain.codes.len());
            for (j, w) in words.iter().enumerate() {
                let a = at(j.saturating_sub(12));
                let b = if j + 13 >= words.len() { sung.letters.len() as u32 } else { at(j + 13) };
                let bounds = if j < i {
                    (a, b.min(t))
                } else if j == i {
                    (t, t + 1)
                } else {
                    (a.max(t), b)
                };
                windows.push(bounds);
                windows.resize(w.at + w.len, if j == i { (t, b) } else { bounds });
            }
            // Hold the edges fixed. The phrase has to fit in the
            // same short interval that qualified the reference copies.
            let left = gap.saturating_sub(6);
            let right = (i + 24).min(words.len());
            for j in [left, right] {
                if j >= words.len() {
                    continue;
                }
                let at = words[j].at;
                let t = path[at].0;
                for u in &mut windows[..at] {
                    u.1 = u.1.min(t)
                }
                windows[at] = (t, t + 1);
                for u in &mut windows[at + 1..] {
                    u.0 = u.0.max(t)
                }
            }
            for u in &mut windows[words[i].at + 1..words[i + 3].at] {
                u.1 = u.1.min(t + 110)
            }
            if windows.iter().any(|&(a, b)| a >= b) {
                continue;
            }
            if let Some(new) = neutral(chain, sung, windows) {
                let a = words[left].at;
                let b = words[i + 3..].iter().map(|w| w.at).find(|&j| path[j].0 == new[j].0).unwrap_or(chain.codes.len());
                if (a == 0 || path[a - 1].1 <= new[a].0) && (b == path.len() || new[b - 1].1 <= path[b].0) {
                    path[a..b].copy_from_slice(&new[a..b]);
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::place::{LyricLine, Lyrics, KINDS};

    fn example(text: &str, times: &[u32]) -> (Chain, Sung, Vec<(u32, u32)>) {
        let lyrics = Lyrics { lines: vec![LyricLine { text: text.into(), ..Default::default() }], ..Default::default() };
        let chain = Chain::of(&lyrics).unwrap();
        assert_eq!(chain.words.len(), times.len());
        let sung = Sung { acoustic: vec![[0; 24]; 2200], events: vec![[-4.; 2]; 2200], letters: vec![[-7.; KINDS]; 4400], ..Default::default() };
        let mut path = vec![(0, 0); chain.codes.len()];
        for (w, &t) in chain.words.iter().zip(times) {
            for j in 0..w.len {
                let t = t + j as u32;
                path[w.at + j] = (t, t + 1);
            }
        }
        (chain, sung, path)
    }

    fn sound(sung: &mut Sung, frame: usize) {
        for (t, row) in sung.acoustic[frame / 2..frame / 2 + FRAMES].iter_mut().enumerate() {
            *row = std::array::from_fn(|c| ((t * 13 + c * 61 + t * c * 19) % 89) as i8);
        }
    }

    #[test]
    fn final_vocal_needs_both_repeated_sound_and_an_isolated_return() {
        let (chain, mut sung, mut path) = example(
            "before we return home again we return home together we return home",
            &[20, 100, 140, 165, 200, 300, 340, 365, 420, 600, 800, 860],
        );
        let mut old = places(&chain, &sung, &path);
        old[8].heard = 0.;
        for t in [3200, 3240, 3265] {
            sung.letters[t][SPACE as usize] = -1.;
        }
        sung.events[1690..1720].fill([1., 0.]);
        sound(&mut sung, 3200);
        sound(&mut sung, 100);
        assert!(!ending(&chain, &sung, &old, &mut path));
        sound(&mut sung, 300);
        sung.events[900][0] = 1.;
        assert!(!ending(&chain, &sung, &old, &mut path));
        sung.events[900][0] = -4.;
        assert!(ending(&chain, &sung, &old, &mut path));
        for (word, t) in chain.words[9..].iter().zip([3200, 3240, 3265]) {
            assert_eq!(path[word.at].0, t);
        }
        assert!(path.windows(2).all(|p| p[0].1 <= p[1].0));
    }

    #[test]
    fn restoring_a_phrase_keeps_a_confident_leading_word() {
        let (chain, mut sung, mut path) =
            example("morning through the valleys today evening through the valleys tonight", &[120, 190, 260, 330, 390, 900, 970, 1040, 1110, 3390]);
        let mut old = places(&chain, &sung, &path);
        old[5].heard = 0.;
        for j in 0..4 {
            sound(&mut sung, 120 + 70 * j);
            sound(&mut sung, 3120 + 70 * j);
        }
        assert!(reprise(&chain, &sung, &old, &mut path));
        for (word, t) in chain.words[5..].iter().zip([900, 3190, 3260, 3330, 3390]) {
            assert_eq!(path[word.at].0, t);
        }
    }

    #[test]
    fn two_copies_must_agree_on_the_ending() {
        let (chain, mut sung, mut path) = example(
            "come along over here every single time come along over here every single time come along over here every single time",
            &[20, 60, 100, 140, 220, 245, 270, 400, 440, 480, 520, 600, 625, 650, 800, 840, 880, 920, 3000, 3500, 4000],
        );
        let old = places(&chain, &sung, &path);
        sound(&mut sung, 220);
        sound(&mut sung, 1000);
        assert!(!compact(&chain, &sung, &old, &mut path));
        sound(&mut sung, 600);
        assert!(compact(&chain, &sung, &old, &mut path));
        for (w, t) in chain.words[18..].iter().zip([1000, 1025, 1050]) {
            assert!(path[w.at].0.abs_diff(t) <= 3);
        }
    }

    #[test]
    fn four_matching_copies_can_anchor_words_inside_a_break() {
        let (chain, mut sung, mut path) = example(
            "opening over the hill over the hill over the hill over the hill across over the hill closing",
            &[10, 100, 120, 145, 250, 270, 295, 400, 420, 445, 550, 570, 595, 700, 3100, 3120, 3145, 3300],
        );
        for at in [100, 250, 400, 1800] {
            sound(&mut sung, at);
        }
        assert!(!bridge(&chain, &sung, &mut path));
        sound(&mut sung, 550);
        let mut ambiguous = sung.clone();
        sound(&mut ambiguous, 2400);
        assert!(!bridge(&chain, &ambiguous, &mut path));
        assert!(bridge(&chain, &sung, &mut path));
        assert!(path[chain.words[14].at].0.abs_diff(1800) <= 8);
        assert!(path.windows(2).all(|p| p[0].1 <= p[1].0));
    }
}
