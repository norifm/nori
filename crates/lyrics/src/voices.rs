//! Who sings what, for the screen: an ad-lib a source writes into its line as a bracket becomes the line's backing
//! vocals, as does a bracketed line sung over the one before. Only what is shown is arranged so: sources are compared,
//! placed in the song and kept as they came.

use nori_look::lyrics::TOGETHER_MS;
use nori_model::{LyricLine, LyricWord, Lyrics};

fn opens(c: char) -> bool {
    matches!(c, '(' | '（')
}

fn closes(c: char) -> bool {
    matches!(c, ')' | '）')
}

fn units(text: &str) -> u32 {
    text.encode_utf16().count() as u32
}

/// Where the brackets that end `text` open, as a byte: the last group and those right before it. None without one, or
/// when they do not pair up.
fn ending_brackets(text: &str) -> Option<usize> {
    let mut from = None;
    let mut depth = 0usize;
    for (i, c) in text.char_indices().rev() {
        if closes(c) {
            depth += 1;
        } else if opens(c) {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                from = Some(i);
            }
        } else if depth == 0 && c.is_alphanumeric() {
            break;
        }
    }
    from.filter(|_| depth == 0)
}

/// Whether bracketed `text` is something sung: letters, and not how often the line is (`(x2)`, `(2×)`).
fn sung(text: &str) -> bool {
    let mut said = text.chars().filter(|c| c.is_alphanumeric());
    let Some(first) = said.next() else { return false };
    let rest: Vec<char> = said.collect();
    let times = |c: char| matches!(c, 'x' | 'X');
    let number = |c: &[char]| !c.is_empty() && c.iter().all(|c| c.is_numeric());
    let counted = match rest.split_last() {
        Some((last, before)) => (times(first) && number(&rest)) || (times(*last) && first.is_numeric() && (before.is_empty() || number(before))),
        None => first.is_numeric(),
    };
    !counted && (first.is_alphabetic() || rest.iter().any(|c| c.is_alphabetic()))
}

fn is_kana(c: char) -> bool {
    matches!(c, '\u{3040}'..='\u{30ff}')
}

fn is_han(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '々')
}

/// Whether a bracket right after `lead` belongs to its last word: the reading of a kanji, or part of a Latin word
/// (`wait(ing)`), unless the source times it as a word of its own.
fn part_of_word(lead: &str, bracket: &str, timed: bool) -> bool {
    let Some(before) = lead.chars().next_back().filter(|c| c.is_alphanumeric()) else { return false };
    if is_han(before) && bracket.chars().filter(|c| c.is_alphanumeric()).all(is_kana) {
        return true;
    }
    !timed && bracket.starts_with('(') && !is_han(before) && !is_kana(before)
}

/// Moves the brackets that end a line to its backing vocals, with the words in them.
fn split(line: &mut LyricLine) {
    if !line.backing.is_empty() || line.background {
        return;
    }
    let Some(open) = ending_brackets(&line.text) else { return };
    let (lead, bracket) = line.text.split_at(open);
    let at = units(lead);
    let first = line.words.iter().position(|w| w.start >= at).unwrap_or(line.words.len());
    if !lead.chars().any(char::is_alphanumeric) || !sung(bracket) || part_of_word(lead, bracket, line.words.get(first).is_some_and(|w| w.start == at)) {
        return;
    }
    // Words out of order or across the bracket cannot be shared out, nor can a voice be left without any.
    let (sung, behind) = line.words.split_at(first);
    let apart = sung.iter().all(|w| w.end <= at) && behind.iter().all(|w| w.start >= at);
    if !line.words.is_empty() && (!apart || sung.is_empty() || behind.is_empty()) {
        return;
    }
    line.backing_words = behind.iter().map(|w| LyricWord { start: w.start - at, end: w.end - at, ..*w }).collect();
    line.words.truncate(first);
    line.backing = bracket.trim_end().to_string();
    let lead = lead.trim_end().len();
    line.text.truncate(lead);
}

/// Whether nobody leads in `line`: its source says so, or it is all in brackets.
fn behind(line: &LyricLine) -> bool {
    line.background || (sung(&line.text) && ending_brackets(&line.text).is_some_and(|from| !line.text[..from].chars().any(char::is_alphanumeric)))
}

/// Whether `line` is sung behind `prev`, over its last words, by nobody shown on another side.
fn sung_over(prev: &LyricLine, line: &LyricLine) -> bool {
    prev.backing.is_empty()
        && line.backing.is_empty()
        && prev.voice == line.voice
        && !line.words.is_empty()
        && behind(line)
        && !behind(prev)
        && prev.words.iter().map(|w| w.end_ms).max().is_some_and(|end| line.start_ms + TOGETHER_MS <= end)
}

