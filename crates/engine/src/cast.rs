//! An output into a plugin's cast ([`nori_plugins::Sink`]): the engine's final audio, pumped in real
//! time, a little ahead, on a thread of its own while it plays. The device far away buffers what is
//! ahead; a socket that fails ends the cast's output as a dead card would. A sink can ask for a longer
//! lead ([`nori_plugins::Lead`]): a renderer that plays only once it holds seconds (Android's player
//! waits for 2 MiB) gets them at once as it starts the stream, as fast as the engine makes them,
//! instead of in real time while it stays silent; the pump then waits while it plays them down to the
//! lead it keeps, so a change is heard that much later and no more. A deep sink takes it in bursts
//! instead ([`deep`]).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

use nori_plugins::Sink;
use nori_time::{Duration, Instant};

use crate::offload::OffloadOutput;
use crate::output::{AudioOutput, Feed, OutputFormat};

mod deep;

pub use deep::{CastOffload, DeepOutput, NowUs, Pump, Pumped, Shown, Shows};

/// The outputs a cast into `sink` plays through: its audio output, and for a deep sink the offload
/// output that sends songs' own packets ([`crate::Engine::set_card`]). `shows`: what its device shows
/// of each song, if it shows any.
pub fn card(sink: Arc<Sink>, shows: Option<Arc<dyn Shows>>) -> (Box<dyn AudioOutput>, Option<Box<dyn OffloadOutput>>) {
    match sink.connection().cloned() {
        Some(d) => {
            let now: NowUs = Arc::new(|| nori_time::monotonic().as_micros() as i64);
            let (out, off) = DeepOutput::new(d, sink.rate, sink.channels, shows, now);
            (Box::new(out), Some(Box::new(off)))
        }
        None => (Box::new(CastOutput::new(sink)), None),
    }
}

/// Frames per pull.
const PERIOD: usize = 1024;
/// How far ahead of real time the pump runs: what the device buffers against the network's jitter.
const LEAD: Duration = Duration::from_millis(500);
/// Running further ahead (a sink's lead) with no music made yet, the pump waits this long for the engine
/// rather than send silence the device would hold.
const MADE_WAIT: Duration = Duration::from_millis(10);

#[derive(Default)]
struct Shared {
    playing: AtomicBool,
    closed: AtomicBool,
    gone: AtomicBool,
    /// Silence sent after the last music to keep a short stream playable.
    padding_us: AtomicU64,
}

pub struct CastOutput {
    sink: Arc<Sink>,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl CastOutput {
    pub fn new(sink: Arc<Sink>) -> CastOutput {
        CastOutput { sink, shared: Arc::default(), thread: None }
    }
}

fn pump(mut feed: Feed, sink: Arc<Sink>, shared: Arc<Shared>) {
    let f = feed.format();
    let mut block = vec![0i16; PERIOD * f.channels];
    let period = Duration::from_secs_f64(PERIOD as f64 / f.rate as f64);
    let ms = |ms: u32| LEAD.max(Duration::from_millis(ms as u64));
    let (start, kept) = sink.lead.map_or((LEAD, LEAD), |l| (ms(l.start_ms).max(ms(l.ms)), ms(l.ms)));
    // What the pump runs ahead by now: the start's, until it is sent.
    if sink.lead.is_some() {
        sink.set_pump(Some(std::thread::current()));
        // Start the clock only when there is a receiver to hear the first frame.
        while !shared.closed.load(Ordering::Acquire) && sink.waiting_for_listener() {
            std::thread::park();
        }
    }
    let ahead = Duration::from_micros(sink.ahead_us());
    let mut lead = if ahead.is_zero() { start } else { kept };
    let mut due = Instant::now() + ahead;
    let mut padding = Duration::ZERO;
    while !shared.closed.load(Ordering::Acquire) {
        if !shared.playing.load(Ordering::Acquire) {
            // A device with a lead is paused holding what it was sent (or, reopening the stream, is sent
            // it again): resumed, the pump carries on as far ahead. Otherwise it played that out.
            let held = if sink.lead.is_some() { due.saturating_duration_since(Instant::now()) } else { Duration::ZERO };
            sink.paused_with(held);
            std::thread::park();
            due = Instant::now() + held;
            sink.playing_until(due);
            continue;
        }
        if sink.take_started() {
            lead = start;
        }
        let now = Instant::now();
        if due > now + lead {
            if lead > kept {
                // The start is sent: the device plays it down to the lead kept, and is sent no more meanwhile.
                lead = kept;
                continue;
            }
            // Pause, close and a new listener all interrupt the drain. Recheck state before pulling.
            std::thread::park_timeout(due - now - lead);
            continue;
        } else if due > now + LEAD && feed.available() < PERIOD && !feed.ending() {
            // Filling the device's lead: only music, never an underrun's silence it would hold. The
            // pull that crossed the ring's low mark woke the engine.
            std::thread::park_timeout(MADE_WAIT);
            continue;
        }
        due += period;
        // An underrun is sent as the silence it is: the device's stream never stops.
        let music = feed.pull_i16(&mut block);
        if sink.lead.is_some() {
            if music > 0 {
                padding = Duration::ZERO;
            }
            padding += Duration::from_secs_f64((PERIOD - music) as f64 / f.rate as f64);
            sink.playing_until(due);
            shared.padding_us.store(padding.as_micros() as u64, Ordering::Release);
        }
        if !sink.write(&block) {
            shared.gone.store(true, Ordering::Release);
            feed.wake_engine();
            break;
        }
    }
    if sink.lead.is_some() {
        sink.set_pump(None);
    }
}

impl AudioOutput for CastOutput {
    fn open(&mut self, want: OutputFormat) -> Result<OutputFormat, String> {
        let (rate, channels) = (self.sink.rate.unwrap_or(want.rate), self.sink.channels.unwrap_or(want.channels.min(8) as u8));
        self.sink.open(rate, channels);
        Ok(OutputFormat { rate, channels: channels as usize, bits: 0 })
    }

