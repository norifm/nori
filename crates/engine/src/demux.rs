//! Containers read with symphonia's format readers (MP3, FLAC, Ogg Vorbis/Opus, MP4 AAC/ALAC, WAV),
//! decoded by `nori_player::decode` (the decoder every platform uses). Encoder delay and padding are cut
//! so songs join sample-exactly; seeks are sample-exact.
//!
//! A song still downloading is opened on a thread of its own (opening reads its first, and for some
//! MP4s last, bytes); the engine is woken when it is open and never waits for the network. MP3 and FLAC
//! packets, WAV samples and a live MP3 stream's frames are read into reused buffers (other container
//! readers allocate one buffer per packet), and decoding allocates nothing.
//!
//! [`Demuxed::load_packets`] reads undecoded packets for audio offload, with the encoder delay and
//! padding as that output takes them and each packet's frame count.

use std::collections::VecDeque;
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::Thread;

use nori_player::automix::resample::{Resampler, Tables};
use nori_player::decode::{he_aac, later_seek_skip, rounded_i16, Codec, Decoder, LaterDecoder, Platform, Setup, MP3_DECODER_DELAY};
use nori_player::pcm::{Encoding, Format};
use nori_player::pipeline::Reading;
use nori_player::queue::PlaybackError;
use nori_player::types::FileQuality;
use parking_lot::Mutex;
use symphonia::core::codecs::audio::well_known::*;
use symphonia::core::codecs::audio::{AudioCodecId, AudioCodecParameters};
use symphonia::core::errors::{Error as SymphoniaError, SeekErrorKind};
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::well_known::{FORMAT_ID_ADTS, FORMAT_ID_AIFF, FORMAT_ID_FLAC, FORMAT_ID_MKV, FORMAT_ID_MP1, FORMAT_ID_MP2, FORMAT_ID_MP3, FORMAT_ID_OGG, FORMAT_ID_WAVE};
use symphonia::core::formats::{FormatId, FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream, MediaSourceStreamOptions, ReadBytes};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::{Time, Timestamp};

use crate::fragment::{Entry, Shifted};
use crate::mpeg::{Frame, Frames};
use crate::panic_words;
use crate::source::{Loader, ReadAhead, Tried};

/// A WebM is read from its start up to a place within this of it, ms, not entered near the place.
const WEBM_COUNTED_MS: i64 = 5_000;

/// Opus decodes at 48 kHz even when the input rate in the header differs.
const OPUS_RATE: u32 = 48_000;
/// Decode at least 80 ms before an Opus seek target (RFC 7845).
const OPUS_PRE_ROLL_MS: i64 = 80;
/// Frames read before an MP4 seek target for the decoder to warm up: two AAC frames.
const AAC_WARM_UP: i64 = 2048;
/// Times a song is reopened after its length turned out shorter than promised (`Demuxed::start`).
const REOPENS: usize = 3;

/// A WAV file's sample format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pcm {
    U8,
    S16,
    S24,
    S32,
    F32,
}

impl Pcm {
    fn of(codec: AudioCodecId) -> Option<Pcm> {
        Some(match codec {
            CODEC_ID_PCM_U8 => Pcm::U8,
            CODEC_ID_PCM_S16LE => Pcm::S16,
            CODEC_ID_PCM_S24LE => Pcm::S24,
            CODEC_ID_PCM_S32LE => Pcm::S32,
            CODEC_ID_PCM_F32LE => Pcm::F32,
            _ => return None,
        })
    }

    fn width(self) -> usize {
        match self {
            Pcm::U8 => 1,
            Pcm::S16 => 2,
            Pcm::S24 => 3,
            Pcm::S32 | Pcm::F32 => 4,
        }
    }

    /// A stored sample as float.
    fn value(self, b: &[u8]) -> f32 {
        match self {
            Pcm::U8 => (b[0] as f32 - 128.0) / 128.0,
            Pcm::S16 => i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0,
            Pcm::S24 => i32::from_le_bytes([0, b[0], b[1], b[2]]) as f32 / 2_147_483_648.0,
            Pcm::S32 => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0,
            Pcm::F32 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        }
    }

    /// Appends stored samples to `out` in `to` (16-bit rounded as the decoder rounds, or float).
    fn put(self, stored: &[u8], to: Encoding, out: &mut Vec<u8>) {
        if (self, to) == (Pcm::S16, Encoding::Pcm16) {
            return out.extend_from_slice(stored);
        }
        let at = out.len();
        out.resize(at + stored.len() / self.width() * to.width(), 0);
        let made = out[at..].chunks_exact_mut(to.width());
        for (o, b) in made.zip(stored.chunks_exact(self.width())) {
            match (self, to) {
                (Pcm::U8, Encoding::Pcm16) => o.copy_from_slice(&(((b[0] as i16) - 128) << 8).to_le_bytes()),
                (_, Encoding::Pcm16) => o.copy_from_slice(&rounded_i16(self.value(b)).to_le_bytes()),
                (_, Encoding::Float) => o.copy_from_slice(&self.value(b).to_le_bytes()),
            }
        }
    }
}

/// Appends `samples` to `out` in `to`, in one pass.
fn put(samples: &[f32], to: Encoding, out: &mut Vec<u8>) {
    let at = out.len();
    out.resize(at + samples.len() * to.width(), 0);
    match to {
        Encoding::Pcm16 => out[at..].as_chunks_mut::<2>().0.iter_mut().zip(samples).for_each(|(o, &v)| *o = rounded_i16(v).to_le_bytes()),
        Encoding::Float => out[at..].as_chunks_mut::<4>().0.iter_mut().zip(samples).for_each(|(o, v)| *o = v.to_le_bytes()),
    }
}

enum Inner {
    Coded(Box<Decoder>),
    /// Decoded by the platform, which answers later ([`Later`]).
    Later(Box<Later>),
    Pcm(Pcm),
    /// Read as packets, not decoded.
    Raw,
}

/// Packets fed to a decoder that answers later before the oldest is taken back: a few hundred ms of
/// music, so it decodes while the engine does other work.
const LATER_AHEAD: usize = 16;

/// A song decoded by a platform decoder that answers later (a browser's WebCodecs): packets are fed
/// ahead of the reading, and each one's samples are taken back in order with its own stamps, so they are
/// placed as a decoder's on the spot would be.
struct Later {
    dec: Box<dyn LaterDecoder>,
    /// The stamps of the packets fed and not taken back, oldest first.
    fed: VecDeque<Stamps>,
    /// The packets ran out: what was fed is decoded to its end.
    finished: bool,
    /// Frames still to drop from the start: the MP3 decoder's delay without a LAME header; after a seek,
    /// `seek_skip` ([`nori_player::decode::later_seek_skip`]).
    skip: usize,
    seek_skip: usize,
    /// The packet taken back last: its samples, and the frames dropped from their start.
    out: Vec<f32>,
    from: usize,
}

/// A packet's stamps, kept while it decodes.
#[derive(Debug, Clone, Copy)]
struct Stamps {
    pts: i64,
    trim_start: i64,
    trim_end: i64,
}

/// What a decoder that answers later has to hand.
enum Took {
    /// The oldest packet's samples (in `Later::out`), its stamps, channels and rate.
    Packet(Stamps, usize, u32),
    /// The oldest packet would not decode.
    Bad,
    Broken,
    /// Still decoding.
    Waiting,
    /// Every packet is taken back.
    Done,
}

impl Later {
    fn new(dec: Box<dyn LaterDecoder>, codec: Codec, delay_known: bool, config: Option<&[u8]>) -> Later {
        let skip = if codec == Codec::Mp3 && !delay_known { MP3_DECODER_DELAY } else { 0 };
        Later { dec, fed: VecDeque::new(), finished: false, skip, seek_skip: later_seek_skip(codec, config), out: Vec::new(), from: 0 }
    }

    /// Feeds packets of `track` (stamped at `rate`) up to [`LATER_AHEAD`] ahead.
    fn feed(&mut self, reader: &mut Packets, track: u32, rate: u32) {
        while !self.finished && self.fed.len() < LATER_AHEAD {
            match reader.next_packet(track) {
                Ok(Some(p)) => {
                    self.dec.feed(p.data, p.pts * 1_000_000 / rate.max(1) as i64);
                    self.fed.push_back(Stamps { pts: p.pts, trim_start: p.trim_start, trim_end: p.trim_end });
                }
                // Its bytes are still on their way.
                Err(e) if for_now(&e) => return,
                _ => {
                    self.finished = true;
                    self.dec.finish();
                }
            }
        }
    }

    fn take(&mut self) -> Took {
        if self.fed.is_empty() {
            return if self.finished { Took::Done } else { Took::Waiting };
        }
        self.out.clear();
        match self.dec.take(&mut self.out) {
            None => Took::Waiting,
            Some(Err(nori_player::decode::Fault::Broken)) => Took::Broken,
            Some(Err(_)) => {
                self.fed.pop_front();
                Took::Bad
            }
            Some(Ok((channels, rate))) => {
                let stamps = self.fed.pop_front().expect("checked");
                let channels = channels.max(1);
                let drop = self.skip.min(self.out.len() / channels);
                self.skip -= drop;
                self.from = drop * channels;
                Took::Packet(stamps, channels, rate)
            }
        }
    }

    /// Whether reading on would find samples (or the end) rather than wait for the platform.
    fn ready(&self) -> bool {
        self.dec.ready() || (self.finished && self.fed.is_empty())
    }

    /// A seek: what was fed is dropped, and the decoder starts afresh.
    fn reset(&mut self) {
        self.dec.reset();
        self.fed.clear();
        self.finished = false;
        self.skip = self.seek_skip;
    }
}

/// How a stream is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Play,
    /// Decoded for measuring: HE-AAC by its core, where symphonia takes its setup. One announcing SBR first is
    /// refused: only a platform's decoder plays it, whose delay against the core is not known here.
    Measure,
    /// Undecoded packets for an output that decodes them.
    Packets,
}

/// How to open a stream.
#[derive(Clone, Copy)]
struct Spec<'a> {
    hint: Option<&'a str>,
    from_ms: i64,
    /// A passage may skip to here only if the samples match decoding from the start.
    passage_ms: i64,
    /// The tagged length, for a container that does not say.
    duration_ms: Option<i64>,
    encoding: Encoding,
    mode: Mode,
    /// Every byte is here: MP4 gapless boxes and WebM's padding are read wherever they are.
    whole: bool,
    /// The source's length is the song's; otherwise it is read in order as of unknown length ([`Unsized`]).
    sized: bool,
    /// The loader can leave a gap in its copy and request a range beyond an embedded cover.
    skip_tag: bool,
    /// Decodes HE-AAC when playing.
    platform: Platform,
    /// The song time the source starts at (a transcode the server began there); `from_ms` and
    /// `duration_ms` are the source's own.
    offset_ms: i64,
    /// Target bitrate (kbps) of a transcoded stream whose byte length is unknown.
    target_kbps: Option<u32>,
    /// Where the source is entered for a time (ms), when it knows ([`Loader::enter`]).
    enter: Option<&'a dyn Fn(i64) -> Option<Entry>>,
}

impl<'a> Spec<'a> {
    fn new(hint: Option<&'a str>, from_ms: i64, duration_ms: Option<i64>, encoding: Encoding, mode: Mode) -> Self {
        Spec { hint, from_ms, passage_ms: 0, duration_ms, encoding, mode, whole: true, sized: true, skip_tag: false, platform: Platform::default(), offset_ms: 0, target_kbps: None, enter: None }
    }

    /// Song `from_ms` (of `duration_ms`) in a source that starts at song time `offset_ms` when `started`
    /// says the server began it there (a transcode, which comes without a length).
    fn at(self, offset_ms: i64, started: bool) -> Self {
        match offset_ms {
            o if o > 0 && started => Spec { from_ms: self.from_ms - o, duration_ms: self.duration_ms.map(|d| d - o), offset_ms: o, ..self },
            _ => self,
        }
    }
}

/// A compression an offload output may decode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coding {
    Mp3,
    /// Only a cast's device decodes it (`cast::deep`); no phone's DSP does.
    Flac,
    /// AAC Low Complexity.
    Aac,
    Opus,
}

impl Coding {
    pub fn name(self) -> &'static str {
        match self {
            Coding::Mp3 => "MP3",
            Coding::Flac => "FLAC",
            Coding::Aac => "AAC-LC",
            Coding::Opus => "Opus",
        }
    }
}

/// A compressed stream, as an offload output is asked about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Coded {
    pub coding: Coding,
    pub rate: u32,
    pub channels: usize,
}

/// A song read as packets: their format, and the encoder gap the output should cut.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodedSong {
    pub coded: Coded,
    /// Bits per second from bytes and length (0 unknown), for sizing a track.
    pub bitrate: u32,
    /// Frames to cut at the start and end, as media3 passes them to an offload AudioTrack (LAME tag, MP4
    /// edit list). Opus pre-skip is in its header.
    pub delay: u32,
    pub padding: u32,
    /// The codec header (Opus's `OpusHead`).
    pub setup: Option<Box<[u8]>>,
    /// First audible frame in the song, after any Opus pre-skip.
    pub from_frame: i64,
}

/// A track's time base, to count its stamps in frames: a WebM's count milliseconds.
#[derive(Clone, Copy)]
struct Ticks {
    numer: i64,
    denom: i64,
    rate: i64,
}

impl Ticks {
    fn of(time_base: Option<symphonia::core::units::TimeBase>, rate: u32) -> Ticks {
        let (numer, denom) = time_base.map_or((1, rate as i64), |t| (t.numer.get() as i64, t.denom.get() as i64));
        Ticks { numer, denom, rate: rate as i64 }
    }

