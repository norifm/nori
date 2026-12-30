//! The sink's tape: the input its chain was given while the track may still be asked to play what came of it,
//! and the places the chain was at in it now and then. A sound change starts where the track can still
//! change, made by a new chain that goes on from the last place before there ([`crate::render`]).

use std::collections::VecDeque;

use crate::render::Place;
use crate::stage::SongFacts;
use std::sync::Arc;

/// Input frames between kept places: the most that is run for nothing, besides the warm-up, to reach a splice.
pub(crate) const MARK_FRAMES: u64 = 2048;

/// Input as offered: its first frame, song frames per frame, timeline position (µs) of that frame,
/// the gain the chain applies to it (1 when the samples are at their level), and what the stages read
/// of its song.
#[derive(Debug, Clone, PartialEq)]
pub struct Piece {
    pub frame: u64,
    pub pace: f64,
    pub pts: i64,
    pub gain: f32,
    pub song: Arc<SongFacts>,
}

/// A place the chain was at, and the song frames of the input before it since the flush.
#[derive(Debug, Clone, Copy)]
pub struct Mark {
    pub place: Place,
    pub media: f64,
}

/// Input kept since the flush, from the oldest mark the track may still need. A ring in which each
/// piece lies in one run: a piece that would cross its end starts at its beginning instead.
#[derive(Default)]
pub struct Kept {
    bytes: Vec<u8>,
    /// Where frame `first` is.
    head: usize,
    first: u64,
    /// The frame after the last kept.
    end: u64,
    frame_bytes: usize,
    /// Each piece and where its first frame is.
    pieces: VecDeque<(Piece, usize)>,
    /// The first frame kept from the ring's beginning while older ones lie after it.
    wrap: Option<u64>,
    marks: VecDeque<Mark>,
}

impl Kept {
    /// Forgets everything; frames count from `first`, `frame_bytes` each. Makes room for `frames` of
    /// input and their marks at once, rather than growing on the buffer path.
    pub fn restart(&mut self, first: u64, frame_bytes: usize, frames: u64) {
        self.head = 0;
        self.first = first;
        self.end = first;
        self.frame_bytes = frame_bytes.max(1);
        self.pieces.clear();
        self.wrap = None;
        self.marks.clear();
        let room = frames as usize * self.frame_bytes;
        // Exactly the room asked for: after a song of a higher rate, one of a lower gives the rest back.
        if self.bytes.len() != room {
            self.bytes = vec![0; room];
        }
        let marks = (frames / MARK_FRAMES) as usize + 8;
        self.marks.reserve(marks);
    }

    /// Bytes held for the input, used or not.
    #[cfg(test)]
    pub(crate) fn held(&self) -> usize {
        self.bytes.capacity()
    }

    /// The first frame kept.
    pub fn first(&self) -> u64 {
        self.first
    }

    /// The frame after the last kept.
    pub fn end(&self) -> u64 {
        self.end
    }

    /// Keeps `input` at the end.
    pub fn keep(&mut self, input: &[u8], pace: f64, pts: i64, gain: f32, song: &Arc<SongFacts>) {
        let frame = self.end;
        let at = self.room(input.len());
        self.bytes[at..at + input.len()].copy_from_slice(input);
        self.pieces.push_back((Piece { frame, pace, pts, gain, song: song.clone() }, at));
        self.end += (input.len() / self.frame_bytes) as u64;
    }

    /// Where `n` more bytes go: after the last piece, or at the ring's beginning when they fit there
    /// before the oldest frame kept. A ring too small grows.
    fn room(&mut self, n: usize) -> usize {
        let Some((last, at)) = self.pieces.back() else {
            self.head = 0;
            self.wrap = None;
            if self.bytes.len() < n {
                self.bytes.resize(n, 0);
            }
            return 0;
        };
        let tail = at + (self.end - last.frame) as usize * self.frame_bytes;
        match self.wrap {
            None if tail + n <= self.bytes.len() => tail,
            None if n <= self.head => {
                self.wrap = Some(self.end);
                0
            }
            Some(_) if tail + n <= self.head => tail,
            _ => self.grow(n),
        }
    }

