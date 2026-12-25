//! Opening a fragmented MP4 part way: its header, then the fragment holding the time, with nothing of what
//! lies between read. symphonia finds a time by walking every fragment before it, and counts their
//! lengths from the first one it is given. Here it is given the header and the fragment as one song
//! ([`Landed`]), and how long after the song's first fragment it starts, by the times the two state
//! themselves (`tfdt`), is added to every stamp ([`Shifted`]), in the track's own ticks, so the same
//! packets come with the same stamps as in the whole song.
//!
//! An index only says where to look. A fragment that is not where or when the index has it, or that could
//! be read differently on its own, is not entered: the song is read from its start as before.

use std::io::{self, Cursor, Read, Seek, SeekFrom};

use symphonia::core::errors::{Error as SymphoniaError, Result as SymphoniaResult, SeekErrorKind};
use symphonia::core::formats::{Attachment, FormatInfo, FormatReader, MediaInfo, SeekMode, SeekTo, SeekedTo, Track};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::{ChapterGroup, Metadata};
use symphonia::core::packet::{Packet, PacketHeader};
use symphonia::core::units::Timestamp;

use crate::mp4::{atom, children, find, read_at, Atom};

/// Where a stream is entered to hear a time ([`crate::source::ByteSource::enter`]).
#[derive(Debug, Clone)]
pub struct Entry {
    /// The stream's first bytes, as many as are at hand: its header and first fragment say what follows.
    pub first: Vec<u8>,
    /// The byte the fragment (or the segment holding it) starts at.
    pub at: u64,
    /// The song time it starts at, by the index, µs.
    pub us: i64,
    /// How far that may be off, by how the index's lengths are rounded, µs.
    pub off_us: i64,
}

/// Ticks read before the time for the decoder to warm up (`demux`'s `AAC_WARM_UP`).
const WARM_UP: u64 = 2048;
/// A fragment is taken from an index for a time this far into it: past the warm-up at any sample rate.
const EARLY_MS: i64 = 300;
/// How far the fragment's own time may be from the index's beyond its rounding, µs.
const OFF_US: i64 = 10_000;
/// The largest header, and the largest fragment description and boxes before it, looked at.
const MOST: u64 = 1 << 20;

/// `source` to open at `from_ms`: from the fragment `enter` names on, with the ticks its stamps are then
/// short by, or as it was, at its start. `enter` may know only once the stream's first bytes came.
pub(crate) fn entered(mut source: Box<dyn MediaSource>, enter: &dyn Fn() -> Option<Entry>, from_ms: i64) -> io::Result<(Box<dyn MediaSource>, u64)> {
    let mut entry = enter();
    if entry.is_none() {
        source.seek(SeekFrom::Start(0))?;
        let _ = source.read(&mut [0u8; 1])?;
        entry = enter();
    }
    let start = match &entry {
        Some(entry) => match known(start(&mut Cursor::new(&entry.first[..])))? {
            Some(start) => Some(start),
            None => known(start(&mut source))?,
        },
        None => None,
    };
    opened(source, start.zip(entry), from_ms)
}

/// `source`, an MP4 whose index (`sidx`) lists its fragments, to open at `from_ms`: from the fragment of
/// that time on, or as it was, at its start; and the ticks its stamps are then short by.
pub(crate) fn indexed(mut source: Box<dyn MediaSource>, from_ms: i64) -> io::Result<(Box<dyn MediaSource>, u64)> {
    let listed = known(listed(&mut source, from_ms))?;
    opened(source, listed, from_ms)
}

fn opened(mut source: Box<dyn MediaSource>, found: Option<(Start, Entry)>, from_ms: i64) -> io::Result<(Box<dyn MediaSource>, u64)> {
    if let Some((start, entry)) = found {
        if let Some((at, ticks)) = known(land(&mut source, &start, &entry, from_ms))? {
            return Ok((Box::new(Landed::new(start.head, source, at)), ticks));
        }
    }
    source.seek(SeekFrom::Start(0))?;
    Ok((source, 0))
}

/// How a song starts: its header, its track and the ticks its first fragment starts at, which are the
/// song's 0.
struct Start {
    head: Vec<u8>,
    track: u32,
    scale: u64,
    first: u64,
}

/// `found`, where bytes that end too soon or make no sense find nothing; any other failure stays one.
fn known<T>(found: io::Result<Option<T>>) -> io::Result<Option<T>> {
    match found {
        Err(e) if matches!(e.kind(), io::ErrorKind::UnexpectedEof | io::ErrorKind::InvalidData) => Ok(None),
        found => found,
    }
}

