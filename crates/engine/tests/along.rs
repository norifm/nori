//! Another device showing this one's place. What the engine says ([`Event::Placed`], a seek's
//! [`Event::Position`], the pace) must let a follower running the place on find what the card plays,
//! through another speed, a mix's tempo and skipped silence. The place heard is read off the card: each
//! song's right channel is a sawtooth that says where in the song it is.

use nori_player::key::ItemKey;
use crate::common;

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use common::{Stepper, Virtual};
use nori_engine::{AudioOutput, Body, ByteSource, Config, Engine, Event, Feed, Library, Located, OpenError, OutputFormat, Settings, SharedQueue, Source};
use nori_player::automix::analysis::Analyzer;
use nori_player::automix::plan;
use nori_player::automix::eval::Rng;
use nori_player::engine::{Host, Plan};
use nori_player::pipeline::App;
use nori_player::playlist::Playlist;
use nori_player::sim;
use nori_player::transitions::WindowSong;
use nori_player::types::AutoMixSettings;
use parking_lot::Mutex;

const RATE: u32 = 44_100;
/// The sawtooth's period, ms, and its reach either side of zero.
const SAW_MS: i64 = 2_000;
const SAW: f64 = 20_000.0;
/// Frames the card pulls at a time; it plays each block from the pull on.
const BLOCK: usize = 128;

/// A song `secs` long: noise and tones on the left, the sawtooth on the right, both silent within `quiet` (ms).
fn song(secs: f64, seed: u64, quiet: Option<(i64, i64)>) -> Vec<i16> {
    // The tones turned as phasors, set exactly every `EXACT` frames so their rounding never adds up.
    const EXACT: usize = 4_096;
    let mut r = Rng(seed);
    let n = (secs * RATE as f64) as usize;
    let saw_frames = (SAW_MS * RATE as i64 / 1000) as usize;
    let turns = [220.0 * (1.0 + seed as f64 * 0.01), 1250.0].map(|hz| std::f64::consts::TAU * hz / RATE as f64);
    let steps = turns.map(f64::sin_cos);
    let mut out = Vec::with_capacity(n * 2);
    for start in (0..n).step_by(EXACT) {
        let mut tones = turns.map(|w| (w * start as f64).sin_cos());
        for i in start..(start + EXACT).min(n) {
            let tone = tones[0].0 * 0.2 + tones[1].0 * 0.1;
            for ((sin, cos), (step_sin, step_cos)) in tones.iter_mut().zip(steps) {
                (*sin, *cos) = (*sin * step_cos + *cos * step_sin, *cos * step_cos - *sin * step_sin);
            }
            let ms = i as i64 * 1000 / RATE as i64;
            if quiet.is_some_and(|(a, b)| (a..b).contains(&ms)) {
                out.extend([0, 0]);
                continue;
            }
            let phase = (i % saw_frames) as f64 / saw_frames as f64;
            out.push(((tone + 0.1 * r.signed()) * 32767.0) as i16);
            out.push((-SAW + 2.0 * SAW * phase) as i16);
        }
    }
    out
}

/// Songs as WAV files in a temporary directory, fetched from memory as from a server.
struct Songs(Vec<(String, PathBuf, i64)>, Arc<Net>);

struct Net {
    /// Each file's bytes, by its path.
    files: Vec<(String, Arc<Vec<u8>>)>,
    _dir: nori_testdir::TempDir,
}

impl ByteSource for Net {
    fn open(&self, url: &str, from: u64) -> Result<Body, OpenError> {
        let file = self.files.iter().find(|(u, _)| u == url).map(|(_, f)| f.clone()).ok_or("404")?;
        let len = file.len() as u64;
        Ok(Body { start: from, len: Some(len), reader: Box::new(Sent { file, at: from as usize }) })
    }
}

/// A body from memory.
struct Sent {
    file: Arc<Vec<u8>>,
    at: usize,
}

