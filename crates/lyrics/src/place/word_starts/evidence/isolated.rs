//! Three clear, widely spaced notes can reveal a faint pickup or a tail.
//! A matching pitch alone is ambiguous during an instrumental break.
use super::super::ms;
use super::{acoustic, Evidence};
use std::ops::Range;

const BREATH: usize = (b'h' - b'a' + 2) as usize;

// A sustained vowel with a breath ending is a common isolated call.
// A lexical word beginning with the same vowel needs its own consonants.
fn vowel(codes: &[u8]) -> Option<usize> {
    let [first, .., last] = *codes else {
        return None;
    };
    (last as usize == BREATH
        && (codes.len() == 2 || codes.len() == 3 && codes[1] == first)
        && super::super::calls::VOWELS.contains(&(first as usize)))
    .then_some(first as usize)
}

impl Evidence<'_> {
    fn isolated_peaks(&self, frames: Range<usize>, phone: usize) -> Option<Vec<usize>> {
        let mut peaks: Vec<usize> = Vec::new();
        let mut height = 0.;
        for t in frames.clone() {
            let [gap, syllable, voice] = self.onset[t];
            if gap < 0.24 || syllable < 0.5 || voice < 0.25 {
                continue;
            }
            // Use the unpooled attack to distinguish adjacent frames.
            let strength = gap / (1. + (-self.audio.events[t / 2][1]).exp());
            match peaks.last_mut() {
                Some(k) if t - *k < 24 => {
                    if strength > height {
                        *k = t;
                        height = strength;
                    }
                }
                _ => {
                    peaks.push(t);
                    height = strength;
                }
            }
        }
        if !(3..=11).contains(&peaks.len()) {
            return None;
        }
        let step = (peaks.last()? - peaks[0]) as f32 / (peaks.len() - 1) as f32;
        if !(65.0..=315.).contains(&step)
            || peaks
                .windows(2)
                .any(|p| ((p[1] - p[0]) as f32 - step).abs() > step * 0.08)
        {
            return None;
        }
        let spelling = |t: usize| {
            let mut first = f32::NEG_INFINITY;
            let mut rival = f32::NEG_INFINITY;
            let mut end = f32::NEG_INFINITY;
            for x in self.audio.letters.get(t.checked_sub(7)?..t + 30)? {
                first = first.max(x[phone]);
                end = end.max(x[BREATH]);
                for (j, &v) in x.iter().enumerate().skip(2) {
                    if j != phone {
                        rival = rival.max(v)
                    }
                }
            }
            Some((first.exp(), first - rival, end.exp()))
        };
        let patch = |t: usize| {
            let p = (t / 2).checked_sub(6)?;
            self.audio
                .acoustic
                .get(p..p + 19)
                .map(acoustic::centered::<19, 24>)
        };
        // Average short, centered patches across the loud notes. The
        // next check looks one beat outside the run on both sides.
        let mut template = [[0.; 24]; 19];
        for &t in &peaks {
            let (strength, margin, end) = spelling(t)?;
            if strength < 0.08 || margin < 0. || end < 0.015 {
                return None;
            }
            let x = patch(t)?;
            for (a, &b) in template.as_flattened_mut().iter_mut().zip(x.as_flattened()) {
                *a += b / peaks.len() as f32;
            }
        }
        let matches = |center: usize| {
            let (t, score) = (center.checked_sub(12)?..=center + 12)
                .step_by(2)
                .filter(|t| frames.contains(t))
                .filter_map(|t| Some((t, acoustic::similarity(&template, &patch(t)?))))
                .max_by(|a, b| a.1.total_cmp(&b.1))?;
            let (strength, margin, _) = spelling(t)?;
            (score >= 0.4 && strength >= 0.015 && margin >= 0.40).then_some(t)
        };
        // Both ends matching leaves the count and the phase ambiguous.
        let early = peaks[0]
            .checked_sub(step.round() as usize)
            .and_then(matches);
        let late = matches(peaks.last()? + step.round() as usize);
        match (early, late) {
            (Some(t), None) => peaks.insert(0, t),
            (None, Some(t)) => peaks.push(t),
            _ => return None,
        }
        Some(peaks)
    }

    pub(in super::super) fn isolated(&self, run: Range<usize>) -> Option<Vec<i64>> {
        if !(4..=12).contains(&run.len()) || run.start == 0 || run.end >= self.starts.len() {
            return None;
        }
        let row = self.chain.words[run.start].line;
        let code = self.code(run.start);
        if self.chain.words[run.start - 1].line == row
            || self.chain.words[run.end].line == row
            || self.code(run.start - 1) == code
            || self.code(run.end) == code
            || run
                .clone()
                .any(|i| self.chain.words[i].line != row || self.code(i) != code)
        {
            return None;
        }
        let from = self.places[run.start - 1].to as usize + 24;
        let to = (self.places[run.end].from as usize).checked_sub(24)?;
        if !(500..=5200).contains(&to.saturating_sub(from)) {
            return None;
        }
        // The text may contain an extra or a missing copy. Compare
        // counts only after locating the attacks in the recording.
        let found = self.isolated_peaks(from..to, vowel(&code[1..])?)?;
        (found.len() == run.len()).then(|| found.iter().map(|&t| ms(t as u32)).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::super::KINDS;
    use super::super::{Chain, Place, Sung, SPACE};
    use super::*;

    #[test]
    fn one_quiet_vowel_must_match_the_recording_on_exactly_one_end() {
        let mut song = Sung {
            letters: vec![[-10.; KINDS]; 960],
            events: vec![[-6.; 2]; 480],
            acoustic: vec![[0; 24]; 480],
            word_features: vec![],
        };
        let find = |audio: &Sung, word: &str, count: usize| {
            let sung = vec![word; count].join(" ");
            let text = crate::formats::plain(&format!(
                "After a long and silent afternoon\n{sung}\nThe streets became quiet again"
            ));
            let chain = Chain::of(&text).unwrap();
            let mut positions = vec![
                Place {
                    from: 64,
                    to: 86,
                    heard: -1.
                };
                chain.words.len()
            ];
            let begin = chain.words.partition_point(|w| w.line == 0);
            positions[begin + count].from = 900;
            let evidence = Evidence::new(&chain, audio, &[], &positions);
            evidence.isolated(begin..begin + count)
        };
        let note = |song: &mut Sung, t: usize, strong: bool| {
            let vowel = super::super::super::calls::VOWELS[0];
            song.letters[t + 3][vowel] = if strong { -0.05 } else { -3. };
            if strong {
                song.letters[t][SPACE as usize] = -0.05;
                song.letters[t + 6][BREATH] = -1.5;
                song.events[t / 2] = [4., 4.];
            }
            song.acoustic[t / 2] = [100; 24];
        };
        for t in [320, 440, 560] {
            note(&mut song, t, true);
        }
        assert!(find(&song, "ah", 4).is_none());
        note(&mut song, 200, false);
        assert_eq!(
            find(&song, "ah", 4),
            Some(vec![ms(200), ms(320), ms(440), ms(560)])
        );
        for other in ["uh", "as", "a", "aahh"] {
            assert!(find(&song, other, 4).is_none());
        }
        assert!(find(&song, "ah", 5).is_none());
        note(&mut song, 680, false);
        assert!(find(&song, "ah", 4).is_none());
        song.acoustic[100] = [0; 24];
        assert_eq!(
            find(&song, "ah", 4),
            Some(vec![ms(320), ms(440), ms(560), ms(680)])
        );
    }
}
