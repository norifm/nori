//! A provider's stream served as an HLS media playlist (SoundCloud's): its segments read one after
//! another as one stream, from any byte. Segments in the clear, whole files: packed audio (MP3 or AAC
//! frames), Ogg pages, or MP4 fragments after their header (`#EXT-X-MAP`), which reads as a fragmented MP4
//! file. A playlist with a key, of byte ranges or of other playlists is refused. Each segment's leading ID3
//! tag (HLS's timestamp) is left out, so the stream is what a file of them would hold.
//!
//! Bytes are counted as segments are read, so a time far ahead has no byte yet. MP4 fragments are entered
//! there by the playlist's times instead ([`Playlist::enter`]): the stream from a segment on has bytes of
//! its own, from that many times [`APART`] on. The playlist, often rounded, only says which segment; when
//! it starts the segment says. Other segments say no time of their own, and are read from the start.
//!
//! Segments are fetched outside any cache ([`ByteSource::open_plain`]): each is a URL of its own, while a
//! platform's cache keeps one stream per song.

use std::io::{self, Read};
use std::ops::Range;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use parking_lot::Mutex;

use crate::fragment::Entry;
use crate::source::{ByteSource, Cancel, APART};

/// How an HLS playlist starts.
pub(crate) const MARK: &[u8] = b"#EXTM3U";
/// The largest playlist read: a few thousand segments.
pub(crate) const MOST: u64 = 1 << 20;
/// The stream's first bytes kept, for its header and its first fragment's time.
const FIRST: u64 = 1 << 16;
/// A segment is entered for a time this far into it, for the decoder to warm up before the time.
const EARLY_US: i64 = 300_000;

/// A media playlist's segments, and the size of each once read.
pub(crate) struct Playlist {
    segments: Vec<String>,
    sizes: Mutex<Vec<Option<u64>>>,
    /// When each segment after the MP4 header starts and how far rounding may put that off, µs; None
    /// without a header or where the times don't say (a segment without one, a discontinuity).
    starts: Option<Vec<(i64, i64)>>,
    /// The stream's first bytes, as far as they were read.
    first: Mutex<Vec<u8>>,
    /// A segment was refused: the next open reads the playlist anew.
    pub(crate) refused: AtomicBool,
}

