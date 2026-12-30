//! A streamed song whose bytes the client's own cache also wrote to disk (media3's on Android): once it
//! has arrived whole, it is read from those files and its memory copy goes, unless they hold other bytes.

use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use common::Virtual;
use nori_player::pipeline::Patience;
use nori_engine::{Body, ByteSource, Clock, Fetching, Loader, OpenError};

use crate::common;

const LEN: usize = 300_000;

/// 100 bytes/ms for a 3 s song: one burst brings it all.
const LOAD: [i64; 5] = [1_000, 4_000, 0, 0, 1 << 30];

fn song() -> Vec<u8> {
    (0..LEN).map(|i| (i * 7 % 251) as u8).collect()
}

/// Serves the song promising `over` bytes past its real end (a transcode's estimate); its cache holds
/// the song in `files`.
struct Cached {
    song: Vec<u8>,
    over: u64,
    files: Vec<PathBuf>,
    opens: AtomicU32,
    asked: AtomicU32,
}

impl ByteSource for Cached {
    fn open(&self, _: &str, from: u64) -> Result<Body, OpenError> {
        self.opens.fetch_add(1, Ordering::Relaxed);
        let rest = self.song[from as usize..].to_vec();
        Ok(Body { start: from, len: Some(self.song.len() as u64 + self.over), reader: Box::new(std::io::Cursor::new(rest)) })
    }

    fn files(&self, _: &str) -> Option<Vec<PathBuf>> {
        self.asked.fetch_add(1, Ordering::Relaxed);
        Some(self.files.clone())
    }
}

#[test]
fn a_whole_song_moves_to_its_cache_files_when_they_hold_its_bytes() {
    let dir = nori_testdir::TempDir::new("on-disk");
    let song = song();
    let piece = |name: &str, bytes: &[u8]| {
        let p = dir.path().join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    };
    let (a, b) = (piece("a", &song[..200_000]), piece("b", &song[200_000..]));
    let short = piece("short", &song[200_000..LEN - 1_000]);
    let long = piece("long", &[&song[200_000..], &[0u8; 500][..]].concat());
    // (what, the cache's files, bytes promised past the real end, read from the files)
    let cases = [
        ("whole in two pieces", vec![a.clone(), b.clone()], 0, true),
        ("an estimated length past what came", vec![a.clone(), b.clone()], 10_000, true),
        ("a piece evicted", vec![a.clone(), dir.path().join("evicted")], 0, false),
        ("short", vec![a.clone(), short], 0, false),
        ("longer than what came", vec![a.clone(), long], 0, false),
    ];
    for (what, files, over, from_files) in cases {
        let source = Arc::new(Cached { song: song.clone(), over, files, opens: AtomicU32::new(0), asked: AtomicU32::new(0) });
        let clock = Virtual::default();
        let fetching = Arc::new(Fetching::timed(clock.clone()));
        let l = Loader::start_within(&fetching, source.clone(), "song".into(), LOAD, Some(3_000), None, None, None, clock.waits(), Patience::Full, false);
        let mut r = l.reader();
        let mut all = Vec::new();
        r.read_to_end(&mut all).unwrap();
        assert!(all == song, "{what}: the song's bytes ({} of {LEN})", all.len());
        // Waits for the loader thread to settle.
        assert!(l.complete(), "{what}");
        assert_eq!(source.asked.load(Ordering::Relaxed), 1, "{what}: the files asked for once");
        let held = fetching.held();
        assert_eq!((held.on_disk == 1, l.held() == 0, held.bytes == 0), (from_files, from_files, from_files), "{what}: {held:?}");
        let mut again = l.reader();
        again.seek(SeekFrom::Start(199_990)).unwrap();
        let mut across = [0u8; 20];
        again.read_exact(&mut across).unwrap();
        assert_eq!(across, song[199_990..200_010], "{what}: read across the pieces");
        again.seek(SeekFrom::Start(LEN as u64 - 10)).unwrap();
        let mut end = Vec::new();
        again.read_to_end(&mut end).unwrap();
        assert_eq!(end, song[LEN - 10..], "{what}: to the end");
        assert_eq!(source.opens.load(Ordering::Relaxed), 1, "{what}: fetched once");
    }
}

