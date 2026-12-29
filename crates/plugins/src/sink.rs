//! nori's final audio for a cast (`audio-out`), encoded here and sent on by the host: into a socket
//! the plugin opened, or to each device that fetches it at the door. The engine pumps it in real time
//! (`nori_engine::cast`), or for a deep sink ([`Deep`]) in the bursts the device asks for; no plugin
//! code runs per buffer.
//!
//! At the door it is served as LMS-uPnP serves its continuous stream to UPnP renderers
//! (application/squeezelite/output_http.c in philippe44/LMS-uPnP), whose fixes for picky players
//! this follows: chunked over HTTP/1.1 (a stream without a length that a player does not probe for
//! one), DLNA's headers, and the latest of it kept, so a renderer that reopens it at an offset reads
//! the bytes it read before and one that probes toward its end is answered. A Sony BRAVIA asks HEAD,
//! GET, GET from byte 0, then a range near the end and one past the header: a stream that starts
//! over at each of them is garbage to it.

use std::io::Write;
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use nori_time::{Duration, Instant};

use crate::deep::Deep;
use crate::door::Request;

/// How long a device may hold a write up before it is let go.
const WRITE_WAIT: Duration = Duration::from_secs(2);

/// Frames in a FLAC frame.
const FLAC_BLOCK: usize = 4096;

/// What is kept of a served stream for a device that reopens it at an offset: 4 MiB, 24 s of 44.1 kHz
/// stereo. LMS-uPnP keeps 8 MB in memory.
const KEPT: usize = 4 << 20;

/// A device asking for the whole stream within this long (as nori plays) of the one that last did is
/// the same device finding out what the stream is (a renderer asks GET, then GET from byte 0): it hears
/// the stream from where that one began. Later, the stream starts anew for it from what nori plays now,
/// with what the pump sent ahead of that.
const REASKED_S: u64 = 3;

/// The audio a probe past what was sent is answered with, s: the latest.
const PROBE_S: u64 = 1;

/// What is sent under the lock the engine's pump takes to catch a reopened stream up with the live one;
/// more is sent outside it, so a device reading slowly holds no write of the pump up.
const CATCH_UP_LOCKED: u64 = 64 << 10;

/// DLNA's description of the stream (DLNA guidelines, 7.4.1.3.24), LMS-uPnP's for its continuous one:
/// streaming and background transfer, stalling allowed (a pause holds the connection), DLNA 1.5, its
/// end moving, and byte seeks within what is kept, not all of it.
const DLNA_FEATURES: &str = "DLNA.ORG_OP=00;DLNA.ORG_CI=0;DLNA.ORG_FLAGS=25700000000000000000000000000000";

/// How far ahead of real time the engine's pump runs for a device that buffers ([`Sink::lead`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lead {
    /// Sent at once whenever a device starts the stream: what it holds before it plays.
    pub start_ms: u32,
    /// Held ahead after that, once the device has played the rest down to it: what it needs not to stop
    /// and wait for more.
    pub ms: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    /// 16-bit samples, interleaved: little-endian into a socket (a snapserver's TCP source), big-endian
    /// at the door (`audio/L16`, RFC 2586).
    Pcm16,
    /// 16-bit samples after a WAV header of unknown length.
    Wav,
    /// FLAC with verbatim (uncompressed) subframes: lossless, every decoder plays it, no encoder to run.
    Flac,
}

impl Encoding {
    pub(crate) fn extension(self) -> &'static str {
        match self {
            Encoding::Pcm16 => "pcm",
            Encoding::Wav => "wav",
            Encoding::Flac => "flac",
        }
    }

    pub(crate) fn dlna_features(self) -> String {
        if self == Encoding::Pcm16 { format!("DLNA.ORG_PN=LPCM;{DLNA_FEATURES}") } else { DLNA_FEATURES.into() }
    }

    pub(crate) fn content_type(self, rate: u32, channels: u8) -> String {
        match self {
            Encoding::Pcm16 => format!("audio/L16;rate={rate};channels={channels}"),
            Encoding::Wav => "audio/wav".into(),
            Encoding::Flac => "audio/flac".into(),
        }
    }
}

/// Where a sink's bytes go.
enum To {
    /// A plugin's socket; `gone` once it failed.
    Socket { socket: TcpStream, gone: bool },
    /// The devices fetching it at the door, and what was sent to them lately.
    Listeners { listeners: Vec<Listener>, kept: Kept },
}

/// A device fetching the stream at the door.
struct Listener {
    conn: TcpStream,
    /// Its bytes go in HTTP/1.1 chunks.
    chunked: bool,
}

/// The latest of a served stream, by where each byte is in it: what a device reopening it at an offset
/// is sent again. The ring is made once, as the sink is; the pump only copies into it.
struct Kept {
    ring: Box<[u8]>,
    /// Bytes sent after the header, ever.
    sent: u64,
    /// Where the stream as devices now know it began, in `sent`: its first byte after the header.
    began: u64,
    /// A device asked for the whole stream since it began.
    asked: bool,
}

impl Kept {
    fn new() -> Kept {
        Kept { ring: vec![0; KEPT].into_boxed_slice(), sent: 0, began: 0, asked: false }
    }

    fn push(&mut self, bytes: &[u8]) {
        let n = self.ring.len();
        let bytes = &bytes[bytes.len().saturating_sub(n)..];
        let at = (self.sent % n as u64) as usize;
        let first = bytes.len().min(n - at);
        self.ring[at..at + first].copy_from_slice(&bytes[..first]);
        self.ring[..bytes.len() - first].copy_from_slice(&bytes[first..]);
        self.sent += bytes.len() as u64;
    }