impl Playlist {
    /// The playlist in `text`, served at `url` (relative segment addresses are taken from there).
    pub(crate) fn parse(text: &str, url: &str) -> Result<Playlist, String> {
        let mut segments = Vec::new();
        let mut ends = false;
        let (mut mapped, mut timed) = (false, true);
        let (mut starts, mut at_s, mut off_s, mut lasts) = (Vec::new(), 0.0, 0.0, None);
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            if let Some(tag) = line.strip_prefix('#') {
                if tag.starts_with("EXT-X-STREAM-INF") {
                    return Err("HLS variant playlists are unsupported".into());
                }
                if let Some(map) = tag.strip_prefix("EXT-X-MAP:") {
                    let uri = map.strip_prefix("URI=\"").and_then(|u| u.split_once('"')).filter(|(_, rest)| rest.is_empty());
                    match uri {
                        Some((uri, _)) if segments.is_empty() => {
                            segments.push(address(uri, url));
                            mapped = true;
                        }
                        _ => return Err("HLS requires a single complete MP4 initialization segment".into()),
                    }
                }
                if tag.starts_with("EXT-X-BYTERANGE") {
                    return Err("HLS byte-range segments are unsupported".into());
                }
                if tag.starts_with("EXT-X-KEY") && !tag.contains("METHOD=NONE") {
                    return Err("Encrypted HLS streams are unsupported".into());
                }
                if let Some(s) = tag.strip_prefix("EXTINF:") {
                    lasts = s.split(',').next().and_then(|s| length(s.trim()));
                }
                timed &= !tag.starts_with("EXT-X-DISCONTINUITY") && !tag.starts_with("EXT-X-GAP");
                ends |= tag == "EXT-X-ENDLIST" || tag == "EXT-X-PLAYLIST-TYPE:VOD";
            } else {
                segments.push(address(line, url));
                // Rounding adds up; taken to be under half a segment, or a missing one would pass for it.
                let half_s = at_s / starts.len().max(1) as f64 / 2.0;
                starts.push(((at_s * 1e6) as i64, (half_s.min(off_s) * 1e6) as i64));
                timed &= lasts.is_some();
                let (secs, off) = lasts.take().unwrap_or_default();
                (at_s, off_s) = (at_s + secs, off_s + off);
            }
        }
        if !ends {
            return Err("Live HLS playlists are unsupported".into());
        }
        if segments.is_empty() {
            return Err("The HLS playlist contains no media segments".into());
        }
        let sizes = Mutex::new(vec![None; segments.len()]);
        Ok(Playlist { segments, sizes, starts: (mapped && timed).then_some(starts), first: Mutex::default(), refused: AtomicBool::new(false) })
    }

    /// The stream's length, once every segment has been read.
    pub(crate) fn len(&self) -> Option<u64> {
        self.sizes.lock().iter().copied().sum()
    }

    /// Whether it cuts the song as `other` does: the segments of one are those of the other.
    pub(crate) fn cuts_as(&self, other: &Playlist) -> bool {
        self.starts.is_some() && self.starts == other.starts
    }

    /// Where the stream is entered to hear `ms`, bytes `held` of it at hand: at the last segment that
    /// starts [`EARLY_US`] before, where its byte is known or else in a stream from it on. None when the
    /// playlist doesn't tell, and for a segment that comes next anyway: read up to there, the song may
    /// still be kept and measured whole.
    pub(crate) fn enter(&self, ms: i64, held: Range<u64>) -> Option<Entry> {
        let starts = self.starts.as_ref()?;
        // The header is segment 0, so this many are up to and with it.
        let k = starts.partition_point(|&(us, off)| us + off <= ms.saturating_mul(1000) - EARLY_US);
        if k <= 1 {
            return None;
        }
        let known = |from: usize| self.sizes.lock()[from..k].iter().copied().sum::<Option<u64>>().map(|n| from as u64 * APART + n);
        // Already read, in a stream from an earlier segment on.
        let run = (held.start / APART) as usize;
        let here = (1..=k).contains(&run).then(|| known(run)).flatten().filter(|at| (held.start..=held.end).contains(at));
        let at = match here.or_else(|| known(0)) {
            Some(at) => at,
            None if held.start == 0 && k <= self.start_for(held.end).0.max(1) + 1 => return None,
            None => k as u64 * APART,
        };
        let (us, off_us) = starts[k - 1];
        Some(Entry { first: self.first.lock().clone(), at, us, off_us })
    }

    /// The segment to start at for byte `from`, and the byte it starts at: the last one whose start is
    /// known at or before `from`, no earlier than the segment its stream starts with.
    fn start_for(&self, from: u64) -> (usize, u64) {
        let sizes = self.sizes.lock();
        let first = ((from / APART) as usize).min(sizes.len());
        let mut start = first as u64 * APART;
        for (k, size) in sizes.iter().enumerate().skip(first) {
            match size {
                Some(s) if start + s <= from => start += s,
                _ => return (k, start),
            }
        }
        (sizes.len(), start)
    }
}

/// A segment's length as a playlist writes it, and how far its last digit leaves that open, seconds. None
/// when it is no length, or one of days.
fn length(text: &str) -> Option<(f64, f64)> {
    let (whole, part) = text.split_once('.').unwrap_or((text, ""));
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let secs = text.parse().ok().filter(|&s: &f64| s < 86_400.0 && digits(whole) && digits(part))?;
    Some((secs, 0.1f64.powi(part.len().min(9) as i32)))
}