/// Serves `song` whole from any byte.
struct Server {
    song: Vec<u8>,
    opens: AtomicU32,
}

impl ByteSource for Server {
    fn open(&self, _: &str, from: u64) -> Result<Body, OpenError> {
        self.opens.fetch_add(1, Ordering::Relaxed);
        let rest = self.song[from as usize..].to_vec();
        Ok(Body { start: from, len: Some(self.song.len() as u64), reader: Box::new(std::io::Cursor::new(rest)) })
    }
}

#[test]
fn a_song_over_its_cap_is_read_from_its_cache_entry_once_it_has_all_come() {
    let dir = nori_testdir::TempDir::new("on-disk-cap");
    let store = nori_engine::store::Store::open(dir.path(), 1 << 30).unwrap();
    // 6 MB over a minute, a 2 MB cap: three bursts at least, the memory copy never whole.
    let song: Vec<u8> = (0..6_000_000).map(|i| (i * 7 % 251) as u8).collect();
    let load = [5_000, 20_000, 0, 0, 2_000_000];
    let source = Arc::new(Server { song: song.clone(), opens: AtomicU32::new(0) });
    let clock = Virtual::default();
    let fetching = Arc::new(Fetching::timed(clock.clone()));
    let entry = store.clone();
    let keep: nori_engine::source::Keep = Box::new(move || entry.writer("song:0"));
    let l = Loader::start_within(&fetching, source.clone(), "song".into(), load, Some(60_000), Some(keep), None, None, clock.waits(), Patience::Full, false);
    let mut all = Vec::new();
    l.reader().read_to_end(&mut all).unwrap();
    assert!(all == song, "the song's bytes ({} of {})", all.len(), song.len());
    assert!(l.complete());
    let held = fetching.held();
    assert_eq!((held.on_disk, l.held(), held.bytes), (1, 0, 0), "read from the entry, nothing in memory: {held:?}");
    let opens = source.opens.load(Ordering::Relaxed);
    let mut again = l.reader();
    let mut start = [0u8; 100];
    again.read_exact(&mut start).unwrap();
    assert_eq!(start, song[..100], "the start, read again");
    assert_eq!(source.opens.load(Ordering::Relaxed), opens, "from the entry, not fetched again");
}

#[test]
fn a_song_over_its_cap_moves_to_its_cache_files_once_it_has_all_come() {
    let dir = nori_testdir::TempDir::new("on-disk-files-cap");
    // 6 MB over a minute, a 2 MB cap: the memory copy is never whole (it keeps 1 MB behind the reader).
    let song: Vec<u8> = (0..6_000_000).map(|i| (i * 7 % 251) as u8).collect();
    let (a, b) = (dir.path().join("a"), dir.path().join("b"));
    std::fs::write(&a, &song[..4_000_000]).unwrap();
    std::fs::write(&b, &song[4_000_000..]).unwrap();
    let load = [5_000, 20_000, 0, 0, 2_000_000];
    let source = Arc::new(Cached { song: song.clone(), over: 0, files: vec![a, b], opens: AtomicU32::new(0), asked: AtomicU32::new(0) });
    let clock = Virtual::default();
    let fetching = Arc::new(Fetching::timed(clock.clone()));
    let l = Loader::start_within(&fetching, source.clone(), "song".into(), load, Some(60_000), None, None, None, clock.waits(), Patience::Full, false);
    let mut all = Vec::new();
    l.reader().read_to_end(&mut all).unwrap();
    assert!(all == song, "the song's bytes ({} of {})", all.len(), song.len());
    assert!(l.complete());
    let held = fetching.held();
    assert_eq!((held.on_disk, l.held(), held.bytes), (1, 0, 0), "read from the files, nothing in memory: {held:?}");
    let opens = source.opens.load(Ordering::Relaxed);
    let mut again = l.reader();
    let mut start = [0u8; 100];
    again.read_exact(&mut start).unwrap();
    assert_eq!(start, song[..100], "the start, read again");
    assert_eq!(source.opens.load(Ordering::Relaxed), opens, "from the files, not fetched again");
}

