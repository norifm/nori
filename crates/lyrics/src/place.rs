//! Every word of a song's lyrics put where it is sung, by the letters heard in the song (`nori_player::automix::sung`).
//! Lines timed by their source keep their words near them; plain text is timed from nothing. Words that are not sung in
//! the song, and those in another alphabet, are left as they were.
//!
//! The words are one chain of letters that follow each other with any silence between them, and the best way through the
//! song for the whole chain is found (Viterbi). The steps back are kept for one stretch of the song at a time and the
//! rest is worked out again, so a long song takes little memory.

use nori_model::letters::fold;
use nori_model::{LyricLine, LyricWord, Lyrics, LyricsTiming};
use nori_player::automix::sung::{Sung, RATE};

use crate::lyrics::utf16_at;

/// How much the start of a syllable helps a word to start there.
const HELP: f32 = 0.5;
/// A syllable is no less likely to start than this.
const LEAST: f32 = 0.02;
/// A line's words are sought this far before and after the time its source gives it, seconds.
const AROUND: f64 = 0.7;
/// A last line's words are sought for this long, seconds.
const LAST: f64 = 15.;
/// What singing that is not in the text costs before a line, for each frame. Text often leaves a verse out.
const OTHER: f32 = 0.2;
/// How much better the words fit the song than with the halves of the text swapped, for the square root of their letters:
/// chance grows like that. Of 395 texts put to other songs one came over it and 99 in 100 stayed under 2.4. The words of 79
/// songs in four languages came to 20 at the median and all but two over 8.
const FITS: f32 = 5.;
/// Line times are the song's when the words fit it near them nearly as well as anywhere, for each letter. Else they are
/// those of another version, and the words are placed without them.
const NEAR: f32 = 0.1;
/// A line whose letters are this much less likely than the song's, as logarithms, is not sung there: half of such words
/// were wrong, and one in twenty others.
const LINE_BELOW: f32 = 1.;
/// Fewer letters than this say too little.
const FEWEST: usize = 40;
/// At least this share of the letters must be ones the network knows.
const KNOWN: f64 = 0.6;

const BLANK: usize = 0;
const SPACE: u8 = 1;
const APOSTROPHE: u8 = 28;

/// One word of the lyrics.
#[derive(Clone)]
struct Word {
    line: usize,
    /// Bytes in the line's text.
    from: usize,
    to: usize,
    /// Its letters in the chain, the space before it first.
    at: usize,
    len: usize,
}

/// Every word as a chain of letters.
#[derive(Default)]
struct Chain {
    words: Vec<Word>,
    codes: Vec<u8>,
    /// Whether each letter starts a line, where singing that is not in the text may be passed over, as behind the last.
    lines: Vec<bool>,
    /// The frames each letter may be in; none for anywhere.
    windows: Option<Vec<(u32, u32)>>,
}

fn codes(word: &str) -> impl Iterator<Item = u8> + '_ {
    word.chars().map(fold).filter_map(|c| match c {
        'a'..='z' => Some(c as u8 - b'a' + 2),
        '\'' | '’' => Some(APOSTROPHE),
        _ => None,
    })
}

/// "[Chorus]" and the like name a part of the song.
fn heading(text: &str) -> bool {
    text.starts_with('[') && text.ends_with(']')
}

impl Chain {
    /// The words of `lyrics`; none when they are mostly in letters the network does not know.
    fn of(lyrics: &Lyrics) -> Option<Self> {
        let mut chain = Self::default();
        let (mut known, mut all) = (0, 0);
        for (line, text) in lyrics.lines.iter().enumerate().map(|(i, l)| (i, l.text.as_str())).filter(|(_, t)| !heading(t.trim())) {
            let mut first = true;
            let mut from = 0;
            for part in text.split_inclusive(char::is_whitespace) {
                let word = part.trim_end();
                if !word.is_empty() {
                    let at = chain.codes.len();
                    chain.codes.push(SPACE);
                    chain.codes.extend(codes(word));
                    known += chain.codes.len() - at - 1;
                    all += word.chars().filter(|c| c.is_alphanumeric()).count();
                    if chain.codes.len() == at + 1 {
                        // Not a word that can be heard; it still has its place between the others.
                        chain.codes.push(APOSTROPHE);
                    }
                    chain.lines.push(std::mem::take(&mut first));
                    chain.lines.resize(chain.codes.len(), false);
                    chain.words.push(Word { line, from, to: from + word.len(), at, len: chain.codes.len() - at });
                }
                from += part.len();
            }
        }
        chain.lines.push(true);
        (known >= FEWEST && known as f64 >= KNOWN * all as f64).then_some(chain)
    }