/// `line`, a segment's address in the playlist at `url`, as a URL. Some servers (SoundCloud's) escape
/// `&` as HTML does.
fn address(line: &str, url: &str) -> String {
    let line = line.replace("&amp;", "&");
    // A reference starting with // names its own host and inherits only the playlist's scheme.
    if line.starts_with("//") {
        if let Some((scheme, _)) = url.split_once(':') {
            return format!("{scheme}:{line}");
        }
    }
    if line.contains("://") {
        return line;
    }
    let path_end = url.find('?').unwrap_or(url.len());
    let origin_end = url.find("://").map_or(0, |s| url[s + 3..path_end].find('/').map_or(path_end, |p| s + 3 + p));
    match line.strip_prefix('/') {
        Some(_) => format!("{}{line}", &url[..origin_end]),
        None => format!("{}/{line}", &url[..url[..path_end].rfind('/').filter(|&i| i >= origin_end).unwrap_or(origin_end)]),
    }
}

/// What a segment refused on the way (an expired URL) calls, so the next open resolves the stream anew.
pub(crate) type Refused = Box<dyn Fn() + Send>;

/// `playlist`'s stream from byte `from`, a segment at a time.
pub(crate) struct Segments {
    bytes: Arc<dyn ByteSource>,
    playlist: Arc<Playlist>,
    cancel: Cancel,
    refused: Refused,
    /// The segment being read, its body (its ID3 tag passed), and the bytes read of it.
    segment: usize,
    body: Option<Box<dyn Read + Send>>,
    read: u64,
    /// Bytes still to pass over before `from`.
    skip: u64,
    /// The byte of the stream read next.
    at: u64,
}

impl Segments {
    pub(crate) fn new(bytes: Arc<dyn ByteSource>, playlist: Arc<Playlist>, from: u64, cancel: Cancel, refused: Refused) -> Segments {
        let (segment, start) = playlist.start_for(from);
        Segments { at: start, bytes, playlist, cancel, refused, segment, body: None, read: 0, skip: from - start }
    }

    fn open(&mut self) -> io::Result<()> {
        let body = self.bytes.open_plain(&self.playlist.segments[self.segment], 0, &self.cancel).map_err(|e| {
            if e.refusal() {
                (self.refused)();
            }
            io::Error::other(format!("segment {}: {e}", self.segment))
        })?;
        self.body = Some(past_id3(body.reader)?);
        self.read = 0;
        Ok(())
    }

    /// The open segment ended: its size is kept, and it must be the size it was before.
    fn ended(&mut self) -> io::Result<()> {
        let mut sizes = self.playlist.sizes.lock();
        match sizes[self.segment] {
            Some(size) if size != self.read => return Err(io::Error::other(format!("segment {} changed: {} bytes, {size} before", self.segment, self.read))),
            _ => sizes[self.segment] = Some(self.read),
        }
        self.segment += 1;
        self.body = None;
        Ok(())
    }
}

impl Read for Segments {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.segment == self.playlist.segments.len() || buf.is_empty() {
                return Ok(0);
            }
            if self.body.is_none() {
                self.open()?;
            }
            let n = self.body.as_mut().expect("opened").read(buf)?;
            if n == 0 {
                self.ended()?;
                continue;
            }
            self.read += n as u64;
            if self.at < FIRST && self.playlist.starts.is_some() {
                let mut first = self.playlist.first.lock();
                if first.len() as u64 == self.at {
                    first.extend_from_slice(&buf[..n.min((FIRST - self.at) as usize)]);
                }
            }
            self.at += n as u64;
            let passed = self.skip.min(n as u64) as usize;
            self.skip -= passed as u64;
            if passed < n {
                buf.copy_within(passed..n, 0);
                return Ok(n - passed);
            }
        }
    }
}

