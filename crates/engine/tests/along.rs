//! Another device following this one's place. First what the engine says ([`Event::Placed`], a seek's
//! [`Event::Position`], the pace) must let a follower running the place on find what the card plays,
//! through another speed, a mix's tempo and skipped silence. Then jam guests listening along
//! ([`Engine::follow`]): each guest's card must play what the host's plays at the same moment, through
//! skewed clocks, late words, another speed, skipped silence, transitions, seeks, pauses and stalls.
//! The place heard is read off the card: each song's right channel is a sawtooth that says where in
//! the song it is.

use nori_player::key::ItemKey;
use crate::common;

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use common::{Stepper, Virtual};
use nori_engine::{AudioOutput, Body, ByteSource, Config, Engine, Event, Feed, Followed, Lead, Library, Located, OpenError, OutputFormat, Settings, SharedQueue, Source};
use nori_player::automix::analysis::Analyzer;
use nori_player::automix::plan;
use nori_player::types::OutLoop;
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

/// Songs as WAV files in a temporary directory, fetched from memory as from a server that holds back its
/// answers until [`Net::stalled_until`] on the rig's clock, or downloaded ([`Net::downloaded`]).
struct Songs(Vec<(String, PathBuf, i64)>, Arc<Net>);

struct Net {
    clock: Virtual,
    stalled_until: AtomicI64,
    /// No request gets through until then on the rig's clock.
    lost_until: AtomicI64,
    /// The songs are read from disk.
    downloaded: AtomicBool,
    /// Each file's bytes, by its path.
    files: Vec<(String, Arc<Vec<u8>>)>,
    /// Each read of a body waits its turn: a busy machine's fetching.
    turns: Mutex<Option<Arc<Turns>>>,
    dir: nori_testdir::TempDir,
}

impl ByteSource for Net {
    fn open(&self, url: &str, from: u64) -> Result<Body, OpenError> {
        let until = self.stalled_until.load(Ordering::Relaxed);
        if self.clock.now_ns() < until {
            self.clock.wait_until(until);
        }
        if self.clock.now_ns() < self.lost_until.load(Ordering::Relaxed) {
            return Err(OpenError::Failed("the network is unreachable".into()));
        }
        let file = self.files.iter().find(|(u, _)| u == url).map(|(_, f)| f.clone()).ok_or("404")?;
        let len = file.len() as u64;
        Ok(Body { start: from, len: Some(len), reader: Box::new(Sent { file, at: from as usize, turns: self.turns.lock().clone() }) })
    }
}

/// A body from memory, each read waiting its turn if `turns`.
struct Sent {
    file: Arc<Vec<u8>>,
    at: usize,
    turns: Option<Arc<Turns>>,
}

