//! Opus transcodes from a server that behaves as Navidrome does, over the test's own core: songs play
//! to their real end, and a cached copy cut short is fetched anew instead of played cut.

use nori_core::ItemKey;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

use common::card::{Card, Pull};
use common::{Stepper, Virtual};
use nori_core::settings::SavedQuality;
use nori_core::Song;
use nori_engine::core::{settings, Analyses, CoreApp, CoreLibrary, CoreQueue};
use nori_engine::{Body, ByteSource, Config, Engine, Event, OpenError, Store};
use parking_lot::Mutex;

use crate::common;
use crate::estimated::{songs, A_SECS};

/// Go's net/http refuses a write crossing the promised length whole; io.Copy writes this much at a time.
const COPY: usize = 32 * 1024;

/// Navidrome. The first request for a transcode transcodes as it sends: no ranges, and with
/// `estimateContentLength` a promised length of `estimate` times the real one, cut at the write that
/// crosses it, or ending short of it with a dropped connection. Later requests come from its transcode
/// cache: the exact length, ranges served. A transcode arrives at `pace` bytes a second of the clock.
struct Navidrome {
    songs: HashMap<String, Arc<Vec<u8>>>,
    estimate: f64,
    pace: Option<(Virtual, usize)>,
    made: Mutex<HashSet<String>>,
    asked: Mutex<Vec<String>>,
}

/// Bytes `at..stop` of a song, then a clean end or a dropped connection; with `paced`, byte n not before
/// n / rate seconds from the start.
struct Sent {
    song: Arc<Vec<u8>>,
    at: usize,
    stop: usize,
    dropped: bool,
    paced: Option<(common::Delivery, i64, usize)>,
}

