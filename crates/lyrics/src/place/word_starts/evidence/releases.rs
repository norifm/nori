//! Two short words can share a long vowel. The letter search may start
//! the second on the attack of the first, seconds before the next syllable.
use super::super::{calls::VOWELS, ms, RATE};
use super::Evidence;
use std::collections::BTreeMap;
use std::ops::Range;

fn frame(t: i64) -> usize {
    (t as f64 * RATE * 0.001).round() as usize
}

// A short refrain sometimes stretches across two entire measures. Find
// their length independently, from successive longer lines opening with
// the same words at normal speed.
#[derive(Default)]
struct Refrain {
    short: Vec<(usize, i64)>,
    openings: Vec<usize>,
}

impl Refrain {
    fn period(&self, evidence: &Evidence<'_>, time: &[Option<i64>]) -> Option<i64> {
        if !(3..=16).contains(&self.short.len()) || !(5..=32).contains(&self.openings.len()) {
            return None;
        }
        let mut gaps: Vec<_> = self
            .openings
            .windows(2)
            .map(|p| time[p[1]].unwrap() - time[p[0]].unwrap())
            .collect();
        let step = super::median(&mut gaps);
        let agreeing = gaps.iter().filter(|d| d.abs_diff(step) <= 100).count();
        if !(2000..=6000).contains(&step) || agreeing < 4 || agreeing * 3 < 2 * gaps.len() {
            return None;
        }
        let clear = self
            .openings
            .iter()
            .filter(|&&i| evidence.clear_pair(i, time))
            .count();
        (clear * 3 >= self.openings.len() * 2).then_some(step)
    }
}