    fn start(&mut self, feed: Feed) -> Result<(), String> {
        let (sink, shared) = (self.sink.clone(), self.shared.clone());
        shared.closed.store(false, Ordering::Release);
        let t = std::thread::Builder::new().name("nori-cast".into()).spawn(move || pump(feed, sink, shared)).map_err(|e| e.to_string())?;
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
        self.shared.playing.store(true, Ordering::Release);
        if let Some(t) = &self.thread {
            t.thread().unpark();
        }
    }

    /// A renderer with a lead is sent seconds at once.
    fn ahead_us(&self) -> i64 {
        nori_player::burst::BUFFER_US
    }

    /// The device's own delay, and what the pump sent ahead of it.
    fn latency_us(&self) -> u64 {
        let sent = match self.sink.lead {
            Some(_) => self.sink.ahead_us(),
            None => LEAD.as_micros() as u64,
        };
        (self.sink.latency_us() + sent).saturating_sub(self.shared.padding_us.load(Ordering::Acquire))
    }

    // Audio already sent cannot be replaced by an equalizer change.
    fn mixed_us(&self) -> u64 {
        if self.sink.lead.is_some() { self.latency_us() } else { 0 }
    }

    // The engine pauses the renderer at queue end. Wait for the last music, excluding padding.
    fn holding(&self) -> bool {
        self.sink.lead.is_some() && self.latency_us() > 0
    }

    fn takes_formats(&self) -> bool {
        self.sink.lead.is_some() && self.sink.rate.is_some() && self.sink.channels.is_some()
    }

    fn failed(&mut self) -> Option<String> {
        self.shared.gone.load(Ordering::Acquire).then(|| "the cast's device is gone".to_string())
    }