    /// Makes room for `frames` of input at once, what is kept staying: the same sound is to be made of more.
    pub fn make_room(&mut self, frames: u64) {
        let room = frames as usize * self.frame_bytes;
        if self.pieces.is_empty() {
            self.bytes.resize(room.max(self.bytes.len()), 0);
        } else if room > self.bytes.len() {
            self.move_to(room, 0);
        }
    }

    /// A larger ring, with room for `n` more bytes; returns where they go. [`Kept::restart`] and
    /// [`Kept::make_room`] make the room there is need for, so this is for a track reaching back further
    /// than it said.
    fn grow(&mut self, n: usize) -> usize {
        self.move_to(self.bytes.len() * 2, n)
    }

    /// Moves what is kept into a ring of `len` bytes, or as many as it and `n` more need, in order from
    /// its beginning; returns where the next go.
    fn move_to(&mut self, len: usize, n: usize) -> usize {
        let fb = self.frame_bytes;
        let (first, first_at) = self.pieces.front().map(|(p, at)| (p.frame, *at)).expect("pieces kept");
        let lead = (self.first - first) as usize * fb;
        let held = lead + (self.end - self.first) as usize * fb;
        let mut bytes = vec![0; len.max(held + n)];
        let mut to = 0;
        for k in 0..self.pieces.len() {
            let (p, at) = &self.pieces[k];
            let end = self.pieces.get(k + 1).map_or(self.end, |(n, _)| n.frame);
            let skip = if k == 0 { lead } else { 0 };
            let len = (end - p.frame) as usize * fb;
            bytes[to + skip..to + len].copy_from_slice(&self.bytes[at + skip..at + len]);
            self.pieces[k].1 = to;
            to += len;
        }
        debug_assert_eq!(first_at + lead, self.head);
        self.bytes = bytes;
        self.head = lead;
        self.wrap = None;
        to
    }

    /// Whether a place at input frame `input` is far enough from the last kept to be kept too.
    pub(crate) fn wants_mark(&self, input: u64) -> bool {
        self.marks.back().is_none_or(|m| input >= m.place.input() + MARK_FRAMES)
    }

    /// Keeps `mark` in place of any it is not after.
    pub(crate) fn mark(&mut self, mark: Mark) {
        while self.marks.back().is_some_and(|m| m.place.input() >= mark.place.input() || m.place.made() > mark.place.made()) {
            self.marks.pop_back();
        }
        self.marks.push_back(mark);
    }

    /// Lets go of what comes more than `lead` frames before the last mark at or before output frame `out`.
    pub fn trim(&mut self, out: u64, lead: u64) {
        while self.marks.len() >= 2 && self.marks[1].place.made() <= out {
            self.marks.pop_front();
        }
        let Some(from) = self.marks.front().map(|m| m.place.input().saturating_sub(lead)) else { return };
        self.first = self.first.max(from);
        while self.pieces.len() >= 2 && self.pieces[1].0.frame <= self.first {
            self.pieces.pop_front();
        }
        if let Some((p, at)) = self.pieces.front() {
            self.head = at + (self.first - p.frame) as usize * self.frame_bytes;
            if self.wrap.is_some_and(|w| p.frame >= w) {
                self.wrap = None;
            }
        }
    }

    pub fn has_marks(&self) -> bool {
        !self.marks.is_empty()
    }

    /// The last mark that `f` holds for, or the first kept.
    pub fn mark_where(&self, f: impl Fn(&Mark) -> bool) -> Option<Mark> {
        self.marks.iter().rfind(|m| f(m)).or(self.marks.front()).copied()
    }

    /// Lets go of the marks after output frame `out`.
    pub fn forget_after(&mut self, out: u64) {
        while self.marks.back().is_some_and(|m| m.place.made() > out) {
            self.marks.pop_back();
        }
    }

