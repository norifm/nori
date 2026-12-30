//! Each song crosses the network once with AutoMix measuring ahead: songs fetched ahead
//! ([`nori_engine::ahead`]) are measured as they arrive, and a song the player takes mid-fetch resumes
//! where the fetch got to.

use crate::common;

use nori_core::ItemKey;
use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::sync::Arc;
use std::time::Duration;

use common::card::{Card, Pull};
use common::{Stepper, Virtual};
use nori_core::{Core, Song};
use nori_engine::core::{settings, Analyses, CoreApp, CoreLibrary, CoreQueue, Measurer};
use nori_engine::testing::Still;
use nori_engine::{Body, ByteSource, Config, Engine, Fetching, Store};
use parking_lot::Mutex;


fn beat_wav(seed: u32) -> Vec<u8> {
    common::wav(44_100, &common::beat(220.0 + seed as f64))
}

/// Serves songs by the id in the URL and counts bytes sent. The `slow` song comes 256 KB per read and
/// its first body stops at [`HELD_AT`] (saying so in `held`) until its request is called off: the player
/// took it over from the fetching ahead.
#[derive(Default)]
struct Net {
    files: HashMap<String, Arc<Vec<u8>>>,
    sent: Arc<Mutex<HashMap<String, u64>>>,
    requests: Mutex<Vec<(String, u64)>>,
    slow: Mutex<Option<String>>,
    held: Arc<common::Signal>,
}

/// Where a slow song's first body waits for the player.
const HELD_AT: u64 = 512 << 10;

fn id_of(url: &str) -> String {
    url.split("&id=").nth(1).unwrap_or("").split('&').next().unwrap_or("").to_string()
}

struct Counted {
    id: String,
    inner: Cursor<Arc<Vec<u8>>>,
    sent: Arc<Mutex<HashMap<String, u64>>>,
    slow: bool,
    /// Stops at [`HELD_AT`], says so, and goes on once its request is called off.
    held: Option<(Arc<common::Signal>, Arc<common::Signal>)>,
}

impl Read for Counted {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if let Some((held, off)) = self.held.take_if(|_| self.inner.position() >= HELD_AT) {
            held.bump();
            off.reach(1);
        }
        let want = if self.slow { buf.len().min(256 << 10) } else { buf.len() };
        let data = self.inner.get_ref().clone();
        let at = self.inner.position() as usize;
        let n = want.min(data.len() - at);
        buf[..n].copy_from_slice(&data[at..at + n]);
        self.inner.set_position((at + n) as u64);
        *self.sent.lock().entry(self.id.clone()).or_default() += n as u64;
        Ok(n)
    }
}

impl ByteSource for Net {
    fn open(&self, _url: &str, _from: u64) -> Result<Body, nori_engine::OpenError> {
        unreachable!("asked as a request that may be called off")
    }

    fn open_cancellable(&self, url: &str, _key: Option<&str>, from: u64, cancel: &nori_engine::Cancel) -> Result<Body, nori_engine::OpenError> {
        let id = id_of(url);
        let file = self.files.get(&id).cloned().ok_or("no such song")?;
        self.requests.lock().push((id.clone(), from));
        let len = file.len() as u64;
        let mut inner = Cursor::new(file);
        inner.set_position(from);
        let slow = self.slow.lock().as_deref() == Some(id.as_str());
        let held = (slow && from == 0).then(|| {
            let off = Arc::new(common::Signal::default());
            let o = off.clone();
            cancel.on_cancel(move || o.bump());
            (self.held.clone(), off)
        });
        Ok(Body { start: from, len: Some(len), reader: Box::new(Counted { id, inner, sent: self.sent.clone(), slow, held }) })
    }
}

struct Rig {
    engine: common::Running,
    time: Stepper<Pull>,
    core: Arc<Core>,
    store: Arc<Store>,
    net: Arc<Net>,
    /// Bumped as each song becomes whole in the store.
    whole: Arc<common::Signal>,
    analyses: Arc<Analyses>,
    measurer: Arc<Measurer>,
    ids: Vec<String>,
    _dir: nori_testdir::TempDir,
}

impl Rig {
    fn new(name: &str, ids: &[&str]) -> Rig {
        Rig::made(name, ids, true)
    }

    /// `measures`: songs on the device are measured and listened to, too. Not so on the web.
    fn made(name: &str, ids: &[&str], measures: bool) -> Rig {
        Rig::of(name, ids, measures, |k| (40, "wav", beat_wav(k * 17)))
    }