    fn frames(self, ts: i64) -> i64 {
        (ts as i128 * (self.numer * self.rate) as i128 / self.denom.max(1) as i128) as i64
    }
}

/// A song's packets: symphonia's container reader (with a reused packet buffer), `mpeg.rs` for
/// a live MP3 stream, or a WAV file's samples.
enum Packets {
    Container(Box<dyn FormatReader + 'static>, Vec<u8>),
    Mpeg(Frames),
    Wav(WavData),
}

/// A packet as read, its bytes lent by the reader: first frame, and the encoder delay and padding at
/// its ends.
struct Got<'a> {
    pts: i64,
    trim_start: i64,
    trim_end: i64,
    data: &'a [u8],
}

impl Packets {
    /// The next packet of `track`; None at the end. `WouldBlock` means try again later.
    fn next_packet(&mut self, track: u32) -> symphonia::core::errors::Result<Option<Got<'_>>> {
        match self {
            Packets::Container(r, buf) => {
                let header = loop {
                    match r.next_packet_into(buf)? {
                        Some(h) if h.track_id != track => continue,
                        h => break h,
                    }
                };
                Ok(header.map(|h| Got { pts: h.pts.get(), trim_start: h.trim_start.get() as i64, trim_end: h.trim_end.get() as i64, data: buf.as_slice() }))
            }
            Packets::Mpeg(f) => Ok(f.next_frame()?.map(|Frame { pts, data }| Got { pts: pts as i64, trim_start: 0, trim_end: 0, data })),
            Packets::Wav(w) => Ok(w.next()?.map(|(pts, data)| Got { pts, trim_start: 0, trim_end: 0, data })),
        }
    }

    fn container(&mut self) -> Option<&mut Box<dyn FormatReader + 'static>> {
        match self {
            Packets::Container(r, _) => Some(r),
            Packets::Mpeg(_) | Packets::Wav(_) => None,
        }
    }
}

/// Frames of a WAV file read at a time, as symphonia's reader packs them.
const WAV_FRAMES: usize = 1152;

/// A WAV file's samples, read straight into one buffer a few frames at a time.
struct WavData {
    source: MediaSourceStream<'static>,
    /// Byte position of the first frame, and of the data's end (`None`: the stream's).
    start: u64,
    end: Option<u64>,
    frame_bytes: usize,
    /// Bytes read, `filled` of them; the first `handed` were handed out last.
    buf: Vec<u8>,
    filled: usize,
    handed: usize,
    /// The next frame read.
    frame: i64,
}

impl WavData {
    /// The data chunk of the WAV `source`, which is at its first frame.
    fn new(source: MediaSourceStream<'static>, frame_bytes: usize, frames: Option<u64>) -> WavData {
        let start = source.pos();
        let end = frames.map(|n| start + n * frame_bytes as u64);
        WavData { source, start, end, frame_bytes, buf: vec![0; WAV_FRAMES * frame_bytes], filled: 0, handed: 0, frame: 0 }
    }

    /// The next whole frames and the first one's index; None at the end.
    fn next(&mut self) -> io::Result<Option<(i64, &[u8])>> {
        self.buf.copy_within(self.handed..self.filled, 0);
        self.filled -= self.handed;
        let left = self.end.map_or(u64::MAX, |e| e.saturating_sub(self.source.pos()));
        let want = (self.buf.len() as u64).min(self.filled as u64 + left) as usize;
        while self.filled < want {
            match self.source.read(&mut self.buf[self.filled..want]) {
                Ok(0) => break,
                Ok(n) => self.filled += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        self.handed = self.filled / self.frame_bytes * self.frame_bytes;
        if self.handed == 0 {
            return Ok(None);
        }
        let first = self.frame;
        self.frame += (self.handed / self.frame_bytes) as i64;
        Ok(Some((first, &self.buf[..self.handed])))
    }

    /// Reads from frame `frame` on; false past the end.
    fn seek(&mut self, frame: i64) -> io::Result<bool> {
        let to = self.start + frame as u64 * self.frame_bytes as u64;
        if self.end.is_some_and(|e| to > e) {
            return Ok(false);
        }
        if self.source.is_seekable() {
            self.source.seek(SeekFrom::Start(to))?;
        } else {
            let at = self.source.pos();
            if to < at {
                return Err(io::Error::new(io::ErrorKind::Unsupported, "a stream read in order is not seeked back"));
            }
            self.source.ignore_bytes(to - at)?;
        }
        (self.filled, self.handed, self.frame) = (0, 0, frame);
        Ok(true)
    }
}

/// After an MP3 reset the decoder drops its filterbank delay. Without a LAME header
/// the packet is already stamped from its first decoded sample.
fn song_frame(codec: Option<Codec>, delay_known: bool, pts: i64) -> i64 {
    if codec == Some(Codec::Mp3) && delay_known { pts + MP3_DECODER_DELAY as i64 } else { pts }
}

/// A read to retry later, not a failure.
fn for_now(e: &SymphoniaError) -> bool {
    matches!(e, SymphoniaError::IoError(e) if e.kind() == io::ErrorKind::WouldBlock)
}

/// A seek past the song's end.
fn past_end(e: &SymphoniaError) -> bool {
    match e {
        SymphoniaError::SeekError(SeekErrorKind::OutOfRange) => true,
        SymphoniaError::IoError(e) => e.kind() == io::ErrorKind::UnexpectedEof,
        _ => false,
    }
}

/// Silent packets (broken, skipped, before a seek target) read in one call before returning empty, so
/// a stream of broken packets never holds the engine's thread.
const IDLE_PACKETS: u32 = 64;

/// One song being read: container, decoder, and the last decoded buffer.
struct Stream {
    reader: Packets,
    track: u32,
    inner: Inner,
    codec: Option<Codec>,
    /// The container states the encoder delay (an MP3's LAME header).
    delay_known: bool,
    format: Format,
    buf: Vec<u8>,
    /// The next frame out, from the song's start; None after a seek until a packet says.
    frame: Option<i64>,
    /// Frames before this are decoded and dropped (after a seek).
    skip_to: i64,
    at_us: i64,
    duration_us: i64,
    ended: bool,
    decode_failure: Option<&'static str>,
    /// The first buffer was decoded while opening (to learn the true format) and not handed out.
    primed: bool,
    /// Space for one encoded frame in a raw MP3 or FLAC stream.
    frame_bytes: Option<u64>,
    /// An MP4's encoder delay and music end, in decoder frames, from `iTunSMPB` or the edit list
    /// (symphonia reads neither).
    mp4: Option<(i64, i64)>,
    /// A WebM block's padding, by packet timestamp ([`crate::webm::Discards::frames`]; symphonia
    /// drops it).
    discards: Vec<(i64, u32)>,
    /// Stored bits per sample (0 unknown).
    bits: u32,
    /// Actual file facts read from the container and audio track.
    file_quality: FileQuality,
    /// The compression's name, for reports.
    compression: &'static str,
    /// Read as packets: their format, and the last packet's frames.
    coded: Option<CodedSong>,
    packet_frames: u64,
    first_packet: bool,
    /// The format is fixed (after the first packet): later audio in another shape is converted.
    settled: bool,
    /// Converter for a live stream whose rate or channels changed (a chained Ogg stream's next song).
    reshape: Option<Reshape>,
    /// Read whole, an Ogg stream without its last page: a copy cut short (by a server at its length
    /// estimate).
    cut_short: bool,
    /// The packet reader already fell back to these files. The software decoder
    /// must use the same copy if the output declines the packets.
    download: Option<Vec<std::path::PathBuf>>,
    /// The song time the source starts at ([`Spec::offset_ms`]).
    offset_us: i64,
    ticks: Ticks,
    /// Frames each of an MP4's stamps counts, as a ratio: its decoder may give more than the container
    /// states.
    stamps: (i64, i64),
    /// Its cues say where to enter it ([`crate::webm::cues_open_clusters`]).
    cued: bool,
    /// It was asked for bytes that are not at hand ([`Loader::held_reader`]).
    missed: Arc<AtomicBool>,
    /// See [`Reading::in_step`].
    in_step: bool,
    /// Its container counts its frames, to the last one that is heard: [`Stream::duration_us`] is exact.
    counted: bool,
}

/// Converts float audio from one rate and channel count to another.
struct Reshape {
    from: (u32, usize),
    resampler: Resampler,
    input: Vec<u8>,
    output: Vec<u8>,
}

/// Converts `samples` (interleaved float at `from`) into `out` at `to`. Returns the frames made.
fn reshaped(reshape: &mut Option<Reshape>, from: (u32, usize), to: Format, samples: &[f32], out: &mut Vec<u8>) -> usize {
    if reshape.as_ref().is_none_or(|r| r.from != from) {
        let Some(resampler) = Resampler::new(&mut Tables::default(), from.0 as i32, from.1 as i32, to.rate as i32, to.channels as i32) else { return 0 };
        *reshape = Some(Reshape { from, resampler, input: Vec::new(), output: Vec::new() });
    }
    let r = reshape.as_mut().expect("made above");
    r.input.clear();
    put(samples, Encoding::Float, &mut r.input);
    let frames = samples.len() / from.1.max(1);
    r.output.resize((frames * to.rate as usize / from.0.max(1) as usize + 4) * to.channels * 4, 0);
    let Some((_, made)) = r.resampler.process(&r.input, Encoding::Float, &mut r.output, Encoding::Float) else { return 0 };
    let made_floats = r.output[..made].as_chunks::<4>().0;
    match to.encoding {
        Encoding::Float => out.extend_from_slice(&r.output[..made]),
        Encoding::Pcm16 => out.extend(made_floats.iter().flat_map(|b| rounded_i16(f32::from_le_bytes(*b)).to_le_bytes())),
    }
    made / 4 / to.channels
}

impl Stream {
    /// Opens `source` as `spec` says. A panic in symphonia or the decoder fails the song, not the thread.
    fn open(source: Box<dyn MediaSource>, spec: Spec) -> Result<Stream, String> {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| Stream::open_unguarded(source, spec))).unwrap_or_else(|p| Err(format!("the song would not open: {}", panic_words(&*p))))
    }