// ---- bytes read back from the file they are written to ----

/// How the client's own cache writes what [`Spilling`] serves.
#[derive(Clone, Copy, PartialEq)]
enum Writes {
    /// All of it but the last [`LATE`] bytes at once, in files of up to [`PART`] bytes.
    Well,
    /// Nothing past byte 1,000,000, though it says it does.
    Full,
    /// As [`Writes::Well`], and the files are deleted at once.
    Evicted,
    /// The song's first 900,000 bytes were in the cache before.
    Rest,
}

const LATE: u64 = 20_000;
const PART: u64 = 5_000_000;
const ON: i64 = 1_000_000_000;

/// Serves `song` from any byte and writes it to files meanwhile, as media3's cache does. A body goes no further than `gate`
/// until the clock reaches [`ON`].
struct Spilling {
    song: Arc<Vec<u8>>,
    writes: Writes,
    dir: PathBuf,
    opens: parking_lot::Mutex<Vec<u64>>,
    now: Arc<parking_lot::Mutex<Option<nori_engine::arriving::Written>>>,
    /// The file named last.
    named: parking_lot::Mutex<Option<PathBuf>>,
    gate: u64,
    clock: Virtual,
}

impl Spilling {
    fn new(dir: &nori_testdir::TempDir, len: usize, writes: Writes, gate: u64, clock: &Virtual) -> Arc<Spilling> {
        Arc::new(Spilling { song: Arc::new(long(len)), writes, dir: dir.path().to_path_buf(), opens: Default::default(), now: Default::default(), named: Default::default(), gate, clock: clock.clone() })
    }
}

/// Bytes no two places of a song share a run of.
fn long(len: usize) -> Vec<u8> {
    (0..len as u64).map(|i| ((i / 251) * 31 + i % 251 * 7) as u8).collect()
}

struct Teed {
    song: Arc<Vec<u8>>,
    at: u64,
    writes: Writes,
    dir: PathBuf,
    file: Option<(std::fs::File, u64)>,
    held_back: Vec<u8>,
    now: Arc<parking_lot::Mutex<Option<nori_engine::arriving::Written>>>,
    gate: u64,
    clock: Virtual,
}

impl Read for Teed {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        use std::io::Write;
        if self.at >= self.gate {
            self.clock.wait_until(ON);
            self.gate = u64::MAX;
        }
        let n = buf.len().min(((self.song.len() as u64).min(self.gate) - self.at) as usize);
        let bytes = &self.song[self.at as usize..][..n];
        buf[..n].copy_from_slice(bytes);
        let cached = if self.writes == Writes::Rest { 900_000u64.saturating_sub(self.at).min(n as u64) } else { 0 };
        let bytes = &bytes[cached as usize..];
        let from = self.at + cached;
        self.at += n as u64;
        if bytes.is_empty() {
            return Ok(n);
        }
        if self.file.as_ref().is_none_or(|(_, start)| from - start >= PART) {
            if let Some((mut f, _)) = self.file.take() {
                f.write_all(&std::mem::take(&mut self.held_back)).unwrap();
            }
            let path = self.dir.join(format!("part-{from}"));
            self.file = Some((std::fs::File::create(&path).unwrap(), from));
            *self.now.lock() = Some(nori_engine::arriving::Written { path, from, late: LATE });
        }
        let (file, start) = self.file.as_mut().unwrap();
        self.held_back.extend_from_slice(bytes);
        let ready = self.held_back.len().saturating_sub(LATE as usize);
        let ready: Vec<u8> = self.held_back.drain(..ready).collect();
        let room = if self.writes == Writes::Full { 1_000_000u64.saturating_sub(*start + file.metadata().unwrap().len()) } else { u64::MAX };
        file.write_all(&ready[..ready.len().min(room.min(usize::MAX as u64) as usize)]).unwrap();
        Ok(n)
    }
}