    /// The same lines, but the second half of them first: words that people sing, in the wrong places.
    fn swapped(&self) -> Self {
        let half = self.words.iter().map(|w| w.at).filter(|&at| self.lines[at]).min_by_key(|at| at.abs_diff(self.codes.len() / 2)).unwrap_or(0);
        let (mut codes, mut lines) = (self.codes.clone(), self.lines.clone());
        let end = codes.len();
        codes.rotate_left(half);
        lines[..end].rotate_left(half);
        Self { words: Vec::new(), codes, lines, windows: self.windows.clone() }
    }

    /// Keeps each line's words near the time its source gives it, in a song of `frames`.
    fn near(&self, lyrics: &Lyrics, frames: usize) -> Self {
        let offset = lyrics.timing.offset_ms() as f64;
        let second = |ms: i64| (ms as f64 - offset) / 1000.;
        let frame = |s: f64| ((s * RATE).max(0.) as usize).min(frames) as u32;
        let mut windows = Vec::with_capacity(self.codes.len());
        let mut low = 0;
        for (k, word) in self.words.iter().enumerate() {
            if k == 0 || self.words[k - 1].line != word.line {
                low = low.max(frame(second(lyrics.lines[word.line].start_ms) - AROUND));
            }
            let start = lyrics.lines[word.line].start_ms;
            let next = lyrics.lines[word.line + 1..].iter().map(|l| l.start_ms).find(|&ms| ms > start);
            let high = frame(next.map_or(second(start) + LAST, second) + AROUND);
            windows.resize(word.at + word.len, (low, high));
        }
        // Room for every letter, whatever the source says, and never back in time.
        let mut high = 0;
        for w in &mut windows {
            high = (high + 1).max(w.0 + 2).max(w.1);
            w.1 = high;
        }
        Self { words: self.words.clone(), codes: self.codes.clone(), lines: self.lines.clone(), windows: Some(windows) }
    }
}

/// The scores on the way through the song, between two frames.
#[derive(Clone)]
struct Scores {
    /// Before each letter, and behind the last.
    wait: Vec<f32>,
    on: Vec<f32>,
    /// The letters that can be in the coming frame.
    low: usize,
    high: usize,
}

/// How a letter was reached: from the silence before it, or straight from the letter before it. Else it goes on.
const WAITED: u8 = 1;
const FOLLOWED: u8 = 2;
/// The silence before a letter began with this frame.
const FELL: u8 = 4;

struct Search<'a> {
    chain: &'a Chain,
    sung: &'a Sung,
    /// How much a syllable's start helps in each frame.
    starts: &'a [f32],
}

