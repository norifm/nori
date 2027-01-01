//! Look for a repeated phrase in local features when the letter path
//! put a long instrumental in the middle of those words.
use super::{ms, starts, Chain, Search, Sung, Word, SPACE};

// About 860 ms of the listener before it incorporates the surrounding
// ten seconds. Remove each channel's mean so timbre alone cannot win.
pub(super) const FRAMES: usize = 37;
const WIDTH: usize = 24;
pub(super) type Patch = [[f32; WIDTH]; FRAMES];

pub(super) fn patch(rows: &[[i8; WIDTH]]) -> Patch {
    centered(rows)
}

pub(super) fn centered<const N: usize, const W: usize>(rows: &[[i8; W]]) -> [[f32; W]; N] {
    debug_assert_eq!(rows.len(), N);
    let mut mean = [0.; W];
    for row in rows {
        for (sum, &x) in mean.iter_mut().zip(row) {
            *sum += f32::from(x);
        }
    }
    let mut out: [[f32; W]; N] = std::array::from_fn(|t| std::array::from_fn(|c| f32::from(rows[t][c]) - mean[c] / N as f32));
    let norm = out.as_flattened().iter().map(|x| x * x).sum::<f32>().sqrt().max(1.);
    for x in out.as_flattened_mut() {
        *x /= norm;
    }
    out
}

fn locate(rows: &[[i8; WIDTH]], copies: &[Patch]) -> Option<usize> {
    locate_phrase(rows, copies, false)
}

// When searching inside a gap, a later copy may itself be misplaced.
// Discount its score but require four supporting performances.
pub(super) fn locate_phrase(rows: &[[i8; WIDTH]], copies: &[Patch], inside_gap: bool) -> Option<usize> {
    if copies.len() < if inside_gap { 4 } else { 3 } {
        return None;
    }
    // Let each performance lead or lag by up to four frames. Prefer
    // agreement across performances to a single near-identical echo.
    let mut scores = Vec::with_capacity(rows.len());
    let mut recent = [[-1.; 9]; 8];
    // Only keep the last nine dot products per copy. Retaining a full
    // normalized patch for every start costs megabytes on a long break.
    for (i, window) in rows.windows(FRAMES).enumerate() {
        let candidate = patch(window);
        let mut votes = 0;
        let mut score = 0.;
        let mut worst = 1f32;
        for (reference, ring) in copies.iter().zip(&mut recent) {
            ring[i % 9] = similarity(&candidate, reference);
            let best = ring.iter().copied().fold(-1., f32::max);
            score += best;
            worst = worst.min(best);
            votes += usize::from(best > 0.2);
        }
        if i >= 8 {
            scores.push((if inside_gap { score - worst } else { score }, votes));
        }
    }
    let (at, &(best, votes)) = scores.iter().enumerate().max_by(|(_, a), (_, b)| a.0.total_cmp(&b.0))?;
    if best < 0.27 * (copies.len() - usize::from(inside_gap)) as f32
        || votes < 3 + usize::from(inside_gap)
        || scores.iter().enumerate().any(|(i, &(v, _))| i.abs_diff(at) > FRAMES && v > 0.75 * best)
    {
        return None;
    }
    Some(at + 4)
}

pub(super) fn templates(chain: &Chain, sung: &Sung, path: &[(u32, u32)], i: usize) -> (Vec<Patch>, Vec<[u32; 3]>) {
    let words = &chain.words;
    let at = |i: usize, path: &[(u32, u32)]| path[words[i].at].0;
    let spelling = |w: &Word| &chain.codes[w.at + 1..w.at + w.len];
    let mut offsets = Vec::new();
    let mut copies = Vec::new();
    for (k, phrase) in words.windows(3).enumerate() {
        if k.abs_diff(i) < 3
            || !(38..=86).contains(&(at(k + 2, path) - at(k, path)))
            || (k..k + 2).any(|j| at(j + 1, path) - at(j, path) < 8)
            || !phrase.iter().zip(&words[i..]).all(|(a, b)| spelling(a) == spelling(b))
        {
            continue;
        }
        let start = at(k, path) as usize / 2;
        if let Some(rows) = sung.acoustic.get(start..start + FRAMES) {
            copies.push(patch(rows));
            offsets.push([0, at(k + 1, path) - at(k, path), at(k + 2, path) - at(k, path)]);
            if copies.len() == 8 {
                break;
            }
        }
    }
    (copies, offsets)
}

