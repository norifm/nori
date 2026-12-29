//! Word-by-word layout of the active lyric line, as Android's SungText draws it: a feathered fill, each
//! word lifting while sung, held notes swelling. Slint cannot vary colour or offset within one text, so
//! each piece is drawn as its whole row with the ink of the other pieces left out. Drawn alone, a piece
//! could take another font (a bracket Inter has not) and would lose its kerning, so the line would change
//! as it goes between one text and its pieces. Slint's own shaping says where on the row each piece is.

use i_slint_core::graphics::FontRequest;
use i_slint_core::lengths::LogicalLength;
use i_slint_core::textlayout::sharedparley::{place_text, text_line_height, PlacedCluster};
use nori_core::{LyricLine, LyricWord};
use nori_look::lyrics::{GLOW_FADE_MS, HELD_MS, RISE_MIN_MS, SETTLE_MS};

use crate::LyricPiece;

/// A laid-out piece: a timed word (`word` is its index) or the text between words.
struct Placed {
    row_text: slint::SharedString,
    /// The part of the row it inks: its own width, and on to the line's edge from the row's first and last piece,
    /// whose outer letters may lean out.
    ink: (f32, f32),
    /// Span in the line's text, UTF-16 units.
    start: u32,
    end: u32,
    x: f32,
    row: u32,
    w: f32,
    word: Option<usize>,
}

/// What of a line is laid out: what is sung, or the backing vocals sung over it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Lead,
    Backing,
}

impl Part {
    /// The part's text and its word times.
    pub fn of(self, line: &LyricLine) -> (&str, &[LyricWord]) {
        match self {
            Part::Lead => (&line.text, &line.words),
            Part::Backing => (&line.backing, &line.backing_words),
        }
    }
}

/// A line laid out at one size and width.
pub struct Laid {
    key: (usize, Part, u32, u32),
    pieces: Vec<Placed>,
    row_h: f32,
    /// Read from the right: the fill runs that way too.
    rtl: bool,
}

/// What app.slint sets its text in (`Type.body`).
const BODY: &str = "Inter Variable";

/// The window's own fonts, to place a line's pieces by the shaping that draws it.
#[derive(Clone)]
pub struct Faces(i_slint_core::SlintContext);

impl Faces {
    pub fn of(window: &slint::Window) -> Faces {
        Faces(i_slint_core::window::WindowInner::from_pub(window).context().clone())
    }

    /// Backing vocals, alone on their line or sung over it, are drawn lighter.
    fn request(line: &LyricLine, part: Part, size: f32) -> FontRequest {
        let weight = if line.background || part == Part::Backing { 400 } else { 700 };
        FontRequest { family: Some(BODY.into()), weight: Some(weight), pixel_size: Some(LogicalLength::new(size)), ..Default::default() }
    }

    fn place(&self, request: &FontRequest, text: &str) -> Vec<PlacedCluster> {
        place_text(&mut self.0.font_context().borrow_mut(), request.clone(), text)
    }

    fn row_height(&self, request: &FontRequest, size: f32) -> f32 {
        text_line_height(&mut self.0.font_context().borrow_mut(), request, None).map_or(size * 1.21, |h| h.get())
    }
}

/// The left and right edges of the characters of `row` in `from..to` (bytes); None without any.
fn edges(row: &[PlacedCluster], from: usize, to: usize) -> Option<(f32, f32)> {
    row.iter().filter(|c| (from..to).contains(&c.start)).fold(None, |e: Option<(f32, f32)>, c| {
        let (l, r) = e.unwrap_or((f32::MAX, f32::MIN));
        Some((l.min(c.x), r.max(c.x + c.width)))
    })
}

/// Whether a line can wrap directly around `c` without a space (CJK ideographs and kana; Hangul wraps at spaces).
fn is_breakable_cjk(c: char) -> bool {
    matches!(c as u32, 0x3000..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF | 0x20000..=0x2FFFD)
}

fn units(s: &str) -> u32 {
    s.encode_utf16().count() as u32
}

/// Byte offset of UTF-16 unit `u` in `s`.
fn byte_at(s: &str, u: u32) -> usize {
    let mut n = 0;
    for (i, c) in s.char_indices() {
        if n >= u {
            return i;
        }
        n += c.len_utf16() as u32;
    }
    s.len()
}

