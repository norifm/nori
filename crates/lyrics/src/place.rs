//! Every word of a song's lyrics put where it is sung, by the letters heard in the song (`nori_player::automix::sung`).
//! Lines timed by their source keep their words near them; plain text is timed from nothing. Words that are not sung in
//! the song, and those in another alphabet, are left as they were.
//!
//! The words are one chain of letters that follow each other with any silence between them, and the best way through the
//! song for the whole chain is found (Viterbi). The steps back are kept for one stretch of the song at a time and the
//! rest is worked out again, so a long song takes little memory.

use nori_model::letters::fold;
use nori_model::{LyricLine, LyricWord, Lyrics, LyricsTiming};
use nori_player::automix::sung::{Sung, KINDS, RATE};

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
/// How much better the words must fit the song in their own order, per square root of the letter count.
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

    /// Compare with the lines in reverse order. Swapping halves leaves two copies of a chorus in place.
    fn reversed(&self) -> Self {
        let mut end = self.codes.len();
        let mut codes = Vec::with_capacity(end);
        let mut lines = Vec::with_capacity(end + 1);
        for start in (0..end).rev().filter(|&i| self.lines[i]) {
            codes.extend_from_slice(&self.codes[start..end]);
            lines.extend_from_slice(&self.lines[start..end]);
            end = start;
        }
        lines.push(true);
        // A single line, a repeated line or a palindrome needs a different order within each line.
        if codes == self.codes && lines == self.lines {
            for line in self.words.chunk_by(|a, b| a.line == b.line) {
                for [first, second] in line.as_chunks::<2>().0 {
                    let end = second.at + second.len;
                    codes[first.at..end].rotate_left(first.len);
                }
            }
        }
        Self { words: Vec::new(), codes, lines, windows: None }
    }

    /// Keeps each line's words near the time its source gives it, in a song of `frames`.
    fn near(&self, lyrics: &Lyrics, frames: usize) -> Self {
        let second = |ms: i64| ms as f64 / 1000.;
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
    /// On the letter before each of those, so none at first.
    on: Vec<f32>,
    /// The letters that can be in the coming frame.
    low: usize,
    high: usize,
}

impl Scores {
    fn end(&self) -> f32 {
        most(self.wait[self.wait.len() - 1], self.on[self.on.len() - 1])
    }
}

/// How a letter was reached: from the silence before it, or straight from the letter before it. Else it goes on.
const WAITED: u8 = 1;
const FOLLOWED: u8 = 2;
/// The silence before a letter began with this frame.
const FELL: u8 = 4;

/// `f32::max` also minds what is no number, which none is here, and is slower for it.
fn most(a: f32, b: f32) -> f32 {
    if a > b { a } else { b }
}

/// What each letter costs in a frame, apart from the letters: factors and terms instead of choices, for the compiler to work
/// on several letters at once.
struct Costs {
    /// 1 where a word starts, and so a syllable.
    starts: Vec<f32>,
    /// Not finite where the letter before is the same, which only a silence tells apart.
    again: Vec<f32>,
    /// 1 where singing may be passed over.
    passes: Vec<f32>,
}

struct Search<'a> {
    chain: &'a Chain,
    costs: Costs,
    sung: &'a Sung,
    /// How much a syllable's start helps in each frame.
    starts: &'a [f32],
}

impl<'a> Search<'a> {
    fn new(chain: &'a Chain, sung: &'a Sung, starts: &'a [f32]) -> Self {
        let codes = &chain.codes;
        let one = |is: bool| if is { 1. } else { 0. };
        let costs = Costs {
            starts: codes.iter().map(|&c| one(c == SPACE)).collect(),
            again: (0..codes.len()).map(|k| if k > 0 && codes[k] == codes[k - 1] { f32::NEG_INFINITY } else { 0. }).collect(),
            passes: chain.lines.iter().map(|&l| one(l)).collect(),
        };
        Self { chain, costs, sung, starts }
    }

    /// Two of them, for one frame to be worked out from the other.
    fn begin(&self) -> [Scores; 2] {
        let nowhere = vec![f32::NEG_INFINITY; self.chain.codes.len() + 1];
        let none = Scores { wait: nowhere.clone(), on: nowhere, low: 0, high: 0 };
        let mut first = none.clone();
        first.wait[0] = 0.;
        [first, none]
    }