    /// The oldest byte held of the stream devices now know.
    fn oldest(&self) -> u64 {
        self.sent.saturating_sub(self.ring.len() as u64).max(self.began)
    }

    /// Bytes `from` (held) to the latest, onto `out`.
    fn copy(&self, from: u64, out: &mut Vec<u8>) {
        let n = self.ring.len() as u64;
        let mut at = from.max(self.oldest());
        while at < self.sent {
            let start = (at % n) as usize;
            let len = ((self.sent - at) as usize).min(self.ring.len() - start);
            out.extend_from_slice(&self.ring[start..start + len]);
            at += len as u64;
        }
    }
}

/// `bytes` to `conn`, in a chunk if `chunked` (`scratch` holds the chunk).
fn send(conn: &mut TcpStream, chunked: bool, bytes: &[u8], scratch: &mut Vec<u8>) -> bool {
    if bytes.is_empty() {
        return true;
    }
    if !chunked {
        return conn.write_all(bytes).is_ok();
    }
    scratch.clear();
    let _ = write!(scratch, "{:x}\r\n", bytes.len());
    scratch.extend_from_slice(bytes);
    scratch.extend_from_slice(b"\r\n");
    conn.write_all(scratch).is_ok()
}

/// How the engine plays into a sink.
enum Route {
    /// It pumps the music in real time, encoded here.
    Pumped { encoding: Encoding, out: Mutex<Out> },
    /// It speaks nori-sink-protocol over the connection, in the bursts the device asks for.
    Deep(Arc<Deep>),
}

struct Out {
    to: To,
    /// Rate and channels, once the engine opened it.
    format: Option<(u32, u8)>,
    /// The stream's header (WAV, FLAC's STREAMINFO), sent first to each.
    header: Vec<u8>,
    /// Bytes encoded for the next send, kept between writes.
    bytes: Vec<u8>,
    /// The same in an HTTP chunk.
    chunk: Vec<u8>,
    /// FLAC: samples waiting for a full frame, and frames made.
    pending: Vec<i16>,
    frames: u64,
}

/// The last frame becomes audible at this deadline, unless the renderer is paused.
enum Playout {
    Playing(Instant),
    Paused(Duration),
}

pub struct Sink {
    /// The rate and channels the device takes; None: what nori plays (each song's own).
    pub rate: Option<u32>,
    pub channels: Option<u8>,
    /// How far ahead of real time the engine's pump is to run. None: its own short lead.
    pub lead: Option<Lead>,
    /// Exact media type announced to the receiver, when negotiated.
    pub(crate) mime: Option<String>,
    latency_ms: AtomicU32,
    playout: Mutex<Playout>,
    /// A new listener may need another burst while the pump is parked.
    pump: Mutex<Option<std::thread::Thread>>,
    /// A device started the stream anew since the pump last looked: it is sent [`Lead::start_ms`].
    started: AtomicBool,
    route: Route,
}

impl Sink {
    fn pumped(encoding: Encoding, rate: Option<u32>, channels: Option<u8>, to: To) -> Sink {
        let out = Out { to, format: None, header: Vec::new(), bytes: Vec::new(), chunk: Vec::new(), pending: Vec::new(), frames: 0 };
        Sink { rate, channels, lead: None, mime: None, latency_ms: AtomicU32::new(0), playout: Mutex::new(Playout::Paused(Duration::ZERO)), pump: Mutex::new(None), started: AtomicBool::new(false), route: Route::Pumped { encoding, out: Mutex::new(out) } }
    }

    pub(crate) fn to_socket(encoding: Encoding, socket: TcpStream, rate: Option<u32>, channels: Option<u8>) -> Sink {
        let _ = socket.set_write_timeout(Some(WRITE_WAIT));
        Sink::pumped(encoding, rate, channels, To::Socket { socket, gone: false })
    }

    /// A deep sink over `deep`, at `rate` and `channels` if the plugin said them.
    pub fn deep(deep: Arc<Deep>, rate: Option<u32>, channels: Option<u8>) -> Sink {
        Sink { rate, channels, lead: None, mime: None, latency_ms: AtomicU32::new(0), playout: Mutex::new(Playout::Paused(Duration::ZERO)), pump: Mutex::new(None), started: AtomicBool::new(false), route: Route::Deep(deep) }
    }

    pub(crate) fn served(encoding: Encoding) -> Sink {
        Sink::pumped(encoding, None, None, To::Listeners { listeners: Vec::new(), kept: Kept::new() })
    }

    /// A deep sink's connection; None for a sink the engine pumps.
    pub fn connection(&self) -> Option<&Arc<Deep>> {
        match &self.route {
            Route::Deep(deep) => Some(deep),
            Route::Pumped { .. } => None,
        }
    }

    /// What a pumped sink sends; None for a deep one.
    pub(crate) fn encoding(&self) -> Option<Encoding> {
        match &self.route {
            Route::Pumped { encoding, .. } => Some(*encoding),
            Route::Deep(_) => None,
        }
    }

    /// A pumped sink's encoding and output; a deep sink is played over its connection and has neither.
    fn out(&self) -> Option<(Encoding, std::sync::MutexGuard<'_, Out>)> {
        match &self.route {
            Route::Pumped { encoding, out } => Some((*encoding, out.lock().unwrap_or_else(PoisonError::into_inner))),
            Route::Deep(_) => None,
        }
    }