impl Drop for Teed {
    fn drop(&mut self) {
        *self.now.lock() = None;
    }
}

impl ByteSource for Spilling {
    fn open(&self, _: &str, from: u64) -> Result<Body, OpenError> {
        self.opens.lock().push(from);
        let body = Teed { song: self.song.clone(), at: from, writes: self.writes, dir: self.dir.clone(), file: None, held_back: Vec::new(), now: self.now.clone(), gate: if from > 0 && from < 7_000_000 { u64::MAX } else { self.gate }, clock: self.clock.clone() };
        Ok(Body { start: from, len: Some(self.song.len() as u64), reader: Box::new(body) })
    }

    fn open_cancellable(&self, url: &str, _: Option<&str>, from: u64, cancel: &nori_engine::Cancel) -> Result<Body, OpenError> {
        let clock = self.clock.clone();
        cancel.on_cancel(move || clock.move_to(ON));
        self.open(url, from)
    }

    fn written(&self, _: &str, _: Option<&str>) -> Option<nori_engine::arriving::Written> {
        let now = self.now.lock().clone();
        // Gone from the cache once it was named, and so opened.
        if let (Writes::Evicted, Some(w)) = (self.writes, &now) {
            let mut named = self.named.lock();
            match &*named {
                Some(had) if *had == w.path => _ = std::fs::remove_file(had),
                _ => *named = Some(w.path.clone()),
            }
        }
        now
    }
}

/// A minute of a song of 40 bytes a ms, all of it one burst.
const ALL: [i64; 5] = [60_000, 600_000, 0, 0, 48 << 20];
/// The most a loader may hold of a song that goes to a file: a window and the last bytes to come.
const MOST: usize = 2 << 20;

struct Arriving {
    l: Arc<Loader>,
    clock: Virtual,
    fetching: Arc<Fetching>,
    source: Arc<Spilling>,
    _dir: nori_testdir::TempDir,
}

impl Arriving {
    fn new(name: &str, len: usize, writes: Writes, gate: u64) -> Arriving {
        let dir = nori_testdir::TempDir::new(name);
        let clock = Virtual::default();
        let source = Spilling::new(&dir, len, writes, gate, &clock);
        let fetching = Arc::new(Fetching::timed(clock.clone()));
        let l = Loader::start_within(&fetching, source.clone(), "song".into(), ALL, Some(len as i64 / 40), None, None, None, clock.waits(), Patience::Full, false);
        Arriving { l, clock, fetching, source, _dir: dir }
    }

    /// The server went as far as `gate`, or the song's end, and all that came was taken in.
    fn came(&self, to: u64) {
        self.clock.let_loaders_run();
        assert!(self.l.words().starts_with(&format!("0..{to} ")), "{}", self.l.words());
    }

    /// The server sends the rest.
    fn go_on(&self) {
        self.clock.move_to(ON);
    }

    /// `n` bytes from `at` on, read by `r`, are the song's.
    fn reads(&self, r: &mut impl ReadSeek, at: u64, n: usize) {
        let mut got = vec![0; n];
        r.seek(SeekFrom::Start(at)).unwrap();
        r.read_exact(&mut got).unwrap();
        assert!(got == self.source.song[at as usize..][..n], "{n} bytes from {at}: {}", self.l.words());
    }
}

trait ReadSeek: Read + Seek {}
impl<T: Read + Seek> ReadSeek for T {}