    fn open_unguarded(source: Box<dyn MediaSource>, spec: Spec) -> Result<Stream, String> {
        let Spec { hint, from_ms, passage_ms, duration_ms, encoding, mode, whole, sized, skip_tag, platform, offset_ms, target_kbps, enter } = spec;
        // Entered at the fragment of its time, and the ticks its stamps are then short by.
        let (mut source, behind) = match enter.filter(|_| sized && from_ms > 0) {
            Some(enter) => crate::fragment::entered(source, &|| enter(from_ms), from_ms).map_err(|e| e.to_string())?,
            None => (source, 0),
        };
        let packets = mode == Mode::Packets;
        // An MP4's gapless boxes are read wherever they are: a song still arriving asks for them there.
        let gapless = if sized { crate::mp4::gapless(&mut source).ok().flatten() } else { None };
        let padded = if whole && gapless.is_none() { crate::webm::discards(&mut source).ok().flatten() } else { None };
        let cued = sized && from_ms > WEBM_COUNTED_MS && crate::webm::cues_open_clusters(&mut source).unwrap_or(false);
        source.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
        let seek_over = sized && (from_ms > 0 || (skip_tag && source.is_seekable()));
        let (source, id3_bytes) = past_id3(source, seek_over).map_err(|e| e.to_string())?;
        // Asked once the first bytes are read: a song still arriving learns its length with them.
        // Entered further in, what is left says nothing of the whole song's bitrate.
        let byte_len = source.byte_len().filter(|_| behind == 0);
        let file_len = byte_len.map(|n| n + id3_bytes);
        let mut source: Box<dyn MediaSource> = if sized { source } else { Box::new(Unsized(source)) };
        // A FLAC song's stream info, which an output decoding its packets reads first.
        let flac_info = if packets { crate::flac::head(&mut *source).ok().flatten().map(|h| h.info) } else { None };
        source.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
        // A passage can start at a numbered FLAC frame or a WAV sample. Other codecs may need
        // the decoder's history. If the FLAC frame isn't found, read from the start as well.
        let lossless_ms = if passage_ms > 0 && whole && source.is_seekable() { passage_ms } else { from_ms };
        let (source, landed) = match byte_len.filter(|_| sized && lossless_ms > 0) {
            Some(len) => crate::flac::landed(source, len, lossless_ms).map_err(|e| e.to_string())?,
            None => (source, None),
        };
        // A fragmented MP4 with an index starts at that time's fragment.
        let (source, behind) = match byte_len.filter(|_| sized && from_ms > 0 && behind == 0 && landed.is_none()) {
            Some(_) => crate::fragment::indexed(source, from_ms).map_err(|e| e.to_string())?,
            None => (source, behind),
        };
        let mss = MediaSourceStream::new(source, MediaSourceStreamOptions::default());
        let mut h = Hint::new();
        if let Some(x) = hint {
            if x.contains('/') {
                h.mime_type(x);
            } else {
                h.with_extension(x);
            }
        }
        let reader = symphonia::default::get_probe().probe(&h, mss, FormatOptions::default(), MetadataOptions::default()).map_err(|e| e.to_string())?;
        let reader = if behind > 0 { Box::new(Shifted { inner: reader, by: behind as i64 }) } else { reader };
        let track = reader.default_track(TrackType::Audio).ok_or("The container has no audio track")?;
        let params = track.codec_params.as_ref().and_then(|p| p.audio()).ok_or("The container has no audio track")?;
        let codec = Codec::of(params.codec);
        let rate = match codec {
            Some(Codec::Opus) => OPUS_RATE,
            _ => params.sample_rate.filter(|r| *r > 0).ok_or("The audio track has no sample rate")?,
        };
        let channels = params.channels.as_ref().map_or(2, |c| c.count()).max(1);
        let delay_known = track.delay.is_some();
        // The platform decodes what it can when playing.
        let later = match codec {
            Some(c) if mode == Mode::Play && !packets => platform.later.and_then(|make| make(&Setup { codec: c, rate, channels, config: params.extra_data.as_deref() })),
            _ => None,
        };
        let inner = match (codec, Pcm::of(params.codec)) {
            _ if packets => Inner::Raw,
            (Some(c), _) if later.is_some() => Inner::Later(Box::new(Later::new(later.expect("checked"), c, delay_known, params.extra_data.as_deref()))),
            (Some(Codec::Aac), _) if mode == Mode::Play => Inner::Coded(Box::new(Decoder::whole_aac(platform.aac, rate, channels, params.extra_data.as_deref())?)),
            (Some(c), _) => Inner::Coded(Box::new(Decoder::new(c, rate, channels, params.extra_data.as_deref(), c == Codec::Mp3 && delay_known)?)),
            (None, Some(p)) => Inner::Pcm(p),
            _ => return Err(format!("Unsupported audio codec ({:?})", params.codec)),
        };
        let (track_delay, track_padding) = (track.delay, track.padding);
        let discards = match (padded, track.time_base) {
            (Some(d), Some(tb)) => d.frames(tb.numer.get(), tb.denom.get(), rate),
            _ => Vec::new(),
        };
        // Only Ogg says its length in its last page; a WebM never states its frames.
        let cut_short = sized && byte_len.is_some() && reader.format_info().format == FORMAT_ID_OGG && track.num_frames.is_none();
        let setup = params.extra_data.clone().or_else(|| flac_info.filter(|_| codec == Some(Codec::Flac)).map(|i| Box::from(&i[..])));
        let frame_bytes = match reader.format_info().format {
            FORMAT_ID_MP3 => Some(2048),
            FORMAT_ID_FLAC => setup.as_deref().and_then(crate::flac::frame_bytes),
            _ => None,
        };
        let ticks = Ticks::of(track.time_base, rate);
        let bits = params.bits_per_sample.or(params.bits_per_coded_sample).unwrap_or(0);
        // The gapless numbers are in the track's timescale: used when it counts frames.
        let per_frame = track.time_base.is_some_and(|t| t.numer.get() == 1 && t.denom.get() == rate);
        let mp4 = gapless.filter(|_| per_frame && codec.is_some()).map(|g| (g.delay as i64, g.frames.map_or(i64::MAX, |f| (g.delay + f) as i64)));
        let mp4_total = gapless.map_or(0, |g| g.total as i64);
        let frames = match mp4 {
            Some((delay, end)) if end < i64::MAX => Some(end - delay),
            // Entered part way it may lack the index that says its length.
            _ => track.num_frames.filter(|&n| behind == 0 || n > 0).map(|n| n as i64),
        };
        // An MP3 without a LAME header, a transcode still being made and a WebM only estimate them.
        let counted = sized && behind == 0 && offset_ms == 0 && frames.is_some_and(|n| n > 0) && match reader.format_info().format {
            FORMAT_ID_MP3 => delay_known,
            // Opus counts the frames before its first heard one too.
            FORMAT_ID_OGG => codec != Some(Codec::Opus),
            FORMAT_ID_FLAC | FORMAT_ID_WAVE => true,
            _ => codec == Some(Codec::Alac) || mp4.is_some_and(|(_, end)| end < i64::MAX),
        };
        let duration_us = frames.map(|n| n * 1_000_000 / rate as i64).or(duration_ms.map(|d| d * 1000)).unwrap_or(0);
        let coded = packets.then(|| coding(codec, setup.as_deref(), rate)).flatten().map(|coding| {
            let bitrate = match byte_len {
                Some(b) if duration_us > 0 => (b as i128 * 8_000_000 / duration_us as i128).min(u32::MAX as i128) as u32,
                _ => 0,
            };
            let (delay, padding) = match (coding, mp4) {
                // An MP4's numbers are in decoder frames, as media3 passes them.
                (_, Some((delay, end))) => (delay as u32, if end < i64::MAX { (mp4_total - end).max(0) as u32 } else { 0 }),
                // symphonia moves the MP3 decoder's 529 frames from padding to delay; media3 passes
                // the LAME tag's numbers as they are.
                (Coding::Mp3, None) => match track_delay {
                    Some(d) => (d.saturating_sub(MP3_DECODER_DELAY as u32), track_padding.unwrap_or(0) + MP3_DECODER_DELAY as u32),
                    None => (0, 0),
                },
                // Pre-skip is in the header the output reads.
                (Coding::Opus, None) => (0, track_padding.or_else(|| discards.last().map(|&(_, frames)| frames)).unwrap_or(0)),
                (Coding::Flac, None) => (0, 0),
                (Coding::Aac, None) => (track_delay.unwrap_or(0), track_padding.unwrap_or(0)),
            };
            CodedSong { coded: Coded { coding, rate, channels }, bitrate, delay, padding, setup: setup.clone(), from_frame: 0 }
        });
        let pcm = Pcm::of(params.codec);
        let file_quality = file_quality_of(
            reader.format_info().format,
            codec,
            pcm,
            params,
            if sized { file_len } else { None },
            if sized { byte_len } else { None },
            (duration_us > 0).then_some(duration_us / 1000),
            target_kbps,
        );
        let compression = match (codec, pcm) {
            (Some(Codec::Aac), _) if he_aac(setup.as_deref(), rate) => "HE-AAC",
            (Some(Codec::Aac), _) => "AAC-LC",
            (Some(Codec::Mp3), _) => "MP3",
            (Some(Codec::Flac), _) => "FLAC",
            (Some(Codec::Vorbis), _) => "Vorbis",
            (Some(Codec::Alac), _) => "ALAC",
            (Some(Codec::Opus), _) => "Opus",
            (None, Some(_)) => "PCM",
            (None, None) => "an unknown compression",
        };
        let max_frames = codec.map_or(8192, Codec::max_frames);
        let (id, stated_frames) = (track.id, track.num_frames);
        // An MPEG stream still arriving is entered where its bitrate puts the place (exact at a constant
        // one), not read frame by frame from its start up to there, which waits for every byte before it.
        let mpeg = [FORMAT_ID_MP1, FORMAT_ID_MP2, FORMAT_ID_MP3].contains(&reader.format_info().format);
        let seek_mode = if !whole && mpeg && stated_frames.is_some() && byte_len.is_some() { SeekMode::Coarse } else { SeekMode::Accurate };
        // A live MP3 station (no length or duration, from the start) is read frame by frame by `mpeg.rs`
        // so it plays through noise and format changes. A transcode without a length is not live.
        let live = byte_len.is_none() && duration_ms.is_none() && from_ms == 0;
        let reader = match &inner {
            _ if live && !packets && params.codec == CODEC_ID_MP3 => Packets::Mpeg(Frames::new(reader.into_inner())),
            Inner::Pcm(p) if reader.format_info().format == FORMAT_ID_WAVE => Packets::Wav(WavData::new(reader.into_inner(), p.width() * channels, stated_frames)),
            _ => Packets::Container(reader, Vec::new()),
        };
        let width = encoding.width();
        let mut d = Stream {
            reader,
            track: id,
            inner,
            codec,
            delay_known,
            format: Format { rate, channels, encoding },
            buf: Vec::with_capacity(max_frames * channels * width),
            frame: Some(0),
            skip_to: 0,
            at_us: 0,
            duration_us,
            ended: false,
            decode_failure: None,
            primed: false,
            frame_bytes,
            mp4,
            discards,
            bits,
            file_quality,
            compression,
            coded,
            packet_frames: 0,
            first_packet: true,
            settled: false,
            reshape: None,
            cut_short,
            download: None,
            offset_us: offset_ms * 1000,
            ticks,
            stamps: (1, 1),
            cued,
            missed: Arc::default(),
            counted,
            in_step: offset_ms == 0 && (from_ms <= 0 || seek_mode == SeekMode::Accurate),
        };
        match landed {
            Some(ts) => (d.skip_to, d.frame) = (ts as i64, None),
            None if codec == Some(Codec::Opus) && mp4.is_none() => d.start_opus(from_ms.max(0))?,
            None if from_ms > 0 => d.seek(from_ms, seek_mode)?,
            None if lossless_ms > 0 && matches!(d.reader, Packets::Wav(_)) => d.seek(lossless_ms, SeekMode::Accurate)?,
            None => {}
        }
        if d.ended {
            // A failed seek can leave the reader back at the start. Never prime it there.
            return Ok(d);
        }
        if packets {
            // The first packet says where reading starts after a seek.
            d.primed = d.next_packet();
            return Ok(d);
        }
        // The first decoded packet gives the true format (an AAC stream's real rate). Retried through a
        // station's initial noise.
        d.primed = d.next();
        for _ in 0..64 {
            if !d.primed || !d.buf.is_empty() {
                break;
            }
            d.primed = d.next();
        }
        if let Inner::Coded(dec) = &d.inner {
            d.format.rate = dec.rate();
            d.format.channels = dec.channels();
        }
        d.settled = true;
        Ok(d)
    }

    /// Start a fresh Opus decoder before the requested frame. Its normal pre-skip
    /// applies once, just as at the start of the file. The remaining warm-up is
    /// trimmed by next() or included in the header sent to the audio chip.
    fn start_opus(&mut self, ms: i64) -> Result<(), String> {
        let frames_per_ms = i64::from(OPUS_RATE / 1000);
        let target = ms.saturating_mul(frames_per_ms);
        let mut start = 0;
        if ms > OPUS_PRE_ROLL_MS {
            let before = ms - OPUS_PRE_ROLL_MS;
            let reader = self.reader.container().ok_or("missing Opus container")?;
            if reader.format_info().format == FORMAT_ID_MKV {
                // Count compressed packets, leaving room for the packet crossing the cut.
                let limit = before.saturating_mul(frames_per_ms) - Codec::Opus.max_frames() as i64;
                if self.cued && limit > WEBM_COUNTED_MS * frames_per_ms {
                    match self.enter_webm(limit)? {
                        Some(at) => start = at,
                        None => {
                            self.ended = true;
                            self.frame = None;
                            return Ok(());
                        }
                    }
                }
                while start <= limit {
                    let Some(packet) = self.reader.next_packet(self.track).map_err(|e| e.to_string())? else {
                        self.ended = true;
                        self.frame = None;
                        return Ok(());
                    };
                    let padding = packet.trim_end + crate::webm::discarded(&self.discards, packet.pts) as i64;
                    start += (crate::offload::opus_samples(packet.data) as i64 - padding).max(0);
                }
            } else {
                let to = SeekTo::Time { time: Time::from_millis(before), track_id: Some(self.track) };
                match reader.seek(SeekMode::Accurate, to) {
                    Ok(s) => start = self.ticks.frames(s.actual_ts.get()).max(0),
                    Err(e) if past_end(&e) => {
                        self.ended = true;
                        self.frame = None;
                        return Ok(());
                    }
                    Err(e) => return Err(e.to_string()),
                }
            }
        }
        self.skip_to = target;
        self.frame = Some(start);
        if let Some(song) = &mut self.coded {
            let Some(skip) = song.setup.as_deref_mut().filter(|h| h.starts_with(b"OpusHead")).and_then(|h| h.get_mut(10..12)) else {
                self.coded = None;
                return Ok(());
            };
            let delay = i64::from(u16::from_le_bytes([skip[0], skip[1]]));
            let Ok(trim) = u16::try_from((target - start).saturating_add(delay)) else {
                // The header cannot represent this much pre-skip. Decode on the CPU.
                self.coded = None;
                return Ok(());
            };
            skip.copy_from_slice(&trim.to_le_bytes());
            song.from_frame = target;
            self.frame = Some(start - delay);
        }
        Ok(())
    }

    /// Enters a WebM a little before frame `limit`, reading none of what lies before; the frame its next
    /// packet starts at, or None past its end. A cue can land in the next cluster, so the packet landed on
    /// says where it is, and one too far on is tried again from further back. A block's stamp counts milliseconds, less the pre-skip the first one starts at: every Opus
    /// packet starts at a multiple of 2.5 from there.
    fn enter_webm(&mut self, limit: i64) -> Result<Option<i64>, String> {
        const STEP: i64 = OPUS_RATE as i64 / 400;
        let Some(first) = self.reader.next_packet(self.track).map_err(|e| e.to_string())? else { return Ok(None) };
        let zero = self.ticks.frames(first.pts);
        for back_ms in [500, 10_000, 40_000, i64::MAX] {
            let ms = (limit * 1000 / i64::from(OPUS_RATE)).saturating_sub(back_ms).max(0);
            let to = SeekTo::Time { time: Time::from_millis(ms), track_id: Some(self.track) };
            match self.reader.container().ok_or("missing Opus container")?.seek(SeekMode::Accurate, to) {
                Ok(_) => {}
                Err(e) if past_end(&e) => return Ok(None),
                Err(_) if ms > 0 => continue,
                Err(e) => return Err(e.to_string()),
            }
            let Some(packet) = self.reader.next_packet(self.track).map_err(|e| e.to_string())? else { continue };
            let first = (self.ticks.frames(packet.pts) - zero + STEP / 2) / STEP * STEP;
            if first <= limit {
                let padding = packet.trim_end + crate::webm::discarded(&self.discards, packet.pts) as i64;
                return Ok(Some(first + (crate::offload::opus_samples(packet.data) as i64 - padding).max(0)));
            }
        }
        Err("The song's place could not be found".into())
    }