    fn close(&mut self) {
        self.shared.closed.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            t.thread().unpark();
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::output::RingTrack;
    use nori_player::pcm::{Encoding, Format};
    use nori_player::pipeline::Track;
    use std::io::Read;

    /// `seconds` of music made and played to a renderer with a lead of `start_ms`, then `ms`: its track, the
    /// sink, the renderer's end and when play was pressed. The pump keeps real time, so a test compares what
    /// was sent with the time since then, which holds however long the machine leaves a thread waiting.
    fn cast(start_ms: u32, ms: u32, seconds: usize) -> (RingTrack, Arc<Sink>, std::net::TcpStream, Instant) {
        let (mut sink, device) = nori_plugins::testing::socket_sink();
        device.set_read_timeout(Some(nori_testdir::STUCK)).unwrap();
        sink.lead = Some(nori_plugins::Lead { start_ms, ms });
        let sink = Arc::new(sink);
        let mut track = RingTrack::new(Box::new(CastOutput::new(sink.clone())));
        track.open(Format { rate: 44_100, channels: 2, encoding: Encoding::Pcm16 });
        let second: Vec<u8> = (0..88_200).flat_map(|_| 1000i16.to_le_bytes()).collect();
        for _ in 0..seconds {
            track.write(&second, Encoding::Pcm16, 1000.0);
        }
        let start = Instant::now();
        track.play();
        (track, sink, device, start)
    }

    /// The next `sound` the renderer is sent, in whole periods.
    fn sent(device: &mut std::net::TcpStream, sound: Duration) -> Vec<u8> {
        let mut got = vec![0u8; (sound.as_secs_f64() * 44_100.0) as usize / PERIOD * PERIOD * 4];
        device.read_exact(&mut got).unwrap();
        got
    }

    /// A sink with a lead (a renderer that plays only once it holds seconds) is sent the music the engine
    /// made at once, and no silence in place of what it has not made yet: the device would hold it.
    #[test]
    fn a_sinks_lead_is_sent_at_once_and_only_music() {
        let (track, sink, mut device, start) = cast(10_000, 10_000, 8);
        let got = sent(&mut device, Duration::from_secs(8));
        assert!(start.elapsed() < Duration::from_secs(7), "8 s sent in {:?}, as in real time", start.elapsed());
        assert!(got.chunks(2).all(|s| i16::from_le_bytes([s[0], s[1]]) != 0), "music, no silence");
        // Under the lead, with no more music: nothing until it is due.
        device.set_read_timeout(Some(Duration::from_millis(500))).unwrap();
        if device.read(&mut [0u8; 4096]).is_ok() {
            assert!(start.elapsed() > Duration::from_secs(7), "sent in place of music not made, {:?} in", start.elapsed());
        }
        // The last of it is heard 8 s after the first.
        let ahead = Duration::from_micros(sink.ahead_us()) + start.elapsed();
        assert!(ahead > Duration::from_millis(7_900), "sent {ahead:?} of sound");
        let heard = Duration::from_micros(track.latency_us() as u64) + start.elapsed();
        assert!(heard > Duration::from_millis(7_900), "heard as far ahead: {heard:?}");
    }

    /// After the start's lead, the pump sends nothing while the device plays it down to the lead kept,
    /// then carries on in real time: a change is heard that much later.
    #[test]
    fn after_the_start_the_device_plays_down_to_the_lead_kept() {
        let (_track, sink, mut device, start) = cast(3_000, 500, 9);
        device.set_read_timeout(Some(Duration::from_millis(10))).unwrap();
        // Seen while there is music left to send, however slowly it is: past its end the pump has none to
        // run ahead with.
        let mut until = |what: &str, ready: fn(Duration) -> bool| loop {
            let (since, ahead) = (start.elapsed(), Duration::from_micros(sink.ahead_us()));
            if ready(ahead) {
                break;
            }
            assert!(since + ahead < Duration::from_millis(8_500), "never {what}: {ahead:?} ahead, {since:?} in");
            let _ = device.read(&mut [0; 4096]);
        };
        until("sent the start's lead", |ahead| ahead > Duration::from_secs(1));
        until("played down to the lead kept", |ahead| ahead < Duration::from_millis(600));
        // Then on, as far ahead.
        device.set_read_timeout(Some(nori_testdir::STUCK)).unwrap();
        sent(&mut device, Duration::from_millis(500));
        device.set_read_timeout(Some(Duration::from_millis(10))).unwrap();
        loop {
            let ahead = sink.ahead_us();
            assert!(ahead < 600_000, "{ahead} µs ahead, past the lead kept");
            if ahead > 400_000 {
                break;
            }
            assert!(start.elapsed() < nori_testdir::STUCK, "never as far ahead as the lead kept: {ahead} µs");
            let _ = device.read(&mut [0; 4096]);
        }
    }

    #[test]
    fn closing_during_the_start_burst_does_not_wait_for_it_to_play_out() {
        let (mut track, _sink, mut device, start) = cast(10_000, 500, 10);
        track.ends(true);
        sent(&mut device, Duration::from_secs(10));
        assert!(!track.is_empty(), "the renderer still holds the end of the song");
        drop(track);
        assert!(start.elapsed() < Duration::from_secs(9), "closed {:?} into 10 s", start.elapsed());
    }
}
