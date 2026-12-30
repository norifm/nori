//! Lyrics state for the current song: the core's pick and the `nori_look::lyrics` clock that says which
//! line is active and when to check again.

use nori_core::lyrics_sources::LyricsOrigin;
use nori_core::race::LyricsPick;
use nori_look::lyrics::LyricClock;
use slint::{ModelRc, SharedString, VecModel};

use crate::sung::{self, Faces, Laid, Part};
use crate::{LyricPiece, SungLine};

/// In a duet, the room each voice leaves clear on the far side, so two singers read as a conversation.
const DUET_LANE: f32 = 48.0;
/// Backing vocals' size against their line's (app.slint draws them so).
const BACKING_SIZE: f32 = 0.72;
/// Sung backing vocals are the ink at this alpha, as app.slint draws them.
const BACKING_LIT: f32 = 0.7;
/// What is not sung yet is the ink at this alpha, as app.slint draws unsung lines.
const UNSUNG: f32 = 0.36;

pub struct SongLyrics {
    pick: LyricsPick,
    clock: LyricClock,
    faces: Option<Faces>,
    /// Lines as last laid out, per view (side panel, Now Playing) and part (lead, backing): the one sung and
    /// the one just left, which follow each other, by whether they are odd.
    laid: [[[Option<Laid>; 2]; 2]; 2],
    /// The width every line was last broken into rows at, per view.
    rows_at: [Option<f32>; 2],
}

impl SongLyrics {
    pub fn new(pick: LyricsPick, position_ms: i64, faces: Option<Faces>) -> SongLyrics {
        let clock = nori_core::look::clock_on(&pick.lyrics, position_ms);
        SongLyrics { pick, clock, faces, laid: Default::default(), rows_at: [None, None] }
    }

    pub fn lines(&self) -> ModelRc<SungLine> {
        let lines = self.pick.lyrics.lines.iter().map(|l| SungLine {
            text: l.text.as_str().into(),
            backing: l.backing.as_str().into(),
            right: l.voice == 1,
            background: l.background,
        });
        ModelRc::new(VecModel::from(lines.collect::<Vec<_>>()))
    }

    /// The room every line leaves clear on its far side: a duet's lane, else none.
    pub fn lane(&self) -> f32 {
        if self.pick.lyrics.lines.iter().any(|l| l.voice == 1) { DUET_LANE } else { 0.0 }
    }

    pub fn pick(&self) -> &LyricsPick {
        &self.pick
    }

    pub fn synced(&self) -> bool {
        self.pick.lyrics.synced
    }

    pub fn is_empty(&self) -> bool {
        self.pick.lyrics.lines.is_empty()
    }

    /// Source credit, a plugin's service by `plugin_name`; empty for the server's own lyrics.
    pub fn credit(&self, plugin_name: &dyn Fn(&str) -> String) -> String {
        match &self.pick.origin {
            LyricsOrigin::Server => String::new(),
            other => crate::words::lyrics_credit(&crate::words::lyrics_origin(other, plugin_name)),
        }
    }

    /// State at `position_ms`: active line, the one settling after it, and when to call again. `shown`: a
    /// view shows the lyrics; without one nothing is waited for. `frame_ms`: what a drawn frame lasts.
    pub fn advance(&self, position_ms: i64, shown: bool, sweep: bool, force: bool, frame_ms: u64) -> Now {
        let step = self.clock.advance(position_ms, shown && sweep, true, force);
        let sweeping = sweep && self.clock.timing().sweeps();
        let wait = if shown { self.clock.wait_ms(&step, sweep, frame_ms) } else { None };
        let (active, ms) = (step.frame.active, self.clock.shown_ms());
        // The slint page lights a run of lines: those held right before the lit one.
        let lit_from = active - self.clock.held().trailing_ones() as i32;
        let before = usize::try_from(active - 1).ok().filter(|&i| sweeping && !self.clock.timing().settled(i, ms));
        Now { active, lit_from, leaving: before.map_or(-1, |i| i as i32), glide_ms: step.frame.glide_ms, sweeping, wait, ms }
    }