/// `reader` past an ID3v2 tag at its start, if any.
fn past_id3(mut reader: Box<dyn Read + Send>) -> io::Result<Box<dyn Read + Send>> {
    let mut head = [0u8; 10];
    let mut got = 0;
    while got < head.len() {
        match reader.read(&mut head[got..])? {
            0 => break,
            n => got += n,
        }
    }
    if got < head.len() || &head[..3] != b"ID3" {
        return Ok(Box::new(io::Cursor::new(head[..got].to_vec()).chain(reader)));
    }
    let size = head[6..10].iter().fold(0u64, |s, &b| s << 7 | (b & 0x7f) as u64);
    let footer = if head[5] & 0x10 != 0 { 10 } else { 0 };
    io::copy(&mut (&mut reader).take(size + footer), &mut io::sink())?;
    Ok(reader)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segment_addresses() {
        let url = "https://cdn.test/a/b/playlist.m3u8?sig=1";
        let cases = [
            ("https://other.test/x.mp3?a=1&amp;b=2", "https://other.test/x.mp3?a=1&b=2"),
            ("//audio.test:8443/x.mp3?a=1&amp;b=2", "https://audio.test:8443/x.mp3?a=1&b=2"),
            ("//audio.test/x.mp3?origin=https://radio.test", "https://audio.test/x.mp3?origin=https://radio.test"),
            ("seg0.mp3", "https://cdn.test/a/b/seg0.mp3"),
            ("/root/seg0.mp3", "https://cdn.test/root/seg0.mp3"),
        ];
        for (line, want) in cases {
            assert_eq!(address(line, url), want, "{line}");
        }
        assert_eq!(address("seg.mp3", "https://cdn.test/p.m3u8"), "https://cdn.test/seg.mp3");
        assert_eq!(address("//audio.test/init.mp4", "http://cdn.test:8000/p.m3u8"), "http://audio.test/init.mp4");
    }

    #[test]
    fn what_a_playlist_may_be() {
        let vod = "#EXTM3U\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXTINF:10,\na.mp3\n#EXTINF:5,\nb.mp3\n#EXT-X-ENDLIST\n";
        assert_eq!(Playlist::parse(vod, "https://h/p.m3u8").unwrap().segments, ["https://h/a.mp3", "https://h/b.mp3"]);
        let mp4 = "#EXTM3U\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF:10,\na.m4s\n#EXT-X-ENDLIST";
        assert_eq!(Playlist::parse(mp4, "https://h/p.m3u8").unwrap().segments, ["https://h/init.mp4", "https://h/a.m4s"], "the header comes first");
        let refused = [
            ("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\nlow.m3u8\n#EXT-X-ENDLIST", "HLS variant playlists are unsupported"),
            ("#EXTM3U\n#EXT-X-MAP:URI=\"i.mp4\"\n#EXTINF:10,\na.m4s\n#EXT-X-MAP:URI=\"j.mp4\"\n#EXTINF:10,\nb.m4s\n#EXT-X-ENDLIST", "HLS requires a single complete MP4 initialization segment"),
            ("#EXTM3U\n#EXT-X-MAP:URI=\"i.mp4\",BYTERANGE=\"800@0\"\n#EXTINF:10,\na.m4s\n#EXT-X-ENDLIST", "HLS requires a single complete MP4 initialization segment"),
            ("#EXTM3U\n#EXTINF:10,\n#EXT-X-BYTERANGE:500@0\na.mp3\n#EXT-X-ENDLIST", "HLS byte-range segments are unsupported"),
            ("#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"k\"\n#EXTINF:10,\na.mp3\n#EXT-X-ENDLIST", "Encrypted HLS streams are unsupported"),
            ("#EXTM3U\n#EXTINF:10,\na.mp3\n", "Live HLS playlists are unsupported"),
            ("#EXTM3U\n#EXT-X-ENDLIST\n", "The HLS playlist contains no media segments"),
        ];
        for (text, why) in refused {
            assert_eq!(Playlist::parse(text, "https://h/p.m3u8").err().as_deref(), Some(why));
        }
        let clear = "#EXTM3U\n#EXT-X-KEY:METHOD=NONE\n#EXTINF:10,\na.mp3\n#EXT-X-ENDLIST";
        assert!(Playlist::parse(clear, "https://h/p.m3u8").is_ok());
    }
}
