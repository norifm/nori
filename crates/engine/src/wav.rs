//! An output clocked like a sound card, `pace` times faster than real time, so the engine behaves as on
//! one and a queue renders in seconds. It writes what a device would have played (underruns as silence)
//! from the first music to the end to a WAV file, as 16-bit or float samples, or, silent, drops it: a
//! player that must make no sound (a device test's peer) plays at real time and opens no sound card.
//! A raw PCM sink uses the same clock, with no file header or seeking.

use std::fs::File;
use std::io::{self, BufWriter, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use nori_time::{monotonic, Duration};

use crate::output::{AudioOutput, Feed, Heard, OutputFormat};

/// Frames per pull (a sound card's period).
const PERIOD: usize = 1024;

#[derive(Default)]
struct Shared {
    playing: AtomicBool,
    closed: AtomicBool,
    frames: AtomicU64,
    heard: Heard,
    resume_ns: AtomicU64,
}

type PcmSink = Arc<dyn Fn(&[i16]) + Send + Sync>;

struct Pcm {
    format: OutputFormat,
    sink: PcmSink,
}

pub struct WavOutput {
    /// None for real-time playback without a WAV file.
    path: Option<PathBuf>,
    pace: f64,
    float: bool,
    pcm: Option<Pcm>,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<Result<(), String>>>,
}

impl WavOutput {
    /// Writes to `path`, playing `pace` times faster than real time (1 for real time).
    pub fn new(path: impl Into<PathBuf>, pace: f64) -> WavOutput {
        WavOutput::to(Some(path.into()), pace)
    }

    /// Plays at real time into nothing.
    pub fn silent() -> WavOutput {
        WavOutput::to(None, 1.0)
    }

    fn to(path: Option<PathBuf>, pace: f64) -> WavOutput {
        WavOutput { path, pace: pace.max(0.01), float: false, pcm: None, shared: Arc::default(), thread: None }
    }

    /// Plays at real time in a fixed format. The sink must
    /// consume or drop the interleaved samples without waiting for a reader.
    pub fn pcm(format: OutputFormat, sink: impl Fn(&[i16]) + Send + Sync + 'static) -> WavOutput {
        WavOutput { pcm: Some(Pcm { format, sink: Arc::new(sink) }), ..Self::silent() }
    }

    /// Writes float samples, as a float device would take.
    pub fn in_float(mut self) -> WavOutput {
        self.float = self.pcm.is_none();
        self
    }

    /// Frames the device open now played.
    pub fn frames(&self) -> u64 {
        self.shared.frames.load(Ordering::Relaxed)
    }
}

fn header(f: OutputFormat, frames: u64, float: bool) -> Vec<u8> {
    let width = if float { 4 } else { 2 };
    let data = frames * f.channels as u64 * width;
    let mut h = Vec::with_capacity(44);
    h.extend_from_slice(b"RIFF");
    h.extend_from_slice(&((36 + data) as u32).to_le_bytes());
    h.extend_from_slice(b"WAVEfmt ");
    h.extend_from_slice(&16u32.to_le_bytes());
    // 1 is integer PCM, 3 IEEE float.
    h.extend_from_slice(&(if float { 3u16 } else { 1u16 }).to_le_bytes());
    h.extend_from_slice(&(f.channels as u16).to_le_bytes());
    h.extend_from_slice(&f.rate.to_le_bytes());
    h.extend_from_slice(&(f.rate * f.channels as u32 * width as u32).to_le_bytes());
    h.extend_from_slice(&(f.channels as u16 * width as u16).to_le_bytes());
    h.extend_from_slice(&(width as u16 * 8).to_le_bytes());
    h.extend_from_slice(b"data");
    h.extend_from_slice(&(data as u32).to_le_bytes());
    h
}

/// What a [`Pacer::pull`] did.
pub struct Pulled {
    /// The pull woke the engine (it crossed the ring's low mark).
    pub woke_engine: bool,
    /// The music is over and all pulled.
    pub finished: bool,
}

/// The device side of a [`WavOutput`]: a period of music every period of its clock, written to a file or
/// sent to a PCM sink or dropped.
pub struct Pacer {
    feed: Feed,
    file: Option<BufWriter<File>>,
    pcm: Option<PcmSink>,
    float: bool,
    period_ns: i64,
    due_ns: i64,
    /// Silence before the first music is skipped.
    started: bool,
    frames: u64,
    block: Vec<i16>,
    floats: Vec<f32>,
    bytes: Vec<u8>,
}

impl Pacer {
    /// Pulls from `feed` into `file` (None drops the music), `pace` times faster than real time.
    pub fn new(feed: Feed, file: Option<File>, float: bool, pace: f64) -> io::Result<Pacer> {
        let f = feed.format();
        let mut file = file.map(BufWriter::new);
        if let Some(w) = &mut file {
            w.write_all(&header(f, 0, float))?;
        }
        let period_ns = (PERIOD as f64 * 1e9 / f.rate as f64 / pace).round() as i64;
        let (block, floats) = if float { (Vec::new(), vec![0f32; PERIOD * f.channels]) } else { (vec![0i16; PERIOD * f.channels], Vec::new()) };
        Ok(Pacer { feed, file, pcm: None, float, period_ns, due_ns: 0, started: false, frames: 0, block, floats, bytes: Vec::new() })
    }

    /// When the next period is due, ns on the pacer's clock.
    pub fn due_ns(&self) -> i64 {
        self.due_ns
    }

    /// Plays on from `now_ns`, after a pause.
    pub fn resume(&mut self, now_ns: i64) {
        self.due_ns = now_ns;
    }

    /// Takes the period due at [`Pacer::due_ns`].
    pub fn pull(&mut self) -> io::Result<Pulled> {
        self.due_ns += self.period_ns;
        let waits = self.feed.engine_waits();
        if !self.started {
            // A seek near the end can leave less than one period and no more music coming.
            let ready = self.feed.available();
            if ready == 0 || (ready < PERIOD && !self.feed.ending()) {
                return Ok(Pulled { woke_engine: false, finished: false });
            }
            self.started = true;
        }
        let channels = self.feed.format().channels;
        let got = if self.float { self.feed.pull(&mut self.floats) } else { self.feed.pull_i16(&mut self.block) };
        let finished = self.feed.finished();
        let n = if finished && got < PERIOD { got } else { PERIOD };
        if let Some(w) = &mut self.file {
            self.bytes.clear();
            if self.float {
                self.bytes.extend(self.floats[..n * channels].iter().flat_map(|v| v.to_le_bytes()));
            } else {
                self.bytes.extend(self.block[..n * channels].iter().flat_map(|v| v.to_le_bytes()));
            }
            w.write_all(&self.bytes)?;
        }
        if let Some(sink) = &self.pcm {
            sink(&self.block[..n * channels]);
        }
        self.frames += n as u64;
        Ok(Pulled { woke_engine: waits && !self.feed.engine_waits(), finished })
    }

    /// Frames played so far.
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// Writes the file's header with the frames played.
    fn finish(self) -> io::Result<()> {
        let Some(mut w) = self.file else { return Ok(()) };
        w.seek(SeekFrom::Start(0))?;
        w.write_all(&header(self.feed.format(), self.frames, self.float))?;
        w.flush()
    }
}

/// The device's thread: a period each period of real time while playing.
fn play(path: Option<PathBuf>, pace: f64, float: bool, pcm: Option<PcmSink>, feed: Feed, shared: Arc<Shared>) -> io::Result<()> {
    let realtime = path.is_none() && pace == 1.0;
    let rate = feed.format().rate;
    if realtime {
        shared.heard.follow(feed.pulled());
        shared.heard.pulled(0, 0, rate, feed.taken());
    }
    let file = path.map(File::create).transpose()?;
    let mut pacer = Pacer::new(feed, file, float, pace)?;
    pacer.pcm = pcm;
    // Double-buffer the real-time device like a sound card. One pull per period in steady
    // state, with a period in reserve if the thread wakes a few milliseconds late.
    let ahead = if realtime { pacer.period_ns } else { 0 };
    let now_ns = || monotonic().as_nanos() as i64;
    while !shared.closed.load(Ordering::Acquire) {
        if !shared.playing.load(Ordering::Acquire) {
            std::thread::park();
            continue;
        }
        let resume = shared.resume_ns.swap(0, Ordering::AcqRel);
        if resume != 0 {
            pacer.resume(resume as i64);
        }
        let due = pacer.due_ns();
        let wait = due - ahead - now_ns();
        if wait > 0 {
            std::thread::park_timeout(Duration::from_nanos(wait as u64));
            continue;
        }
        let before = pacer.feed.taken();
        let pulled = pacer.pull()?;
        if realtime {
            let taken = pacer.feed.taken();
            shared.heard.pulled(due as u64 / 1000, (taken - before) as usize, rate, taken);
        }
        if pulled.finished {
            shared.playing.store(false, Ordering::Release);
        }
        shared.frames.store(pacer.frames(), Ordering::Relaxed);
    }
    pacer.finish()
}

impl AudioOutput for WavOutput {
    fn open(&mut self, want: OutputFormat) -> Result<OutputFormat, String> {
        Ok(self.pcm.as_ref().map_or(want, |pcm| pcm.format))
    }

    fn start(&mut self, feed: Feed) -> Result<(), String> {
        // Each device thread has its own: a closed one's would stop the next at once.
        self.shared = Arc::default();
        let (path, pace, float, shared) = (self.path.clone(), self.pace, self.float, self.shared.clone());
        let pcm = self.pcm.as_ref().map(|pcm| pcm.sink.clone());
        let t = std::thread::Builder::new().name("nori-wav".into()).spawn(move || play(path, pace, float, pcm, feed, shared).map_err(|e| e.to_string())).map_err(|e| e.to_string())?;
        self.thread = Some(t);
        Ok(())
    }

    fn pause(&mut self) {
        self.shared.playing.store(false, Ordering::Release);
        if let Some(t) = &self.thread {
            t.thread().unpark();
        }
    }

    fn resume(&mut self) {
        if !self.shared.playing.load(Ordering::Acquire) {
            // The real-time device's clock runs from resume, including time waiting to be scheduled.
            self.shared.resume_ns.store((monotonic().as_nanos() as u64).max(1), Ordering::Release);
        }
        self.shared.playing.store(true, Ordering::Release);
        if let Some(t) = &self.thread {
            t.thread().unpark();
        }
    }

    fn latency_us(&self) -> u64 {
        // The feed counts a whole period at its start. Only its elapsed frames have played.
        if self.path.is_some() || self.pace != 1.0 { return 0 }
        self.shared.heard.left_us(monotonic().as_micros() as u64)
    }

    fn holding(&self) -> bool {
        self.latency_us() > 0
    }

    fn takes_float(&mut self) -> bool {
        self.float
    }

    fn close(&mut self) {
        self.shared.closed.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            t.thread().unpark();
            if let Ok(Err(e)) = t.join() {
                let _ = writeln!(std::io::stderr(), "nori: the WAV file could not be written: {e}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nori_time::Instant;
    use crate::output::RingTrack;
    use nori_player::pcm::{Encoding, Format};
    use nori_player::pipeline::Track;

    #[test]
    fn pcm_sink_plays_a_short_tail_after_a_seek_before_the_first_pull() {
        let (send, received) = std::sync::mpsc::sync_channel(1);
        let format = OutputFormat { rate: 48_000, channels: 2, bits: 0 };
        let output = WavOutput::pcm(format, move |samples| {
            let _ = send.try_send((samples.len(), samples.first().copied()));
        });
        let mut track = RingTrack::new(Box::new(output));
        track.open(Format { rate: 48_000, channels: 2, encoding: Encoding::Pcm16 });
        track.write(&[0; PERIOD * 4], Encoding::Pcm16, PERIOD as f64 / 48.0);
        track.flush();
        track.write(&4096i16.to_le_bytes().repeat(480 * 2), Encoding::Pcm16, 10.0);
        track.ends(true);
        track.play();
        assert_eq!(received.recv_timeout(nori_testdir::STUCK).unwrap(), (480 * 2, Some(4096)));
    }

    #[test]
    fn pcm_sink_receives_stereo_from_a_mono_song() {
        let (send, received) = std::sync::mpsc::sync_channel(1);
        let format = OutputFormat { rate: 48_000, channels: 2, bits: 0 };
        let output = WavOutput::pcm(format, move |samples| {
            let _ = send.try_send((samples.len(), samples[PERIOD], samples[PERIOD + 1]));
        });
        let mut track = RingTrack::new(Box::new(output));
        track.open(Format { rate: 44_100, channels: 1, encoding: Encoding::Pcm16 });
        track.write(&4096i16.to_le_bytes().repeat(4410), Encoding::Pcm16, 100.0);
        track.play();
        let (samples, left, right) = received.recv_timeout(nori_testdir::STUCK).unwrap();
        assert_eq!(samples, PERIOD * 2);
        assert!(left.abs_diff(4096) <= 2 && right.abs_diff(4096) <= 2, "{left}, {right}");
    }

    /// Opened again for another format (a mono song after a stereo one), the output plays what is written
    /// to it.
    #[test]
    fn plays_again_once_opened_for_another_format() {
        // Unpaced: each period is pulled as soon as the last, so no real time passes between them.
        let mut t = RingTrack::new(Box::new(WavOutput::to(None, f64::INFINITY)));
        t.play();
        for channels in [2, 1] {
            t.open(Format { rate: 44_100, channels, encoding: Encoding::Pcm16 });
            t.write(&vec![0u8; 44_100 * channels * 2], Encoding::Pcm16, 1_000.0);
            // The pull that leaves half a second wakes this thread, the track's engine.
            t.wake_at(500_000);
            let until = Instant::now() + nori_testdir::STUCK;
            while t.filled_us() > 500_000 {
                assert!(Instant::now() < until, "{channels} channels: {} µs never played", t.filled_us());
                std::thread::park_timeout(until.saturating_duration_since(Instant::now()));
            }
        }
    }
}