    /// The device's delay, as the plugin said it.
    pub fn latency_us(&self) -> u64 {
        self.latency_ms.load(Ordering::Relaxed) as u64 * 1000
    }

    pub(crate) fn set_latency_ms(&self, ms: u32) {
        self.latency_ms.store(ms, Ordering::Relaxed);
    }

    /// What is still unheard, including while the initial burst plays down without writes.
    pub fn ahead_us(&self) -> u64 {
        let left = match *self.playout.lock().unwrap_or_else(PoisonError::into_inner) {
            Playout::Playing(due) => due.saturating_duration_since(Instant::now()),
            Playout::Paused(held) => held,
        };
        left.as_micros() as u64
    }

    pub fn playing_until(&self, due: Instant) {
        *self.playout.lock().unwrap_or_else(PoisonError::into_inner) = Playout::Playing(due);
    }

    pub fn paused_with(&self, held: Duration) {
        *self.playout.lock().unwrap_or_else(PoisonError::into_inner) = Playout::Paused(held);
    }

    pub fn set_pump(&self, pump: Option<std::thread::Thread>) {
        *self.pump.lock().unwrap_or_else(PoisonError::into_inner) = pump;
    }

    /// Built-in casters publish the URL before the renderer connects. Do not consume the
    /// start of the queue during discovery, HEAD requests or setup.
    pub fn waiting_for_listener(&self) -> bool {
        self.out().is_some_and(|(_, o)| matches!(&o.to, To::Listeners { listeners, .. } if listeners.is_empty()))
    }

    /// Whether a device started the stream anew since the pump last asked.
    pub fn take_started(&self) -> bool {
        self.started.swap(false, Ordering::Acquire)
    }

    /// The music starts at `rate` and `channels`: the stream's header goes out (to the devices that
    /// fetch it later, first).
    pub fn open(&self, rate: u32, channels: u8) {
        let Some((encoding, mut o)) = self.out() else { return };
        // Opened again as it was (a sink of one format, each song resampled to it): the stream goes on
        // as it is. Its header again would be noise in it to a device that read the first.
        if o.format == Some((rate, channels)) {
            return;
        }
        o.format = Some((rate, channels));
        o.header = header(encoding, rate, channels);
        o.pending.clear();
        o.frames = 0;
        let Out { to, header, chunk, .. } = &mut *o;
        match to {
            To::Socket { socket, gone } => *gone |= socket.write_all(header).is_err(),
            // The stream's header, again in it: the bytes each device has heard, and are kept, stay one.
            To::Listeners { listeners, kept } => {
                if kept.sent > 0 {
                    kept.push(header);
                }
                listeners.retain_mut(|l| send(&mut l.conn, l.chunked, header, chunk));
            }
        }
    }

    /// Sends `samples` (interleaved). False once its socket failed: the device is gone.
    pub fn write(&self, samples: &[i16]) -> bool {
        let Some((encoding, mut o)) = self.out() else { return true };
        let Some((_, channels)) = o.format else { return !matches!(o.to, To::Socket { gone: true, .. }) };
        let Out { to, bytes, chunk, pending, frames, .. } = &mut *o;
        bytes.clear();
        match (encoding, &*to) {
            (Encoding::Pcm16, To::Listeners { .. }) => bytes.extend(samples.iter().flat_map(|s| s.to_be_bytes())),
            (Encoding::Pcm16 | Encoding::Wav, _) => bytes.extend(samples.iter().flat_map(|s| s.to_le_bytes())),
            (Encoding::Flac, _) => {
                pending.extend_from_slice(samples);
                let block = FLAC_BLOCK * channels as usize;
                let mut at = 0;
                while pending.len() - at >= block {
                    flac_frame(bytes, &pending[at..at + block], channels, *frames);
                    *frames += 1;
                    at += block;
                }
                pending.drain(..at);
            }
        }
        match to {
            To::Socket { socket, gone } => {
                *gone |= !bytes.is_empty() && socket.write_all(bytes).is_err();
                !*gone
            }
            To::Listeners { listeners, kept } => {
                kept.push(bytes);
                listeners.retain_mut(|l| send(&mut l.conn, l.chunked, bytes, chunk));
                true
            }
        }
    }

