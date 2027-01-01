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
    /// Radius of the silent interval to check, in event frames.
    pause: Option<usize>,
    costs: Costs,
    sung: &'a Sung,
    /// How much a syllable's start helps in each frame.
    starts: &'a [f32],
    /// First separator index and supplied start frame for each timed line.
    cues: Vec<(usize, u32)>,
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
        Self { chain, costs, sung, starts, pause: None, cues: Vec::new() }
    }

    fn with_repeated_ending(mut self, repeated: bool) -> Self {
        // A final refrain can stretch far beyond its earlier performances.
        // Forgive less of the skipped singing after its last word.
        if repeated {
            self.costs.passes[self.chain.codes.len()] = 0.75;
        }
        self
    }

    fn with_cues(mut self, lyrics: &Lyrics) -> Self {
        for line in self.chain.words.chunk_by(|a, b| a.line == b.line) {
            // A short interjection is too easy to force onto an unrelated attack.
            if line.len() >= 3 {
                let ms = lyrics.lines[line[0].line].start_ms;
                self.cues.push((line[0].at, (ms as f64 * RATE / 1000.) as u32));
            }
        }
        self
    }

    /// The cue breaks close ties, fading out over about a quarter second.
    fn cue(at: u32, t: u32) -> f32 {
        3. * (1. - (at.abs_diff(t) as f32 / 24.).min(1.))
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
    fn step(&self, t: usize, scores: &mut [Scores; 2], end: usize, left: usize, mut back: Option<&mut [u8]>) {
        let codes = &self.chain.codes;
        let mut row = [0.; 32];
        row[..KINDS].copy_from_slice(&self.sung.letters[t]);
        let (blank, help) = (row[BLANK], self.starts[t]);
        // A long instrumental break is much likelier between lines than
        // inside a word. Avoid pulling an isolated word across the break.
        let quiet = self.pause.and_then(|radius| self.sung.events.get((t / 2).saturating_sub(radius)..t / 2 + radius + 1))
            .is_some_and(|events| events.iter().all(|e| e[0] < 0. && e[1] < 0.));
        let passed = blank.max(-OTHER) - blank + if quiet { 0.05 } else { 0. };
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
        if let Some(back) = back.as_deref_mut() {
            let to = &mut back[low - offset..high - offset];
            for k in 0..n {
                let follows = last[k] + again[k];
                let enters = most(wait[k], follows) + starts[k] * help > on[k];
                let how = if wait[k] >= follows { WAITED } else { FOLLOWED };
                to[k] = if enters { how } else { 0 } | if last[k] > wait[k] { FELL } else { 0 };
            }
            back[high - offset] = if s.on[high] > s.wait[high] { FELL } else { 0 };
        }
        // Only line openings have cues. Keep the two dense loops above
        // vectorizable, especially for the unconstrained whole-song searches.
        if !self.cues.is_empty() {
            let first = self.cues.partition_point(|&(i, _)| i < low);
            for &(i, at) in &self.cues[first..] {
                if i >= high {
                    break;
                }
                let k = i - low;
                let follows = last[k] + again[k];
                let enter = most(wait[k], follows) + help + Self::cue(at, t as u32);
                if enter > on[k] {
                    made[k] = row[SPACE as usize] + enter;
                    if let Some(back) = back.as_deref_mut() {
                        back[i - offset] |= if wait[k] >= follows { WAITED } else { FOLLOWED };
                    }
                }
            }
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
#[derive(Clone)]
struct Place {
    from: u32,
    to: u32,
    heard: f32,
}

// The last recognized letter can precede the end of a held note by seconds.
fn voiced_end(sung: &Sung, after: u32, limit: u32) -> u32 {
    (after..limit).find(|&t| sung.events.get(t as usize / 2).is_none_or(|e| e[0] <= 0.)).unwrap_or(limit)
}

/// Where the words of `chain` are, whose letters were `found`.
fn places(chain: &Chain, sung: &Sung, found: &[(u32, u32)]) -> Vec<Place> {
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
        out[k].to = voiced_end(sung, out[k].to, next);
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

fn repeated_ending(lyrics: &Lyrics, chain: &Chain) -> bool {
    let Some(last) = chain.words.last() else { return false };
    let text = lyrics.lines[last.line].text.trim();
    chain.words.iter().rev().take_while(|w| w.line == last.line).take(3).count() == 3
        && lyrics.lines[..last.line].iter().any(|line| line.text.trim() == text)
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
    let pause = (!lyrics.synced).then_some(20);
    let ending = !lyrics.synced && repeated_ending(lyrics, &chain);
    let anywhere = Search { pause, ..Search::new(&chain, sung, &starts) }.with_repeated_ending(ending);
    // Without times the words are sought anywhere, and with them only when they do not fit there.
    let mut found = if lyrics.synced { None } else { Some(anywhere.run()?) };
    let free = found.as_ref().map_or_else(|| anywhere.total(), |f| f.0);
    let other = Search { pause, ..Search::new(&chain.reversed(), sung, &starts) }.with_repeated_ending(ending).total();
    // Neither is finite when there is no room for so many letters.
    if !free.is_finite() || free - other < FITS * letters.sqrt() {
        return None;
    }
    if lyrics.synced {
        let near = chain.near(lyrics, sung.letters.len());
        // Compare both paths without cue bonuses. Once the source times fit,
        // use them to break ties and avoid crossing two seconds of silence.
        let local = Search::new(&near, sung, &starts);
        if free - local.total() < NEAR * letters {
            let guided = Search { pause: Some((RATE / 2.).round() as usize), ..local }.with_cues(lyrics);
            if let Some((_, found)) = guided.run() {
                return Some(put(sung, lyrics, &near, &found));
            }
        }
        found = anywhere.run();
    }
    Some(put(sung, lyrics, &chain, &found?.1))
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

// Estimate a word from other copies without letting its own timing influence
// the shift. Each copy needs support from a majority of the remaining words.
fn repeated_start(raw: &[Place], places: &[Place], anchors: &[usize], j: usize, tolerance: u32, spread: u32) -> Option<u32> {
    let n = raw.len();
    debug_assert!((4..=32).contains(&n) && anchors.len() <= 16);
    let mut votes = [0u32; 16];
    let mut count = 0;
    for &k in anchors {
        let mut offsets = [0i64; 32];
        for m in 0..n {
            offsets[m] = i64::from(raw[m].from) - i64::from(places[k + m].from);
        }
        offsets.swap(j, n - 1);
        let others = &mut offsets[..n - 1];
        others.sort_unstable();
        let shift = others[others.len() / 2];
        if others.iter().filter(|v| v.abs_diff(shift) <= u64::from(tolerance)).count() * 2 >= n {
            votes[count] = (i64::from(places[k + j].from) + shift).clamp(0, i64::from(u32::MAX)) as u32;
            count += 1;
        }
    }
    if count < 2 {
        return None;
    }
    let times = &mut votes[..count];
    times.sort_unstable();
    let t = times[count / 2];
    (times.iter().filter(|v| v.abs_diff(t) <= spread).count() * 2 > count).then_some(t)
}

/// A repeated line supplies relative word spacing. For borderline lines between
/// reliable neighbors we can also check individual words. Never reuse a repair as evidence.
fn recover(lyrics: &Lyrics, chain: &Chain, places: &[Place], sung: &Sung, least: f32) -> Repairs {
    let mut repairs = Repairs::new();
    let mut previous_end = 0;
    let mut groups = std::collections::HashMap::<&str, Vec<usize>>::new();
    let mut ranges = Vec::new();
    let mut at = 0;
    for words in chain.words.chunk_by(|a, b| a.line == b.line) {
        let end = at + words.len();
        let text = lyrics.lines[words[0].line].text.trim();
        let group = groups.entry(text).or_default();
        let known = evidence(words, &places[at..end]) >= least;
        if known && group.len() < 17 {
            group.push(at);
        }
        ranges.push((text, at, end, known));
        at = end;
    }
    let frames = |ms: u32| (ms as f64 * RATE / 1000.).round() as u32;
    let weights: [f32; 9] = std::array::from_fn(|i| (-((i * i) as f32) / 32.).exp());
    let attack = |k: u32| {
        let onset = sung.events.get(k as usize / 2).map_or(0., |e| 1. / (1. + (-e[1]).exp()));
        onset.max(sung.letters[k as usize][SPACE as usize].exp())
    };
    for (i, &(text, a, b, known)) in ranges.iter().enumerate() {
        let n = b - a;
        // A short line has too few letters to average out a weak consonant.
        // Accept a borderline path only between reliable lines, with voice,
        // a separator and an onset at every proposed word.
        if n <= 2 && !groups[text].is_empty() && !known && i > 0 && ranges[i - 1].3 && ranges.get(i + 1).is_some_and(|r| r.3) {
            let raw = &places[a..b];
            if evidence(&chain.words[a..b], raw) >= least - 0.25
                && raw.iter().all(|p| {
                    let t = p.from as usize;
                    sung.letters[t][SPACE as usize] >= -1.5
                        && sung.events.get(t / 2).is_some_and(|e| e[0] > 0.)
                        && ((t / 2).saturating_sub(2)..=t / 2 + 2)
                            .any(|k| sung.events.get(k).is_some_and(|e| e[1] > 1.))
                })
            {
                repairs.insert(a, raw.to_vec());
            }
        }
        // A two-word refrain cannot establish an origin by majority vote.
        // Keep both starts only if two independent copies agree on spacing
        // and both local separators coincide with a vocal attack.
        if n == 2 && !known && i > 0 && i + 1 < ranges.len() {
            let pair = &places[a..b];
            let interval = pair[1].from - pair[0].from;
            let agrees = |&&k: &&usize| {
                let j = ranges.partition_point(|r| r.1 < k);
                let context = (j > 0 && ranges[j - 1].0 == ranges[i - 1].0)
                    || (j + 1 < ranges.len() && ranges[j + 1].0 == ranges[i + 1].0);
                context && (places[k + 1].from - places[k].from).abs_diff(interval) <= frames(120)
            };
            if interval >= frames(100)
                && groups[text].iter().filter(agrees).take(2).count() == 2
                && pair.iter().all(|p| {
                    let t = p.from as usize;
                    sung.letters[t][SPACE as usize] >= -2.
                        && ((t / 2).saturating_sub(2)..=t / 2 + 2)
                            .any(|k| sung.events.get(k).is_some_and(|e| e[1] > 0.))
                })
            {
                repairs.insert(a, pair.to_vec());
            }
        }
        if n < 3 {
            continue;
        }
        let raw = &places[a..b];
        let copies = &groups[text];
        // A strong beat can also fit invented text. Require the letters of at
        // least half the words and keep the original path, including its gaps.
        if !known && copies.is_empty() && i > 0 && ranges[i - 1].3 && ranges.get(i + 1).is_some_and(|r| r.3) {
            let words = &chain.words[a..b];
            if evidence(words, raw) >= least - 0.2
                && raw.iter().zip(words).filter(|(p, w)| p.heard >= least * (w.len - 1) as f32).count() * 2 >= n
                && raw.windows(2).all(|p| (120..=1300).contains(&(ms(p[1].from) - ms(p[0].from))))
            {
                let hits = raw.iter().map(|p| {
                    let t = p.from;
                    (t.saturating_sub(8)..=(t + 8).min(sung.letters.len() as u32 - 1))
                        .map(|k| weights[t.abs_diff(k) as usize] * attack(k))
                        .fold(0., f32::max)
                });
                if hits.clone().all(|v| v >= 0.4) && hits.sum::<f32>() >= 0.8 * n as f32 {
                    repairs.insert(a, raw.to_vec());
                }
            }
            continue;
        }
        // Bound work on repeated chants. Use only independently placed copies.
        let anchors: Vec<_> = copies.iter().copied().filter(|&k| k != a).take(16).collect();
        // A single trusted copy can establish the rhythm when the next
        // line independently identifies both performances of the chorus.
        if !lyrics.synced && !known && (4..=16).contains(&n) && anchors.len() == 1 && i > 0 && ranges[i - 1].3 {
            let words = &chain.words[a..b];
            if supported_line(sung, words, raw, evidence(words, raw), least) {
                continue;
            }
            let k = anchors[0];
            let j = ranges.partition_point(|r| r.1 < k);
            if let (Some(next), Some(other)) = (ranges.get(i + 1), ranges.get(j + 1)) {
                if next.3 && other.3 && next.0 == other.0 && next.0 != text
                    && next.2 - next.1 >= 5 && other.2 - other.1 >= 5
                {
                    let lower = previous_end.max(places[a - 1].to);
                    if let Some(fixed) = refrain::restore(sung, &places[a..b + 5], &places[k..k + n + 5], lower) {
                        previous_end = fixed[n - 1].to;
                        repairs.insert(a, fixed);
                    }
                }
            }
        }
        if anchors.len() < 2 {
            continue;
        }
        // A run of words can slip together. Align each other performance by
        // the majority of its starts, so a misplaced first word need not set
        // the clock. Bound the scratch space even for unbroken transcripts.
        if known && !lyrics.synced && (4..=32).contains(&n) {
            let mut starts = [0u32; 32];
            let support = |t: u32| {
                (t.saturating_sub(8)..=(t + 8).min(sung.letters.len() as u32 - 1))
                    .map(|k| weights[t.abs_diff(k) as usize] * attack(k))
                    .fold(0., f32::max)
            };
            for j in 0..n {
                starts[j] = raw[j].from;
                let Some(t) = repeated_start(raw, places, &anchors, j, frames(100), frames(120)) else { continue };
                if t.abs_diff(raw[j].from) < frames(300) || t >= sung.letters.len() as u32 {
                    continue;
                }
                let strength = support(t);
                if strength >= 0.6 && strength + 0.1 >= support(raw[j].from) {
                    starts[j] = t;
                }
            }
            let end = places.get(b).map_or(sung.letters.len() as u32, |p| p.from);
            if starts[0] >= previous_end.max(if a == 0 { 0 } else { places[a - 1].to })
                && starts[n - 1] + frames(60) <= end
                && starts[..n].windows(2).all(|p| p[0] + frames(60) <= p[1])
                && (0..n).any(|j| starts[j] != raw[j].from)
            {
                let mut fixed = raw.to_vec();
                for j in 0..n {
                    let next = if j + 1 == n { end } else { starts[j + 1] };
                    fixed[j].from = starts[j];
                    let expected = starts[j] + (raw[j].to - raw[j].from);
                    fixed[j].to = voiced_end(sung, expected.min(next), next);
                }
                previous_end = fixed[n - 1].to;
                repairs.insert(a, fixed);
                continue;
            }
        }
        let median = |f: &dyn Fn(usize) -> u32| {
            let mut values = [0; 16];
            for (v, &k) in values.iter_mut().zip(&anchors) {
                *v = f(k);
            }
            let m = anchors.len();
            values[..m].sort_unstable();
            values[(m - 1) / 2].midpoint(values[m / 2])
        };
        let offset = |k: usize, j: usize| places[k + j].from - places[k].from;
        let shape: Vec<_> = (0..n).map(|j| median(&|k| offset(k, j))).collect();
        if shape.windows(2).any(|p| !(frames(70)..=frames(1600)).contains(&(p[1] - p[0]))) {
            continue;
        }
        let first = raw[0].from;
        let end = places.get(b).map_or(sung.letters.len() as u32, |p| p.from);
        let low = first.saturating_sub(frames(1200)).max(previous_end).max(if a == 0 { 0 } else { places[a - 1].to });
        let high = (first + frames(1200)).min(end.saturating_sub(shape[n - 1] + frames(60)));
        if high < low || end < shape[n - 1] + frames(60) {
            continue;
        }
        if known && (0..n).all(|j| offset(a, j).abs_diff(shape[j]) <= frames(180)) {
            continue;
        }
        // Adjacent candidates share nearly all of their attack window.
        let left = low.saturating_sub(8);
        let right = (high + shape[n - 1] + 8).min(sung.letters.len() as u32 - 1);
        let attacks: Vec<_> = (left..=right).map(attack).collect();
        let support: Vec<_> = (low..=high + shape[n - 1]).map(|t| {
            (t.saturating_sub(8)..=(t + 8).min(right))
                .map(|k| weights[t.abs_diff(k) as usize] * attacks[(k - left) as usize])
                .fold(0., f32::max)
        }).collect();
        let mut best = 0.;
        let mut origin = low;
        for t in low..=high {
            let score = shape.iter().map(|d| support[(t + d - low) as usize]).sum::<f32>();
            if score > best {
                best = score;
                origin = t;
            }
        }
        if best < 0.55 * n as f32 {
            continue;
        }
        let delta = |j: usize| (origin + shape[j]).abs_diff(raw[j].from);
        let mut starts: Vec<_> = shape.iter().map(|d| origin + d).collect();
        if known {
            if (0..n).filter(|&j| delta(j) < frames(120)).count() <= n / 2 {
                continue;
            }
            if (0..n).any(|j| delta(j) > frames(500) && median(&|k| offset(k, j).abs_diff(shape[j])) > frames(150)) {
                continue;
            }
            for j in 0..n {
                if delta(j) <= frames(500) {
                    starts[j] = raw[j].from;
                }
            }
            if starts.iter().zip(raw).all(|(t, p)| *t == p.from) {
                continue;
            }
        } else {
            if (0..n).filter(|&j| delta(j) < frames(250)).count() * 2 < n {
                continue;
            }
            if raw.windows(2).all(|p| p[1].from - p[0].from >= frames(100)) && (0..n).all(|j| delta(j) < frames(300)) {
                for j in 0..n {
                    starts[j] = raw[j].from;
                }
            }
        }
        if starts.windows(2).any(|p| p[0] + frames(60) > p[1]) || starts[n - 1] + frames(50) > end {
            continue;
        }
        let mut fixed = Vec::with_capacity(n);
        for j in 0..n {
            let from = starts[j];
            let next = starts.get(j + 1).copied().unwrap_or(end);
            let to = if from == raw[j].from {
                raw[j].to.min(next)
            } else {
                // Earlier refrains give us the rhythm. The singer can hold
                // the same word for longer on this repetition.
                let estimate = from + median(&|k| places[k + j].to - places[k + j].from);
                voiced_end(sung, estimate.min(next), next)
            };
            fixed.push(Place { from, to, heard: raw[j].heard });
        }
        previous_end = fixed[n - 1].to;
        repairs.insert(a, fixed);
    }
    if !lyrics.synced {
        refrain::sections(chain, sung, &ranges, places, &groups, &mut repairs);
    }
    repairs
}

fn evidence(words: &[Word], places: &[Place]) -> f32 {
    let letters = words.iter().map(|w| w.len - 1).sum::<usize>();
    places.iter().map(|p| p.heard).sum::<f32>() / letters.max(1) as f32
}

mod acoustic;
mod cycles;
mod reflow;
mod returns;
mod refrain;
mod word_starts;
mod syllables;
use self::syllables::fragments;

/// A clear consonant can precede the decoded space. Only move the opening
/// when the listener also agrees with the words on both sides.
fn openings(sung: &Sung, lines: &mut [LyricLine]) {
    let attack = |start: i64| {
        let frame = (start as f64 * RATE / 1000.).round() as usize;
        if sung.letters.get(frame)?[SPACE as usize] < -std::f32::consts::LN_2 {
            return None;
        }
        let center = frame / 2;
        let window = sung.events.get(center.checked_sub(2)?..=center + 2)?;
        let peak = (0..5).rev().max_by(|&a, &b| window[a][1].total_cmp(&window[b][1]))? + center - 2;
        let [voice, onset] = sung.events[peak];
        (voice > 0. && onset > 1. && peak > 0 && peak + 1 < sung.events.len()).then_some(peak)
    };
    let mut previous = None;
    let mut pending: Option<(usize, usize, i64)> = None;
    for i in 0..lines.len() {
        if lines[i].words.is_empty() {
            previous = None;
            pending = None;
        }
        for j in 0..lines[i].words.len() {
            let word = &lines[i].words[j];
            // Adjacent fragments belong to one word.
            if j > 0 && lines[i].words[j - 1].end == word.start {
                continue;
            }
            let peak = attack(word.start_ms);
            let start = word.start_ms;
            let mut last = j;
            while last + 1 < lines[i].words.len() && lines[i].words[last].end == lines[i].words[last + 1].start {
                last += 1;
            }
            let end = lines[i].words[last].end_ms;
            if let (Some((line, index, at)), Some(_)) = (pending.take(), peak) {
                let line: &mut LyricLine = &mut lines[line];
                line.words[index].start_ms = at;
                if index == 0 {
                    line.start_ms = at;
                }
            }
            if let (Some(k), Some(bound)) = (peak, previous) {
                let at = ms(2 * k as u32);
                let events = &sung.events;
                if bound <= at && (20..=50).contains(&(start - at)) && events[k][1] > events[k - 1][1].max(events[k + 1][1]) {
                    pending = Some((i, j, at));
                }
            }
            previous = peak.map(|_| end);
        }
    }
}

// A weakly pronounced word can pull the whole line below the letter threshold.
// Keep the original path only when at least three other starts corroborate it.
fn supported_line(sung: &Sung, words: &[Word], places: &[Place], score: f32, least: f32) -> bool {
    places.len() >= 4
        && places.iter().zip(words).filter(|(p, w)| p.heard >= least * (w.len - 1) as f32).count() * 3 >= places.len() * 2
        && score >= least - 0.45
        && places.windows(2).all(|p| (100..=700).contains(&(ms(p[1].from) - ms(p[0].from))))
        && places.iter().filter(|p| {
            let t = p.from as usize;
            sung.letters[t][SPACE as usize] >= -1.5 && sung.events.get(t / 2).is_some_and(|e| e[0] > 0.)
        }).count() * 4 >= places.len() * 3
}

fn put(sung: &Sung, lyrics: &Lyrics, chain: &Chain, found: &[(u32, u32)]) -> Lyrics {
    let aligned = places(chain, sung, found);
    // Fix the acceptance threshold before improving any one passage. Raising
    // the average afterward can make other, unchanged lines disappear.
    let least = evidence(&chain.words, &aligned) - LINE_BELOW;
    if lyrics.synced {
        return render(sung, lyrics, chain, found, &aligned, least, None);
    }
    let mut path = found.to_vec();
    let wrapped = reflow::unstructured(chain);
    let located = if wrapped {
        reflow::refine(chain, sung, &aligned, &mut path);
        places(chain, sung, &path)
    } else {
        aligned
    };
    let mut moved = wrapped && (acoustic::refine(chain, sung, &mut path) || returns::refine(chain, sung, &located, &mut path));
    if wrapped {
        moved |= returns::bridge(chain, sung, &mut path);
    }
    if acoustic::cadence(chain, sung, &mut path) || moved {
        // Moving a repeated phrase doesn't supply evidence for the
        // unrelated words sharing its printed line. Keep their gate.
        let mut fixed = places(chain, sung, &path);
        for (now, before) in fixed.iter_mut().zip(&located) {
            now.heard = before.heard;
        }
        return render(sung, lyrics, chain, &path, &fixed, least, Some(&located));
    }
    render(sung, lyrics, chain, &path, &located, least, None)
}

type Repairs = std::collections::HashMap<usize, Vec<Place>>;

fn merge_repairs(chain: &Chain, original: &[Place], places: &[Place], repairs: &mut Repairs, mut baseline: Repairs) {
    let unchanged = |a: usize, n: usize| {
        let lo = a.saturating_sub(1);
        let hi = (a + n + 1).min(places.len());
        (lo..hi).all(|j| original[j].from == places[j].from && original[j].to == places[j].to)
    };
    repairs.retain(|&a, r| !unchanged(a, r.len()));
    // Each pass ordered its own repairs. A repair from the first pass can
    // still cross a new one on either side, even if its raw neighbors agree.
    let mut first = 0;
    let mut previous_end = 0;
    for words in chain.words.chunk_by(|a, b| a.line == b.line) {
        let end = first + words.len();
        if let Some(old) = baseline.remove(&first) {
            if unchanged(first, old.len())
                && previous_end <= old[0].from
                && repairs.get(&end).is_none_or(|next| old.last().unwrap().to <= next[0].from)
            {
                repairs.insert(first, old);
            }
        }
        previous_end = repairs.get(&first).and_then(|line| line.last()).unwrap_or(&places[end - 1]).to;
        first = end;
    }
}

fn render(
    sung: &Sung, lyrics: &Lyrics, chain: &Chain, found: &[(u32, u32)], places: &[Place], least: f32, previous: Option<&[Place]>,
) -> Lyrics {
    let near = chain.windows.is_some();
    let mut repairs = recover(lyrics, chain, places, sung, least);
    if let Some(original) = previous {
        // A newly inferred repetition must not become a timing reference
        // for an unrelated line. Preserve distant repairs.
        let baseline = recover(lyrics, chain, original, sung, least);
        merge_repairs(chain, original, places, &mut repairs, baseline);
    }
    // Keep the original line acceptance test. The repeated passage can
    // change the letter path of a word without making nearby text clearer.
    let revised = if lyrics.synced { None } else {
        cycles::refine(chain, sung, found, places, least, &mut repairs)
    };
    let found = revised.as_ref().map_or(found, |r| r.path.as_slice());
    let mut lines = Vec::with_capacity(lyrics.lines.len());
    let mut at = 0;
    for (i, line) in lyrics.lines.iter().enumerate() {
        let n = chain.words[at..].iter().take_while(|w| w.line == i).count();
        let (words, places) = (&chain.words[at..at + n], &places[at..at + n]);
        let repair = repairs.get(&at).filter(|fixed| {
            n > 0 && chain.windows.as_ref().is_none_or(|windows| {
                words.iter().zip(*fixed).all(|(w, p)| {
                    let (lo, hi) = windows[w.at];
                    let t = p.from as usize;
                    // A supplied cue and a familiar rhythm can both fit an
                    // absent refrain. Require a local separator for every word.
                    (lo..hi).contains(&p.from) && sung.letters[t.saturating_sub(6)..(t + 7).min(sung.letters.len())]
                        .iter().any(|row| row[SPACE as usize] >= LEAST.ln())
                })
            })
        });
        let places = repair.map_or(places, Vec::as_slice);
        at += n;
        // An absent short line can borrow the next line's opening because
        // their search windows overlap. Keep the supplied time in that case.
        let borrowed = near && (1..=2).contains(&n) && lyrics.lines.get(i + 1).is_some_and(|next| {
            let at = ms(places[0].from);
            next.start_ms > line.start_ms && at.saturating_sub(line.start_ms) > (AROUND * 1000.) as i64 && at >= next.start_ms
        });
        let clear = n > 0 && (repair.is_some() || {
            let score = evidence(words, places);
            score >= least || (!lyrics.synced && supported_line(sung, words, places, score, least))
        });
        let places = match (&revised, repair) {
            (Some(r), None) => &r.places[at - n..at],
            _ => places,
        };
        if n > 0 && !borrowed && (!near || clear) {
            let word = |(w, p): (&Word, &Place)| LyricWord { start_ms: ms(p.from), end_ms: ms(p.to), start: utf16_at(&line.text, w.from), end: utf16_at(&line.text, w.to) };
            let (start_ms, end_ms) = (ms(places[0].from), ms(places[n - 1].to));
            // Keep weak lines out of the evidence for other words until the final pass.
            let mut timed = Vec::new();
            if clear {
                for (w, p) in words.iter().zip(places) {
                    let text = &line.text[w.from..w.to];
                    let span = word((w, p));
                    if p.from == found[w.at].0 {
                        fragments(&mut timed, sung, text, &found[w.at + 1..w.at + w.len], span);
                    } else {
                        timed.push(span);
                    }
                }
            }
            let words = timed;
            lines.push(LyricLine { start_ms, end_ms, words, ..line.clone() });
        } else if near {
            // As its source times it.
            lines.push(line.clone());
        }
    }
    if !lyrics.synced {
        openings(sung, &mut lines);
        word_starts::place_all(chain, sung, found, &mut lines);
    }
    lines.sort_by_key(|l| l.start_ms);
    Lyrics { synced: true, word_timed: true, lines, timing: LyricsTiming::Automatic { ms: 0 } }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adjacent_repairs_from_different_passes_must_fit_together() {
        let lyrics = crate::formats::plain("winter sunshine returns\nmelting frozen rivers\nsparrows singing again");
        let chain = Chain::of(&lyrics).unwrap();
        let at = |from| Place { from, to: from + 5, heard: 0. };
        let original: Vec<_> = (1..=9).map(|i| at(i * 10)).collect();
        let mut places = original.clone();
        places[0] = at(12);
        // Both repairs fit the raw neighboring words, but the new third word
        // ends after the old repair for the fourth word would start.
        let mut current = Repairs::from([(0, vec![at(12), at(23), at(34)])]);
        let old = Repairs::from([(3, vec![at(36), at(50), at(60)]), (6, vec![at(71), at(82), at(92)])]);
        merge_repairs(&chain, &original, &places, &mut current, old);
        assert_eq!(current[&0][2].to, 39);
        assert!(!current.contains_key(&3));
        assert_eq!(current[&6][0].from, 71);
    }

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
        Sung { letters, events, ..Default::default() }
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

    #[test]
    fn a_slipped_phrase_uses_only_the_surrounding_chorus_for_its_clock() {
        let before = "keep every window open";
        let target = "watch the morning arrive";
        let after = "when the lights fade";
        let lines = [(1., before), (4., target), (7., after), (12., before), (15., target), (18., after)];
        let mut lyrics = plain(&lines.map(|l| l.1));
        let chain = Chain::of(&lyrics).unwrap();
        let mut listener = heard(22., &lines);
        let release = (6.7 * RATE / 2.) as usize;
        for event in &mut listener.events[(5.5 * RATE / 2.) as usize..release] {
            event[0] = 5.;
        }
        let mut places: Vec<_> = sung(&lines).iter().map(|(_, t)| {
            let from = (t * RATE).round() as u32;
            Place { from, to: from + 24, heard: 0. }
        }).collect();
        let expected = places[4].from;
        for (p, w) in places[4..8].iter_mut().zip(&chain.words[4..8]) {
            p.from -= 50;
            p.to -= 50;
            p.heard = -0.5 * (w.len - 1) as f32;
        }
        let fixed = recover(&lyrics, &chain, &places, &listener, -1.);
        assert!(fixed[&4][0].from.abs_diff(expected) <= 1);
        assert!(fixed[&4].windows(2).all(|p| p[0].to <= p[1].from));
        assert_eq!(fixed[&4][3].to, 2 * release as u32);
        lyrics.synced = true;
        assert!(!recover(&lyrics, &chain, &places, &listener, -1.).contains_key(&4));
        lyrics.synced = false;
        // A matching clock with silence at the destination is insufficient.
        let mut silent = listener;
        silent.letters[(expected - 20) as usize..(expected + 180) as usize].fill([-6.; KINDS]);
        assert!(!recover(&lyrics, &chain, &places, &silent, -1.).contains_key(&4));
        // The text on just one side cannot supply eight agreeing starts here.
        lyrics.lines[5].text = "a different last line".into();
        assert!(!recover(&lyrics, &chain, &places, &heard(22., &lines), -1.).contains_key(&4));
    }

    #[test]
    fn a_printed_line_can_straddle_a_long_instrumental_break() {
        let lines = [
            (1., "one long road past the bridge"),
            (5., "under a sky full of stars"),
            (9., "we left our coats by the"),
            (13., "door"),
            (57., "down to the river we"),
            (61., "the still water took our breath"),
            (65., "we walked along the river bend"),
            (69., "until we found our way back"),
        ];
        let words = sung(&lines);
        let wrapped: Vec<_> = words.chunks(6).map(|w| w.iter().map(|(text, _)| text.as_str()).collect::<Vec<_>>().join(" ")).collect();
        let lyrics = plain(&wrapped.iter().map(String::as_str).collect::<Vec<_>>());
        // A faint echo before the next phrase should not beat the clear original.
        let mut performance = lines.to_vec();
        performance.push((56., "door"));
        let mut listener = heard(75., &performance);
        for row in &mut listener.letters[(56. * RATE).round() as usize..(56.5 * RATE) as usize] {
            row[BLANK] = -0.05;
            for score in &mut row[1..] {
                *score = score.min(-2.);
            }
        }
        let result = placed(&lyrics, &listener).unwrap();
        let split = &result.lines[3].words;
        assert_eq!(split.len(), 6);
        assert!(split[0].start_ms.abs_diff(13_000) <= 12, "{split:?}");
        assert!(split[0].end_ms < 14_000);
        assert!(split[1].start_ms.abs_diff(57_000) <= 12);
    }

    #[test]
    fn fixed_width_wrapping_does_not_make_a_mid_line_pause_impossible() {
        let lines = [
            (1., "one long road past the bridge"),
            (5., "under a sky full of stars"),
            (9., "we left our coats by the door"),
            (13., "down to the river we went"),
            (17., "the still water took our breath"),
            (21., "we walked along the river bend"),
            (25., "until we found our way back home"),
        ];
        let original = plain(&lines.map(|l| l.1));
        assert!(!reflow::unstructured(&Chain::of(&original).unwrap()));
        let words = sung(&lines);
        let wrapped: Vec<_> = words.chunks(5).map(|w| w.iter().map(|(text, _)| text.as_str()).collect::<Vec<_>>().join(" ")).collect();
        let lyrics = plain(&wrapped.iter().map(String::as_str).collect::<Vec<_>>());
        assert!(reflow::unstructured(&Chain::of(&lyrics).unwrap()));
        let mut performance = lines.to_vec();
        performance.push((8., "hey after"));
        let result = placed(&lyrics, &heard(30., &performance)).unwrap();
        assert_eq!(result.lines.len(), wrapped.len());
        // The extra vocal falls inside the third printed line. The old
        // search withheld that entire line, including the first word after it.
        assert_eq!(result.lines[2].words.len(), 5);
        assert!(result.lines[2].words[2].start_ms.abs_diff(9_000) <= 12);
        for (i, line) in result.lines.iter().enumerate() {
            assert!(line.words[0].start_ms.abs_diff((words[i * 5].1 * 1000.) as i64) <= 12);
            assert!(line.words.windows(2).all(|pair| pair[0].end_ms <= pair[1].start_ms));
        }
    }

    #[test]
    fn one_copy_needs_matching_letters_and_an_independent_following_line() {
        let refrain = "come into the light";
        let after = "now we can begin again";
        let lines = [(1., "the opening"), (4., refrain), (7., after), (12., refrain), (15., after)];
        let mut lyrics = plain(&lines.map(|l| l.1));
        let chain = Chain::of(&lyrics).unwrap();
        let listener = heard(20., &lines);
        let mut places: Vec<_> = sung(&lines).iter().map(|(_, t)| {
            let from = (t * RATE).round() as u32;
            Place { from, to: from + 24, heard: 0. }
        }).collect();
        for p in &mut places[2..6] {
            p.heard = -100.;
        }
        let expected = places[3].from;
        places[3].from += 15;
        let repair = recover(&lyrics, &chain, &places, &listener, -1.);
        assert!(repair[&2][1].from.abs_diff(expected) <= 1);

        let mut wrong = lines;
        wrong[1].1 = "rain over my face";
        assert!(!recover(&lyrics, &chain, &places, &heard(20., &wrong), -1.).contains_key(&2));
        lyrics.synced = true;
        assert!(!recover(&lyrics, &chain, &places, &listener, -1.).contains_key(&2));
        lyrics.synced = false;
        places[6].heard = -100.;
        assert!(!recover(&lyrics, &chain, &places, &listener, -1.).contains_key(&2));
    }

    #[test]
    fn a_borderline_short_line_needs_another_copy_and_local_voice() {
        let lyrics = plain(&["night", "morning", "night", "another bright morning returns"]);
        let chain = Chain::of(&lyrics).unwrap();
        let mut listener = song(9., &[("night", 2.)]);
        let mut places: Vec<_> = (0..chain.words.len()).map(|i| {
            let from = (i as f64 * RATE).round() as u32;
            Place { from, to: from + 24, heard: if i == 2 { -6. } else { 0. } }
        }).collect();
        assert!(recover(&lyrics, &chain, &places, &listener, -1.).contains_key(&2));
        places[0].heard = -100.;
        assert!(!recover(&lyrics, &chain, &places, &listener, -1.).contains_key(&2));
        places[0].heard = 0.;
        listener.events[places[2].from as usize / 2][0] = -5.;
        assert!(!recover(&lyrics, &chain, &places, &listener, -1.).contains_key(&2));
    }

    #[test]
    fn short_refrains_need_context_two_copies_and_both_attacks() {
        let verse = "a brightly colored garden";
        let refrain = "early night";
        let mut lyrics = plain(&[verse, refrain, verse, refrain, verse, refrain, "take me home"]);
        let chain = Chain::of(&lyrics).unwrap();
        let mut listener = song(9., &[]);
        let mut places: Vec<_> = (0..chain.words.len()).map(|i| {
            let from = 20 + i as u32 * 24;
            Place { from, to: from + 14, heard: if (16..18).contains(&i) { -100. } else { 0. } }
        }).collect();
        for p in &places[16..18] {
            assert!(!recover(&lyrics, &chain, &places, &listener, -1.).contains_key(&16));
            listener.events[p.from as usize / 2][1] = 5.;
            listener.letters[p.from as usize][SPACE as usize] = -0.1;
        }
        assert!(recover(&lyrics, &chain, &places, &listener, -1.).contains_key(&16));
        places[4].heard = -100.;
        assert!(!recover(&lyrics, &chain, &places, &listener, -1.).contains_key(&16));
        places[4].heard = 0.;
        lyrics.lines[4].text = "a very different garden".into();
        let chain = Chain::of(&lyrics).unwrap();
        assert!(!recover(&lyrics, &chain, &places, &listener, -1.).contains_key(&16));
    }

    #[test]
    fn a_repeated_ending_needs_two_other_copies_and_local_attacks() {
        let lyrics = plain(&["another bright morning returns"; 3]);
        let chain = Chain::of(&lyrics).unwrap();
        let mut listener = song(6., &[]);
        let mut places: Vec<_> = (0..12).map(|i| {
            let from = 20 + i / 4 * 120 + i % 4 * 24;
            Place { from, to: from + 14, heard: if i < 8 { 0. } else { -100. } }
        }).collect();
        assert!(recover(&lyrics, &chain, &places, &listener, -1.).is_empty());
        for p in &places[8..] {
            listener.events[p.from as usize / 2][1] = 5.;
        }
        let fixed = recover(&lyrics, &chain, &places, &listener, -1.);
        assert_eq!(fixed[&8].iter().map(|p| p.from).collect::<Vec<_>>(), [260, 284, 308, 332]);
        places[4].heard = -100.;
        assert!(recover(&lyrics, &chain, &places, &listener, -1.).is_empty());
    }

    #[test]
    fn a_slipped_pair_needs_two_matching_repeats_and_local_attacks() {
        let lyrics = plain(&["one more day out in town"; 3]);
        let chain = Chain::of(&lyrics).unwrap();
        let mut listener = song(18., &[]);
        let mut places: Vec<_> = (0..18).map(|i| {
            let from = 20 + i * 60;
            Place { from, to: from + 12, heard: 0. }
        }).collect();
        for j in [8, 9] {
            places[j].from += 32;
            places[j].to += 32;
        }
        assert!(recover(&lyrics, &chain, &places, &listener, -1.).is_empty());
        for t in [500, 560] {
            listener.events[t / 2][1] = 5.;
        }
        let fixed = recover(&lyrics, &chain, &places, &listener, -1.);
        assert_eq!((fixed[&6][2].from, fixed[&6][3].from), (500, 560));
        places[12].heard = -100.;
        assert!(!recover(&lyrics, &chain, &places, &listener, -1.).contains_key(&6));
    }

    #[test]
    fn weak_plain_lines_need_distinct_voiced_word_starts() {
        let lyrics = plain(&["another bright morning returns", "walk down the road", "find the path back home"]);
        let chain = Chain::of(&lyrics).unwrap();
        let words = &chain.words[..4];
        let mut listener = song(6., &[]);
        let mut places: Vec<_> = (0..4).map(|i| {
            let from = 20 + i * 24;
            listener.events[from as usize / 2][0] = 5.;
            listener.letters[from as usize][SPACE as usize] = -0.5;
            Place { from, to: from + 14, heard: 0. }
        }).collect();
        listener.events[10][0] = -5.;
        assert!(supported_line(&listener, words, &places, -1.3, -1.));
        assert!(!supported_line(&listener, words, &places, -1.6, -1.));
        assert!(!supported_line(&listener, &words[1..], &places[1..], -1.3, -1.));
        places[0].heard = -30.;
        places[1].heard = -30.;
        assert!(!supported_line(&listener, words, &places, -1.3, -1.));
        places[0].heard = 0.;
        places[1].heard = 0.;
        listener.letters[44][SPACE as usize] = -5.;
        assert!(!supported_line(&listener, words, &places, -1.3, -1.));
        places[1].from = 21;
        listener.letters[21][SPACE as usize] = -0.5;
        listener.events[10][0] = 5.;
        assert!(!supported_line(&listener, words, &places, -1.3, -1.));
    }

    #[test]
    fn a_borderline_line_needs_its_own_letters_and_both_neighbors() {
        let lyrics = plain(&["another bright morning returns", "walk down the road", "find the path back home"]);
        let chain = Chain::of(&lyrics).unwrap();
        let mut listener = song(6., &[]);
        let mut places: Vec<_> = (0..chain.words.len()).map(|i| {
            let from = 20 + i as u32 * 24;
            listener.events[from as usize / 2][1] = 5.;
            Place { from, to: from + 14, heard: 0. }
        }).collect();
        // The middle line has 15 letters. One missed word brings it just below the gate.
        places[4].heard = -16.;
        assert!(recover(&lyrics, &chain, &places, &listener, -1.).contains_key(&4));
        places[8].heard = -100.;
        assert!(recover(&lyrics, &chain, &places, &listener, -1.).is_empty());
        places[8].heard = 0.;
        places[4].heard = -100.;
        assert!(recover(&lyrics, &chain, &places, &listener, -1.).is_empty());
    }

    #[test]
    fn an_earlier_attack_needs_both_neighbors_and_room_before_the_word() {
        let mut sung = song(3., &[]);
        let mut lines = plain(&["one two three"]).lines;
        lines[0].words = [40, 80, 120].into_iter().enumerate().map(|(i, frame)| {
            sung.letters[frame][SPACE as usize] = -0.1;
            sung.events[frame / 2 - 2] = [4., 4.];
            LyricWord { start_ms: ms(frame as u32), end_ms: ms(frame as u32 + 20), start: i as u32 * 4, end: i as u32 * 4 + 3 }
        }).collect();
        sung.events[58][1] = -4.;
        openings(&sung, &mut lines);
        assert_eq!(lines[0].words[1].start_ms, ms(80));
        sung.events[58][1] = 4.;
        lines[0].words[0].end_ms = ms(79);
        openings(&sung, &mut lines);
        assert_eq!(lines[0].words[1].start_ms, ms(80));
        lines[0].words[0].end_ms = ms(60);
        openings(&sung, &mut lines);
        assert_eq!(lines[0].words[1].start_ms, ms(76));
    }

    #[test]
    fn an_internal_attack_divides_the_text_and_time_without_gaps() {
        let mut listener = song(1., &[]);
        let path = [(3, 4), (6, 7), (12, 13), (15, 16), (20, 21)];
        let word = LyricWord { start_ms: 0, end_ms: 400, start: 3, end: 8 };
        let mut out = Vec::new();
        fragments(&mut out, &listener, "never", &path, word.clone());
        assert_eq!(out.len(), 1);
        out.clear();
        listener.events[6][1] = 5.;
        fragments(&mut out, &listener, "never", &path, word);
        assert_eq!(out.len(), 2);
        assert_eq!((out[0].start, out[0].end, out[1].start, out[1].end), (3, 6, 6, 8));
        assert_eq!(out[0].end_ms, out[1].start_ms);
        assert!(out[0].end_ms.abs_diff(ms(12)) <= 24);
        out.clear();
        let decorated = LyricWord { start_ms: 0, end_ms: 400, start: 0, end: 8 };
        fragments(&mut out, &listener, "🎵Néver!", &path, decorated);
        assert_eq!((out[0].end, out[1].start, out[1].end), (5, 5, 8));
        out.clear();
        let single = LyricWord { start_ms: 0, end_ms: 400, start: 0, end: 4 };
        fragments(&mut out, &listener, "time", &path[..4], single);
        assert_eq!(out.len(), 1);
        out.clear();
        let quick = LyricWord { start_ms: 70, end_ms: 211, start: 0, end: 5 };
        listener.events[6][1] = -4.;
        fragments(&mut out, &listener, "never", &path, quick.clone());
        assert_eq!(out.len(), 1);
        out.clear();
        listener.events[6][1] = 5.;
        fragments(&mut out, &listener, "never", &path, quick);
        assert_eq!(out.len(), 2);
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
        let mut sung = Sung { letters: vec![[-2.; KINDS]; chain.codes.len()], events: vec![], ..Default::default() };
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
    fn only_a_repeated_phrase_can_tighten_the_end_of_the_search() {
        let middle = "another bright morning before the sun comes up";
        for (first, last, expected) in [
            ("find the way", "find the way", true),
            ("find the way", "find your way", false),
            ("come home", "come home", false),
        ] {
            let lyrics = plain(&[first, middle, last]);
            let chain = Chain::of(&lyrics).unwrap();
            let repeated = repeated_ending(&lyrics, &chain);
            assert_eq!(repeated, expected);
            let audio = song(10., &[]);
            let starts = starts(&audio);
            let search = Search::new(&chain, &audio, &starts).with_repeated_ending(repeated);
            assert_eq!(search.costs.passes[0], 1.);
            assert_eq!(search.costs.passes[chain.codes.len()], if expected { 0.75 } else { 1. });
        }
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
    fn line_time_breaks_a_close_tie_between_two_vocal_attacks() {
        let lyrics = timed(&VERSES, 0.);
        let mut listener = heard(50., &VERSES);
        let at = (VERSES[1].0 * RATE).round() as usize;
        let early = at - 20;
        listener.letters[at][BLANK] = -0.5;
        listener.letters[early] = listener.letters[at];
        listener.events[early / 2][1] = 5.;
        listener.letters[at][SPACE as usize] -= 0.8;
        let chain = Chain::of(&lyrics).unwrap().near(&lyrics, listener.letters.len());
        let (_, unaided) = Search::new(&chain, &listener, &starts(&listener)).run().unwrap();
        let opening = chain.words.iter().find(|w| w.line == 1).unwrap().at;
        assert_eq!(unaided[opening].0, early as u32);
        let result = placed(&lyrics, &listener).unwrap();
        assert!(result.lines[1].words[0].start_ms.abs_diff(9000) <= 12);

        // A cue cannot replace clear acoustic evidence for the earlier start.
        listener.letters[at][SPACE as usize] = -9.;
        let result = placed(&lyrics, &listener).unwrap();
        assert!(result.lines[1].words[0].start_ms.abs_diff(ms(early as u32)) <= 12);
    }

    #[test]
    fn a_repaired_refrain_keeps_its_own_held_ending() {
        check_refrain_release(-40.);
        check_refrain_release(0.);
    }

    fn check_refrain_release(last_heard: f32) {
        let refrain = "another bright morning returns";
        let lines = [(2., refrain), (7., refrain), (12., refrain)];
        let lyrics = plain(&lines.map(|l| l.1));
        let chain = Chain::of(&lyrics).unwrap();
        let mut listener = heard(23., &lines);
        let release = (20.2 * RATE / 2.) as usize;
        for event in &mut listener.events[(13.5 * RATE / 2.) as usize..release] {
            event[0] = 5.;
        }
        let mut words: Vec<_> = sung(&lines).iter().enumerate().map(|(i, (_, t))| {
            let from = (t * RATE).round() as u32;
            Place { from, to: from + 24, heard: if i < 8 { 0. } else { last_heard } }
        }).collect();
        let last = &mut words[11];
        let attack = last.from;
        last.from += 48;
        last.to += 48;
        let repairs = recover(&lyrics, &chain, &words, &listener, -1.);
        let fixed = &repairs[&8][3];
        assert!(fixed.from.abs_diff(attack) <= 1);
        assert_eq!(fixed.to, 2 * release as u32);
    }

    #[test]
    fn restoring_a_weak_chorus_uses_its_own_release() {
        let refrain = "another bright morning returns";
        let after = "leave the window open wide";
        // Use an integral frame shift so both letter traces match exactly.
        let shift = 900. / RATE;
        let lines = [(1., refrain), (5., after), (1. + shift, refrain), (5. + shift, after)];
        let mut listener = heard(19., &lines);
        let release = (4.2 * RATE / 2.) as usize;
        for event in &mut listener.events[(2.5 * RATE / 2.) as usize..release] {
            event[0] = 5.;
        }
        let words: Vec<_> = sung(&lines).iter().map(|(_, t)| {
            let from = (t * RATE).round() as u32;
            Place { from, to: from + 24, heard: 0. }
        }).collect();
        let fixed = refrain::restore(&listener, &words[..9], &words[9..], 0).unwrap();
        assert_eq!(fixed[3].to, 2 * release as u32);
    }

    #[test]
    fn timed_refrain_needs_local_separators_to_recover_weak_words() {
        let refrain = "another bright morning returns";
        let lines = [(2., refrain), (7., refrain), (12., refrain)];
        let lyrics = timed(&lines, 0.);
        let mut listener = heard(17., &lines);
        for row in &mut listener.letters[(11. * RATE) as usize..] {
            for score in &mut row[2..] {
                *score = score.min(-3.);
            }
        }
        let result = placed(&lyrics, &listener).unwrap();
        assert_eq!(result.lines[2].words.len(), 4);
        let at = (12.5 * RATE).round() as usize;
        listener.letters[at][SPACE as usize] = -6.;
        let result = placed(&lyrics, &listener).unwrap();
        assert!(result.lines[2].words.is_empty());
        assert_eq!(result.lines[2].start_ms, 12000);
    }

    #[test]
    fn short_line_cannot_borrow_the_next_opening() {
        let lyrics = timed(&[(1., "go"), (4., VERSES[0].1), (10., VERSES[1].1)], 0.);
        let listener = heard(15., &[(4., "go"), (4.4, VERSES[0].1), (10., VERSES[1].1)]);
        let result = placed(&lyrics, &listener).unwrap();
        assert_eq!(result.lines[0].start_ms, 1000);
        assert!(result.lines[0].words.is_empty());
        assert!(!result.lines[1].words.is_empty());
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
    fn plain_lyrics_advance_through_two_faint_lines_without_moving_their_neighbors() {
        let lines = [VERSES[0], VERSES[1], (14., "𐐀ir  stay"), (16., "one more time"), VERSES[3], VERSES[4]];
        let input = plain(&lines.map(|(_, text)| text));
        let mut listener = heard(40., &lines);
        for row in &mut listener.letters[(13. * RATE) as usize..(20. * RATE) as usize] {
            for score in &mut row[2..] {
                *score = score.min(-4.5);
            }
        }
        let result = placed(&input, &listener).unwrap();
        assert_eq!(result.lines.len(), lines.len());
        for (i, line) in result.lines.iter().enumerate() {
            assert_eq!(line.text, input.lines[i].text);
            assert_eq!(line.words.chunk_by(|a, b| a.end == b.start).count(), line.text.split_whitespace().count(), "line {i}");
            assert_eq!(line.words[0].start_ms, line.start_ms);
            assert_eq!(line.words.last().unwrap().end_ms, line.end_ms);
            assert!(line.words.iter().all(|w| w.start_ms < w.end_ms));
            assert!(line.words.windows(2).all(|p| p[0].end_ms <= p[1].start_ms));
        }
        assert!(result.lines.windows(2).all(|p| p[0].end_ms <= p[1].start_ms));
        let words = &result.lines[2].words;
        assert_eq!((words[0].start, words[0].end, words[1].start, words[1].end), (0, 4, 6, 10));
        for i in [0, 1, 4, 5] {
            assert!(result.lines[i].start_ms.abs_diff((lines[i].0 * 1000.) as i64) <= 12);
        }
    }

    #[test]
    fn a_faint_last_vowel_stays_in_the_vocal_span_until_release() {
        for release in [18.2, 22.2] {
            check_faint_vowel(release, 0);
            check_faint_vowel(release, 1);
            check_faint_vowel(release, 22);
        }
    }

    fn check_faint_vowel(release: f64, dip: usize) {
        let lines = [VERSES[0], VERSES[1], (14., "one more time"), (24., VERSES[3].1), (28., VERSES[4].1)];
        let mut listener = heard(36., &lines);
        for row in &mut listener.letters[(13. * RATE) as usize..(20. * RATE) as usize] {
            for score in &mut row[2..] {
                *score = score.min(-4.5);
            }
        }
        for event in &mut listener.events[(15. * RATE / 2.) as usize..(release * RATE / 2.) as usize] {
            event[0] = 5.;
        }
        listener.acoustic = vec![[0; 24]; listener.events.len()];
        listener.word_features = vec![[0; 192]; listener.events.len().div_ceil(2)];
        let silence = (16.5 * RATE / 2.) as usize;
        for event in &mut listener.events[silence..silence + dip] {
            event[0] = -5.;
        }
        let placed = placed(&plain(&lines.map(|l| l.1)), &listener).unwrap();
        let end = placed.lines[2].words.last().unwrap().end_ms;
        let expected = if dip > 1 { 16.5 } else { release };
        assert!(end.abs_diff((expected * 1000.) as i64) <= 24, "held until {end} with {dip} quiet frames");
        assert_eq!(placed.lines[2].end_ms, end);
        let phrases = crate::sync::sung_phrases(&placed, placed.timing);
        assert!(phrases.spans().iter().any(|s| s.start_ms < 16_000 && s.end_ms == end));
    }

    #[test]
    fn offsets_count_as_kotlin_does() {
        let lines = [(5., "🎵 où êtes-vous partis ce soir"), (12., "j'ai cherché dans toutes les rues"), (20., "sous la pluie qui tombe encore")];
        let found = placed(&plain(&lines.map(|l| l.1)), &heard(30., &lines)).unwrap();
        let at: Vec<_> = found.lines[0].words.iter().map(|w| (w.start, w.end)).collect();
        assert_eq!(at, [(0, 2), (3, 5), (6, 15), (16, 22), (23, 25), (26, 30)]);
    }
}
