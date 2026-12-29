//! Songs whose server never answers (octo-fiesta without a provider token): skipping through them must
//! leave later songs playable. The HTTP client's per-host request limit is modelled as slots; a hung
//! request holds its slot until cancelled, so an engine that leaks hung requests starves later songs
//! (what a phone did). Hung requests let the virtual clock move (`Virtual::hang_while`).

use nori_player::key::ItemKey;
use crate::common;

use std::io::{Cursor, Read};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use common::card::{Card, Pull};
use common::{Stepper, Virtual};
use nori_engine::{Body, ByteSource, Cancel, Config, Engine, Event, Library, Located, OpenError, SharedQueue, Source};
use nori_player::sim;
use nori_player::transitions::WindowSong;
use parking_lot::Mutex;

const RATE: u32 = 44_100;
/// Seconds of each song.
const SECS: u32 = 6;
/// Concurrent requests the client allows per host.
const SLOTS: usize = 6;
/// A hung request waits for cancellation, or the test's end.
const FOREVER: Duration = Duration::MAX;

fn wav(hz: f64) -> Arc<Vec<u8>> {
    Arc::new(common::wav(RATE, &common::sine(RATE, hz, SECS as f64, 12_000.0)))
}

/// How a song's request hangs.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Hang {
    /// No headers ever.
    Headers,
    /// Headers, then no body bytes.
    Body,
}

/// The server: songs, how the `ext-` ones hang, and the request slots.
struct Server {
    clock: Virtual,
    files: Vec<(String, Arc<Vec<u8>>)>,
    /// A whole copy at mobile quality, available after leaving Wi-Fi.
    mobile: Mutex<Option<std::path::PathBuf>>,
    hang: Hang,
    /// Requests holding a slot.
    running: Mutex<usize>,
    /// Requests that hung, those the player called off, and those of them its server let go.
    hung: AtomicU64,
    cancelled: AtomicU64,
    called_off: AtomicU64,
}

impl Server {
    fn hangs(url: &str) -> bool {
        url.starts_with("ext-")
    }

    fn running(&self) -> usize {
        *self.running.lock()
    }

    /// Waits for a free slot; false if cancelled first.
    fn slot(self: &Arc<Self>, call: &Call) -> bool {
        let me = self.clone();
        let c = call.clone();
        let _hang = self.clock.hang_while(move || *me.running.lock() >= SLOTS && !c.off(), FOREVER);
        let mut running = self.running.lock();
        if call.off() || *running >= SLOTS {
            return false;
        }
        *running += 1;
        true
    }

    /// Hangs until the request is cancelled; the clock goes on once the hang is dropped.
    fn hang(&self, call: &Call) -> common::Hang {
        self.hung.fetch_add(1, Ordering::Relaxed);
        let c = call.clone();
        let hang = self.clock.hang_while(move || !c.off(), FOREVER);
        if call.off() {
            self.called_off.fetch_add(1, Ordering::Relaxed);
        }
        hang
    }
}

/// A client request's cancelled flag.
#[derive(Clone, Default)]
struct Call(Arc<std::sync::atomic::AtomicBool>);

impl Call {
    fn off(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// A held slot, freed on drop.
struct Slot(Arc<Server>);

impl Drop for Slot {
    fn drop(&mut self) {
        *self.0.running.lock() -= 1;
    }
}

/// A body: the song's bytes, or none ever.
struct Answer {
    bytes: Option<Cursor<Arc<Vec<u8>>>>,
    call: Call,
    _slot: Slot,
}

impl Read for Answer {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self.bytes.as_mut() {
            Some(c) => {
                let a: &[u8] = c.get_ref();
                let at = c.position() as usize;
                let n = buf.len().min(a.len() - at);
                buf[..n].copy_from_slice(&a[at..at + n]);
                c.set_position((at + n) as u64);
                Ok(n)
            }
            None => {
                let _hang = self._slot.0.hang(&self.call);
                Err(std::io::Error::other("no bytes ever came"))
            }
        }
    }
}

/// The platform's HTTP client: a request runs until it ends, or until the player calls it off.
struct Net(Arc<Server>);

impl ByteSource for Net {
    fn open(&self, url: &str, from: u64) -> Result<Body, OpenError> {
        self.open_cancellable(url, None, from, &Cancel::new())
    }