impl Search<'_> {
    fn window(&self, k: usize) -> (usize, usize) {
        self.chain.windows.as_ref().map_or((0, usize::MAX), |w| (w[k].0 as usize, w[k].1 as usize))
    }

    fn begin(&self) -> Scores {
        let letters = self.chain.codes.len();
        let mut s = Scores { wait: vec![f32::NEG_INFINITY; letters + 1], on: vec![f32::NEG_INFINITY; letters], low: 0, high: 0 };
        s.wait[0] = 0.;
        s
    }

    /// One frame on. Tells `back` how each letter was reached.
    fn step(&self, t: usize, s: &mut Scores, mut back: impl FnMut(usize, u8)) {
        let codes = &self.chain.codes;
        let row = &self.sung.letters[t];
        let (blank, help) = (row[BLANK], self.starts[t]);
        let before = s.low;
        while s.high < codes.len() && self.window(s.high).0 <= t {
            s.high += 1;
        }
        while s.low < s.high && self.window(s.low).1 <= t {
            s.low += 1;
        }
        // The last letter first, so that each still finds the one before it as it was.
        for k in (s.low..=s.high).rev() {
            let last = if k > 0 { s.on[k - 1] } else { f32::NEG_INFINITY };
            let waited = s.wait[k];
            let mut how = if last > waited { FELL } else { 0 };
            if k < s.high {
                // A syllable only starts once.
                let help = if codes[k] == SPACE { help } else { 0. };
                let follows = if k > 0 && codes[k] != codes[k - 1] { last } else { f32::NEG_INFINITY };
                let enter = waited.max(follows) + help;
                if enter > s.on[k] {
                    how |= if waited >= follows { WAITED } else { FOLLOWED };
                }
                s.on[k] = s.on[k].max(enter) + row[codes[k] as usize];
            }
            let quiet = if self.chain.lines[k] { blank.max(-OTHER) } else { blank };
            s.wait[k] = waited.max(last) + quiet;
            back(k, how);
        }
        // Behind their time.
        s.wait[before..s.low].fill(f32::NEG_INFINITY);
        s.on[before..s.low].fill(f32::NEG_INFINITY);
    }

    /// How well the chain fits the song at best; not finite when it does not fit in.
    fn total(&self) -> f32 {
        let mut s = self.begin();
        (0..self.sung.letters.len()).for_each(|t| self.step(t, &mut s, |_, _| {}));
        end(&s)
    }

    /// How well it fits, with the first frame of every letter and the one behind its last.
    fn run(&self) -> Option<(f32, Vec<(u32, u32)>)> {
        let (letters, frames) = (self.chain.codes.len(), self.sung.letters.len());
        // As much memory for the scores kept as for one stretch's steps back.
        let stretch = ((8 * frames) as f64).sqrt() as usize + 1;
        let mut s = self.begin();
        let mut kept = Vec::with_capacity(frames / stretch + 1);
        for t in 0..frames {
            if t % stretch == 0 {
                kept.push(s.clone());
            }
            self.step(t, &mut s, |_, _| {});
        }
        let total = end(&s);
        if !total.is_finite() {
            return None;
        }
        let mut waits = s.wait[letters] >= s.on[letters - 1];
        let mut k = if waits { letters } else { letters - 1 };
        let mut found = vec![(0, frames as u32); letters];
        let mut back = vec![0u8; stretch * (letters + 1)];
        for (part, mut s) in kept.into_iter().enumerate().rev() {
            let from = part * stretch;
            let to = (from + stretch).min(frames);
            for (t, row) in (from..to).zip(back.chunks_exact_mut(letters + 1)) {
                self.step(t, &mut s, |k, how| row[k] = how);
            }
            for t in (from..to).rev() {
                let how = back[(t - from) * (letters + 1) + k];
                if waits {
                    if how & FELL != 0 {
                        k -= 1;
                        found[k].1 = t as u32;
                        waits = false;
                    }
                } else if how & (WAITED | FOLLOWED) != 0 {
                    found[k].0 = t as u32;
                    waits = how & WAITED != 0;
                    if !waits {
                        k -= 1;
                        found[k].1 = t as u32;
                    }
                }
            }
        }
        Some((total, found))
    }
}

fn end(s: &Scores) -> f32 {
    s.wait[s.on.len()].max(s.on[s.on.len() - 1])
}

/// How much the start of a syllable helps in each frame of letters.
fn starts(sung: &Sung) -> Vec<f32> {
    let Some(last) = sung.events.len().checked_sub(1) else { return vec![0.; sung.letters.len()] };
    let help = |k: usize| (1. / (1. + (-sung.events[k.min(last)][1]).exp())).clamp(LEAST, 1.).ln() - LEAST.ln();
    // Events come half as often.
    (0..sung.letters.len()).map(|t| HELP * if t % 2 == 0 { help(t / 2) } else { (help(t / 2) + help(t / 2 + 1)) / 2. }).collect()
}

