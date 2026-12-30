//! Fetches upcoming songs whole to disk (the songs after the next, which the engine's loader fetches).
//! The core picks them (`Client::precache_targets`), asked when a song starts or the queue changes
//! ([`crate::Library::ahead`]), while the network is awake anyway. Kept in a [`Keeping`]: nori-engine's
//! [`crate::Store`], or a client's cache fed through its [`ByteSource`] (media3 on Android).
//!
//! Each song is fetched in one burst on a thread that lives only while there is work. A new list
//! replaces the old: an unwanted song is left half way (kept to resume), a wanted one carries on. A
//! song the player is writing is left alone; one it takes mid-fetch is handed over where it got to
//! ([`Ahead::take_over`]), so no byte is fetched twice. With AutoMix on, songs are measured as they
//! arrive ([`crate::arriving`]).

use std::collections::HashSet;
use std::io::Read;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use parking_lot::{Condvar, Mutex};

use crate::arriving::{Abandon, Listening, Written};
use crate::source::{open_watched, ByteSource, Cancel, Fetching, OpenError, Waits, LOCKED_REST, LOCKED_TRIES};

/// Read size, as the loader's.
const CHUNK: usize = 256 * 1024;
/// Taken keys remembered before they are cleared in bulk.
const TAKEN_KEPT: usize = 256;

/// A song to fetch ahead: its key, URL and cache key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AheadSong {
    pub id: nori_player::key::ItemKey,
    pub url: String,
    pub key: String,
}

/// Where songs fetched ahead are kept.
pub trait Keeping: Send + Sync {
    /// Whether all of `key` is kept already.
    fn kept(&self, key: &str) -> bool;
    /// Whether someone else is writing `key` now (the player loading it).
    fn busy(&self, key: &str) -> bool;
    /// An entry to write `key` into, continuing an earlier fetch ([`Entry::written`]). A cache fed by
    /// the [`ByteSource`] itself returns one that only counts.
    fn entry(&self, key: &str) -> Option<Box<dyn Entry>>;
}

/// A song being written as it arrives.
pub trait Entry: Send {
    /// Writes bytes `from..`; false once the entry was given up.
    fn write(&mut self, from: u64, bytes: &[u8]) -> bool;
    /// Bytes held.
    fn written(&self) -> u64;
    /// The file it writes to, where that can be read meanwhile.
    fn file(&self) -> Option<Written> {
        None
    }
    /// The song ended at `len` bytes; returns whether it is kept whole.
    fn finish(self: Box<Self>, len: u64) -> bool;
    /// Left half way: keep what it holds, if the keeping can.
    fn leave(self: Box<Self>) {}
}

/// Makes what hears each song's bytes as they arrive (AutoMix's measuring).
pub type Takers = Arc<dyn Fn(&AheadSong) -> Option<Listening> + Send + Sync>;

/// The fetching ahead.
#[derive(Default)]
pub struct Ahead {
    plan: Mutex<Plan>,
    /// Signalled when a fetch stops ([`Ahead::take_over`]) and when the thread ends ([`Ahead::wait`]).
    cv: Condvar,
    /// Bumped when the list changes or a song is taken over; read per chunk without the lock.
    asked: AtomicU64,
    /// Its requests' stall watch and crowding.
    fetching: Arc<Fetching>,
}

#[derive(Default)]
struct Plan {
    songs: Vec<AheadSong>,
    /// Keys fetched or given up on for this list: each is fetched once, so songs that do not fit the
    /// cache together never go round pushing each other out.
    tried: HashSet<String>,
    /// Keys the player took over.
    taken: HashSet<String>,
    /// The fetch thread, while it runs.
    run: Option<Run>,
}

/// What the fetch thread fetches into and through.
struct Run {
    keeping: Arc<dyn Keeping>,
    bytes: Arc<dyn ByteSource>,
    takers: Option<Takers>,
    fetching: Option<Fetch>,
}

/// The fetch under way, called off as soon as its song is unwanted.
struct Fetch {
    key: String,
    /// A hung server never sends the next chunk.
    request: Cancel,
    /// The measuring it feeds, which it may be waiting for where the song is in no file.
    measuring: Option<Abandon>,
}

impl Fetch {
    fn call_off(&self) {
        self.request.close();
        if let Some(m) = &self.measuring {
            m.now();
        }
    }
}