pub(super) fn refine(chain: &Chain, sung: &Sung, path: &mut [(u32, u32)]) -> bool {
    if sung.acoustic.is_empty() || sung.acoustic.len() != sung.events.len() || sung.letters.len() != sung.events.len() * 2 {
        return false;
    }
    let mut changed = pickup(chain, sung, path);
    let words = &chain.words;
    let at = |i: usize, path: &[(u32, u32)]| path[words[i].at].0;
    let spelling = |w: &Word| &chain.codes[w.at + 1..w.at + w.len];
    let mut budget = 0;
    for i in 1..words.len().saturating_sub(3) {
        let span = at(i + 2, path) - at(i, path);
        if !(7_000..=60_000).contains(&ms(span)) || spelling(&words[i]) == spelling(&words[i + 1]) {
            continue;
        }
        let (copies, mut offsets) = templates(chain, sung, path, i);
        if copies.len() < 3 {
            continue;
        }
        // Keep the search inside the two neighboring words and bound the
        // cost on very long or deliberately repetitive transcripts.
        let lo = (at(i, path).saturating_sub(86).max(path[words[i].at - 1].1) as usize).div_ceil(2);
        let hi = (at(i + 2, path) + 86).min(at(i + 3, path)) as usize / 2;
        let Some(rows) = sung.acoustic.get(lo..hi) else { continue };
        budget += rows.len() * copies.len();
        if budget > 32_000 {
            break;
        }
        let Some(hit) = locate(rows, &copies) else { continue };
        let from = 2 * (lo + hit) as u32;
        let mut times = [from; 3];
        for j in 1..3 {
            offsets.sort_unstable_by_key(|r| r[j]);
            times[j] += offsets[offsets.len() / 2][j];
        }
        let end = (times[2] + 43).min(at(i + 3, path));
        let base = from.saturating_sub(8).max(path[words[i].at - 1].1.next_multiple_of(2));
        if end <= times[2] + 6 || base >= from {
            continue;
        }
        let region = words[i].at..words[i + 3].at;
        let mut windows = Vec::new();
        for j in 0..3 {
            let t = times[j] - base;
            windows.push((t.saturating_sub(6), t + 7));
            windows.resize(windows.len() + words[i + j].len - 1, (t.saturating_sub(6), times.get(j + 1).map_or(end - base, |x| x - base + 6)));
        }
        changed |= refit(chain, sung, path, region, windows, base..end);
    }
    changed
}

pub(super) fn refit(
    chain: &Chain,
    sung: &Sung,
    path: &mut [(u32, u32)],
    region: std::ops::Range<usize>,
    windows: Vec<(u32, u32)>,
    frames: std::ops::Range<u32>,
) -> bool {
    let (base, end) = (frames.start, frames.end);
    let local = Chain {
        codes: chain.codes[region.clone()].to_vec(),
        lines: chain.lines[region.start..=region.end].to_vec(),
        windows: Some(windows),
        ..Chain::default()
    };
    let clip = Sung {
        letters: sung.letters[base as usize..end as usize].to_vec(),
        events: sung.events[base as usize / 2..end as usize / 2].to_vec(),
        ..Default::default()
    };
    if let Some((_, found)) = Search::new(&local, &clip, &starts(&clip)).run() {
        for (p, (a, b)) in path[region].iter_mut().zip(found) {
            *p = (a + base, b + base);
        }
        return true;
    }
    false
}