/// How much narrower than its view a line is wrapped, so the window never breaks its rows again.
const SLACK: f32 = 2.0;

/// The least between two places of a piece's fill, of the line's width: far under a pixel.
const APART: f32 = 0.00001;

/// Lays out `part` of line `index` at `size` px within `width`, wrapping at spaces like the text does; the
/// second voice's rows end at the right edge, as its text is aligned.
pub fn lay(faces: &Faces, index: usize, line: &LyricLine, part: Part, size: f32, width: f32) -> Laid {
    let key = (index, part, size.to_bits(), width.to_bits());
    let font = Faces::request(line, part, size);
    let (text, words) = part.of(line);
    let total = units(text);
    // Cut at word edges: one piece per timed word, plus the gaps.
    let mut cuts: Vec<(u32, u32, Option<usize>)> = Vec::new();
    let mut at = 0;
    let mut words: Vec<(usize, &LyricWord)> = words.iter().enumerate().filter(|(_, w)| w.start < w.end && w.end <= total).collect();
    words.sort_by_key(|(_, w)| w.start);
    for (k, w) in words {
        if w.start < at {
            continue;
        }
        if w.start > at {
            cuts.push((at, w.start, None));
        }
        cuts.push((w.start, w.end, Some(k)));
        at = w.end;
    }
    if at < total {
        cuts.push((at, total, None));
    }
    // Split at spaces so wrapping can break there; a space stays with the piece before it.
    let mut parts: Vec<(u32, u32, Option<usize>)> = Vec::new();
    for (s, e, k) in cuts {
        let piece = &text[byte_at(text, s)..byte_at(text, e)];
        let mut from = s;
        let mut u = s;
        let mut chars = piece.chars().peekable();
        while let Some(c) = chars.next() {
            u += c.len_utf16() as u32;
            if c.is_whitespace() && chars.peek().is_some_and(|n| !n.is_whitespace()) {
                parts.push((from, u, k));
                from = u;
            }
        }
        if from < e {
            parts.push((from, e, k));
        }
    }
    // Greedy wrap by runs between spaces (and between CJK pieces, which carry no spaces).
    let bytes = |s: u32, e: u32| byte_at(text, s)..byte_at(text, e);
    let whole = faces.place(&font, text);
    let wide = |r: std::ops::Range<usize>| edges(&whole, r.start, r.end).map_or(0.0, |(l, r)| r - l);
    // The parts of each row.
    let mut rows: Vec<std::ops::Range<usize>> = Vec::new();
    let mut x = 0.0;
    let mut i = 0;
    while i < parts.len() {
        let mut j = i;
        loop {
            let (s, e, _) = parts[j];
            let t = &text[bytes(s, e)];
            let next_cjk = parts.get(j + 1).is_some_and(|&(ns, ne, _)| text[bytes(ns, ne)].starts_with(is_breakable_cjk));
            if t.ends_with(char::is_whitespace) || t.ends_with(is_breakable_cjk) || next_cjk || j + 1 == parts.len() {
                break;
            }
            j += 1;
        }
        let run = bytes(parts[i].0, parts[j].1);
        let inked = run.start..run.start + text[run.clone()].trim_end().len();
        match rows.last_mut() {
            Some(row) if x == 0.0 || x + wide(inked.clone()) <= width - SLACK => row.end = j + 1,
            _ => {
                x = 0.0;
                rows.push(i..j + 1);
            }
        }
        x += wide(run);
        i = j + 1;
    }
    // Each row placed as the text drawn on it, which ends before the space the line broke at.
    let mut pieces = Vec::new();
    for (row, of) in rows.iter().enumerate() {
        let from = byte_at(text, parts[of.start].0);
        let drawn = text[from..byte_at(text, parts[of.end - 1].1)].trim_end();
        let own = (drawn.len() < text.len()).then(|| faces.place(&font, drawn));
        let placed = own.as_ref().unwrap_or(&whole);
        let right = if line.voice == 1 { edges(placed, 0, drawn.len()).map_or(0.0, |(_, r)| width - r) } else { 0.0 };
        let row_text = slint::SharedString::from(drawn);
        let (start, end) = edges(placed, 0, drawn.len()).unwrap_or_default();
        for &(s, e, word) in &parts[of.clone()] {
            let at = bytes(s, e);
            let (a, b) = (at.start - from, (at.end - from).min(drawn.len()));
            let Some((l, r)) = (a < b).then(|| edges(placed, a, b)).flatten() else { continue };
            let ink = (if l <= start { 0.0 } else { l + right }, if r >= end { width } else { r + right });
            pieces.push(Placed { row_text: row_text.clone(), ink, start: s, end: e, x: l + right, row: row as u32, w: r - l, word });
        }
    }
    let rtl = whole.iter().filter(|c| c.rtl).count() * 2 > whole.len();
    Laid { key, pieces, row_h: faces.row_height(&font, size), rtl }
}

fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Lift of a word, 0..1: rises while sung (over at least `RISE_MIN_MS`), settles over `SETTLE_MS` after.
fn lift(w: &LyricWord, ms: i64) -> f32 {
    if ms <= w.start_ms {
        return 0.0;
    }
    let up = ease((ms - w.start_ms) as f32 / (w.end_ms - w.start_ms).max(RISE_MIN_MS) as f32);
    let down = if ms <= w.end_ms { 0.0 } else { ease((ms - w.end_ms) as f32 / SETTLE_MS as f32) };
    up * (1.0 - down)
}

/// Swell of a note held at least `HELD_MS`, 0..1: grows while held, fades over `GLOW_FADE_MS` after.
fn held(w: &LyricWord, ms: i64) -> f32 {
    let long = w.end_ms - w.start_ms;
    if long < HELD_MS || ms <= w.start_ms {
        return 0.0;
    }
    if ms < w.end_ms {
        ease((ms - w.start_ms) as f32 / long as f32)
    } else {
        1.0 - ease((ms - w.end_ms) as f32 / GLOW_FADE_MS as f32)
    }
}

/// The pieces of `words`' text at `ms` with the fill `sung` UTF-16 units in: alpha `lit` before it, `dim`
/// after, over a `feather` px edge.
pub fn frame(laid: &Laid, words: &[LyricWord], sung: f32, ms: i64, lit: f32, dim: f32, feather: f32) -> Vec<LyricPiece> {
    // How far along its row, as it is read, a piece starts.
    let along = |p: &Placed| if laid.rtl { -(p.x + p.w) } else { p.x };
    // Row and place of the fill edge.
    let (row_s, x_s) = laid
        .pieces
        .iter()
        .find(|p| sung < p.end as f32)
        .map(|p| (p.row, along(p) + p.w * ((sung - p.start as f32) / (p.end - p.start).max(1) as f32).clamp(0.0, 1.0)))
        .unwrap_or((u32::MAX, f32::MAX));
    let alpha = |row: u32, x: f32| {
        if row < row_s {
            lit
        } else if row > row_s {
            dim
        } else {
            let t = ((x - (x_s - feather / 2.0)) / feather).clamp(0.0, 1.0);
            lit + (dim - lit) * t
        }
    };
    laid.pieces
        .iter()
        .map(|p| {
            let w = p.w.max(1.0);
            let x = along(p);
            let a = ((x_s - feather / 2.0 - x) / w).clamp(0.0, 1.0);
            let b = ((x_s + feather / 2.0 - x) / w).clamp(0.0, 1.0);
            let ink = [alpha(p.row, x), alpha(p.row, x + a * w), alpha(p.row, x + b * w), alpha(p.row, x + w)];
            let ([a0, aa, ab, a1], a, b) = if laid.rtl { ([ink[3], ink[2], ink[1], ink[0]], 1.0 - b, 1.0 - a) } else { (ink, a, b) };
            let word = p.word.and_then(|k| words.get(k));
            let width = f32::from_bits(laid.key.3);
            let (from, to) = (p.ink.0 / width, p.ink.1 / width);
            // No two places of the fill coincide: what is drawn where several do hangs on how they round.
            let a = ((p.x + a * p.w) / width).min(to - 3.0 * APART).max(from + APART);
            let b = ((p.x + b * p.w) / width).min(to - APART).max(a + APART);
            LyricPiece {
                row: p.row_text.clone(),
                from,
                to,
                x: p.x,
                y: p.row as f32 * laid.row_h,
                w: p.w,
                a,
                b,
                a0,
                aa,
                ab,
                a1,
                lift: word.map_or(0.0, |w| lift(w, ms)),
                swell: word.map_or(0.0, |w| held(w, ms)),
            }
        })
        .collect()
}