/// Where a word is sung: its first frame, the one behind its last, and how likely its letters are there.
struct Place {
    from: u32,
    to: u32,
    heard: f32,
}

/// Where the words of `chain` are, whose letters were `found`.
fn places(chain: &Chain, sung: &Sung, found: &[(u32, u32)]) -> Vec<Place> {
    let sings = |t: u32| sung.events.get(t as usize / 2).is_some_and(|e| e[0] > 0.);
    let mut out: Vec<Place> = chain
        .words
        .iter()
        .map(|w| {
            let (codes, at) = (&chain.codes[w.at + 1..w.at + w.len], &found[w.at + 1..w.at + w.len]);
            let best = |(code, &(from, to)): (&u8, &(u32, u32))| (from..to).map(|t| sung.letters[t as usize][*code as usize]).fold(f32::NEG_INFINITY, f32::max);
            Place { from: found[w.at].0, to: at[at.len() - 1].1, heard: codes.iter().zip(at).map(best).sum() }
        })
        .collect();
    // A word is held for as long as someone sings and the next one has not begun.
    for k in 0..out.len() {
        let next = out.get(k + 1).map_or(sung.letters.len() as u32, |n| n.from);
        out[k].to = (out[k].to..next).find(|&t| !sings(t)).unwrap_or(next);
    }
    out
}

/// `lyrics` with each word where it is `sung`; None when they are not the song's, or when it cannot be told.
pub fn placed(lyrics: &Lyrics, sung: &Sung) -> Option<Lyrics> {
    let chain = Chain::of(lyrics)?;
    let starts = starts(sung);
    let letters = (chain.codes.len() - chain.words.len()) as f32;
    let free = Search { chain: &chain, sung, starts: &starts }.total();
    let other = Search { chain: &chain.swapped(), sung, starts: &starts }.total();
    // Neither is finite when there is no room for so many letters.
    if !free.is_finite() || free - other < FITS * letters.sqrt() {
        return None;
    }
    if lyrics.synced && lyrics.timing != LyricsTiming::DoesNotFit {
        let near = chain.near(lyrics, sung.letters.len());
        if let Some((total, found)) = (Search { chain: &near, sung, starts: &starts }).run() {
            if free - total < NEAR * letters {
                return Some(put(lyrics, &near, &places(&near, sung, &found)));
            }
        }
    }
    let (_, found) = Search { chain: &chain, sung, starts: &starts }.run()?;
    Some(put(lyrics, &chain, &places(&chain, sung, &found)))
}

fn put(lyrics: &Lyrics, chain: &Chain, places: &[Place]) -> Lyrics {
    let ms = |frame: u32| (frame as f64 * 1000. / RATE).round() as i64;
    let near = chain.windows.is_some();
    let offset = lyrics.timing.offset_ms();
    let letters = |words: &[Word]| words.iter().map(|w| w.len - 1).sum::<usize>();
    let heard = |words: &[Word], places: &[Place]| places.iter().map(|p| p.heard).sum::<f32>() / letters(words).max(1) as f32;
    let least = heard(&chain.words, places) - LINE_BELOW;
    let mut lines = Vec::with_capacity(lyrics.lines.len());
    let mut at = 0;
    for (i, line) in lyrics.lines.iter().enumerate() {
        let n = chain.words[at..].iter().take_while(|w| w.line == i).count();
        let (words, places) = (&chain.words[at..at + n], &places[at..at + n]);
        at += n;
        if n > 0 && (!near || heard(words, places) >= least) {
            let word = |(w, p): (&Word, &Place)| LyricWord { start_ms: ms(p.from), end_ms: ms(p.to), start: utf16_at(&line.text, w.from), end: utf16_at(&line.text, w.to) };
            let (start_ms, end_ms) = (ms(places[0].from), ms(places[n - 1].to));
            // A line hardly heard is somewhere here, but nobody knows where its words are.
            let words = if heard(words, places) >= least { words.iter().zip(places).map(word).collect() } else { Vec::new() };
            lines.push(LyricLine { start_ms, end_ms, words, ..line.clone() });
        } else if near {
            // As its source times it.
            let moved = |w: &LyricWord| LyricWord { start_ms: w.start_ms - offset, end_ms: w.end_ms - offset, ..w.clone() };
            lines.push(LyricLine { start_ms: line.start_ms - offset, end_ms: line.end_ms - offset, words: line.words.iter().map(moved).collect(), ..line.clone() });
        }
    }
    lines.sort_by_key(|l| l.start_ms);
    Lyrics { synced: true, word_timed: true, lines, timing: LyricsTiming::Automatic { ms: 0 } }
}