/// The start of a fragmented MP4, its header its bytes up to the end of its `moov`.
fn start(r: &mut (impl Read + Seek)) -> io::Result<Option<Start>> {
    let mut at = 0;
    loop {
        let Some(a) = atom(r, at, MOST)? else { return Ok(None) };
        match &a.kind {
            b"moov" => return started(r, a.end),
            b"mdat" | b"moof" => return Ok(None),
            _ if at == 0 && &a.kind != b"ftyp" => return Ok(None),
            _ => at = a.end,
        }
    }
}

/// [`Start`], the header `head` bytes and the first fragment after them.
fn started(r: &mut (impl Read + Seek), head: u64) -> io::Result<Option<Start>> {
    let head = read_at(r, 0, head as usize)?;
    let Some((track, scale)) = track(&mut Cursor::new(&head))? else { return Ok(None) };
    let first = fragment(r, head.len() as u64, track)?;
    Ok(first.map(|(_, first)| Start { head, track, scale, first }))
}

/// How the song starts, its index in the header, and the last fragment that starts [`EARLY_MS`] before
/// `from_ms`, unless that is the first. None where the index leaves something open: it has parts of its
/// own, another follows it, or it counts bytes from elsewhere than its end.
fn listed(r: &mut Box<dyn MediaSource>, from_ms: i64) -> io::Result<Option<(Start, Entry)>> {
    let mut at = 0;
    let end = loop {
        let Some(a) = atom(r, at, MOST)? else { return Ok(None) };
        match &a.kind {
            b"sidx" => break a.end,
            b"mdat" | b"moof" => return Ok(None),
            _ if at == 0 && &a.kind != b"ftyp" => return Ok(None),
            _ => at = a.end,
        }
    };
    // Boxes a segment may start with, and no other index.
    let mut next = end;
    loop {
        let Some(a) = atom(r, next, u64::MAX)? else { return Ok(None) };
        match &a.kind {
            b"moof" => break,
            b"styp" | b"emsg" | b"prft" if a.end - end <= MOST => next = a.end,
            _ => return Ok(None),
        }
    }
    let Some(start) = started(r, end)? else { return Ok(None) };
    let r = &mut Cursor::new(&start.head[..]);
    let Some(index) = atom(r, at, end)? else { return Ok(None) };
    // The first fragment's time and place are of 64 bits from version 1 on.
    let (place, words, past) = if version(r, &index)? == 0 { (16, 1, 20) } else { (20, 2, 28) };
    for k in 0..words {
        if word(r, &index, place + k * 4)? != 0 {
            return Ok(None);
        }
    }
    // symphonia counts the song's time in the index's ticks: only the track's own are sure.
    if word(r, &index, 4)? != start.track || word(r, &index, 8)? as u64 != start.scale {
        return Ok(None);
    }
    let wanted = (from_ms - EARLY_MS).max(0) as u128 * start.scale as u128 / 1000;
    let (mut byte, mut ticks, mut found) = (end, 0u64, None);
    for k in 0..(word(r, &index, past)? & 0xffff) as u64 {
        if ticks as u128 > wanted {
            break;
        }
        found = Some((k, byte, ticks));
        let size = word(r, &index, past + 4 + k * 12)?;
        // The top bit: another index, not a fragment.
        if size >> 31 != 0 {
            return Ok(None);
        }
        byte += size as u64;
        ticks += word(r, &index, past + 8 + k * 12)? as u64;
    }
    let us = |ticks: u64| (ticks as u128 * 1_000_000 / start.scale as u128) as i64;
    let entry = found.filter(|&(k, ..)| k > 0).map(|(_, at, ticks)| Entry { first: Vec::new(), at, us: us(ticks), off_us: 0 });
    Ok(entry.map(|entry| (start, entry)))
}

/// The fragment `entry` names: the byte of its `moof` and the ticks into the song it starts at. None
/// unless it can be read on its own as in its place in the song, `from_ms` or before, and starts when
/// `entry` has it.
fn land(r: &mut Box<dyn MediaSource>, start: &Start, entry: &Entry, from_ms: i64) -> io::Result<Option<(u64, u64)>> {
    let Some((moof, ticks)) = fragment(r, entry.at, start.track)? else { return Ok(None) };
    let wanted = (from_ms.max(0) as u128 * start.scale as u128 / 1000).saturating_sub(WARM_UP as u128);
    // Past an `i64` no stamp counts on.
    let Some(ticks) = ticks.checked_sub(start.first).filter(|&t| t as u128 <= wanted && t < i64::MAX as u64 / 2) else { return Ok(None) };
    let off = (ticks as i128 * 1_000_000 / start.scale as i128 - entry.us as i128).abs();
    Ok((off <= (entry.off_us + OFF_US) as i128).then_some((moof, ticks)))
}