    fn open_cancellable(&self, url: &str, _key: Option<&str>, from: u64, cancel: &Cancel) -> Result<Body, OpenError> {
        let s = &self.0;
        let call = Call::default();
        let (c, server) = (call.clone(), s.clone());
        cancel.on_cancel(move || {
            c.0.store(true, Ordering::Release);
            server.cancelled.fetch_add(1, Ordering::Relaxed);
        });
        if !s.slot(&call) {
            return Err("called off before it was made".into());
        }
        let slot = Slot(s.clone());
        if Server::hangs(url) && s.hang == Hang::Headers {
            let hang = s.hang(&call);
            drop(slot);
            drop(hang);
            return Err("no answer ever came".into());
        }
        let file = s.files.iter().find(|(u, _)| u == url).map(|(_, f)| f.clone()).ok_or("404")?;
        let len = file.len() as u64;
        let bytes = (!Server::hangs(url)).then(|| {
            let mut c = Cursor::new(file);
            c.set_position(from);
            c
        });
        Ok(Body { start: from, len: Some(len), reader: Box::new(Answer { bytes, call, _slot: slot }) })
    }
}

/// The library over the server; `provider`: the `ext-` songs are a provider's, not the profile's own.
struct Songs {
    server: Arc<Server>,
    provider: bool,
}

impl Library for Songs {
    fn locate(&mut self, id_key: &ItemKey) -> Result<Located, String> {
        let id = id_key.id.as_str();
        let bytes: Arc<dyn ByteSource> = Arc::new(Net(self.server.clone()));
        let source = match self.server.mobile.lock().as_ref().filter(|_| Server::hangs(id)) {
            Some(path) => Source::CachedFiles { url: format!("{id}-mobile"), bytes, files: vec![path.clone()] },
            None => Source::Url { url: id.to_string(), bytes },
        };
        Ok(Located { source, hint: Some("wav".into()), duration_ms: Some(SECS as i64 * 1000), estimated: false, from_second: None })
    }

    fn about(&self, id_key: &ItemKey) -> WindowSong {
        let id = id_key.id.as_str();
        WindowSong { id: ItemKey::own(id), title: id.into(), duration_ms: SECS as i64 * 1000, ..Default::default() }
    }

    fn is_provider(&self, id: &ItemKey) -> bool {
        self.provider && Server::hangs(&id.id)
    }
}

struct Rig {
    engine: Engine,
    time: Stepper<Pull>,
    card: Card,
    events: Arc<Mutex<Vec<Event>>>,
    server: Arc<Server>,
    queue: SharedQueue,
    album: Vec<String>,
    playlist: Vec<String>,
}

/// An album of `hung` songs that never come (a provider's if `provider`), queued, and a playlist of `fine`
/// songs.
fn rig(clock: Virtual, hang: Hang, hung: usize, fine: usize, provider: bool) -> Rig {
    let album: Vec<String> = (0..hung).map(|k| format!("ext-{k}")).collect();
    let playlist: Vec<String> = (0..fine).map(|k| format!("n{k}")).collect();
    let files = album.iter().chain(&playlist).enumerate().map(|(k, id)| (id.clone(), wav(220.0 + 40.0 * k as f64))).collect();
    let server = Arc::new(Server { clock: clock.clone(), files, mobile: Mutex::new(None), hang, running: Mutex::new(0), hung: AtomicU64::new(0), cancelled: AtomicU64::new(0), called_off: AtomicU64::new(0) });
    let queue = SharedQueue::default();
    queue.0.lock().set(album.iter().map(ItemKey::own).collect(), Some(0), false, 0);
    let card = Card::new();
    let events = Arc::new(Mutex::new(Vec::new()));
    let seen = events.clone();
    let mut app = sim::App::new();
    app.prefs = sim::prefs_off();
    let config = Config { memory_mb: 256, ..Config::default() };
    let engine = Engine::start_on(Songs { server: server.clone(), provider }, app, queue.clone(), Box::new(card.clone()), None, config, clock.clone(), move |e| seen.lock().push(e));
    engine.queue_changed();
    Rig { engine, time: Stepper::new(clock, card.pull.clone()), card, events, server, queue, album, playlist }
}

impl Rig {
    fn heard_since(&self, from: usize, id: &str) -> bool {
        self.events.lock().iter().skip(from).any(|e| matches!(e, Event::Song { id: i, .. } if i.id == id))
    }

