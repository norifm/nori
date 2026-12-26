//! Words timed for longer than anyone sings: some services let a word run through the solo behind it, to the
//! song's end even, and a view that fills word by word stands still in it all that time.

use std::collections::HashMap;

use nori_look::lyrics::word_ms_estimate;
use nori_model::{LyricLine, LyricWord, Lyrics};

use crate::fit::norm;
use crate::formats::LAST_LINE_MS;

/// No word with more of its line behind it is held this long. In the answers kept on a real device none that is was
/// borne out by another service, and seven were contradicted.
const LONGEST_MS: i64 = 15_000;
/// Nor a line's last word this long. Long notes end lines: screams of 15 and 19 s and an "ahh" of 20 s are real, and
/// services agree on up to 28 s. Those that run through a solo reach two minutes.
const LONGEST_LAST_MS: i64 = 30_000;
/// A last word this far past the end its source gives the line ends with the line: KuGou times "cry" for 51 s in a line
/// of 2.8 s. Wherever another service has such a word too, the line is right; a little past it, often the word.
const PAST_LINE_MS: i64 = 3_000;

/// A line is taken elsewhere only when its two times are this far apart: within it either may be right.
const ELSEWHERE_MS: i64 = 3_000;

fn longer(w: &LyricWord, than: i64) -> bool {
    w.end_ms.saturating_sub(w.start_ms) > than
}

/// Whether `w` is more than a mark.
fn spoken(text: &str, w: &LyricWord) -> bool {
    // Half of a character beyond the first plane counts as one of a word.
    text.encode_utf16().skip(w.start as usize).take(w.end.saturating_sub(w.start) as usize).any(|u| char::from_u32(u.into()).is_none_or(char::is_alphanumeric))
}

/// Where the last word of `words` is; marks may follow it.
fn last_spoken(text: &str, words: &[LyricWord]) -> usize {
    words.iter().rposition(|w| spoken(text, w)).unwrap_or(0)
}

/// Whether a word of `words` other than the last is stretched, so that where those behind it are sung is not known.
/// A mark between words only stands for the rest there.
fn loses_place(text: &str, words: &[LyricWord]) -> bool {
    // Hardly any line has a long word, so its text is seldom looked at.
    words.iter().any(|w| longer(w, LONGEST_MS)) && words[..last_spoken(text, words)].iter().any(|w| longer(w, LONGEST_MS) && spoken(text, w))
}

fn line_loses_place(l: &LyricLine) -> bool {
    loses_place(&l.text, &l.words) || loses_place(&l.backing, &l.backing_words)
}

/// Whether some line of `lyrics` has words nobody knows the place of.
pub(crate) fn misplaced(lyrics: &Lyrics) -> bool {
    lyrics.word_timed && lyrics.lines.iter().any(line_loses_place)
}

/// The start of each of `lyrics`' lines by `lines`, the same service's own line times, less what the two usually differ
/// by. None for a line that is not in both as often.
fn other_starts(lyrics: &Lyrics, lines: &Lyrics) -> (Vec<Option<i64>>, i64) {
    let mut at: HashMap<String, Vec<i64>> = HashMap::new();
    for l in &lines.lines {
        at.entry(norm(&l.text)).or_default().push(l.start_ms);
    }
    let texts: Vec<String> = lyrics.lines.iter().map(|l| norm(&l.text)).collect();
    let mut seen: HashMap<&str, usize> = HashMap::new();
    let mut starts: Vec<Option<i64>> = Vec::with_capacity(texts.len());
    for t in &texts {
        let nth = seen.entry(t).or_default();
        let same = at.get(t).filter(|v| !t.is_empty() && v.len() == texts.iter().filter(|o| *o == t).count());
        starts.push(same.map(|v| v[*nth]));
        *nth += 1;
    }
    let mut apart: Vec<i64> = starts.iter().zip(&lyrics.lines).filter_map(|(s, l)| Some(l.start_ms - (*s)?)).collect();
    apart.sort_unstable();
    // The lower middle one: lines pressed in late are apart the most.
    let usual = apart.get(apart.len().saturating_sub(1) / 2).copied().unwrap_or(0);
    (starts.into_iter().map(|s| s.map(|s| s + usual)).collect(), usual)
}

/// Whether a line's words are pressed into less than half the time they take.
fn pressed(l: &LyricLine) -> bool {
    2 * (l.end_ms - l.start_ms) < word_ms_estimate(l.text.encode_utf16().count() as u32)
}