impl Evidence<'_> {
    fn shared_vowel(&self, i: usize) -> bool {
        let vowel = self.code(i + 1)[1];
        VOWELS.contains(&usize::from(vowel)) && self.code(i).last() == Some(&vowel)
    }

    fn clear_pair(&self, i: usize, time: &[Option<i64>]) -> bool {
        let (Some(a), Some(b), Some(c)) = (time[i], time[i + 1], time[i + 2]) else {
            return false;
        };
        let first = self.code(i);
        let vowel = self.code(i + 1)[1];
        self.distinct(&first[1..first.len() - 1], vowel, a - 150..a + 100, -2.)
            && self.distinct(
                &self.code(i + 1)[2..],
                vowel,
                b + 100..(c - 130).min(b + 1000),
                -4.5,
            )
    }

    // The vowel itself cannot distinguish the two words. Require the
    // other letters, in order, in the normal-speed renditions.
    fn distinct(&self, mut text: &[u8], vowel: u8, span: Range<i64>, floor: f32) -> bool {
        if text.iter().all(|&x| VOWELS.contains(&usize::from(x))) {
            return false;
        }
        let Some(rows) = self.audio.letters.get(frame(span.start)..frame(span.end)) else {
            return false;
        };
        let mut previous = 0;
        for scores in rows {
            let code = text[0];
            let score = scores[usize::from(code)];
            if code == vowel
                || score < floor
                || scores
                    .iter()
                    .enumerate()
                    .skip(2)
                    .any(|(i, &s)| i != usize::from(vowel) && s > score)
            {
                previous = 0;
                continue;
            }
            if previous == code {
                continue;
            }
            previous = code;
            text = &text[1..];
            if text.is_empty() {
                return true;
            }
        }
        false
    }

    pub(in super::super) fn refrains(
        &self,
        times: &[Option<i64>],
        weak: &[super::super::Peak],
    ) -> BTreeMap<usize, [i64; 2]> {
        let words = &self.chain.words;
        let mut groups = BTreeMap::<&[u8], Refrain>::new();
        for i in 0..words.len().saturating_sub(2) {
            if i > 0 && words[i - 1].line == words[i].line
                || words[i].line != words[i + 1].line
                || !(3..=6).contains(&words[i].len)
                || !(3..=6).contains(&words[i + 1].len)
                || !self.shared_vowel(i)
            {
                continue;
            }
            let key = &self.chain.codes[words[i].at..words[i + 1].at + words[i + 1].len];
            if words[i + 1].line == words[i + 2].line {
                if matches!((times[i], times[i + 1]), (Some(a), Some(b)) if b - a < 750) {
                    groups.entry(key).or_default().openings.push(i);
                }
                continue;
            }
            let Some(t) = times[i].or_else(|| {
                weak.get(i)
                    .filter(|p| {
                        p.probability >= 0.9 && p.time.abs_diff(ms(self.places[i].from)) <= 100
                    })
                    .map(|p| p.time)
            }) else {
                continue;
            };
            if times[i + 2].is_some_and(|next| next - t > 3000) {
                groups.entry(key).or_default().short.push((i, t));
            }
        }
        let mut result = BTreeMap::new();
        for group in groups.values() {
            let Some(step) = group.period(self, times) else {
                continue;
            };
            let mut heard = Vec::new();
            for &(i, t) in &group.short {
                let end = t + step;
                if end + step / 2 > times[i + 2].unwrap() {
                    continue;
                }
                let Some(voice) = self.onset.get(frame(t)..frame(t) + frame(1000)) else {
                    continue;
                };
                let [space, syllable, _] = self.peak(frame(end) as i32);
                if voice.iter().filter(|x| x[2] > 0.5).count() * 3 >= voice.len() * 2
                    && space >= 0.05
                    && syllable >= 0.25
                {
                    heard.push((i, t));
                }
            }
            // Only transfer between different renditions on the same beat.
            for &(i, t) in &heard {
                let aligned = |other: i64| {
                    let distance = (t - other).abs();
                    let phase = distance % step;
                    distance >= step && phase.min(step - phase) <= 150
                };
                if heard.iter().filter(|&&(_, u)| aligned(u)).count() >= 2
                    && heard
                        .iter()
                        .any(|&(_, u)| aligned(u) && self.onset_match(t + step, u + step) >= 0.30)
                {
                    result.insert(i, [t, t + step]);
                }
            }
        }
        result
    }

    fn sustained(&self, t: i64) -> Option<usize> {
        let start = frame(t);
        let mut best = 0.;
        let mut first = start;
        for i in start.saturating_sub(10)..(start + 11).min(self.onset.len()) {
            let strength = self.onset[i][0] / (1. + (-self.audio.events[i / 2][1]).exp());
            if strength > best {
                best = strength;
                first = i;
            }
        }
        let early = self.onset.get(first..first + frame(1000))?;
        (best >= 0.18 && early.iter().filter(|x| x[2] > 0.5).count() * 4 >= early.len() * 3)
            .then_some(first)
    }

    fn release(&self, copies: &[(usize, usize)], length: usize) -> Option<usize> {
        // Average in log space. An isolated drum hit in one performance
        // shouldn't win over a quieter attack common to all of them.
        let onset = |lag: usize| {
            copies
                .iter()
                .map(|&(_, start)| {
                    let [space, syllable, _] = self.onset[start + lag];
                    (0.002 + space * syllable).ln()
                })
                .sum::<f32>()
                / copies.len() as f32
        };
        let scores: Vec<_> = (frame(1000)..length).map(onset).collect();
        let (last, &peak) = scores
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))?;
        if peak.exp() < 0.02
            || scores
                .iter()
                .enumerate()
                .any(|(i, &s)| i.abs_diff(last) > frame(200) && peak - s < 1.6f32.ln())
        {
            return None;
        }
        // The nine-frame onset window can make a single attack into a
        // plateau. Its edges systematically lead or trail the syllable.
        let first = scores[..last]
            .iter()
            .rposition(|&s| s < peak - 0.05)
            .map_or(0, |i| i + 1);
        let lag = frame(1000) + (first + last) / 2;
        Some(lag)
    }

    pub(in super::super) fn releases(
        &self,
        times: &[Option<i64>],
        bounds: &[Range<i64>],
    ) -> Vec<(usize, i64)> {
        let words = &self.chain.words;
        let mut pairs = BTreeMap::<&[u8], Vec<(usize, usize)>>::new();
        for i in 1..words.len().saturating_sub(1) {
            if words[i - 1].line != words[i].line
                || i >= 2 && words[i - 2].line == words[i].line
                || words[i + 1].line == words[i].line
            {
                continue;
            }
            if !self.shared_vowel(i - 1) {
                continue;
            }
            let (Some(a), Some(_), Some(b)) = (times[i - 1], times[i], times[i + 1]) else {
                continue;
            };
            if b - a < 3000 {
                continue;
            }
            let Some(first) = self.sustained(a) else {
                continue;
            };
            let text = &self.chain.codes[words[i - 1].at..words[i].at + words[i].len];
            pairs.entry(text).or_default().push((i, first));
        }
        let mut result = Vec::new();
        for copies in pairs
            .values()
            .filter(|c| (3..=16).contains(&c.len()))
            .take(8)
        {
            let length = copies
                .iter()
                .map(|&(i, t)| {
                    frame(times[i + 1].unwrap() - 300)
                        .min(self.onset.len())
                        .saturating_sub(t)
                })
                .min()
                .unwrap()
                .min(frame(6000));
            let Some(lag) = self.release(copies, length) else {
                continue;
            };
            // At least one real word path must independently confirm this
            // common release. Never add a word to an unsupported line.
            if !copies
                .iter()
                .any(|&(i, t)| times[i].unwrap().abs_diff(ms((t + lag) as u32)) <= 120)
            {
                continue;
            }
            for &(i, t) in copies {
                let time = ms((t + lag) as u32);
                let start = times[i - 1].unwrap();
                let old = times[i].unwrap();
                let [space, syllable, _] = self.peak(frame(old) as i32);
                // A separately supported second attack can be a variation.
                if bounds[i].contains(&time)
                    && (old - start < 300 || space * syllable < 0.20 || old.abs_diff(time) <= 120)
                {
                    result.push((i, time));
                }
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Chain, Sung, SPACE};
    use super::*;
    use crate::formats;

    #[test]
    fn fast_lines_verify_the_words_and_the_meter_of_a_sustained_pair() {
        let text = "no one waits\n".repeat(5) + &"no one\n".repeat(3) + "another day";
        let chain = Chain::of(&formats::plain(&text)).unwrap();
        let mut song = Sung {
            letters: vec![[-12.; 29]; 2600],
            events: vec![[3., -8.]; 1300],
            acoustic: vec![[0; 24]; 1300],
            word_features: vec![],
        };
        let mut times = Vec::new();
        let period = 2400;
        let mut t = 600;
        let n = usize::from(chain.codes[chain.words[0].at + 1]);
        let e = usize::from(chain.codes[chain.words[1].at + 3]);
        for _ in 0..5 {
            times.extend([Some(t), Some(t + 300), Some(t + 1400)]);
            song.letters[frame(t)][n] = -0.5;
            song.letters[frame(t + 600)][n] = -1.;
            song.letters[frame(t + 800)][e] = -1.;
            t += period;
        }
        let first = t;
        for _ in 0..3 {
            times.extend([Some(t), Some(t + 300)]);
            let at = frame(t + period);
            song.letters[at][SPACE as usize] = -0.25;
            song.events[at / 2][1] = 3.;
            song.acoustic[at / 2][0] = 80;
            t += 2 * period;
        }
        times.extend([Some(t), Some(t + 300)]);
        let propose =
            |song: &Sung, chain: &Chain| Evidence::new(chain, song, &[], &[]).refrains(&times, &[]);
        let changes = propose(&song, &chain);
        assert_eq!(changes.len(), 3);
        assert_eq!(changes[&15], [first, first + period]);
        // The same spacing and vowel do not verify a different word,
        // even if it replaced every occurrence in the supplied text.
        for other in ["no ode", "no oo", "so one"] {
            let replaced = Chain::of(&formats::plain(&text.replace("no one", other))).unwrap();
            assert!(propose(&song, &replaced).is_empty());
        }
        song.letters[frame(first + period)][SPACE as usize] = -12.;
        assert!(propose(&song, &chain).is_empty());
    }

    #[test]
    fn a_shared_release_needs_an_independent_word_and_no_competing_pulse() {
        let lyrics = formats::plain(
            "blue eyes\nblue eyes\nblue eyes\none more line to leave room for the last note",
        );
        let chain = Chain::of(&lyrics).unwrap();
        let mut song = Sung {
            letters: vec![[-12.; 29]; 1600],
            events: vec![[3., -8.]; 800],
            acoustic: vec![],
            word_features: vec![],
        };
        let mark = |song: &mut Sung, t: usize| {
            song.letters[t][SPACE as usize] = -0.02;
            song.events[t / 2][1] = 3.;
        };
        for i in [100, 550, 1000] {
            mark(&mut song, i);
            mark(&mut song, i + 208);
        }
        let bounds = vec![0..ms(1600); chain.words.len()];
        let mut time = vec![None; chain.words.len()];
        for (x, t) in time.iter_mut().zip([100, 112, 550, 562, 1000, 1012, 1450]) {
            *x = Some(ms(t));
        }
        let votes = |song: &Sung, time: &[Option<i64>]| {
            Evidence::new(&chain, song, &[], &[]).releases(time, &bounds)
        };
        assert!(votes(&song, &time).is_empty());
        time[1] = Some(ms(308));
        let times = votes(&song, &time);
        assert_eq!(times.len(), 3);
        assert_eq!(times[2].0, 5);
        assert!(times[2].1.abs_diff(ms(1208)) <= 15);
        for i in [100, 550, 1000] {
            mark(&mut song, i + 330);
        }
        assert!(votes(&song, &time).is_empty());
    }
}
