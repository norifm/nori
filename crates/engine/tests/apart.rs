//! The next song's singer taken out of its opening ahead of the mix: from bytes that stream in, on a thread of its own and
//! on the caller's turns.

use std::cell::Cell;
use std::collections::VecDeque;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use nori_engine::{App, Body, ByteSource, Config, Engine, Library, Located, OpenError, Platform, SharedQueue, Source, Sources, Waits};
use nori_player::apart::Passage;
use nori_player::automix::analysis::Analyzer;
use nori_player::decode::{Decoder, Fault, LaterDecoder, Setup};
use nori_player::engine::{Host, Plan};
use nori_player::key::ItemKey;
use nori_player::pipeline::{Reading as _, Songs as _};
use nori_player::sim;
use nori_player::transitions::{Parting, TransitionPrefs, WindowSong};
use nori_player::types::{HeldBack, Part};
use parking_lot::Mutex;

use crate::common;
use common::card::Card;
use common::{Device, Virtual};

const RATE: u32 = 44_100;
/// Long enough to be mixed.
const SECS: f64 = 40.0;

/// Serves one song at once.
struct Server {
    song: Vec<u8>,
    asked: AtomicU64,
    /// Bytes handed over, whether on a new request or on one still open.
    sent: Arc<AtomicU64>,
}

impl Server {
    fn of(song: Vec<u8>) -> Arc<Server> {
        Arc::new(Server { song, asked: AtomicU64::new(0), sent: Arc::default() })
    }
}

/// Adds what is read to a count.
struct Counted(Cursor<Vec<u8>>, Arc<AtomicU64>);

impl std::io::Read for Counted {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.0.read(buf)?;
        self.1.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

impl ByteSource for Server {
    fn open(&self, _: &str, from: u64) -> Result<Body, OpenError> {
        self.asked.fetch_add(1, Ordering::Relaxed);
        let rest = self.song[from as usize..].to_vec();
        Ok(Body { start: from, len: Some(self.song.len() as u64), reader: Box::new(Counted(Cursor::new(rest), self.sent.clone())) })
    }
}

#[derive(Clone)]
enum From {
    Server(Arc<Server>),
    File(PathBuf),
    Browser(PathBuf, Arc<Server>),
}

/// What a unit decoded to: its samples, channels and rate.
type Answer = Result<(Vec<f32>, usize, u32), Fault>;

/// The decoder here, answering for what it was fed only once it was found not ready, as a browser's does when the worker
/// yields.
struct Late {
    dec: Decoder,
    fed: VecDeque<Answer>,
    answered: Cell<usize>,
}

impl LaterDecoder for Late {
    fn feed(&mut self, unit: &[u8], _: i64) {
        self.fed.push_back(self.dec.decode_lent(unit).map(|l| (l.samples.to_vec(), l.channels, l.rate)));
    }
    fn ready(&self) -> bool {
        let ready = self.answered.get() > 0;
        if !ready {
            self.answered.set(self.fed.len());
        }
        ready
    }
    fn take(&mut self, out: &mut Vec<f32>) -> Option<Result<(usize, u32), Fault>> {
        self.answered.set(self.answered.get().checked_sub(1)?);
        Some(self.fed.pop_front()?.map(|(samples, channels, rate)| {
            out.extend_from_slice(&samples);
            (channels, rate)
        }))
    }
    fn finish(&mut self) {}
    fn reset(&mut self) {
        self.fed.clear();
        self.answered.set(0);
        self.dec.reset(true);
    }
}

fn late(s: &Setup) -> Option<Box<dyn LaterDecoder>> {
    let dec = Decoder::new(s.codec, s.rate, s.channels, s.config, true).ok()?;
    Some(Box::new(Late { dec, fed: VecDeque::new(), answered: Cell::new(0) }))
}

const LATE: Platform = Platform { aac: None, later: Some(late) };

struct Songs(From);

impl Library for Songs {
    fn locate(&mut self, id: &ItemKey) -> Result<Located, String> {
        let source = match &self.0 {
            From::Server(s) => Source::Url { url: id.id.clone(), bytes: s.clone() },
            From::File(path) => Source::File(vec![path.clone()]),
            From::Browser(path, _) => {
                let path = path.clone();
                Source::Opened(Arc::new(move || Ok(Box::new(std::fs::File::open(&path)?))))
            }
        };
        Ok(Located { source, hint: None, duration_ms: Some((SECS * 1000.0) as i64), estimated: false, from_second: None })
    }

    fn after_file_error(&mut self, id: &ItemKey) -> Option<Located> {
        let From::Browser(_, server) = &self.0 else { return None };
        Songs(From::Server(server.clone())).locate(id).ok()
    }