/// Puts the lines around a stretched word where `lines` ([`other_starts`]) has them: one that began long before it is
/// sung, and those pressed in behind it. They are lit whole, as their words have no times there.
pub(crate) fn retime(lyrics: &mut Lyrics, lines: &Lyrics) {
    if !lines.synced || !misplaced(lyrics) {
        return;
    }
    let (starts, usual) = other_starts(lyrics, lines);
    let last = lyrics.lines.len() - 1;
    let mut i = 0;
    while i <= last {
        if !line_loses_place(&lyrics.lines[i]) {
            i += 1;
            continue;
        }
        let Some(start) = starts[i] else {
            i += 1;
            continue;
        };
        let next = lyrics.lines.get(i + 1).map_or(i64::MAX, |n| n.start_ms);
        let l = &mut lyrics.lines[i];
        if start > l.start_ms + ELSEWHERE_MS && start < l.end_ms.min(next) {
            l.start_ms = start;
            l.words.clear();
            l.backing_words.clear();
        }
        // A line without words says where the one before it is over.
        let over = lines.lines.iter().find(|o| o.start_ms + usual > start).filter(|o| o.text.trim().is_empty());
        if let Some(over) = over.map(|o| o.start_ms + usual).filter(|at| *at > start.max(l.start_ms) && start + ELSEWHERE_MS > l.start_ms) {
            l.end_ms = l.end_ms.min(over);
        }
        i += 1;
        while i <= last {
            let before = lyrics.lines[i - 1].start_ms;
            let Some(start) = starts[i].filter(|s| *s > before && *s < lyrics.lines[i].start_ms - ELSEWHERE_MS && pressed(&lyrics.lines[i])) else { break };
            lyrics.lines[i - 1].end_ms = lyrics.lines[i - 1].end_ms.min(start);
            let until = lyrics.lines.get(i + 1).map_or(i64::MAX, |n| n.start_ms);
            let l = &mut lyrics.lines[i];
            (l.start_ms, l.end_ms) = (start, start.saturating_add(LAST_LINE_MS).min(until));
            l.words.clear();
            l.backing_words.clear();
            i += 1;
        }
    }
}

