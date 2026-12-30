//! The old song of a mix on a deck of its own: read, decoded and made ready as the mix comes to it, so of its ending
//! only a window is held and not all of it.
//!
//! It gives the very samples a hold of the whole ending would: the same buffers, through the same gain, dither, singer
//! remover and converter, in the same order. How much of the ending there is has to be known before the mix begins,
//! which is fitted to it, so only a song all of whose bytes are here and whose length is exact gets a deck.

use super::*;

/// What a deck plays: a song read on from where its ending began to be held.
pub(crate) trait Outgoing {
    /// The next buffer in the song's own format, and its place in the song, µs; `None` at the song's end.
    fn read(&mut self) -> Option<(&[u8], i64)>;
}

pub(super) struct Deck {
    song: Box<dyn Outgoing + Send>,
    /// Where the ending stops coming, bytes of the hold: all the mix hears of it, or less when the song ends before.
    end: usize,
    gain: f32,
    dither: crate::dither::Dither,
    /// The ending without its singer.
    pub(super) quiet: Option<Quiet>,
    converter: Option<Converter>,
}

impl Deck {
    /// What is still to come of the song plays at `ratio` times its gain.
    pub(super) fn rescale(&mut self, ratio: f32) {
        self.gain *= ratio;
    }
}

/// Frames of the ending the window has room for: what a large buffer of the next song is mixed with, and one more
/// buffer of the old song.
const WINDOW_FRAMES: usize = 24_576;
/// Input the stretcher is always shown past what it can use for a block, frames: it works in blocks of its own, which
/// must not end where the window happens to.
const STRETCH_AHEAD: usize = 8 * crate::automix::stretch::BLOCK;
/// What a stretcher takes in, µs, before the first frame it gives.
const STRETCH_START_US: i64 = 250_000;
/// A converter keeps some of a song's last frames: a converted ending that comes this close to them, µs, is held whole.
const CONVERTED_SPARE_US: i64 = 50_000;

/// The window's bytes for a mix by `p`: a looped slice is read again, so all of it stays, with its seams.
pub(super) fn window_bytes(p: &Plan, out: Format) -> usize {
    let looped = p.mixer.out_loop.map_or(0, |l| out.bytes((l.ms.max(0) + 2 * SEAM_MS) * 1000));
    let m = &p.mixer;
    let bent = m.bend.is_some() || m.out_glide.is_some() || !m.out_rates.is_empty();
    WINDOW_FRAMES * out.frame_bytes() + looped + if bent { out.bytes(STRETCH_START_US) } else { 0 }
}

/// The first byte of the ending still to be read by a mix that has read `v` of it (its first `len` held, through `l`).
fn needed_from(v: usize, len: usize, l: Option<HeldLoop>) -> usize {
    let Some(l) = l.filter(|l| l.at < len) else { return v.min(len) };
    let slice = l.len.clamp(1, len - l.at);
    match l.rounds {
        Some(n) if v >= l.at + (n + 1) * slice => (v - n * slice).min(len),
        // Its seam may fade in what is just before the slice.
        _ => v.min(match l.seam {
            Some(Seam::End(n)) => l.at - n,
            _ => l.at,
        }),
    }
}

impl TransitionEngine {
    /// The ending held can go on a deck: its song waits where it is read to until the next one is there.
    pub(crate) fn wants_deck(&self) -> bool {
        self.decks && self.holding() && self.flight.deck.is_none()
    }

    /// The old song is still being read for the mix.
    pub(crate) fn on_deck(&self) -> bool {
        self.flight.deck.is_some()
    }

    /// Whether songs read from now on can go on a deck ([`TransitionEngine::set_deck`]).
    pub(crate) fn set_decks(&mut self, on: bool) {
        // One heard by the analyser is read to its very end, by the one the next song needs then.
        self.decks = on && self.lock_rate && !matches!(self.analysis, Analysis::On { .. });
    }

    /// The ending is held whole after all: the next song is not to come, or not into a deck's mix.
    pub(crate) fn hold_whole(&mut self) {
        self.decks = false;
    }

    /// The bytes held in the end when the song, read to `at_us` (its own time), ends at `end_us`; `None` where that
    /// cannot be told exactly.
    fn held_by_the_end(&self, at_us: i64, end_us: i64) -> Option<usize> {
        let (Phase::Hold(h), Some(out)) = (self.flight.phase, self.out) else { return None };
        let left = h.limit.checked_sub(h.len)?;
        if self.converting() {
            return (out.us(left) + CONVERTED_SPARE_US <= end_us - at_us).then_some(h.limit);
        }
        let frame = |us: i64| ((us as f64 * out.rate as f64 / 1_000_000.0).round() as i64).max(0) as usize;
        Some(h.len + left.min(frame(end_us).saturating_sub(frame(at_us)) * out.frame_bytes()))
    }

    /// Whether the song whose ending is held, read to `at_us` and ending at `end_us`, can go on a deck to be mixed with one in
    /// `next`.
    pub(crate) fn fits_deck(&mut self, at_us: i64, end_us: i64, next: Format) -> bool {
        let Some(out) = self.out else { return false };
        let mixes = next == out || Resampler::new(&mut self.tables, next.rate as i32, next.channels as i32, out.rate as i32, out.channels as i32).is_some();
        mixes && self.held_by_the_end(at_us, end_us).is_some_and(|n| n > 0)
    }

