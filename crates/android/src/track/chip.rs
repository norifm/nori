//! A phone's own decoder on the simulated output ([`super::air`]): it plays MP3 packets as the songs they
//! were made from, so the ear hears which song and frame each came from.

use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::sync::Arc;

use nori_engine::{Coded, Coding, OffloadOutput, Support};
use parking_lot::Mutex;

use super::air::{frames_of, Now, Output, MS};

/// A frame of 320 kbps at 48 kHz: its bytes and samples.
const PACKET: usize = 960;
const SAMPLES: usize = 1_152;
/// Frames an encoder puts before the song's first; the decoder's own it leaves out itself.
const DELAY: i64 = 576;
/// What the track holds, as on a Galaxy S22.
const HOLDS: usize = 64 * 1024;

/// `song` (16-bit stereo, 48 kHz) as an MP3; None without ffmpeg.
pub(super) fn mp3(song: &[i16]) -> Option<Vec<u8>> {
    let dir = nori_testdir::TempDir::new("chip");
    let (from, to) = (dir.join("a.wav"), dir.join("a.mp3"));
    std::fs::File::create(&from).and_then(|mut f| f.write_all(&super::tests::wav(song))).expect("written");
    match std::process::Command::new("ffmpeg").args(["-hide_banner", "-loglevel", "error", "-i"]).arg(&from).args(["-c:a", "libmp3lame", "-b:a", "320k"]).arg(&to).status() {
        Ok(s) => assert!(s.success(), "ffmpeg: {s}"),
        Err(_) => {
            eprintln!("ffmpeg is not installed: skipped");
            return None;
        }
    }
    Some(std::fs::read(&to).expect("made"))
}

/// The packets of `file`, the tag's own first.
fn packets(file: &[u8]) -> impl Iterator<Item = &[u8]> {
    let tag = match file {
        [b'I', b'D', b'3', _, _, _, a, b, c, d, ..] => 10 + [a, b, c, d].iter().fold(0, |n, &&b| n << 7 | b as usize),
        _ => 0,
    };
    file[tag..].as_chunks::<PACKET>().0.iter().map(|p| &p[..])
}

#[derive(Default)]
struct State {
    /// Each packet's song and its first frame there.
    known: HashMap<Vec<u8>, (usize, i64)>,
    songs: Vec<Arc<Vec<i16>>>,
    open: bool,
    playing: bool,
    /// Bytes taken and not decoded, and the frames decoded and not played.
    held: VecDeque<u8>,
    decoded: VecDeque<(usize, i64)>,
    cut: usize,
    volume: f32,
    applied: f32,
    /// Asks for more once under half full.
    armed: bool,
    asked: bool,
    /// Bytes taken by the last end of stream, and in all.
    ends: VecDeque<u64>,
    taken: u64,
    read: u64,
    /// Frames played since the count last started again, and each period's: (heard from, before, how many).
    played: u64,
    periods: VecDeque<(i64, u64, u64)>,
    ended: bool,
    started_ns: i64,
    opened: usize,
}

/// The decoder and its track; a clone is the same one.
#[derive(Clone)]
pub(super) struct Chip {
    state: Arc<Mutex<State>>,
    now: Now,
    /// From the decoder to the ear, ns: the way past the mixer's own buffers.
    delay: i64,
    stamp_after: i64,
}

impl Chip {
    /// Playing the MP3s `files`, which are `songs`.
    pub fn new(out: Output, now: Now, files: &[Arc<[u8]>], songs: Vec<Arc<Vec<i16>>>) -> Chip {
        let known = files
            .iter()
            .enumerate()
            .filter(|(_, file)| !file.starts_with(b"RIFF"))
            .flat_map(|(k, f)| packets(f).skip(1).enumerate().map(move |(i, p)| (p.to_vec(), (k, (i * SAMPLES) as i64 - DELAY))))
            .collect();
        Chip { state: Arc::new(Mutex::new(State { known, songs, ..State::default() })), now, delay: (out.delay_ms - 30) * MS, stamp_after: out.stamp_after_ms() * MS }
    }

    /// Tracks opened, and whether one is open now.
    pub fn tracks(&self) -> (usize, bool) {
        let s = self.state.lock();
        (s.opened, s.open)
    }

