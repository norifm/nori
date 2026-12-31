//! The server's lyrics (OpenSubsonic structured lyrics with word cues) and LRC (with enhanced `<mm:ss.xx>`
//! word tags) in the app's shape. Plain line timing gets estimated word times so the player can sweep.
//! Text offsets are UTF-16, as Kotlin strings index.

use nori_model::model::{LyricLine, LyricWord, Lyrics};
use serde::Deserialize;

/// The latest time a lyric is taken at; later or garbled times are not times.
pub(crate) const LONGEST_MS: i64 = 24 * 3_600_000;

/// `ms` as a lyric time, if it is one.
pub(crate) fn time_ms(ms: f64) -> Option<i64> {
    (ms.is_finite() && (0.0..=LONGEST_MS as f64).contains(&ms)).then(|| ms.round() as i64)
}

/// A file's `[offset:]`; out of range is none.
pub(crate) fn offset_ms(v: &str) -> i64 {
    v.trim().parse::<i64>().ok().filter(|o| (-LONGEST_MS..=LONGEST_MS).contains(o)).unwrap_or(0)
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Line {
    start: Option<i64>,
    value: String,
    /// The backing vocals an LRC gives the line in `[bg:…]` rows under it, with their word tags.
    #[serde(skip)]
    behind: Vec<String>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct Cue {
    start: i64,
    end: i64,
    byte_start: usize,
    byte_end: Option<usize>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct CueLine {
    index: usize,
    start: i64,
    end: i64,
    value: String,
    agent_id: Option<String>,
    cue: Vec<Cue>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Agent {
    id: String,
    role: String,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct Structured {
    synced: bool,
    kind: Option<String>,
    offset: i64,
    line: Vec<Line>,
    cue_line: Vec<CueLine>,
    agents: Vec<Agent>,
}

pub(crate) fn utf16_at(text: &str, byte: usize) -> u32 {
    let mut b = byte.min(text.len());
    while !text.is_char_boundary(b) {
        b -= 1;
    }
    text[..b].encode_utf16().count() as u32
}

/// Splits enhanced-LRC word tags out of a line: the clean text and each tag's (ms, byte offset).
fn inline_words(raw: &str) -> (String, Vec<(i64, usize)>) {
    let mut text = String::with_capacity(raw.len());
    let mut marks = Vec::new();
    let mut rest = raw;
    while let Some(open) = rest.find('<') {
        let Some(close) = rest[open..].find('>') else { break };
        match stamp(&rest[open + 1..open + close]) {
            Some(ms) => {
                text.push_str(&rest[..open]);
                marks.push((ms, text.len()));
            }
            None => text.push_str(&rest[..open + close + 1]),
        }
        rest = &rest[open + close + 1..];
    }
    text.push_str(rest);
    (text, marks)
}

/// The singer an enhanced LRC names before a line's words (`v1: `), and the words after it.
fn singer(value: &str) -> (Option<&str>, &str) {
    let named = value.split_once(':').filter(|(id, _)| id.strip_prefix('v').is_some_and(|n| (1..=4).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit())));
    named.map_or((None, value), |(id, words)| (Some(id), words.trim_start()))
}

/// Word times estimated by length over the line, the last tenth left as breath.
fn estimate(text: &str, start: i64, end: i64) -> Vec<LyricWord> {
    let spans: Vec<(usize, usize)> = {
        let mut v = Vec::new();
        let mut at = None;
        for (i, c) in text.char_indices() {
            match (c.is_whitespace(), at) {
                (false, None) => at = Some(i),
                (true, Some(s)) => {
                    v.push((s, i));
                    at = None;
                }
                _ => {}
            }
        }
        if let Some(s) = at {
            v.push((s, text.len()));
        }
        v
    };
    let weight: usize = spans.iter().map(|(s, e)| text[*s..*e].chars().count() + 1).sum();
    if weight == 0 || end <= start {
        return Vec::new();
    }
    let usable = ((end - start) as f64 * 0.9).min(12_000.0);
    let mut t = start as f64;
    spans
        .iter()
        .map(|(s, e)| {
            let d = usable * (text[*s..*e].chars().count() + 1) as f64 / weight as f64;
            let w = LyricWord { start_ms: t.round() as i64, end_ms: (t + d).round() as i64, start: utf16_at(text, *s), end: utf16_at(text, *e) };
            t += d;
            w
        })
        .collect()
}

/// `mm:ss.xx`, `mm:ss` or `mm:ss:xx` in ms.
fn stamp(tag: &str) -> Option<i64> {
    let (m, rest) = tag.split_once(':')?;
    let rest = rest.replacen(':', ".", 1);
    let secs: f64 = rest.parse().ok()?;
    time_ms(m.trim().parse::<u32>().ok()? as f64 * 60_000.0 + secs * 1000.0)
}

/// LRC, or plain text when it has no timestamps. A line with several timestamps repeats; `[offset:]` is
/// applied; a `[bg:…]` row is sung behind the line above it; other tags are skipped.
pub(crate) fn from_lrc(text: &str) -> Lyrics {
    let mut lines: Vec<Line> = Vec::new();
    let mut offset = 0i64;
    for raw in text.lines() {
        let mut rest = raw.trim_start_matches('\u{feff}').trim();
        let mut starts = Vec::new();
        while let Some(body) = rest.strip_prefix('[') {
            let Some(close) = body.find(']') else { break };
            let tag = &body[..close];
            if let Some(v) = tag.strip_prefix("offset:") {
                offset = offset_ms(v);
            } else if let Some(v) = tag.strip_prefix("bg:") {
                if let Some(line) = lines.last_mut() {
                    line.behind.push(v.trim().to_string());
                }
            } else if let Some(ms) = stamp(tag) {
                starts.push(ms);
            }
            rest = body[close + 1..].trim_start();
        }
        for s in starts {
            lines.push(Line { start: Some(s), value: rest.to_string(), ..Default::default() });
        }
    }
    if lines.is_empty() {
        let plain: Vec<Line> = text.lines().map(|l| Line { start: None, value: l.trim().to_string(), ..Default::default() }).collect();
        return build(vec![Structured { synced: false, line: plain, ..Default::default() }]);
    }
    lines.sort_by_key(|l| l.start);
    // A positive offset is sooner, in LRC as in OpenSubsonic.
    build(vec![Structured { synced: true, offset, line: lines, ..Default::default() }])
}

/// The server's lyrics layers as one: the main layer (synced over unsynced, never a translation or
/// pronunciation) with a translation matched in.
pub fn build(mut all: Vec<Structured>) -> Lyrics {
    all.sort_by_key(|l| (l.kind.as_deref() == Some("translation") || l.kind.as_deref() == Some("pronunciation"), !l.synced));
    let mut layers = all.into_iter();
    let Some(main) = layers.next().filter(|m| !m.line.is_empty()) else { return Lyrics::default() };
    let translation: Option<Structured> = layers.find(|l| l.kind.as_deref() == Some("translation") && l.synced == main.synced);
    let synced = main.synced;
    let offset = main.offset;
    let role = |id: Option<&str>| id.and_then(|id| main.agents.iter().find(|a| a.id == id)).map_or("", |a| a.role.as_str());
    let mut word_timed = false;

    // The server's times are taken as sent, within the day a lyric can run.
    let at = |ms: i64| ms.saturating_sub(offset).clamp(0, LONGEST_MS);
    let starts: Vec<i64> = main.line.iter().map(|l| at(l.start.unwrap_or(0))).collect();
    // Each line, and the singer the source names for it.
    let mut lines: Vec<(LyricLine, Option<&str>)> = Vec::with_capacity(main.line.len());
    for (i, l) in main.line.iter().enumerate() {
        let start = if synced { starts[i] } else { -1 };
        let next = starts[i + 1..].iter().copied().find(|n| *n > starts[i]).unwrap_or(starts[i] + 5_000);
        // A word whose end is not given, from `from`, is sung for as long as a word of `units` is, until a
        // line starting after it at the latest.
        let guessed = |from: i64, units: u32| {
            let later = starts[i + 1..].iter().copied().filter(|n| *n > from).min().unwrap_or(LONGEST_MS);
            (from + nori_look::lyrics::word_ms_estimate(units)).min(later)
        };
        let sung_until = |words: &[LyricWord], given: Option<i64>| words.iter().map(|w| w.end_ms).chain(given).max().filter(|e| *e > start).unwrap_or(next);
        let cued = |c: &CueLine| -> Vec<LyricWord> {
            c.cue
                .iter()
                .enumerate()
                .map(|(k, w)| {
                    let start = utf16_at(&c.value, w.byte_start);
                    // The end is inclusive, so zero can mean a one-byte first word.
                    let end = match w.byte_end {
                        Some(end) if end >= w.byte_start => end.saturating_add(1),
                        _ => c.cue.get(k + 1).map_or(c.value.len(), |n| n.byte_start),
                    };
                    let end = utf16_at(&c.value, end).max(start);
                    let end_ms = if w.end > w.start { at(w.end) } else { guessed(at(w.start), end.saturating_sub(start)) };
                    LyricWord { start_ms: at(w.start), end_ms, start, end }
                })
                .collect()
        };
        // The text of a line with word tags and its words, each to the next tag; None without tags.
        let tagged = |value: &str| -> Option<(String, Vec<LyricWord>)> {
            let (mut text, marks) = inline_words(value);
            if !synced || marks.is_empty() {
                return None;
            }
            // A closing mark often follows a space.
            text.truncate(text.trim_end().len());
            let len = text.len();
            let words = marks.iter().enumerate().filter_map(|(k, (ms, byte))| {
                let (byte, to) = ((*byte).min(len), marks.get(k + 1).map_or(len, |m| m.1.min(len)));
                let (start, end) = (utf16_at(&text, byte), utf16_at(&text, to));
                let end_ms = marks.get(k + 1).map_or_else(|| guessed(at(*ms), end - start), |m| at(m.0));
                (to > byte).then_some(LyricWord { start_ms: at(*ms), end_ms, start, end })
            }).collect();
            Some((text, words))
        };
        let translated = translation.as_ref().and_then(|t| t.line.iter().find(|x| synced && x.start == l.start).or_else(|| (!synced).then(|| t.line.get(i)).flatten())).map(|x| x.value.clone()).filter(|v| !v.trim().is_empty());
        // One for each voice in the line, the lead's first.
        let mut cues: Vec<&CueLine> = main.cue_line.iter().filter(|c| c.index == i && !c.cue.is_empty()).collect();
        cues.sort_by_key(|c| role(c.agent_id.as_deref()) == "bg");
        let first = lines.len();
        for c in cues {
            word_timed = true;
            let words = cued(c);
            let end = sung_until(&words, (c.end > c.start).then(|| at(c.end)));
            let agent = c.agent_id.as_deref();
            let bg = role(agent) == "bg";
            if let Some((lead, _)) = lines[first..].last_mut().filter(|_| bg) {
                behind(lead, c.value.trim_end(), words);
                lead.end_ms = lead.end_ms.max(end);
                continue;
            }
            // Another lead starts with its own words; the first with the line.
            let start = if lines.len() == first { start } else { words.iter().map(|w| w.start_ms).min().unwrap_or(start) };
            lines.push((LyricLine { start_ms: start, end_ms: end, text: c.value.clone(), words, background: bg, ..Default::default() }, agent.filter(|_| !bg)));
        }
        if lines.len() == first {
            let (agent, value) = singer(&l.value);
            let (text, end, words) = match tagged(value) {
                Some((text, words)) => {
                    word_timed = true;
                    let end = sung_until(&words, None);
                    (text, end, words)
                }
                None => {
                    let text = inline_words(value).0;
                    let words = if synced { estimate(&text, start, next) } else { Vec::new() };
                    (text, next, words)
                }
            };
            lines.push((LyricLine { start_ms: start, end_ms: end, text, words, ..Default::default() }, agent));
        }
        for row in &l.behind {
            let (text, words) = tagged(row).unwrap_or_else(|| (inline_words(row).0, Vec::new()));
            let (line, _) = &mut lines[first];
            line.end_ms = words.iter().map(|w| w.end_ms).chain([line.end_ms]).max().unwrap_or(line.end_ms);
            word_timed |= !words.is_empty();
            behind(line, &text, words);
        }
        lines[first].0.translation = translated;
        if !synced {
            lines[first..].iter_mut().for_each(|(l, _)| (l.start_ms, l.end_ms) = (-1, -1));
        }
    }
    if synced {
        // A second lead in a line can start after the next one.
        lines.sort_by_key(|(l, _)| l.start_ms);
    }
    let kinds = main.agents.iter().map(|a| (a.id.clone(), a.role.clone())).collect();
    let sides = crate::formats::sides(&lines.iter().map(|(_, agent)| *agent).collect::<Vec<_>>(), &kinds);
    let lines = lines.into_iter().zip(sides).map(|((l, _), voice)| LyricLine { voice, ..l }).collect();
    Lyrics { synced, word_timed, lines, ..Default::default() }
}

/// Adds `text` to the voices behind `line`.
fn behind(line: &mut LyricLine, text: &str, words: Vec<LyricWord>) {
    if text.trim().is_empty() {
        return;
    }
    // Part of it without times is all of it without: words only fill to the end together.
    let timed = line.backing.is_empty() || !line.backing_words.is_empty();
    if !line.backing.is_empty() {
        line.backing.push(' ');
    }
    let from = line.backing.encode_utf16().count() as u32;
    line.backing.push_str(text);
    if words.is_empty() || !timed {
        line.backing_words.clear();
    } else {
        line.backing_words.extend(words.into_iter().map(|w| LyricWord { start: w.start + from, end: w.end + from, ..w }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(json: &str) -> Lyrics {
        build(serde_json::from_str::<Vec<Structured>>(json).unwrap())
    }

    #[test]
    fn server_word_cues_win() {
        let l = parse(r#"[{"synced":true,"line":[{"start":1000,"value":"Żółć and I"}],
          "cueLine":[{"index":0,"start":1000,"end":4000,"value":"Żółć and I","cue":[
            {"start":1000,"end":1800,"value":"Żółć ","byteStart":0,"byteEnd":7},{"start":1800,"end":2400,"value":"and ","byteStart":9,"byteEnd":11},{"start":2400,"end":3200,"value":"I","byteStart":13,"byteEnd":13}]}]}]"#);
        assert!(l.word_timed);
        let w = &l.lines[0].words;
        assert_eq!((w[0].start, w[0].end), (0, 4), "four letters, eight bytes");
        assert_eq!((w[1].start, w[1].end, w[2].start, w[2].end), (5, 8, 9, 10));
        assert_eq!(l.lines[0].end_ms, 4000);
    }

    #[test]
    fn first_cue_distinguishes_a_missing_byte_end_from_zero() {
        let l = parse(r#"[{"synced":true,"line":[{"start":1000,"value":"Żuk śpi"},{"start":3000,"value":"A cat"}],
          "cueLine":[
            {"index":0,"value":"Żuk śpi","cue":[{"start":1000,"end":1500,"byteStart":0},{"start":1500,"end":2000,"byteStart":5}]},
            {"index":1,"value":"A cat","cue":[{"start":3000,"end":3500,"byteStart":0,"byteEnd":0},{"start":3500,"end":4000,"byteStart":2}]}]}]"#);
        let clock = crate::look::clock_on(&l, 0);
        assert_eq!(clock.timing().frame(1250).sung, 2.0, "halfway through Żuk and its space");
        assert_eq!(clock.timing().frame(3250).sung, 0.5, "halfway through A alone");
    }

    #[test]
    fn lrc_words() {
        let l = parse(r#"[{"synced":true,"line":[{"start":0,"value":"one three"},{"start":4000,"value":"next"}]}]"#);
        assert!(!l.word_timed);
        let w = &l.lines[0].words;
        assert_eq!(w.len(), 2);
        assert_eq!((w[0].start_ms, w[0].start, w[0].end), (0, 0, 3));
        assert!(w[1].end_ms <= 3600 && w[1].end_ms > w[1].start_ms && w[0].end_ms == w[1].start_ms);
        assert!(w[1].end_ms - w[1].start_ms > w[0].end_ms - w[0].start_ms, "the longer word takes longer");

        // Lrc last word before pause.
        // The last word has no closing mark and the next line is thirty seconds away.
        let l = from_lrc("[00:10.00]<00:10.00>Hold <00:10.40>on <00:10.80>tonight\n[00:40.00]<00:40.00>Again\n");
        let last = l.lines[0].words.last().unwrap().clone();
        assert_eq!(last.start_ms, 10_800);
        assert!(last.end_ms > 10_800 && last.end_ms <= 10_800 + 2_000, "sung for about as long as the word: {last:?}");
        assert_eq!(l.lines[0].words[1].end_ms, 10_800, "a word before it runs to the next mark");
        // A closing mark says when it ends; a next line sooner than the guess ends it there.
        let closed = from_lrc("[00:10.00]<00:10.00>Hold <00:10.40>on <00:10.80>tonight <00:14.00>\n[00:40.00]Again\n");
        assert_eq!(closed.lines[0].words.last().unwrap().end_ms, 14_000);
        let quick = from_lrc("[00:10.00]<00:10.00>Hold <00:10.40>on <00:10.80>tonight\n[00:11.00]Again\n");
        assert_eq!(quick.lines[0].words.last().unwrap().end_ms, 11_000);
    }

    #[test]
    fn lrc_tags() {
        let l = parse(r#"[{"kind":"translation","synced":true,"line":[{"start":1500,"value":"cześć"}]},
          {"synced":true,"offset":500,"line":[{"start":1500,"value":"<00:01.50>hel<00:01.90>lo <b>x"}]}]"#);
        assert_eq!(l.lines[0].text, "hello <b>x");
        assert_eq!(l.lines[0].start_ms, 1000);
        assert_eq!((l.lines[0].words[0].start_ms, l.lines[0].words[1].start_ms, l.lines[0].words[1].start), (1000, 1400, 3));
        assert_eq!(l.lines[0].translation.as_deref(), Some("cześć"));
        let plain = parse(r#"[{"synced":false,"line":[{"value":"just text"}]}]"#);
        assert_eq!((plain.synced, plain.lines[0].start_ms, plain.lines[0].words.len()), (false, -1, 0));
        assert!(parse("[]").lines.is_empty());

        // Lrc repeats offset and plain.
        let l = from_lrc("[ar:Someone]\n[offset:+200]\n[00:01.00][00:10.50]chorus\n[00:05.25]verse\n\n");
        assert!(l.synced);
        let got: Vec<(i64, &str)> = l.lines.iter().map(|x| (x.start_ms, x.text.as_str())).collect();
        assert_eq!(got, [(800, "chorus"), (5050, "verse"), (10300, "chorus")]);
        assert!(!l.lines[0].words.is_empty(), "words are estimated for plain LRC too");
        let plain = from_lrc("just\nwords");
        assert!(!plain.synced);
        assert_eq!(plain.lines.len(), 2);

        // Garbled times are not times.
        for lrc in ["[01:inf]x", "[00:inf]x", "[99999999999999:00.00]x", "[offset:-9223372036854775808]\n[00:00.00]x", "[-5:00.00]x"] {
            let l = from_lrc(lrc);
            assert!(!l.synced || l.lines.iter().all(|x| (0..=LONGEST_MS).contains(&x.start_ms) && x.end_ms >= x.start_ms), "{lrc}");
        }
        for json in [r#"{"lyrics":[{"time":1e300,"duration":5,"text":"x"}]}"#, r#"{"lyrics":[{"time":5,"duration":1e300,"text":"x"}]}"#] {
            let l = crate::json::from_lyricsplus(json);
            assert!(l.lines.iter().all(|x| x.start_ms <= LONGEST_MS), "{json}");
        }
        for file in [
            "version: '1.0'\nlines:\n  - {text: x, start_ms: 9223372036854775807}\n",
            "version: '1.0'\nlines:\n  - {text: x, start_ms: 1000, words: [{text: x, start_ms: 9223372036854775807}]}\n",
        ] {
            let l = crate::formats::from_lyricsfile(file);
            assert!(l.lines.iter().all(|x| (0..=LONGEST_MS).contains(&x.start_ms) && x.words.iter().all(|w| (0..=LONGEST_MS).contains(&w.start_ms))), "{file}");
        }
        let cue = r#"[{"synced":true,"line":[{"start":0,"value":"x"}],"cueLine":[{"index":0,"value":"x","cue":[{"start":0,"end":5,"byteStart":0,"byteEnd":MAX}]}]}]"#;
        let l = parse(&cue.replace("MAX", &usize::MAX.to_string()));
        let word = &l.lines[0].words[0];
        assert_eq!((word.start, word.end), (0, 1), "a byte end past the text ends at the text");
        // A word without its end, or with one before its start, ends where the next starts: the clients draw
        // a word from its start to its end, and Android's text layout throws on one turned around.
        let l = parse(r#"[{"synced":true,"line":[{"start":0,"value":"one two six"}],"cueLine":[{"index":0,"value":"one two six","cue":[{"start":0,"byteStart":0},{"start":500,"byteStart":4},{"start":900,"byteStart":8,"byteEnd":2}]}]}]"#);
        assert_eq!(l.lines[0].words.iter().map(|w| (w.start, w.end)).collect::<Vec<_>>(), [(0, 4), (4, 8), (8, 11)]);
        let early = from_lrc("[offset:1]\n[00:00.00]Title\n[00:05.00]x");
        assert_eq!(early.lines[0].start_ms, 0, "an offset before the start is the start, not untimed");
        let shared = from_lrc("[00:01.00]line\n[00:01.00]translated\n[00:02.00]next");
        assert_eq!(shared.lines[0].end_ms, 2_000, "a line sharing its time runs to the next later one");
    }

    /// A line as (start, text, backing, end).
    type Shape<'a> = (i64, &'a str, &'a str, i64);

    fn shapes(l: &Lyrics) -> Vec<Shape<'_>> {
        l.lines.iter().map(|x| (x.start_ms, x.text.as_str(), x.backing.as_str(), x.end_ms)).collect()
    }

    #[test]
    fn overlapping_enhanced_lines_are_lit_together() {
        let cases: &[(&str, &str, &[Shape])] = &[
            (
                "the next line starts before the last word",
                "[00:12.00]<00:12.00>I <00:12.40>was <00:12.80>walking <00:14.90>home\n[00:14.20]<00:14.20>(walking <00:14.60>home) <00:15.80>\n[00:20.00]<00:20.00>Next\n",
                &[(12_000, "I was walking home", "(walking home)", 15_800), (20_000, "Next", "", 20_690)],
            ),
            (
                "two lines at one time",
                "[00:12.00]<00:12.00>Hey <00:12.50>you <00:13.00>\n[00:12.00]<00:12.00>Oh <00:12.80>yeah <00:13.40>\n[00:20.00]<00:20.00>Next <00:21.00>\n",
                &[(12_000, "Hey you", "", 13_000), (12_000, "Oh yeah", "", 13_400), (20_000, "Next", "", 21_000)],
            ),
            (
                "backing rows",
                "[bg:nobody]\n[00:12.00]<00:12.00>Hey <00:12.50>you <00:13.00>\n[bg:<00:12.80><00:12.80>(Hey <00:13.20>you) <00:14.00>]\n[bg:<00:14.00>(ooh) <00:15.00>]\n[00:20.00]Next\n[bg:(la)]\n",
                &[(12_000, "Hey you", "(Hey you) (ooh)", 15_000), (20_000, "Next", "(la)", 25_000)],
            ),
        ];
        for (name, lrc, want) in cases {
            let mut l = from_lrc(lrc);
            crate::voices::arrange(&mut l);
            assert_eq!(shapes(&l), *want, "{name}");
        }
        let l = from_lrc(cases[2].1);
        assert_eq!(l.lines[0].backing_words.iter().map(|w| (w.start_ms, w.end_ms, w.start, w.end)).collect::<Vec<_>>(), [(12_800, 13_200, 0, 5), (13_200, 14_000, 5, 9), (14_000, 15_000, 10, 15)]);

        // Both are lit while both are sung: the first line's last word, then the second's.
        let mut l = from_lrc(cases[0].1);
        crate::voices::arrange(&mut l);
        let clock = crate::look::clock_on(&l, 0);
        for at in [14_500, 15_000, 15_500] {
            assert_eq!(clock.timing().frame(at).active, 0, "at {at}");
        }
        assert!(clock.timing().backing_sung(0, 15_000) > 0.0);
        let two = crate::look::clock_on(&from_lrc(cases[1].1), 0);
        assert_eq!((two.timing().frame(12_700).active, two.timing().held(12_700)), (1, 1));

        // The previous word ends exactly when two leads enter. A paused seek gets no later frame.
        let mut duet = from_lrc("[00:01.00]<00:01.00>One<00:02.00>\n[00:02.00]<00:02.00>Two<00:02.30>\n[00:02.00]<00:02.00>Three<00:03.00>");
        crate::voices::arrange(&mut duet);
        duet.timing = nori_model::LyricsTiming::Yours { ms: 150, automatic: None };
        for sweep in [false, true] {
            let clock = crate::look::clock_on(&duet, 0);
            assert_eq!(clock.tap(2), 1_850);
            assert_eq!((clock.shown().active, clock.held()), (2, 1));
            let landed = clock.advance(1_800, sweep, false, false);
            assert_eq!((landed.frame.active, clock.held()), (2, 1));
            assert_eq!((clock.timing().held(2_299), clock.timing().held(2_300)), (1, 0));
        }
    }

    /// Enhanced LRC names its singers before the words, some with a space.
    #[test]
    fn singers_take_their_sides() {
        let l = from_lrc("[00:12.00]v1:<00:12.00>Hey <00:14.00>\n[00:13.00]v2: <00:13.00>Oh <00:14.40>\n[00:20.00]v1: Next\n[00:22.00]v1000: All\n[00:24.00]vow: kept\n");
        assert_eq!(l.lines.iter().map(|x| (x.text.as_str(), x.voice)).collect::<Vec<_>>(), [("Hey", 0), ("Oh", 1), ("Next", 0), ("All", 2), ("vow: kept", 0)]);
        let alone = from_lrc("[00:12.00]v1: One\n[00:14.00]v1: Two\n");
        assert!(alone.lines.iter().all(|x| x.voice == 0));
    }

    /// OpenSubsonic gives each voice of a line its own word cues.
    #[test]
    fn every_voice_of_a_served_line_is_read() {
        let cue = |index, agent: &str, start, value: &str| {
            let (end, last) = (start + 1_500, value.len() - 1);
            format!(r#"{{"index":{index},"start":{start},"end":{end},"value":"{value}","agentId":"{agent}","cue":[{{"start":{start},"end":{end},"byteStart":0,"byteEnd":{last}}}]}}"#)
        };
        let l = parse(&format!(
            r#"[{{"synced":true,"agents":[{{"id":"a","role":"main"}},{{"id":"b","role":"voice"}},{{"id":"c","role":"bg"}},{{"id":"d","role":"group"}}],
              "line":[{{"start":1000,"value":"Hey (ooh)"}},{{"start":4000,"value":"Oh Ah"}},{{"start":8000,"value":"(la)"}},{{"start":9500,"value":"All"}}],
              "cueLine":[{},{},{},{},{},{}]}}]"#,
            cue(0, "c", 2_000, "(ooh)"), cue(0, "a", 1_000, "Hey"), cue(1, "a", 4_000, "Oh"), cue(1, "b", 4_500, "Ah"), cue(2, "c", 8_000, "(la)"), cue(3, "d", 9_500, "All"),
        ));
        assert_eq!(shapes(&l), [(1_000, "Hey", "(ooh)", 3_500), (4_000, "Oh", "", 5_500), (4_500, "Ah", "", 6_000), (8_000, "(la)", "", 9_500), (9_500, "All", "", 11_000)]);
        assert_eq!(l.lines.iter().map(|x| (x.voice, x.background)).collect::<Vec<_>>(), [(0, false), (0, false), (1, false), (1, true), (2, false)]);
    }
}