    /// Puts the song whose ending is held on its deck, as [`TransitionEngine::fits_deck`] found it could: the next buffers
    /// are the next song's.
    pub(crate) fn set_deck(&mut self, song: Box<dyn Outgoing + Send>, at_us: i64, end_us: i64) {
        let (Some(end), Phase::Hold(h)) = (self.held_by_the_end(at_us, end_us), &mut self.flight.phase) else { return };
        h.len = end;
        if self.flight.parted.is_none() {
            let native = self.converter.as_ref().map_or(self.out, |c| Some(c.from));
            self.flight.parted = native.and_then(|f| self.parts_by(end_us, f));
        }
        self.flight.deck = Some(Deck { song, end, gain: self.gain, dither: self.dither, quiet: None, converter: self.converter.take() });
    }

    /// Has the ending at hand up to its byte `to`, silence past its end. What is before `keep` is let go of when room is
    /// needed.
    pub(super) fn reach(&mut self, keep: usize, to: usize) {
        if to <= self.flight.tail_to {
            return;
        }
        let (Some(mut deck), Some(out)) = (self.flight.deck.take(), self.out) else { return };
        while self.flight.tail_to < to.min(deck.end) {
            if !self.take_from(&mut deck, keep, out) {
                // It ended before the end it said: silence from here.
                deck.end = self.flight.tail_to;
            }
        }
        if self.flight.tail_to < to {
            let n = to - self.flight.tail_to;
            let at = self.room(keep, n);
            self.tail[at..at + n].fill(0);
            self.flight.tail_to = to;
        }
        self.flight.deck = Some(deck);
    }

    /// Reads one buffer of the deck's song into the window; false at the song's end.
    fn take_from(&mut self, deck: &mut Deck, keep: usize, out: Format) -> bool {
        let Some((buffer, us)) = deck.song.read() else { return false };
        let native = deck.converter.as_ref().map_or(out, |c| c.from);
        let gain = if native.encoding == crate::pcm::Encoding::Float { deck.gain } else { deck.gain.min(1.0) };
        let quiet = deck.quiet.as_ref().filter(|q| q.touches(us, buffer.len() / native.frame_bytes(), native.rate));
        let changed = (gain != 1.0 || quiet.is_some()).then(|| {
            let mut b = self.copy_of(buffer);
            if gain != 1.0 {
                crate::pcm::scale_dithered(&mut b, native.encoding, gain, native.channels, &mut deck.dither);
            }
            if let Some(q) = quiet {
                q.apply(&mut b, us, gain, native.encoding);
            }
            b
        });
        let buffer = changed.as_deref().unwrap_or(buffer);
        let left = deck.end - self.flight.tail_to;
        let made = match &mut deck.converter {
            None => {
                let n = buffer.len().min(left);
                let at = self.room(keep, n);
                self.tail[at..at + n].copy_from_slice(&buffer[..n]);
                n
            }
            Some(c) => {
                let frames = buffer.len() / native.frame_bytes().max(1);
                let room = ((frames as u64 * out.rate as u64 / native.rate.max(1) as u64) as usize + 4) * out.frame_bytes();
                let at = self.room(keep, room);
                c.resampler.process(buffer, native.encoding, &mut self.tail[at..at + room], out.encoding).map_or(0, |(_, made)| made).min(left)
            }
        };
        self.flight.tail_to += made;
        if let Some(b) = changed {
            self.recycle(b);
        }
        true
    }

    /// Room for `n` more bytes at the window's end; where in it they go. The bytes before `keep` make way.
    fn room(&mut self, keep: usize, n: usize) -> usize {
        let f = &mut self.flight;
        if f.tail_to - f.tail_from + n > self.tail.len() {
            let keep = keep.clamp(f.tail_from, f.tail_to);
            self.tail.copy_within(keep - f.tail_from..f.tail_to - f.tail_from, 0);
            f.tail_from = keep;
            let need = f.tail_to - f.tail_from + n;
            if need > self.tail.len() {
                self.tail.resize(need, 0);
            }
        }
        f.tail_to - f.tail_from
    }

    /// Has at hand what `bytes` more of the mix read of the ending from its byte `v` on (`len` held, through `l`), `before`
    /// bytes before it kept too. A loop is had whole, and its seam baked, once the mix is near it.
    pub(super) fn reach_run(&mut self, v: usize, before: usize, bytes: usize, len: usize, l: Option<HeldLoop>, out: Format) {
        if self.flight.deck.is_none() {
            return;
        }
        let keep = needed_from(v.saturating_sub(before), len, l);
        let Some(near) = l.filter(|l| l.at < len) else { return self.reach(keep, (v + bytes).min(len)) };
        let slice = near.len.clamp(1, len - near.at);
        let over = near.rounds.is_some_and(|n| v >= near.at + (n + 1) * slice);
        if over {
            let rounds = near.rounds.unwrap_or(0) * slice;
            return self.reach(keep, (v - rounds + bytes).min(len));
        }
        if v + bytes < near.at {
            return self.reach(keep, v + bytes);
        }
        let after = match near.seam {
            Some(Seam::Start(n)) => n,
            _ => 0,
        };
        // Read on past the last round in the same block.
        let on = near.rounds.map_or(0, |n| (v + bytes).saturating_sub(near.at + (n + 1) * slice));
        self.reach(keep, near.at + slice + after.max(on.min(len - near.at - slice)));
        if !std::mem::replace(&mut self.flight.seam_baked, true) {
            self.fill_seam(near, slice, out);
        }
    }

    /// Input a stretcher making `frames` of output, heard or not, may be shown, bytes.
    pub(super) fn stretch_input(frames: usize, out: Format) -> usize {
        ((frames as f64 * crate::automix::stretch::MAX_RATIO).ceil() as usize + STRETCH_AHEAD) * out.frame_bytes()
    }
}