/// The id and ticks a second of the only track, a sound track with all of its music in fragments.
fn track(r: &mut Cursor<&[u8]>) -> io::Result<Option<(u32, u64)>> {
    let len = r.get_ref().len() as u64;
    let top = children(r, 0, len)?;
    let Some(moov) = find(&top, b"moov") else { return Ok(None) };
    let moov = children(r, moov.body, moov.end)?;
    let mut traks = moov.iter().filter(|a| &a.kind == b"trak");
    let (Some(trak), None, Some(_)) = (traks.next(), traks.next(), find(&moov, b"mvex")) else { return Ok(None) };
    let trak = children(r, trak.body, trak.end)?;
    let (Some(tkhd), Some(mdia)) = (find(&trak, b"tkhd"), find(&trak, b"mdia")) else { return Ok(None) };
    let mdia = children(r, mdia.body, mdia.end)?;
    let (Some(mdhd), Some(hdlr), Some(minf)) = (find(&mdia, b"mdhd"), find(&mdia, b"hdlr"), find(&mdia, b"minf")) else { return Ok(None) };
    let minf = children(r, minf.body, minf.end)?;
    let Some(stbl) = find(&minf, b"stbl") else { return Ok(None) };
    let stbl = children(r, stbl.body, stbl.end)?;
    let Some(stts) = find(&stbl, b"stts") else { return Ok(None) };
    // Samples of the header's own would come before the fragment's.
    if &read_at(r, hdlr.body + 8, 4)? != b"soun" || word(r, stts, 4)? != 0 {
        return Ok(None);
    }
    // Version 1 has 64-bit times before both.
    let past_times = |version| if version == 1 { 20 } else { 12 };
    let (at_id, at_scale) = (past_times(version(r, tkhd)?), past_times(version(r, mdhd)?));
    let (id, scale) = (word(r, tkhd, at_id)?, word(r, mdhd, at_scale)?);
    Ok((scale > 0).then_some((id, scale as u64)))
}

/// The byte of the first `moof` at or after `at` and the ticks it starts at, when it holds one run of
/// `track` alone that says its time and nothing of where it is in the file.
fn fragment(r: &mut (impl Read + Seek), at: u64, track: u32) -> io::Result<Option<(u64, u64)>> {
    let mut start = at;
    let moof = loop {
        let Some(a) = atom(r, start, u64::MAX)? else { return Ok(None) };
        match &a.kind {
            b"moof" => break a,
            b"styp" | b"sidx" | b"emsg" | b"prft" | b"free" | b"skip" if a.end - at <= MOST => start = a.end,
            _ => return Ok(None),
        }
    };
    if moof.end - start > MOST {
        return Ok(None);
    }
    let bytes = read_at(r, start, (moof.end - start) as usize)?;
    let r = &mut Cursor::new(&bytes[..]);
    let inside = children(r, moof.body - start, moof.end - start)?;
    let mut trafs = inside.iter().filter(|a| &a.kind == b"traf");
    let (Some(traf), None) = (trafs.next(), trafs.next()) else { return Ok(None) };
    let traf = children(r, traf.body, traf.end)?;
    let (Some(tfhd), Some(tfdt)) = (find(&traf, b"tfhd"), find(&traf, b"tfdt")) else { return Ok(None) };
    // Flag 1: its samples are counted from a byte of the whole file.
    if word(r, tfhd, 0)? & 1 != 0 || word(r, tfhd, 4)? != track {
        return Ok(None);
    }
    let ticks = match version(r, tfdt)? {
        1 => (word(r, tfdt, 4)? as u64) << 32 | word(r, tfdt, 8)? as u64,
        _ => word(r, tfdt, 4)? as u64,
    };
    Ok(Some((start, ticks)))
}