    /// The frame `t` on from the first scores, which are the new ones then. Tells `back` how each letter was reached.
    fn step(&self, t: usize, scores: &mut [Scores; 2], end: usize, left: usize, back: Option<&mut [u8]>) {
        let codes = &self.chain.codes;
        let mut row = [0.; 32];
        row[..KINDS].copy_from_slice(&self.sung.letters[t]);
        let (blank, help) = (row[BLANK], self.starts[t]);
        let passed = blank.max(-OTHER) - blank;
        let [s, new] = scores;
        // Each frame can advance by at most one letter. Keep only the scores that
        // can still reach the known end of this stretch in the frames left.
        let offset = end.saturating_sub(left);
        let limit = end.min(t + 1);
        let (mut low, mut high) = (offset, limit);
        if let Some(windows) = &self.chain.windows {
            high = s.high.min(limit);
            while high < limit && windows[high].0 as usize <= t {
                high += 1;
            }
            low = low.min(high).max(s.low);
            while low < high && windows[low].1 as usize <= t {
                low += 1;
            }
        }
        let n = high - low;
        new.wait[high] = most(s.wait[high], s.on[high]) + blank + self.costs.passes[high] * passed;
        // Slices of one length, which spares looking for the shortest at every letter.
        let codes = &codes[low..high];
        let (wait, last, on) = (&s.wait[low..high], &s.on[low..high], &s.on[low + 1..][..n]);
        let (starts, again, passes) = (&self.costs.starts[low..high], &self.costs.again[low..high], &self.costs.passes[low..high]);
        let (silent, made) = (&mut new.wait[low..high], &mut new.on[low + 1..][..n]);
        for k in 0..n {
            silent[k] = most(wait[k], last[k]) + blank + passes[k] * passed;
            // A syllable only starts once.
            made[k] = row[usize::from(codes[k]) % 32] + most(on[k], most(wait[k], last[k] + again[k]) + starts[k] * help);
        }
        if let Some(back) = back {
            let to = &mut back[low - offset..high - offset];
            for k in 0..n {
                let follows = last[k] + again[k];
                let enters = most(wait[k], follows) + starts[k] * help > on[k];
                let how = if wait[k] >= follows { WAITED } else { FOLLOWED };
                to[k] = if enters { how } else { 0 } | if last[k] > wait[k] { FELL } else { 0 };
            }
            back[high - offset] = if s.on[high] > s.wait[high] { FELL } else { 0 };
        }
        // Behind their time, also from the frame before this one.
        new.wait[new.low..low].fill(f32::NEG_INFINITY);
        new.on[new.low + 1..=low].fill(f32::NEG_INFINITY);
        (new.low, new.high) = (low, high);
        scores.swap(0, 1);
    }

    /// How well the chain fits the song at best; not finite when it does not fit in.
    fn total(&self) -> f32 {
        let (letters, frames) = (self.chain.codes.len(), self.sung.letters.len());
        if letters > frames {
            return f32::NEG_INFINITY;
        }
        let mut s = self.begin();
        (0..frames).for_each(|t| self.step(t, &mut s, letters, frames - t, None));
        s[0].end()
    }