    /// A device fetching it at the door, as `request` asks: it hears the stream from now on, or from
    /// where it asks within what is kept. Asked with HEAD (DLNA renderers ask so before they fetch), it
    /// is told only what the stream is.
    pub(crate) fn listen(&self, mut conn: TcpStream, request: &Request) {
        let _ = conn.set_write_timeout(Some(WRITE_WAIT));
        let head_only = request.method.eq_ignore_ascii_case("HEAD");
        if !head_only && !request.method.eq_ignore_ascii_case("GET") {
            let mut response = crate::door::Response::status(405);
            response.headers.push(("Allow".into(), "GET, HEAD".into()));
            return crate::door::respond(&conn, &response);
        }
        let chunked = request.http11 && !head_only;
        let asked = request.header("range").and_then(crate::door::byte_range).map_or(0, |(from, _)| from);
        let Some((encoding, mut o)) = self.out() else { return };
        let (rate, channels) = o.format.unwrap_or((self.rate.unwrap_or(44_100), self.channels.unwrap_or(2)));
        let per_s = rate as u64 * channels as u64 * 2;
        let header = o.header.clone();
        let head_len = header.len() as u64;
        let To::Listeners { kept, .. } = &mut o.to else { return };

        // What it is sent: from where in the stream (`from`, in `kept.sent`), after which part of the
        // header; or, probing past what was sent, the latest audio only.
        let mut probe = false;
        let mut start = false;
        let (header_from, from) = if head_only {
            (Some(0), kept.sent)
        } else if asked == 0 {
            // What nori plays now: the pump wrote ahead of it, a burst for a device that buffers that
            // much before it plays. A FLAC stream is cut only between the frames written.
            let ahead = match encoding {
                Encoding::Flac => 0,
                _ => (self.ahead_us() * per_s / 1_000_000) / (channels as u64 * 2) * (channels as u64 * 2),
            };
            let now = kept.sent.saturating_sub(ahead).max(kept.oldest());
            if !(kept.asked && now.saturating_sub(kept.began) <= REASKED_S * per_s) {
                kept.began = now;
                start = true;
            }
            kept.asked = true;
            (Some(0), kept.began)
        } else if asked < head_len {
            (Some(asked as usize), kept.oldest())
        } else {
            let at = kept.began.saturating_add(asked - head_len);
            if at <= kept.sent {
                (None, at.max(kept.oldest()))
            } else {
                probe = true;
                (None, kept.sent.saturating_sub(PROBE_S * per_s).max(kept.oldest()))
            }
        };
        // Where `from` is in the stream as the device counts it.
        let offset = match header_from {
            Some(h) => h as u64,
            None if probe => asked,
            None => head_len + from - kept.began,
        };
        let end = head_len + kept.sent - kept.began;

        let kind = self.mime.clone().unwrap_or_else(|| encoding.content_type(rate, channels));
        let mut head = format!("Content-Type: {kind}\r\nCache-Control: no-cache\r\nConnection: close\r\n");
        // A live WAV has only a sliding window. Advertising random access to a generic
        // demuxer sends it looking for metadata at the fictitious end before it plays.
        if encoding != Encoding::Wav || request.header("getcontentFeatures.dlna.org").is_some() || request.header("transferMode.dlna.org").is_some() {
            head += "Accept-Ranges: bytes\r\n";
        }
        head += &request.dlna_headers(&encoding.dlna_features());
        if request.header("getAvailableSeekRange.dlna.org").is_some() {
            head += &format!("availableSeekRange.dlna.org: 0 bytes={}-{}\r\n", head_len + kept.oldest() - kept.began, end.saturating_sub(1));
        }

        if probe {
            // A WAV's header says how long the stream is: the latest audio stands for its end, and from
            // there on nothing is sent, as LMS-uPnP answers. A demuxer looking for chunks after the audio
            // finds the end there. A range past the end reports the length with a 416.
            let size = (encoding == Encoding::Wav && header.len() >= 8).then(|| u32::from_le_bytes(header[4..8].try_into().unwrap()) as u64 + 8);
            let mut latest = Vec::new();
            kept.copy(from, &mut latest);
            drop(o);
            let n = (latest.len() as u64).min(size.map_or(u64::MAX, |size| size.saturating_sub(asked)));
            let latest = &latest[latest.len() - n as usize..];
            let total = size.map_or("*".to_string(), |size| size.to_string());
            let (status, range) = match n {
                0 => ("416 Range Not Satisfiable", format!("bytes */{}", size.unwrap_or(end))),
                _ => ("206 Partial Content", format!("bytes {asked}-{}/{total}", asked.saturating_add(n - 1))),
            };
            let _ = write!(conn, "HTTP/1.1 {status}\r\n{head}Content-Range: {range}\r\nContent-Length: {n}\r\n\r\n");
            let _ = conn.write_all(latest);
            return;
        }
        let status = if asked == 0 { "200 OK".to_string() } else { format!("206 Partial Content\r\nContent-Range: bytes {offset}-{}/*", end.max(offset + 1) - 1) };
        if chunked {
            head += "Transfer-Encoding: chunked\r\n";
        }
        drop(o);
        if conn.write_all(format!("HTTP/1.1 {status}\r\n{head}\r\n").as_bytes()).is_err() || head_only {
            return;
        }
        let mut scratch = Vec::new();
        if !send(&mut conn, chunked, header_from.map_or(&[][..], |h| &header[h..]), &mut scratch) {
            return;
        }
        // What was sent since `from`, then the live stream: most of it outside the pump's lock.
        let mut at = from;
        let mut caught = Vec::new();
        loop {
            let Some((_, mut o)) = self.out() else { return };
            let Out { to: To::Listeners { listeners, kept }, .. } = &mut *o else { return };
            caught.clear();
            kept.copy(at, &mut caught);
            if caught.len() as u64 <= CATCH_UP_LOCKED {
                if send(&mut conn, chunked, &caught, &mut scratch) {
                    if start || listeners.is_empty() {
                        self.started.store(true, Ordering::Release);
                        if let Some(pump) = self.pump.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
                            pump.unpark();
                        }
                    }
                    listeners.push(Listener { conn, chunked });
                }
                return;
            }
            at = kept.sent;
            drop(o);
            if !send(&mut conn, chunked, &caught, &mut scratch) {
                return;
            }
        }
    }
}

impl Drop for Sink {
    fn drop(&mut self) {
        if let Route::Pumped { out, .. } = &mut self.route {
            if let Ok(Out { to: To::Listeners { listeners, .. }, .. }) = out.get_mut() {
                for l in listeners {
                    let _ = l.conn.shutdown(Shutdown::Both);
                }
            }
        }
    }
}