#[test]
fn a_song_that_comes_slowly_leaves_memory_and_is_read_back_wherever_it_is_sought() {
    let a = Arriving::new("spill-slow", 12_000_000, Writes::Well, 9_000_000);
    a.came(9_000_000);
    assert!(a.l.held() < MOST, "{} bytes in memory", a.l.held());
    assert!(a.fetching.held().bytes < MOST as u64, "{:?}", a.fetching.held());
    let mut r = a.l.reader();
    // The network brings nothing now: all of this is read back, in parts and across the client's files.
    for at in [0, 3_000_000, 4_999_000, 200_000, 8_970_000, 2_999_000, 7_000_000, 0] {
        a.reads(&mut r, at, 20_000);
        a.reads(&mut r, at, 1_900_000.min(9_000_000 - at as usize));
        assert!(a.l.held() < 2 * MOST, "{} bytes in memory", a.l.held());
    }
    // Two readers far apart, turn by turn, as when a seek fades one out.
    let mut other = a.l.reader();
    for k in 0..40 {
        a.reads(&mut r, 1_000_000 + k * 50_000, 50_000);
        a.reads(&mut other, 6_000_000 + k * 50_000, 50_000);
    }
    drop(other);
    a.go_on();
    a.reads(&mut r, 0, 12_000_000);
    assert_eq!(r.read(&mut [0; 16]).unwrap(), 0, "the end");
    assert_eq!(*a.source.opens.lock(), [0], "one request for all of it");
}

#[test]
fn the_song_is_not_ready_until_what_is_next_is_back_in_memory() {
    let a = Arriving::new("spill-ready", 12_000_000, Writes::Well, 9_000_000);
    a.came(9_000_000);
    let mut r = a.l.reader();
    // As the engine reads: never a read before the loader says the bytes are there, and what it says is so.
    let mut at = 0;
    while at < 8_500_000 {
        a.clock.let_loaders_run();
        assert!(!a.l.words().contains("not ready"), "read back in time at {at}: {}", a.l.words());
        assert!(a.l.held() < MOST, "{} bytes in memory at {at}", a.l.held());
        a.reads(&mut r, at, 100_000);
        at += 100_000;
    }
    assert_eq!(*a.source.opens.lock(), [0]);
}

#[test]
fn a_file_evicted_while_the_song_arrives_is_read_on() {
    let a = Arriving::new("spill-evicted", 12_000_000, Writes::Evicted, 9_000_000);
    a.came(9_000_000);
    assert!(!a.source.dir.join("part-0").exists(), "gone from the cache");
    assert!(a.l.held() < MOST, "{} bytes in memory", a.l.held());
    a.go_on();
    a.reads(&mut a.l.reader(), 0, 12_000_000);
    a.reads(&mut a.l.reader(), 1_000_000, 100_000);
    assert_eq!(*a.source.opens.lock(), [0], "nothing asked for again");
}

#[test]
fn bytes_the_cache_failed_to_write_stay_in_memory() {
    let a = Arriving::new("spill-full", 6_000_000, Writes::Full, u64::MAX);
    a.clock.let_loaders_run();
    assert!(a.l.complete());
    a.reads(&mut a.l.reader(), 0, 6_000_000);
    a.reads(&mut a.l.reader(), 800_000, 1_000_000);
    assert!(a.l.held() >= 5_000_000, "{} bytes in memory", a.l.held());
    assert_eq!(*a.source.opens.lock(), [0], "nothing asked for again");
}

#[test]
fn bytes_the_cache_had_before_stay_in_memory_and_the_rest_leaves() {
    let a = Arriving::new("spill-rest", 12_000_000, Writes::Rest, 9_000_000);
    a.came(9_000_000);
    assert!(a.l.held() < 1_200_000 + MOST, "{} bytes in memory", a.l.held());
    a.reads(&mut a.l.reader(), 0, 9_000_000);
    a.reads(&mut a.l.reader(), 100_000, 1_500_000);
    assert_eq!(*a.source.opens.lock(), [0], "nothing asked for again");
}