    fn seek(&mut self, ms: i64, mode: SeekMode) -> Result<(), String> {
        if let Packets::Wav(w) = &mut self.reader {
            let frame = ms * self.format.rate as i64 / 1000;
            // Past the end: ended, as if played through.
            self.ended = !w.seek(frame).map_err(|e| e.to_string())?;
            self.skip_to = frame;
            self.frame = None;
            return Ok(());
        }
        let to = match self.mp4 {
            // Song time is track time minus the delay; start two AAC frames early to warm the decoder.
            Some((delay, _)) => SeekTo::Timestamp { ts: Timestamp::new((ms * self.format.rate as i64 / 1000 + delay - AAC_WARM_UP).max(0)), track_id: self.track },
            None => SeekTo::Time { time: Time::from_millis(ms), track_id: Some(self.track) },
        };
        let seeked = match self.reader.container().ok_or("a live stream is not seeked")?.seek(mode, to) {
            Ok(s) => s,
            // Past the end (the stated length was longer than the music): ended, as if played through.
            Err(e) if ms > 0 && past_end(&e) => {
                self.ended = true;
                self.frame = None;
                return Ok(());
            }
            Err(e) => return Err(e.to_string()),
        };
        self.skip_to = match self.mp4 {
            Some(_) => ms * self.format.rate as i64 / 1000,
            None => self.ticks.frames(seeked.required_ts.get()),
        };
        self.frame = None;
        match &mut self.inner {
            Inner::Coded(dec) => dec.reset(false),
            Inner::Later(l) => l.reset(),
            Inner::Pcm(_) | Inner::Raw => {}
        }
        Ok(())
    }


    /// Reads the next undecoded packet into `buf`; false at the end.
    fn next_packet(&mut self) -> bool {
        let Packets::Container(reader, _) = &mut self.reader else {
            panic!("packets are read from a container");
        };
        loop {
            let header = match reader.next_packet_into(&mut self.buf) {
                Ok(Some(h)) => h,
                other => {
                    if matches!(other, Err(SymphoniaError::DecodeError(_) | SymphoniaError::Unsupported(_))) {
                        self.decode_failure = Some("The audio container has invalid or unsupported data");
                    }
                    self.ended = true;
                    return false;
                }
            };
            if header.track_id != self.track || self.buf.is_empty() {
                continue;
            }
            let (pts, dur) = (header.pts.get(), header.dur.get() as i64);
            // An MP4's stamps include delay and padding. WebM can omit packet durations
            // entirely, so count Opus samples from the packet and apply each trim once.
            let (start, frames) = match self.mp4 {
                Some((delay, end)) => {
                    let (from, to) = (pts.max(delay), (pts + dur).min(end));
                    (from - delay, (to - from).max(0))
                }
                None if self.codec == Some(Codec::Opus) => {
                    let start = self.frame.unwrap_or(0);
                    let padding = header.trim_end.get() as i64 + crate::webm::discarded(&self.discards, pts) as i64;
                    let end = start + (crate::offload::opus_samples(&self.buf) as i64 - padding).max(0);
                    self.frame = Some(end);
                    let audible = start.max(self.skip_to);
                    self.at_us = audible * 1_000_000 / self.format.rate as i64;
                    self.packet_frames = (end - audible).max(0) as u64;
                    return true;
                }
                None => {
                    let trim_end = header.trim_end.get() as i64 + crate::webm::discarded(&self.discards, pts) as i64;
                    let trim_start = header.trim_start.get() as i64;
                    (self.ticks.frames(pts) + trim_start, (self.ticks.frames(dur) - trim_start - trim_end).max(0))
                }
            };
            self.packet_frames = frames as u64;
            if std::mem::take(&mut self.first_packet) {
                if let Some(c) = self.coded.as_mut() {
                    c.from_frame = start.max(0);
                }
            }
            self.frame = Some(start + frames);
            self.at_us = start.max(0) * 1_000_000 / self.format.rate as i64;
            return true;
        }
    }

    /// Decodes the next audible packet into `buf` (empty: retry later); false at the end.
    fn next(&mut self) -> bool {
        let (ch, enc) = (self.format.channels, self.format.encoding);
        let mut idle = 0;
        loop {
            if idle == IDLE_PACKETS {
                self.buf.clear();
                return true;
            }
            idle += 1;
            let coded = matches!(self.inner, Inner::Coded(_));
            let (packet, samples, pcm, ch, rate) = if let Inner::Later(l) = &mut self.inner {
                l.feed(&mut self.reader, self.track, self.format.rate);
                match l.take() {
                    Took::Packet(s, ch, rate) => (Got { pts: s.pts, trim_start: s.trim_start, trim_end: s.trim_end, data: &[] }, &l.out[l.from..], None, ch, rate),
                    Took::Bad => continue,
                    Took::Waiting => {
                        self.buf.clear();
                        return true;
                    }
                    Took::Broken => {
                        self.decode_failure = Some("The audio decoder could not continue");
                        self.ended = true;
                        return false;
                    }
                    Took::Done => {
                        self.ended = true;
                        return false;
                    }
                }
            } else {
                let packet = match self.reader.next_packet(self.track) {
                    Ok(Some(p)) => p,
                    // No packet found yet (noise on a station).
                    Err(e) if for_now(&e) => {
                        self.buf.clear();
                        return true;
                    }
                    other => {
                        if matches!(other, Err(SymphoniaError::DecodeError(_) | SymphoniaError::Unsupported(_))) {
                            self.decode_failure = Some("The audio container has invalid or unsupported data");
                        }
                        // A chained Ogg stream's next song.
                        if matches!(other, Err(SymphoniaError::ResetRequired)) && self.chain_on() {
                            continue;
                        }
                        self.ended = true;
                        return self.drained();
                    }
                };
                match &mut self.inner {
                    Inner::Coded(dec) => match dec.decode_lent(packet.data) {
                        Ok(lent) => (packet, lent.samples, None, lent.channels.max(1), lent.rate),
                        Err(nori_player::decode::Fault::Broken) => {
                            self.decode_failure = Some("The audio decoder could not continue");
                            self.ended = true;
                            return false;
                        }
                        Err(_) => continue,
                    },
                    Inner::Pcm(p) => (packet, &[][..], Some((*p, p.width())), ch, self.format.rate),
                    Inner::Raw | Inner::Later(_) => return false,
                }
            };
            // The decoder's own rate, where the container states another (HE-AAC's core): what was
            // counted at the stated one is counted at this one.
            if coded && !self.settled && rate != self.format.rate {
                let (now, stated) = (rate as i64, self.format.rate as i64);
                let at = |frames: i64| if frames == i64::MAX { frames } else { (frames as i128 * now as i128 / stated as i128) as i64 };
                self.frame = self.frame.map(at);
                self.skip_to = at(self.skip_to);
                self.mp4 = self.mp4.map(|(delay, end)| (at(delay), at(end)));
                self.ticks.rate = now;
                self.stamps = (self.stamps.0 * now, self.stamps.1 * stated);
                self.format.rate = rate;
            }
            let mut at = match self.frame {
                Some(f) => f,
                None if pcm.is_some() => self.ticks.frames(packet.pts),
                None => song_frame(self.codec, self.delay_known, self.ticks.frames(packet.pts)),
            };
            let n = match pcm {
                Some((_, w)) => packet.data.len() / (w * ch),
                None => samples.len() / ch,
            };
            if n == 0 {
                continue;
            }
            // Encoder delay and padding as the container states them (Opus drops its own pre-skip).
            let packet_end = packet.trim_end as usize + crate::webm::discarded(&self.discards, packet.pts);
            let (mut trim_start, mut trim_end) = if self.codec == Some(Codec::Opus) || self.frame.is_none() { (0, packet_end) } else { (packet.trim_start as usize, packet_end) };
            if let Some((delay, end)) = self.mp4 {
                // An MP4 stamp counts decoder frames, delay included.
                let raw = packet.pts * self.stamps.0 / self.stamps.1;
                trim_start = (delay - raw).clamp(0, n as i64) as usize;
                trim_end = (raw + n as i64 - end).clamp(0, n as i64) as usize;
                at = raw + trim_start as i64 - delay;
            }
            let (from, to) = (trim_start.min(n), n.saturating_sub(trim_end).max(trim_start.min(n)));
            let mut from = from;
            // After a seek, drop what comes before the target.
            let (mut first, end) = (at, at + (to - from) as i64);
            self.frame = Some(end);
            if end <= self.skip_to {
                continue;
            }
            if first < self.skip_to {
                from += (self.skip_to - first) as usize;
                first = self.skip_to;
            }
            if from >= to {
                continue;
            }
            self.buf.clear();
            match pcm {
                Some((p, w)) => p.put(&packet.data[from * ch * w..to * ch * w], enc, &mut self.buf),
                // A format change mid-stream (a station's next song): converted, or it would play at the
                // wrong speed.
                None if self.settled && (rate, ch) != (self.format.rate, self.format.channels) => {
                    let made = reshaped(&mut self.reshape, (rate, ch), self.format, &samples[from * ch..to * ch], &mut self.buf);
                    self.frame = Some(first + made as i64);
                    if made == 0 {
                        continue;
                    }
                }
                None => {
                    self.reshape = None;
                    put(&samples[from * ch..to * ch], enc, &mut self.buf);
                }
            }
            self.at_us = first * 1_000_000 / self.format.rate as i64;
            return true;
        }
    }
}

impl Stream {
    /// Whether a platform decoding later has samples to hand, or none decodes the song.
    fn later_ready(&self) -> bool {
        match &self.inner {
            Inner::Later(l) => l.ready(),
            _ => true,
        }
    }

    /// At the end of the packets: what the decoder still held back, into `buf` (its end trimmed as a
    /// packet's). False when nothing was.
    fn drained(&mut self) -> bool {
        let (Inner::Coded(dec), Some(at)) = (&mut self.inner, self.frame) else { return false };
        let Ok(lent) = dec.drain_lent() else { return false };
        let ch = lent.channels.max(1);
        let n = lent.samples.len() / ch;
        let to = match self.mp4 {
            Some((delay, end)) => (end - delay - at).clamp(0, n as i64) as usize,
            None => n,
        };
        let from = (self.skip_to - at).clamp(0, to as i64) as usize;
        if from >= to {
            return false;
        }
        self.buf.clear();
        put(&lent.samples[from * ch..to * ch], self.format.encoding, &mut self.buf);
        self.frame = Some(at + to as i64);
        self.at_us = (at + from as i64) * 1_000_000 / self.format.rate as i64;
        true
    }

    /// Follows a chained Ogg stream into its next logical stream (a station's next song) with a new
    /// decoder, keeping the output format. False when it cannot.
    fn chain_on(&mut self) -> bool {
        let Some(reader) = self.reader.container() else { return false };
        let Some(track) = reader.default_track(TrackType::Audio) else { return false };
        let Some(params) = track.codec_params.as_ref().and_then(|p| p.audio()) else { return false };
        let (Some(codec), Some(rate)) = (Codec::of(params.codec), params.sample_rate) else { return false };
        let channels = params.channels.as_ref().map_or(2, |c| c.count()).max(1);
        let id = track.id;
        let Ok(dec) = Decoder::new(codec, rate, channels, params.extra_data.as_deref(), false) else { return false };
        if !matches!(self.inner, Inner::Coded(_)) {
            return false;
        }
        self.inner = Inner::Coded(Box::new(dec));
        self.codec = Some(codec);
        self.track = id;
        true
    }
}

impl Stream {
    fn duration_us(&self) -> i64 {
        self.offset_us
            + match self.frame {
                // Read to its end: exactly what came out.
                Some(f) if self.ended => f * 1_000_000 / self.format.rate as i64,
                _ => self.duration_us,
            }
    }

    /// Drops everything before `ms`, trimming the primed first buffer. False once a buffer was handed
    /// out, or for packets.
    fn skip_ahead(&mut self, ms: i64) -> bool {
        if !self.primed || self.coded.is_some() {
            return false;
        }
        let rate = self.format.rate as i64;
        let to = (ms - self.offset_us / 1000) * rate / 1000;
        self.skip_to = self.skip_to.max(to);
        let frame = (self.format.channels * self.format.encoding.width()).max(1);
        let n = (self.buf.len() / frame) as i64;
        let Some(end) = self.frame else { return true };
        let first = end - n;
        if end <= to {
            self.buf.clear();
            self.primed = false;
        } else if first < to {
            self.buf.drain(..(to - first) as usize * frame);
            self.at_us = to * 1_000_000 / rate;
        }
        true
    }

    fn fill(&mut self) -> bool {
        if std::mem::take(&mut self.primed) {
            return true;
        }
        if !self.ended && self.next() {
            return true;
        }
        self.buf.clear();
        false
    }

    fn buffer(&self) -> &[u8] {
        // The primed buffer is handed out by the first fill.
        if self.primed {
            &[]
        } else {
            &self.buf
        }
    }

    fn at_us(&self) -> i64 {
        self.offset_us + self.at_us
    }
}

/// Decodes a song whole on disk (delay and padding cut) into `each` as float buffers with rate and
/// channels, for measuring. `each` returns whether to go on. Ok(false) when stopped or not read to the end.
#[cfg(any(feature = "core", test))]
pub(crate) fn decode_whole(source: Box<dyn MediaSource>, hint: Option<&str>, each: impl FnMut(u32, usize, &[f32]) -> bool) -> Result<bool, String> {
    decode_from_start(source, hint, true, each)
}