impl std::io::Read for Sent {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if let Some(t) = &self.turns {
            t.wait();
        }
        let n = buf.len().min(self.file.len().saturating_sub(self.at));
        buf[..n].copy_from_slice(&self.file[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

/// Reads let through one at a time by another thread ([`Turns::serve`]), each once its reader waits: a
/// thread of a loaded machine, which the test's clock must not see.
#[derive(Default)]
struct Turns {
    /// Reads asked for and let through, and whether the server stopped.
    s: Mutex<(u64, u64, bool)>,
    cv: parking_lot::Condvar,
}

impl Turns {
    fn wait(&self) {
        let mut s = self.s.lock();
        s.0 += 1;
        let me = s.0;
        self.cv.notify_all();
        while s.1 < me && !s.2 {
            self.cv.wait(&mut s);
        }
    }

    /// Lets each read through once it waits, until [`Turns::stop`].
    fn serve(&self) {
        let mut s = self.s.lock();
        loop {
            while s.1 == s.0 && !s.2 {
                self.cv.wait(&mut s);
            }
            if s.2 {
                return;
            }
            s.1 += 1;
            self.cv.notify_all();
        }
    }

    fn stop(&self) {
        self.s.lock().2 = true;
        self.cv.notify_all();
    }
}

impl Songs {
    fn new(songs: &[(&str, &[i16])], clock: Virtual) -> Songs {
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
        Songs(files, Arc::new(Net { clock, stalled_until: AtomicI64::new(0), lost_until: AtomicI64::new(0), downloaded: AtomicBool::new(false), files: bytes, turns: Mutex::new(None), dir }))
    }
}

impl Library for Songs {
    fn locate(&mut self, id_key: &ItemKey) -> Result<Located, String> {
        let id = id_key.id.as_str();
        let (_, path, ms) = self.0.iter().find(|s| s.0 == id).cloned().ok_or("no such song")?;
        let bytes: Arc<dyn ByteSource> = self.1.clone();
        let source = if self.1.downloaded.load(Ordering::Relaxed) { Source::File(vec![path]) } else { Source::Url { url: path.to_string_lossy().into_owned(), bytes } };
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
    Plan { incoming_id: ItemKey::own("b"), mixer: t, awaits_analysis: false, parted: None }
}

/// The simulated app, planning a fixed mix out of `a` (or none), keeping the engine's log lines, whether a
/// device plays in step with it, and where others hear the music about to start ([`App::runs_on`]).
struct Planned(sim::App, Option<Plan>, Arc<Mutex<Vec<String>>>, Arc<AtomicBool>, Arc<Mutex<Option<(i64, i64)>>>, Virtual);

impl Host for Planned {
    fn plan_for(&mut self, id_key: &ItemKey, _seq: u64) -> Option<Plan> {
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
        self.2.lock().push(message.to_string());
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
    fn window<S: nori_player::pipeline::Songs>(&mut self, songs: &S, ids: &[ItemKey], seqs: &[u64], shuffling: bool) {
        self.0.window(songs, ids, seqs, shuffling)
    }
    fn transitions_off(&mut self, off: bool) {
        self.0.transitions_off(off)
    }
    fn listened_along(&self) -> bool {
        self.3.load(Ordering::Relaxed)
    }
    fn runs_on(&mut self, ms: i64) -> Option<i64> {
        let (from, at_ns) = self.4.lock().take()?;
        (from == ms).then_some((self.5.now_ns() - at_ns) / 1000)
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
    /// The output's own delay: a block is heard this long after it is pulled, ns.
    delay_ns: i64,
    /// Delay the device predicts before the first resume, when available.
    start_latency_us: u64,
    /// A browser schedules the first sample this far ahead.
    start_lead_us: i64,
    /// For this long after each resume the card says it holds only what it pulled, not its delay (an
    /// Android track before its first timestamp), ns.
    unsure_ns: i64,
    /// Until then the card reads its own clock 17 ms wrong, and says that it can't keep time.
    guesses_until_ns: i64,
    resumed_ns: i64,
    resumes: usize,
    /// When each block was pulled, ns.
    pulled_at: Option<i64>,
    /// How much faster than the clock the card plays (its own crystal), parts per million.
    ppm: f64,
    /// Every this many seconds the card misreads its delay by `spike_ns` for a second (an emulator's
    /// AudioTrack latency estimate jumping); 0: never.
    spike_every_s: i64,
    spike_ns: i64,
    /// How much the card holds ahead of what it plays, ns ([`Pull::fill`]); 0: it takes each block as
    /// it plays it.
    holds_ns: i64,
    /// When what it holds is all played, ns.
    queued_until_ns: i64,
    paused_ns: i64,
}

impl Pull {
    /// How long the card takes to play a block, ns.
    fn block_ns(&self) -> i64 {
        (BLOCK as f64 * 1e9 / RATE as f64 / (1.0 + self.ppm / 1e6)) as i64
    }
}

impl common::Device for Pull {
    fn due_ns(&self) -> i64 {
        self.due_ns
    }

    fn tick(&mut self, now_ns: i64) -> bool {
        self.due_ns = now_ns + self.block_ns();
        if self.holds_ns > 0 {
            return self.fill(now_ns);
        }
        let Some(feed) = self.feed.as_mut() else { return false };
        if !self.playing || (feed.available() < BLOCK && !feed.ending()) {
            return false;
        }
        let ch = feed.format().channels;
        self.block.resize(BLOCK * ch, 0.0);
        let waits = feed.engine_waits();
        let got = feed.pull(&mut self.block);
        self.pulled_at = Some(now_ns);
        self.pulls.push((now_ns + self.delay_ns, self.heard.len() / ch));
        self.heard.extend_from_slice(&self.block[..got * ch]);
        waits && !feed.engine_waits()
    }
}

impl Pull {
    /// A card that holds `holds_ns` (a phone's deep track): pulls until it holds that much, plays it on in
    /// order, and drops what it holds unplayed at a flush, giving it back.
    fn fill(&mut self, now_ns: i64) -> bool {
        let block_ns = self.block_ns();
        let Some(feed) = self.feed.as_mut() else { return false };
        if !self.playing {
            return false;
        }
        let ch = feed.format().channels;
        self.block.resize(BLOCK * ch, 0.0);
        let waits = feed.engine_waits();
        while self.queued_until_ns.max(now_ns) - now_ns < self.holds_ns && (feed.available() >= BLOCK || feed.ending() && feed.available() > 0) {
            let got = feed.pull(&mut self.block);
            if feed.flushed() {
                let kept = self.pulls.partition_point(|&(t, _)| t <= now_ns + self.delay_ns);
                let frame = self.pulls.get(kept).map_or(self.heard.len() / ch, |p| p.1);
                let dropped = self.heard.len() / ch - frame;
                self.pulls.truncate(kept);
                self.heard.truncate(frame * ch);
                feed.rewind((dropped + got) as u64);
                self.queued_until_ns = now_ns;
                continue;
            }
            // A fade reached silence. The feed holds its remaining frames
            // until the engine resumes it or flushes for a new start.
            if got == 0 {
                break;
            }
            let from = self.queued_until_ns.max(now_ns);
            self.pulls.push((from + self.delay_ns, self.heard.len() / ch));
            self.heard.extend_from_slice(&self.block[..got * ch]);
            self.queued_until_ns = from + block_ns * got as i64 / BLOCK as i64;
            self.pulled_at = Some(now_ns);
        }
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
        let mut p = self.0.lock();
        p.playing = false;
        p.paused_ns = self.1.now_ns();
    }
    fn resume(&mut self) {
        let mut p = self.0.lock();
        let now = self.1.now_ns();
        // What a deep card holds plays on from where it paused.
        if p.holds_ns > 0 && p.queued_until_ns > p.paused_ns {
            let (paused, by) = (p.paused_ns + p.delay_ns, now - p.paused_ns);
            p.pulls.iter_mut().filter(|(t, _)| *t > paused).for_each(|(t, _)| *t += by);
            p.queued_until_ns += by;
        }
        p.playing = true;
        p.resumed_ns = now;
        // An unbuffered card has no queued callback latency at startup.
        if p.holds_ns == 0 {
            p.due_ns = now;
        }
        p.resumes += 1;
    }
    /// The block pulled plays from the pull on, after the output's delay: what is left of it.
    fn latency_us(&self) -> u64 {
        let p = self.0.lock();
        let Some(at) = p.pulled_at else { return 0 };
        let now = self.1.now_ns();
        let delay = if now < p.resumed_ns + p.unsure_ns { 0 } else { p.delay_ns };
        let delay = if now < p.guesses_until_ns { delay + 17_000_000 } else { delay };
        let spike = if p.spike_every_s > 0 && now / 1_000_000_000 % p.spike_every_s == 0 { p.spike_ns } else { 0 };
        if p.holds_ns > 0 {
            // As a phone's track says it: the frames it holds, at their nominal rate.
            let until = if p.playing { p.queued_until_ns } else { p.queued_until_ns + now - p.paused_ns };
            let held = ((until - now).max(0) as f64 * (1.0 + p.ppm / 1e6)) as i64;
            return (held + delay + spike) as u64 / 1000;
        }
        let block = p.block_ns();
        ((at + block + delay - now).clamp(0, block + delay) / 1000) as u64 + (spike / 1000) as u64
    }
    fn start_latency_us(&self) -> u64 {
        self.0.lock().start_latency_us
    }
    fn start_lead_us(&self) -> i64 {
        self.0.lock().start_lead_us
    }
    fn keeps_time(&self) -> bool {
        self.1.now_ns() >= self.0.lock().guesses_until_ns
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
        let frame = first + ((ns - t) as f64 * RATE as f64 * (1.0 + p.ppm / 1e6) / 1e9) as usize;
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

impl Card {
    /// The `n` frames of the left channel the card played up to `ns`; None before it played that much.
    fn left_before(&self, ns: i64, n: usize) -> Option<Vec<f32>> {
        let p = self.0.lock();
        let at = p.pulls.partition_point(|&(t, _)| t <= ns).checked_sub(1)?;
        let (t, first) = p.pulls[at];
        let end = first + ((ns - t) as f64 * RATE as f64 * (1.0 + p.ppm / 1e6) / 1e9) as usize;
        (end.checked_sub(n)?..end).map(|f| p.heard.get(f * 2).copied()).collect()
    }
}

/// How far the guest's card played behind the host's 20 ms before `ns` (ahead when below zero), ms, read
/// off what both play whatever it is (through a mix too): the lag of the guest's 30 ms that matches the
/// host's best, within 20 ms either way. None while either is silent or they do not match.
fn matching_audio(host: &Card, guest: &Card, ns: i64) -> Option<(f64, f64)> {
    const WINDOW: usize = 1_323;
    const REACH: i64 = 882;
    let ns = ns - REACH * 1_000_000_000 / RATE as i64;
    let h: Vec<f64> = host.left_before(ns, WINDOW)?.iter().map(|&v| v as f64).collect();
    let hp = h.iter().map(|x| x * x).sum::<f64>();
    if hp < 1e-3 {
        return None;
    }
    let all: Vec<f64> = guest.left_before(ns + REACH * 1_000_000_000 / RATE as i64, WINDOW + 2 * REACH as usize)?.iter().map(|&v| v as f64).collect();
    // For unit vectors the squared distance is 2 - 2 * correlation.
    // Replacing each block by its mean can only shrink that distance.
    // Reject a lag if even the means are too far apart to beat the best
    // match or pass the threshold. Score the survivors at full precision.
    const MIN_MATCH: f64 = 0.9;
    const BLOCK: usize = 8;
    let scale = 1. / hp.sqrt();
    let mut sums = [0.; WINDOW / BLOCK];
    for (out, block) in sums.iter_mut().zip(h.as_chunks::<BLOCK>().0) {
        *out = block.iter().sum::<f64>() * scale;
    }
    let mut gp = all[..WINDOW].iter().map(|x| x * x).sum::<f64>();
    let power = gp + all[WINDOW..].iter().map(|x| x * x).sum::<f64>();
    let mut best = (f64::MIN, 0);
    'lags: for (i, guest) in all.windows(WINDOW).enumerate() {
        if i > 0 {
            gp += guest[WINDOW - 1].powi(2) - all[i - 1].powi(2);
        }
        // Allow for rounding in the sliding sum. Avoid dividing by that
        // estimate near silence, where cancellation costs precision.
        if gp > 1e-6 * power {
            let gain = 1. / gp.sqrt();
            let limit = (2. * (1. - best.0.max(MIN_MATCH)) + 1e-5) * BLOCK as f64;
            let mut distance = 0.;
            for (block, &sum) in guest.as_chunks::<BLOCK>().0.iter().zip(&sums) {
                let diff = sum - block.iter().sum::<f64>() * gain;
                distance += diff * diff;
                if distance > limit {
                    continue 'lags;
                }
            }
        }
        let (dot, gp) = dot_and_power(&h, guest);
        let c = dot / (hp * gp).sqrt().max(1e-9);
        if c > best.0 {
            best = (c, i as i64 - REACH);
        }
    }
    let g = &all[(REACH + best.1) as usize..][..WINDOW];
    let error = h.iter().zip(g).map(|(a, b)| (a - b).powi(2)).sum::<f64>() / hp;
    (best.0 > MIN_MATCH).then_some((best.1 as f64 * 1000.0 / RATE as f64, error))
}

/// The sums of `h`·`g` and `g`·`g`, kept in four lanes so the loop runs on vectors.
fn dot_and_power(h: &[f64], g: &[f64]) -> (f64, f64) {
    let (mut dot, mut power) = ([0f64; 4], [0f64; 4]);
    let ((hs, h_tail), (gs, g_tail)) = (h.as_chunks::<4>(), g.as_chunks::<4>());
    for (a, b) in hs.iter().zip(gs) {
        for k in 0..4 {
            dot[k] += a[k] * b[k];
            power[k] += b[k] * b[k];
        }
    }
    for (a, b) in h_tail.iter().zip(g_tail) {
        dot[0] += a * b;
        power[0] += b * b;
    }
    (dot.iter().sum(), power.iter().sum())
}

fn behind_ms(host: &Card, guest: &Card, ns: i64) -> Option<f64> {
    matching_audio(host, guest, ns).map(|(lag, _)| lag)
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
    net: Arc<Net>,
    logs: Arc<Mutex<Vec<String>>>,
    /// A device plays in step with this one (on unless a test turns it off).
    along: Arc<AtomicBool>,
    /// The place others hear the music at, handed to this engine, and when (ns).
    runs_on: Arc<Mutex<Option<(i64, i64)>>>,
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
        let library = Songs::new(songs, clock.clone());
        let net = library.1.clone();
        let logs: Arc<Mutex<Vec<String>>> = Arc::default();
        let along = Arc::new(AtomicBool::new(true));
        let runs_on: Arc<Mutex<Option<(i64, i64)>>> = Arc::default();
        let engine = Engine::start_on(library, Planned(app, plan, logs.clone(), along.clone(), runs_on.clone(), clock.clone()), queue, Box::new(card.clone()), None, config, clock.clone(), move |e| {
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
        Rig { engine, time: Stepper::new(clock, card.0.clone()), card, said, events, net, logs, along, runs_on }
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

/// Played in step, the place is said to the ms through a mix's tempo gliding back; for a seek bar alone,
/// it is said only once it is a twentieth of a second out.
#[test]
fn a_follower_keeps_up_through_a_mix_tempo() {
    let (a, b) = (song(30.0, 1, None), song(40.0, 2, None));
    for (along, words, mean_ms, worst_ms) in [(true, 12, 3.0, 6.0), (false, 4, 35.0, 51.0)] {
        // Into b 8 % fast for 3 s, back over 8 s.
        let rig = Rig::new(&[("a", &a), ("b", &b)], Some(mix(20_000, 3.0, 1.08, 8.0)), Settings::default());
        rig.along.store(along, Ordering::Relaxed);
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
        assert!(placed <= words, "along {along}: {placed} words through the ramp");
        assert!(gaps.within(150, mean_ms, worst_ms), "along {along}: through the tempo's ramp: {gaps}");
    }
}

#[test]
fn a_skipped_silence_is_said_once() {
    let a = song(40.0, 1, Some((10_000, 13_000)));
    let rig = Rig::new(&[("a", &a)], None, Settings { skip_silence: true, ..Settings::default() });
    rig.engine.play_at(0, 5_000);
    // No reading falls on the moment the silence ends, which the frame map knows to a decoded block.
    rig.run(3_010);
    let before = rig.placed();
    let gaps = rig.follow_for(4_000);
    let past = rig.followed(rig.now_ns()).unwrap().1;
    assert!(past > 13_000.0, "the silence went by: at {past} ms");
    assert_eq!(rig.placed() - before, 1, "one word for the jump: {:?}", rig.events.lock().iter().filter(|e| matches!(e.1, Event::Placed { .. })).collect::<Vec<_>>());
    assert!(gaps.within(40, 3.0, 6.0), "{gaps}");
}

/// A host's word as its guests get it: its place at `at_us` on its own clock.
#[derive(Debug, Clone)]
struct Word {
    at_us: i64,
    index: usize,
    ms: f64,
    rate: f64,
    playing: bool,
    speed: f32,

    mix_place: Option<(usize, f64, f64)>,
}

/// A guest: its engine, how its clock reads against the virtual one, and the way words take to it.
struct Guest {
    rig: Rig,
    /// Its clock reads this much more than the virtual one; the host's reads `Jam::host_skew_us` more.
    skew_us: i64,
    /// The least a message takes either way, and how late the host's words reach it, ms.
    floor_ms: i64,
    word_ms: i64,
    sync: nori_remote::clock::ClockSync,
    /// Words on their way: (when they arrive, ns).
    inbox: VecDeque<(i64, Word)>,
    listening: bool,
}

/// A host and its guests, every engine on its own clock moved together.
struct Jam {
    host: Rig,
    host_skew_us: i64,
    /// The mix out of the song playing, as the host planned it.
    mix: Option<Plan>,
    speed: f32,
    guests: Vec<Guest>,
    /// The host's words said so far.
    told: usize,
    exchanges: u64,
    /// The host's words carry its plan from then on (ns): before, it had not reached the guests.
    plan_from_ns: i64,
}

/// What a test sets for a guest.
struct Way {
    skew_us: i64,
    floor_ms: i64,
    word_ms: i64,
}

impl Jam {
    fn new(songs: &[(&str, &[i16])], mix: Option<Plan>, settings: Settings, ways: &[Way]) -> Jam {
        let speed = settings.speed;
        let host = Rig::new(songs, mix.clone(), settings);
        let guests = ways
            .iter()
            .map(|w| Guest { rig: Rig::new(songs, None, Settings::default()), skew_us: w.skew_us, floor_ms: w.floor_ms, word_ms: w.word_ms, sync: Default::default(), inbox: VecDeque::new(), listening: false })
            .collect();
        Jam { host, host_skew_us: 4_000_000, mix, speed, guests, told: 0, exchanges: 0, plan_from_ns: 0 }
    }

    /// [`Jam::new`] with the host playing the first song from `from_ms` for a second, then every guest joined.
    fn joined(songs: &[(&str, &[i16])], mix: Option<Plan>, settings: Settings, ways: &[Way], from_ms: i64) -> Jam {
        let mut jam = Jam::new(songs, mix, settings, ways);
        jam.host.engine.play_at(0, from_ms);
        jam.run(1_000);
        for g in 0..jam.guests.len() {
            jam.join(g);
        }
        jam
    }

    fn now_ns(&self) -> i64 {
        self.host.now_ns()
    }

    /// Guest `g` learns the host's clock and starts listening along.
    fn join(&mut self, g: usize) {
        for _ in 0..nori_remote::clock::BURST {
            self.exchange(g);
        }
        self.guests[g].listening = true;
        // It reads the host's last word as it joins.

        self.host.engine.look();
        self.host.run(0);
        let status = self.host.engine.status();
        if let Some(index) = status.index {
            let ns = self.now_ns();
            let w = Word {
                at_us: ns / 1000 + self.host_skew_us,
                index,
                ms: status.position_ms as f64,
                rate: status.pace as f64,
                playing: status.state == nori_engine::State::Playing,
                speed: self.speed,
                mix_place: status
                    .mix_from
                    .map(|from| (from, status.mix_position_ms as f64, status.speed as f64)),
            };
            self.guests[g].inbox.push_back((ns, w));
        }
    }

    /// A time exchange of guest `g` with the host: either way at least its floor, the answer mostly far
    /// later (it waits for a poll), a few ms of jitter.
    fn exchange(&mut self, g: usize) {
        let now = self.now_ns() / 1000;
        self.exchanges += 1;
        let k = self.exchanges;
        let jitter = |salt: u64| ((k * 7919 + salt) % 13) as i64 * 250;
        let (hs, gu) = (self.host_skew_us, &mut self.guests[g]);
        let t1 = now + gu.skew_us;
        let there = gu.floor_ms * 1000 + jitter(1);
        let back = gu.floor_ms * 1000 + jitter(2) + if k % 4 == 1 { 0 } else { 100_000 + (k * 6151 % 200) as i64 * 1000 };
        let t2 = now + there + hs;
        let t3 = t2 + 300;
        let t4 = now + there + 300 + back + gu.skew_us;
        gu.sync.add(nori_remote::clock::Exchange { t1, t2, t3, t4 });
    }

    /// The host's `k`th word.
    fn word(&self, k: Option<usize>) -> Option<Word> {
        let said = self.host.said.lock();
        let &(ns, index, ms, pace, mix_place) = said.get(k?)?;
        Some(Word {
            mix_place,
            at_us: ns / 1000 + self.host_skew_us, index, ms: ms as f64, rate: if pace > 0.0 { pace } else { 1.0 }, playing: pace > 0.0, speed: self.speed })
    }

    /// Runs `ms` in steps of 5, passing the host's words to its guests the time their way takes.
    fn run(&mut self, ms: u64) {
        for _ in 0..ms / 5 {
            self.host.run(5);
            for g in &self.guests {
                g.rig.run(5);
            }
            let now = self.now_ns();
            let said = self.host.said.lock().len();
            // The plan reaching the guests is a word of its own, with the host's place as last said.
            let planned = (self.plan_from_ns > 0 && self.plan_from_ns <= now && self.plan_from_ns > now - 5_000_000).then(|| said.checked_sub(1)).flatten();
            for k in (self.told..said).chain(planned) {
                let w = self.word(Some(k)).expect("said");
                for g in self.guests.iter_mut().filter(|g| g.listening) {
                    g.inbox.push_back((now + g.word_ms * 1_000_000, w.clone()));
                }
            }
            self.told = said;
            if now / 1_000_000 % 15_000 < 5 {
                for g in 0..self.guests.len() {
                    self.exchange(g);
                }
            }
            for g in &mut self.guests {
                while g.inbox.front().is_some_and(|(at, _)| *at <= now) {
                    let (_, w) = g.inbox.pop_front().expect("checked");
                    let here_us = now / 1000 + g.skew_us;
                    // The host's clock minus this one's.
                    let off = g.sync.offset_at(here_us).expect("the clock learned");
                    let mix = self.mix.clone().filter(|_| {
                            w.mix_place.map_or(w.index, |p| p.0) == 0
                                && now >= self.plan_from_ns + g.word_ms * 1_000_000
                        }).map(|p| (ItemKey::own("a"), p));
                    let mix_place = mix.as_ref().and(w.mix_place);
                    g.rig.engine.follow(Some(Lead { clock_rate: 1.0, preparing: false, fade_us: 0, index: w.index, ms: w.ms, ago_us: here_us - (w.at_us - off), there_us: w.at_us, rate: w.rate, playing: w.playing, speed: w.speed, pitch: 1.0, mix,
                        mix_place}));
                }
            }
        }
    }

    /// Runs `ms`, reading every 50 ms what guest `g`'s card plays against the host's card: the gaps.
    fn gaps(&mut self, g: usize, ms: u64) -> Gaps {
        let mut gaps = Gaps::default();
        for _ in 0..ms / 50 {
            self.run(50);
            let ns = self.now_ns();
            let (h, s) = (self.host.engine.status(), self.guests[g].rig.engine.status());
            if h.mixing || s.mixing || h.index != s.index {
                continue;
            }
            let Some((_, near)) = self.host.followed(ns) else { continue };
            if let (Some(a), Some(b)) = (self.host.card.place_at(ns, near), self.guests[g].rig.card.place_at(ns, near)) {
                gaps.0.push(b - a);
            }
        }
        gaps
    }
}

/// Two guests: clocks seconds off the host's either way, 20 and 60 ms away, words reaching them 80 and
/// 250 ms late.
fn two_ways() -> [Way; 2] {
    [Way { skew_us: -7_000_000, floor_ms: 20, word_ms: 80 }, Way { skew_us: 2_500_000, floor_ms: 60, word_ms: 250 }]
}

/// The gaps each guest's card plays at, after `settle_ms` and over `ms`, are within `mean_ms` on average and
/// `worst_ms` at most.
fn in_step(jam: &mut Jam, settle_ms: u64, ms: u64, mean_ms: f64, worst_ms: f64) {
    jam.run(settle_ms);
    for g in 0..jam.guests.len() {
        let gaps = jam.gaps(g, ms);
        eprintln!("guest {g}: {gaps}");
        assert!(gaps.within((ms / 250) as usize, mean_ms, worst_ms), "guest {g}: {gaps}");
    }
}

/// At the host's own speed and sped up; each card's stretch moves what it plays by up to a pitch period
/// either way.
#[test]
fn guests_play_in_step_through_skewed_clocks() {
    let a = song(60.0, 1, None);
    for (speed, mean_ms, worst_ms) in [(1.0, 2.5, 5.0), (1.25, 3.5, 15.0)] {
        let mut jam = Jam::joined(&[("a", &a)], None, Settings { speed, ..Settings::default() }, &two_ways(), 0);
        in_step(&mut jam, 2_000, 20_000, mean_ms, worst_ms);
    }
}

#[test]
fn guests_follow_the_host_changing_speed() {
    let a = song(60.0, 1, None);
    let mut jam = Jam::joined(&[("a", &a)], None, Settings::default(), &two_ways(), 0);
    in_step(&mut jam, 2_000, 4_000, 2.5, 5.0);
    jam.speed = 1.25;
    jam.host.engine.set_settings(Settings { speed: 1.25, ..Settings::default() });
    in_step(&mut jam, 5_000, 10_000, 3.5, 15.0);
}

#[test]
fn guests_skip_the_silence_the_host_skips() {
    let a = song(60.0, 1, Some((12_000, 15_000)));
    let mut jam = Jam::joined(&[("a", &a)], None, Settings { skip_silence: true, ..Settings::default() }, &two_ways(), 5_000);
    in_step(&mut jam, 2_000, 4_000, 2.5, 5.0);
    // Past the silence (shortened to 0.6 s there).
    in_step(&mut jam, 2_000, 8_000, 2.5, 5.0);
}

#[test]
fn guests_keep_their_own_equalizers() {
    let a = song(30.0, 1, None);
    let settings = |db| Settings {
        sound: nori_player::sink::Sound {
            bands: vec![nori_player::dsp::Band {
                kind: nori_player::types::EqKind::Peaking,
                freq: 222.0,
                gain_db: db,
                q: 1.0,
                channel: 1,
            }],
            ..Default::default()
        },
        ..Default::default()
    };
    let mut jam = Jam::new(&[("a", &a)], None, settings(-12.0), &two_ways()[..1]);
    jam.guests[0].rig.engine.set_settings(settings(6.0));
    jam.host.engine.play_at(0, 0);
    jam.run(1_000);
    jam.join(0);
    jam.run(4_000);
    let power = |card: &Card| {
        card.left_before(jam.now_ns(), RATE as usize)
            .unwrap()
            .iter()
            .map(|s| s * s)
            .sum::<f32>()
    };
    assert!(
        power(&jam.guests[0].rig.card) > power(&jam.host.card) * 3.0,
        "the guest's EQ remains its own"
    );
    let ns = jam.now_ns();
    let here = jam.guests[0].rig.card.place_at(ns, 5_000.0).unwrap();
    let there = jam.host.card.place_at(ns, 5_000.0).unwrap();
    assert!(
        (here - there).abs() < 5.0,
        "local EQ preserves playback timing"
    );
}

#[test]
fn a_delayed_tempo_update_does_not_restart_the_mix() {
    let (a, b) = (song(32.0, 1, None), song(40.0, 2, None));
    let mut plan = mix(20_000, 12.0, 1.08, 0.0);
    plan.mixer.takeover_ms = Some(4_000);
    plan.mixer.bend = Some(nori_player::types::Bend { start_ms: 4_000, end_ms: 12_000 });
    let mut jam = Jam::joined(&[("a", &a), ("b", &b)], Some(plan), Settings::default(), &two_ways()[..1], 10_000);
    jam.run(14_000);
    // The title has changed. Both cards follow the bend while the relay misses several updates.
    let g = jam.guests[0].rig.engine.status();
    assert!(g.mixing && g.index == Some(1));
    jam.guests[0].listening = false;
    jam.run(3_000);
    jam.guests[0].listening = true;
    in_step(&mut jam, 5_000, 3_000, 2.5, 5.0);
    assert_eq!(jam.guests[0].rig.card.0.lock().resumes, 1);
}

#[test]
fn a_late_guest_catches_up_after_a_mix_without_stopping() {
    let (a, b) = (song(30.0, 1, None), song(40.0, 2, None));
    let mut jam = Jam::new(&[("a", &a), ("b", &b)], Some(mix(20_000, 4.0, 1.0, 0.0)), Settings::default(), &two_ways()[..1]);
    jam.host.engine.play_at(0, 18_000);
    jam.run(3_000);
    jam.guests[0].rig.card.0.lock().delay_ns = 80_000_000;
    jam.join(0);
    jam.run(1_000);
    assert!(jam.guests[0].rig.engine.status().mixing);
    in_step(&mut jam, 4_000, 3_000, 2.5, 5.0);
    assert_eq!(jam.guests[0].rig.card.0.lock().resumes, 1);
}

#[test]
fn guests_play_the_host_mix() {
    let (a, b) = (song(30.0, 1, None), song(40.0, 2, None));
    for (what, plan) in [("crossfade", mix(20_000, 4.0, 1.0, 0.0)), ("beat-matched", mix(20_000, 3.0, 1.04, 4.0))] {
        let mut jam = Jam::joined(&[("a", &a), ("b", &b)], Some(plan), Settings::default(), &two_ways(), 10_000);
        in_step(&mut jam, 2_000, 4_000, 2.5, 5.0);
        // Through the mix each guest's card plays what the host's does, read off the music itself.
        let mut through = [Vec::new(), Vec::new()];
        for _ in 0..70 {
            jam.run(100);
            let ns = jam.now_ns();
            if jam.host.engine.status().mixing {
                for (g, d) in through.iter_mut().enumerate() {
                    d.extend(behind_ms(&jam.host.card, &jam.guests[g].rig.card, ns));
                }
            }
        }
        for (g, d) in through.iter().enumerate() {
            let worst = d.iter().fold(0.0f64, |w, d| w.max(d.abs()));
            eprintln!("{what}: guest {g} through the mix: {} readings, {worst:.2} ms off at most", d.len());
            assert!(d.len() >= 8 && worst <= 3.0, "{what}: guest {g} through the mix: {d:?}");
        }
        let into_b = |j: &Jam| j.guests.iter().all(|g| g.rig.engine.status().index == Some(1)) && j.host.engine.status().index == Some(1);
        assert!(into_b(&jam), "{what}: all in b");
        let starts = |j: &Jam| j.guests.iter().map(|g| g.rig.events.lock().iter().filter(|(_, e)| matches!(e, Event::Song { index: 1, .. })).count()).collect::<Vec<_>>();
        assert_eq!(starts(&jam), [1, 1], "{what}: each guest went into b once, by its own mix");
        in_step(&mut jam, 3_000, 6_000, 3.0, 5.0);
    }
}

#[test]
fn a_skip_out_of_a_mix_reaches_the_guest_before_the_mix_ends() {
    let (a, b, c) = (song(30.0, 1, None), song(40.0, 2, None), song(25.0, 3, None));
    let mut jam = Jam::joined(&[("a", &a), ("b", &b), ("c", &c)], Some(mix(20_000, 6.0, 1.0, 0.0)), Settings::default(), &two_ways()[..1], 17_000);
    jam.run(3_000);
    assert!(jam.guests[0].rig.engine.status().mixing);
    jam.host.engine.play_at(2, 0);
    in_step(&mut jam, 800, 1_000, 2.5, 5.0);
    assert_eq!(jam.guests[0].rig.engine.status().index, Some(2));
}

/// A plan delayed by the relay: the guest rejoins the remaining overlap instead of cutting to one song.
#[test]
fn a_late_plan_rejoins_the_remaining_mix() {
    let (a, b) = (song(30.0, 1, None), song(40.0, 2, None));
    let mut jam = Jam::new(&[("a", &a), ("b", &b)], Some(mix(20_000, 4.0, 1.0, 0.0)), Settings::default(), &two_ways()[..1]);
    jam.host.engine.play_at(0, 14_000);
    jam.run(1_000);
    // The plan reaches the guest as the host is 300 ms into its mix.
    jam.plan_from_ns = jam.now_ns() + 5_300_000_000;
    jam.join(0);
    in_step(&mut jam, 2_000, 2_000, 2.5, 5.0);
    let (mut host_in_b, mut guest_in_b, mut mixed) = (None, None, false);
    for _ in 0..200 {
        jam.run(50);
        let ns = jam.now_ns();
        let g = jam.guests[0].rig.engine.status();
        mixed |= g.mixing;
        host_in_b = host_in_b.or((jam.host.engine.status().index == Some(1)).then_some(ns));
        guest_in_b = guest_in_b.or((g.index == Some(1)).then_some(ns));
    }
    assert!(mixed, "the guest reconstructs the remaining overlap");
    let (h, g) = (host_in_b.expect("the host in b"), guest_in_b.expect("the guest in b"));
    assert!((0..1_000_000_000).contains(&(g - h)), "into b {} ms after the host", (g - h) / 1_000_000);
    in_step(&mut jam, 1_000, 4_000, 2.5, 5.0);
}

#[test]
fn a_skip_before_the_guest_starts_keeps_the_first_song_silent() {
    let (a, b) = (song(10.0, 1, None), song(10.0, 2, None));
    let mut jam = Jam::joined(&[("a", &a), ("b", &b)], None, Settings::default(), &two_ways()[..1], 0);
    jam.run(70);
    jam.host.engine.play_at(1, 0);
    // Past the first scheduled start, before the replacement is due.
    jam.run(300);
    assert!(jam.guests[0].rig.card.0.lock().heard.is_empty());
    in_step(&mut jam, 500, 1_000, 2.5, 5.0);
    assert_eq!(jam.guests[0].rig.engine.status().index, Some(1));
}

#[test]
fn guests_follow_seeks_pauses_and_skips() {
    let (a, b) = (song(60.0, 1, None), song(60.0, 2, None));
    let mut jam = Jam::joined(&[("a", &a), ("b", &b)], None, Settings::default(), &two_ways(), 0);
    // A seek just after joining reaches both guests while their outputs still settle.
    jam.run(700);
    jam.host.engine.seek(45_000);
    in_step(&mut jam, 800, 1_000, 1.0, 2.0);
    jam.host.engine.seek(30_000);
    in_step(&mut jam, 1_500, 3_000, 1.0, 2.0);
    jam.host.engine.pause();
    jam.run(2_000);
    for g in &jam.guests {
        assert_eq!(g.rig.engine.status().state, nori_engine::State::Paused, "the guests pause with the host");
    }
    jam.host.engine.play();
    in_step(&mut jam, 1_500, 3_000, 1.0, 2.0);
    jam.host.engine.next();
    in_step(&mut jam, 1_500, 3_000, 2.5, 5.0);
    assert!(jam.guests.iter().all(|g| g.rig.engine.status().index == Some(1)), "on b");
}

#[test]
fn a_guest_joins_mid_mix() {
    let (a, b) = (song(30.0, 1, None), song(40.0, 2, None));
    for (hold_ms, into_ms, tempo) in [0,  10_000].into_iter().flat_map(|hold| {
        [100, 1_000, 2_500]
            .into_iter()
            .flat_map(move |into| [1.0, 1.04] .map(move |tempo| (hold, into, tempo)))
    }) {
        let mut jam = Jam::new(&[("a", &a), ("b", &b)], Some(mix(20_000, 4.0,
                tempo,
                if tempo == 1.0 { 0.0 } else { 4.0 }, )), Settings::default(), &two_ways()[..1]);
        jam.guests[0].rig.card.0.lock().holds_ns = hold_ms * 1_000_000;
        jam.host.engine.play_at(0, 18_000);
        jam.run(2_000 + into_ms);
        assert!(jam.host.engine.status().mixing, "the host mixes");
        jam.join(0);
        jam.run(800);

        assert!(
            jam.guests[0].rig.engine.status().mixing,
            "hold={hold_ms}, into={into_ms}: the guest hears both sides of the active mix"
        );
        let mut overlap = Vec::new();
        for _ in 0..3 {
            jam.run(100);
            overlap.push(
                matching_audio(&jam.host.card, &jam.guests[0].rig.card, jam.now_ns())
                    .expect("the guest renders the host's active blend"),
            );
        }
        assert!(overlap.iter().all(|(_, error)| *error < 0.02), "hold={hold_ms}, into={into_ms}: the mix at tempo {tempo} differs: {overlap:?}; host {:?}; guest {:?}", jam.host.logs.lock(), jam.guests[0].rig.logs.lock());
        jam.run(1_500);
        let mut gaps = Gaps::default();
        for _ in 0..60 {
            jam.run(100);
            gaps.0.extend(behind_ms(&jam.host.card, &jam.guests[0].rig.card, jam.now_ns()));
        }
        assert!(gaps.within(30, 3.0, 5.0), "hold={hold_ms}, into={into_ms}, tempo={tempo}: a newly joined guest stays in phase: {gaps}; {:?}", jam.guests[0].rig.logs.lock());
    }

}

/// The song goes on long after the mix leaves it: a guest that starts inside the mix still reads the next song.
#[test]
fn a_guest_joins_a_mix_far_from_the_songs_end() {
    let (a, b) = (song(45.0, 1, None), song(20.0, 2, None));
    let mut jam = Jam::new(&[("a", &a), ("b", &b)], Some(mix(20_000, 8.0, 1.0, 0.0)), Settings::default(), &two_ways()[..1]);
    jam.host.engine.play_at(0, 19_000);
    jam.run(2_000);
    assert!(jam.host.engine.status().mixing, "the host mixes");
    jam.join(0);
    jam.run(1_000);
    let (_, error) = matching_audio(&jam.host.card, &jam.guests[0].rig.card, jam.now_ns()).expect("the guest renders the host's mix");
    assert!(error < 0.02, "the mix differs: {error}; {:?}", jam.guests[0].rig.logs.lock());
}

/// A guest joins a looped mix (the loop from its start, or after a second of the song's own time): it renders the
/// same audio as the host.
#[test]
fn a_guest_rejoins_an_outro_loop() {
    for at_ms in [0, 1_000] {
        let (a, b) = (song(6.0, 1, None), song(30.0, 2, None));
        let mut plan = mix(4_000, 4.0, 1.0, 0.0);
        plan.mixer.out_loop = Some(OutLoop { at_ms, ms: 2_000 - at_ms, rounds: None });
        let mut jam = Jam::new(&[("a", &a), ("b", &b)], Some(plan), Settings::default(), &two_ways()[..1]);
        jam.host.engine.play_at(0, 4_000);
        jam.run(2_500);
        assert!(jam.host.engine.status().mixing, "{:?}", jam.host.logs.lock());
        jam.join(0);
        jam.run(800);
        assert!(jam.guests[0].rig.engine.status().mixing, "loop at {at_ms}: joining the loop keeps both songs audible: {:?}", jam.guests[0].rig.logs.lock());
        let (_, error) = matching_audio(&jam.host.card, &jam.guests[0].rig.card, jam.now_ns()).expect("the guest renders the same loop");
        assert!(error < 0.02, "loop at {at_ms}: the loop differs: {error}; {:?}", jam.guests[0].rig.logs.lock());
    }
}

#[test]
fn a_stalled_guest_catches_up() {
    let a = song(60.0, 1, None);
    let mut jam = Jam::new(&[("a", &a)], None, Settings::default(), &two_ways()[..1]);
    jam.host.engine.play_at(0, 0);
    jam.run(1_000);
    // Its song's bytes come 3 s late.
    let g = &jam.guests[0].rig;
    g.net.stalled_until.store(g.now_ns() + 3_000_000_000, Ordering::Relaxed);
    jam.join(0);
    let sleeps = jam.guests[0].rig.time.clock.sleeps();
    jam.run(2_000);
    assert!(jam.guests[0].rig.card.0.lock().heard.is_empty(), "nothing heard while stalled");
    let wakes = jam.guests[0].rig.time.clock.sleeps() - sleeps;
    assert!(wakes <= 4, "the start woke {wakes} times waiting for its bytes");
    in_step(&mut jam, 2_000, 8_000, 2.5, 5.0);
}

/// A guest whose song the network will not bring says so once, as playing alone does, however often it
/// tries again; it joins the host where it is once the song comes, and waits for nothing while the host is
/// paused or once it left.
#[test]
fn a_guest_waits_for_the_network() {
    let (a, b, c) = (song(120.0, 1, None), song(120.0, 2, None), song(120.0, 3, None));
    let mut jam = Jam::new(&[("a", &a), ("b", &b), ("c", &c)], None, Settings::default(), &two_ways()[..1]);
    jam.host.engine.play_at(0, 0);
    jam.run(1_000);
    let lost = |jam: &Jam, ms: i64| {
        let g = &jam.guests[0].rig;
        g.net.lost_until.store(g.now_ns() + ms * 1_000_000, Ordering::Relaxed);
    };
    let said = |jam: &Jam| {
        let events = jam.guests[0].rig.events.lock();
        let count = |what: fn(&Event) -> bool| events.iter().filter(|(_, e)| what(e)).count();
        (count(|e| *e == Event::Waiting(true)), count(|e| *e == Event::Waiting(false)), count(|e| matches!(e, Event::Error { .. })))
    };
    let state = |jam: &Jam| {
        let s = jam.guests[0].rig.engine.status();
        (s.state, s.waiting, s.buffering)
    };
    lost(&jam, 40_000);
    jam.join(0);
    jam.run(35_000);
    assert_eq!(state(&jam), (nori_engine::State::Playing, true, true), "{:?}", jam.guests[0].rig.logs.lock());
    assert_eq!(said(&jam), (1, 0, 1), "said once: {:?}", jam.guests[0].rig.events.lock());
    let (there, here) = (jam.host.engine.status().position_ms, jam.guests[0].rig.engine.status().position_ms);
    assert!((there - here).abs() < 15_000, "it shows where the host is: {here} ms, {there} ms there");
    jam.run(15_000);
    assert_eq!(state(&jam), (nori_engine::State::Playing, false, false), "{:?}", jam.guests[0].rig.logs.lock());
    assert_eq!(said(&jam), (1, 1, 1));
    in_step(&mut jam, 1_000, 4_000, 2.5, 5.0);

    // Nothing to wait for while the host is paused, nor for a guest that left.
    lost(&jam, 60_000);
    jam.host.engine.play_at(2, 0);
    jam.run(20_000);
    assert!(state(&jam).1, "{:?}", jam.guests[0].rig.logs.lock());
    jam.host.engine.pause();
    jam.run(1_000);
    assert_eq!(state(&jam), (nori_engine::State::Paused, false, false));
    jam.host.engine.play();
    jam.run(15_000);
    assert!(state(&jam).1, "{:?}", jam.guests[0].rig.logs.lock());
    jam.guests[0].listening = false;
    jam.guests[0].rig.engine.follow(None);
    jam.run(1_000);
    assert_eq!(state(&jam), (nori_engine::State::Paused, false, false));
}

/// How guest `g` said it follows the host, last.
fn followed(jam: &Jam, g: usize) -> Option<Option<Followed>> {
    jam.guests[g].rig.events.lock().iter().rev().find_map(|(_, e)| match e {
        Event::Following(f) => Some(*f),
        _ => None,
    })
}

/// A plain guest's own controls (Spotify's Jam): its skips and seeks do nothing; its pause holds its own
/// listening, silent while the host plays on; play joins the host again where it is then, not where it
/// paused.
#[test]
fn a_guest_paused_here_joins_again_where_the_host_is() {
    let a = song(120.0, 1, None);
    let mut jam = Jam::joined(&[("a", &a)], None, Settings::default(), &two_ways()[..1], 0);
    in_step(&mut jam, 2_000, 2_000, 2.5, 5.0);
    let g = jam.guests[0].rig.engine.clone();
    g.seek(40_000);
    g.next();
    in_step(&mut jam, 500, 2_000, 2.5, 5.0);

    g.pause();
    jam.run(1_000);
    assert_eq!(g.status().state, nori_engine::State::Paused, "paused here");
    assert_eq!(followed(&jam, 0), Some(Some(Followed { playing: true, held: true })));
    assert!(g.status().held, "its own pause, for the jam's controls");
    let heard = jam.guests[0].rig.card.0.lock().heard.len();
    jam.run(10_000);
    assert_eq!(jam.guests[0].rig.card.0.lock().heard.len(), heard, "silent here");
    assert_eq!(jam.host.engine.status().state, nori_engine::State::Playing, "the jam plays on");

    g.play();
    jam.run(1_000);
    assert_eq!(followed(&jam, 0), Some(Some(Followed { playing: true, held: false })));
    assert!(!g.status().held);
    in_step(&mut jam, 1_000, 4_000, 2.5, 5.0);
}

#[test]
fn a_guest_paused_by_the_host_still_obeys_audio_focus() {
    use nori_player::focus::Focus;
    let a = song(30.0, 1, None);
    for (loss, unplugged) in [(Focus::LostTransient, false), (Focus::Lost, false), (Focus::LostTransient, true)] {
        let mut jam = Jam::joined(&[("a", &a)], None, Settings::default(), &two_ways()[..1], 0);
        let guest = jam.guests[0].rig.engine.clone();
        in_step(&mut jam, 2_000, 2_000, 2.5, 5.0);
        jam.host.engine.pause();
        jam.run(1_000);
        assert_eq!(followed(&jam, 0), Some(Some(Followed { playing: false, held: false })));
        let heard = jam.guests[0].rig.card.0.lock().heard.len();
        if unplugged {
            guest.pause_now();
        }
        guest.focus(loss);
        jam.host.engine.play();
        jam.run(2_000);
        assert_eq!(jam.guests[0].rig.card.0.lock().heard.len(), heard, "host resumed during {loss:?}");
        assert_eq!(followed(&jam, 0), Some(Some(Followed { playing: true, held: true })));

        guest.focus(Focus::Gained);
        if unplugged || loss == Focus::Lost {
            jam.run(2_000);
            assert_eq!(jam.guests[0].rig.card.0.lock().heard.len(), heard, "only an explicit play may resume");
            guest.play();
        }
        in_step(&mut jam, 2_000, 2_000, 2.5, 5.0);
    }
}

/// A guest paused by a call, then by its listener: the call's end leaves it paused, the host playing on.
#[test]
fn a_guest_paused_during_a_call_stays_paused_after_it() {
    use nori_player::focus::Focus;
    let a = song(120.0, 1, None);
    let mut jam = Jam::joined(&[("a", &a)], None, Settings::default(), &two_ways()[..1], 0);
    in_step(&mut jam, 2_000, 2_000, 2.5, 5.0);
    let g = jam.guests[0].rig.engine.clone();
    g.focus(Focus::LostTransient);
    jam.run(1_000);
    assert_eq!(g.status().state, nori_engine::State::Paused, "the call paused it");
    g.pause();
    jam.run(500);
    g.focus(Focus::Gained);
    jam.run(1_000);
    let heard = jam.guests[0].rig.card.0.lock().heard.len();
    jam.run(5_000);
    assert_eq!(jam.guests[0].rig.card.0.lock().heard.len(), heard, "silent here: {:?}", g.status());
    assert_eq!(jam.host.engine.status().state, nori_engine::State::Playing, "the jam plays on");
}

/// An admin's pause is the host's (its controls reach the jam): every listener pauses with it, the admin
/// too, none of them held; its play starts them all again, in step.
#[test]
fn an_admins_pause_pauses_every_guest() {
    let a = song(120.0, 1, None);
    let mut jam = Jam::joined(&[("a", &a)], None, Settings::default(), &two_ways(), 0);
    in_step(&mut jam, 2_000, 2_000, 2.5, 5.0);
    // Guest 0 is the admin: its pause takes its way to the host.
    jam.run(jam.guests[0].word_ms as u64);
    jam.host.engine.pause();
    jam.run(2_000);
    for g in 0..2 {
        assert_eq!(jam.guests[g].rig.engine.status().state, nori_engine::State::Paused, "guest {g} paused");
        assert_eq!(followed(&jam, g), Some(Some(Followed { playing: false, held: false })), "guest {g}: the jam paused, not it");
    }
    jam.run(jam.guests[0].word_ms as u64);
    jam.host.engine.play();
    in_step(&mut jam, 2_000, 4_000, 2.5, 5.0);
}

/// The app in the background: the platform lets the guest's output go (the engine's release), which
/// holds its listening; play opens it again in step. And a host paused past the idle release: the
/// guest's output goes too, and comes back in step when the host plays again.
#[test]
fn a_guests_output_let_go_comes_back_in_step() {
    let a = song(500.0, 1, None);
    let mut jam = Jam::joined(&[("a", &a)], None, Settings::default(), &two_ways()[..1], 0);
    in_step(&mut jam, 2_000, 2_000, 2.5, 5.0);
    let g = jam.guests[0].rig.engine.clone();
    g.release_now();
    jam.run(2_000);
    assert_eq!(g.status().releases, 1, "let go");
    assert_eq!(followed(&jam, 0), Some(Some(Followed { playing: true, held: true })));
    g.play();
    in_step(&mut jam, 2_000, 4_000, 2.5, 5.0);

    jam.host.engine.pause();
    jam.run(6 * 60_000);
    assert_eq!(g.status().releases, 2, "let go after the idle time");
    assert!(!jam.guests[0].rig.events.lock().iter().any(|(_, e)| *e == Event::LongPause), "the host's pause is no long pause here");
    jam.host.engine.play();
    // The host's own word on its place, its card opened again, is up to a block of the card's off what
    // the card plays (it starts at its next pull), and the guest plays where the word says.
    in_step(&mut jam, 2_000, 4_000, 3.5, 5.0);
}

/// Leaving the jam (`nori_engine::core::follow` given no lead): silent at once, then the guest's own
/// player again.
#[test]
fn a_guest_that_stops_following_plays_on_its_own_again() {
    let a = song(60.0, 1, None);
    let mut jam = Jam::joined(&[("a", &a)], None, Settings::default(), &two_ways()[..1], 0);
    jam.run(3_000);
    jam.guests[0].listening = false;
    jam.guests[0].inbox.clear();
    let g = jam.guests[0].rig.engine.clone();
    g.follow(None);
    g.pause();
    jam.run(1_000);
    assert_eq!(g.status().state, nori_engine::State::Paused);
    let heard = jam.guests[0].rig.card.0.lock().heard.len();
    jam.run(1_000);
    assert_eq!(jam.guests[0].rig.card.0.lock().heard.len(), heard, "silent");

    g.play_at(0, 40_000);
    jam.run(2_000);
    assert_eq!(g.status().state, nori_engine::State::Playing);
    let place = jam.guests[0].rig.card.place_at(jam.now_ns(), 41_800.0).expect("music heard");
    assert!((41_000.0..=42_000.0).contains(&place), "plays its own pick, at {place:.0} ms");
}

/// A press reaches the guest before the host's card starts. The guest can
/// decode during that interval, but the second word alone starts its clock.
#[test]
fn a_guest_prepares_only_the_last_target_and_trims_the_time_in_transit() {
    let a = song(35.0, 1, None);
    let mut jam = Jam::joined(&[("a", &a), ("b", &a), ("c", &a)], None, Settings::default(), &two_ways()[..1], 0);
    jam.run(2_000);
    let g = &jam.guests[0].rig;
    let tell = |index, ms, preparing, playing| g.engine.follow(Some(Lead {
        index, ms, preparing, playing, clock_rate: 1.0, ago_us: 80_000, there_us: g.now_ns() / 1000 - 80_000,
        rate: 1.0, fade_us: 0, speed: 1.0, pitch: 1.0, mix: None, mix_place: None,
    }));
    tell(1, 0.0, true, false);
    g.run(200);
    tell(1, 0.0, false, false);
    g.run(300);
    assert_eq!(g.card.0.lock().resumes, 1, "a real pause cancelled the start");
    // The superseded reader's answer arrives after the new song starts.
    g.net.stalled_until.store(g.now_ns() + 550_000_000, Ordering::Relaxed);
    for (obsolete, ms) in [(2, 0.0), (0, 15_000.0)] {
        tell(obsolete, 5_000.0, true, false);
        g.run(180);
        g.net.stalled_until.store(0, Ordering::Relaxed);
        tell(1, ms, true, false);
        g.run(250);
        let before = g.card.0.lock().resumes;
        let confirmed = g.now_ns();
        tell(1, ms + 20.0, false, true);
        g.run(200);
        let card = g.card.0.lock();
        assert_eq!(card.resumes, before + 1);
        assert!(card.resumed_ns - confirmed < 30_000_000, "ready audio waited {} ms", (card.resumed_ns - confirmed) / 1_000_000);
        drop(card);
        assert_eq!(g.engine.status().index, Some(1));
        let heard = g.card.place_at(g.now_ns(), ms + 300.0).expect("music");
        assert!((heard - ms - 300.0).abs() < 3.0, "heard {heard} after starting from {ms}");
    }
    assert_eq!(g.card.0.lock().resumes, 3);
}

#[test]
fn a_scheduled_output_starts_as_soon_as_a_warm_seek_is_ready() {
    let a = song(35.0, 1, None);
    let mut jam = Jam::joined(&[("a", &a)], None, Settings::default(), &two_ways()[..1], 0);
    let g = &jam.guests[0].rig;
    {
        let mut card = g.card.0.lock();
        card.start_lead_us = 50_000;
        card.delay_ns = 50_000_000;
    }
    jam.run(2_000);
    let g = &jam.guests[0].rig;
    let tell = |playing| g.engine.follow(Some(Lead {
        index: 0, ms: 12_000.0, playing, preparing: false, clock_rate: 1.0, ago_us: 80_000,
        there_us: g.now_ns() / 1000 - 80_000, rate: 1.0, fade_us: 0, speed: 1.0, pitch: 1.0, mix: None, mix_place: None,
    }));
    tell(false);
    g.run(200);
    let confirmed = g.now_ns();
    tell(true);
    g.run(250);
    let card = g.card.0.lock();
    assert_eq!(card.resumes, 2);
    assert!(card.resumed_ns - confirmed < 30_000_000, "waited {} ms", (card.resumed_ns - confirmed) / 1_000_000);
    drop(card);
    let heard = g.card.place_at(g.now_ns(), 12_330.0).expect("music");
    assert!((heard - 12_330.0).abs() < 3.0, "heard {heard}");
}

/// A slow answer that just missed the start still has enough music ready from where the host is now.
#[test]
fn a_guest_uses_the_music_ready_after_a_late_answer() {
    let a = song(8.0, 1, None);
    for update in [false, true] {
        let mut jam = Jam::new(&[("a", &a)], None, Settings::default(), &two_ways()[..1]);
        jam.host.engine.play_at(0, 0);
        jam.run(1_000);
        let joined = jam.now_ns();
        jam.guests[0].rig.net.stalled_until.store(joined + 380_000_000, Ordering::Relaxed);
        jam.join(0);
        if update {
            // The host confirms the same timeline after the deadline, before the bytes arrive.
            let inbox = &mut jam.guests[0].inbox;
            let mut word = inbox[0].1.clone();
            word.at_us += 350_000;
            word.ms += 350.0;
            inbox.push_back((joined + 350_000_000, word));
        }
        in_step(&mut jam, 450, 1_000, 1.0, 2.0);
        let first_ms = (jam.guests[0].rig.card.0.lock().pulls[0].0 - joined) / 1_000_000;
        assert!((380..=450).contains(&first_ms), "update {update}: the first pull was {first_ms} ms after joining");
    }
}

/// A browser's card just opened reads its clock wrong at first: a guest starts once it reads right, in step
/// from its first sound, and learns nothing wrong for its next start.
#[test]
fn a_guest_starts_once_its_card_keeps_time() {
    let a = song(60.0, 1, None);
    let mut jam = Jam::new(&[("a", &a)], None, Settings::default(), &two_ways()[..1]);
    jam.host.engine.play_at(0, 0);
    jam.run(1_000);
    let joined = jam.now_ns();
    jam.guests[0].rig.card.0.lock().guesses_until_ns = joined + 600_000_000;
    jam.join(0);
    in_step(&mut jam, 650, 1_000, 1.0, 2.0);
    let first_ms = (jam.guests[0].rig.card.0.lock().pulls[0].0 - joined) / 1_000_000;
    assert!((600..=650).contains(&first_ms), "the first pull was {first_ms} ms after joining");
    jam.host.engine.seek(35_000);
    in_step(&mut jam, 650, 2_000, 1.0, 2.0);
    assert_eq!(jam.guests[0].rig.card.0.lock().resumes, 2, "one start and one seek");
}

/// A route's estimate is available only after opening the output. The first song uses it,
/// then the guest's output clock revises it for the next seek.
#[test]
fn a_guest_uses_the_routes_initial_latency_once() {
    let a = song(60.0, 1, None);
    let mut jam = Jam::new(&[("a", &a)], None, Settings::default(), &two_ways()[..1]);
    {
        let mut card = jam.guests[0].rig.card.0.lock();
        card.start_latency_us = 109_000;
        card.delay_ns = 97_000_000;
        card.unsure_ns = 300_000_000;
        card.holds_ns = 11_000_000_000;
    }
    jam.host.engine.play_at(0, 0);
    jam.run(1_000);
    jam.join(0);
    in_step(&mut jam, 500, 2_000, 13.0, 14.0);
    let seek = jam.now_ns();
    jam.host.engine.seek(35_000);
    in_step(&mut jam, 650, 6_000, 2.5, 5.0);
    let card = jam.guests[0].rig.card.0.lock();
    assert_eq!(card.resumes, 2, "one start and one seek");
    // Include the 80 ms trip to the guest and the 97 ms to reach the ear.
    let ms = (card.resumed_ns + card.delay_ns - seek) / 1_000_000;
    assert!((177..350).contains(&ms), "a seek on a known route took {ms} ms");
}

/// A cold Android route took 157 ms longer than its estimate on one join.
/// The following seek used a warm route, so restarting with that lag overshot.
#[test]
fn a_cold_start_stall_is_paid_in_the_buffer_without_a_second_start() {
    let a = song(60.0, 1, None);
    let mut jam = Jam::new(&[("a", &a)], None, Settings::default(), &two_ways()[..1]);
    {
        let mut card = jam.guests[0].rig.card.0.lock();
        card.start_latency_us = 109_000;
        card.delay_ns = 266_000_000;
        card.unsure_ns = 300_000_000;
        card.holds_ns = 1_250_000_000;
    }
    jam.host.engine.play_at(0, 0);
    jam.run(1_000);
    jam.join(0);
    in_step(&mut jam, 3_000, 3_000, 2.5, 5.0);
    assert_eq!(jam.guests[0].rig.card.0.lock().resumes, 1);
    assert_eq!(jam.guests[0].rig.engine.status().underruns, 0);
}

/// A deep output learns its delay a few seconds after each resume. A seek should allow for the delay
/// the first start found even while the new timestamps are still estimates.
#[test]
fn a_guest_allows_for_the_outputs_late_timestamp_on_the_next_seek() {
    let a = song(60.0, 1, None);
    for (unsure_ms, settle_ms) in [(300, 1_400), (3_000, 7_500)] {
        let mut jam = Jam::new(&[("a", &a)], None, Settings::default(), &two_ways()[..1]);
        {
            let mut card = jam.guests[0].rig.card.0.lock();
            card.delay_ns = 80_000_000;
            card.unsure_ns = unsure_ms * 1_000_000;
            card.holds_ns = 11_000_000_000;
        }
        jam.host.engine.play_at(0, 0);
        jam.run(1_000);
        jam.join(0);
        in_step(&mut jam, settle_ms, 4_000, 2.5, 5.0);
        jam.host.engine.seek(35_000);
        in_step(&mut jam, 650, 6_000, 2.5, 5.0);
        assert_eq!(jam.guests[0].rig.card.0.lock().resumes, 3, "one correction, then the seek");
        assert_eq!(jam.guests[0].rig.engine.status().underruns, 0);
    }
}

/// An output that says it holds less than it does at first (an Android track before its first timestamp):
/// what it says steps by its 80 ms delay a while after it starts. The guest waits for it to settle, then
/// catches up in the queued audio without starting again.
#[test]
fn a_guest_whose_output_settles_late_slips_rather_than_restarts() {
    let a = song(60.0, 1, None);
    for unsure_ms in [300, 3_000] {
        let mut jam = Jam::new(&[("a", &a)], None, Settings::default(), &two_ways()[..1]);
        {
            let mut card = jam.guests[0].rig.card.0.lock();
            card.delay_ns = 80_000_000;
            card.unsure_ns = unsure_ms * 1_000_000;
        }
        jam.host.engine.play_at(0, 0);
        jam.run(1_000);
        jam.join(0);
        let settle = if unsure_ms == 300 { 1_400 } else { 7_500 };
        in_step(&mut jam, settle, 31_000 - settle, 2.5, 5.0);
        assert_eq!(jam.guests[0].rig.card.0.lock().resumes, 1, "unsure {unsure_ms} ms: started once");
        assert_eq!(jam.guests[0].rig.engine.status().underruns, 0);
    }
}

/// A host that says it plays before its output does (a sound card starting) puts its place right once it
/// is heard: its guests, just started themselves, are in step again within a second.
#[test]
fn guests_follow_a_host_that_puts_its_start_right() {
    let (a, b) = (song(60.0, 1, None), song(60.0, 2, None));
    let mut jam = Jam::joined(&[("a", &a), ("b", &b)], None, Settings::default(), &two_ways(), 0);
    in_step(&mut jam, 2_000, 1_000, 2.5, 5.0);
    jam.host.engine.pause();
    jam.run(1_000);
    {
        let mut card = jam.host.card.0.lock();
        card.delay_ns = 170_000_000;
        card.unsure_ns = 400_000_000;
    }
    jam.host.engine.next();
    jam.host.engine.play();
    in_step(&mut jam, 1_500, 3_000, 2.5, 5.0);
}

#[test]
fn a_held_ending_does_not_start_the_host_clock_before_the_output() {
    let (a, b) = (song(30.0, 1, None), song(40.0, 2, None));
    let rig = Rig::new(&[("a", &a), ("b", &b)], Some(mix(20_000, 4.0, 1.0, 0.0)), Settings::default());
    rig.card.0.lock().delay_ns = 100_000_000;
    rig.engine.play_at(0, 18_000);
    rig.run(70);
    let waiting = rig.engine.status();
    assert!(waiting.buffering, "{waiting:?}");
    rig.run(200);
    assert!(rig.engine.status().runs_now());
}

#[test]
fn the_previous_songs_buffer_does_not_start_the_next_song() {
    let a = song(35.0, 1, None);
    let rig = Rig::new(&[("a", &a), ("b", &a), ("c", &a)], None, Settings::default());
    rig.card.0.lock().holds_ns = 1_000_000_000;
    rig.engine.play_at(0, 0);
    rig.run(2_000);
    assert!(!rig.engine.status().buffering);
    rig.net.stalled_until.store(rig.now_ns() + 500_000_000, Ordering::Relaxed);
    rig.engine.play_at(2, 0);
    rig.run(60);
    let fading = rig.engine.status();
    assert!(fading.switching && !fading.runs_now());
    assert_eq!((fading.index, fading.position_ms), (Some(2), 0));
    rig.run(190);
    let waiting = rig.engine.status();
    assert_eq!(waiting.index, Some(2));
    assert!(waiting.buffering, "{waiting:?}");
    rig.run(1_500);
    assert!(rig.engine.status().runs_now());
}

/// A host skips to a song and seeks in it while the bytes are slow to come and its card is slow to sound:
/// it says it plays once each is heard and not before, as its guests start at that word.
#[test]
fn a_host_says_it_plays_only_once_its_new_place_is_heard() {
    let (a, b) = (song(60.0, 1, None), song(60.0, 2, None));
    let mut jam = Jam::new(&[("a", &a), ("b", &b)], None, Settings::default(), &two_ways()[..1]);
    jam.host.card.0.lock().delay_ns = 100_000_000;
    jam.host.engine.play_at(0, 0);
    jam.run(1_000);
    jam.join(0);
    in_step(&mut jam, 2_000, 1_000, 2.5, 5.0);
    let plays = |jam: &mut Jam| {
        let said = |jam: &Jam| jam.host.engine.status();
        let (mut was, mut plays) = (true, 0);
        for _ in 0..300 {
            jam.run(5);
            let s = said(jam);
            let now = s.state == nori_engine::State::Playing && !s.buffering;
            plays += (now && !was) as i32;
            was = now;
        }
        plays
    };
    for slow_ms in [0, 60, 300] {
        for seek in [false, true] {
            jam.host.net.stalled_until.store(jam.now_ns() + slow_ms * 1_000_000, Ordering::Relaxed);
            if seek {
                jam.host.engine.seek(30_000);
            } else {
                jam.host.engine.play_at(1, 0);
            }
            assert_eq!(plays(&mut jam), 1, "{slow_ms} ms, {}", if seek { "a seek" } else { "a skip" });
            in_step(&mut jam, 500, 1_000, 2.5, 5.0);
        }
    }
}

/// A jam's music goes to another of its host's devices, whose guests hear it on meanwhile: that one starts where
/// they are by then, however slow its song is to come and its card to sound, and says it plays only once it is
/// heard. From then on it plays by itself.
#[test]
fn a_device_taking_a_jams_music_starts_where_the_guests_are() {
    let a = song(60.0, 1, None);
    // The last as a browser's: its card is made once music is there to play, and reads its clock wrong at first.
    for (slow_ms, delay_ms, guesses_ms, card_ms) in [(0, 0, 0, 0), (0, 150, 0, 0), (600, 0, 0, 0), (2_000, 40, 0, 0), (0, 0, 900, 0), (0, 20, 700, 400)] {
        for parked in [false, true] {
            let case = format!("{slow_ms} ms to come, {delay_ms} ms to sound, a card that guesses for {guesses_ms} ms, made after {card_ms} ms, parked {parked}");
            let host = Rig::new(&[("a", &a)], None, Settings::default());
            host.run(500);
            let from = host.now_ns();
            {
                let mut card = host.card.0.lock();
                (card.delay_ns, card.start_latency_us, card.guesses_until_ns) = (delay_ms * 1_000_000, delay_ms as u64 * 1_000, from + guesses_ms * 1_000_000);
            }
            host.net.stalled_until.store(from + slow_ms * 1_000_000, Ordering::Relaxed);
            // At 20 s now, for whoever hears it.
            *host.runs_on.lock() = Some((20_000, from));
            if parked {
                host.engine.park_at(0, 20_000);
                host.engine.play();
            } else {
                host.engine.play_at(0, 20_000);
            }
            let there = |ns: i64| 20_000.0 + (ns - from) as f64 / 1e6;
            let mut gaps = Gaps::default();
            let mut said = None;
            for step in 0..900 {
                host.run(5);
                if card_ms > 0 && step == card_ms / 5 {
                    host.engine.set_card(Box::new(host.card.clone()), None, false);
                    // Observe the completed switch at the same instant, before the card keeps time.
                    host.run(0);
                    assert!(host.engine.status().buffering, "{case}: changing the card must not end loading");
                }
                let (ns, s) = (host.now_ns(), host.engine.status());
                assert_eq!(s.state, nori_engine::State::Playing, "{case}: on its way, it plays");
                if !s.buffering && said.is_none() {
                    said = Some(ns);
                }
                if let Some(heard) = host.card.place_at(ns, there(ns)) {
                    let said = said.unwrap_or_else(|| panic!("{case}: heard and not said"));
                    // As it fades in the sawtooth can't be read.
                    if ns - said >= 50_000_000 {
                        gaps.0.push(heard - there(ns));
                    }
                }
                if let Some((_, says)) = host.followed(ns).filter(|_| said.is_some()) {
                    assert!((says - there(ns)).abs() < 6.0, "{case}: says {says:.0} at {:.0}", there(ns));
                }
            }
            eprintln!("{case}: {gaps}, {} ms until it was heard", said.map_or(0, |at| (at - from) / 1_000_000));
            assert!(gaps.within(300, 3.0, 6.0), "{case}: {gaps}");
            assert_eq!(host.card.0.lock().resumes, 1, "{case}: one start");
            let loaded: Vec<i64> = host.events.lock().iter().filter(|(_, e)| matches!(e, Event::Buffering(false))).map(|e| e.0).collect();
            assert!(matches!(loaded[..], [at] if Some(at) <= said), "{case}: loading until it is heard, once: {loaded:?}, {said:?}");
            assert!(!host.events.lock().iter().any(|(_, e)| matches!(e, Event::Following(Some(_)))), "{case}: it follows no one");
            // Its own player: a seek is obeyed.
            host.engine.seek(5_000);
            host.run(1_000);
            let at = host.followed(host.now_ns()).expect("said").1;
            assert!((5_500.0..6_100.0).contains(&at), "{case}: at {at:.0} ms");
        }
    }
}

/// Pressed while the music handed here is still on its way: each button does what it says, once.
#[test]
fn a_press_before_handed_music_is_heard_is_obeyed() {
    let (a, b) = (song(60.0, 1, None), song(60.0, 2, None));
    let handed = || {
        let host = Rig::new(&[("a", &a), ("b", &b)], None, Settings::default());
        host.run(500);
        host.net.stalled_until.store(host.now_ns() + 1_000_000_000, Ordering::Relaxed);
        *host.runs_on.lock() = Some((20_000, host.now_ns()));
        host.engine.play_at(0, 20_000);
        host.run(100);
        host
    };
    let after = |host: &Rig| {
        host.run(2_500);
        let (index, ms) = host.followed(host.now_ns()).expect("said");
        (host.engine.status().state, index, ms as i64)
    };
    for toggle in [false, true] {
        let host = handed();
        if toggle { host.engine.toggle() } else { host.engine.pause() }
        let (state, index, ms) = after(&host);
        assert_eq!((state, index), (nori_engine::State::Paused, 0));
        assert!((20_000..20_600).contains(&ms), "paused at {ms}");
        assert!(host.card.0.lock().heard.is_empty(), "and silent");
        host.engine.play();
        let (state, _, later) = after(&host);
        assert!(state == nori_engine::State::Playing && (ms + 2_000..ms + 2_600).contains(&later), "plays on from there: {later}");
    }
    let host = handed();
    host.engine.seek(40_000);
    let (state, index, ms) = after(&host);
    assert!(state == nori_engine::State::Playing && index == 0 && (41_000..42_600).contains(&ms), "sought: {state:?} {ms}");
    let host = handed();
    host.engine.next();
    let (state, index, ms) = after(&host);
    assert!(state == nori_engine::State::Playing && index == 1 && ms < 2_600, "next: {state:?} {index} {ms}");
    let host = handed();
    host.engine.play();
    let (state, index, ms) = after(&host);
    assert!(state == nori_engine::State::Playing && index == 0 && (22_500..22_700).contains(&ms), "a play changes nothing: {state:?} {ms}");
}

/// Guests whose cards play a little fast or slow against their clocks (each its own crystal), for five
/// minutes of steady playback: each starts once, never runs dry, never writes again what its output
/// holds (each time it would, a phone's deep track drops what it holds), and stays within a few ms of the
/// host. One holds ten seconds, as a phone's track does with the screen off, and misreads its delay by
/// 150 ms now and then (an emulator's latency estimate jumping).
#[test]
fn guests_with_drifting_cards_stay_in_step_for_minutes() {
    let a = song(360.0, 1, None);
    let mut jam = Jam::new(&[("a", &a)], None, Settings::default(), &two_ways());
    {
        let mut card = jam.guests[0].rig.card.0.lock();
        (card.ppm, card.holds_ns, card.spike_every_s, card.spike_ns) = (300.0, 10_000_000_000, 23, 150_000_000);
    }
    jam.guests[1].rig.card.0.lock().ppm = -150.0;
    jam.host.engine.play_at(0, 0);
    jam.run(1_000);
    jam.join(0);
    jam.join(1);
    // Until a correction made after the drift is learned (eight seconds) is heard through the deep card.
    jam.run(30_000);
    // Five minutes, each guest read every other five seconds.
    let mut gaps = [Gaps::default(), Gaps::default()];
    for _ in 0..30 {
        for (g, gaps) in gaps.iter_mut().enumerate() {
            gaps.0.extend(jam.gaps(g, 5_000).0);
        }
    }
    for (g, gaps) in gaps.iter().enumerate() {
        let rig = &jam.guests[g].rig;
        let logs = rig.logs.lock();
        let starts = logs.iter().filter(|l| l.starts_with("following: Start")).count();
        let slips = logs.iter().filter(|l| l.starts_with("following: Slip")).count();
        // Once, at most, as the start settles.
        let rewritten = logs.iter().filter(|l| l.starts_with("the track changes")).count();
        let underruns = rig.engine.status().underruns;
        eprintln!("guest {g}: {gaps}; {starts} starts, {slips} slips, {rewritten} written again, {underruns} underruns");
        assert_eq!((starts, underruns), (1, 0), "guest {g}: started once, never ran dry");
        assert!(rewritten <= 1, "guest {g}: written again {rewritten} times");
        assert!(gaps.within(2_500, 1.5, 3.0), "guest {g}: {gaps}");
    }
}

/// A host's place run on past the end of its song (its word on the next one late): the guest plays on
/// into the next song as the host does, and stays there.
#[test]
fn a_guest_follows_its_host_past_the_end_of_a_song() {
    let (a, b) = (song(10.0, 1, None), song(30.0, 2, None));
    let guest = Rig::new(&[("a", &a), ("b", &b)], None, Settings::default());
    guest.engine.follow(Some(Lead { clock_rate: 1.0, preparing: false, fade_us: 0, index: 0, ms: 6_000.0, ago_us: 0, there_us: 0, rate: 1.0, playing: true, speed: 1.0, pitch: 1.0, mix: None,
        mix_place: None,
    }));
    guest.run(10_000);
    let starts = || guest.logs.lock().iter().filter(|l| l.starts_with("following: Start")).count();
    let before = starts();
    for _ in 0..40 {
        guest.run(100);
        assert_eq!(guest.engine.status().index, Some(1), "on b, past a's end");
    }
    assert_eq!(starts(), before, "not started again: {:?}", guest.logs.lock().iter().filter(|l| l.starts_with("following")).collect::<Vec<_>>());
}

/// The same past the end of the host's last song: the guest's queue ends with the host's, and it waits
/// for the host's word rather than starting the end again and again.
#[test]
fn a_guest_ends_with_its_hosts_queue() {
    let (a, b) = (song(10.0, 1, None), song(10.0, 2, None));
    let guest = Rig::new(&[("a", &a), ("b", &b)], None, Settings::default());
    guest.engine.follow(Some(Lead { clock_rate: 1.0, preparing: false, fade_us: 0, index: 1, ms: 6_000.0, ago_us: 0, there_us: 0, rate: 1.0, playing: true, speed: 1.0, pitch: 1.0, mix: None,
        mix_place: None }));
    guest.run(20_000);
    let starts = guest.logs.lock().iter().filter(|l| l.starts_with("following: Start")).count();
    assert_eq!(starts, 1, "started once: {:?}", guest.logs.lock().iter().filter(|l| l.starts_with("following")).collect::<Vec<_>>());
    assert_ne!(guest.engine.status().state, nori_engine::State::Playing, "the music is over");
}

#[test]
fn a_pause_cancels_a_guest_starting_a_mix() {
    let (a, b) = (song(30.0, 1, None), song(40.0, 2, None));
    for (local, hold_ms, downloaded) in [(false, 0, false), (true, 0, false), (false, 10_000, false), (true, 10_000, false), (false, 0, true), (true, 0, true)] {
        let mut jam = Jam::new(&[("a", &a), ("b", &b)], Some(mix(20_000, 4.0, 1.0, 0.0)), Settings::default(), &two_ways()[..1]);
        jam.guests[0].rig.card.0.lock().holds_ns = hold_ms * 1_000_000;
        jam.guests[0].rig.net.downloaded.store(downloaded, Ordering::Relaxed);
        jam.host.engine.play_at(0, 18_000);
        jam.run(2_500);
        assert!(jam.host.engine.status().mixing);
        jam.join(0);
        jam.run(100);
        if local { jam.guests[0].rig.engine.pause(); } else { jam.host.engine.pause(); }
        jam.run(1_000);
        assert!(jam.guests[0].rig.card.0.lock().heard.is_empty(), "local={local}, hold={hold_ms}: a cancelled start must remain silent: {:?}", jam.guests[0].rig.logs.lock());
        if local { jam.guests[0].rig.engine.play(); } else { jam.host.engine.play(); }
        jam.run(800);
        let samples = jam.guests[0].rig.card.left_before(jam.now_ns(), 441).unwrap_or_else(|| panic!("local={local}, hold={hold_ms}, downloaded={downloaded}: the resumed guest plays: {:?}", jam.guests[0].rig.logs.lock()));
        assert!(samples.iter().map(|s| s * s).sum::<f32>() > 0.01, "local={local}, hold={hold_ms}: resuming must be audible");
    }
}

#[test]
fn mix_clocks_advance_at_their_own_rates() {
    let at = nori_time::Moment::now();
    let status = nori_engine::Status {
        state: nori_engine::State::Playing,
        at,
        position_ms: 2_000,
        pace: 1.04,
        mix_position_ms: 28_000,
        speed: 1.0,
        ..Default::default()
    };
    let now = at + Duration::from_secs(1);
    assert_eq!(status.positions_at(now, false), (3_039, 29_000));
    assert_eq!(status.positions_at(now, true), (2_000, 28_000));
    let paused = nori_engine::Status {
        state: nori_engine::State::Paused,
        ..status
    };
    assert_eq!(paused.positions_at(now, false), (2_000, 28_000));
}

#[test]
fn the_position_holds_while_a_start_is_not_heard() {
    let status = nori_engine::Status {
        state: nori_engine::State::Playing,
        at: nori_time::Moment::now() - Duration::from_secs(1),
        position_ms: 0,
        buffering: true,
        ..Default::default()
    };
    assert_eq!(status.position_now(), 0);
}

#[test]
fn a_guest_finishes_only_the_unheard_part_of_the_host_pause() {
    let a = song(30.0, 1, None);
    let mut jam = Jam::joined(&[("a", &a)], None, Settings::default(), &two_ways()[..1], 0);
    jam.run(2_000);
    let guest = &jam.guests[0].rig;
    let heard = guest.card.0.lock().heard.len();
    guest.engine.follow(Some(Lead {
        index: 0, ms: 1_940.0, clock_rate: 1.0, ago_us: 60_000, there_us: 1_940_000, rate: 1.0,
        playing: false, preparing: false, fade_us: 240_000, speed: 1.0, pitch: 1.0, mix: None, mix_place: None,
    }));
    guest.run(500);
    let extra = guest.card.0.lock().heard.len() - heard;
    let ms = extra * 1_000 / (2 * RATE as usize);
    assert!((170..=190).contains(&ms), "expected 180 ms of the host fade, heard {ms} ms");
    assert_eq!(guest.engine.status().state, nori_engine::State::Paused);
}

#[test]
fn a_host_pause_uses_no_guest_fade() {
    let a = song(30.0, 1, None);
    let mut jam = Jam::new(&[("a", &a)], None, Settings::default(), &two_ways()[..1]);
    jam.guests[0].rig.engine.set_settings(Settings {
        fade_ms: 1_600,
        ..Settings::default()
    });
    jam.host.engine.play_at(0, 0);
    jam.run(1_000);
    jam.join(0);
    jam.run(2_000);
    let heard = jam.guests[0].rig.card.0.lock().heard.len();
    jam.host.engine.pause();
    jam.run(1_000);
    let extra = jam.guests[0].rig.card.0.lock().heard.len() - heard;
    assert!(
        extra < RATE as usize * 2 / 2,
        "the guest added its own fade: {extra} samples after the host paused"
    );
    assert_eq!(
        jam.guests[0].rig.engine.status().state,
        nori_engine::State::Paused
    );
}

#[test]
fn a_guest_resuming_a_mix_accounts_for_its_output_delay() {
    let (a, b) = (song(30.0, 1, None), song(40.0, 2, None));
    let mut jam = Jam::new(&[("a", &a), ("b", &b)], Some(mix(20_000, 4.0, 1.0, 0.0)), Settings::default(), &two_ways()[..1]);
    {
        let mut card = jam.guests[0].rig.card.0.lock();
        card.start_latency_us = 100_000;
        card.delay_ns = 100_000_000;
    }
    jam.host.engine.play_at(0, 12_000);
    jam.run(1_000);
    jam.join(0);
    jam.run(7_500);
    assert!(jam.host.engine.status().mixing && jam.guests[0].rig.engine.status().mixing);
    jam.host.engine.pause();
    jam.run(1_000);
    assert_eq!(jam.guests[0].rig.engine.status().state, nori_engine::State::Paused);
    jam.host.engine.play();
    jam.run(1_000);
    assert!(jam.host.engine.status().mixing && jam.guests[0].rig.engine.status().mixing);
    let lag = behind_ms(&jam.host.card, &jam.guests[0].rig.card, jam.now_ns())
        .expect("the resumed blend reaches both listeners within 20 ms");
    assert!(lag.abs() <= 5.0, "the resumed mix is {lag} ms behind");
}

#[test]
fn guests_resume_a_paused_mix() {
    let (a, b) = (song(30.0, 1, None), song(40.0, 2, None));
    for (hold_ms, downloaded, pause_after) in [(0,  false, 7_500),
        (10_000, false, 7_500),
        (0, true, 7_500),
        (10_000, true, 7_500),
        (0, false, 9_500), (10_000, false, 9_500), (0, true, 9_500), (10_000, true, 9_500),
    ] {
        let mut jam = Jam::new(&[("a", &a), ("b", &b)], Some(mix(20_000, 4.0, 1.0, 0.0)), Settings::default(), &two_ways()[..1]);
        jam.guests[0].rig.card.0.lock().holds_ns = hold_ms * 1_000_000;
        jam.guests[0].rig.net.downloaded.store(downloaded, Ordering::Relaxed);
        jam.host.engine.play_at(0, 12_000);
        jam.run(1_000);
        jam.join(0);
        jam.run(pause_after);
        assert!(jam.host.engine.status().mixing && jam.guests[0].rig.engine.status().mixing);
        jam.host.engine.pause();
        jam.run(1_000);
        assert_eq!(jam.guests[0].rig.engine.status().state, nori_engine::State::Paused);
        jam.host.engine.play();
        jam.run(800);
        assert!(
            jam.host.engine.status().mixing && jam.guests[0].rig.engine.status().mixing,
            "pause after {pause_after}: both sides resume the mix"
        );
        let samples = jam.guests[0].rig.card.left_before(jam.now_ns(), 441).expect("the resumed mix reaches the guest's output");
        assert!(samples.iter().map(|s| s * s).sum::<f32>() > 0.01, "hold={hold_ms}, downloaded={downloaded}: the guest resumes before the next song");
        let mut gaps = Gaps::default();
        for _ in 0..20 {
            jam.run(100);
            gaps.0.extend(behind_ms(&jam.host.card, &jam.guests[0].rig.card, jam.now_ns()));
        }
        assert!(gaps.within(10, 2.5, 5.0), "hold={hold_ms}, downloaded={downloaded}: the resumed mix stays in phase: {gaps}; {:?}", jam.guests[0].rig.logs.lock());
    }
}

/// The clock stands still while a song's bytes come in, however long the machine takes to fetch them:
/// a mix sounds the same whether each read is instant or waits its turn on another thread.
#[test]
fn a_mix_is_heard_the_same_however_slowly_bytes_come() {
    let (a, b) = (song(30.0, 1, None), song(40.0, 2, None));
    let heard = |slow: bool| {
        let rig = Rig::new(&[("a", &a), ("b", &b)], Some(mix(20_000, 4.0, 1.0, 0.0)), Settings::default());
        let turns = slow.then(|| Arc::new(Turns::default()));
        *rig.net.turns.lock() = turns.clone();
        let server = turns.clone().map(|t| std::thread::spawn(move || t.serve()));
        rig.engine.play_at(0, 12_000);
        rig.run(14_000);
        assert!(rig.logs.lock().iter().any(|l| l.starts_with("mixing: the next track arrived")), "{:?}", rig.logs.lock());
        let logs = rig.logs.lock().clone();
        let p = rig.card.0.lock();
        let got = (p.heard.clone(), p.pulls.clone(), logs);
        if let (Some(t), Some(server)) = (turns, server) {
            t.stop();
            server.join().unwrap();
        }
        got
    };
    let (fast, slow) = (heard(false), heard(true));
    assert_eq!(fast.2, slow.2, "the same log");
    assert_eq!(fast.1, slow.1, "the same pulls");
    assert!(fast.0 == slow.0, "the same sound");
}

/// A song asked to play that cannot even be opened stops the play, saying so, as one failing later does.
#[test]
fn a_song_that_cannot_open_stops_the_play() {
    let a = song(10.0, 1, None);
    let rig = Rig::new(&[("a", &a)], None, Settings::default());
    rig.net.downloaded.store(true, Ordering::Relaxed);
    std::fs::remove_file(rig.net.dir.join("a.wav")).unwrap();
    rig.engine.play_at(0, 0);
    rig.run(1_000);
    let events = rig.events.lock();
    assert!(events.iter().any(|(_, e)| matches!(e, Event::Error { .. })), "{events:?}");
    assert!(events.iter().any(|(_, e)| matches!(e, Event::Stopped { .. })), "{events:?}");
    assert_eq!(rig.engine.status().state, nori_engine::State::Paused, "{events:?}");
}

#[test]
fn a_pause_reports_the_place_that_stopped() {
    let a = song(20.0, 1, None);
    for (fade_ms, cut_short) in [(0, false), (150, false), (1_500, true)] {
        let rig = Rig::new(&[("a", &a)], None, Settings { fade_ms, ..Settings::default() });
        rig.engine.play_at(0, 0);
        rig.run(2_037);
        rig.engine.pause();
        rig.run(0);
        assert_eq!(rig.said.lock().last().expect("a report").3, 0.0, "a remote sees the pause at once");
        if cut_short {
            rig.run(210);
            rig.engine.pause_now();
        }
        rig.run(500);
        let (_, _, ms, pace, _) = *rig.said.lock().last().expect("the pause is reported");
        assert_eq!(pace, 0.0);
        // The fade changes the sawtooth's amplitude. Count the frames the card played instead.
        let card = rig.card.0.lock();
        let &(at, frame) = card.pulls.last().expect("played");
        let heard = frame as f64 * 1000.0 / RATE as f64 + (card.paused_ns - at) as f64 / 1e6;
        assert!((heard - ms as f64).abs() < 3.0, "with a {fade_ms} ms fade the remote got {ms} ms, the output stopped at {heard:.1} ms");
    }
}

/// The place said as a jump is made is ahead of what is heard by the output's delay, and an output that
/// has only just started does not know its delay yet. A device showing this one's lyrics and seek bar is
/// put right within two seconds, listening along or not, and not only once the output next wants music.
#[test]
fn a_jump_is_followed_to_where_it_is_heard() {
    let (a, b) = (song(60.0, 1, None), song(60.0, 2, None));
    for along in [true, false] {
        for (delay_ms, holds_ms, unsure_ms) in [(150, 0, 400), (40, 2_000, 0), (80, 2_000, 400)] {
            for jump in ["seek", "next", "resume"] {
                let rig = Rig::new(&[("a", &a), ("b", &b)], None, Settings::default());
                rig.along.store(along, Ordering::Relaxed);
                {
                    let mut c = rig.card.0.lock();
                    (c.delay_ns, c.holds_ns, c.unsure_ns) = (delay_ms * 1_000_000, holds_ms * 1_000_000, unsure_ms * 1_000_000);
                }
                rig.engine.play_at(0, 0);
                rig.run(3_000);
                let before = rig.said.lock().len();
                match jump {
                    "seek" => {
                        rig.engine.seek(40_000);
                    }
                    "next" => {
                        rig.engine.next();
                    }
                    _ => {
                        rig.engine.pause();
                        rig.run(1_000);
                        rig.engine.play();
                    }
                }
                rig.run(2_000);
                let gaps = rig.follow_for(4_000);
                let what = format!("along {along}, {delay_ms} ms late, {holds_ms} ms deep, after a {jump}");
                assert!(gaps.within(40, 2.0, 5.0), "{what}: {gaps}");
                assert!(rig.said.lock().len() - before <= 5, "{what}: {} words", rig.said.lock().len() - before);
            }
        }
    }
}