    /// Lets go of the input from frame `frame` on.
    pub fn forget_from(&mut self, frame: u64) {
        while self.marks.back().is_some_and(|m| m.place.input() > frame) {
            self.marks.pop_back();
        }
        let frame = frame.clamp(self.first, self.end);
        self.end = frame;
        while self.pieces.back().is_some_and(|(p, _)| p.frame >= frame) {
            self.pieces.pop_back();
        }
        if self.wrap.is_some_and(|w| w >= frame) {
            self.wrap = None;
        }
    }

    /// Song frames of the input from frame `frame` on.
    pub fn media_from(&self, frame: u64) -> f64 {
        let (mut media, mut end) = (0.0, self.end);
        // From the last on: most ask for the end of what is kept.
        for (p, _) in self.pieces.iter().rev() {
            if end <= frame {
                break;
            }
            media += (end - p.frame.max(frame)) as f64 * p.pace;
            end = p.frame;
        }
        media
    }

    /// Song frames of the input before frame `to`, from `from` on.
    pub fn media_between(&self, from: u64, to: u64) -> f64 {
        self.media_from(from) - self.media_from(to.max(from))
    }

    /// The input frame at timeline position `pts` (as a song's frames are stamped: whole µs, rounded
    /// down) within an unstretched piece, or the end of the input.
    pub fn frame_at(&self, pts: i64, rate: u32) -> Option<u64> {
        let k = self.pieces.partition_point(|(p, _)| p.pts <= pts).checked_sub(1)?;
        let p = &self.pieces[k].0;
        let end = self.pieces.get(k + 1).map_or(self.end, |(n, _)| n.frame);
        let d = ((pts - p.pts) as f64 * rate as f64 / 1_000_000.0).round() as u64;
        (p.pace == 1.0 && p.frame + d <= end).then_some(p.frame + d)
    }

    /// The piece holding input frame `frame`, and the frame after it.
    pub fn piece(&self, frame: u64) -> Option<(Piece, u64)> {
        let k = self.pieces.partition_point(|(p, _)| p.frame <= frame).checked_sub(1)?;
        let end = self.pieces.get(k + 1).map_or(self.end, |(p, _)| p.frame);
        (frame < end).then(|| (self.pieces[k].0.clone(), end))
    }

    /// Input frames `from..to`, of one piece.
    pub fn frames(&self, from: u64, to: u64) -> &[u8] {
        let (p, at) = &self.pieces[self.pieces.partition_point(|(p, _)| p.frame <= from) - 1];
        let at = at + (from - p.frame) as usize * self.frame_bytes;
        &self.bytes[at..at + (to - from) as usize * self.frame_bytes]
    }

    /// Scales the gain of the input whose timeline position is in `pts` by `ratio`.
    pub fn rescale(&mut self, pts: std::ops::Range<i64>, ratio: f32) {
        self.pieces.iter_mut().filter(|(p, _)| pts.contains(&p.pts)).for_each(|(p, _)| p.gain *= ratio);
    }