/// [`decode_whole`] over bytes still arriving, in order (`crate::arriving`); not for MP4.
pub(crate) fn decode_as_it_comes(source: Box<dyn MediaSource>, hint: Option<&str>, each: impl FnMut(u32, usize, &[f32]) -> bool) -> Result<bool, String> {
    decode_from_start(source, hint, false, each)
}

/// Whether a container can be decoded as it arrives (an MP4 may keep its index at the end).
#[cfg(feature = "core")]
pub(crate) fn decodes_as_it_comes(hint: Option<&str>) -> bool {
    !hint.is_some_and(mp4_like)
}

fn decode_from_start(source: Box<dyn MediaSource>, hint: Option<&str>, whole: bool, mut each: impl FnMut(u32, usize, &[f32]) -> bool) -> Result<bool, String> {
    let mut d = Decoding::open(source, hint, whole)?;
    while let Some((rate, channels, samples)) = d.next() {
        if !samples.is_empty() && !each(rate, channels, samples) {
            return Ok(false);
        }
    }
    Ok(d.ended())
}

/// A song decoded from its start to float buffers one at a time, for measuring.
pub(crate) struct Decoding {
    s: Stream,
    floats: Vec<f32>,
}

impl Decoding {
    /// `whole`: every byte is there (as for [`decode_whole`]); otherwise they arrive in order.
    pub(crate) fn open(source: Box<dyn MediaSource>, hint: Option<&str>, whole: bool) -> Result<Decoding, String> {
        let s = Stream::open(source, Spec { whole, ..Spec::new(hint, 0, None, Encoding::Float, Mode::Measure) })?;
        Ok(Decoding { s, floats: Vec::new() })
    }

    /// The next buffer with its rate and channels (empty while a read waits for bytes); None once no
    /// more come.
    pub(crate) fn next(&mut self) -> Option<(u32, usize, &[f32])> {
        if !self.s.fill() {
            return None;
        }
        self.floats.clear();
        self.floats.extend(self.s.buffer().as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)));
        Some((self.s.format.rate, self.s.format.channels, &self.floats))
    }

    /// Read to the song's end, not stopped short by damage.
    pub(crate) fn ended(&self) -> bool {
        self.s.ended && self.s.decode_failure.is_none()
    }
}

/// The source from after its ID3v2 tags. symphonia's ID3 reader is left out (it keeps the cover in
/// memory), and its probe would find false MPEG headers inside a large cover. Skip a cover when
/// ranges are possible and no writer needs the prefix, or when seeking past it anyway.
fn past_id3(mut source: Box<dyn MediaSource>, seek_over: bool) -> io::Result<(Box<dyn MediaSource>, u64)> {
    let mut start = 0u64;
    loop {
        let mut header = [0u8; 10];
        let whole = read_up_to(&mut source, &mut header)? == header.len();
        let size = header[6..].iter().try_fold(0u64, |n, &b| (b < 0x80).then_some(n << 7 | b as u64));
        match size {
            Some(size) if whole && header.starts_with(b"ID3") && header[3] < 0xff && header[4] < 0xff => {
                // Plus a 10-byte footer if flagged.
                let length = size + if header[5] & 0x10 != 0 { 10 } else { 0 };
                if seek_over {
                    source.seek(SeekFrom::Start(start + 10 + length))?;
                } else if io::copy(&mut (&mut source).take(length), &mut io::sink())? < length {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the song ends inside its tag"));
                }
                start += 10 + length;
            }
            _ => break,
        }
    }
    source.seek(SeekFrom::Start(start))?;
    let wrapped = if start == 0 { source } else { Box::new(After { inner: source, start }) };
    Ok((wrapped, start))
}

/// Builds [`FileQuality`] from a probed audio track's container, codec and sizes.
#[allow(clippy::too_many_arguments)]
fn file_quality_of(
    format: FormatId,
    codec: Option<Codec>,
    pcm: Option<Pcm>,
    params: &AudioCodecParameters,
    file_len: Option<u64>,
    audio_len: Option<u64>,
    duration_ms: Option<i64>,
    target_kbps: Option<u32>,
) -> FileQuality {
    let (suffix, content_type, lossless) = match (codec, pcm) {
        (Some(Codec::Flac), _) => ("flac", "audio/flac", true),
        (Some(Codec::Mp3), _) => ("mp3", "audio/mpeg", false),
        (Some(Codec::Opus), _) => ("opus", if format == FORMAT_ID_MKV { "audio/webm" } else { "audio/opus" }, false),
        (Some(Codec::Vorbis), _) => {
            if format == FORMAT_ID_MKV {
                ("webm", "audio/webm", false)
            } else {
                ("ogg", "audio/ogg", false)
            }
        }
        (Some(Codec::Aac), _) => {
            if format == FORMAT_ID_ADTS {
                ("aac", "audio/aac", false)
            } else {
                ("m4a", "audio/mp4", false)
            }
        }
        (Some(Codec::Alac), _) => ("alac", "audio/mp4", true),
        (None, Some(_)) => {
            if format == FORMAT_ID_AIFF {
                ("aiff", "audio/aiff", true)
            } else {
                ("wav", "audio/wav", true)
            }
        }
        (None, None) => ("", "", false),
    };
    let raw_rate = params.sample_rate.unwrap_or(0);
    let sampling_rate = if codec == Some(Codec::Aac) && he_aac(params.extra_data.as_deref(), raw_rate) { raw_rate * 2 } else { raw_rate };
    let bit_depth = if lossless {
        params.bits_per_sample.or(params.bits_per_coded_sample).or_else(|| pcm.map(|p| p.width() as u32 * 8)).unwrap_or(0)
    } else {
        0
    };
    let channel_count = params.channels.as_ref().map_or(0, |c| c.count() as u32);
    let size = file_len.unwrap_or(0);
    let bit_rate = match (audio_len, duration_ms) {
        (Some(bytes), Some(ms)) if bytes > 0 && ms > 0 => ((bytes as u128 * 8 + (ms as u128) / 2) / ms as u128).min(u32::MAX as u128) as u32,
        _ => target_kbps.unwrap_or(0),
    };
    FileQuality { suffix: suffix.into(), content_type: content_type.into(), bit_rate, size, sampling_rate, bit_depth, channel_count }
}

/// Probes `source`'s container and audio track headers for its actual [`FileQuality`], without
/// decoding any audio samples. `duration_s` is used only when the container does not state a length.
pub fn probe_file(source: Box<dyn MediaSource>, hint: Option<&str>, duration_s: u32) -> Option<FileQuality> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| probe_file_unguarded(source, hint, duration_s))).ok().flatten()
}

fn probe_file_unguarded(mut source: Box<dyn MediaSource>, hint: Option<&str>, duration_s: u32) -> Option<FileQuality> {
    source.seek(SeekFrom::Start(0)).ok()?;
    let (source, id3_bytes) = past_id3(source, true).ok()?;
    let audio_len = source.byte_len();
    let file_len = audio_len.map(|n| n + id3_bytes);
    let mss = MediaSourceStream::new(source, MediaSourceStreamOptions::default());
    let mut h = Hint::new();
    if let Some(x) = hint {
        if x.contains('/') {
            h.mime_type(x);
        } else {
            h.with_extension(x);
        }
    }
    let reader = symphonia::default::get_probe().probe(&h, mss, FormatOptions::default(), MetadataOptions::default()).ok()?;
    let track = reader.default_track(TrackType::Audio)?;
    let params = track.codec_params.as_ref()?.audio()?;
    let rate = params.sample_rate?;
    let codec = Codec::of(params.codec);
    let pcm = Pcm::of(params.codec);
    if codec.is_none() && pcm.is_none() {
        return None;
    }
    let stated_ms = match (track.num_frames, track.time_base, track.duration) {
        (Some(frames), _, _) if rate > 0 => Some((frames as i128 * 1000 / rate as i128) as i64),
        (None, Some(base), Some(d)) => base.calc_duration(d).map(|t| t.as_millis().max(0) as i64),
        _ => None,
    };
    let duration_ms = stated_ms.filter(|&ms| ms > 0).or_else(|| (duration_s > 0).then_some(duration_s as i64 * 1000));
    Some(file_quality_of(reader.format_info().format, codec, pcm, params, file_len, audio_len, duration_ms, None))
}

/// Reads until `buf` is full or the source ends; returns the bytes read.
fn read_up_to(source: &mut dyn Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match source.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

/// A source offset to start at byte `start`.
struct After {
    inner: Box<dyn MediaSource>,
    start: u64,
}

impl Read for After {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buf)
    }
}

impl Seek for After {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let to = match to {
            SeekFrom::Start(p) => SeekFrom::Start(self.start + p),
            other => other,
        };
        let at = self.inner.seek(to)?;
        at.checked_sub(self.start).ok_or_else(|| io::Error::other("seek before the start"))
    }
}

impl MediaSource for After {
    fn is_seekable(&self) -> bool {
        self.inner.is_seekable()
    }

    fn byte_len(&self) -> Option<u64> {
        self.inner.byte_len().map(|l| l.saturating_sub(self.start))
    }
}

/// Hides the length of a transcode whose length is only an estimate. Shown a length, readers probe near
/// the end (Ogg's last page, ADTS, bisecting seeks), each a range the server answers only after
/// transcoding up to there: tens of seconds of silence. Unsized, the song is read in order.
struct Unsized(Box<dyn MediaSource>);

impl Read for Unsized {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl Seek for Unsized {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.0.seek(to)
    }
}

impl MediaSource for Unsized {
    fn is_seekable(&self) -> bool {
        false
    }

    fn byte_len(&self) -> Option<u64> {
        None
    }
}

/// The offloadable compression of `codec`, if any. AAC only as LC (object type 2, what
/// `ENCODING_AAC_LC` promises) above 24 kHz: at or below, "AAC-LC" may be implicit-SBR HE-AAC
/// (`nori_settings::decoder::implicit_sbr`), which would play at half rate.
fn coding(codec: Option<Codec>, setup: Option<&[u8]>, rate: u32) -> Option<Coding> {
    match codec? {
        Codec::Mp3 => Some(Coding::Mp3),
        Codec::Flac => Some(Coding::Flac),
        Codec::Aac if rate > 24_000 && setup.and_then(|s| s.first()).is_some_and(|b| b >> 3 == 2) => Some(Coding::Aac),
        Codec::Opus => Some(Coding::Opus),
        _ => None,
    }
}

/// Whether a song's hint names an MP4 container.
fn mp4_like(hint: &str) -> bool {
    matches!(hint.to_ascii_lowercase().as_str(), "m4a" | "m4b" | "mp4" | "aac" | "alac" | "audio/mp4" | "audio/x-m4a" | "audio/aac")
}

/// A song opened for the engine: open, opening on a thread of its own, or failed.
pub struct Demuxed {
    state: State,
    /// The copy this reader opened, even for files and streams starting at a seek offset.
    pub(crate) alternate: Option<String>,
    /// The loader of bytes still arriving, and the thread to wake.
    loader: Option<(Arc<Loader>, Thread)>,
}

enum State {
    Opening(Arc<Opening>),
    /// Opening on the engine's turns: the platform fetches, so nothing may block ([`Pushed`]).
    Pushed(Box<Pushed>),
    Open(Box<Stream>),
    Failed(PlaybackError, String),
}

/// A song opening on another thread.
#[derive(Default)]
struct Opening {
    done: Mutex<Done>,
    /// Nobody wants it any more: its reads fail.
    abandoned: Arc<AtomicBool>,
}

#[derive(Default)]
struct Done {
    opened: Option<Result<Stream, String>>,
    /// Woken when it is open.
    waiter: Option<Thread>,
}

// A successful HTTP exchange can still return a sign-in page, unsupported audio, or
// a container with no packets. A seek past the end is a normal end, not a failed open.
fn unplayable(opened: &Result<Stream, String>, from_ms: i64) -> bool {
    match opened {
        Err(_) => true,
        Ok(s) => !s.primed && (s.decode_failure.is_some() || (s.ended && from_ms == 0)),
    }
}

/// Opens a local download fallback at `from_ms` when streaming the higher-quality server copy
/// failed to open.
fn open_fallback(paths: Vec<std::path::PathBuf>, from_ms: i64, duration_ms: Option<i64>, encoding: Encoding, mode: Mode, platform: Platform) -> Option<Stream> {
    let file = crate::pieces::Pieces::open(&paths).ok()?;
    let mut stream = Stream::open(Box::new(file), Spec { platform, ..Spec::new(None, from_ms, duration_ms, encoding, mode) }).ok()?;
    stream.download = Some(paths);
    Some(stream)
}

/// A song on a loader the platform fetches ([`crate::source::ByteSource::push`]), opened on the engine's
/// turns: tried once its first bytes are here, and again whenever a try ran out of bytes and more came.
/// Each try finds what the last read wherever it was ([`Loader::opening`]).
struct Pushed {
    hint: Option<String>,
    from_ms: i64,
    offset_ms: i64,
    duration_ms: Option<i64>,
    estimated: bool,
    encoding: Encoding,
    mode: Mode,
    platform: Platform,
    target_kbps: Option<u32>,
    fallback: Option<Vec<std::path::PathBuf>>,
    /// Tried once a read from here would find its bytes: where the last try ran out.
    need: Option<u64>,
    /// The loader's [`Loader::shortened`] at the last try, and the tries made again for it.
    seen: u32,
    reopens: usize,
    /// A copy cut short was fetched anew: if this one is too, the song itself is.
    refetched: bool,
}