#[test]
fn a_file_cut_short_after_its_bytes_left_memory_is_fetched_again() {
    let a = Arriving::new("spill-cut", 8_000_000, Writes::Well, 4_500_000);
    a.came(4_500_000);
    let mut r = a.l.reader();
    a.reads(&mut r, 0, 100_000);
    a.clock.let_loaders_run();
    std::fs::OpenOptions::new().write(true).open(a.source.dir.join("part-0")).unwrap().set_len(1_500_000).unwrap();
    a.reads(&mut r, 0, 8_000_000);
    let opens = a.source.opens.lock().clone();
    assert!(opens.len() == 2 && (700_000..=1_500_000).contains(&opens[1]), "asked again from no further than where the file ends, once: {opens:?}");
}

#[test]
fn an_entry_the_fetching_ahead_began_is_not_read_into_memory() {
    let dir = nori_testdir::TempDir::new("spill-resume");
    let store = nori_engine::store::Store::open(dir.path(), 1 << 30).unwrap();
    let song = long(10_000_000);
    let mut began = store.writer("song:0").unwrap();
    assert!(began.write(0, &song[..7_000_000]));
    began.leave();
    let clock = Virtual::default();
    let source = Spilling::new(&dir, 10_000_000, Writes::Well, 8_000_000, &clock);
    let fetching = Arc::new(Fetching::timed(clock.clone()));
    let entry = store.clone();
    let keep: nori_engine::source::Keep = Box::new(move || entry.writer("song:0"));
    let l = Loader::start_within(&fetching, source.clone(), "song".into(), ALL, Some(250_000), Some(keep), None, None, clock.waits(), Patience::Full, false);
    let a = Arriving { l, clock, fetching, source, _dir: dir };
    a.came(8_000_000);
    assert!(a.l.held() < MOST, "{} bytes in memory", a.l.held());
    a.go_on();
    a.reads(&mut a.l.reader(), 0, 10_000_000);
    assert_eq!(*a.source.opens.lock(), [7_000_000], "only the rest");
    a.clock.let_loaders_run();
    assert_eq!(a.fetching.held().on_disk, 1, "read from its entry");
}

#[test]
fn a_song_too_large_for_the_stream_cache_is_read_back_all_the_same() {
    let dir = nori_testdir::TempDir::new("spill-too-large");
    let store = nori_engine::store::Store::open(dir.path(), 5_000_000).unwrap();
    let clock = Virtual::default();
    let source = Spilling::new(&dir, 8_000_000, Writes::Well, u64::MAX, &clock);
    let fetching = Arc::new(Fetching::timed(clock.clone()));
    let entry = store.clone();
    let keep: nori_engine::source::Keep = Box::new(move || entry.writer("song:0"));
    let l = Loader::start_within(&fetching, source.clone(), "song".into(), ALL, Some(200_000), Some(keep), None, None, clock.waits(), Patience::Full, false);
    let a = Arriving { l, clock, fetching, source, _dir: dir };
    a.clock.let_loaders_run();
    assert!(a.l.complete());
    assert!(store.cached("song:0").is_none() && a.fetching.held().on_disk == 0);
    assert!(a.l.held() < MOST, "{} bytes in memory", a.l.held());
    a.reads(&mut a.l.reader(), 0, 8_000_000);
    a.reads(&mut a.l.reader(), 5_000_000, 1_000_000);
    assert_eq!(*a.source.opens.lock(), [0], "nothing asked for again");
}