    /// `song`: how long the song at an index is, s, its suffix and its bytes.
    fn of(name: &str, ids: &[&str], measures: bool, song: impl Fn(u32) -> (u32, &'static str, Vec<u8>)) -> Rig {
        let dir = nori_testdir::TempDir::new(name);
        let (core, client) = common::own_core(&dir, |p| p.auto_mix = nori_core::settings::AutoMixMode::Smooth);
        let prefs = core.session.settings.current().unwrap();
        // Its fetching ahead on a clock that never moves: only the player taking a song over calls its
        // request off.
        let store = Store::open_within(dir.join("music"), 512 << 20, Arc::new(Fetching::timed(Still))).unwrap();
        let whole = Arc::new(common::Signal::default());
        let w = whole.clone();
        store.on_whole(Box::new(move |_| w.bump()));
        let mut net = Net::default();
        let mut songs = Vec::new();
        for (k, id) in ids.iter().enumerate() {
            let (duration, suffix, bytes) = song(k as u32);
            net.files.insert(id.to_string(), Arc::new(bytes));
            songs.push(Song { id: id.to_string(), title: id.to_string(), duration, suffix: suffix.into(), ..Default::default() });
        }
        let net = Arc::new(net);
        core.session.register(songs);
        core.session.set(ids.iter().map(|s| s.to_string()).map(ItemKey::own).collect(), Some(0), false, None);
        let analyses = Analyses::of(client.clone());
        let measurer = Measurer::new(analyses.clone(), store.clone());
        let library = CoreLibrary { client: client.clone(), bytes: net.clone(), store: Some(store.clone()), analyses: analyses.clone() };
        let app = CoreApp::new(core.session.clone(), analyses.clone());
        let app = if measures { app.measuring(measurer.clone()) } else { app };
        let card = Card::new();
        let clock = Virtual::default();
        let engine = common::Running(Engine::start_on(library, app, CoreQueue(core.session.clone()), Box::new(card.clone()), None, Config { memory_mb: 256, settings: settings(&prefs, Default::default()), ..Config::default() }, clock.clone(), |_| {}));
        engine.queue_changed();
        Rig { engine, time: Stepper::new(clock, card.pull.clone()), core, store, net, whole, analyses, measurer, ids: ids.iter().map(|s| s.to_string()).collect(), _dir: dir }
    }

    fn until(&self, secs: u64, mut done: impl FnMut(&Rig) -> bool) -> bool {
        self.time.until(Duration::from_secs(secs), || done(self))
    }

    /// [`Rig::until`] with background fetching and measuring finished before each step: on a device
    /// they finish long before the next song, but the virtual clock would overtake them.
    fn until_settled(&self, secs: u64, mut done: impl FnMut(&Rig) -> bool) -> bool {
        self.time.until(Duration::from_secs(secs), || {
            self.settle();
            done(self)
        })
    }

    /// Blocks until background fetching and measuring are done.
    fn settle(&self) {
        common::settle(&self.store, &self.analyses, &self.measurer);
    }

    fn sent(&self, id: &str) -> u64 {
        self.net.sent.lock().get(id).copied().unwrap_or(0)
    }

    fn len(&self, id: &str) -> u64 {
        self.net.files[id].len() as u64
    }

    fn measured(&self, id: &str) -> bool {
        self.core.analysis_get(ItemKey::own(id)).unwrap().is_some()
    }
}

/// Every song crosses the network once, and those fetched ahead are measured as they come.
#[test]
fn one_fetch_per_song() {
    let rig = Rig::new("one-fetch", &["s1", "s2", "s3", "s4", "s5"]);
    rig.engine.play_at(0, 0);
    // Into the third song: each start fetches the next (loader) and the one after (fetching ahead).
    for song in 1..=2 {
        assert!(rig.until_settled(120, |r| r.engine.status().index == Some(song)), "song {} is heard: {:?}", song + 1, rig.engine.status());
    }
    let then = rig.time.clock.now_ns() + 15_000_000_000;
    assert!(rig.until_settled(20, |r| r.time.clock.now_ns() >= then));
    rig.settle();
    // Two ahead on Wi-Fi: the third song's start fetched the fifth.
    for id in &rig.ids {
        assert_eq!(rig.sent(id), rig.len(id), "{id} crossed the network once: {:?}", rig.net.requests.lock());
        assert!(rig.measured(id), "{id} is measured before its turn");
    }
    // s3-s5 were measured as they arrived; only s1 and s2 may have been read back from disk.
    assert!(rig.analyses.measured_as_they_came() >= 3, "{} measured as they came: {:?}", rig.analyses.measured_as_they_came(), rig.net.requests.lock());
    // The first three come together, where only one song's samples are kept for the rhythm model: the others are read back.
    // s4 and s5 are not: it reads what was kept of their one decoding.
    assert!(rig.measurer.decoded() <= 3, "no song fetched ahead was decoded again from the disk: {}", rig.measurer.decoded());
    let asked: Vec<String> = rig.net.requests.lock().iter().map(|(id, _)| id.clone()).collect();
    for id in ["s3", "s4", "s5"] {
        assert_eq!(asked.iter().filter(|a| *a == id).count(), 1, "{id} in one request, one burst: {asked:?}");
    }
}

/// A song skipped to while it is fetched ahead goes on from where the fetch got to.
#[test]
fn skip_resumes_fetch_ahead() {
    let rig = Rig::new("one-fetch-skip", &["k1", "k2", "k3", "k4"]);
    // k3 is fetched ahead and held part way; the listener skips to it.
    *rig.net.slow.lock() = Some("k3".into());
    rig.engine.play_at(0, 0);
    assert!(rig.until(30, |r| r.engine.status().index == Some(0)), "{:?}", rig.engine.status());
    rig.net.held.reach(1);
    rig.engine.play_at(2, 0);
    assert!(rig.until(120, |r| r.engine.status().index == Some(2) && r.engine.status().position_ms > 5_000), "k3 plays: {:?}", rig.engine.status());
    rig.settle();
    // The rest comes at once, in the same burst.
    rig.whole.until(|_| rig.store.cached("k3\u{1f}test:0").is_some());
    assert_eq!(rig.sent("k3"), rig.len("k3"), "k3 crossed the network once: {:?}", rig.net.requests.lock());
    let k3: Vec<u64> = rig.net.requests.lock().iter().filter(|(id, _)| id == "k3").map(|(_, from)| *from).collect();
    assert!(k3.len() == 2 && k3[0] == 0 && k3[1] > 0, "the player asked only for the rest: {k3:?}");
    assert!(rig.store.cached("k3\u{1f}test:0").is_some(), "and the whole of it is kept");
}

/// Where the rhythm model runs outside (the web's own worker), it is handed both ends of each song measured as it came,
/// and what it read of them counts as news to the player.
#[test]
fn a_reader_elsewhere_is_handed_the_ends() {
    use nori_core::automix::beats::{needs_end, EndRead, MixEnd};
    let rig = Rig::made("reader-elsewhere", &["r1", "r2", "r3"], false);
    let handed = Arc::new(Mutex::new(HashMap::new()));
    let to = handed.clone();
    rig.analyses.read_ends_by(Box::new(move |id, request, ends| {
        let cuts = ends.iter().map(|c| (c.end, c.from_ms, c.x.len() as i64 * 1000 / c.rate as i64)).collect::<Vec<_>>();
        to.lock().insert(id.clone(), (request, cuts));
    }));
    rig.engine.play_at(0, 0);
    assert!(rig.until_settled(120, |r| r.engine.status().index == Some(1)), "{:?}", rig.engine.status());
    rig.settle();
    let id = ItemKey::own("r3");
    let row = rig.core.analysis_get(id.clone()).unwrap().expect("measured ahead");
    let (request, ends) = handed.lock().get(&id).cloned().expect("handed over");
    assert_eq!(ends.iter().map(|e| e.0).collect::<Vec<_>>(), [MixEnd::Intro, MixEnd::Outro]);
    for (end, from, ms) in &ends {
        assert!(*from >= 0 && *ms > 5_000 && from + ms <= row.duration_ms + 100, "{end:?}: {ms} ms from {from} of {}", row.duration_ms);
    }
    let read = |end| !needs_end(&rig.core.analysis_get(id.clone()).unwrap().unwrap(), end);
    let before = rig.analyses.news();
    rig.analyses.end_read(request, MixEnd::Outro, EndRead::default());
    assert_eq!((rig.analyses.news(), read(MixEnd::Outro)), (before, false), "one end tells nothing yet");
    rig.analyses.end_read(request, MixEnd::Intro, EndRead::default());
    assert_eq!((rig.analyses.news(), read(MixEnd::Intro), read(MixEnd::Outro)), (before + 1, true, true));
}

#[test]
fn a_late_beat_read_cannot_complete_a_new_request_for_the_same_id() {
    use nori_core::automix::beats::{EndRead, MixEnd};
    let dir = nori_testdir::TempDir::new("reader-replaced");
    let (core, client) = common::own_core(&dir, |p| p.auto_mix = nori_core::settings::AutoMixMode::Smooth);
    let analyses = Analyses::of(client);
    let (send, requests) = std::sync::mpsc::channel();
    analyses.read_ends_by(Box::new(move |_, request, ends| send.send((request, ends.len())).unwrap()));
    let id = ItemKey::own("same");
    let samples = common::beat(220.0);
    let measure = |duration| {
        core.session.register(vec![Song { id: id.id.clone(), duration, ..Default::default() }]);
        core.session.set(vec![id.clone()], Some(0), false, None);
        assert!(core.session.window());
        let mut listening = analyses.measure_as_it_comes(&id, Some("wav"), true).expect("measure the recording");
        listening.take(&common::wav(44_100, &samples[..duration as usize * 44_100 * 2]));
        listening.end(true);
        analyses.wait_arrivals();
        let (request, count) = requests.try_recv().expect("handed over");
        assert_eq!(count, 2);
        request
    };
    let old = measure(40);
    let new = measure(32);
    let before = analyses.news();
    analyses.end_read(old, MixEnd::Intro, EndRead::default());
    analyses.end_read(new, MixEnd::Outro, EndRead::default());
    analyses.end_read(old, MixEnd::Outro, EndRead::default());
    assert_eq!(analyses.news(), before, "only the replacement's outro has arrived");
    analyses.end_read(new, MixEnd::Intro, EndRead::default());
    assert_eq!(analyses.news(), before + 1);
    assert!(core.analysis_neural_missing(vec![id.clone()]).unwrap().is_empty());
    let row = core.session.planner.analysis(&id).unwrap();
    assert!((row.duration_ms - 32_000).abs() < 100, "{} ms", row.duration_ms);
}

/// A song measured while AutoMix was off, or whose reading was lost with the page, is listened to again for its ends; one
/// that was read is not, nor any where the model cannot run.
#[test]
fn a_song_never_read_is_listened_to_again() {
    use nori_core::automix::{beats::EndRead, store::AnalysisStream};
    let rig = Rig::new("reader-again", &["a1"]);
    rig.analyses.read_ends_by(Box::new(|_, _, _| ()));
    let stored = |id: &str| {
        let mut stream = AnalysisStream::new(22_050, 1, 60_000);
        let song: Vec<f32> = (0..60 * 22_050).map(|i| if i % 11_025 < 400 { 0.5 } else { 0.05 } * (i as f32 * 0.09).sin()).collect();
        stream.feed_f32(&song);
        let id = ItemKey::own(id);
        let measured = rig.core.analysis_finish_whole(&id, stream, 60_000).unwrap().expect("measured");
        (id, measured)
    };
    let listens = |id: &ItemKey| rig.analyses.measure_as_it_comes(id, None, false).is_some();
    let (id, measured) = stored("x1");
    assert!(listens(&id));
    rig.core.analysis_read(&id, measured, &EndRead::default(), &EndRead::default()).unwrap().expect("stored");
    assert!(!listens(&id), "read");
    let (id, _) = stored("x2");
    rig.analyses.reads_no_ends();
    assert!(!listens(&id), "nothing to read it");
}

/// `secs` of beats, chords and a voice-like lead that differ by song, as `args` (ffmpeg's) encode them.
fn long_song(k: u32, secs: usize, ext: &str, args: &[&str]) -> Option<Vec<u8>> {
    let mut noise = 7 + k;
    let beat = 44_100 * 60 / (100 + 9 * k as usize);
    let pcm: Vec<i16> = (0..44_100 * secs).flat_map(|i| {
        noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let t = i as f64 / 44_100.0;
        let hit = (1.0 - (i % beat) as f64 / 3_000.0).max(0.0) * if i / beat % 4 == 0 { 0.5 } else { 0.3 };
        let tone = |hz: f64| (t * hz * std::f64::consts::TAU).sin();
        let root = [110.0, 146.8, 98.0, 130.8][i / beat / 8 % 4];
        let lead = if i / beat % 32 > 12 { 0.12 * tone(root * 4.0 + 3.0 * tone(5.5)) } else { 0.0 };
        let v = hit * (noise as i32 as f64 / 2e9) + 0.1 * (tone(root) + tone(root * 1.5)) + lead;
        [v * 0.8, v * 0.7].map(|v| (v * 30_000.0) as i16)
    }).collect();
    let input = ["-f", "s16le", "-ar", "44100", "-ac", "2", "-i"];
    let raw: Vec<u8> = pcm.iter().flat_map(|v| v.to_le_bytes()).collect();
    common::ffmpeg_cached(ext, &input, Some(&raw), args)
}

/// What the heap holds at its peak while songs arrive and are analysed, by owner: one song, and the queue's start with
/// `NORI_SONGS`, as MP3 or with `NORI_EXT=flac` as 24-bit FLAC; then what stays while paused. With a digest of each analysis, equal when it is the same bit for bit.
///
///   tools/check.sh rust --cargo-profile release -p nori-engine --test engine arriving_heap --run-ignored only --no-capture
#[test]
#[ignore = "a report"]
fn arriving_heap() {
    use std::hash::{Hash, Hasher};
    let kbps = std::env::var("NORI_KBPS").unwrap_or("320k".into());
    let songs = std::env::var("NORI_SONGS").ok().and_then(|n| n.parse().ok()).unwrap_or(4);
    let secs = std::env::var("NORI_SECONDS").ok().and_then(|n| n.parse().ok()).unwrap_or(240);
    let ids = ["h1", "h2", "h3", "h4", "h5"];
    let mp3 = ["-b:a", &kbps];
    let (ext, args) = match std::env::var("NORI_EXT").as_deref() {
        Ok("flac") => ("flac", ["-af", "volume=0.9", "-ar", "96000", "-sample_fmt", "s32"].as_slice()),
        _ => ("mp3", mp3.as_slice()),
    };
    let rig = Rig::of("arriving-heap", &ids[..songs], true, |k| (secs, ext, long_song(k, secs as usize, ext, args).expect("ffmpeg")));
    println!("heap: {} bytes in the first song", rig.len("h1"));
    let mb = |b: i64| b as f64 / 1_048_576.0;
    // Only what its songs bring is counted.
    crate::perf_alloc::start_ledger();
    let base = crate::perf_alloc::restart_peak();
    let (t0, cpu) = (std::time::Instant::now(), crate::engine::cpu_ms());
    rig.engine.play_at(0, 0);
    assert!(rig.until(60, |r| r.engine.status().position_ms > 1_000), "{:?}", rig.engine.status());
    rig.engine.pause();
    rig.store.wait_ahead();
    let fetched = t0.elapsed();
    rig.settle();
    let (all, cpu) = (t0.elapsed(), crate::engine::cpu_ms() - cpu);
    let peak = crate::perf_alloc::peak() - base;
    let left = crate::perf_alloc::restart_peak() - base;
    println!("heap: {songs} songs | peak {:.2} MiB | left {:.2} MiB | fetched ahead in {fetched:.0?} | all in {all:.0?} | {cpu:.0} ms of CPU", mb(peak), mb(left));
    for (what, rows) in ["peak", "left"].iter().zip(crate::perf_alloc::ledger()) {
        for (size, by) in rows.iter().take(16) {
            println!("heap:   {what} {:6.2} MiB  {by}", mb(*size as i64));
        }
    }
    println!("heap:   {} measured as they came, {} decoded from the disk", rig.analyses.measured_as_they_came(), rig.measurer.decoded());
    for id in &rig.ids {
        let mut h = std::hash::DefaultHasher::new();
        let row = rig.core.analysis_get(ItemKey::own(id)).unwrap().map(|r| nori_core::TrackAnalysis { analysed_ms: 0, ..r });
        format!("{row:?}").hash(&mut h);
        if let Some(dir) = std::env::var_os("NORI_ROWS") {
            std::fs::write(std::path::Path::new(&dir).join(id), format!("{row:#?}")).unwrap();
        }
        println!("heap:   {id} {:016x} {:?}", h.finish(), row.map(|r| (r.bpm, r.intro_grid_source, r.outro_grid_source)));
    }
}