    /// Plays the album and presses next through it.
    fn skip_through_the_album(&self) {
        self.engine.play_at(0, 0);
        self.time.run(Duration::from_millis(300));
        for _ in 1..self.album.len() {
            self.engine.next();
            self.time.run(Duration::from_millis(300));
        }
        assert_eq!(self.queue.0.lock().current(), Some(self.album.len() - 1), "on the album's last song");
    }

    fn state(&self) -> String {
        format!(
            "{:.2} s heard, {} requests running, {} hung, {} called off; last events {:?}",
            self.card.secs(),
            self.server.running(),
            self.server.hung.load(Ordering::Relaxed),
            self.server.called_off.load(Ordering::Relaxed),
            self.events.lock().iter().rev().take(8).collect::<Vec<_>>()
        )
    }

    /// Switches to the playlist at `index` and asserts a second of it is heard.
    fn playlist_plays(&self, index: usize) {
        let id = self.playlist[index].clone();
        let seen = self.events.lock().len();
        self.queue.0.lock().set(self.playlist.iter().map(ItemKey::own).collect(), Some(index), false, 0);
        self.engine.queue_changed();
        self.engine.play_at(index, 0);
        self.card.heard.lock().clear();
        let heard = self.time.until(Duration::from_secs(10), || self.heard_since(seen, &id) && self.card.secs() >= 1.0);
        assert!(heard, "{id} plays after the hung songs: {}", self.state());
    }