#[cfg(test)]
mod tests {
    use nori_player::automix::sung::KINDS;

    use super::*;

    /// A song of `seconds` in which these words are sung from these seconds on, a letter every 0.06 s, as a good network hears it.
    fn song(seconds: f64, words: &[(&str, f64)]) -> Sung {
        let frames = (seconds * RATE) as usize / 2 * 2;
        let mut letters = vec![[-6f32; KINDS]; frames];
        letters.iter_mut().for_each(|row| row[BLANK] = -0.05);
        let mut events = vec![[-5f32; 2]; frames / 2];
        for (word, start) in words {
            let first = (start * RATE).round() as usize;
            events[first / 2][1] = 5.;
            let all: Vec<u8> = std::iter::once(SPACE).chain(codes(word)).collect();
            for (k, code) in all.iter().enumerate() {
                let row = &mut letters[first + 5 * k];
                row[BLANK] = -5.;
                row[*code as usize] = -0.1;
            }
            events[first / 2..(first + 5 * all.len()) / 2 + 9].iter_mut().for_each(|e| e[0] = 5.);
        }
        Sung { letters, events }
    }

    /// Lines whose words are half a second apart, each line at its second.
    fn sung(lines: &[(f64, &str)]) -> Vec<(String, f64)> {
        lines.iter().flat_map(|(at, text)| text.split_whitespace().enumerate().map(move |(k, w)| (w.to_string(), at + 0.5 * k as f64))).collect()
    }

    fn heard(seconds: f64, lines: &[(f64, &str)]) -> Sung {
        let words = sung(lines);
        song(seconds, &words.iter().map(|(w, t)| (w.as_str(), *t)).collect::<Vec<_>>())
    }

    const VERSES: [(f64, &str); 6] = [
        (5., "I walked along the river bend"),
        (9., "my shadow was my only friend"),
        (14., "sing it over once again"),
        (30., "the morning found me far from home"),
        (34., "a thousand miles of dust alone"),
        (39., "sing it over once again"),
    ];

    fn plain(lines: &[&str]) -> Lyrics {
        crate::formats::plain(&lines.join("\n"))
    }

    fn timed(lines: &[(f64, &str)], late: f64) -> Lyrics {
        crate::formats::from_lines(true, lines.iter().map(|(t, text)| (((t + late) * 1000.) as i64, text.to_string())).collect())
    }

    /// How far each word is from where it is sung, at most, in ms.
    fn off(found: &Lyrics, lines: &[(f64, &str)]) -> i64 {
        let words: Vec<&LyricWord> = found.lines.iter().flat_map(|l| &l.words).collect();
        let true_ones = sung(lines);
        assert_eq!(words.len(), true_ones.len());
        words.iter().zip(true_ones).map(|(w, (_, t))| (w.start_ms - (t * 1000.) as i64).abs()).max().unwrap()
    }