impl Pushed {
    /// One try; None while it waits for bytes (`engine` is woken when they come).
    fn attempt(&mut self, l: &Arc<Loader>, engine: &Thread) -> Option<Result<Stream, String>> {
        // An MP4 transcode's length is an estimate, so its index at the end is not asked for: the whole
        // song first, mostly one burst.
        let whole = self.estimated && self.hint.as_deref().is_some_and(mp4_like) && l.whole_or_wake(engine)?;
        if self.need.is_some_and(|at| !l.ready_from_or_wake(at, engine)) {
            return None;
        }
        let started = self.offset_ms > 0 && !l.sized_or_wake(engine)?;
        let spec = Spec { whole, sized: !self.estimated || whole, skip_tag: l.can_skip_tag(), platform: self.platform, target_kbps: self.target_kbps, ..Spec::new(self.hint.as_deref(), self.from_ms, self.duration_ms, self.encoding, self.mode) }.at(self.offset_ms, started);
        let tried = Arc::new(Mutex::new(Tried::Reading));
        let opened = Stream::open(Box::new(l.trying_reader(tried.clone())), spec);
        // Short of bytes: again once they are here.
        if let Tried::Dry(at) = std::mem::replace(&mut *tried.lock(), Tried::Open) {
            self.need = Some(at);
            l.want_from(at);
            return None;
        }
        let now = l.shortened();
        // The end turned out nearer than promised: the reader probed past it.
        if opened.is_err() && now != self.seen && self.reopens < REOPENS {
            (self.seen, self.reopens) = (now, self.reopens + 1);
            return None;
        }
        if opened.as_ref().is_ok_and(|s| s.cut_short) && !self.refetched && l.refetch() {
            (self.need, self.refetched) = (Some(0), true);
            return None;
        }
        Some(opened)
    }
}

impl Drop for Demuxed {
    fn drop(&mut self) {
        match (&self.state, &self.loader) {
            // Stop the opening thread's reads, which would fight another reader over the fetch position.
            (State::Opening(o), Some((l, _))) => {
                o.abandoned.store(true, Ordering::Release);
                l.nudge();
            }
            (State::Pushed(_), Some((l, _))) => l.opening(false),
            _ => {}
        }
    }
}

impl Demuxed {
    /// Opens bytes that are all here (a file) at `from_ms`, decoding to `encoding`. `hint` is an extension
    /// or MIME type; `duration_ms` the tagged length; `aac` the platform's HE-AAC decoder.
    pub fn open(source: Box<dyn MediaSource>, hint: Option<&str>, from_ms: i64, duration_ms: Option<i64>, encoding: Encoding, platform: Platform) -> Result<Demuxed, String> {
        let s = Stream::open(source, Spec { platform, ..Spec::new(hint, from_ms, duration_ms, encoding, Mode::Play) })?;
        Ok(Demuxed { alternate: None, state: State::Open(Box::new(s)), loader: None })
    }

    /// The file's samples starting no later than the passage's warm-up.
    pub(crate) fn for_passage(source: Box<dyn MediaSource>, hint: Option<&str>, passage_ms: i64, duration_ms: Option<i64>, encoding: Encoding, platform: Platform) -> Option<Demuxed> {
        let s = Stream::open(source, Spec { passage_ms, platform, ..Spec::new(hint, 0, duration_ms, encoding, Mode::Play) }).ok()?;
        Some(Demuxed { alternate: None, state: State::Open(Box::new(s)), loader: None })
    }

    /// Reads the same samples as [`Demuxed::load`] without moving what the loader fetches.
    /// Returns None if opening the song requires bytes the loader doesn't have.
    pub(crate) fn again(loader: &Arc<Loader>, hint: Option<&str>, passage_ms: i64, duration_ms: Option<i64>, estimated: bool, encoding: Encoding, platform: Platform) -> Option<Demuxed> {
        let whole = loader.complete();
        let (held, missed) = loader.held_reader();
        let mut s = Stream::open(Box::new(held), Spec { passage_ms, whole, sized: !estimated || whole, platform, ..Spec::new(hint, 0, duration_ms, encoding, Mode::Play) }).ok()?;
        // A reader that got by without them may have missed what is cut from the song's start.
        let there = !missed.load(Ordering::Acquire) && !s.cut_short;
        s.missed = missed;
        there.then(|| Demuxed { alternate: None, state: State::Open(Box::new(s)), loader: None })
    }

    /// [`Demuxed::open`] as undecoded packets ([`Demuxed::packet`]).
    pub fn open_packets(source: Box<dyn MediaSource>, hint: Option<&str>, from_ms: i64, duration_ms: Option<i64>) -> Result<Demuxed, String> {
        let s = Stream::open(source, Spec::new(hint, from_ms, duration_ms, Encoding::Pcm16, Mode::Packets))?;
        Ok(Demuxed { alternate: None, state: State::Open(Box::new(s)), loader: None })
    }