/// Puts `lyrics` as they are shown: the lead's words on a line, the voices behind it under it. Doing so again changes
/// nothing. Lines without times stay as they are written.
pub fn arrange(lyrics: &mut Lyrics) {
    if !lyrics.synced {
        return;
    }
    let mut lines: Vec<LyricLine> = Vec::with_capacity(lyrics.lines.len());
    for mut line in std::mem::take(&mut lyrics.lines) {
        split(&mut line);
        if let Some(prev) = lines.last_mut().filter(|prev| lyrics.word_timed && sung_over(prev, &line)) {
            prev.end_ms = prev.end_ms.max(line.end_ms);
            prev.backing = line.text;
            prev.backing_words = line.words;
            // Clients draw a line's translation as one wrapped text under the line and its backing.
            prev.translation = match (prev.translation.take(), line.translation) {
                (Some(sung), Some(backing)) => Some(format!("{sung} {backing}")),
                (sung, backing) => sung.or(backing),
            };
            continue;
        }
        lines.push(line);
    }
    lyrics.lines = lines;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formats::{from_lines, from_ttml};
    use crate::lyrics::from_lrc;

    fn arranged(mut l: Lyrics) -> Lyrics {
        arrange(&mut l);
        let once = l.clone();
        arrange(&mut l);
        assert_eq!(l, once, "arranged twice");
        l
    }

    /// Each line's text and backing.
    fn shapes(l: &Lyrics) -> Vec<(&str, &str)> {
        l.lines.iter().map(|x| (x.text.as_str(), x.backing.as_str())).collect()
    }

    #[test]
    fn brackets_that_end_a_line_are_its_backing() {
        for (text, lead, backing) in [
            ("I was blind to let you go (Let you go, baby)", "I was blind to let you go", "(Let you go, baby)"),
            ("Oh, I do now (I want you back).", "Oh, I do now", "(I want you back)."),
            ("lead (one) (two)", "lead", "(one) (two)"),
            ("lead (echo (twice))", "lead", "(echo (twice))"),
            ("我想你 （想你）", "我想你", "（想你）"),
            ("我想你（想你）", "我想你", "（想你）"),
            ("好きだよ（好きだよ）", "好きだよ", "（好きだよ）"),
            ("Żółć 🎵 (ooh)", "Żółć 🎵", "(ooh)"),
            // Not a second voice.
            ("a (parenthetical) aside", "a (parenthetical) aside", ""),
            ("(Hey) you", "(Hey) you", ""),
            ("(ooh ooh)", "(ooh ooh)", ""),
            ("still wait(ing)", "still wait(ing)", ""),
            ("lead words (!)", "lead words (!)", ""),
            ("La la la (x2)", "La la la (x2)", ""),
            ("La la la (2x)", "La la la (2x)", ""),
            ("La la la (12)", "La la la (12)", ""),
            ("遠い夢（ゆめ）", "遠い夢（ゆめ）", ""),
            ("not closed (oh", "not closed (oh", ""),
            ("not opened oh)", "not opened oh)", ""),
            ("wrong (way) round)", "wrong (way) round)", ""),
            (")(", ")(", ""),
            ("♪ (instrumental)", "♪ (instrumental)", ""),
        ] {
            let l = arranged(from_lines(true, vec![(1_000, text.into()), (5_000, "next".into())]));
            assert_eq!(shapes(&l)[0], (lead, backing), "{text}");
            assert_eq!((l.lines[0].start_ms, l.lines[0].end_ms), (1_000, 5_000));
        }
        let plain = from_lines(false, vec![(0, "lead (echo)".into())]);
        assert_eq!(shapes(&arranged(plain)), [("lead (echo)", "")], "words without times stay as written");
    }

    /// Issue #979: Subtidal passes on Apple's words without saying which are the backing vocals, so each line runs into
    /// the next, which was shown under it.
    #[test]
    fn a_line_whose_adlib_runs_into_the_next_keeps_the_next_its_own() {
        let flat = r#"<tt><body>
            <p begin="59.673" end="1:04.689"><span begin="59.673" end="1:02.635">Oh, darling, I was blind to let you</span> <span begin="1:02.635" end="1:03.661">go</span> <span begin="1:03.215" end="1:03.532">(Let</span> <span begin="1:03.532" end="1:03.703">you</span> <span begin="1:03.703" end="1:04.015">go,</span> <span begin="1:04.015" end="1:04.689">baby)</span></p>
            <p begin="1:04.285" end="1:09.181"><span begin="1:04.285" end="1:08.146">But now, since I see you in his</span> <span begin="1:08.146" end="1:08.790">arms</span> <span begin="1:08.382" end="1:08.585">(I</span> <span begin="1:08.585" end="1:09.181">want you back)</span></p>
            </body></tt>"#;
        let l = arranged(from_ttml(flat));
        assert_eq!(shapes(&l), [("Oh, darling, I was blind to let you go", "(Let you go, baby)"), ("But now, since I see you in his arms", "(I want you back)")]);
        let words: Vec<_> = l.lines[0].backing_words.iter().map(|w| (w.start_ms, w.end_ms, w.start, w.end)).collect();
        assert_eq!(words, [(63_215, 63_532, 0, 4), (63_532, 63_703, 5, 8), (63_703, 64_015, 9, 12), (64_015, 64_689, 13, 18)]);
        // As the source that marks them has it.
        let marked = flat.replace(r#"<span begin="1:03.215""#, r#"<span ttm:role="x-bg"><span begin="1:03.215""#).replace("baby)</span>", "baby)</span></span>")
            .replace(r#"<span begin="1:08.382""#, r#"<span ttm:role="x-bg"><span begin="1:08.382""#).replace("back)</span>", "back)</span></span>")
            .replace("<tt>", r#"<tt xmlns:ttm="http://www.w3.org/ns/ttml#metadata">"#);
        assert_eq!(l, arranged(from_ttml(&marked)));
        // While both are sung, both are lit.
        let clock = crate::look::clock_on(&l, 0);
        assert_eq!((clock.timing().frame(64_400).active, clock.timing().held(64_400), clock.timing().held(64_700)), (1, 1, 0));
    }

    #[test]
    fn a_line_put_under_another_brings_its_translation() {
        for (first, second, want) in [(Some("a"), Some("b"), Some("a b")), (Some("a"), None, Some("a")), (None, Some("b"), Some("b"))] {
            let mut l = from_lrc("[00:12.00]<00:12.00>Hey <00:13.00>you <00:15.00>\n[00:14.00]<00:14.00>(ooh) <00:16.00>\n");
            (l.lines[0].translation, l.lines[1].translation) = (first.map(Into::into), second.map(Into::into));
            let l = arranged(l);
            assert_eq!((l.lines.len(), l.lines[0].translation.as_deref(), l.lines[0].end_ms), (1, want, 16_000));
        }
    }

    #[test]
    fn only_voices_behind_the_lead_go_under_its_line() {
        for (name, lrc, want) in [
            (
                "a bracketed line over the last words",
                "[00:12.00]<00:12.00>I <00:12.40>was <00:12.80>walking <00:14.90>home\n[00:14.20]<00:14.20>(walking <00:14.60>home) <00:15.80>\n[00:20.00]<00:20.00>Next\n",
                &[("I was walking home", "(walking home)"), ("Next", "")][..],
            ),
            (
                "another lead over the last words stays a line",
                "[00:12.00]<00:12.00>Let <00:12.40>me <00:12.80>live <00:14.00>again <00:16.00>\n[00:15.00]<00:15.00>Oh <00:15.80>baby <00:18.00>\n",
                &[("Let me live again", ""), ("Oh baby", "")],
            ),
            (
                "a bracketed line of its own",
                "[00:12.00]<00:12.00>Hey <00:13.00>\n[00:12.90]<00:12.90>(ooh) <00:14.00>\n",
                &[("Hey", ""), ("(ooh)", "")],
            ),
            (
                "a line that has an ad-lib of its own",
                "[00:12.00]<00:12.00>Hey <00:13.00>(hey) <00:15.00>\n[00:14.00]<00:14.00>(ooh) <00:16.00>\n",
                &[("Hey", "(hey)"), ("(ooh)", "")],
            ),
            (
                "the other singer's",
                "[00:12.00]v1:<00:12.00>Hey <00:14.00>\n[00:13.00]v2:<00:13.00>(ooh) <00:15.00>\n",
                &[("Hey", ""), ("(ooh)", "")],
            ),
            ("lines without word times", "[00:12.00]Hey\n[00:12.00](ooh)\n[00:14.00]Next\n", &[("Hey", ""), ("(ooh)", ""), ("Next", "")]),
        ] {
            assert_eq!(shapes(&arranged(from_lrc(lrc))), want, "{name}");
        }
    }
}