    /// The pieces of `line`'s `part` at `ms` ([`Now::ms`]) for `view` (0 side panel, 1 Now Playing), the line
    /// drawn at `size` within `width`; re-laid only when line, size or width
    /// change. Empty when there is no such line or part.
    pub fn pieces(&mut self, view: usize, part: Part, line: i32, ms: i64, size: f32, width: f32) -> Vec<LyricPiece> {
        let Some(faces) = &self.faces else { return Vec::new() };
        let width = width - self.lane();
        let Some((i, line)) = usize::try_from(line).ok().and_then(|i| self.pick.lyrics.lines.get(i).map(|l| (i, l))) else { return Vec::new() };
        let (text, words) = part.of(line);
        if text.is_empty() {
            return Vec::new();
        }
        let timing = self.clock.timing();
        let (size, sung, lit) = match part {
            Part::Lead => (size, timing.sung_offset(i, ms), 1.0),
            Part::Backing => (size * BACKING_SIZE, timing.backing_sung(i, ms), BACKING_LIT),
        };
        let slot = &mut self.laid[view][part as usize][i % 2];
        if !slot.as_ref().is_some_and(|l| l.is_for(i, part, size, width)) {
            *slot = Some(sung::lay(faces, i, line, part, size, width));
        }
        slot.as_ref().map_or_else(Vec::new, |l| sung::frame(l, words, sung, ms, lit, UNSUNG, size * 0.6))
    }

    /// Every line and its backing vocals broken into the rows their pieces take for `view` at `size` within
    /// `width`, when that width is new; None when the lines are already so, or there is no face to measure in.
    pub fn rows(&mut self, view: usize, size: f32, width: f32) -> Option<[ModelRc<SharedString>; 2]> {
        let faces = self.faces.as_ref()?;
        let width = width - self.lane();
        if self.rows_at[view] == Some(width) {
            return None;
        }
        self.rows_at[view] = Some(width);
        let lines = &self.pick.lyrics.lines;
        let rows = |part: Part, size: f32| {
            let rows = lines.iter().enumerate().map(|(i, l)| SharedString::from(sung::lay(faces, i, l, part, size, width).rows(part.of(l).0)));
            ModelRc::new(VecModel::from(rows.collect::<Vec<_>>()))
        };
        Some([rows(Part::Lead, size), rows(Part::Backing, size * BACKING_SIZE)])
    }

    /// Seek target for a click on `line`.
    pub fn tap(&self, line: usize) -> i64 {
        self.clock.tap(line)
    }
}

/// Lyrics state at one moment ([`SongLyrics::advance`]).
pub struct Now {
    pub active: i32,
    /// The first line lit with it: before it while others are still sung too, else the same.
    pub lit_from: i32,
    /// The line sung just before, while it is still sung or its last words settle; else -1.
    pub leaving: i32,
    pub glide_ms: i32,
    /// Word-by-word fill: the active line is drawn by its [`SongLyrics::pieces`].
    pub sweeping: bool,
    pub wait: Option<u64>,
    /// The lyric time shown.
    pub ms: i64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use nori_core::{LyricLine, LyricWord, Lyrics};

    fn pick() -> LyricsPick {
        let line = |start_ms, end_ms, text: &str| LyricLine { start_ms, end_ms, text: text.into(), ..Default::default() };
        let lyrics = Lyrics { synced: true, word_timed: false, lines: vec![line(1000, 2000, "one"), line(3000, 4000, "two")], ..Default::default() };
        LyricsPick { lyrics, origin: LyricsOrigin::Server }
    }