    fn about(&self, id: &ItemKey) -> WindowSong {
        WindowSong { id: id.clone(), title: id.id.clone(), duration_ms: (SECS * 1000.0) as i64, ..Default::default() }
    }
}

fn song() -> Vec<u8> {
    common::wav(RATE, &common::sine(RATE, 440.0, SECS, 8000.0))
}

fn encoded(ext: &str, args: &[&str]) -> Option<Vec<u8>> {
    common::ffmpeg_cached(ext, &["-f", "lavfi", "-i", &format!("sine=frequency=440:sample_rate={RATE}:duration={SECS}"), "-ac", "2"], None, args)
}

fn until<T>(what: &str, mut is: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + nori_testdir::STUCK;
    loop {
        if let Some(x) = is() {
            return x;
        }
        assert!(Instant::now() < end, "{what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Worked out beside the player's own reading of the song, from a file or from what its loader holds, for which it asks for
/// nothing more. A passage behind the bytes held is not to be had.
#[test]
fn a_passage_is_worked_out_from_the_bytes_at_hand() {
    let dir = nori_testdir::TempDir::new("apart");
    let path = dir.path().join("song.wav");
    std::fs::write(&path, song()).unwrap();
    let server = || Server::of(song());
    let id = ItemKey::own("b");
    let here = Platform::default();
    // The loader fetches 256 KiB at a time until as many bytes as its limit lie ahead of the player, so it holds up to one
    // such piece more, depending on how far the player's opening had read by then. Of a million, at most 7.5 seconds.
    let cases = [
        (From::File(path), 1 << 30, (1_000, 2_000), here, true),
        (From::Server(server()), 1 << 30, (8_000, 9_000), here, true),
        (From::Server(server()), 1 << 30, (35_000, 36_000), here, true),
        (From::Server(server()), 1_000_000, (1_000, 2_000), here, true),
        (From::Server(server()), 1_000_000, (8_000, 9_000), here, false),
    ];
    // Of an MP3 half as many are 13.1 seconds, or 19.7 with one piece more.
    let mp3 = encoded("mp3", &["-c:a", "libmp3lame", "-b:a", "320k"]);
    let more = mp3.iter().flat_map(|song| [here, LATE].map(|p| (song, p))).flat_map(|(song, platform)| {
        [((8_000, 9_000), true), ((19_000, 20_000), false)].map(|(passage, there)| (From::Server(Server::of(song.clone())), 500_000, passage, platform, there))
    });
    // The end of a complete FLAC can be reached directly, including with a decoder that answers later.
    let flac = encoded("flac", &["-c:a", "flac"]).map(|song| (From::Server(Server::of(song)), 1 << 30, (35_237, 36_237), LATE, true));
    let cases: Vec<_> = cases.into_iter().chain(more).chain(flac).collect();
    common::par_each(&cases, |(from, most, passage, platform, there)| {
        let mut songs = Sources::new(Songs(from.clone()), [50_000, 50_000, 0, 0, *most], *platform, Waits::default(), std::thread::current(), Arc::default());
        let mut next = songs.open(&id, 0, Default::default()).unwrap_or_else(|(_, why)| panic!("{why}"));
        // What the player's own opening reads can bring another piece: from here on it reads nothing.
        until("it never opened", || next.ready().then_some(()));
        let p = Passage::new(*passage);
        until("its bytes never came", || songs.apart(&id, &p).then_some(()));
        let asked = |from: &From| if let From::Server(s) = from { (s.asked.load(Ordering::Relaxed), s.sent.load(Ordering::Relaxed)) } else { (0, 0) };
        let before = asked(from);
        assert_eq!(until("it was never done", || p.done()), *there, "{passage:?} of {most} bytes");
        assert_eq!(asked(from), before);
    });
}

/// A download that comes in between is another copy of the song: what was worked out from the stream is not played with it,
/// nor worked out from it while the stream is what the player reads.
#[test]
fn a_passage_belongs_to_the_copy_it_was_made_from() {
    let dir = nori_testdir::TempDir::new("apart-copy");
    let path = dir.path().join("song.wav");
    std::fs::write(&path, song()).unwrap();
    let server = Server::of(song());
    let mut songs = Sources::new(Songs(From::Server(server.clone())), [50_000, 50_000, 0, 0, 1 << 30], Platform::default(), Waits::default(), std::thread::current(), Arc::default());
    let id = ItemKey::own("b");
    let p = Passage::new((1_000, 2_000));
    songs.upcoming(&id);
    until("its bytes never came", || songs.apart(&id, &p).then_some(()));
    assert!(until("it was never done", || p.done()));
    let _stream = songs.open(&id, 0, Default::default()).unwrap_or_else(|(_, why)| panic!("{why}"));
    assert_eq!(p.done(), Some(true), "the same stream");
    songs.library = Box::new(Songs(From::File(path)));
    assert!(!songs.apart(&id, &Passage::new((1_000, 2_000))));
    let _file = songs.open(&id, 0, Default::default()).unwrap_or_else(|(_, why)| panic!("{why}"));
    assert_eq!(p.done(), Some(false));
    assert!(songs.apart(&id, &Passage::new((1_000, 2_000))));
}

/// A browser can lose the file after preparing a passage. Its replacement
/// on the server may have different timing for the same queue entry.
#[test]
fn the_browser_file_passage_does_not_follow_the_stream_fallback() {
    let dir = nori_testdir::TempDir::new("apart-browser");
    let path = dir.path().join("song.wav");
    std::fs::write(&path, song()).unwrap();
    let server = Server::of(song());
    let library = Songs(From::Browser(path.clone(), server));
    let mut songs = Sources::new(library, [50_000, 50_000, 0, 0, 1 << 30], Platform::default(), Waits::default(), std::thread::current(), Arc::default());
    let id = ItemKey::own("b");
    let p = Passage::new((1_000, 2_000));
    assert!(songs.apart(&id, &p));
    assert!(until("the file never finished", || p.done()));
    std::fs::remove_file(path).unwrap();
    let _stream = songs.open(&id, 0, Default::default()).unwrap_or_else(|(_, why)| panic!("{why}"));
    assert_eq!(p.done(), Some(false));
}

/// A `sim::App` whose log the test reads.
#[derive(Clone)]
struct Watched(Arc<Mutex<sim::App>>);

impl Host for Watched {
    fn plan_for(&mut self, id: &ItemKey, seq: u64) -> Option<Plan> {
        self.0.lock().plan_for(id, seq)
    }
    fn wants_analysis(&mut self, _: &ItemKey) -> Option<u64> {
        None
    }
    fn analysed(&mut self, _: &ItemKey, _: Analyzer, _: usize, _: u64, _: u32) {}
    fn parting(&mut self, id: &ItemKey, seq: u64, parting: Parting) {
        self.0.lock().parting(id, seq, parting)
    }
    fn log(&mut self, message: &str) {
        self.0.lock().log(message)
    }
    fn now_ms(&self) -> i64 {
        self.0.lock().now_ms()
    }
}

impl App for Watched {
    fn clock(&mut self, now_ms: i64) {
        self.0.lock().clock(now_ms)
    }
    fn auto_mix(&self) -> bool {
        false
    }
    fn window<S: nori_player::pipeline::Songs>(&mut self, songs: &S, ids: &[ItemKey], seqs: &[u64], shuffling: bool) {
        self.0.lock().window(songs, ids, seqs, shuffling)
    }
}

/// Without threads it is done between the audio's turns, which come in time all the while, and between the answers of a
/// decoder that has some of its own.
#[test]
fn a_driven_engine_works_it_out_between_its_turns() {
    let flac = encoded("flac", &["-c:a", "flac"]).map(|song| (song, LATE));
    let cases: Vec<_> = [(song(), Platform::default())].into_iter().chain(flac).collect();
    common::par_each(&cases, |(song, platform)| driven(song, *platform));
}

fn driven(song: &[u8], platform: Platform) {
    let dir = nori_testdir::TempDir::new("apart-driven");
    let path = dir.path().join("song");
    std::fs::write(&path, song).unwrap();
    let mut app = sim::App::new();
    app.prefs = TransitionPrefs { crossfade_s: 4, ..sim::prefs_off() };
    app.held_back = Some(HeldBack { part: Part::Voice, from_ms: 0, at_ms: 3_000, db: -60.0 });
    let app = Watched(Arc::new(Mutex::new(app)));
    let queue = SharedQueue::default();
    queue.0.lock().set(vec![ItemKey::own("a"), ItemKey::own("b")], Some(0), false, 0);
    let (clock, card) = (Virtual::default(), Card::new());
    let (engine, mut driven) = Engine::driven(Songs(From::File(path)), app.clone(), queue, Box::new(card.clone()), Config { platform, ..Config::default() }, clock.clone(), || {}, |_| {});
    engine.play_at(0, 16_000);
    while card.secs() < 21.0 {
        let wake = driven.turn().expect("the engine runs");
        let pull = card.pull.lock().due_ns();
        // The slices take real time, so music passes ten times as fast at most.
        let at = wake.map_or(pull, |ms| (clock.now_ns() + ms * 1_000_000).min(pull)).min(clock.now_ns() + 20_000_000);
        std::thread::sleep(Duration::from_millis(2));
        clock.move_to(at);
        if at >= pull {
            card.pull.lock().tick(at);
        }
    }
    let log = app.0.lock().log.clone();
    assert!(log.iter().any(|l| l.contains("comes without its singer")), "{log:?}");
    assert_eq!(card.pull.lock().dry, 0, "the card never ran dry");
}