    /// The input of the song `was` tells of is now told of by `now` (its prepared data came).
    pub fn retell(&mut self, was: &Arc<SongFacts>, now: &Arc<SongFacts>) {
        self.pieces.iter_mut().filter(|(p, _)| Arc::ptr_eq(&p.song, was)).for_each(|(p, _)| p.song = now.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(n: u64, from: u8) -> Vec<u8> {
        (0..n * 4).map(|i| from.wrapping_add(i as u8)).collect()
    }

    #[test]
    fn trimmed_to_mark_before_played() {
        let mut k = Kept::default();
        k.restart(0, 4, 0);
        for i in 0..4u64 {
            mark(&mut k, i * MARK_FRAMES);
            k.keep(&frames(MARK_FRAMES, i as u8), 1.0, i as i64 * 1000, 1.0, &crate::stage::no_facts());
        }
        k.trim(2 * MARK_FRAMES + 5, 100);
        assert_eq!(k.first(), 2 * MARK_FRAMES - 100, "nothing kept before what warms up to the mark still needed");
        assert_eq!(k.frames(2 * MARK_FRAMES, 2 * MARK_FRAMES + 1), &frames(1, 2)[..], "the input kept is the input given");
        assert_eq!(k.end(), 4 * MARK_FRAMES);
        assert_eq!(k.piece(3 * MARK_FRAMES + 1), Some((Piece { frame: 3 * MARK_FRAMES, pace: 1.0, pts: 3000, gain: 1.0, song: crate::stage::no_facts() }, 4 * MARK_FRAMES)));
    }

    /// A chain at 1x that was at input frame `at`.
    fn mark(k: &mut Kept, at: u64) {
        if k.wants_mark(at) {
            k.mark(Mark { place: Place::at(at, at), media: 0.0 });
        }
    }

    /// Frames `from..from + n`, each its own number.
    fn numbered(from: u64, n: u64) -> Vec<u8> {
        (from..from + n).flat_map(|f| (f as u32).to_le_bytes()).collect()
    }

    /// Every frame kept is the one given, piece by piece.
    fn assert_whole(k: &Kept) {
        let mut f = k.first;
        while let Some((_, end)) = k.piece(f) {
            assert_eq!(k.frames(f, end), &numbered(f, end - f)[..], "frames {f}..{end}");
            f = end;
        }
        assert_eq!(f, k.end());
    }

    /// A song of a lower rate after one of a higher: the room shrinks to what it needs.
    #[test]
    fn restart_keeps_only_the_room_asked_for() {
        let mut k = Kept::default();
        k.restart(0, 8, 96_000);
        k.restart(0, 8, 44_100);
        assert_eq!(k.held(), 44_100 * 8);
    }

    #[test]
    fn playing_keeps_its_input_in_the_room_made_for_it() {
        let mut k = Kept::default();
        let room = 20 * MARK_FRAMES;
        k.restart(0, 4, room);
        for (i, n) in [4096, 1152, 4608, 576, 8192].into_iter().cycle().take(400).enumerate() {
            let at = k.end();
            mark(&mut k, at);
            k.keep(&numbered(at, n), 1.0, i as i64, 1.0, &crate::stage::no_facts());
            // The track holds eight marks' worth of output.
            k.trim(k.end().saturating_sub(7 * MARK_FRAMES), MARK_FRAMES);
            assert_whole(&k);
            assert!(k.bytes.capacity() <= room as usize * 4, "{} bytes held for {room} frames", k.bytes.capacity());
        }
    }

    #[test]
    fn input_forgotten_and_scaled_across_the_wrap() {
        let mut k = Kept::default();
        k.restart(0, 4, 4 * MARK_FRAMES);
        let keep = |k: &mut Kept, n: u64| {
            let at = k.end();
            mark(k, at);
            k.keep(&numbered(at, n), 1.0, at as i64, 1.0, &crate::stage::no_facts());
        };
        for _ in 0..3 {
            keep(&mut k, MARK_FRAMES);
        }
        k.trim(2 * MARK_FRAMES, 0);
        // A piece that fits only from the start of the ring, then the input from inside it forgotten.
        keep(&mut k, MARK_FRAMES + 100);
        assert_eq!(k.pieces.back().map(|(_, at)| *at), Some(0), "the piece starts the ring again");
        keep(&mut k, 50);
        assert_whole(&k);
        k.forget_from(3 * MARK_FRAMES + 40);
        assert_eq!(k.end(), 3 * MARK_FRAMES + 40);
        assert_whole(&k);
        keep(&mut k, 300);
        assert_whole(&k);
        // More than the ring holds: it grows, keeping what it had.
        keep(&mut k, 3 * MARK_FRAMES);
        assert!(k.bytes.len() > 16 * MARK_FRAMES as usize, "the ring grew");
        assert_whole(&k);
        // Scaling reaches the pieces that begin in its range and no other.
        k.rescale(3 * MARK_FRAMES as i64..3 * MARK_FRAMES as i64 + 1, 0.5);
        let gain = |f| k.piece(f).map(|(p, _)| p.gain);
        assert_eq!((gain(3 * MARK_FRAMES), gain(3 * MARK_FRAMES + 40)), (Some(0.5), Some(1.0)));
    }
}