    #[test]
    fn lyric_lines() {
        let l = SongLyrics::new(pick(), 0, None);
        assert_eq!(l.advance(1500, true, true, true, 16).active, 0);
        assert_eq!(l.advance(3500, true, true, true, 16).active, 1);
        let wait = l.advance(2500, true, true, true, 16).wait;
        assert!(wait.is_some_and(|ms| ms <= 500), "the next line is due at 3000");

        // Timed words fill the line.
        let word = |start_ms, end_ms, start, end| LyricWord { start_ms, end_ms, start, end };
        let line = LyricLine { start_ms: 1000, end_ms: 3000, text: "one two".into(), words: vec![word(1000, 2000, 0, 3), word(2000, 3000, 4, 7)], ..Default::default() };
        let next = LyricLine { start_ms: 6000, end_ms: 7000, text: "three".into(), words: vec![word(6000, 7000, 0, 5)], ..Default::default() };
        let lyrics = Lyrics { synced: true, word_timed: true, lines: vec![line, next], ..Default::default() };
        let l = SongLyrics::new(LyricsPick { lyrics, origin: LyricsOrigin::Server }, 0, None);
        let now = l.advance(2500, true, true, true, 16);
        assert!(now.sweeping);
        assert!(now.wait.is_some_and(|ms| ms <= 16), "a word is filling");

        let lines = l.advance(2500, true, false, true, 16);
        assert_eq!((lines.active, lines.sweeping), (now.active, false));
        assert!(lines.wait.is_some_and(|ms| ms > 16), "no word animation timer");
        let next = l.advance(6500, true, false, false, 16);
        assert_eq!((next.active, next.sweeping), (1, false), "server words follow whole lines too");
        assert!(l.advance(6500, true, true, true, 16).sweeping, "the server's word times are still available");

        // Left as its last word ends, a line keeps its pieces until that word has settled.
        let close = |start_ms, end_ms| LyricLine { start_ms, end_ms, text: "oh".into(), words: vec![word(start_ms, end_ms, 0, 2)], ..Default::default() };
        let lyrics = Lyrics { synced: true, word_timed: true, lines: vec![close(1000, 2000), close(2000, 4000)], ..Default::default() };
        let c = SongLyrics::new(LyricsPick { lyrics, origin: LyricsOrigin::Server }, 0, None);
        let at = |ms, sweep| { let n = c.advance(ms, true, sweep, true, 16); (n.active, n.leaving) };
        assert_eq!([at(1990, true), at(2100, true), at(2600, true), at(2100, false)], [(0, -1), (1, 0), (1, -1), (1, -1)]);

        // A line still sung over the next one keeps its pieces and stays lit with it.
        let lyrics = Lyrics { synced: true, word_timed: true, lines: vec![close(1000, 5000), close(2000, 6000)], ..Default::default() };
        let d = SongLyrics::new(LyricsPick { lyrics, origin: LyricsOrigin::Server }, 0, None);
        let at = |ms, sweep| { let n = d.advance(ms, true, sweep, true, 16); (n.active, n.lit_from, n.leaving) };
        assert_eq!([at(4000, true), at(4000, false), at(5700, true)], [(1, 0, 0), (1, 0, -1), (1, 1, -1)]);

        // With no view showing the lyrics, nothing is waited for.
        assert_eq!(l.advance(2500, false, true, true, 16).wait, None);
    }

    /// Backing vocals sung over a line fill as they are sung, apart from the line's own words.
    #[test]
    fn backing_vocals_fill_as_they_are_sung() {
        let word = |start_ms, end_ms, start, end| LyricWord { start_ms, end_ms, start, end };
        let line = LyricLine {
            start_ms: 1000,
            end_ms: 3000,
            text: "one two".into(),
            words: vec![word(1000, 2000, 0, 3), word(2000, 3000, 4, 7)],
            backing: "(oh oh)".into(),
            backing_words: vec![word(1000, 1200, 0, 3), word(2600, 3000, 4, 7)],
            ..Default::default()
        };
        let lyrics = Lyrics { synced: true, word_timed: true, lines: vec![line], ..Default::default() };
        let mut l = SongLyrics::new(LyricsPick { lyrics, origin: LyricsOrigin::Server }, 0, Some(crate::sung::tests::faces()));
        let now = l.advance(1500, true, true, true, 16);
        let lead = l.pieces(0, Part::Lead, now.active, now.ms, 22.0, 300.0);
        let backing = l.pieces(0, Part::Backing, now.active, now.ms, 22.0, 300.0);
        assert_eq!(backing.len(), 3, "(oh, the space and oh)");
        assert_eq!((backing[0].a0, backing[2].a1), (0.7, 0.36), "the first sung, the second not yet");
        assert_eq!((lead[0].a0, lead[0].a1), (1.0, 0.36), "the lead is part way through its first word");
    }

}