fn header(encoding: Encoding, rate: u32, channels: u8) -> Vec<u8> {
    match encoding {
        Encoding::Pcm16 => Vec::new(),
        Encoding::Wav => {
            let block = channels as u16 * 2;
            // A live stream has no length, so it claims one near 4 GiB, as LMS-uPnP does. The data
            // chunk must still fit inside the RIFF one, in whole frames: Android's extractor (so a
            // TV's player) refuses a WAV whose data is said to be longer than the file around it.
            let data = (u32::MAX - 8192) / block as u32 * block as u32;
            let mut h = Vec::with_capacity(44);
            h.extend_from_slice(b"RIFF");
            h.extend_from_slice(&(36 + data).to_le_bytes());
            h.extend_from_slice(b"WAVEfmt ");
            h.extend_from_slice(&16u32.to_le_bytes());
            h.extend_from_slice(&1u16.to_le_bytes());
            h.extend_from_slice(&(channels as u16).to_le_bytes());
            h.extend_from_slice(&rate.to_le_bytes());
            h.extend_from_slice(&(rate * block as u32).to_le_bytes());
            h.extend_from_slice(&block.to_le_bytes());
            h.extend_from_slice(&16u16.to_le_bytes());
            h.extend_from_slice(b"data");
            h.extend_from_slice(&data.to_le_bytes());
            h
        }
        Encoding::Flac => {
            let mut h = b"fLaC".to_vec();
            // The last metadata block, STREAMINFO, 34 bytes.
            h.extend_from_slice(&[0x80, 0, 0, 34]);
            h.extend_from_slice(&(FLAC_BLOCK as u16).to_be_bytes());
            h.extend_from_slice(&(FLAC_BLOCK as u16).to_be_bytes());
            // Frame sizes unknown.
            h.extend_from_slice(&[0; 6]);
            // Rate (20 bits), channels - 1 (3), bits - 1 (5), total samples (36, unknown).
            let packed: u64 = (rate as u64) << 44 | ((channels as u64 - 1) & 7) << 41 | 15 << 36;
            h.extend_from_slice(&packed.to_be_bytes());
            h.extend_from_slice(&[0; 16]);
            h
        }
    }
}

/// One FLAC frame of `samples` (interleaved, [`FLAC_BLOCK`] frames), numbered `number`, onto `out`.
fn flac_frame(out: &mut Vec<u8>, samples: &[i16], channels: u8, number: u64) {
    let start = out.len();
    // Sync, fixed block size; 4096 frames, the rate from STREAMINFO; independent channels, 16 bits.
    out.extend_from_slice(&[0xff, 0xf8, 0xc0, (channels - 1) << 4 | 0b1000]);
    utf8_number(out, number);
    let crc = crc8(&out[start..]);
    out.push(crc);
    for c in 0..channels as usize {
        // A verbatim subframe.
        out.push(0x02);
        for frame in samples.chunks_exact(channels as usize) {
            out.extend_from_slice(&frame[c].to_be_bytes());
        }
    }
    let crc = crc16(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// A frame number as FLAC codes it, UTF-8's way (up to 36 bits).
fn utf8_number(out: &mut Vec<u8>, n: u64) {
    if n < 0x80 {
        return out.push(n as u8);
    }
    let len = match 64 - n.leading_zeros() {
        ..=11 => 2,
        12..=16 => 3,
        17..=21 => 4,
        22..=26 => 5,
        27..=31 => 6,
        _ => 7,
    };
    let lead = (0xff00u16 >> len) as u8;
    out.push(lead | (n >> (6 * (len - 1))) as u8 & !(lead | 0x80 >> len));
    for i in (0..len - 1).rev() {
        out.push(0x80 | (n >> (6 * i)) as u8 & 0x3f);
    }
}

/// FLAC's CRC-8 (polynomial 0x07) and CRC-16 (0x8005) of each byte value, MSB first.
const CRC8: [u8; 256] = {
    let mut t = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = i as u8;
        let mut k = 0;
        while k < 8 {
            crc = if crc & 0x80 != 0 { crc << 1 ^ 0x07 } else { crc << 1 };
            k += 1;
        }
        t[i] = crc;
        i += 1;
    }
    t
};
/// CRC-16 tables for eight bytes at a time: `CRC16[k][b]` is byte `b` followed by `k` zero bytes.
const CRC16: [[u16; 256]; 8] = {
    let mut t = [[0u16; 256]; 8];
    let mut i = 0;
    while i < 256 {
        let mut crc = (i as u16) << 8;
        let mut k = 0;
        while k < 8 {
            crc = if crc & 0x8000 != 0 { crc << 1 ^ 0x8005 } else { crc << 1 };
            k += 1;
        }
        t[0][i] = crc;
        i += 1;
    }
    let mut k = 1;
    while k < 8 {
        let mut i = 0;
        while i < 256 {
            let prev = t[k - 1][i];
            t[k][i] = prev << 8 ^ t[0][(prev >> 8) as usize];
            i += 1;
        }
        k += 1;
    }
    t
};

fn crc8(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |crc, &b| CRC8[(crc ^ b) as usize])
}

