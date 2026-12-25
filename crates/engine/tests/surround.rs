//! Songs with more channels than the device takes play at their own speed, folded to stereo: written as
//! they were, six channels filled a stereo ring three times over and a song lasted three times as long.

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;

use nori_engine::{AudioOutput, Body, ByteSource, Config, Engine, Event, Feed, Library, Located, OpenError, OutputFormat, SharedQueue, Source};
use nori_player::key::ItemKey;
use nori_player::sim;
use nori_player::transitions::WindowSong;
use parking_lot::Mutex;

use crate::common::card::Card;
use crate::common::{ffmpeg_cached, Stepper, Virtual};

const SECS: usize = 4;

/// Songs by id and file ending.
struct Files(HashMap<String, (Arc<Vec<u8>>, &'static str)>);

impl ByteSource for Files {
    fn open(&self, url: &str, from: u64) -> Result<Body, OpenError> {
        let file = self.0.get(url).ok_or("404")?.0.to_vec();
        let len = file.len() as u64;
        let mut reader = Cursor::new(file);
        reader.set_position(from);
        Ok(Body { start: from, len: Some(len), reader: Box::new(reader) })
    }
}

struct Songs(Arc<Files>);

impl Library for Songs {
    fn locate(&mut self, id: &ItemKey) -> Result<Located, String> {
        let hint = self.0 .0[&id.id].1;
        Ok(Located { source: Source::Url { url: id.id.clone(), bytes: self.0.clone() }, hint: Some(hint.into()), duration_ms: Some(SECS as i64 * 1000), estimated: false, from_second: None })
    }

    fn about(&self, id: &ItemKey) -> WindowSong {
        WindowSong { id: id.clone(), title: id.id.clone(), duration_ms: SECS as i64 * 1000, ..Default::default() }
    }
}

/// A device that takes these channels and this rate whatever it is asked for.
struct Fixed(Card, OutputFormat);

impl AudioOutput for Fixed {
    fn open(&mut self, want: OutputFormat) -> Result<OutputFormat, String> {
        self.0.open(want)?;
        *self.0.opened.lock().last_mut().unwrap() = self.1;
        Ok(self.1)
    }
    fn start(&mut self, feed: Feed) -> Result<(), String> {
        self.0.start(feed)
    }
    fn pause(&mut self) {
        self.0.pause()
    }
    fn resume(&mut self) {
        self.0.resume()
    }
    fn latency_us(&self) -> u64 {
        self.0.latency_us()
    }
    fn takes_float(&mut self) -> bool {
        true
    }
    fn close(&mut self) {
        self.0.close()
    }
}

/// `SECS` of 48 kHz with a tone of its own in each channel, 16-bit WAV, `hz` in the wave order.
fn wav(hz: &[f64]) -> Vec<u8> {
    let (rate, ch) = (48_000u32, hz.len());
    let mut data = Vec::new();
    for i in 0..rate as usize * SECS {
        for h in hz {
            let v = (i as f64 * h * std::f64::consts::TAU / rate as f64).sin() * 8000.0;
            data.extend((v as i16).to_le_bytes());
        }
    }
    let mut w = Vec::from(*b"RIFF");
    w.extend((36 + data.len() as u32).to_le_bytes());
    w.extend(b"WAVEfmt ");
    w.extend(16u32.to_le_bytes());
    w.extend(1u16.to_le_bytes());
    w.extend((ch as u16).to_le_bytes());
    w.extend(rate.to_le_bytes());
    w.extend((rate * ch as u32 * 2).to_le_bytes());
    w.extend((ch as u16 * 2).to_le_bytes());
    w.extend(16u16.to_le_bytes());
    w.extend(b"data");
    w.extend((data.len() as u32).to_le_bytes());
    w.extend(data);
    w
}

/// What a device of `device` heard of `file`, a channel each, with the seconds it played for.
fn played(file: Vec<u8>, ending: &'static str, device: OutputFormat) -> (f64, Vec<Vec<f32>>) {
    let clock = Virtual::default();
    let queue = SharedQueue::default();
    queue.0.lock().set(vec![ItemKey::own("s")], Some(0), false, 0);
    let card = Card::new();
    let events = Arc::new(Mutex::new(Vec::new()));
    let seen = events.clone();
    let mut app = sim::App::new();
    app.prefs = sim::prefs_off();
    let files = Files(HashMap::from([("s".to_string(), (Arc::new(file), ending))]));
    let engine = Engine::start_on(Songs(Arc::new(files)), app, queue, Box::new(Fixed(card.clone(), device)), None, Config::default(), clock.clone(), move |e| seen.lock().push(e));
    let time = Stepper::new(clock, card.pull.clone());
    engine.queue_changed();
    engine.play_at(0, 0);
    let ended = || events.lock().iter().any(|e| matches!(e, Event::State(nori_engine::State::Ended)));
    assert!(time.until(Duration::from_secs(SECS as u64 * 6), ended), "plays to its end: {:?}", events.lock());
    engine.stop();
    let secs = card.secs();
    let heard = card.heard.lock();
    let channels = (0..device.channels).map(|c| heard.iter().skip(c).step_by(device.channels).copied().collect()).collect();
    (secs, channels)
}

/// How loud `hz` is in `x` at `rate`, as the tone's peak.
fn level(x: &[f32], hz: f64, rate: u32) -> f64 {
    // A second from the middle: whole periods of every tone here.
    let x = &x[x.len() / 2 - rate as usize / 2..][..rate as usize];
    let (s, c) = x.iter().enumerate().fold((0.0, 0.0), |(s, c), (i, &v)| {
        let a = i as f64 * hz * std::f64::consts::TAU / rate as f64;
        (s + v as f64 * a.sin(), c + v as f64 * a.cos())
    });
    s.hypot(c) * 2.0 / rate as f64
}

/// Front left and right, center, LFE, back left and right.
const TONES: [f64; 6] = [300.0, 400.0, 500.0, 60.0, 700.0, 800.0];

/// `heard` is `TONES` folded to stereo: each side its own front and back, both the center, neither the LFE.
fn folded(heard: &[Vec<f32>], rate: u32, what: &str) {
    let full = 8000.0 / 32768.0;
    let (front, other) = (1.0 / (1.0 + 2.0 * 0.5f64.sqrt()), 0.5f64.sqrt() / (1.0 + 2.0 * 0.5f64.sqrt()));
    for (side, want) in [[front, 0.0, other, 0.0, other, 0.0], [0.0, front, other, 0.0, 0.0, other]].iter().enumerate() {
        for (hz, want) in TONES.iter().zip(want) {
            let got = level(&heard[side], *hz, rate) / full;
            assert!((got - want).abs() < 0.03, "{what}, side {side}, {hz} Hz: {got:.3}, not {want:.3}");
        }
    }
}

#[test]
fn a_surround_song_plays_at_its_speed_in_stereo() {
    for rate in [48_000, 44_100] {
        let (secs, heard) = played(wav(&TONES), "wav", OutputFormat { rate, channels: 2, bits: 0 });
        assert!((secs - SECS as f64).abs() < 0.1, "{rate} Hz: {SECS} seconds took {secs:.2}");
        folded(&heard, rate, "wav");
    }
}

/// The channels come in the same order whatever the song is packed in.
#[test]
fn every_format_folds_alike() {
    let source = wav(&TONES);
    for (ending, codec) in [("flac", "flac"), ("m4a", "alac")] {
        let Some(file) = ffmpeg_cached(ending, &["-i"], Some(&source), &["-channel_layout", "5.1", "-c:a", codec]) else { continue };
        let (secs, heard) = played(file, ending, OutputFormat { rate: 48_000, channels: 2, bits: 0 });
        assert!((secs - SECS as f64).abs() < 0.1, "{codec}: {SECS} seconds took {secs:.2}");
        folded(&heard, 48_000, codec);
    }
}

/// A device that takes a song's channels gets them as they are; one of more channels, or of the same at
/// another rate, gets stereo on its first two.
#[test]
fn a_surround_device_keeps_the_channels_it_can() {
    let (secs, heard) = played(wav(&TONES), "wav", OutputFormat { rate: 48_000, channels: 6, bits: 0 });
    assert!((secs - SECS as f64).abs() < 0.1, "as it is: {secs:.2}");
    for (c, hz) in TONES.iter().enumerate() {
        assert!((level(&heard[c], *hz, 48_000) - 8000.0 / 32768.0).abs() < 0.01, "channel {c} is its own");
    }
    for (rate, channels) in [(44_100, 6), (48_000, 8)] {
        let (secs, heard) = played(wav(&TONES), "wav", OutputFormat { rate, channels, bits: 0 });
        assert!((secs - SECS as f64).abs() < 0.1, "{rate} Hz x{channels}: {SECS} seconds took {secs:.2}");
        folded(&heard, rate, "spread");
        assert!(heard[2..].iter().flatten().all(|&v| v == 0.0), "the others are silent");
    }
    let (secs, heard) = played(wav(&TONES[..2]), "wav", OutputFormat { rate: 48_000, channels: 6, bits: 0 });
    assert!((secs - SECS as f64).abs() < 0.1, "stereo on six channels: {secs:.2}");
    assert!((level(&heard[1], TONES[1], 48_000) - 8000.0 / 32768.0).abs() < 0.01 && heard[2..].iter().flatten().all(|&v| v == 0.0));
}