impl std::io::Read for Sent {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = buf.len().min(self.file.len().saturating_sub(self.at));
        buf[..n].copy_from_slice(&self.file[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

impl Songs {
    fn new(songs: &[(&str, &[i16])]) -> Songs {
        let dir = nori_testdir::TempDir::new("along");
        let mut bytes = Vec::new();
        let files = songs
            .iter()
            .map(|(id, s)| {
                let path = dir.join(format!("{id}.wav"));
                let wav = Arc::new(common::wav(RATE, s));
                std::fs::write(&path, &*wav).unwrap();
                bytes.push((path.to_string_lossy().into_owned(), wav));
                (id.to_string(), path, (s.len() / 2) as i64 * 1000 / RATE as i64)
            })
            .collect();
        Songs(files, Arc::new(Net { files: bytes, _dir: dir }))
    }
}

impl Library for Songs {
    fn locate(&mut self, id_key: &ItemKey) -> Result<Located, String> {
        let id = id_key.id.as_str();
        let (_, path, ms) = self.0.iter().find(|s| s.0 == id).cloned().ok_or("no such song")?;
        let bytes: Arc<dyn ByteSource> = self.1.clone();
        let source = Source::Url { url: path.to_string_lossy().into_owned(), bytes };
        Ok(Located { source, hint: Some("wav".into()), duration_ms: Some(ms), estimated: false, from_second: None })
    }

    fn about(&self, id_key: &ItemKey) -> WindowSong {
        let id = id_key.id.as_str();
        let ms = self.0.iter().find(|s| s.0 == id).map_or(0, |s| s.2);
        WindowSong { id: ItemKey::own(id), title: id.into(), duration_ms: ms, ..Default::default() }
    }
}

/// A beat-matched mix out of `a` at `at_ms` into `b`, its incoming side `tempo` fast for `secs` and ramped
/// back over `ramp_s`.
fn mix(at_ms: i64, secs: f64, tempo: f32, ramp_s: f64) -> Plan {
    let s = AutoMixSettings { max_transition_s: secs as f32, ..Default::default() };
    let mut t = plan::plan(None, None, 60_000, 60_000, &s);
    t.out_start_ms = at_ms;
    t.tempo_ratio = tempo as f64;
    t.tempo_ramp_ms = (ramp_s * 1000.0) as i64;
    // Varispeed: a stretch keeping the pitch smears the sawtooth.
    t.keep_pitch = false;
    Plan { incoming_id: ItemKey::own("b"), mixer: t, awaits_analysis: false }
}

/// The simulated app, planning a fixed mix out of `a` (or none).
struct Planned(sim::App, Option<Plan>);

impl Host for Planned {
    fn plan_for(&mut self, id_key: &ItemKey) -> Option<Plan> {
        let id = id_key.id.as_str();
        self.1.clone().filter(|_| id == "a")
    }
    fn wants_analysis(&mut self, id_key: &ItemKey) -> Option<u64> {
        let id = id_key.id.as_str();
        self.0.wants_analysis(&ItemKey::own(id))
    }
    fn analysed(&mut self, id_key: &ItemKey, a: Analyzer, channels: usize, frames: u64, rate: u32) {
        let id = id_key.id.as_str();
        self.0.analysed(&ItemKey::own(id), a, channels, frames, rate)
    }
    fn log(&mut self, message: &str) {
        self.0.log(message)
    }
    fn now_ms(&self) -> i64 {
        self.0.now_ms()
    }
}

impl App for Planned {
    fn clock(&mut self, now_ms: i64) {
        self.0.clock(now_ms)
    }
    fn auto_mix(&self) -> bool {
        false
    }
    fn window<S: nori_player::pipeline::Songs>(&mut self, songs: &S, ids: &[ItemKey], shuffling: bool) {
        self.0.window(songs, ids, shuffling)
    }
    fn transitions_off(&mut self, off: bool) {
        self.0.transitions_off(off)
    }
    fn gain(&mut self, list: &Playlist, index: usize) -> f32 {
        self.0.gain(list, index)
    }
}

/// The card's puller: what it played, and when each block began.
#[derive(Default)]
struct Pull {
    feed: Option<Feed>,
    playing: bool,
    due_ns: i64,
    heard: Vec<f32>,
    /// (ns heard from, the first frame of `heard` it pulled).
    pulls: Vec<(i64, usize)>,
    block: Vec<f32>,
    /// When each block was pulled, ns.
    pulled_at: Option<i64>,
}

/// How long the card takes to play a block, ns.
const BLOCK_NS: i64 = (BLOCK as f64 * 1e9 / RATE as f64) as i64;

impl common::Device for Pull {
    fn due_ns(&self) -> i64 {
        self.due_ns
    }

    fn tick(&mut self, now_ns: i64) -> bool {
        self.due_ns = now_ns + BLOCK_NS;
        let Some(feed) = self.feed.as_mut() else { return false };
        if !self.playing || (feed.available() < BLOCK && !feed.ending()) {
            return false;
        }
        let ch = feed.format().channels;
        self.block.resize(BLOCK * ch, 0.0);
        let waits = feed.engine_waits();
        let got = feed.pull(&mut self.block);
        self.pulled_at = Some(now_ns);
        self.pulls.push((now_ns, self.heard.len() / ch));
        self.heard.extend_from_slice(&self.block[..got * ch]);
        waits && !feed.engine_waits()
    }
}

/// The card, and the clock it plays on.
#[derive(Clone)]
struct Card(Arc<Mutex<Pull>>, Virtual);

impl AudioOutput for Card {
    fn open(&mut self, want: OutputFormat) -> Result<OutputFormat, String> {
        assert_eq!(want.rate, RATE);
        Ok(want)
    }
    fn start(&mut self, feed: Feed) -> Result<(), String> {
        self.0.lock().feed = Some(feed);
        Ok(())
    }
    fn pause(&mut self) {
        self.0.lock().playing = false;
    }
    fn resume(&mut self) {
        let mut p = self.0.lock();
        p.playing = true;
        // An unbuffered card has no queued callback latency at startup.
        p.due_ns = self.1.now_ns();
    }
    /// The block pulled plays from the pull on: what is left of it.
    fn latency_us(&self) -> u64 {
        let Some(at) = self.0.lock().pulled_at else { return 0 };
        ((at + BLOCK_NS - self.1.now_ns()).clamp(0, BLOCK_NS) / 1000) as u64
    }
    fn takes_float(&mut self) -> bool {
        true
    }
    fn close(&mut self) {
        self.0.lock().feed = None;
    }
}

impl Card {
    /// Where in its song the card was at `ns`, read off the sawtooth near `near_ms` (a line through the
    /// 20 ms before, as a stretch moves what is heard a little either way); None while it played nothing,
    /// silence, or the sawtooth's turn.
    fn place_at(&self, ns: i64, near_ms: f64) -> Option<f64> {
        const AROUND: usize = 441;
        let p = self.0.lock();
        let at = p.pulls.partition_point(|&(t, _)| t <= ns).checked_sub(1)?;
        let (t, first) = p.pulls[at];
        let frame = first + ((ns - t) as f64 * RATE as f64 / 1e9) as usize;
        let phases: Vec<(f64, f64)> = (frame.checked_sub(2 * AROUND)?..frame)
            .map(|f| p.heard.get(f * 2 + 1).map(|v| ((f as f64 - frame as f64), (*v as f64 * 32768.0 + SAW) / (2.0 * SAW) * SAW_MS as f64)))
            .collect::<Option<_>>()?;
        let (lo, hi) = phases.iter().fold((f64::MAX, f64::MIN), |(lo, hi), (_, v)| (lo.min(*v), hi.max(*v)));
        // Silence, or the sawtooth turning within the window.
        if hi - lo < 1.0 || hi - lo > 200.0 {
            return None;
        }
        let n = phases.len() as f64;
        let (mx, my) = (phases.iter().map(|p| p.0).sum::<f64>() / n, phases.iter().map(|p| p.1).sum::<f64>() / n);
        let slope = phases.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum::<f64>() / phases.iter().map(|p| (p.0 - mx).powi(2)).sum::<f64>();
        let phase = my - slope * mx;
        let turns = ((near_ms - phase) / SAW_MS as f64).round();
        Some(phase + turns * SAW_MS as f64)
    }
}

/// A place said: (ns, song, ms, pace, outgoing position).
type Said = (i64, usize, i64, f64, Option<(usize, f64, f64)>);

/// One engine on its own virtual clock, over a card, and what a follower of it knows: the place at each
/// event that says it, with the pace then.
struct Rig {
    engine: Arc<Engine>,
    time: Stepper<Pull>,
    card: Card,
    said: Arc<Mutex<Vec<Said>>>,
    events: Arc<Mutex<Vec<(i64, Event)>>>,
}

impl Rig {
    fn new(songs: &[(&str, &[i16])], plan: Option<Plan>, settings: Settings) -> Rig {
        let queue = SharedQueue::default();
        queue.0.lock().set(songs.iter().map(|s| s.0.to_string()).map(ItemKey::own).collect(), Some(0), false, 0);
        let clock = Virtual::default();
        let card = Card(Arc::default(), clock.clone());
        let mut app = sim::App::new();
        app.prefs = sim::prefs_off();
        let slot: Arc<OnceLock<Arc<Engine>>> = Arc::default();
        let said: Arc<Mutex<Vec<Said>>> = Arc::default();
        let events: Arc<Mutex<Vec<(i64, Event)>>> = Arc::default();
        let (e_slot, e_said, e_events, e_clock) = (slot.clone(), said.clone(), events.clone(), clock.clone());
        let config = Config { settings, ..Config::default() };
        let library = Songs::new(songs);
        let engine = Engine::start_on(library, Planned(app, plan), queue, Box::new(card.clone()), None, config, clock.clone(), move |e| {
            let ns = e_clock.now_ns();
            // As a host tells its remote: the status on the events that move the place.
            if matches!(e, Event::Placed { .. } | Event::Position { .. } | Event::Song { .. } | Event::State(_)
                        | Event::Mixing(_)
                ) {
                if let Some(s) = e_slot.get().map(|en| en.status()) {
                    if let Some(i) = s.index {
                        let mut said = e_said.lock();
                        let pace = if s.state == nori_engine::State::Playing { s.pace as f64 } else { 0.0 };
                        let ms = s.position_ms;
                        let mix_place = s.mix_from.map(|from| (from, s.mix_position_ms as f64, s.speed as f64));
                        said.push((ns, i, ms, pace, mix_place));
                    }
                }
            }
            e_events.lock().push((ns, e));
        });
        let engine = Arc::new(engine);
        let _ = slot.set(engine.clone());
        engine.queue_changed();
        Rig { engine, time: Stepper::new(clock, card.0.clone()), card, said, events }
    }

    fn now_ns(&self) -> i64 {
        self.time.clock.now_ns()
    }

    fn run(&self, ms: u64) {
        self.time.run(Duration::from_millis(ms));
    }

    /// Where a follower puts the place at `ns`: the last said run on at its pace.
    fn followed(&self, ns: i64) -> Option<(usize, f64)> {
        let said = self.said.lock();
        let &(t, i, ms, pace, _) = said.iter().rev().find(|s| s.0 <= ns)?;
        Some((i, ms as f64 + (ns - t) as f64 / 1e6 * pace))
    }

    fn placed(&self) -> usize {
        self.events.lock().iter().filter(|(_, e)| matches!(e, Event::Placed { .. })).count()
    }

    /// Runs `ms`, comparing every 50 ms what the follower shows with what the card plays: the gaps, ms.
    fn follow_for(&self, ms: u64) -> Gaps {
        let mut gaps = Gaps::default();
        for _ in 0..ms / 50 {
            self.run(50);
            let ns = self.now_ns();
            let Some((_, f)) = self.followed(ns) else { continue };
            if let Some(heard) = self.card.place_at(ns, f) {
                gaps.0.push(heard - f);
            }
        }
        gaps
    }
}

/// Gaps between two places, ms.
#[derive(Debug, Default)]
struct Gaps(Vec<f64>);

impl Gaps {
    fn worst(&self) -> f64 {
        self.0.iter().fold(0.0, |w, g| w.max(g.abs()))
    }

    fn mean(&self) -> f64 {
        self.0.iter().map(|g| g.abs()).sum::<f64>() / self.0.len().max(1) as f64
    }

    /// At least `n` readings, `mean_ms` apart on average and `worst_ms` at most.
    fn within(&self, n: usize, mean_ms: f64, worst_ms: f64) -> bool {
        self.0.len() >= n && self.mean() <= mean_ms && self.worst() <= worst_ms
    }
}

impl std::fmt::Display for Gaps {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{} readings, {:.1} ms apart on average, {:.1} ms at most", self.0.len(), self.mean(), self.worst())
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.engine.stop();
    }
}

#[test]
fn a_follower_keeps_up_with_another_speed() {
    let a = song(40.0, 1, None);
    let rig = Rig::new(&[("a", &a)], None, Settings { speed: 1.25, ..Settings::default() });
    rig.engine.play_at(0, 0);
    rig.run(2_000);
    let gaps = rig.follow_for(20_000);
    // A stretch moves what is heard by up to a pitch period either way.
    assert!(gaps.within(300, 4.0, 15.0), "{gaps}");
}

/// The place is said only once it is a tenth of a second out, as a mix's tempo glides back.
#[test]
fn a_follower_keeps_up_through_a_mix_tempo() {
    let (a, b) = (song(30.0, 1, None), song(40.0, 2, None));
    // Into b 8 % fast for 3 s, back over 8 s.
    let rig = Rig::new(&[("a", &a), ("b", &b)], Some(mix(20_000, 3.0, 1.08, 8.0)), Settings::default());
    rig.engine.play_at(0, 18_000);
    let into_b = || rig.followed(rig.now_ns()).is_some_and(|(i, ms)| i == 1 && ms > 3_200.0);
    for _ in 0..200 {
        if into_b() {
            break;
        }
        rig.run(50);
    }
    assert!(into_b(), "b heard after the mix");
    let before = rig.placed();
    let gaps = rig.follow_for(10_000);
    let placed = rig.placed() - before;
    assert!(placed <= 2, "{placed} words through the ramp");
    assert!(gaps.within(150, 60.0, 101.0), "through the tempo's ramp: {gaps}");
}

#[test]
fn a_skipped_silence_is_said_once() {
    let a = song(40.0, 1, Some((10_000, 13_000)));
    let rig = Rig::new(&[("a", &a)], None, Settings { skip_silence: true, ..Settings::default() });
    rig.engine.play_at(0, 5_000);
    rig.run(3_000);
    let before = rig.placed();
    let gaps = rig.follow_for(4_000);
    let past = rig.followed(rig.now_ns()).unwrap().1;
    assert!(past > 13_000.0, "the silence went by: at {past} ms");
    assert_eq!(rig.placed() - before, 1, "one word for the jump: {:?}", rig.events.lock().iter().filter(|e| matches!(e.1, Event::Placed { .. })).collect::<Vec<_>>());
    assert!(gaps.within(40, 3.0, 6.0), "{gaps}");
}