impl Plan {
    fn fetching(&self) -> Option<&Fetch> {
        self.run.as_ref()?.fetching.as_ref()
    }
}

type Job = (AheadSong, Arc<dyn Keeping>, Arc<dyn ByteSource>, Option<Takers>, Cancel);

impl Ahead {
    pub fn new() -> Arc<Ahead> {
        Arc::new(Ahead::default())
    }

    /// Fetching among `fetching`'s, on whose clock its requests stall.
    pub(crate) fn within(fetching: Arc<Fetching>) -> Arc<Ahead> {
        Arc::new(Ahead { fetching, ..Ahead::default() })
    }

    /// Fetches `songs` whole into `keeping` through `bytes`. A new list replaces the old; the same list
    /// changes nothing; an empty one stops.
    pub fn ask(self: &Arc<Self>, keeping: Arc<dyn Keeping>, bytes: Arc<dyn ByteSource>, songs: Vec<AheadSong>, takers: Option<Takers>) {
        let mut plan = self.plan.lock();
        if plan.songs == songs {
            return;
        }
        plan.songs = songs;
        plan.tried.clear();
        // Taken keys survive list changes (the player may take one as the list moves on).
        if plan.taken.len() > TAKEN_KEPT {
            plan.taken.clear();
        }
        self.asked.fetch_add(1, Ordering::AcqRel);
        if let Some(f) = plan.fetching().filter(|f| !plan.songs.iter().any(|s| s.key == f.key)) {
            f.call_off();
        }
        if plan.songs.is_empty() {
            return;
        }
        if let Some(run) = plan.run.as_mut() {
            (run.keeping, run.bytes, run.takers) = (keeping, bytes, takers);
            return;
        }
        plan.run = Some(Run { keeping, bytes, takers, fetching: None });
        drop(plan);
        let me = self.clone();
        if std::thread::Builder::new().name("nori-precache".into()).spawn(move || me.run()).is_err() {
            self.plan.lock().run = None;
            self.cv.notify_all();
        }
    }

    /// Whether a fetch thread runs.
    pub fn busy(&self) -> bool {
        self.plan.lock().run.is_some()
    }

    /// Blocks until no fetch thread runs.
    pub fn wait(&self) {
        let mut plan = self.plan.lock();
        while plan.run.is_some() {
            self.cv.wait(&mut plan);
        }
    }

    /// The player takes `key`: no longer fetched here; a fetch under way stops where it got to. Returns
    /// once it stopped: its request hangs up, and it waits for no measuring.
    pub fn take_over(&self, key: &str) {
        let mut plan = self.plan.lock();
        if !plan.taken.contains(key) {
            plan.taken.insert(key.to_string());
        }
        if let Some(f) = plan.fetching().filter(|f| f.key == key) {
            self.asked.fetch_add(1, Ordering::AcqRel);
            f.call_off();
        }
        while plan.fetching().is_some_and(|f| f.key == key) {
            self.cv.wait(&mut plan);
        }
    }

    /// The first song asked for that is not kept, busy, taken or tried. None ends the thread.
    fn next(&self) -> Option<Job> {
        let (candidates, run, asked) = {
            let plan = self.plan.lock();
            let c: Vec<AheadSong> = plan.songs.iter().filter(|s| !plan.tried.contains(&s.key) && !plan.taken.contains(&s.key)).cloned().collect();
            let run = plan.run.as_ref().map(|r| (r.keeping.clone(), r.bytes.clone(), r.takers.clone()));
            (c, run, self.asked.load(Ordering::Acquire))
        };
        // Without the lock: on Android the keeping calls into the platform.
        let found = run.as_ref().and_then(|(k, _, _)| candidates.into_iter().find(|s| !k.kept(&s.key) && !k.busy(&s.key)));
        let mut plan = self.plan.lock();
        let wanted = found.as_ref().is_some_and(|song| plan.songs.contains(song) && !plan.taken.contains(&song.key));
        match (found, run) {
            (Some(song), Some((k, b, takers))) if wanted => {
                let request = Cancel::stalling_after(&self.fetching, Waits::default().stall_ms);
                if let Some(r) = plan.run.as_mut() {
                    r.fetching = Some(Fetch { key: song.key.clone(), request: request.clone(), measuring: None });
                }
                Some((song, k, b, takers, request))
            }
            // The list changed meanwhile.
            (Some(_), Some(_)) => {
                drop(plan);
                self.next()
            }
            // Nothing left of the old list, but a new one came meanwhile.
            _ if self.asked.load(Ordering::Acquire) != asked => {
                drop(plan);
                self.next()
            }
            _ => {
                plan.run = None;
                self.cv.notify_all();
                None
            }
        }
    }