/// The four bytes at `at` in `a`'s body.
fn word(r: &mut Cursor<&[u8]>, a: &Atom, at: u64) -> io::Result<u32> {
    if a.body + at + 4 > a.end {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut b = [0u8; 4];
    r.seek(SeekFrom::Start(a.body + at))?;
    r.read_exact(&mut b)?;
    Ok(u32::from_be_bytes(b))
}

/// A full box's version.
fn version(r: &mut Cursor<&[u8]>, a: &Atom) -> io::Result<u32> {
    Ok(word(r, a, 0)? >> 24)
}

/// A song from a place on, read as `start` (its header) and then its bytes from there: a reader opens it
/// as a song that starts there.
pub(crate) struct Landed {
    start: Vec<u8>,
    inner: Box<dyn MediaSource>,
    /// Where in `inner` it goes on after `start`.
    at: u64,
    pos: u64,
}

impl Landed {
    pub(crate) fn new(start: Vec<u8>, inner: Box<dyn MediaSource>, at: u64) -> Landed {
        Landed { start, inner, at, pos: 0 }
    }
}

impl Read for Landed {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let head = self.start.len() as u64;
        if self.pos < head {
            let b = &self.start[self.pos as usize..];
            let n = b.len().min(buf.len());
            buf[..n].copy_from_slice(&b[..n]);
            self.pos += n as u64;
            if self.pos == head {
                self.inner.seek(SeekFrom::Start(self.at))?;
            }
            return Ok(n);
        }
        let n = self.inner.read(buf)?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for Landed {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let at = match to {
            SeekFrom::Start(p) => p as i128,
            SeekFrom::Current(d) => self.pos as i128 + d as i128,
            SeekFrom::End(d) => self.byte_len().ok_or_else(|| io::Error::other("length unknown"))? as i128 + d as i128,
        };
        let at = u64::try_from(at).map_err(|_| io::Error::other("seek before the start"))?;
        let head = self.start.len() as u64;
        if at >= head {
            self.inner.seek(SeekFrom::Start(self.at.saturating_add(at - head)))?;
        }
        self.pos = at;
        Ok(at)
    }
}

impl MediaSource for Landed {
    fn is_seekable(&self) -> bool {
        self.inner.is_seekable()
    }

    fn byte_len(&self) -> Option<u64> {
        self.inner.byte_len().map(|len| self.start.len() as u64 + len.saturating_sub(self.at))
    }
}

/// A one-track song read from a place on, its stamps the whole song's: `by` ticks later than read.
pub(crate) struct Shifted {
    pub(crate) inner: Box<dyn FormatReader>,
    pub(crate) by: i64,
}

impl Shifted {
    fn later(&self, ts: Timestamp) -> Timestamp {
        Timestamp::new(ts.get().saturating_add(self.by))
    }
}

impl FormatReader for Shifted {
    fn format_info(&self) -> &FormatInfo {
        self.inner.format_info()
    }

    fn media_info(&self) -> &MediaInfo {
        self.inner.media_info()
    }

    fn attachments(&self) -> &[Attachment] {
        self.inner.attachments()
    }

    fn chapters(&self) -> Option<&ChapterGroup> {
        self.inner.chapters()
    }

    fn metadata(&mut self) -> Metadata<'_> {
        self.inner.metadata()
    }

    /// Before the place it starts at is that place.
    fn seek(&mut self, mode: SeekMode, to: SeekTo) -> SymphoniaResult<SeekedTo> {
        let (ts, track_id) = match to {
            SeekTo::Timestamp { ts, track_id } => (ts, track_id),
            SeekTo::Time { time, .. } => {
                let track = self.inner.tracks().first().ok_or(SymphoniaError::SeekError(SeekErrorKind::Unseekable))?;
                let ts = track.time_base.and_then(|t| t.calc_timestamp(time)).ok_or(SymphoniaError::SeekError(SeekErrorKind::OutOfRange))?;
                (ts, track.id)
            }
        };
        let within = Timestamp::new(ts.get().saturating_sub(self.by).max(0));
        let s = self.inner.seek(mode, SeekTo::Timestamp { ts: within, track_id })?;
        Ok(SeekedTo { required_ts: ts, actual_ts: self.later(s.actual_ts), ..s })
    }

    fn tracks(&self) -> &[Track] {
        self.inner.tracks()
    }

    fn next_packet(&mut self) -> SymphoniaResult<Option<Packet>> {
        let mut data = Vec::new();
        Ok(self.next_packet_into(&mut data)?.map(|h| Packet::new(h.track_id, h.pts, h.dur, data)))
    }

    fn next_packet_into(&mut self, buf: &mut Vec<u8>) -> SymphoniaResult<Option<PacketHeader>> {
        let header = self.inner.next_packet_into(buf)?;
        Ok(header.map(|h| PacketHeader { pts: self.later(h.pts), dts: self.later(h.dts), ..h }))
    }

    fn into_inner<'s>(self: Box<Self>) -> MediaSourceStream<'s>
    where
        Self: 's,
    {
        self.inner.into_inner()
    }
}