    /// Asserts every hung request was cancelled.
    fn album_let_go(&self) {
        let all_off = || self.server.hung.load(Ordering::Relaxed) == self.server.called_off.load(Ordering::Relaxed);
        assert!(self.time.until(Duration::from_secs(1), || self.server.running() <= 2 && all_off()), "every hung request called off: {}", self.state());
    }
}

#[test]
fn hung_songs_skipped() {
    let r = rig(Virtual::default(), Hang::Headers, 12, 3, true);
    r.skip_through_the_album();
    r.playlist_plays(1);
    let seen = r.events.lock().len();
    r.engine.next();
    // Long before n1, a second in, runs out into n2 by itself.
    assert!(r.time.until(Duration::from_secs(2), || r.heard_since(seen, "n2")), "next plays on: {}", r.state());
    r.album_let_go();

    // Stalled bodies skipped leave playlist playing.
    let r = rig(Virtual::default(), Hang::Body, 12, 3, true);
    r.skip_through_the_album();
    r.playlist_plays(0);
    r.album_let_go();
}

/// A provider's song whose server never answers, or never sends a byte, gives way to the next song by
/// itself: the server is there, the provider can't give the song. The profile's own song waits for the
/// network instead, as its server answers at once when it is in reach.
#[test]
fn a_hung_provider_song_gives_way_to_the_next() {
    const STALL_MS: u64 = 20_000;
    let stalled = Duration::from_millis(STALL_MS + 20_000);
    for (hang, provider) in [(Hang::Headers, true), (Hang::Body, true), (Hang::Headers, false), (Hang::Body, false)] {
        let r = rig(Virtual::with_stall_ms(STALL_MS), hang, 1, 1, provider);
        r.queue.0.lock().set(vec![ItemKey::own(&r.album[0]), ItemKey::own(&r.playlist[0])], Some(0), false, 0);
        r.engine.queue_changed();
        r.engine.play_at(0, 0);
        let waits = || r.events.lock().iter().any(|e| matches!(e, Event::Waiting(true)));
        if provider {
            assert!(r.time.until(stalled, || r.heard_since(0, "n0") && r.card.secs() >= 1.0), "{hang:?}: the next song plays: {}", r.state());
            assert!(!waits(), "{hang:?}: nothing waits for the network: {}", r.state());
        } else {
            // A body that stalls is asked again a few times first.
            assert!(r.time.until(stalled * 5, waits), "{hang:?}: the profile's own song waits for the network: {}", r.state());
            assert!(!r.heard_since(0, "n0"), "{hang:?}: and holds the queue: {}", r.state());
        }
    }
}

#[test]
fn switching_to_cached_mobile_audio_cancels_the_wifi_prefetch() {
    let dir = nori_testdir::TempDir::new("cached-mobile");
    let path = dir.join("mobile.wav");
    std::fs::write(&path, wav(440.0).as_slice()).unwrap();
    let r = rig(Virtual::default(), Hang::Headers, 1, 1, false);
    r.queue.0.lock().set(vec![ItemKey::own("n0"), ItemKey::own("ext-0")], Some(0), false, 0);
    r.engine.queue_changed();
    r.engine.play_at(0, 0);
    assert!(r.time.until(Duration::from_secs(3), || r.card.secs() >= 0.25 && r.server.hung.load(Ordering::Relaxed) == 1), "{}", r.state());

    // Next now opens Android's cached files while the Wi-Fi request is still waiting.
    *r.server.mobile.lock() = Some(path);
    r.card.heard.lock().clear();
    r.engine.next();
    r.album_let_go();
    assert!(r.time.until(Duration::from_secs(3), || r.heard_since(0, "ext-0") && r.card.secs() >= 2.0), "{}", r.state());
    assert!((r.card.last_second_hz() - 440.0).abs() < 2.0);
}

#[test]
fn changing_what_follows_calls_off_the_provider_while_paused() {
    for repeat in [false, true] {
        let r = rig(Virtual::default(), Hang::Headers, 1, 1, true);
        r.queue.0.lock().set(vec![ItemKey::own("n0"), ItemKey::own("ext-0")], Some(0), false, 0);
        r.engine.queue_changed();
        r.engine.play_at(0, 0);
        assert!(r.time.until(Duration::from_secs(3), || r.card.secs() >= 1.0 && r.server.hung.load(Ordering::Relaxed) == 1), "{}", r.state());
        r.engine.pause();
        assert!(r.time.until(Duration::from_secs(1), || r.engine.status().state == nori_engine::State::Paused));
        if repeat {
            r.engine.set_repeat(nori_player::playlist::REPEAT_ONE);
        } else {
            r.queue.0.lock().clear_upcoming();
            r.engine.queue_changed();
        }
        r.album_let_go();
    }
}

/// A hung request the player calls off is let go before the clock moves on, however late its server's
/// thread runs.
#[test]
fn hung_request_let_go_as_the_clock_moves() {
    let r = rig(Virtual::default(), Hang::Headers, 3, 0, true);
    r.engine.play_at(0, 0);
    for _ in 0..2 {
        r.time.run(Duration::from_millis(300));
        r.engine.next();
    }
    // The engine keeps the song before the one playing: the first is called off.
    assert!(r.time.until(Duration::from_secs(1), || r.server.cancelled.load(Ordering::Relaxed) > 0), "{}", r.state());
    assert_eq!(r.server.called_off.load(Ordering::Relaxed), r.server.cancelled.load(Ordering::Relaxed), "{}", r.state());
}

/// The queue follows skips and held jumps at once, so a saved queue restores that song.
#[test]
fn jump_moves_queue_even_unheard() {
    let r = rig(Virtual::default(), Hang::Headers, 6, 0, true);
    let at = || r.queue.0.lock().current();
    r.engine.play_at(0, 0);
    r.time.run(Duration::from_millis(300));
    r.engine.next();
    r.engine.next();
    r.time.run(Duration::from_millis(300));
    assert_eq!(at(), Some(2), "{}", r.state());
    r.engine.pause();
    r.time.run(Duration::from_millis(300));
    let asked = r.server.hung.load(Ordering::Relaxed);
    r.engine.go_to(4, 0);
    r.time.run(Duration::from_millis(300));
    assert_eq!(at(), Some(4), "a jump held while paused: {}", r.state());
    assert_eq!(r.server.hung.load(Ordering::Relaxed), asked, "and nothing asked for it until play");
}