// In a run of identical calls, a held vowel can take the first call's
// place. Look for the tempo in another performance of the run. Only
// use it if the local separator peaks give one unambiguous sequence.
pub(super) fn cadence(chain: &Chain, sung: &Sung, path: &mut [(u32, u32)]) -> bool {
    if sung.letters.is_empty() || sung.letters.len() != 2 * sung.events.len() {
        return false;
    }
    let code = |w: &Word| &chain.codes[w.at..w.at + w.len];
    let mut changed = false;
    let mut end = 0;
    let mut retries = 0;
    for run in chain.words.chunk_by(|a, b| code(a) == code(b)) {
        let start = end;
        end += run.len();
        if start == 0 || end == chain.words.len() || !(4..=12).contains(&run.len()) || !(3..=5).contains(&run[0].len) {
            continue;
        }
        let at = |w: &Word| path[w.at].0;
        let gap = |p: &[Word]| at(&p[1]) - at(&p[0]);
        if !run.windows(2).any(|p| ms(gap(p)) >= 7000) || !run.windows(2).any(|p| ms(gap(p)) < 1000) {
            continue;
        }
        // Avoid repeated whole-transcript scans on adversarial text.
        if retries == 8 {
            break;
        }
        retries += 1;
        let steps = run.len() as u32 - 1;
        let Some((period, other)) = chain.words.windows(run.len()).find_map(|other| {
            if !other.iter().all(|w| code(w) == code(&run[0])) {
                return None;
            }
            let d = (at(&other[run.len() - 1]) - at(&other[0])) / steps;
            (ms(d) >= 1500 && other.windows(2).all(|p| gap(p).abs_diff(d) <= d / 12)).then_some((d, other))
        }) else {
            continue;
        };
        let prev = &chain.words[start - 1];
        let first = at(prev) + 1;
        let last = at(&chain.words[end]);
        if last <= first + 12 || ms(last - first) > 60_000 {
            continue;
        }
        let sep = |t: u32| sung.letters[t as usize][SPACE as usize];
        let peaks: Vec<_> = (first..last - 10).filter(|&t| sep(t) >= -2.5 && sep(t) > sep(t - 1) && sep(t) >= sep(t + 1)).take(33).collect();
        if peaks.len() > 32 {
            continue;
        }
        let Some(times) = regular(&peaks, steps, period) else { continue };
        // A sung vowel need not have the same spelling as the text.
        // Require the same strongest letter in every attack of both runs.
        let dominant = |t: u32| {
            sung.letters[t as usize..(t as usize + 30).min(sung.letters.len())]
                .iter()
                .flat_map(|row| row[2..].iter().enumerate())
                .max_by(|a, b| a.1.total_cmp(b.1))
                .filter(|&(_, v)| *v >= -3.2)
                .map(|(i, _)| i)
        };
        let Some(sound) = dominant(times[0]) else { continue };
        if !times.iter().copied().chain(other.iter().map(at)).all(|t| dominant(t) == Some(sound)) {
            continue;
        }
        let base = at(prev) / 2 * 2;
        let mut windows = vec![(at(prev) - base, at(prev) - base + 1)];
        windows.resize(prev.len, (at(prev) - base, times[0] - base));
        for (i, &t) in times.iter().enumerate() {
            windows.push((t - base, t - base + 1));
            windows.resize(windows.len() + run[i].len - 1, (t - base, times.get(i + 1).copied().unwrap_or(last) - base));
        }
        changed |= refit(chain, sung, path, prev.at..chain.words[end].at, windows, base..last);
    }
    changed
}

fn regular(peaks: &[u32], steps: u32, period: u32) -> Option<Vec<u32>> {
    let mut found = None;
    for &a in peaks {
        for &b in peaks {
            if b <= a || ((b - a) / steps).abs_diff(period) > period / 12 {
                continue;
            }
            let mut times = vec![a];
            for j in 1..steps {
                let t = a + (b - a) * j / steps;
                let mut near = peaks.iter().filter(|p| p.abs_diff(t) <= 10);
                let (Some(&p), None) = (near.next(), near.next()) else { break };
                times.push(p);
            }
            if times.len() == steps as usize {
                if found.is_some() {
                    return None;
                }
                times.push(b);
                found = Some(times);
            }
        }
    }
    found
}