fn crc16(bytes: &[u8]) -> u16 {
    let t = &CRC16;
    let (chunks, rest) = bytes.as_chunks::<8>();
    let crc = chunks.iter().fold(0u16, |crc, b| {
        let [hi, lo] = crc.to_be_bytes();
        t[7][(b[0] ^ hi) as usize] ^ t[6][(b[1] ^ lo) as usize] ^ t[5][b[2] as usize] ^ t[4][b[3] as usize] ^ t[3][b[4] as usize] ^ t[2][b[5] as usize] ^ t[1][b[6] as usize] ^ t[0][b[7] as usize]
    });
    rest.iter().fold(crc, |crc, &b| crc << 8 ^ t[0][((crc >> 8) as u8 ^ b) as usize])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    /// A sink into a socket, and the other end.
    fn socket(encoding: Encoding) -> (Sink, TcpStream) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let s = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (other, _) = l.accept().unwrap();
        (Sink::to_socket(encoding, s, Some(48_000), Some(2)), other)
    }

    fn heard(mut other: TcpStream) -> Vec<u8> {
        let mut got = Vec::new();
        other.read_to_end(&mut got).unwrap();
        got
    }

    #[test]
    fn pcm_and_wav_carry_the_samples_as_they_are() {
        let (sink, other) = socket(Encoding::Wav);
        sink.open(48_000, 2);
        assert!(sink.write(&[1, -2, 3, -4]));
        drop(sink);
        let got = heard(other);
        assert_eq!((&got[..4], &got[8..16], u32::from_le_bytes(got[24..28].try_into().unwrap())), (&b"RIFF"[..], &b"WAVEfmt "[..], 48_000));
        assert_eq!(&got[44..], &[1, 0, 0xfe, 0xff, 3, 0, 0xfc, 0xff]);
        let size = |at: usize| u32::from_le_bytes(got[at..at + 4].try_into().unwrap());
        assert_eq!((size(4) - size(40), size(40) % 4), (36, 0), "the data chunk fits the RIFF one, in whole frames");

        let (sink, other) = socket(Encoding::Pcm16);
        sink.open(48_000, 2);
        sink.write(&[1, -2]);
        drop(sink);
        assert_eq!(heard(other), [1, 0, 0xfe, 0xff], "little-endian, no header, into a socket");
    }

    /// A device asking the served stream as `request` (its line and headers) says: the sink listens on
    /// one end, the device's end is returned.
    fn ask(sink: &Sink, request: &str) -> TcpStream {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let device = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        device.set_read_timeout(Some(nori_testdir::STUCK)).unwrap();
        let (conn, _) = l.accept().unwrap();
        let mut lines = request.split("\r\n");
        let mut first = lines.next().unwrap().split(' ');
        let method = first.next().unwrap().to_string();
        let path = first.next().unwrap().to_string();
        let http11 = first.next() == Some("HTTP/1.1");
        let headers = lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_string(), v.trim().to_string())).collect();
        sink.listen(conn, &Request { method, path, query: None, headers, body: Vec::new(), http11 });
        device
    }

    /// [`ask`] by a device that reads as it is sent, as a renderer does: what it heard ([`answer`]).
    fn ask_reading(sink: &Sink, request: &str) -> std::thread::JoinHandle<(String, Vec<u8>)> {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let reading = std::thread::spawn(move || {
            let device = TcpStream::connect(addr).unwrap();
            device.set_read_timeout(Some(nori_testdir::STUCK)).unwrap();
            answer(device)
        });
        let (conn, _) = l.accept().unwrap();
        let (method, rest) = request.split_once(' ').unwrap();
        let mut lines = rest.split("\r\n");
        let path = lines.next().unwrap().split(' ').next().unwrap().to_string();
        let headers = lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_string(), v.trim().to_string())).collect();
        sink.listen(conn, &Request { method: method.to_string(), path, query: None, headers, body: Vec::new(), http11: true });
        reading
    }

    /// What a device heard until the sink let it go: the head, and the body unchunked if it came so. One
    /// that stops reading is let go in the middle of a chunk.
    fn answer(device: TcpStream) -> (String, Vec<u8>) {
        let got = heard(device);
        let split = got.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
        let head = String::from_utf8_lossy(&got[..split]).into_owned();
        let mut body = got[split..].to_vec();
        if head.contains("Transfer-Encoding: chunked") {
            let (mut plain, mut at) = (Vec::new(), 0);
            while let Some(eol) = body.get(at..).and_then(|b| b.windows(2).position(|w| w == b"\r\n")) {
                let n = usize::from_str_radix(std::str::from_utf8(&body[at..at + eol]).unwrap(), 16).unwrap();
                at += eol + 2;
                plain.extend_from_slice(&body[at..body.len().min(at + n)]);
                at += n + 2;
            }
            body = plain;
        }
        (head, body)
    }

    fn samples(n: usize, from: usize) -> Vec<i16> {
        (from..from + n).map(|i| (i % 30_000) as i16).collect()
    }

    fn le(samples: &[i16]) -> Vec<u8> {
        samples.iter().flat_map(|s| s.to_le_bytes()).collect()
    }

    /// A Sony BRAVIA's requests for nori's sound, as it made them: HEAD, GET, HEAD, GET from byte 0, a
    /// range near the end, and one past the header. Each is answered as a file server would answer it,
    /// from one stream: the same bytes at the same offsets, however often it reopens it.
    #[test]
    fn a_renderer_that_reopens_the_stream_hears_it_as_it_heard_it_before() {
        let sink = Sink::served(Encoding::Wav);
        sink.open(44_100, 2);
        sink.write(&samples(44_100, 0));

        let dlna = "transferMode.dlna.org: Streaming\r\ngetcontentFeatures.dlna.org: 1";
        let (head, body) = answer(ask(&sink, &format!("HEAD /a/wav HTTP/1.1\r\n{dlna}")));
        assert!(head.starts_with("HTTP/1.1 200 OK") && head.contains("Content-Type: audio/wav") && head.contains("Accept-Ranges: bytes"), "{head}");
        assert!(head.contains("transferMode.dlna.org: Streaming") && head.contains(&format!("contentFeatures.dlna.org: {DLNA_FEATURES}")), "{head}");
        assert!(!head.contains("Transfer-Encoding") && body.is_empty(), "{head}");

        assert!(sink.waiting_for_listener() && !sink.take_started(), "HEAD must not start the pump");

        // The first GET hears the stream from now (not what was played before anyone asked), chunked.
        let first = ask(&sink, &format!("GET /a/wav HTTP/1.1\r\n{dlna}"));
        assert!(!sink.waiting_for_listener() && sink.take_started());
        let a = samples(4096, 44_100);
        sink.write(&a);
        // From byte 0 again, moments later: the same stream, from the same start.
        let again = ask(&sink, "GET /a/wav HTTP/1.1\r\nRange: bytes=0-");
        let b = samples(4096, 48_196);
        sink.write(&b);
        // Probed far past what was sent: the latest audio, and the connection ends.
        let (head, latest) = answer(ask(&sink, "GET /a/wav HTTP/1.1\r\nRange: bytes=1380533830-"));
        assert!(head.starts_with("HTTP/1.1 206") && head.contains("Content-Range: bytes 1380533830-") && head.contains(&format!("Content-Length: {}", latest.len())), "{head}");
        assert!(latest == [le(&a), le(&b)].concat(), "the latest audio of the stream it knows");
        // At the end the header says, which FFmpeg reads for chunks after the audio: nothing there, and
        // just before it only what is left.
        let size = u32::from_le_bytes(header(Encoding::Wav, 44_100, 2)[4..8].try_into().unwrap()) as u64 + 8;
        let (head, past) = answer(ask(&sink, &format!("GET /a/wav HTTP/1.1\r\nRange: bytes={size}-")));
        assert!(head.starts_with("HTTP/1.1 416") && head.contains(&format!("Content-Range: bytes */{size}")) && past.is_empty(), "{head}");
        let (head, end) = answer(ask(&sink, &format!("GET /a/wav HTTP/1.1\r\nRange: bytes={}-", size - 10)));
        assert!(head.contains(&format!("Content-Range: bytes {}-{}/{size}", size - 10, size - 1)) && end == le(&b)[le(&b).len() - 10..], "{head}");
        // Reopened past the header, at the first GET's byte 44 + 4096: exactly what it heard there.
        let middle = ask(&sink, "GET /a/wav HTTP/1.1\r\nRange: bytes=4140-");
        let c = samples(4096, 52_292);
        sink.write(&c);
        // An HTTP/1.0 client is sent the bytes as they are.
        let old = ask(&sink, "GET /a/wav HTTP/1.0");
        let d = samples(4096, 56_388);
        sink.write(&d);
        // Asked for the whole stream long after: it starts anew, from now, as nori plays.
        sink.write(&samples(44_100 * 2 * 4, 60_484));
        let later = ask(&sink, "GET /a/wav HTTP/1.1");
        let e = samples(4096, 413_284);
        sink.write(&e);
        drop(sink);

        let header_and = |parts: &[&[i16]]| {
            let mut v = header(Encoding::Wav, 44_100, 2);
            for p in parts {
                v.extend(le(p));
            }
            v
        };
        let (head, body) = answer(first);
        assert!(head.starts_with("HTTP/1.1 200 OK") && head.contains("Transfer-Encoding: chunked"), "{head}");
        assert!(body.starts_with(&header_and(&[&a, &b, &c, &d])), "the first GET: the header, then what was played from then");
        let (head, body) = answer(again);
        assert!(head.starts_with("HTTP/1.1 200 OK") && !head.contains("Accept-Ranges"), "a live WAV must not invite MPD to seek to its declared end: {head}");
        assert!(body.starts_with(&header_and(&[&a, &b, &c, &d])), "from byte 0 again: the same bytes");
        let (head, body) = answer(middle);
        assert!(head.starts_with("HTTP/1.1 206") && head.contains("Content-Range: bytes 4140-"), "{head}");
        let mut rest = le(&a)[4096..].to_vec();
        for p in [&b, &c, &d] {
            rest.extend(le(p));
        }
        assert!(body.starts_with(&rest), "from byte 4140: what the first GET heard there");
        let (head, body) = answer(old);
        assert!(!head.contains("Transfer-Encoding") && body.starts_with(&header_and(&[&a, &b, &c, &d])), "HTTP/1.0: plain bytes: {head}");
        let (_, body) = answer(later);
        assert!(body == header_and(&[&e]), "long after: the header, then from now");
    }

    /// The engine's pump runs a lead ahead of real time for a renderer that plays only once it holds
    /// seconds (Android's player waits for 2 MiB), all of it sent as the stream is opened.
    #[test]
    fn a_renderer_that_plays_only_once_it_holds_seconds_is_sent_them_at_once() {
        let second = 88_200;
        let sink = Sink::served(Encoding::Wav);
        sink.open(44_100, 2);
        sink.write(&samples(second, 0));
        // 5 s ahead of what nori plays: the stream as heard now starts there.
        let lead = samples(5 * second, second);
        sink.write(&lead);
        sink.paused_with(Duration::from_secs(5));
        let first = ask_reading(&sink, "GET /a/wav HTTP/1.1");
        assert!(sink.take_started(), "the device starts the stream: the pump sends the start's lead");
        let a = samples(second / 10, 6 * second);
        sink.write(&a);
        // From byte 0 again moments later, as nori plays, though more than REASKED_S was sent since.
        let again = ask_reading(&sink, "GET /a/wav HTTP/1.1\r\nRange: bytes=0-");
        assert!(!sink.take_started(), "the same device finding out what the stream is");
        // Paused, and reopened long after: from what nori plays now, with the lead ahead of it again.
        let b = samples(4 * second, 6 * second + second / 10);
        sink.write(&b);
        let later = ask_reading(&sink, "GET /a/wav HTTP/1.1");
        assert!(sink.take_started(), "started anew");
        drop(sink);

        let header_and = |parts: &[&[i16]]| {
            let mut v = header(Encoding::Wav, 44_100, 2);
            for p in parts {
                v.extend(le(p));
            }
            v
        };
        assert!(first.join().unwrap().1.starts_with(&header_and(&[&lead, &a, &b])), "the first GET: the lead, then on");
        assert!(again.join().unwrap().1.starts_with(&header_and(&[&lead, &a, &b])), "again from byte 0: the same bytes");
        let all = [lead, a, b].concat();
        assert!(later.join().unwrap().1 == header_and(&[&all[all.len() - 5 * second..]]), "long after: the lead before the latest");
    }

    #[test]
    fn a_gone_device_is_said() {
        let (sink, other) = socket(Encoding::Pcm16);
        sink.open(48_000, 2);
        drop(other);
        let big = vec![0i16; 1 << 16];
        let gone = (0..50).any(|_| !sink.write(&big));
        assert!(gone);
    }

    /// Time to send a minute of stereo, per encoding, to a served stream nobody fetches yet. Not a check:
    /// `cargo test --release -p nori-plugins --lib sink::tests::a_minute_sent -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn a_minute_sent() {
        let samples: Vec<i16> = (0..44_100 * 2).map(|i| ((i * 7919) % 65_536) as i16).collect();
        for encoding in [Encoding::Pcm16, Encoding::Flac] {
            let sink = Sink::served(encoding);
            sink.open(44_100, 2);
            let start = std::time::Instant::now();
            for _ in 0..60 {
                for block in samples.chunks(4096) {
                    sink.write(block);
                }
            }
            println!("perf: {} a minute in {:.1} ms", encoding.extension(), start.elapsed().as_secs_f64() * 1000.0);
        }
    }

    #[test]
    fn flac_frames_are_whole_blocks_a_decoder_checks() {
        use nori_player::decode::{Codec, Decoder};
        let (sink, other) = socket(Encoding::Flac);
        sink.open(44_100, 2);
        let samples: Vec<i16> = (0..FLAC_BLOCK as i32 * 2 * 2 + 10).map(|i| (i * 37 % 65_536 - 32_768) as i16).collect();
        sink.write(&samples[..1000]);
        sink.write(&samples[1000..]);
        drop(sink);
        let got = heard(other);
        assert_eq!(&got[..4], b"fLaC");
        let frame = 4 + 4 + 34;
        let size = 4 + 1 + 1 + 2 * (1 + FLAC_BLOCK * 2) + 2;
        assert_eq!(got.len(), frame + 2 * size, "two whole frames; the rest waits for its block");
        let mut decoder = Decoder::new(Codec::Flac, 44_100, 2, Some(&got[..frame]), false).unwrap();
        for (n, f) in got[frame..].chunks(size).enumerate() {
            assert_eq!((f[0], f[1], f[4] as usize), (0xff, 0xf8, n));
            assert_eq!(crc8(&f[..5]), f[5]);
            assert_eq!(crc16(&f[..size - 2]), u16::from_be_bytes([f[size - 2], f[size - 1]]));
            let block = decoder.decode_lent(f).unwrap();
            assert_eq!((block.rate, block.channels, block.samples.len()), (44_100, 2, FLAC_BLOCK * 2));
            for (i, &sample) in block.samples.iter().enumerate() {
                assert_eq!(sample, f32::from(samples[n * FLAC_BLOCK * 2 + i]) / 32768.0, "block {n}, sample {i}");
            }
        }
        let mut utf8 = Vec::new();
        for (n, coded) in [(0x7f, vec![0x7f]), (0x80, vec![0xc2, 0x80]), (0x10ffff, vec![0xf4, 0x8f, 0xbf, 0xbf])] {
            utf8.clear();
            utf8_number(&mut utf8, n);
            assert_eq!(utf8, coded, "{n:x}");
        }
        // CRC-16/UMTS and CRC-8/SMBUS check values (FLAC's).
        assert_eq!((crc16(b"123456789"), crc8(b"123456789")), (0xfee8, 0xf4));
        // Eight bytes at a time, as one at a time, at every length's remainder.
        let bitwise = |bytes: &[u8]| {
            bytes.iter().fold(0u16, |mut crc, &b| {
                crc ^= (b as u16) << 8;
                for _ in 0..8 {
                    crc = if crc & 0x8000 != 0 { crc << 1 ^ 0x8005 } else { crc << 1 };
                }
                crc
            })
        };
        let bytes: Vec<u8> = (0..300u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
        for len in 0..bytes.len() {
            assert_eq!(crc16(&bytes[..len]), bitwise(&bytes[..len]), "{len} bytes");
        }
    }
}