    /// Whether `key` is still asked for and not the player's.
    fn wanted(&self, key: &str) -> bool {
        let plan = self.plan.lock();
        !plan.taken.contains(key) && plan.songs.iter().any(|s| s.key == key)
    }

    fn run(&self) {
        while let Some((song, keeping, bytes, takers, request)) = self.next() {
            self.fetch(&*keeping, &*bytes, &song, takers.as_ref(), &request);
            let mut plan = self.plan.lock();
            if let Some(r) = plan.run.as_mut() {
                r.fetching = None;
            }
            // One called off, then asked for again as it ended, is fetched on.
            if !request.cancelled() || request.timed_out() {
                plan.tried.insert(song.key);
            }
            self.cv.notify_all();
        }
    }

    /// Fetches `song` whole into `keeping`. A broken body is asked again once from where it broke: a
    /// transcode breaks where its real end is, which the next answer confirms ([`OpenError::PastEnd`]).
    fn fetch(&self, keeping: &dyn Keeping, bytes: &dyn ByteSource, song: &AheadSong, takers: Option<&Takers>, request: &Cancel) {
        let Some(mut entry) = keeping.entry(&song.key) else { return };
        let start = entry.written();
        // A taker needs every byte from the first.
        let mut taker = if start == 0 { takers.and_then(|t| t(song)) } else { None };
        if let Some(t) = &taker {
            let mut plan = self.plan.lock();
            // The player may have taken the song while the measurement was starting.
            if request.closed() {
                drop(plan);
                entry.leave();
                return;
            }
            if let Some(f) = plan.run.as_mut().and_then(|r| r.fetching.as_mut()) {
                f.measuring = Some(t.abandon());
            }
        }
        let mut chunk = vec![0u8; CHUNK];
        let mut asked = self.asked.load(Ordering::Acquire);
        let mut promised = None;
        for again in [false, true] {
            let from = entry.written();
            // Never asked for from a later byte: the player goes on with it.
            if from > 0 && bytes.whole(&song.url) {
                entry.leave();
                return;
            }
            let mut locked = 0;
            let opened = loop {
                match open_watched(bytes, &song.url, Some(&song.key), from, request) {
                    // Another way to the song before any of its bytes: that way. After some, the part
                    // is dropped rather than spliced onto another source's bytes.
                    Err(OpenError::Moved) if from == 0 => {}
                    Err(OpenError::Locked) if locked < LOCKED_TRIES && !request.closed() && self.wanted(&song.key) => {
                        locked += 1;
                        if !self.fetching.rest(LOCKED_REST) {
                            std::thread::sleep(LOCKED_REST);
                        }
                    }
                    opened => break opened,
                }
            };
            let body = match opened {
                // Another length than the first answer said: the server's copy changed, and the bytes after are
                // another file's.
                Ok(b) if b.start == from && (promised.is_none() || b.len == promised) => b,
                // Nothing past what the entry holds: complete.
                Err(OpenError::PastEnd { len }) if from > 0 && len.is_none_or(|l| l == from) => {
                    promised = None;
                    break;
                }
                // Cancelled: unwanted, or taken by the player.
                Err(_) if request.cancelled() && !request.timed_out() => {
                    entry.leave();
                    return;
                }
                _ => return,
            };
            promised = body.len;
            let mut reader = body.reader;
            let broke = loop {
                let now = self.asked.load(Ordering::Acquire);
                if now != asked {
                    if !self.wanted(&song.key) {
                        // Kept for the player or a later list to resume.
                        entry.leave();
                        return;
                    }
                    asked = now;
                }
                match reader.read(&mut chunk) {
                    Ok(0) => break false,
                    Ok(n) => {
                        if !entry.write(entry.written(), &chunk[..n]) {
                            return;
                        }
                        if let Some(t) = taker.as_mut() {
                            t.take_written(&chunk[..n], || entry.file().or_else(|| bytes.written(&song.url, Some(&song.key))));
                        }
                    }
                    // First: a request called off stays so, though its song is asked for again.
                    Err(_) if request.cancelled() && !request.timed_out() => {
                        entry.leave();
                        return;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break true,
                }
            };
            if !broke {
                break;
            }
            if again {
                return;
            }
        }
        // A clean end is the real end, even short of the promised length (a transcode's estimate).
        let len = entry.written();
        if promised.is_some_and(|l| l < len) {
            return;
        }
        entry.finish(len);
        if let Some(t) = taker {
            // The fetch completed even if the song was too large to cache.
            t.end(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::sync::mpsc::{channel, Receiver, Sender};

    use super::*;
    use crate::source::Body;
    use crate::store::Store;
    use crate::testing::Still;
    use nori_testdir::STUCK;

    const LEN: usize = 600_000;

    /// A count a test waits on.
    #[derive(Default)]
    struct Signal(Mutex<u64>, Condvar);

    impl Signal {
        fn bump(&self) {
            *self.0.lock() += 1;
            self.1.notify_all();
        }

        /// Waits for the next bump, and takes it.
        fn take(&self) {
            let until = std::time::Instant::now() + STUCK;
            let mut n = self.0.lock();
            while *n == 0 {
                assert!(!self.1.wait_until(&mut n, until).timed_out() || *n > 0, "never bumped");
            }
            *n -= 1;
        }
    }

    /// Songs of `LEN` bytes; records each request's URL and offset. The `held` song pauses after its
    /// first chunk until released, bumping `stopped`; a request called off bumps `called_off`.
    #[derive(Default)]
    struct Net {
        asked: Mutex<Vec<String>>,
        from: Mutex<Vec<u64>>,
        held: Mutex<Option<(String, Receiver<()>)>>,
        stopped: Arc<Signal>,
        called_off: Arc<Signal>,
        /// Fetched whole from their start ([`ByteSource::whole`]).
        whole: Mutex<Vec<String>>,
    }

    struct Held(Cursor<Vec<u8>>, Option<Receiver<()>>, Arc<Signal>);

    impl Read for Held {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.0.position() > 0 {
                if let Some(go) = self.1.take() {
                    self.2.bump();
                    let _ = go.recv();
                }
            }
            let n = buf.len().min(CHUNK);
            self.0.read(&mut buf[..n])
        }
    }

    impl ByteSource for Net {
        fn open(&self, url: &str, from: u64) -> Result<Body, crate::source::OpenError> {
            self.asked.lock().push(url.to_string());
            self.from.lock().push(from);
            let gate = self.held.lock().take_if(|(u, _)| u == url).map(|(_, r)| r);
            let mut c = Cursor::new(vec![3u8; LEN]);
            c.set_position(from);
            Ok(Body { start: from, len: Some(LEN as u64), reader: Box::new(Held(c, gate, self.stopped.clone())) })
        }

        fn open_cancellable(&self, url: &str, _key: Option<&str>, from: u64, cancel: &Cancel) -> Result<Body, crate::source::OpenError> {
            let off = self.called_off.clone();
            cancel.on_cancel(move || off.bump());
            self.open(url, from)
        }

        fn whole(&self, url: &str) -> bool {
            self.whole.lock().iter().any(|w| w == url)
        }
    }

    /// Fetches on a clock that never moves: only the test calls a request off.
    fn still() -> Arc<Fetching> {
        Arc::new(Fetching::timed(Still))
    }

    /// A store in a temporary directory.
    fn store(name: &str) -> (nori_testdir::TempDir, Arc<Store>) {
        let d = nori_testdir::TempDir::new(&format!("ahead-{name}"));
        let s = Store::open_within(d.path(), 64 << 20, still()).unwrap();
        (d, s)
    }

    fn songs(ids: &[&str]) -> Vec<AheadSong> {
        ids.iter().map(|id| AheadSong { id: nori_player::key::ItemKey::own(*id), url: format!("http://m/{id}"), key: format!("{id}:0") }).collect()
    }

    /// Waits until the held song paused after its first chunk.
    fn wait_held(net: &Net) {
        net.stopped.take();
    }

    #[test]
    fn fetches_once_skips_busy() {
        let (_dir, s) = store("whole");
        let net = Arc::new(Net::default());
        let mut w = s.writer("c:0").unwrap();
        assert!(w.write(0, &[1; 10]));
        s.fetch_ahead(net.clone(), songs(&["a", "b", "c"]), None);
        s.wait_ahead();
        assert_eq!(std::fs::metadata(s.peek("a:0").unwrap()).unwrap().len(), LEN as u64, "whole");
        assert!(s.peek("b:0").is_some());
        assert!(s.peek("c:0").is_none(), "the player loading c keeps it");
        assert_eq!(*net.asked.lock(), ["http://m/a", "http://m/b"], "one request a song: one burst each");
        drop(w);
        // The same list again: nothing more.
        s.fetch_ahead(net.clone(), songs(&["a", "b", "c"]), None);
        s.wait_ahead();
        assert_eq!(net.asked.lock().len(), 2);
        // What is on disk is not fetched again.
        s.fetch_ahead(net.clone(), songs(&["b", "c", "d"]), None);
        s.wait_ahead();
        assert_eq!(net.asked.lock()[2..], ["http://m/c", "http://m/d"]);
    }

    #[test]
    fn songs_that_do_not_fit_together_are_fetched_once() {
        let d = nori_testdir::TempDir::new("ahead-overfull");
        // Two songs fit; each fetched pushes the oldest out.
        let s = Store::open_within(d.path(), 2 * LEN as u64 + LEN as u64 / 2, still()).unwrap();
        let net = Arc::new(Net::default());
        let (done, finished) = channel();
        let (ahead, asked) = (s.clone(), net.clone());
        std::thread::spawn(move || {
            ahead.fetch_ahead(asked, songs(&["a", "b", "c"]), None);
            ahead.wait_ahead();
            let _ = done.send(());
        });
        assert!(finished.recv_timeout(nori_testdir::STUCK).is_ok(), "{} requests", net.asked.lock().len());
        assert_eq!(*net.asked.lock(), ["http://m/a", "http://m/b", "http://m/c"]);
    }

    /// A song whose server labels a part as the whole file is never resumed from a later byte: the
    /// player goes on with what came.
    #[test]
    fn a_song_fetched_whole_is_not_resumed() {
        let (_dir, s) = store("whole-only");
        let net = Arc::new(Net::default());
        let (go, wait) = channel();
        *net.held.lock() = Some(("http://m/a".into(), wait));
        s.fetch_ahead(net.clone(), songs(&["a"]), None);
        wait_held(&net);
        s.fetch_ahead(net.clone(), songs(&["b"]), None);
        go.send(()).unwrap();
        s.wait_ahead();
        net.whole.lock().push("http://m/a".into());
        s.fetch_ahead(net.clone(), songs(&["a"]), None);
        s.wait_ahead();
        assert!(s.peek("a:0").is_none(), "not whole here");
        assert!(net.from.lock().iter().all(|&f| f == 0), "{:?}", net.from.lock());
    }

    /// A song let go and asked for again while its request, called off, has yet to end: that request is
    /// over, whatever its reads say, and a new one goes on from where it got to.
    #[test]
    fn a_song_asked_for_again_as_its_request_ends_is_fetched_on() {
        /// [`Net`], whose reads of a request called off say they were interrupted.
        struct Interrupted(Arc<Net>);

        struct CalledOff(Box<dyn Read + Send>, Cancel);

        impl Read for CalledOff {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let n = self.0.read(buf)?;
                if self.1.cancelled() { Err(std::io::ErrorKind::Interrupted.into()) } else { Ok(n) }
            }
        }

        impl ByteSource for Interrupted {
            fn open(&self, url: &str, from: u64) -> Result<Body, crate::source::OpenError> {
                self.0.open(url, from)
            }

            fn open_cancellable(&self, url: &str, key: Option<&str>, from: u64, cancel: &Cancel) -> Result<Body, crate::source::OpenError> {
                let mut body = self.0.open_cancellable(url, key, from, cancel)?;
                body.reader = Box::new(CalledOff(body.reader, cancel.clone()));
                Ok(body)
            }
        }

        let (_dir, s) = store("again");
        let net = Arc::new(Net::default());
        let bytes = Arc::new(Interrupted(net.clone()));
        let (go, wait) = channel();
        *net.held.lock() = Some(("http://m/a".into(), wait));
        s.fetch_ahead(bytes.clone(), songs(&["a"]), None);
        wait_held(&net);
        s.fetch_ahead(bytes.clone(), Vec::new(), None);
        s.fetch_ahead(bytes, songs(&["a"]), None);
        go.send(()).unwrap();
        let (done, finished) = channel();
        let ahead = s.clone();
        std::thread::spawn(move || {
            ahead.wait_ahead();
            let _ = done.send(());
        });
        finished.recv_timeout(STUCK).expect("the fetch ends");
        assert_eq!(std::fs::metadata(s.peek("a:0").expect("whole")).unwrap().len(), LEN as u64);
        assert_eq!(*net.from.lock(), [0, CHUNK as u64], "taken up where it was called off");
    }

    #[test]
    fn unwanted_song_left_half_way() {
        let (_dir, s) = store("moved");
        let net = Arc::new(Net::default());
        let (go, wait): (Sender<()>, Receiver<()>) = channel();
        *net.held.lock() = Some(("http://m/a".into(), wait));
        s.fetch_ahead(net.clone(), songs(&["a", "b"]), None);
        wait_held(&net);
        // a is no longer wanted.
        s.fetch_ahead(net.clone(), songs(&["b", "x"]), None);
        go.send(()).unwrap();
        s.wait_ahead();
        assert!(s.peek("a:0").is_none() && !s.writing("a:0"), "left half way");
        assert!(s.peek("b:0").is_some() && s.peek("x:0").is_some());
        // Wanted again: resumes from what came.
        s.fetch_ahead(net.clone(), songs(&["a"]), None);
        s.wait_ahead();
        assert_eq!(std::fs::metadata(s.peek("a:0").unwrap()).unwrap().len(), LEN as u64);
        let from: Vec<u64> = net.asked.lock().iter().zip(net.from.lock().iter()).filter(|(u, _)| u.ends_with("/a")).map(|(_, f)| *f).collect();
        assert!(from.len() == 2 && from[0] == 0 && from[1] > 0, "{from:?}");

        // Still wanted after a change: fetched once.
        let (go, wait) = channel();
        *net.held.lock() = Some(("http://m/y".into(), wait));
        s.fetch_ahead(net.clone(), songs(&["y", "z"]), None);
        wait_held(&net);
        s.fetch_ahead(net.clone(), songs(&["y"]), None);
        go.send(()).unwrap();
        s.wait_ahead();
        assert!(s.peek("y:0").is_some() && s.peek("z:0").is_none());
        assert_eq!(net.asked.lock().iter().filter(|u| u.ends_with("/y")).count(), 1);

        s.fetch_ahead(net.clone(), Vec::new(), None);
        assert!(!s.fetching_ahead());
    }

    struct Music(Vec<u8>);

    impl ByteSource for Music {
        fn open(&self, _: &str, from: u64) -> Result<Body, crate::source::OpenError> {
            Ok(Body { start: from, len: Some(self.0.len() as u64), reader: Box::new(Cursor::new(self.0[from as usize..].to_vec())) })
        }
    }

    #[test]
    fn a_song_too_large_to_cache_is_still_measured() {
        use crate::arriving::tests::{wav, Count};

        let (_dir, s) = store("oversized");
        let frames = 44_100;
        let song = wav(frames);
        s.set_limit(song.len() as u64 - 1);
        let (done, heard) = channel();
        let takers: Takers = Arc::new(move |_| Listening::start(Some("wav".into()), true, Box::new(Count(0, done.clone()))));
        s.fetch_ahead(Arc::new(Music(song)), songs(&["a"]), Some(takers));
        assert_eq!(heard.recv_timeout(STUCK).unwrap(), (frames as u64 * 2, true), "every sample, and whole");
        s.wait_ahead();
        assert!(s.peek("a:0").is_none());
    }

    /// The measuring of a song fetched ahead may be far behind (it runs when nothing else wants the
    /// machine): the player asking for the song never waits for it.
    #[test]
    fn a_song_taken_over_waits_for_no_measuring() {
        use crate::arriving::{tests::wav, Heard, PIPE};

        struct Stands(Sender<()>, Receiver<()>);
        impl Heard for Stands {
            fn samples(&mut self, _: u32, _: usize, _: &[f32]) {
                let _ = self.0.send(());
                let _ = self.1.recv();
            }
            fn done(self: Box<Self>, _: bool) {}
        }

        let (_dir, s) = store("behind");
        let ((hears, heard), (go, stands)) = (channel(), channel());
        let one = Mutex::new(Some(Stands(hears, stands)));
        let takers: Takers = Arc::new(move |_| Listening::start(Some("wav".into()), true, Box::new(one.lock().take()?)));
        // More music than waits for a decoder that stands still.
        s.fetch_ahead(Arc::new(Music(wav(PIPE))), songs(&["a"]), Some(takers));
        heard.recv_timeout(STUCK).expect("measured as it comes");
        let (took, taken) = channel();
        let player = s.clone();
        std::thread::spawn(move || took.send(player.writer_for_player("a:0").is_some()));
        assert_eq!(taken.recv_timeout(STUCK), Ok(true), "handed over while the measuring stands still");
        drop(go);
        s.wait_ahead();
    }

    #[test]
    fn takeover_while_measurement_starts_never_opens_the_request() {
        struct Measure;
        impl crate::arriving::Heard for Measure {
            fn samples(&mut self, _: u32, _: usize, _: &[f32]) {}
            fn done(self: Box<Self>, _: bool) {}
        }

        let (_dir, store) = store("starting-measurement");
        let net = Arc::new(Net::default());
        let (starting, started) = channel();
        let (cancel, cancelled) = channel();
        let gate = Mutex::new(cancelled);
        let takers: Takers = Arc::new(move |_| {
            starting.send(()).unwrap();
            gate.lock().recv_timeout(STUCK).unwrap();
            Listening::start(None, true, Box::new(Measure))
        });
        store.fetch_ahead(net.clone(), songs(&["a"]), Some(takers));
        started.recv_timeout(STUCK).unwrap();
        // Let the factory return only once the player has called off this job.
        store.ahead.plan.lock().fetching().unwrap().request.on_cancel(move || cancel.send(()).unwrap());
        let writer = store.writer_for_player("a:0").unwrap();
        assert!(net.asked.lock().is_empty(), "the player already owns the song");
        assert_eq!(writer.written(), 0);
        store.wait_ahead();
    }

    #[test]
    fn player_takes_over_mid_fetch() {
        let (_dir, s) = store("taken");
        let net = Arc::new(Net::default());
        let (go, wait) = channel();
        *net.held.lock() = Some(("http://m/a".into(), wait));
        s.fetch_ahead(net.clone(), songs(&["a", "b"]), None);
        wait_held(&net);
        // The player takes a mid-fetch; the fetch stops after the chunk.
        let (s2, taking) = (s.clone(), std::thread::spawn({
            let s = s.clone();
            move || s.writer_for_player("a:0")
        }));
        // Taking it over calls the fetch's request off.
        net.called_off.take();
        go.send(()).unwrap();
        let mut w = taking.join().unwrap().expect("the player's entry, where the fetch left it");
        let got = w.written() as usize;
        assert!((CHUNK..LEN).contains(&got), "what came is kept, not fetched again: {got}");
        assert_eq!(w.read_back().unwrap().metadata().unwrap().len() as usize, got);
        assert!(w.write(got as u64, &vec![3u8; LEN - got]));
        assert!(w.finish(LEN as u64));
        s2.wait_ahead();
        assert!(s.peek("a:0").is_some() && s.peek("b:0").is_some());
        assert_eq!(net.asked.lock().iter().filter(|u| u.ends_with("/a")).count(), 1, "a was asked of the network once here; the player asks for the rest only");
        // Taken over: left alone from now on.
        s.fetch_ahead(net.clone(), songs(&["b"]), None);
        s.wait_ahead();
        assert_eq!(net.asked.lock().len(), 2);
    }

    /// Keeps whole songs in memory; its first `kept` question waits until released (the platform
    /// answering slowly), bumping `asking`.
    #[derive(Default)]
    struct Slow {
        kept: Arc<Mutex<HashSet<String>>>,
        gate: Mutex<Option<Receiver<()>>>,
        asking: Signal,
    }

    struct InMemory(Arc<Mutex<HashSet<String>>>, String, u64);

    impl Keeping for Slow {
        fn kept(&self, key: &str) -> bool {
            if let Some(go) = self.gate.lock().take() {
                self.asking.bump();
                let _ = go.recv();
            }
            self.kept.lock().contains(key)
        }

        fn busy(&self, _: &str) -> bool {
            false
        }

        fn entry(&self, key: &str) -> Option<Box<dyn Entry>> {
            Some(Box::new(InMemory(self.kept.clone(), key.to_string(), 0)))
        }
    }

    impl Entry for InMemory {
        fn write(&mut self, from: u64, bytes: &[u8]) -> bool {
            self.2 = from + bytes.len() as u64;
            true
        }

        fn written(&self) -> u64 {
            self.2
        }

        fn finish(self: Box<Self>, len: u64) -> bool {
            self.0.lock().insert(self.1.clone());
            self.2 == len
        }
    }

    #[test]
    fn list_asked_while_checking_the_last_is_fetched() {
        let slow = Arc::new(Slow::default());
        slow.kept.lock().insert("a:0".into());
        let (go, wait) = channel();
        *slow.gate.lock() = Some(wait);
        let ahead = Ahead::within(still());
        let net: Arc<dyn ByteSource> = Arc::new(Net::default());
        ahead.ask(slow.clone(), net.clone(), songs(&["a"]), None);
        // While the thread asks whether a (kept) is, a new list comes.
        slow.asking.take();
        ahead.ask(slow.clone(), net, songs(&["b"]), None);
        go.send(()).unwrap();
        ahead.wait();
        assert!(slow.kept.lock().contains("b:0"), "b was fetched");
    }

    /// Promises `LEN` bytes, sends `REAL` then errors (as OkHttp on a short body), and answers 416 past it.
    struct Transcoder(Mutex<Vec<u64>>);

    const REAL: usize = 450_000;

    struct Short(Cursor<Vec<u8>>);

    impl Read for Short {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            match self.0.read(buf)? {
                0 => Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "unexpected end of stream")),
                n => Ok(n),
            }
        }
    }

    impl ByteSource for Transcoder {
        fn open(&self, _url: &str, from: u64) -> Result<Body, OpenError> {
            self.0.lock().push(from);
            if from >= REAL as u64 {
                return Err(OpenError::PastEnd { len: None });
            }
            let mut c = Cursor::new(vec![5u8; REAL]);
            c.set_position(from);
            Ok(Body { start: from, len: Some(LEN as u64), reader: Box::new(Short(c)) })
        }
    }

    #[test]
    fn short_transcode_kept_at_real_length() {
        let (_dir, s) = store("estimated");
        let net = Arc::new(Transcoder(Mutex::new(Vec::new())));
        s.fetch_ahead(net.clone(), songs(&["a"]), None);
        s.wait_ahead();
        let kept = s.peek("a:0").expect("kept");
        assert_eq!(std::fs::metadata(kept).unwrap().len(), REAL as u64, "the real length");
        assert_eq!(*net.0.lock(), [0, REAL as u64], "asked again where it broke, and told that is the end");
    }

    /// Breaks after `REAL` bytes of a `LEN` byte song; asked again, answers from a longer copy.
    struct Replaced(Mutex<Vec<u64>>);

    impl ByteSource for Replaced {
        fn open(&self, _url: &str, from: u64) -> Result<Body, OpenError> {
            self.0.lock().push(from);
            if from == 0 {
                return Ok(Body { start: 0, len: Some(LEN as u64), reader: Box::new(Short(Cursor::new(vec![5u8; REAL]))) });
            }
            let copy = vec![6u8; LEN + 1_000];
            Ok(Body { start: from, len: Some(copy.len() as u64), reader: Box::new(Cursor::new(copy[from as usize..].to_vec())) })
        }
    }

    #[test]
    fn a_song_whose_copy_changes_mid_fetch_is_not_kept() {
        let (_dir, s) = store("changed");
        let net = Arc::new(Replaced(Mutex::new(Vec::new())));
        s.fetch_ahead(net.clone(), songs(&["a"]), None);
        s.wait_ahead();
        assert_eq!(*net.0.lock(), [0, REAL as u64], "asked again where it broke");
        assert!(s.peek("a:0").is_none(), "two files' bytes are not kept as one song");
    }
}