impl Laid {
    pub fn is_for(&self, index: usize, part: Part, size: f32, width: f32) -> bool {
        self.key == (index, part, size.to_bits(), width.to_bits())
    }

    /// `text` (the line laid) with a line end at each of its row breaks (replacing the space where a break
    /// fell on one, inserting a line end where CJK wrapped without a space): drawn so, a line takes the rows
    /// its pieces take, sung or not.
    pub fn rows(&self, text: &str) -> String {
        let mut at = Vec::new();
        for pair in self.pieces.windows(2) {
            if pair[1].row > pair[0].row {
                at.push(pair[1].start);
            }
        }
        let mut out = String::with_capacity(text.len() + at.len());
        let mut units = 0u32;
        for c in text.chars() {
            let next = units + c.len_utf16() as u32;
            if at.contains(&units) && !out.ends_with('\n') {
                out.push('\n');
            }
            if at.contains(&next) && c.is_whitespace() {
                out.push('\n');
            } else {
                out.push(c);
            }
            units = next;
        }
        out
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn line() -> LyricLine {
        let w = |start_ms, end_ms, start, end| LyricWord { start_ms, end_ms, start, end };
        // "won" and "der" are one word sung in two syllables.
        LyricLine { start_ms: 0, end_ms: 3000, text: "I wonder why".into(), words: vec![w(0, 500, 0, 1), w(500, 900, 2, 5), w(900, 1400, 5, 8), w(1400, 3000, 9, 12)], ..Default::default() }
    }

    /// The fonts of a window as the app opens it.
    pub(crate) fn faces() -> Faces {
        Faces::of(slint::ComponentHandle::window(&crate::app::search_tests::rig(400.0, 300.0, true).ui))
    }

    /// The words a piece of `line` inks.
    fn own<'a>(line: &'a LyricLine, p: &Placed) -> &'a str {
        &line.text[byte_at(&line.text, p.start)..byte_at(&line.text, p.end)]
    }

    #[test]
    fn line_breaks() {
        let line = line();
        let l = lay(&faces(), 0, &line, Part::Lead, 20.0, 1000.0);
        let texts: Vec<&str> = l.pieces.iter().map(|p| own(&line, p)).collect();
        assert_eq!(texts, ["I", " ", "won", "der", " ", "why"]);
        assert_eq!(l.pieces.iter().map(|p| p.row).max(), Some(0));
        assert!(l.pieces.windows(2).all(|w| w[1].x > w[0].x));

        // Narrow line wraps at spaces.
        let l = lay(&faces(), 0, &line, Part::Lead, 20.0, 40.0);
        assert!(l.pieces.iter().map(|p| p.row).max().unwrap_or(0) > 0);
        assert!(l.pieces.iter().filter(|p| p.x == 0.0).all(|p| !own(&line, p).starts_with(' ')));
    }

    #[test]
    fn the_second_voice_ends_its_rows_at_the_right_edge() {
        let line = LyricLine { voice: 1, ..line() };
        for width in [1000.0, 60.0] {
            let l = lay(&faces(), 0, &line, Part::Lead, 20.0, width);
            for row in 0..=l.pieces.iter().map(|p| p.row).max().unwrap() {
                let end = l.pieces.iter().filter(|p| p.row == row).map(|p| p.x + p.w).fold(0.0, f32::max);
                assert!((end - width).abs() < 0.01, "row {row} at width {width} ends at {end}");
            }
        }
    }

    /// A line drawn as rows breaks where its pieces wrap: the space before each row's first piece is a line
    /// end, and the text is the line's otherwise.
    #[test]
    fn rows_break_where_the_pieces_wrap() {
        let line = line();
        let wide = lay(&faces(), 0, &line, Part::Lead, 20.0, 1000.0);
        assert_eq!(wide.rows(&line.text), "I wonder why");
        let narrow = lay(&faces(), 0, &line, Part::Lead, 20.0, 40.0);
        let rows = narrow.rows(&line.text);
        let starts: Vec<u32> = narrow.pieces.iter().filter(|p| p.x == 0.0).map(|p| p.start).collect();
        let mut at = 0;
        let row_starts: Vec<u32> = rows.split('\n').map(|r| { let s = at; at += units(r) + 1; s }).collect();
        assert!(starts.len() > 1);
        assert_eq!(row_starts, starts, "each row starts where the layout starts one");
        assert_eq!(rows.replace('\n', " "), line.text);
    }

    #[test]
    fn frames_share_the_piece_text() {
        let line = line();
        let l = lay(&faces(), 0, &line, Part::Lead, 20.0, 1000.0);
        let (a, b) = (frame(&l, &line.words, 1.0, 100, 1.0, 0.3, 4.0), frame(&l, &line.words, 6.0, 900, 1.0, 0.3, 4.0));
        assert_eq!(l.pieces.len(), 6);
        for pieces in [a, b] {
            assert_eq!(pieces.len(), l.pieces.len());
            for (drawn, laid) in pieces.iter().zip(&l.pieces) {
                assert_eq!(drawn.row.as_ptr(), laid.row_text.as_ptr(), "the frame reuses {:?}", laid.row_text);
            }
        }
    }

    #[test]
    fn sung_words() {
        let w = LyricWord { start_ms: 1000, end_ms: 1500, start: 0, end: 3 };
        assert_eq!(lift(&w, 900), 0.0);
        assert!(lift(&w, 1400) > 0.5);
        assert_eq!(lift(&w, 1500 + SETTLE_MS), 0.0);
        let long = LyricWord { start_ms: 0, end_ms: HELD_MS + 100, start: 0, end: 3 };
        assert!(held(&long, HELD_MS) > 0.5);
        assert_eq!(held(&w, 1200), 0.0);

        // Fill is lit behind and dim ahead.
        let line = line();
        let l = lay(&faces(), 0, &line, Part::Lead, 20.0, 1000.0);
        let f = frame(&l, &line.words, 6.0, 1000, 1.0, 0.3, 4.0);
        assert_eq!(f.first().map(|p| p.a0), Some(1.0));
        assert_eq!(f.last().map(|p| p.a1), Some(0.3));
    }

    /// Japanese and Korean active lyric pieces measure full-width (via fallback or em width), never Inter's
    /// narrow missing-glyph box, and space-free CJK lines wrap cleanly with `\n` inserted in `rows()`.
    #[test]
    fn cjk_lyrics_measure_full_width_and_wrap() {
        let faces = faces();
        let size = 24.0;
        let w = |s, e| LyricWord { start_ms: s as i64 * 100, end_ms: e as i64 * 100, start: s, end: e };
        let ja = LyricLine {
            start_ms: 0,
            end_ms: 2000,
            text: "君のことが好きだよ".into(),
            words: vec![w(0, 1), w(1, 2), w(2, 4), w(4, 5), w(5, 7), w(7, 9)],
            ..Default::default()
        };
        // A machine with no Japanese font draws the box of a missing letter, which is as narrow as Latin ones.
        let advance = |text: &str| faces.place(&Faces::request(&ja, Part::Lead, size), text)[0].width;
        if advance("君") == advance("\u{F0000}") {
            return;
        }
        let laid_ja = lay(&faces, 0, &ja, Part::Lead, size, 1000.0);
        for p in &laid_ja.pieces {
            let text: String = ja.text.chars().skip(p.start as usize).take((p.end - p.start) as usize).collect();
            let chars = text.chars().count() as f32;
            assert!(p.w >= chars * size * 0.85, "piece {:?} width {} too narrow for {} full-width chars at {}px", text, p.w, chars, size);
        }
        let ko = LyricLine {
            start_ms: 0,
            end_ms: 2000,
            text: "사랑해요 너를".into(),
            words: vec![w(0, 4), w(5, 7)],
            ..Default::default()
        };
        let laid_ko = lay(&faces, 0, &ko, Part::Lead, size, 1000.0);
        assert!(laid_ko.pieces[0].w >= 4.0 * size * 0.85, "Korean piece width {} too narrow", laid_ko.pieces[0].w);

        // Space-free Japanese wraps within a narrow width and `rows` inserts line breaks at those boundaries.
        let narrow = lay(&faces, 0, &ja, Part::Lead, size, 100.0);
        assert!(narrow.pieces.iter().map(|p| p.row).max().unwrap_or(0) > 0, "Japanese line wraps");
        let rows = narrow.rows(&ja.text);
        assert!(rows.contains('\n'), "rows inserts newline on CJK wrap: {rows:?}");
        assert_eq!(rows.replace('\n', ""), ja.text);
    }

}
