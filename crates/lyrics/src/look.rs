//! The lyrics page's clock (`nori_look::lyrics`), handed out as a raw handle so a platform across a
//! language boundary can hold it.

use nori_look::lyrics::{Line, LyricClock, LyricTiming, Word};

// Keep provider boundaries where adjacent letters need not belong to one word.
// Include Lao, Myanmar, Khmer, Hangul jamo, halfwidth kana and supplementary CJK.
fn joinable_letter(c: char) -> bool {
    c.is_alphabetic() && !crate::fit::unspaced(c) && !matches!(c,
        '\u{0e80}'..='\u{0eff}' | '\u{1000}'..='\u{11ff}' | '\u{1780}'..='\u{17ff}' |
        '\u{a960}'..='\u{a97f}' | '\u{a9e0}'..='\u{a9ff}' | '\u{aa60}'..='\u{aa7f}' |
        '\u{d7b0}'..='\u{d7ff}' | '\u{ff66}'..='\u{ffdc}' | '\u{116d0}'..='\u{116ff}' |
        '\u{1aff0}'..='\u{1b16f}' | '\u{20000}'..='\u{3ffff}')
}

// Indic nuktas and viramas are not alphabetic, but always belong to the letter before them.
// Zero-width joiners shape letters within a word.
fn continues_letter(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36f}' | '\u{200c}' | '\u{200d}' |
        '\u{93c}' | '\u{94d}' | '\u{9bc}' | '\u{9cd}' | '\u{a3c}' | '\u{a4d}' | '\u{abc}' | '\u{acd}' |
        '\u{b3c}' | '\u{b4d}' | '\u{bcd}' | '\u{c3c}' | '\u{c4d}' | '\u{cbc}' | '\u{ccd}' |
        '\u{d3b}' | '\u{d3c}' | '\u{d4d}' | '\u{dca}')
}

/// UTF-16 offsets inside words. A combining accent continues a letter, and
/// an apostrophe only connects letters when it has one on both sides.
fn internal_offsets(text: &str) -> impl Iterator<Item = u32> + '_ {
    let mut at = 0;
    let mut in_word = false;
    text.char_indices().filter_map(move |(byte, c)| {
        let start = at;
        at += c.len_utf16() as u32;
        let previous = in_word;
        in_word = if continues_letter(c) {
            previous
        } else if nori_model::letters::is_apostrophe(c) {
            previous && text[byte + c.len_utf8()..].chars().next().is_some_and(joinable_letter)
        } else {
            joinable_letter(c)
        };
        (previous && in_word).then_some(start)
    })
}

/// Make a display copy that sweeps a whole word in one motion. Keep the
/// original syllable times for edits, shared lyrics and switching back.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn whole_words(mut lyrics: nori_model::Lyrics) -> nori_model::Lyrics {
    fn join(text: &str, words: &mut Vec<nori_model::LyricWord>) {
        if !words.windows(2).any(|p| p[0].end == p[1].start) {
            return;
        }
        let mut offsets = internal_offsets(text).peekable();
        words.dedup_by(|next, first| {
            if first.start >= first.end || first.end != next.start || next.start >= next.end || next.start_ms < first.start_ms {
                return false;
            }
            while offsets.next_if(|&at| at < next.start).is_some() {}
            if offsets.peek() != Some(&next.start) {
                return false;
            }
            first.end = next.end;
            first.end_ms = first.end_ms.max(next.end_ms);
            true
        });
    }
    for line in &mut lyrics.lines {
        join(&line.text, &mut line.words);
        join(&line.backing, &mut line.backing_words);
    }
    lyrics
}

/// A clock on `lyrics` at `position_ms`, as a handle the platform frees with `LyricsJni.destroy`.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn lyrics_clock(lyrics: nori_model::Lyrics, position_ms: i64) -> i64 {
    Box::into_raw(Box::new(clock_on(&lyrics, position_ms))) as i64
}

/// A clock on `lyrics` at `position_ms`.
pub fn clock_on(lyrics: &nori_model::Lyrics, position_ms: i64) -> LyricClock {
    LyricClock::with_offset(LyricTiming::new(lyrics.synced, lyrics.word_timed, lyrics.lines.iter().map(timed)), position_ms, lyrics.timing.offset_ms())
}

fn timed(l: &nori_model::LyricLine) -> Line {
    let word = |w: &nori_model::LyricWord| Word { start_ms: w.start_ms, end_ms: w.end_ms, start: w.start, end: w.end };
    Line {
        start_ms: l.start_ms,
        end_ms: l.end_ms,
        len: l.text.encode_utf16().count() as u32,
        words: l.words.iter().map(word).collect(),
        backing_len: l.backing.encode_utf16().count() as u32,
        backing: l.backing_words.iter().map(word).collect(),
    }
}

/// The clock behind a handle; none for 0.
///
/// # Safety
/// `h` is 0 or a handle from [`lyrics_clock`] not yet given to [`free_clock`].
pub unsafe fn clock<'a>(h: i64) -> Option<&'a LyricClock> {
    // SAFETY: a live handle is a boxed clock (the caller's promise).
    (h != 0).then(|| unsafe { &*(h as *const LyricClock) })
}