    /// [`Demuxed::load`] as undecoded packets ([`Demuxed::packet`]).
    pub fn load_packets(loader: Arc<Loader>, engine: Thread, hint: Option<&str>, from_ms: i64, duration_ms: Option<i64>, estimated: bool) -> Demuxed {
        Demuxed::start(loader, engine, hint, (from_ms, 0), duration_ms, estimated, Encoding::Pcm16, Mode::Packets, Platform::default(), None, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn load_packets_with_kbps(loader: Arc<Loader>, engine: Thread, hint: Option<&str>, from_ms: i64, duration_ms: Option<i64>, estimated: bool, target_kbps: Option<u32>, fallback: Option<Vec<std::path::PathBuf>>) -> Demuxed {
        Demuxed::start(loader, engine, hint, (from_ms, 0), duration_ms, estimated, Encoding::Pcm16, Mode::Packets, Platform::default(), target_kbps, fallback)
    }

    pub(crate) fn take_download(&mut self) -> Option<Vec<std::path::PathBuf>> {
        match &mut self.state {
            State::Open(s) => s.download.take(),
            _ => None,
        }
    }

    /// The packets' format and encoder gap once open; None when decoded or not offloadable.
    pub fn coded(&self) -> Option<&CodedSong> {
        self.stream().and_then(|s| s.coded.as_ref())
    }

    /// The compression's name (MP3, FLAC, HE-AAC, ...), once open.
    pub fn compression(&self) -> Option<&'static str> {
        self.stream().map(|s| s.compression)
    }

    /// Actual file facts of the opened stream, once open.
    pub fn file_quality(&self) -> Option<FileQuality> {
        self.stream().map(|s| s.file_quality.clone())
    }

    /// Reads the next packet into [`Reading::buffer`] ([`Demuxed::packet_frames`] its frames); false at
    /// the end. Only once ready.
    pub fn packet(&mut self) -> bool {
        match &mut self.state {
            State::Open(s) if s.primed => {
                s.primed = false;
                true
            }
            State::Open(s) if !s.ended => s.next_packet(),
            _ => false,
        }
    }

    /// The last packet's frames.
    pub fn packet_frames(&self) -> u64 {
        self.stream().map_or(0, |s| s.packet_frames)
    }

    /// Opens the song `loader` fetches at `from_ms`: on a thread of its own unless all of it is here;
    /// `engine` is woken when it is open and whenever it waited for bytes. `estimated`: the server's
    /// length is a transcode's estimate, hidden from the reader while the song arrives ([`Unsized`]).
    #[allow(clippy::too_many_arguments)]
    pub fn load(loader: Arc<Loader>, engine: Thread, hint: Option<&str>, from_ms: i64, duration_ms: Option<i64>, estimated: bool, encoding: Encoding, platform: Platform) -> Demuxed {
        Demuxed::start(loader, engine, hint, (from_ms, 0), duration_ms, estimated, encoding, Mode::Play, platform, None, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn load_with_kbps(loader: Arc<Loader>, engine: Thread, hint: Option<&str>, from_ms: i64, duration_ms: Option<i64>, estimated: bool, encoding: Encoding, platform: Platform, target_kbps: Option<u32>, fallback: Option<Vec<std::path::PathBuf>>) -> Demuxed {
        Demuxed::start(loader, engine, hint, (from_ms, 0), duration_ms, estimated, encoding, Mode::Play, platform, target_kbps, fallback)
    }

    /// [`Demuxed::load`] of a stream asked to start at song time `offset_ms` (`Located::from_second`).
    /// One that came with a length is the whole file, which a server sends from its start.
    #[allow(clippy::too_many_arguments)]
    pub fn load_from(loader: Arc<Loader>, engine: Thread, hint: Option<&str>, from_ms: i64, offset_ms: i64, duration_ms: Option<i64>, estimated: bool, encoding: Encoding, platform: Platform) -> Demuxed {
        Demuxed::start(loader, engine, hint, (from_ms, offset_ms), duration_ms, estimated, encoding, Mode::Play, platform, None, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn load_from_with_kbps(loader: Arc<Loader>, engine: Thread, hint: Option<&str>, from_ms: i64, offset_ms: i64, duration_ms: Option<i64>, estimated: bool, encoding: Encoding, platform: Platform, target_kbps: Option<u32>, fallback: Option<Vec<std::path::PathBuf>>) -> Demuxed {
        Demuxed::start(loader, engine, hint, (from_ms, offset_ms), duration_ms, estimated, encoding, Mode::Play, platform, target_kbps, fallback)
    }

    /// `at`: the song time to open at, and the song time the loader's stream may start at.
    #[allow(clippy::too_many_arguments)]
    fn start(loader: Arc<Loader>, engine: Thread, hint: Option<&str>, at: (i64, i64), duration_ms: Option<i64>, estimated: bool, encoding: Encoding, mode: Mode, platform: Platform, target_kbps: Option<u32>, fallback: Option<Vec<std::path::PathBuf>>) -> Demuxed {
        let (from_ms, offset_ms) = at;
        if loader.pushed() {
            loader.opening(true);
            let seen = loader.shortened();
            let p = Pushed { hint: hint.map(str::to_string), from_ms, offset_ms, duration_ms, estimated, encoding, mode, platform, target_kbps, fallback, need: None, seen, reopens: 0, refetched: false };
            return Demuxed { alternate: None, state: State::Pushed(Box::new(p)), loader: Some((loader, engine)) };
        }
        // Read back from its file by the loader's thread, it is opened on another than the engine's, which would wait for it.
        if loader.complete() && !loader.reads_back() {
            let started = loader.sized_or_wake(&engine) == Some(false);
            let opened = Stream::open(Box::new(loader.reader()), Spec { platform, target_kbps, ..Spec::new(hint, from_ms, duration_ms, encoding, mode) }.at(offset_ms, started));
            if !opened.as_ref().is_ok_and(|s| s.cut_short) || !loader.refetch() {
                if unplayable(&opened, from_ms) {
                    if let Some(s) = fallback.and_then(|p| open_fallback(p, from_ms, duration_ms, encoding, mode, platform)) {
                        return Demuxed { alternate: None, state: State::Open(Box::new(s)), loader: None };
                    }
                }
                let state = match opened {
                    Ok(s) => State::Open(Box::new(s)),
                    Err(why) => {
                        let (kind, why) = loader.playback_failure().unwrap_or((PlaybackError::Audio, why));
                        State::Failed(kind, why)
                    }
                };
                return Demuxed { alternate: None, state, loader: Some((loader, engine)) };
            }
        }
        let opening = Arc::new(Opening::default());
        let (o, l, hint) = (opening.clone(), loader.clone(), hint.map(str::to_string));
        // What the opening reads stays at hand wherever it reads next (an MP4's index at its end).
        loader.opening(true);
        let opener = loader.opener();
        let spawned = std::thread::Builder::new().name("nori-open".into()).spawn(move || {
            // An MP4 transcode's length is an estimate, so its index at the end is not asked for: the
            // whole song first, mostly one burst.
            let whole = estimated && hint.as_deref().is_some_and(mp4_like) && l.wait_whole();
            let started = offset_ms > 0 && !l.wait_sized();
            let enter = |ms| l.enter(ms);
            let spec = Spec { whole, sized: !estimated || whole, skip_tag: l.can_skip_tag(), platform, target_kbps, enter: Some(&enter), ..Spec::new(hint.as_deref(), from_ms, duration_ms, encoding, mode) }.at(offset_ms, started);
            let mut seen = l.shortened();
            let reader = || Box::new(l.reader_until(o.abandoned.clone()));
            let mut opened = Stream::open(reader(), spec);
            // The reader probed the end where an estimated length put it, past the real end, and failed
            // or found no length: reopen now the real end is known.
            for _ in 0..REOPENS {
                let now = l.shortened();
                if now == seen || o.abandoned.load(Ordering::Acquire) {
                    break;
                }
                seen = now;
                opened = Stream::open(reader(), spec);
            }
            if opened.as_ref().is_ok_and(|s| s.cut_short) && l.refetch() {
                opened = Stream::open(reader(), spec);
            }
            if unplayable(&opened, from_ms) && !o.abandoned.load(Ordering::Acquire) {
                if let Some(s) = fallback.and_then(|p| open_fallback(p, from_ms, duration_ms, encoding, mode, platform)) {
                    opened = Ok(s);
                }
            }
            l.opening(false);
            let mut done = o.done.lock();
            done.opened = Some(opened);
            if let Some(t) = done.waiter.take() {
                l.wake(&t);
            }
            drop(done);
            // Letting go of the song calls off its request; the clock waits for that too.
            drop(l);
            drop(opener);
        });
        let state = match spawned {
            Ok(_) => State::Opening(opening),
            Err(e) => {
                loader.opening(false);
                State::Failed(PlaybackError::Other, e.to_string())
            }
        };
        Demuxed { alternate: None, state, loader: Some((loader, engine)) }
    }

    /// Open, and a copy cut short ([`Stream::cut_short`]).
    pub(crate) fn cut_short(&self) -> bool {
        self.stream().is_some_and(|s| s.cut_short)
    }

    fn stream(&self) -> Option<&Stream> {
        match &self.state {
            State::Open(s) => Some(s),
            _ => None,
        }
    }

    /// Why the song failed: the loader's failure if any (more telling than the reader's).
    fn failure(&self, why: String) -> (PlaybackError, String) {
        self.loader_failure().unwrap_or((PlaybackError::Audio, why))
    }

    /// Why the song failed when it failed for its bytes (the loader gave up), which another reading of
    /// them would only meet again.
    pub(crate) fn fetch_failure(&self) -> Option<(PlaybackError, String)> {
        match &self.state {
            State::Failed(..) => self.loader_failure(),
            State::Open(s) if s.ended => self.loader_failure(),
            _ => None,
        }
    }

    /// The loader's failure: the network's, unless the server answered with an error status or the loader died.
    fn loader_failure(&self) -> Option<(PlaybackError, String)> {
        let (l, _) = self.loader.as_ref()?;
        l.playback_failure()
    }
}

impl Reading for Demuxed {
    fn format(&self) -> Format {
        self.stream().map_or(Format { rate: 44_100, channels: 2, encoding: Encoding::Pcm16 }, |s| s.format)
    }

    fn duration_us(&self) -> i64 {
        self.stream().map_or(0, Stream::duration_us)
    }

    fn ready(&mut self) -> bool {
        if let (State::Pushed(p), Some((l, engine))) = (&mut self.state, &self.loader) {
            let Some(opened) = p.attempt(l, engine) else { return false };
            l.opening(false);
            let fell_back = if unplayable(&opened, p.from_ms) {
                p.fallback.take().and_then(|paths| open_fallback(paths, p.from_ms, p.duration_ms, p.encoding, p.mode, p.platform))
            } else {
                None
            };
            if let Some(s) = fell_back {
                self.state = State::Open(Box::new(s));
                self.loader = None;
            } else {
                self.state = match opened {
                    Ok(s) => State::Open(Box::new(s)),
                    Err(why) => {
                        let (kind, why) = self.failure(why);
                        State::Failed(kind, why)
                    }
                };
            }
        }
        if let State::Opening(o) = &self.state {
            let mut done = o.done.lock();
            let Some(opened) = done.opened.take() else {
                done.waiter = self.loader.as_ref().map(|(_, engine)| engine.clone());
                return false;
            };
            drop(done);
            if opened.as_ref().is_ok_and(|s| s.download.is_some()) {
                self.loader = None;
            }
            self.state = match opened {
                Ok(s) => State::Open(Box::new(s)),
                Err(why) => {
                    let (kind, why) = self.failure(why);
                    State::Failed(kind, why)
                }
            };
        }
        match &self.state {
            // The first buffer too waits for the bytes after it: the song starts once it plays on.
            State::Open(s) => {
                let read = s.frame_bytes.map_or(ReadAhead::Container, |bytes| ReadAhead::Frame { first: s.primed, bytes });
                s.ended || ((s.primed || s.later_ready()) && self.loader.as_ref().is_none_or(|(l, engine)| l.ready_or_wake(engine, read)))
            }
            _ => true,
        }
    }

    fn error(&self) -> Option<(PlaybackError, String)> {
        match &self.state {
            State::Failed(kind, why) => Some((*kind, why.clone())),
            // Ended early because the bytes stopped, or read through without a frame.
            State::Open(s) if s.ended => self.loader_failure().or_else(|| {
                s.decode_failure
                    .or_else(|| s.missed.load(Ordering::Acquire).then_some("Its bytes are not at hand"))
                    .or_else(|| (s.frame == Some(0)).then_some("The audio track contains no decodable frames"))
                    .map(|why| (PlaybackError::Audio, why.into()))
            }),
            _ => None,
        }
    }

    fn take_alternate(&mut self) -> Option<String> {
        self.alternate.take()
    }

    /// A decoder panic fails the song, not the engine's thread.
    fn fill(&mut self) -> bool {
        let State::Open(s) = &mut self.state else { return false };
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| s.fill())) {
            Ok(more) => more,
            Err(p) => {
                self.state = State::Failed(PlaybackError::Audio, format!("the song could not be decoded: {}", panic_words(&*p)));
                false
            }
        }
    }

    fn buffer(&self) -> &[u8] {
        self.stream().map_or(&[], Stream::buffer)
    }

    fn at_us(&self) -> i64 {
        self.stream().map_or(0, Stream::at_us)
    }

    fn in_step(&self) -> bool {
        self.stream().is_some_and(|s| s.in_step)
    }

    fn whole(&mut self) -> bool {
        // A decoder answering later (`Inner::Later`) can keep a buffer waiting.
        let State::Open(s) = &self.state else { return false };
        s.counted && s.in_step && !matches!(s.inner, Inner::Later(_)) && self.loader.as_ref().is_none_or(|(l, _)| l.complete())
    }

    fn bits(&self) -> u32 {
        self.stream().map_or(0, |s| s.bits)
    }

    fn file_quality(&self) -> Option<FileQuality> {
        self.stream().map(|s| s.file_quality.clone())
    }

    fn skip_to_ms(&mut self, ms: i64) -> bool {
        match &mut self.state {
            State::Open(s) => s.skip_ahead(ms),
            _ => false,
        }
    }

    fn fetched(&mut self) -> bool {
        match &self.state {
            State::Opening(_) | State::Pushed(_) => false,
            _ => self.loader.as_ref().is_none_or(|(l, engine)| l.settled_or_wake(engine)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::{Body, ByteSource, Fetching, OpenError};
    use crate::testing::Still;
    use crate::Clock;
    use nori_player::pipeline::Patience;
    use nori_time::Instant;
    use parking_lot::Condvar;

    const MP3: &[u8] = include_bytes!("../../player/testdata/tone440.mp3");

    /// Answers only once the gate opens.
    #[derive(Default)]
    struct Gated(Mutex<bool>, Condvar);

    impl ByteSource for Gated {
        fn open(&self, _: &str, from: u64) -> Result<Body, OpenError> {
            let mut open = self.0.lock();
            while !*open {
                self.1.wait(&mut open);
            }
            Ok(Body { start: from, len: Some(MP3.len() as u64), reader: Box::new(io::Cursor::new(&MP3[from as usize..])) })
        }
    }

    /// Waits for `d`'s opening, which wakes this thread.
    fn opened(d: &mut Demuxed) {
        let until = Instant::now() + nori_testdir::STUCK;
        while !d.ready() {
            assert!(Instant::now() < until, "never opened");
            std::thread::park_timeout(until.saturating_duration_since(Instant::now()));
        }
    }

    /// Everything `d` decodes.
    fn decoded(mut d: Demuxed) -> Vec<u8> {
        opened(&mut d);
        let mut out = Vec::new();
        while d.fill() {
            out.extend_from_slice(d.buffer());
        }
        out
    }

    #[test]
    fn a_late_passage_skips_the_prefix_without_changing_samples() {
        use crate::testing::{flac, sine, wav};
        use std::sync::atomic::AtomicUsize;

        struct Counted(io::Cursor<Vec<u8>>, Arc<AtomicUsize>);

        impl Read for Counted {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                let n = self.0.read(buf)?;
                self.1.fetch_add(n, Ordering::Relaxed);
                Ok(n)
            }
        }

        impl Seek for Counted {
            fn seek(&mut self, at: SeekFrom) -> io::Result<u64> {
                self.0.seek(at)
            }
        }

        impl MediaSource for Counted {
            fn is_seekable(&self) -> bool {
                true
            }
            fn byte_len(&self) -> Option<u64> {
                self.0.byte_len()
            }
        }

        let rate = 44_100;
        let samples = sine(rate, 431.23, 12.0, 12_000.0);
        // Between two frames. The first is kept so the passage can round to the nearest.
        let ms = 10_237;
        let frame = ms * i64::from(rate) / 1000;
        for bytes in [wav(rate, &samples), flac(rate, &samples, Some(2)), flac(rate, &samples, None)] {
            let read = Arc::new(AtomicUsize::new(0));
            let source = || Box::new(Counted(io::Cursor::new(bytes.clone()), read.clone()));
            let whole = decoded(Demuxed::open(source(), None, 0, None, Encoding::Pcm16, Platform::default()).unwrap());
            let full = read.swap(0, Ordering::Relaxed);
            let passage = Demuxed::for_passage(source(), None, ms, None, Encoding::Pcm16, Platform::default()).unwrap();
            let (codec, at) = (passage.compression().unwrap(), passage.at_us());
            let tail = decoded(passage);
            let part = read.load(Ordering::Relaxed);
            assert_eq!(at, frame * 1_000_000 / i64::from(rate), "{codec}");
            assert!(tail == whole[frame as usize * 4..], "{codec}: different samples");
            assert!(part < full / 4, "{codec}: read {part} of {full} bytes");

            let sequential = Demuxed::for_passage(Box::new(Unsized(source())), None, ms, None, Encoding::Pcm16, Platform::default()).unwrap();
            assert!(decoded(sequential) == whole, "{codec}: unseekable source must start at zero");
        }
    }

    #[test]
    fn opened_early_reads_as_file() {
        let gate = Arc::new(Gated::default());
        // On a still clock: the request waits for the gate however long the machine takes to open it.
        let loader = Loader::start_within(&Arc::new(Fetching::timed(Still)), gate.clone(), "tone".into(), [1_000, 4_000, 0, 0, 1 << 30], None, None, None, None, Still.waits(), Patience::Full, false);
        let arriving = Demuxed::load(loader.clone(), std::thread::current(), Some("mp3"), 0, None, false, Encoding::Pcm16, Platform::default());
        let mut packets = Demuxed::load_packets(loader.clone(), std::thread::current(), Some("mp3"), 0, None, false);
        // The bytes come once both openings wait for them.
        loader.wait_blocked(2);
        *gate.0.lock() = true;
        gate.1.notify_all();
        let file = Demuxed::open(Box::new(io::Cursor::new(MP3)), Some("mp3"), 0, None, Encoding::Pcm16, Platform::default()).unwrap();
        assert!(decoded(arriving) == decoded(file), "the same samples, its encoder delay and padding cut");
        opened(&mut packets);
        assert!(packets.coded().is_some_and(|c| c.bitrate > 0), "its bitrate sizes an offload track: {:?}", packets.coded());
    }

    /// Opus in WebM (YouTube's itag 251) decodes as the same Opus in Ogg does: pre-skip dropped, and the
    /// last packet's padding (`DiscardPadding`) cut.
    #[test]
    fn webm_opus_plays_as_ogg_opus() {
        let open = |bytes: &'static [u8], hint| Demuxed::open(Box::new(io::Cursor::new(bytes)), Some(hint), 0, None, Encoding::Pcm16, Platform::default()).unwrap();
        let webm = decoded(open(include_bytes!("../testdata/tone440.webm"), "webm"));
        let ogg = decoded(open(include_bytes!("../../player/testdata/tone440.opus"), "opus"));
        assert!(!ogg.is_empty());
        assert!(webm == ogg, "{} bytes from WebM, {} from Ogg", webm.len(), ogg.len());
    }

    /// A WebM entered far in, by its cues, is heard where it says it is.
    #[test]
    fn a_long_webm_is_entered_in_its_place() {
        // A tone rising by 40 Hz a second for 20 s.
        let bytes = include_bytes!("../testdata/rising.webm").as_slice();
        let opened = |ms| decoded(Demuxed::open(Box::new(io::Cursor::new(bytes)), Some("webm"), ms, None, Encoding::Pcm16, Platform::default()).unwrap());
        let whole = opened(0);
        let samples = |b: &[u8]| b.as_chunks::<2>().0.iter().map(|&b| i32::from(i16::from_le_bytes(b))).collect::<Vec<_>>();
        for ms in [4_000, 9_990, 15_003, 19_500] {
            let part = opened(ms);
            let from = &whole[ms as usize * 48 * 2..];
            assert_eq!(part.len(), from.len(), "at {ms} ms");
            // Once the decoder settled, the same place of the same tone.
            let (ours, theirs) = (samples(&part[48_000 / 5 * 2..]), samples(&from[48_000 / 5 * 2..]));
            let mean = ours.iter().zip(&theirs).map(|(a, b)| u64::from(a.abs_diff(*b))).sum::<u64>() / ours.len() as u64;
            assert!(mean < 300, "at {ms} ms: mean sample error {mean}");
        }
    }

    /// HE-AAC whose container states its core's rate is placed by the rate it is heard at.
    #[test]
    fn he_aac_opened_part_way_keeps_its_place() {
        struct Doubled;
        impl nori_player::decode::PlatformDecoder for Doubled {
            fn decode(&mut self, _: &[u8], out: &mut Vec<f32>) -> Result<(usize, u32), nori_player::decode::Fault> {
                out.resize(out.len() + 2048 * 2, 0.1);
                Ok((2, 44_100))
            }

            fn drain(&mut self, _: &mut Vec<f32>) -> Result<(usize, u32), nori_player::decode::Fault> {
                Ok((2, 44_100))
            }

            fn reset(&mut self) {}
        }
        let platform = Platform { aac: Some(|_| Some(Box::new(Doubled))), later: None };
        let bytes = include_bytes!("../testdata/he-aac-32k.aac").as_slice();
        for ms in [0, 2_000] {
            let mut d = Demuxed::open(Box::new(io::Cursor::new(bytes)), Some("aac"), ms, None, Encoding::Pcm16, platform).unwrap();
            let mut last = 0;
            for k in 0..10 {
                assert!(d.fill());
                let at = d.at_us();
                if k == 0 {
                    assert!((at - ms * 1000).abs() < 1_000, "opened at {ms} ms, heard at {at} us");
                } else {
                    assert!((at - last - 46_440).abs() < 47_000 && at > last, "{last} us, then {at}");
                }
                last = at;
            }
            assert!((last - ms * 1000 - 9 * 46_440).abs() < 47_000, "from {ms} ms, ten packets on at {last} us");
        }
    }

    /// The access units of `he-aac-32k.aac`, whose core is AAC-LC at 22.05 kHz in stereo.
    fn he_aac_units() -> Vec<&'static [u8]> {
        let mut rest = include_bytes!("../testdata/he-aac-32k.aac").as_slice();
        let mut units = Vec::new();
        while rest.len() >= 7 && rest[0] == 0xff && rest[1] & 0xf0 == 0xf0 {
            let len = usize::from(rest[3] & 3) << 11 | usize::from(rest[4]) << 3 | usize::from(rest[5] >> 5);
            let header = if rest[1] & 1 == 1 { 7 } else { 9 };
            let Some(unit) = rest.get(header..len) else { break };
            units.push(unit);
            rest = &rest[len..];
        }
        assert!(units.len() > 100);
        units
    }

    /// An MP4 of `units` with codec setup `config`, stating `rate` (its timescale too) and `ticks` a unit, and
    /// an edit of (media time in ticks, length in ms).
    fn mp4_of(units: &[&[u8]], config: &[u8], rate: u32, ticks: u32, edit: Option<(u32, u32)>) -> Vec<u8> {
        fn atom(kind: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
            let body = parts.concat();
            [&(body.len() as u32 + 8).to_be_bytes()[..], kind, &body].concat()
        }
        fn words(w: &[u32]) -> Vec<u8> {
            w.iter().flat_map(|w| w.to_be_bytes()).collect()
        }
        fn tag(tag: u8, body: &[u8]) -> Vec<u8> {
            [&[tag, body.len() as u8][..], body].concat()
        }
        let n = units.len() as u32;
        let ms = (u64::from(n * ticks) * 1000 / u64::from(rate)) as u32;
        let unity = words(&[0x10000, 0, 0, 0, 0x10000, 0, 0, 0, 0x4000_0000]);
        let ftyp = atom(b"ftyp", &[b"M4A \0\0\0\0M4A "]);
        let decoder = [&[0x40, 0x15, 0, 0, 0][..], &[0; 8], &tag(5, config)].concat();
        let esds = atom(b"esds", &[&[0; 4], &tag(3, &[&[0, 1, 0][..], &tag(4, &decoder), &tag(6, &[2])].concat())]);
        let entry = atom(b"mp4a", &[&[0, 0, 0, 0, 0, 0, 0, 1], &[0; 8], &[0, 2, 0, 16, 0, 0, 0, 0], &(rate << 16).to_be_bytes(), &esds]);
        let sizes = words(&units.iter().map(|u| u.len() as u32).collect::<Vec<_>>());
        let moov = |at: u32| {
            let stbl = atom(
                b"stbl",
                &[
                    &atom(b"stsd", &[&words(&[0, 1]), &entry]),
                    &atom(b"stts", &[&words(&[0, 1, n, ticks])]),
                    &atom(b"stsc", &[&words(&[0, 1, 1, n, 1])]),
                    &atom(b"stsz", &[&words(&[0, 0, n]), &sizes]),
                    &atom(b"stco", &[&words(&[0, 1, at])]),
                ],
            );
            let dinf = atom(b"dinf", &[&atom(b"dref", &[&words(&[0, 1]), &atom(b"url ", &[&words(&[1])])])]);
            let minf = atom(b"minf", &[&atom(b"smhd", &[&[0; 8]]), &dinf, &stbl]);
            let mdhd = atom(b"mdhd", &[&words(&[0, 0, 0, rate, n * ticks, 0x55c4_0000])]);
            let hdlr = atom(b"hdlr", &[&[0; 8], b"soun", &[0; 13]]);
            let tkhd = atom(b"tkhd", &[&words(&[7, 0, 0, 1, 0, ms, 0, 0, 0, 0x0100_0000]), &unity, &[0; 8]]);
            let edts = edit.map_or(Vec::new(), |(from, len)| atom(b"edts", &[&atom(b"elst", &[&words(&[0, 1, len, from, 0x10000])])]));
            let mvhd = atom(b"mvhd", &[&words(&[0, 0, 0, 1000, ms, 0x10000, 0x0100_0000, 0, 0]), &unity, &[0; 24], &words(&[2])]);
            atom(b"moov", &[&mvhd, &atom(b"trak", &[&tkhd, &edts, &atom(b"mdia", &[&mdhd, &hdlr, &minf])])])
        };
        let at = ftyp.len() + moov(0).len() + 8;
        [ftyp, moov(at as u32), atom(b"mdat", &[&units.concat()])].concat()
    }

    /// Everything measuring hears of `song`: its one shape, and the samples.
    fn measured(song: &[u8]) -> ((u32, usize), Vec<f32>) {
        let (mut shape, mut out) = (None, Vec::new());
        let whole = decode_whole(Box::new(io::Cursor::new(song.to_vec())), Some("m4a"), |rate, channels, samples| {
            assert_eq!(*shape.get_or_insert((rate, channels)), (rate, channels));
            out.extend_from_slice(samples);
            true
        });
        assert_eq!(whole, Ok(true));
        (shape.expect("something was heard"), out)
    }

    /// AAC-LC at 22.05 kHz in stereo under SBR at 44.1 kHz, SBR announced first; symphonia refuses it.
    const SBR_FIRST: [u8; 4] = [0x2b, 0x92, 0x08, 0x00];
    /// The same core, SBR not announced, or after it.
    const SBR_LATER: [&[u8]; 2] = [&[0x13, 0x90], &[0x13, 0x90, 0x56, 0xe5, 0x98]];

    /// The core is measured at its own rate and length, less the delay and up to the length the container states
    /// at either rate. Announced first, nothing of it is measured, on any system.
    #[test]
    fn he_aac_core_is_measured_only_where_it_opens() {
        let units = he_aac_units();
        let mut core = Decoder::new(Codec::Aac, 22_050, 2, None, false).unwrap();
        let expected: Vec<f32> = units.iter().flat_map(|u| core.decode_lent(u).unwrap().samples.to_vec()).collect();
        assert_eq!(expected.len(), units.len() * 1024 * 2);
        assert!(expected.iter().any(|s| s.abs() > 0.05), "music");
        for (rate, ticks) in [(44_100, 2048), (22_050, 1024)] {
            let cut = Some((2_112 * rate / 44_100, 2_000));
            for config in SBR_LATER {
                let (shape, heard) = measured(&mp4_of(&units, config, rate, ticks, None));
                assert!(shape == (22_050, 2) && heard == expected, "stated as {rate} Hz");
                let (shape, heard) = measured(&mp4_of(&units, config, rate, ticks, cut));
                assert_eq!((shape, heard.len()), ((22_050, 2), 44_100 * 2), "two seconds, stated at {rate} Hz");
                assert!(heard == expected[1_056 * 2..][..44_100 * 2], "without its delay, stated at {rate} Hz");
            }
            for edit in [None, cut] {
                let song = mp4_of(&units, &SBR_FIRST, rate, ticks, edit);
                assert!(decode_whole(Box::new(io::Cursor::new(song)), Some("m4a"), |_, _, _| panic!("a core measured")).is_err());
            }
        }
    }

    /// Playing a song that announces SBR first goes to the platform's decoder, with the file's own setup, at its
    /// full rate, from the start and part way. Refused there, it does not play by its core instead.
    #[test]
    fn he_aac_announced_first_plays_whole_on_the_platform() {
        struct Full;
        impl nori_player::decode::PlatformDecoder for Full {
            fn decode(&mut self, _: &[u8], out: &mut Vec<f32>) -> Result<(usize, u32), nori_player::decode::Fault> {
                out.resize(out.len() + 2048 * 2, 0.1);
                Ok((2, 44_100))
            }

            fn drain(&mut self, _: &mut Vec<f32>) -> Result<(usize, u32), nori_player::decode::Fault> {
                Ok((2, 44_100))
            }

            fn reset(&mut self) {}
        }
        let aac: nori_player::decode::PlatformAac = |s| (s.config == Some(&SBR_FIRST) && (s.rate, s.channels) == (44_100, 2)).then(|| Box::new(Full) as Box<dyn nori_player::decode::PlatformDecoder>);
        let units = he_aac_units();
        let song = mp4_of(&units, &SBR_FIRST, 44_100, 2048, None);
        for ms in [0, 2_000] {
            let mut d = Demuxed::open(Box::new(io::Cursor::new(song.clone())), Some("m4a"), ms, None, Encoding::Pcm16, Platform { aac: Some(aac), later: None }).unwrap();
            assert_eq!((d.compression(), d.format().rate, d.format().channels), (Some("HE-AAC"), 44_100, 2));
            assert!(d.fill());
            assert_eq!(d.at_us(), ms * 1_000);
            let mut frames = d.buffer().len() / 4;
            while d.fill() {
                frames += d.buffer().len() / 4;
            }
            assert_eq!(frames, units.len() * 2048 - ms as usize * 441 / 10);
        }
        let refusing: nori_player::decode::PlatformAac = |_| None;
        for aac in [Some(refusing), None] {
            assert!(Demuxed::open(Box::new(io::Cursor::new(song.clone())), Some("m4a"), 0, None, Encoding::Pcm16, Platform { aac, later: None }).is_err());
        }
        // Packets for an offloaded output are not promised as AAC-LC either.
        assert!(Demuxed::open_packets(Box::new(io::Cursor::new(song)), Some("m4a"), 0, None).unwrap().coded().is_none());
    }

    /// Seeking into the pre-roll or the last packet must keep the requested audio too.
    #[test]
    fn webm_opus_opens_half_way_as_ogg_opus() {
        for (hint, bytes) in [("webm", include_bytes!("../testdata/tone440.webm").as_slice()), ("opus", include_bytes!("../../player/testdata/tone440.opus").as_slice())] {
            let open = |ms| Demuxed::open(Box::new(io::Cursor::new(bytes)), Some(hint), ms, None, Encoding::Pcm16, Platform::default()).unwrap();
            let whole = decoded(open(0));
            for ms in [0, 1, 80, 81, 500, 987, 999] {
                let mut d = open(ms);
                assert!(d.fill(), "{hint} at {ms} ms");
                assert_eq!(d.at_us(), ms * 1_000, "{hint} at {ms} ms");
                let mut out = d.buffer().to_vec();
                out.extend(decoded(d));
                let tail = &whole[ms as usize * 48 * 4..];
                assert_eq!(out.len(), tail.len(), "{hint} at {ms} ms");
                // After the decoder settles the waveform should be in phase with uninterrupted playback.
                if ms == 500 {
                    let samples = out.as_chunks::<2>().0.iter().zip(tail.as_chunks::<2>().0);
                    let error: u64 = samples.map(|(&x, &y)| u64::from(i16::from_le_bytes(x).abs_diff(i16::from_le_bytes(y)))).sum();
                    let mean = error / (out.len() / 2) as u64;
                    assert!(mean < 50, "{hint} mean sample error {mean}");
                }

                let mut raw = Demuxed::open_packets(Box::new(io::Cursor::new(bytes)), Some(hint), ms, None).unwrap();
                let song = raw.coded().unwrap();
                assert_eq!(song.from_frame, ms * 48);
                let head = song.setup.as_deref().unwrap();
                let skip = u16::from_le_bytes([head[10], head[11]]);
                let trim = u64::from(skip) + u64::from(song.padding);
                let (mut sent, mut heard) = (0, 0);
                while raw.packet() {
                    sent += crate::offload::opus_samples(raw.buffer());
                    heard += raw.packet_frames();
                }
                assert_eq!(sent - trim, heard, "{hint} at {ms} ms");
                assert_eq!(heard * 4, tail.len() as u64, "{hint} at {ms} ms");
            }
            assert!(!open(1_000).fill());
            assert!(!open(6_000).fill());
            assert!(!Demuxed::open_packets(Box::new(io::Cursor::new(bytes)), Some(hint), 6_000, None).unwrap().packet());
        }
    }

    /// tone440.webm with four bytes of its second cluster broken: its container fails part way.
    fn damaged_webm() -> Vec<u8> {
        let mut b = include_bytes!("../testdata/tone440.webm").to_vec();
        b[5417..5421].fill(0xFF);
        b
    }

    /// A song whose container fails part way is no whole song: its packets end with the failure, and
    /// read back for measuring it is not read to its end.
    #[test]
    fn a_damaged_container_is_no_whole_song() {
        let mut packets = Demuxed::open_packets(Box::new(io::Cursor::new(damaged_webm())), Some("webm"), 0, None).unwrap();
        let mut n = 0;
        while packets.packet() {
            n += 1;
        }
        assert!(n > 0, "the packets before the damage");
        assert_eq!(packets.error().map(|e| e.0), Some(PlaybackError::Audio), "the packets end failed");
        let mut heard = 0;
        let whole = decode_whole(Box::new(io::Cursor::new(damaged_webm())), Some("webm"), |_, _, samples| {
            heard += samples.len();
            true
        });
        assert!(heard > 0 && whole == Ok(false), "decoded up to the damage, not whole: {whole:?}");
    }
}