#[test]
fn a_lost_network_leaves_what_came_to_be_read_back() {
    /// Goes no further than 5,000,000 bytes, and answers nothing after.
    struct Broken(Arc<Spilling>);
    impl ByteSource for Broken {
        fn open(&self, url: &str, from: u64) -> Result<Body, OpenError> {
            if from > 0 {
                self.0.opens.lock().push(from);
                return Err("unreachable".into());
            }
            let b = self.0.open(url, 0)?;
            Ok(Body { reader: Box::new(b.reader.take(5_000_000).chain(Dead)), ..b })
        }
        fn written(&self, url: &str, key: Option<&str>) -> Option<nori_engine::arriving::Written> {
            self.0.written(url, key)
        }
    }
    struct Dead;
    impl Read for Dead {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::ConnectionReset.into())
        }
    }
    let dir = nori_testdir::TempDir::new("spill-lost");
    let clock = Virtual::default();
    let source = Spilling::new(&dir, 8_000_000, Writes::Well, u64::MAX, &clock);
    let fetching = Arc::<Fetching>::default();
    let mut waits = nori_engine::Waits::default();
    waits.retry_ms = 1;
    let l = Loader::start_within(&fetching, Arc::new(Broken(source.clone())), "song".into(), ALL, Some(200_000), None, None, None, waits, Patience::Full, false);
    let a = Arriving { l, clock, fetching, source, _dir: dir };
    let mut r = a.l.reader();
    a.reads(&mut r, 0, 5_000_000);
    assert!(r.read(&mut [0; 16]).is_err() && a.l.error().is_some(), "it gave up");
    assert!(a.l.held() < MOST, "{} bytes in memory", a.l.held());
    a.reads(&mut r, 0, 5_000_000);
    a.reads(&mut r, 1_000_000, 2_000_000);
    r.seek(SeekFrom::Start(5_000_000)).unwrap();
    assert!(r.read(&mut [0; 16]).is_err(), "and then the failure");
    assert_eq!(a.source.opens.lock().len(), 5, "one request and its retries");
}

/// What songs' loaders alone hold at their peak while the songs arrive into the stream cache, one read as it plays and the
/// others waiting for their turn.
///
///   tools/check.sh rust --cargo-profile release -p nori-engine --test engine loader_heap --run-ignored only --no-capture
#[test]
#[ignore = "a report"]
fn loader_heap() {
    let mb = |b: i64| b as f64 / 1_048_576.0;
    for (what, songs, len, ms) in [("one 320k MP3", 1, 9_600_000, 240_000), ("three 320k MP3s", 3, 9_600_000, 240_000), ("one 40 MB FLAC", 1, 40_000_000, 300_000)] {
        let dir = nori_testdir::TempDir::new("loader-heap");
        let store = nori_engine::store::Store::open(dir.path(), 1 << 30).unwrap();
        let source = Arc::new(Endless { len });
        let clock = Virtual::default();
        let fetching = Arc::new(Fetching::timed(clock.clone()));
        let base = crate::perf_alloc::restart_peak();
        let load = nori_player::transport::load_control(256);
        let loaders: Vec<_> = (0..songs).map(|k| {
            let entry = store.clone();
            let keep: nori_engine::source::Keep = Box::new(move || entry.writer(&format!("song{k}:0")));
            Loader::start_within(&fetching, source.clone(), "song".into(), load, Some(ms), Some(keep), None, None, clock.waits(), Patience::Full, false)
        }).collect();
        let mut head = [0u8; 100_000];
        loaders[0].reader().read_exact(&mut head).unwrap();
        clock.let_loaders_run();
        assert!(loaders.iter().all(|l| l.complete()));
        println!("loader heap: {what}: peak {:.2} MiB, left {:.2} MiB", mb(crate::perf_alloc::peak() - base), mb(crate::perf_alloc::restart_peak() - base));
    }
}

/// `len` made-up bytes, none of them kept.
struct Endless {
    len: u64,
}

impl ByteSource for Endless {
    fn open(&self, _: &str, from: u64) -> Result<Body, OpenError> {
        Ok(Body { start: from, len: Some(self.len), reader: Box::new(std::io::repeat(7).take(self.len - from)) })
    }
}