impl Read for Sent {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.at == self.stop {
            return if self.dropped { Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "unexpected end of stream")) } else { Ok(0) };
        }
        let n = buf.len().min(self.stop - self.at).min(COPY);
        if let Some((delivery, t0, rate)) = &mut self.paced {
            delivery.at(*t0 + ((self.at + n) as u128 * 1_000_000_000 / *rate as u128) as i64);
        }
        buf[..n].copy_from_slice(&self.song[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

fn id_of(url: &str) -> &str {
    url.split("&id=").nth(1).unwrap_or("").split('&').next().unwrap_or("")
}

impl ByteSource for Navidrome {
    fn open(&self, url: &str, from: u64) -> Result<Body, OpenError> {
        let id = id_of(url);
        self.asked.lock().push(id.to_string());
        let song = self.songs.get(id).ok_or("404")?.clone();
        let real = song.len();
        if !self.made.lock().insert(id.to_string()) {
            if from >= real as u64 {
                return Err(OpenError::PastEnd { len: Some(real as u64) });
            }
            return Ok(Body { start: from, len: Some(real as u64), reader: Box::new(Sent { song, at: from as usize, stop: real, dropped: false, paced: None }) });
        }
        let (len, stop, dropped) = if url.contains("estimateContentLength=true") {
            let promised = (real as f64 * self.estimate) as usize;
            (Some(promised as u64), if real > promised { promised / COPY * COPY } else { real }, true)
        } else {
            (None, real, false)
        };
        let paced = self.pace.as_ref().map(|(clock, rate)| (clock.delivery(), clock.now_ns(), *rate));
        Ok(Body { start: 0, len, reader: Box::new(Sent { song, at: 0, stop, dropped, paced }) })
    }
}

/// The phone's media3 stream cache in front of the network, keyed by song: it holds `held` (a copy cut
/// short) until told to forget it.
struct Media3 {
    net: Arc<Navidrome>,
    held: Mutex<HashMap<String, Vec<u8>>>,
    forgot: Mutex<Vec<String>>,
}

impl ByteSource for Media3 {
    fn open(&self, url: &str, from: u64) -> Result<Body, OpenError> {
        let Some(copy) = self.held.lock().get(id_of(url)).cloned() else { return self.net.open(url, from) };
        let len = copy.len();
        if from >= len as u64 {
            return Err(OpenError::PastEnd { len: Some(len as u64) });
        }
        Ok(Body { start: from, len: Some(len as u64), reader: Box::new(Sent { song: Arc::new(copy), at: from as usize, stop: len, dropped: false, paced: None }) })
    }

    fn forget(&self, url: &str) -> bool {
        self.forgot.lock().push(id_of(url).to_string());
        self.held.lock().remove(id_of(url)).is_some()
    }
}

pub(crate) struct Rig {
    pub(crate) engine: common::Running,
    pub(crate) time: Stepper<Pull>,
    pub(crate) card: Card,
    pub(crate) events: Arc<Mutex<Vec<Event>>>,
    store: Option<Arc<Store>>,
    analyses: Arc<Analyses>,
    _dir: nori_testdir::TempDir,
}

impl Rig {
    /// `a` then `b` streamed as 192 kbps Opus through `bytes`, kept in a stream cache with `store`.
    pub(crate) fn new(bytes: Arc<dyn ByteSource>, store: bool, clock: Virtual) -> Rig {
        Rig::with(bytes, store, clock, |_| {}, |_| {})
    }

    /// [`Rig::new`] with settings and a queue changed before it plays.
    pub(crate) fn with(bytes: Arc<dyn ByteSource>, store: bool, clock: Virtual, prefs: impl FnOnce(&mut nori_core::settings::StoredPrefs), queue: impl FnOnce(&nori_core::Core)) -> Rig {
        let dir = nori_testdir::TempDir::new("transcode");
        let (core, client) = common::own_core(&dir, |p| {
            p.wifi = SavedQuality { bit_rate: 192, format: "opus".into() };
            prefs(p);
        });
        let prefs = core.session.settings.current().unwrap();
        let store = store.then(|| Store::open(dir.join("music"), 256 << 20).unwrap());
        core.session.register(["a", "b"].map(|id| Song { id: id.into(), title: id.into(), duration: if id == "a" { A_SECS } else { 5 }, suffix: "mp3".into(), ..Default::default() }).to_vec());
        core.session.set(vec![ItemKey::own("a"), ItemKey::own("b")], Some(0), false, None);
        queue(&core);
        let analyses = Analyses::of(client.clone());
        let library = CoreLibrary { analyses: analyses.clone(), client, bytes, store: store.clone() };
        let card = Card::new();
        let events = Arc::new(Mutex::new(Vec::new()));
        let seen = events.clone();
        let config = Config { memory_mb: 128, settings: settings(&prefs, Default::default()), ..Config::default() };
        let engine = common::Running(Engine::start_on(library, CoreApp::new(core.session.clone(), analyses.clone()), CoreQueue(core.session.clone()), Box::new(card.clone()), None, config, clock.clone(), move |e| seen.lock().push(e)));
        engine.queue_changed();
        Rig { engine, time: Stepper::new(clock, card.pull.clone()), card, events, store, analyses, _dir: dir }
    }

    /// Steps the clock until `done`, with songs fetched ahead and measured before each step: on a device that
    /// is over long before the next song, but the virtual clock would overtake it.
    pub(crate) fn until_settled(&self, secs: u64, mut done: impl FnMut() -> bool) -> bool {
        self.time.until(Duration::from_secs(secs), || {
            while self.store.as_ref().is_some_and(|s| s.fetching_ahead()) || self.analyses.measuring_as_they_come() {
                self.store.iter().for_each(|s| s.wait_ahead());
                self.analyses.wait_arrivals();
            }
            done()
        })
    }

    /// Plays `a` from `from_ms` until `b` is heard; returns the seconds of `a`'s 440 Hz heard.
    fn play_a(&self, from_ms: i64) -> f64 {
        self.play_a_then(from_ms, || {})
    }

    /// [`Rig::play_a`], doing `then` once a has started.
    pub(crate) fn play_a_then(&self, from_ms: i64, then: impl FnOnce()) -> f64 {
        let (before, seen) = (self.card.heard.lock().len(), self.events.lock().len());
        self.engine.play_at(0, from_ms);
        let a = |e: &Event| matches!(e, Event::Song { id, .. } if id.id == "a");
        assert!(self.time.until(Duration::from_secs(10), || self.events.lock().iter().skip(seen).any(a)), "a came: {:?}", self.events.lock());
        then();
        let b = |e: &Event| matches!(e, Event::Song { id, .. } if id.id == "b");
        assert!(self.time.until(Duration::from_secs(A_SECS as u64 + 30), || self.events.lock().iter().skip(seen).any(b)), "b came: {:?}", self.events.lock());
        let failed: Vec<Event> = self.events.lock().iter().filter(|e| matches!(e, Event::Error { .. } | Event::Stopped { .. })).cloned().collect();
        assert!(failed.is_empty(), "{failed:?}");
        let rate = self.card.format().expect("opened").rate as usize;
        let left: Vec<f32> = self.card.heard.lock()[before..].iter().step_by(2).copied().collect();
        // 440 Hz crosses zero 88 times a tenth of a second.
        let tenths = left.chunks_exact(rate / 10).filter(|w| w.windows(2).filter(|p| (p[0] < 0.0) != (p[1] < 0.0)).count().abs_diff(88) <= 4).count();
        tenths as f64 / 10.0
    }
}

fn navidrome(estimate: f64, pace: Option<(Virtual, usize)>) -> Option<Arc<Navidrome>> {
    let [a, b, _] = songs()?;
    Some(Arc::new(Navidrome { songs: HashMap::from([("a".into(), a.clone()), ("b".into(), b.clone())]), estimate, pace, made: Mutex::default(), asked: Mutex::default() }))
}

#[test]
fn transcode_plays_to_its_end() {
    for estimate in [0.9, 1.1] {
        let Some(net) = navidrome(estimate, None) else { return };
        let rig = Rig::new(net.clone(), true, Virtual::default());
        let heard = rig.play_a(0);
        assert!(heard >= A_SECS as f64 - 0.1, "all of a (estimate {estimate}): {heard} s");
        let kept = std::fs::metadata(rig.store.as_ref().unwrap().peek("a\u{1f}test:192opus").expect("a cached")).unwrap().len();
        assert_eq!(kept, net.songs["a"].len() as u64, "the whole of a cached (estimate {estimate})");
        let asked = net.asked.lock().len();
        assert!(rig.play_a(0) >= A_SECS as f64 - 0.1, "all of a again (estimate {estimate})");
        assert!(!net.asked.lock()[asked..].contains(&"a".to_string()), "a played from the cache (estimate {estimate})");
    }
}

#[test]
fn seek_ahead_of_a_transcode_lands() {
    // The transcode arrives at twice real time, without a length; the place asked for is heard once
    // it came, and a plays on to its end.
    let Some([a, ..]) = songs() else { return };
    let clock = Virtual::default();
    let net = navidrome(1.0, Some((clock.clone(), a.len() * 2 / A_SECS as usize))).expect("songs made");
    let rig = Rig::new(net, false, clock);
    let t0 = rig.time.clock.now_ns();
    let heard = rig.play_a(A_SECS as i64 * 1000 - 10_000);
    assert!((9.9..=10.5).contains(&heard), "the last ten seconds of a: {heard} s");
    let took = (rig.time.clock.now_ns() - t0) as f64 / 1e9;
    assert!(took < 42.0, "heard once it came (25 s) with a little ahead, and played (10 s): {took} s");
}

#[test]
fn cut_copy_fetched_anew() {
    // The stream cache's copy of a, cut where a server's estimate ended it: a plays whole, and the cache
    // keeps the whole song after.
    let Some(net) = navidrome(1.0, None) else { return };
    let a = net.songs["a"].clone();
    let cut = &a[..a.len() * 9 / 10];
    let rig = Rig::new(net.clone(), true, Virtual::default());
    let store = rig.store.clone().unwrap();
    let mut w = store.writer("a\u{1f}test:192opus").unwrap();
    assert!(w.write(0, cut) && w.finish(cut.len() as u64));
    assert!(rig.play_a(0) >= A_SECS as f64 - 0.1, "all of a");
    assert_eq!(std::fs::read(store.peek("a\u{1f}test:192opus").expect("a cached")).unwrap(), *a, "the cut copy replaced");
    drop(rig);

    // The same in the phone's cache in front of the network.
    let media3 = Arc::new(Media3 { net, held: Mutex::new(HashMap::from([("a".into(), cut.to_vec())])), forgot: Mutex::default() });
    let rig = Rig::new(media3.clone(), false, Virtual::default());
    assert!(rig.play_a(0) >= A_SECS as f64 - 0.1, "all of a");
    assert_eq!(*media3.forgot.lock(), ["a"], "the cut copy forgotten once");
}

/// The phone's media3 cache as nori's bridge to it answers: songs served from any byte, and every
/// forget answered as done, the copy written again as it is fetched anew.
struct Phone {
    songs: HashMap<String, Arc<Vec<u8>>>,
    forgot: Mutex<Vec<String>>,
}

impl ByteSource for Phone {
    fn open(&self, url: &str, from: u64) -> Result<Body, OpenError> {
        let song = self.songs.get(id_of(url)).ok_or("404")?.clone();
        let len = song.len();
        if from >= len as u64 {
            return Err(OpenError::PastEnd { len: Some(len as u64) });
        }
        Ok(Body { start: from, len: Some(len as u64), reader: Box::new(Sent { song, at: from as usize, stop: len, dropped: false, paced: None }) })
    }

    fn forget(&self, url: &str) -> bool {
        self.forgot.lock().push(id_of(url).to_string());
        true
    }
}

#[test]
fn webm_seek_lands_in_its_cached_copy() {
    // YouTube's WebM Opus, whole in the phone's cache: a seek while it plays is heard from where it
    // lands, and the copy is kept.
    let Some([_, b, _]) = songs() else { return };
    let input = format!("sine=frequency=440:sample_rate=48000:duration={A_SECS}");
    let a = common::ffmpeg_cached("webm", &[], None, &["-f", "lavfi", "-i", &input, "-ac", "2", "-c:a", "libopus", "-b:a", "192k"]).expect("ffmpeg made a.webm");
    let phone = Arc::new(Phone { songs: HashMap::from([("a".into(), Arc::new(a)), ("b".into(), b.clone())]), forgot: Mutex::default() });
    let rig = Rig::new(phone.clone(), false, Virtual::default());
    // play_a_then counts the whole tone. Including the first five seconds in the
    // last ten hid a seek that jumped ahead by an entire five-second cluster.
    let mut before_seek = 0.0;
    let heard = rig.play_a_then(0, || {
        assert!(rig.time.until(Duration::from_secs(20), || rig.card.heard.lock().len() >= 5 * 48_000 * 2), "a plays");
        before_seek = rig.card.heard.lock().len() as f64 / (48_000 * 2) as f64;
        rig.engine.go_to(0, A_SECS as i64 * 1000 - 10_000);
    });
    let tail = heard - before_seek;
    assert!((9.5..=10.5).contains(&tail), "the last ten seconds of a: {tail} s");
    assert!(phone.forgot.lock().is_empty(), "the copy kept: {:?}", phone.forgot.lock());
}