/// Ends a stretched word with its line, or where one with as many letters is usually over. A line that goes on behind it
/// loses its word times instead, and is lit whole.
pub fn mend(lyrics: &mut Lyrics) {
    if !lyrics.word_timed {
        return;
    }
    for l in &mut lyrics.lines {
        let end = l.end_ms;
        let last = last_spoken(&l.text, &l.words);
        if l.words.get(last).is_some_and(|w| end > w.start_ms && w.end_ms.saturating_sub(end) > PAST_LINE_MS) {
            for w in &mut l.words[last..] {
                (w.start_ms, w.end_ms) = (w.start_ms.min(end), w.end_ms.min(end));
            }
        }
        for (text, words) in [(&l.text, &mut l.words), (&l.backing, &mut l.backing_words)] {
            if loses_place(text, words) {
                words.clear();
            }
            let last = last_spoken(text, words);
            for (_, w) in words.iter_mut().enumerate().filter(|(k, w)| longer(w, if *k == last { LONGEST_LAST_MS } else { LONGEST_MS })) {
                w.end_ms = w.start_ms + word_ms_estimate(w.end.saturating_sub(w.start));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::look::clock_on;

    /// A line of `(text, start, end)` words with spaces between them.
    fn line(words: &[(&str, i64, i64)]) -> LyricLine {
        let mut l = LyricLine { start_ms: words[0].1, end_ms: words[words.len() - 1].2, ..Default::default() };
        for (text, start_ms, end_ms) in words {
            if !l.text.is_empty() {
                l.text.push(' ');
            }
            let start = l.text.encode_utf16().count() as u32;
            l.text.push_str(text);
            l.words.push(LyricWord { start_ms: *start_ms, end_ms: *end_ms, start, end: l.text.encode_utf16().count() as u32 });
        }
        l
    }

    fn lyrics(lines: Vec<LyricLine>) -> Lyrics {
        Lyrics { synced: true, word_timed: true, lines, ..Default::default() }
    }

    fn mended(l: LyricLine) -> LyricLine {
        let mut all = lyrics(vec![l]);
        mend(&mut all);
        all.lines.remove(0)
    }

    /// NetEase's end of a real song: its fourth word runs through the outro and the fifth is crammed in behind.
    fn outro() -> Lyrics {
        lyrics(vec![line(&[("And", 175_880, 176_180), ("I've", 176_180, 176_570), ("been", 176_570, 176_780), ("in", 176_780, 218_870), ("trouble", 218_870, 219_050)]), line(&[("Wooaahhh", 219_050, 219_200)])])
    }

    #[test]
    fn the_fill_does_not_stand_still_in_a_word_through_an_outro() {
        let mut l = outro();
        assert!(misplaced(&l));
        let frame = |l: &Lyrics| clock_on(l, 0).advance(192_000, true, true, true).frame;
        assert!(frame(&l).sung < 16.0, "it stood in the fourth word");
        mend(&mut l);
        assert_eq!((frame(&l).active, frame(&l).sung), (0, 24.0), "the whole line is lit");
        assert!(!misplaced(&l));
    }

    fn timed_lines(lines: &[(i64, &str)]) -> Lyrics {
        Lyrics { synced: true, lines: lines.iter().map(|(at, t)| LyricLine { start_ms: *at, text: (*t).into(), ..Default::default() }).collect(), ..Default::default() }
    }

    #[test]
    fn a_line_pressed_in_behind_a_stretched_word_goes_where_the_line_times_have_it() {
        let mut l = outro();
        retime(&mut l, &timed_lines(&[(175_840, "And I've been in trouble"), (180_710, "Wooaahhh")]));
        mend(&mut l);
        let active = |at| clock_on(&l, 0).advance(at, true, true, true).frame.active;
        assert_eq!((active(178_000), active(182_000)), (0, 1));
        assert_eq!(active(192_000), 2, "over well before the song is");
        // Behind a stretched word but with time for its words, a line is where they are.
        let mut l = outro();
        l.lines[1].end_ms += 5_000;
        let was = l.clone();
        retime(&mut l, &timed_lines(&[(175_840, "And I've been in trouble"), (180_710, "Wooaahhh")]));
        assert_eq!(l, was);
    }

    /// NetEase's "No'ones gonna take me alive!": sung half a minute after it is said to begin.
    #[test]
    fn a_line_that_begins_long_before_it_is_sung_begins_later() {
        let words = [("No'ones", 253_000, 253_600), ("gonna", 253_600, 283_200), ("alive", 283_200, 288_400)];
        let mut l = lyrics(vec![line(&[("first", 10_000, 11_000)]), line(&[("second", 20_000, 21_000)]), line(&words)]);
        // The line times run 2 s ahead of the word times all along.
        retime(&mut l, &timed_lines(&[(8_000, "First"), (18_000, "Second"), (279_000, "No'ones gonna alive!")]));
        assert_eq!((l.lines[2].start_ms, l.lines[2].words.len()), (281_000, 0));
        assert_eq!((l.lines[0].start_ms, l.lines[1].words.len()), (10_000, 1), "the others stay");
        // Never past the line behind it.
        let mut l = lyrics(vec![line(&words), line(&[("over", 260_000, 261_000), ("it", 261_000, 262_000)])]);
        let was = l.clone();
        retime(&mut l, &timed_lines(&[(279_000, "No'ones gonna alive"), (260_000, "over it")]));
        assert_eq!(l, was);
    }

    #[test]
    fn a_last_word_ends_by_itself() {
        let l = line(&[("comfortably", 1_000, 3_000), ("numb", 3_000, 120_000)]);
        assert!(!misplaced(&lyrics(vec![l.clone()])));
        let m = mended(l.clone());
        assert_eq!(m.words[0], l.words[0]);
        assert_eq!(m.words[1].end_ms, 3_000 + word_ms_estimate(4));
    }

    /// KuGou's "Another reason to cry": the line's own length is right, its last word's is not.
    #[test]
    fn a_last_word_far_past_its_line_ends_with_it() {
        let words = [("to", 228_270, 228_640), ("cry", 228_640, 279_881)];
        let m = mended(LyricLine { end_ms: 229_850, ..line(&words) });
        assert_eq!(m.words[1].end_ms, 229_850);
        // So does the mark behind it.
        let m = mended(LyricLine { end_ms: 229_850, ..line(&[words[0], words[1], ("!", 279_881, 280_000)]) });
        assert!(m.words[1..].iter().all(|w| w.end_ms == 229_850), "{m:?}");
        // A little past it stays.
        let near = LyricLine { end_ms: 229_850, ..line(&[("to", 228_270, 228_640), ("cry", 228_640, 232_000)]) };
        assert_eq!(mended(near.clone()), near);
    }

    #[test]
    fn a_mark_that_stands_for_a_rest_costs_no_word_its_time() {
        let l = line(&[("down", 1_000, 2_000), (",", 2_000, 44_000), ("stand", 44_000, 45_000)]);
        assert!(!misplaced(&lyrics(vec![l.clone()])));
        let m = mended(l.clone());
        assert_eq!((&m.words[0], &m.words[2]), (&l.words[0], &l.words[2]));
        assert!(m.words[1].end_ms < 5_000);
    }

    #[test]
    fn long_notes_stay() {
        // The last as long as the scream of "Given Up" and the longest that two services agree on.
        for last in [18_700, 28_000] {
            let l = line(&[("a", 1_000, 13_000), ("misery", 13_000, 13_000 + last)]);
            assert_eq!(mended(l.clone()), l);
            // NetEase times the mark behind it too.
            let l = line(&[("a", 1_000, 13_000), ("misery", 13_000, 13_000 + last), ("!", 13_000 + last, 13_100 + last)]);
            assert_eq!(mended(l.clone()), l);
        }
    }

    #[test]
    fn backing_vocals_are_mended_apart_from_their_line() {
        let lead = line(&[("one", 1_000, 2_000), ("two", 2_000, 3_000)]);
        let back = line(&[("ooh", 1_000, 40_000), ("ah", 40_000, 41_000)]);
        let m = mended(LyricLine { backing: back.text, backing_words: back.words, ..lead.clone() });
        assert_eq!(m.words, lead.words);
        assert!(m.backing_words.is_empty());
    }
}