    #[test]
    fn plain_text_is_timed() {
        let mut text: Vec<&str> = VERSES.iter().map(|l| l.1).collect();
        text.insert(3, "");
        text.insert(3, "[Verse 2]");
        let found = placed(&plain(&text), &heard(50., &VERSES)).unwrap();
        assert!(found.synced && found.word_timed);
        assert_eq!(found.lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), VERSES.map(|l| l.1), "headings and gaps are not sung");
        assert!(off(&found, &VERSES) <= 12);
        let line = &found.lines[0];
        assert_eq!((line.start_ms, line.end_ms), (line.words[0].start_ms, line.words[5].end_ms));
        assert!(line.words.windows(2).all(|w| w[0].end_ms > w[0].start_ms && w[0].end_ms <= w[1].start_ms));
        let last = &line.words[5];
        assert!((300..700).contains(&(last.end_ms - last.start_ms)), "it is over when nobody sings, not when the next line comes");
    }

    #[test]
    fn timed_lines_keep_their_words_near() {
        // The same line twice, of which one is not in the text: only its time tells which.
        let mut lyrics = timed(&VERSES[3..], 0.3);
        let song = heard(50., &VERSES);
        assert!(off(&placed(&lyrics, &song).unwrap(), &VERSES[3..]) <= 12);
        lyrics = timed(&VERSES, 1.4);
        lyrics.timing = LyricsTiming::Automatic { ms: 1300 };
        let found = placed(&lyrics, &song).unwrap();
        assert!(off(&found, &VERSES) <= 12, "as far off as the check against the voice says");
        assert_eq!(found.timing.offset_ms(), 0);
    }

    #[test]
    fn times_of_another_version_are_put_right() {
        let song = heard(50., &VERSES);
        assert!(off(&placed(&timed(&VERSES, 8.), &song).unwrap(), &VERSES) <= 12);
        let lyrics = Lyrics { timing: LyricsTiming::DoesNotFit, ..timed(&VERSES, 3.) };
        assert!(off(&placed(&lyrics, &song).unwrap(), &VERSES) <= 12);
    }

    #[test]
    fn words_of_another_song_are_left_alone() {
        let song = heard(50., &VERSES);
        let other = [(5., "neon lights above the quiet city"), (12., "every window holds another story"), (20., "we could be the only ones awake"), (33., "kissing under broken yellow streetlights")];
        assert_eq!(placed(&plain(&other.map(|l| l.1)), &song), None);
        assert_eq!(placed(&timed(&other, 0.), &song), None);
        assert_eq!(placed(&plain(&["la la"]), &song), None, "too little to tell");
        assert_eq!(placed(&plain(&VERSES.map(|l| l.1)), &Sung::default()), None);
        assert_eq!(placed(&plain(&VERSES.map(|l| l.1)), &heard(1., &[])), None, "no room for so many letters");
    }

    #[test]
    fn other_alphabets_are_left_alone() {
        let song = heard(50., &VERSES);
        assert_eq!(placed(&plain(&["夜空に咲いた花のように", "君と見たあの夏の日を", "忘れないでいつまでも"]), &song), None);
        // One such line between others keeps the time its source gives it, with nothing claimed about its words.
        let mut lines = VERSES.to_vec();
        lines[3].1 = "아침이 나를 찾아왔을 때";
        let found = placed(&timed(&lines, 0.), &song).unwrap();
        assert_eq!((found.lines[3].start_ms, found.lines[3].words.len()), (30_000, 0));
        assert!((found.lines[4].words[0].start_ms - 34_000).abs() <= 12);
    }

    #[test]
    fn a_verse_left_out_does_not_pull_the_others_over() {
        let text = [VERSES[0], VERSES[1], VERSES[4], VERSES[5]];
        assert!(off(&placed(&plain(&text.map(|l| l.1)), &heard(50., &VERSES)).unwrap(), &text) <= 12);
    }

    #[test]
    fn offsets_count_as_kotlin_does() {
        let lines = [(5., "🎵 où êtes-vous partis ce soir"), (12., "j'ai cherché dans toutes les rues"), (20., "sous la pluie qui tombe encore")];
        let found = placed(&plain(&lines.map(|l| l.1)), &heard(30., &lines)).unwrap();
        let at: Vec<_> = found.lines[0].words.iter().map(|w| (w.start, w.end)).collect();
        assert_eq!(at, [(0, 2), (3, 5), (6, 15), (16, 22), (23, 25), (26, 30)]);
    }
}