    /// How well it fits, with the first frame of every letter and the one behind its last.
    fn run(&self) -> Option<(f32, Vec<(u32, u32)>)> {
        let (letters, frames) = (self.chain.codes.len(), self.sung.letters.len());
        if letters > frames {
            return None;
        }
        // A stretch needs at most one letter per frame on the way back. Balance
        // its triangle of steps against eight bytes per letter per saved score.
        let saved = 8. * frames as f64;
        let stretch = (saved * letters as f64).cbrt().max(saved.sqrt()) as usize + 1;
        let mut s = self.begin();
        let mut kept = Vec::with_capacity(frames / stretch + 1);
        for t in 0..frames {
            if t % stretch == 0 {
                // A line's time window can rule out most of the text.
                let (low, high) = (s[0].low, s[0].high);
                kept.push((low, s[0].wait[low..=high].to_vec(), s[0].on[low..=high].to_vec()));
            }
            self.step(t, &mut s, letters, frames - t, None);
        }
        let total = s[0].end();
        if !total.is_finite() {
            return None;
        }
        let mut waits = s[0].wait[letters] >= s[0].on[letters];
        let mut k = if waits { letters } else { letters - 1 };
        let mut found = vec![(0, frames as u32); letters];
        // Rows get narrower toward the end. Store them in reverse frame order.
        let mut rows = vec![0; stretch + 1];
        for left in 1..=stretch {
            rows[left] = rows[left - 1] + left.min(letters) + 1;
        }
        let mut back = vec![0u8; rows[stretch]];
        for (part, (low, wait, on)) in kept.into_iter().enumerate().rev() {
            let from = part * stretch;
            let to = (from + stretch).min(frames);
            for row in &mut s {
                row.wait.fill(f32::NEG_INFINITY);
                row.on.fill(f32::NEG_INFINITY);
                (row.low, row.high) = (0, 0);
            }
            let high = low + wait.len() - 1;
            (s[0].low, s[0].high) = (low, high);
            s[0].wait[low..=high].copy_from_slice(&wait);
            s[0].on[low..=high].copy_from_slice(&on);
            // k is the next letter while waiting and the current one while singing.
            let end = if waits { k } else { k + 1 };
            for t in from..to {
                let left = to - t;
                self.step(t, &mut s, end, left, Some(&mut back[rows[left - 1]..rows[left]]));
            }
            for t in (from..to).rev() {
                let left = to - t;
                let how = back[rows[left - 1] + k - end.saturating_sub(left)];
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

/// Whether the model knows enough of the text to place it or check existing words.
pub fn can_place(lyrics: &Lyrics) -> bool {
    let Some(chain) = Chain::of(lyrics) else { return false };
    !lyrics.word_timed || chain.words.chunk_by(|a, b| a.line == b.line).any(|words| checkable(&lyrics.lines[words[0].line], words))
}

fn checkable(line: &LyricLine, words: &[Word]) -> bool {
    if words.len() < 3 || words.len() != line.words.len() || line.background || !line.backing.is_empty() || line.voice != 0 {
        return false;
    }
    words.iter().zip(&line.words).all(|(w, t)| {
        t.start == utf16_at(&line.text, w.from) && t.end == utf16_at(&line.text, w.to) && t.start_ms >= 0 && t.end_ms > t.start_ms
    }) && line.words.windows(2).all(|w| w[0].end_ms <= w[1].start_ms)
}

/// `lyrics` with their times on the song's own clock, as [`placed`] takes them; without times that do not fit it.
pub fn on_time(lyrics: &Lyrics) -> Lyrics {
    // Keep supplied words on their original clock. A whole-song shift belongs to the separate
    // vocal check or the listener, and is never baked into the cached corrections.
    if lyrics.word_timed {
        return Lyrics { timing: LyricsTiming::NotChecked, ..lyrics.clone() };
    }
    let offset = lyrics.timing.offset_ms();
    let mut out = Lyrics { synced: lyrics.synced && lyrics.timing != LyricsTiming::DoesNotFit, timing: LyricsTiming::NotChecked, ..lyrics.clone() };
    for line in &mut out.lines {
        line.start_ms -= offset;
        line.end_ms -= offset;
        // Those of lyrics that are to be placed are guesses.
        line.words.clear();
        line.backing_words.clear();
    }
    out
}

/// `lyrics` ([`on_time`]) with each word where it is `sung`; None when they are not the song's, or when it cannot be told.
pub fn placed(lyrics: &Lyrics, sung: &Sung) -> Option<Lyrics> {
    let chain = Chain::of(lyrics)?;
    let starts = starts(sung);
    if lyrics.word_timed {
        // Never move a chorus to a different repetition to improve a word.
        let near = chain.near(lyrics, sung.letters.len());
        let (_, found) = Search::new(&near, sung, &starts).run()?;
        return corrected(lyrics, sung, &near, &places(&near, sung, &found));
    }
    let letters = (chain.codes.len() - chain.words.len()) as f32;
    let anywhere = Search::new(&chain, sung, &starts);
    // Without times the words are sought anywhere, and with them only when they do not fit there.
    let mut found = if lyrics.synced { None } else { Some(anywhere.run()?) };
    let free = found.as_ref().map_or_else(|| anywhere.total(), |f| f.0);
    let other = Search::new(&chain.reversed(), sung, &starts).total();
    // Neither is finite when there is no room for so many letters.
    if !free.is_finite() || free - other < FITS * letters.sqrt() {
        return None;
    }
    if lyrics.synced {
        let near = chain.near(lyrics, sung.letters.len());
        if let Some((total, found)) = Search::new(&near, sung, &starts).run() {
            if free - total < NEAR * letters {
                return Some(put(lyrics, &near, &places(&near, sung, &found)));
            }
        }
        found = anywhere.run();
    }
    Some(put(lyrics, &chain, &places(&chain, sung, &found?.1)))
}

fn ms(frame: u32) -> i64 {
    (frame as f64 * 1000. / RATE).round() as i64
}

/// A new start needs a clear word boundary and syllable onset. Even a strong one is ambiguous
/// if the source has a comparable boundary anywhere within a tenth of a second of its mark.
fn clearer(sung: &Sung, place: &Place, old: i64) -> bool {
    // A larger jump can land on another word or phrase. Leave it to the whole-song check.
    if !(250..=600).contains(&old.abs_diff(ms(place.from))) {
        return false;
    }
    let frame = place.from as usize;
    let boundary = sung.letters[frame][SPACE as usize];
    let near = (0.1 * RATE).round() as usize;
    let before = (old as f64 * RATE / 1000.).round() as usize;
    let old_peak = sung.letters[before.saturating_sub(near).min(sung.letters.len())..(before + near + 1).min(sung.letters.len())]
        .iter().map(|row| row[SPACE as usize]).fold(f32::NEG_INFINITY, f32::max);
    // At least even odds of a boundary, and ten times as likely as at the old time.
    boundary >= -std::f32::consts::LN_2 && boundary - old_peak >= std::f32::consts::LN_10
        && sung.events.iter().skip((frame / 2).saturating_sub(2)).take(5).any(|e| e[0] > 0. && e[1] > 1.)
}

/// Keep the source's segmentation, ends, and voices. Change isolated starts only on lines
/// where at least two thirds of the marks already agree with the recording.
fn corrected(lyrics: &Lyrics, sung: &Sung, chain: &Chain, places: &[Place]) -> Option<Lyrics> {
    let mut out = None;
    let mut at = 0;
    for (i, line) in lyrics.lines.iter().enumerate() {
        let n = chain.words[at..].iter().take_while(|w| w.line == i).count();
        let words = &chain.words[at..at + n];
        let found = &places[at..at + n];
        at += n;
        if !checkable(line, words) {
            continue;
        }
        let agrees = |k: usize| line.words[k].start_ms.abs_diff(ms(found[k].from)) <= 100;
        if (0..n).filter(|&k| agrees(k)).count() * 3 < n * 2 {
            continue;
        }
        for (k, p) in found.iter().enumerate() {
            let w = &line.words[k];
            let start = ms(p.from);
            if (k > 0 && !agrees(k - 1)) || (k + 1 < n && !agrees(k + 1))
                || start >= w.end_ms || p.heard < -2. * (words[k].len - 1) as f32 || !clearer(sung, p, w.start_ms) {
                continue;
            }
            if k == 0 {
                if line.start_ms != w.start_ms || (i > 0 && lyrics.lines[i - 1].end_ms > start) {
                    continue;
                }
            } else {
                let prev = &line.words[k - 1];
                if start <= prev.start_ms || (prev.end_ms != w.start_ms && prev.end_ms > start) {
                    continue;
                }
            }
            let changed = &mut out.get_or_insert_with(|| lyrics.clone()).lines[i];
            if k == 0 {
                changed.start_ms = start;
            } else if changed.words[k - 1].end_ms == w.start_ms {
                changed.words[k - 1].end_ms = start;
            }
            changed.words[k].start_ms = start;
        }
    }
    out
}

fn put(lyrics: &Lyrics, chain: &Chain, places: &[Place]) -> Lyrics {
    let near = chain.windows.is_some();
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
            lines.push(line.clone());
        }
    }
    lines.sort_by_key(|l| l.start_ms);
    Lyrics { synced: true, word_timed: true, lines, timing: LyricsTiming::Automatic { ms: 0 } }
}

#[cfg(test)]
mod tests {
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
    fn a_letter_in_every_frame_crosses_checkpoints_without_a_blank() {
        let codes: Vec<_> = (0..257).map(|i| 2 + (i % 2) as u8).collect();
        let chain = Chain { lines: vec![false; codes.len() + 1], codes, ..Chain::default() };
        let mut sung = Sung { letters: vec![[-2.; KINDS]; chain.codes.len()], events: vec![] };
        let help = starts(&sung);
        let search = Search::new(&chain, &sung, &help);
        let (score, path) = search.run().unwrap();
        // The only path takes all 257 frames at -2 each.
        assert_eq!((score, search.total()), (-514., -514.));
        assert_eq!(path.len(), 257);
        assert!(path.iter().enumerate().all(|(i, &span)| span == (i as u32, i as u32 + 1)));

        sung.letters.pop();
        let short = Search::new(&chain, &sung, &help);
        assert_eq!(short.total(), f32::NEG_INFINITY);
        assert!(short.run().is_none());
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
        let found = placed(&on_time(&lyrics), &song).unwrap();
        assert!(off(&found, &VERSES) <= 12, "as far off as the check against the voice says");
        assert_eq!(found.timing.offset_ms(), 0);
    }

    #[test]
    fn only_clear_errors_in_supplied_word_starts_move() {
        let song = heard(50., &VERSES);
        let mut source = placed(&timed(&VERSES, 0.), &song).unwrap();
        source.timing = LyricsTiming::NotChecked;
        source.lines[0].translation = Some("translation".into());
        source.lines[0].words[3].start_ms += 75;
        source.lines[1].words[0].end_ms -= 35;
        let mut early = source.clone();
        let line = &mut early.lines[0];
        line.start_ms -= 600;
        line.words[0].start_ms = line.start_ms;
        let words = &mut early.lines[1].words;
        words[2].start_ms += 300;
        words[1].end_ms = words[2].start_ms;
        assert_eq!(placed(&on_time(&early), &song), Some(source.clone()));
        assert_eq!(placed(&on_time(&source), &song), None, "already accurate");
        let mut far = source.clone();
        far.lines[0].start_ms -= 850;
        far.lines[0].words[0].start_ms -= 850;
        assert_eq!(placed(&on_time(&far), &song), None, "outside the correction window");
        let mut uncertain = song.clone();
        uncertain.events.iter_mut().for_each(|e| e[1] = -5.);
        assert_eq!(placed(&on_time(&early), &uncertain), None, "no supporting syllables");
        let mut competing = song.clone();
        for (i, k) in [(0, 0), (1, 2)] {
            let frame = (early.lines[i].words[k].start_ms as f64 * RATE / 1000.).round() as usize;
            competing.letters[frame][SPACE as usize] = -0.5;
        }
        assert_eq!(placed(&on_time(&early), &competing), None, "both starts are plausible");
        early.lines[0].background = true;
        early.lines[1].words[2].start += 1;
        assert_eq!(placed(&on_time(&early), &song), None, "backing or different word boundaries");
        early.lines.iter_mut().for_each(|l| l.voice = 1);
        assert!(!can_place(&early), "no eligible lines, no analysis");
    }

    #[test]
    fn times_of_another_version_are_put_right() {
        let song = heard(50., &VERSES);
        assert!(off(&placed(&timed(&VERSES, 8.), &song).unwrap(), &VERSES) <= 12);
        let lyrics = Lyrics { timing: LyricsTiming::DoesNotFit, ..timed(&VERSES, 3.) };
        assert!(off(&placed(&lyrics, &song).unwrap(), &VERSES) <= 12);
    }

    #[test]
    fn both_copies_of_a_chorus_are_timed() {
        let mut lines = VERSES;
        for i in 0..3 {
            lines[i + 3].1 = lines[i].1;
        }
        for repeated in [lines, VERSES.map(|(at, _)| (at, VERSES[0].1))] {
            let lyrics = plain(&repeated.map(|l| l.1));
            let found = placed(&lyrics, &heard(50., &repeated)).unwrap();
            assert!(off(&found, &repeated) <= 12);
        }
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
        let mut lines = VERSES;
        lines[3].1 = "아침이 나를 찾아왔을 때";
        let guessed = crate::lyrics::from_lrc(&lines.map(|(at, text)| format!("[00:{at:05.2}]{text}")).join("\n"));
        assert_eq!(guessed.lines[3].words.len(), 4);
        let found = placed(&on_time(&guessed), &song).unwrap();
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