    /// Plays the period from `now` into `heard`, whose first frame is heard at `origin`; true when it asks for more.
    pub fn play(&self, now: i64, origin: i64, period: usize, heard: &mut Vec<[f64; 2]>) -> bool {
        let mut s = self.state.lock();
        if !s.open || !s.playing {
            return false;
        }
        let first = frames_of(now + self.delay - origin) as usize;
        if heard.len() < first + period {
            heard.resize(first + period, [0.0; 2]);
        }
        let (from, to) = (f64::from(s.applied), f64::from(s.volume));
        let before = s.played;
        let mut played = 0;
        for j in 0..period {
            if s.decoded.is_empty() {
                if s.ends.front().is_some_and(|&e| s.read >= e) {
                    s.ends.pop_front();
                    s.ended = true;
                    // Its count starts again at the join.
                    s.played = 0;
                    s.periods.clear();
                    played = 0;
                }
                if s.held.len() < PACKET {
                    break;
                }
                let packet: Vec<u8> = s.held.drain(..PACKET).collect();
                s.read += PACKET as u64;
                let &(song, at) = s.known.get(&packet).expect("a packet of a song");
                let cut = std::mem::take(&mut s.cut);
                s.decoded.extend((cut..SAMPLES).map(|i| (song, at + i as i64)));
            }
            let (song, at) = s.decoded.pop_front().expect("decoded");
            let g = from + (to - from) * (j + 1) as f64 / period as f64;
            let sample = |c: usize| usize::try_from(at).ok().and_then(|a| s.songs[song].get(a * 2 + c)).map_or(0.0, |&v| f64::from(v) / 32_768.0);
            let (l, r) = (sample(0), sample(1));
            heard[first + j][0] += l * g;
            heard[first + j][1] += r * g;
            played += 1;
        }
        s.applied = s.volume;
        let before = if s.played == 0 { 0 } else { before };
        s.played += played;
        s.periods.push_back((now + self.delay, before, played));
        if s.periods.len() > 64 {
            s.periods.pop_front();
        }
        let asks = s.armed && s.held.len() < HOLDS / 2;
        if asks {
            (s.armed, s.asked) = (false, true);
        }
        asks
    }

    fn count(&self) -> u64 {
        let now = (self.now)();
        let s = self.state.lock();
        s.periods.iter().rev().find(|p| p.0 <= now).map_or(0, |p| p.1 + frames_of(now - p.0).min(p.2))
    }
}

impl OffloadOutput for Chip {
    fn supports(&mut self, coded: Coded) -> Support {
        if coded.coding == Coding::Mp3 { Support::Gapless } else { Support::No }
    }
    fn open(&mut self, _: Coded, _: usize) -> Result<usize, String> {
        let mut s = self.state.lock();
        assert!(!s.open, "one track at a time");
        let (known, songs) = (std::mem::take(&mut s.known), std::mem::take(&mut s.songs));
        *s = State { known, songs, open: true, volume: 1.0, applied: 1.0, armed: true, opened: s.opened + 1, ..State::default() };
        Ok(HOLDS)
    }
    fn write(&mut self, data: &[u8], _: u64) -> Result<usize, i32> {
        let mut s = self.state.lock();
        let n = data.len().min(HOLDS - s.held.len().min(HOLDS));
        s.held.extend(&data[..n]);
        s.taken += n as u64;
        s.armed |= s.held.len() >= HOLDS / 2;
        Ok(n)
    }
    fn delay_padding(&mut self, delay: u32, _: u32) {
        self.state.lock().cut = delay as usize;
    }
    fn end_of_stream(&mut self) -> bool {
        let mut s = self.state.lock();
        let taken = s.taken;
        s.ended = false;
        if s.playing {
            s.ends.push_back(taken);
        }
        s.playing
    }
    fn play(&mut self) {
        let now = (self.now)();
        let mut s = self.state.lock();
        (s.playing, s.started_ns) = (true, now);
    }
    fn pause(&mut self) {
        self.state.lock().playing = false;
    }
    fn flush(&mut self) {
        let mut s = self.state.lock();
        assert!(!s.playing, "only flushed paused");
        s.held.clear();
        s.decoded.clear();
        s.periods.clear();
        s.ends.clear();
        (s.played, s.taken, s.read, s.cut) = (0, 0, 0, 0);
    }
    fn set_volume(&mut self, volume: f32) {
        self.state.lock().volume = volume;
    }
    fn head(&mut self) -> Option<u64> {
        Some(self.count())
    }
    fn timestamp(&mut self) -> Option<u64> {
        let (now, since) = ((self.now)(), self.state.lock().started_ns);
        (now >= since + self.stamp_after).then(|| self.count())
    }
    fn data_requested(&mut self) -> bool {
        std::mem::take(&mut self.state.lock().asked)
    }
    fn presented(&mut self) -> bool {
        self.state.lock().ended
    }
    fn torn_down(&mut self) -> bool {
        false
    }
    fn close(&mut self) {
        let mut s = self.state.lock();
        (s.open, s.playing) = (false, false);
    }
    fn note(&mut self, what: &str) {
        eprintln!("chip: {what}");
    }
    fn restarts_at_joins(&self) -> bool {
        true
    }
}