pub(super) fn similarity<const W: usize, const N: usize>(a: &[[f32; W]; N], b: &[[f32; W]; N]) -> f32 {
    let mut products = [0.; W];
    for (x, y) in a.iter().zip(b) {
        for c in 0..W {
            products[c] += x[c] * y[c];
        }
    }
    products.iter().sum()
}

// A one-letter pickup can be attached to the preceding verse. The next
// four words must recur with the same rhythm, and the proposed opening
// must match the sound of that copy better than the existing placement.
fn pickup(chain: &Chain, sung: &Sung, path: &mut [(u32, u32)]) -> bool {
    let mut changed = false;
    let at = |i: usize, path: &[(u32, u32)]| path[chain.words[i].at].0;
    let feature = |t: u32| {
        let start = t as usize / 2;
        sung.acoustic.get(start..start + FRAMES).map(patch)
    };
    let code = |w: &Word| &chain.codes[w.at..w.at + w.len];
    for i in 1..chain.words.len().saturating_sub(4) {
        let w = &chain.words[i];
        let now = at(i, path);
        let next = at(i + 1, path);
        if w.len != 2 || ms(next - now) < 7_000 {
            continue;
        }
        let mut best = 0.45;
        let mut proposed = None;
        let Some(present) = feature(now) else { continue };
        for (k, phrase) in chain.words.windows(5).enumerate() {
            if k.abs_diff(i) < 6 || !phrase.iter().zip(&chain.words[i..]).all(|(a, b)| code(a) == code(b)) {
                continue;
            }
            let length = at(k + 1, path) - at(k, path);
            if !(2..=43).contains(&length) {
                continue;
            }
            if (2..5).any(|j| (at(i + j, path) - next).abs_diff(at(k + j, path) - at(k + 1, path)) > 8) {
                continue;
            }
            let candidate = next - length;
            let Some(template) = feature(at(k, path)) else { continue };
            let Some(alternate) = feature(candidate) else { continue };
            let score = similarity(&template, &alternate);
            if score > best && score > similarity(&template, &present) + 0.2 {
                best = score;
                proposed = Some((k, candidate));
            }
        }
        if let Some((k, candidate)) = proposed {
            let from = at(k, path);
            for j in 0..w.len {
                let (a, b) = path[chain.words[k].at + j];
                path[w.at + j] = (candidate + (a - from), candidate + (b - from));
            }
            changed = true;
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::place::{LyricLine, Lyrics, KINDS};

    fn signal() -> Vec<[i8; WIDTH]> {
        (0..FRAMES).map(|i| std::array::from_fn(|c| ((i * 19 + c * 83 + i * c * 7) % 97) as i8)).collect()
    }

    #[test]
    fn ambiguous_or_constant_audio_cannot_anchor_a_phrase() {
        let sound = signal();
        let copies = vec![patch(&sound); 3];
        let mut rows = vec![[5; WIDTH]; 200];
        assert_eq!(locate(&rows, &copies), None);
        rows[20..20 + FRAMES].copy_from_slice(&sound);
        assert!(locate(&rows, &copies).unwrap().abs_diff(20) <= 4);
        assert_eq!(locate(&rows, &copies[..2]), None);
        rows[110..110 + FRAMES].copy_from_slice(&sound);
        assert_eq!(locate(&rows, &copies), None);
    }

    #[test]
    fn calls_require_a_unique_sequence_and_the_same_sound() {
        let lyrics = Lyrics {
            lines: vec![LyricLine { text: "opening hey hey hey hey another hey hey hey hey closing".into(), ..Default::default() }],
            ..Default::default()
        };
        let chain = Chain::of(&lyrics).unwrap();
        let mut sung = Sung { acoustic: Vec::new(), events: vec![[-2.; 2]; 1800], letters: vec![[-6.; KINDS]; 3600], ..Default::default() };
        let mut path = vec![(0, 0); chain.codes.len()];
        for (w, at) in chain.words.iter().zip([10, 100, 500, 900, 1300, 1500, 2170, 2200, 3000, 3250, 3300]) {
            for j in 0..w.len {
                let t = at + j as u32;
                path[w.at + j] = (t, t + 1);
            }
        }
        for t in [100, 500, 900, 1300, 1800, 2200, 2600, 3000] {
            sung.letters[t][SPACE as usize] = -1.;
            sung.letters[t + 1][9] = -1.;
        }
        sung.letters[2601][10] = -0.5;
        assert!(!cadence(&chain, &sung, &mut path));
        sung.letters[2601][10] = -6.;
        sung.letters[2605][SPACE as usize] = -1.;
        assert!(!cadence(&chain, &sung, &mut path));
        sung.letters[2605][SPACE as usize] = -6.;
        assert!(cadence(&chain, &sung, &mut path));
        for (w, t) in chain.words[6..].iter().zip([1800, 2200, 2600, 3000, 3300]) {
            assert_eq!(path[w.at].0, t);
        }
        assert!(path.windows(2).all(|p| p[0].1 <= p[1].0));
    }

    #[test]
    fn pickup_needs_matching_sound_and_following_rhythm() {
        let lyrics = Lyrics {
            lines: vec![LyricLine { text: "start I can see the ocean then I can see the ocean return".into(), ..Default::default() }],
            ..Default::default()
        };
        let chain = Chain::of(&lyrics).unwrap();
        let mut sung = Sung { acoustic: vec![[0; WIDTH]; 900], events: vec![[-2.; 2]; 900], letters: vec![[-6.; KINDS]; 1800], ..Default::default() };
        let mut path = vec![(0, 0); chain.codes.len()];
        for (w, at) in chain.words.iter().zip([10, 100, 120, 144, 170, 190, 250, 300, 1020, 1044, 1070, 1090, 1250]) {
            for j in 0..w.len {
                let t = at + j as u32;
                path[w.at + j] = (t, t + 1);
            }
        }
        let sound = signal();
        sung.acoustic[50..50 + FRAMES].copy_from_slice(&sound);
        assert!(!refine(&chain, &sung, &mut path));
        sung.acoustic[500..500 + FRAMES].copy_from_slice(&sound);
        let mut different = path.clone();
        let final_word = &chain.words[11];
        for (a, b) in &mut different[final_word.at..final_word.at + final_word.len] {
            *a += 20;
            *b += 20;
        }
        assert!(!refine(&chain, &sung, &mut different));
        assert!(refine(&chain, &sung, &mut path));
        let at = chain.words[7].at;
        assert_eq!(&path[at..at + 2], &[(1000, 1001), (1001, 1002)]);
    }

    #[test]
    fn a_repeated_phrase_can_be_found_inside_a_long_gap() {
        let lyrics = Lyrics {
            lines: vec![LyricLine { text: "start over the hill over the hill over the hill over the hill return".into(), ..Default::default() }],
            ..Default::default()
        };
        let chain = Chain::of(&lyrics).unwrap();
        let mut sung = Sung { acoustic: vec![[0; WIDTH]; 900], events: vec![[-2.; 2]; 900], letters: vec![[-6.; KINDS]; 1800], ..Default::default() };
        let mut path = vec![(0, 0); chain.codes.len()];
        for (w, at) in chain.words.iter().zip([10, 100, 124, 150, 240, 264, 290, 380, 404, 430, 500, 524, 1450, 1550]) {
            for j in 0..w.len {
                let t = at + j as u32;
                path[w.at + j] = (t, t + 1);
            }
        }
        let sound = signal();
        for start in [50, 120, 190, 500] {
            sung.acoustic[start..start + FRAMES].copy_from_slice(&sound);
        }
        assert!(refine(&chain, &sung, &mut path));
        for (i, expected) in [(10, 1000), (11, 1024), (12, 1050)] {
            assert!(path[chain.words[i].at].0.abs_diff(expected) <= 15);
        }
        assert!(path.windows(2).all(|p| p[0].1 <= p[1].0));
    }
}