/// Frees a clock handle.
///
/// # Safety
/// `h` is 0 or a live handle from [`lyrics_clock`], not used again.
pub unsafe fn free_clock(h: i64) {
    if h != 0 {
        // SAFETY: `h` is a boxed clock nobody else frees (the caller's promise).
        drop(unsafe { Box::from_raw(h as *mut LyricClock) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nori_look::lyrics::Step;
    use nori_model::{LyricLine, Lyrics};

    #[test]
    fn whole_words_keep_utf16_offsets_spaces_and_the_original_timing() {
        let span = |start, end, start_ms, end_ms| nori_model::LyricWord { start, end, start_ms, end_ms };
        let line = LyricLine {
            text: "🎵 another day".into(),
            words: vec![span(3, 4, 100, 200), span(4, 6, 200, 300), span(6, 10, 300, 600), span(10, 14, 700, 900)],
            backing: "echo".into(),
            backing_words: vec![span(0, 2, 200, 300), span(2, 4, 300, 400)],
            ..Default::default()
        };
        let source = Lyrics { synced: true, word_timed: true, lines: vec![line], ..Default::default() };
        let display = whole_words(source.clone());
        assert_eq!(display.lines[0].words, [span(3, 10, 100, 600), span(10, 14, 700, 900)]);
        assert_eq!(display.lines[0].backing_words, [span(0, 4, 200, 400)]);
        assert_eq!(source.lines[0].words.len(), 4);
        assert_eq!(whole_words(display.clone()), display);
    }

    fn displayed_spans(text: &str, cuts: &[u32]) -> Vec<(u32, u32)> {
        let words = cuts.windows(2).map(|p| nori_model::LyricWord {
            start: p[0], end: p[1], start_ms: i64::from(p[0]) * 100, end_ms: i64::from(p[1]) * 100,
        }).collect();
        let line = LyricLine { text: text.into(), words, ..Default::default() };
        let display = whole_words(Lyrics { lines: vec![line], ..Default::default() });
        display.lines[0].words.iter().map(|w| (w.start, w.end)).collect()
    }

    #[test]
    fn whole_words_preserve_unspaced_provider_timing() {
        for (left, right) in [
            ("ไทย", "ดี"), ("ລາວ", "ດີ"), ("မြန်မာ", "စာ"), ("ភាសា", "ខ្មែរ"),
            ("時", "々"), ("a", "々"), ("々", "a"), ("한", "글"), ("か", "な"), ("𠀀", "𠀁"),
        ] {
            let text = format!("{left}{right}");
            let cut = left.encode_utf16().count() as u32;
            let end = text.encode_utf16().count() as u32;
            assert_eq!(displayed_spans(&text, &[0, cut, end]), [(0, cut), (cut, end)], "{text}");
        }
    }

    #[test]
    fn whole_words_join_accents_and_internal_apostrophes_only() {
        for text in ["e\u{301}te", "it’s", "it's"] {
            assert_eq!(displayed_spans(text, &[0, 1, 2, 3, 4]), [(0, 4)], "{text}");
        }
        for text in ["a-b", "a,b", "a b", "a’ ", " ‘a", "a''", "’a’"] {
            assert_eq!(displayed_spans(text, &[0, 1, 2, 3]), [(0, 1), (1, 2), (2, 3)], "{text}");
        }
    }

    #[test]
    fn whole_words_join_after_marks_that_are_not_alphabetic() {
        for (left, right) in [("हिन्", "दी"), ("தமிழ்", "நாடு"), ("می\u{200c}", "روم")] {
            let text = format!("{left}{right}");
            let cut = left.encode_utf16().count() as u32;
            let end = text.encode_utf16().count() as u32;
            assert_eq!(displayed_spans(&text, &[0, cut, end]), [(0, end)], "{text}");
        }
    }

    #[test]
    fn whole_words_only_join_at_scalar_boundaries() {
        assert_eq!(displayed_spans("𐐀𐐁", &[0, 2, 4]), [(0, 4)]);
        assert_eq!(displayed_spans("𐐀𐐁", &[0, 1, 4]), [(0, 1), (1, 4)]);
    }

    fn lyrics() -> Lyrics {
        let line = |start_ms, text: &str| LyricLine { start_ms, end_ms: start_ms + 2000, text: text.into(), ..Default::default() };
        Lyrics { synced: true, lines: vec![line(1000, "Żółć 🎵"), line(4000, "x")], ..Default::default() }
    }

    fn step(h: i64, at_ms: i64, force: bool) -> Step {
        Step::unpack(unsafe { clock(h) }.unwrap().advance(at_ms, true, false, force).pack())
    }

    #[test]
    fn clocks() {
        let h = lyrics_clock(lyrics(), 0);
        assert!(!unsafe { clock(h) }.unwrap().timing().sweeps());
        // A line without words is lit whole: seven UTF-16 units, the note being two.
        let s = step(h, 1500, true);
        assert_eq!((s.frame.active, s.frame.sung, s.redraw), (0, 7.0, true));
        unsafe { free_clock(h) };
        assert!(unsafe { clock(0) }.is_none());
    }

}
