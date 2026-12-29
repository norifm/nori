//! A song decoded as its bytes arrive (AutoMix's measuring, `core::measure_as_it_comes`): the fetcher
//! (fetching ahead, a download, the next song's loader) hands each piece to a [`Listening`], read by a
//! lowest-priority decoder thread, so the network and CPU wake together and nothing is read back.
//!
//! At most [`PIPE`] bytes wait: a fetch that may wait blocks for room; one that must not (the player's
//! loader) abandons the decoding. The decoder wakes per [`WAKE`] bytes. Only a song fetched whole from its
//! first byte counts as measured.
//!
//! Where there are no threads (an engine its caller drives, the web), the songs are decoded on the
//! caller's turns instead ([`Steps`]), in short slices that leave the audio most of the time.

use std::collections::VecDeque;
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::Arc;

use std::time::Duration;

use nori_time::Instant;
use parking_lot::{Condvar, Mutex};
use symphonia::core::io::MediaSource;

use crate::demux::Decoding;

/// What becomes of the rest of a song.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Rest {
    Decode,
    /// Decoded once whoever hears it asks for a turn.
    Wait,
    Leave,
}

/// What hears the samples a [`Listening`] decodes.
pub trait Heard: Send {
    fn samples(&mut self, rate: u32, channels: usize, samples: &[f32]);
    /// What to do with the rest, asked on turns ([`Steps`]).
    fn rest(&self) -> Rest {
        Rest::Decode
    }
    /// Decoding ended: `whole` when decoded to the end and the fetch got every byte.
    fn done(self: Box<Self>, whole: bool);
}

/// Bytes that may wait for the decoder.
pub(crate) const PIPE: usize = 2 << 20;
/// A waiting decoder is woken once this many bytes wait (or the song ended).
pub(crate) const WAKE: usize = 256 << 10;
/// Bytes that may wait for decoding on turns: the fetch never waits there, and a song may come faster
/// than slices decode it.
pub(crate) const TURNS_PIPE: usize = 64 << 20;

#[derive(Default)]
struct State {
    bytes: VecDeque<u8>,
    /// The fetch ended, and whether whole.
    ended: Option<bool>,
    /// The decoder stopped reading: incoming bytes are dropped.
    quit: bool,
    /// A non-waiting fetch found no room, or one that waited is wanted elsewhere: decoding abandoned.
    overflowed: bool,
    reader_waits: bool,
    writer_waits: bool,
    /// Decoded on turns ([`Steps`]): a read with no bytes is `WouldBlock`, never a wait.
    on_turns: bool,
}

impl State {
    fn room(&self) -> usize {
        (if self.on_turns { TURNS_PIPE } else { PIPE }).saturating_sub(self.bytes.len())
    }

    fn overflow(&mut self) {
        self.overflowed = true;
        self.bytes.clear();
    }
}

#[derive(Default)]
struct Pipe {
    s: Mutex<State>,
    cv: Condvar,
}

/// The fetch's side of a song decoded as it arrives.
pub struct Listening {
    pipe: Arc<Pipe>,
    /// The fetch may block on the decoder; otherwise decoding is abandoned when behind.
    wait: bool,
    ended: bool,
}

impl Listening {
    /// Starts a decoder thread for a song (`hint`: extension or MIME type) feeding `heard`.
    pub fn start(hint: Option<String>, wait: bool, heard: Box<dyn Heard>) -> Option<Listening> {
        let pipe = Arc::new(Pipe::default());
        pipe.s.lock().bytes.reserve_exact(PIPE);
        let p = pipe.clone();
        std::thread::Builder::new().name("nori-measure".into()).spawn(move || decode(p, hint, heard)).ok()?;
        Some(Listening { pipe, wait, ended: false })
    }

    /// A song decoded on `steps`' turns instead of a thread; the fetch never waits.
    pub fn on_turns(hint: Option<String>, heard: Box<dyn Heard>, steps: &Steps) -> Listening {
        let pipe = Arc::new(Pipe::default());
        pipe.s.lock().on_turns = true;
        steps.songs.lock().push(Turned { pipe: pipe.clone(), hint, phase: Phase::Unopened, heard: Some(heard) });
        Listening { pipe, wait: false, ended: false }
    }

    /// Lets the fetch go without the decoder, from another thread.
    pub(crate) fn abandon(&self) -> Abandon {
        Abandon(self.pipe.clone())
    }

    fn finish(&mut self, whole: bool) {
        if std::mem::replace(&mut self.ended, true) {
            return;
        }
        let mut s = self.pipe.s.lock();
        s.ended = Some(whole && !s.overflowed);
        self.pipe.cv.notify_all();
    }
}

/// Ends a song's decoding while its fetch may be waiting for it ([`Listening::abandon`]).
pub(crate) struct Abandon(Arc<Pipe>);

impl Abandon {
    pub(crate) fn now(&self) {
        let mut s = self.0.s.lock();
        if s.ended.is_none() {
            s.overflow();
            self.0.cv.notify_all();
        }
    }
}

impl Listening {
    /// The song's next bytes, in order.
    pub fn take(&mut self, mut bytes: &[u8]) {
        let mut s = self.pipe.s.lock();
        while !bytes.is_empty() {
            if s.quit || s.overflowed {
                return;
            }
            let room = s.room();
            if room == 0 {
                if !self.wait {
                    s.overflow();
                    self.pipe.cv.notify_all();
                    return;
                }
                s.writer_waits = true;
                self.pipe.cv.wait(&mut s);
                continue;
            }
            let n = room.min(bytes.len());
            s.bytes.extend(&bytes[..n]);
            bytes = &bytes[n..];
            if s.reader_waits && s.bytes.len() >= WAKE {
                self.pipe.cv.notify_all();
            }
        }
    }

    /// The bytes ended; `whole` when every byte came in order. Dropping is `end(false)`.
    pub fn end(mut self, whole: bool) {
        self.finish(whole);
    }
}

impl Drop for Listening {
    fn drop(&mut self) {
        self.finish(false);
    }
}

/// The decoder's side. The first [`HEAD`] bytes are kept so a reader can seek back to the start.
struct Reader {
    pipe: Arc<Pipe>,
    /// Read position, and bytes taken from the pipe.
    at: u64,
    taken: u64,
    head: Vec<u8>,
}

/// First bytes kept for seeking back.
const HEAD: usize = 64 << 10;

impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.at < self.taken {
            let from = self.at as usize;
            let n = buf.len().min(self.head.len() - from);
            buf[..n].copy_from_slice(&self.head[from..from + n]);
            self.at += n as u64;
            return Ok(n);
        }
        let n = self.pull(buf)?;
        if (self.taken as usize) < HEAD {
            let keep = n.min(HEAD - self.taken as usize);
            self.head.extend_from_slice(&buf[..keep]);
        }
        self.taken += n as u64;
        self.at = self.taken;
        Ok(n)
    }
}

impl Reader {
    fn pull(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut s = self.pipe.s.lock();
        loop {
            if s.overflowed {
                return Err(io::Error::other("the fetch went on without the decoder"));
            }
            if !s.bytes.is_empty() {
                break;
            }
            if s.ended.is_some() {
                return Ok(0);
            }
            if s.on_turns {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            s.reader_waits = true;
            while s.bytes.len() < WAKE && s.ended.is_none() && !s.overflowed {
                self.pipe.cv.wait(&mut s);
            }
            s.reader_waits = false;
        }
        let (a, b) = s.bytes.as_slices();
        let n = buf.len().min(a.len() + b.len());
        let from_a = n.min(a.len());
        buf[..from_a].copy_from_slice(&a[..from_a]);
        buf[from_a..n].copy_from_slice(&b[..n - from_a]);
        s.bytes.drain(..n);
        if s.writer_waits && s.bytes.len() <= PIPE / 2 {
            s.writer_waits = false;
            self.pipe.cv.notify_all();
        }
        Ok(n)
    }
}

impl Seek for Reader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let p = match to {
            SeekFrom::Start(p) => p,
            SeekFrom::Current(d) => self.at.checked_add_signed(d).ok_or_else(|| io::Error::other("seek before the start"))?,
            SeekFrom::End(_) => return Err(io::Error::new(io::ErrorKind::Unsupported, "a song still coming has no end yet")),
        };
        // Only to where it is, or back into the kept head.
        if p == self.taken || (p < self.taken && self.head.len() as u64 == self.taken) {
            self.at = p;
            return Ok(p);
        }
        Err(io::Error::new(io::ErrorKind::Unsupported, "a song still coming is read in order"))
    }
}

impl MediaSource for Reader {
    fn is_seekable(&self) -> bool {
        false
    }

    fn byte_len(&self) -> Option<u64> {
        None
    }
}

fn decode(pipe: Arc<Pipe>, hint: Option<String>, mut heard: Box<dyn Heard>) {
    lower_priority();
    let reader = Reader { pipe: pipe.clone(), at: 0, taken: 0, head: Vec::with_capacity(HEAD) };
    // A decoder that panics on a damaged song ends like one that fails: the fetch waits for this side.
    let decoded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        crate::demux::decode_as_it_comes(Box::new(reader), hint.as_deref(), |rate, channels, samples| {
            heard.samples(rate, channels, samples);
            true
        })
    }))
    .unwrap_or_else(|p| Err(crate::panic_words(&*p)));
    // Drop the rest (tags after the music) and wait for the fetch's verdict.
    let whole = {
        let mut s = pipe.s.lock();
        s.quit = true;
        s.bytes.clear();
        pipe.cv.notify_all();
        while s.ended.is_none() {
            pipe.cv.wait(&mut s);
        }
        s.ended == Some(true)
    };
    heard.done(whole && matches!(decoded, Ok(true)));
}

/// Bytes waiting before a song decoded on turns is opened (a header with its cover read whole), and
/// before each later read: a read must never find the pipe empty inside a packet.
const OPEN_AFTER: usize = 4 << 20;
const READ_AFTER: usize = 256 << 10;
/// A slice of decoding on turns. Slices take at most half the time.
const SLICE: Duration = Duration::from_millis(8);

/// Songs decoded as they arrive on the caller's turns ([`Steps::turn`]), where there is no thread to
/// decode on. A slice takes about [`SLICE`], and the next waits as long as it took, so the audio's turns
/// come between them.
#[derive(Default)]
pub struct Steps {
    songs: Mutex<Vec<Turned>>,
    /// When the last slice began and ended.
    last: Mutex<Option<(Instant, Instant)>>,
}

/// One song decoded on turns.
struct Turned {
    pipe: Arc<Pipe>,
    hint: Option<String>,
    phase: Phase,
    heard: Option<Box<dyn Heard>>,
}

/// How far a song decoded on turns is.
// One per song; its decoder is made once, and boxing it would only add an allocation.
#[allow(clippy::large_enum_variant)]
enum Phase {
    /// Waiting for enough bytes to open it.
    Unopened,
    Decoding(Decoding),
    /// Decoded to its last buffer, and whether to the song's end: waits for the fetch's verdict.
    Decoded(bool),
}

/// Where a song decoded on turns stands.
enum Turn {
    /// More can be decoded now.
    Ready,
    /// Waiting for bytes.
    Waits,
    /// Done, and told.
    Over,
}

impl Steps {
    /// Decodes `song`, whose bytes are all here, for `heard`.
    pub(crate) fn decode(&self, song: Decoding, heard: Box<dyn Heard>) {
        let pipe = Arc::new(Pipe::default());
        pipe.s.lock().ended = Some(true);
        self.songs.lock().push(Turned { pipe, hint: None, phase: Phase::Decoding(song), heard: Some(heard) });
    }

    /// Decodes a slice of the songs arriving if one is due: ms until the next is due, None while every
    /// song waits for bytes (their fetch wakes the caller).
    pub fn turn(&self) -> Option<i64> {
        self.turn_on(&Instant::now)
    }

    /// [`Steps::turn`] on `clock` (a test's), which times the gap and the slice.
    fn turn_on(&self, clock: &dyn Fn() -> Instant) -> Option<i64> {
        let now = clock();
        if let Some((began, ended)) = *self.last.lock() {
            let due = ended + (ended - began);
            if due > now {
                return Some((due - now).as_millis() as i64 + 1);
            }
        }
        let mut songs = self.songs.lock();
        if songs.is_empty() {
            return None;
        }
        let began = clock();
        let mut ready = false;
        let mut k = 0;
        while k < songs.len() {
            match songs[k].step(began + SLICE, clock) {
                Turn::Over => {
                    songs.remove(k);
                    continue;
                }
                Turn::Ready => ready = true,
                Turn::Waits => {}
            }
            k += 1;
        }
        drop(songs);
        let ended = clock();
        *self.last.lock() = Some((began, ended));
        ready.then(|| (ended - began).as_millis() as i64 + 1)
    }
}

impl Turned {
    /// Decodes until `until` on `clock` or the bytes run short.
    fn step(&mut self, until: Instant, clock: &dyn Fn() -> Instant) -> Turn {
        loop {
            let (waiting, ended) = {
                let s = self.pipe.s.lock();
                if s.overflowed {
                    drop(s);
                    return self.over(false);
                }
                (s.bytes.len(), s.ended)
            };
            // The fetch broke off: the song is not measured, so the rest is not decoded.
            let rest = self.heard.as_ref().map_or(Rest::Decode, |h| h.rest());
            if ended == Some(false) || rest == Rest::Leave {
                return self.over(false);
            }
            if rest == Rest::Wait {
                return Turn::Waits;
            }
            // Out of time only with something to do: a song waiting for bytes waits.
            let d = match &mut self.phase {
                Phase::Decoded(decoded) => {
                    let decoded = *decoded;
                    return match ended {
                        Some(whole) => self.over(whole && decoded),
                        None => Turn::Waits,
                    };
                }
                Phase::Unopened => {
                    if waiting < OPEN_AFTER && ended.is_none() {
                        return Turn::Waits;
                    }
                    if clock() >= until {
                        return Turn::Ready;
                    }
                    let reader = Reader { pipe: self.pipe.clone(), at: 0, taken: 0, head: Vec::with_capacity(HEAD) };
                    match Decoding::open(Box::new(reader), self.hint.as_deref(), false) {
                        Ok(d) => self.phase = Phase::Decoding(d),
                        Err(_) => self.finished(false),
                    }
                    continue;
                }
                Phase::Decoding(d) => d,
            };
            if waiting < READ_AFTER && ended.is_none() {
                return Turn::Waits;
            }
            if clock() >= until {
                return Turn::Ready;
            }
            match d.next() {
                Some((rate, channels, samples)) => {
                    if let Some(h) = self.heard.as_mut().filter(|_| !samples.is_empty()) {
                        h.samples(rate, channels, samples);
                    }
                }
                None => {
                    let to_the_end = d.ended();
                    self.finished(to_the_end);
                }
            }
        }
    }

    /// The decoding ended; the rest of the bytes (tags after the music) are dropped.
    fn finished(&mut self, to_the_end: bool) {
        self.phase = Phase::Decoded(to_the_end);
        let mut s = self.pipe.s.lock();
        s.quit = true;
        s.bytes.clear();
    }

    fn over(&mut self, whole: bool) -> Turn {
        if let Some(h) = self.heard.take() {
            h.done(whole);
        }
        Turn::Over
    }
}

/// Keep background analysis below playback and interactive work.
pub(crate) fn lower_priority() {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    // SAFETY: PRIO_DARWIN_THREAD with 0 affects only this dedicated analysis worker.
    unsafe {
        libc::setpriority(libc::PRIO_DARWIN_THREAD, 0, libc::PRIO_DARWIN_BG);
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
        // SAFETY: the pseudo-handle refers to this worker. Analysis can still run if denied.
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    // SAFETY: a plain syscall; on Linux PRIO_PROCESS with 0 is the calling thread.
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, 0, 19);
    }
}

/// Returns freed memory to the system after a burst of large frees (a beat model run): Android's
/// allocator otherwise kept ~150 MB. A few ms per run.
pub fn give_memory_back() {
    #[cfg(target_os = "android")]
    {
        // bionic's M_PURGE_ALL (API 34+), else M_PURGE.
        const M_PURGE: libc::c_int = -101;
        const M_PURGE_ALL: libc::c_int = -104;
        extern "C" {
            fn mallopt(param: libc::c_int, value: libc::c_int) -> libc::c_int;
        }
        // SAFETY: plain integers; an unknown option returns 0 and does nothing.
        unsafe {
            if mallopt(M_PURGE_ALL, 0) == 0 {
                mallopt(M_PURGE, 0);
            }
        }
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: malloc_trim only releases free memory.
    unsafe {
        libc::malloc_trim(0);
    }
}

/// The calling thread's CPU time, ms, where available.
#[cfg(feature = "core")]
pub(crate) fn thread_cpu_ms() -> Option<u64> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        // SAFETY: clock_gettime writes the timespec it is given.
        if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut t) } == 0 {
            return Some(t.tv_sec as u64 * 1000 + t.tv_nsec as u64 / 1_000_000);
        }
    }
    None
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::mpsc::{channel, Sender};

    /// Counts samples and reports how decoding ended.
    pub(crate) struct Count(pub u64, pub Sender<(u64, bool)>);

    impl Heard for Count {
        fn samples(&mut self, _rate: u32, _channels: usize, samples: &[f32]) {
            self.0 += samples.len() as u64;
        }
        fn done(self: Box<Self>, whole: bool) {
            let _ = self.1.send((self.0, whole));
        }
    }

    pub(crate) fn wav(frames: usize) -> Vec<u8> {
        let data = (frames * 4) as u32;
        let mut w = Vec::new();
        w.extend_from_slice(b"RIFF");
        w.extend_from_slice(&(36 + data).to_le_bytes());
        w.extend_from_slice(b"WAVEfmt ");
        w.extend_from_slice(&16u32.to_le_bytes());
        w.extend_from_slice(&1u16.to_le_bytes());
        w.extend_from_slice(&2u16.to_le_bytes());
        w.extend_from_slice(&44_100u32.to_le_bytes());
        w.extend_from_slice(&(44_100u32 * 4).to_le_bytes());
        w.extend_from_slice(&4u16.to_le_bytes());
        w.extend_from_slice(&16u16.to_le_bytes());
        w.extend_from_slice(b"data");
        w.extend_from_slice(&data.to_le_bytes());
        w.extend((0..frames * 2).flat_map(|i| ((i as i16).wrapping_mul(7)).to_le_bytes()));
        w
    }

    fn fed(bytes: &[u8], piece: usize, whole: bool, wait: bool) -> (u64, bool) {
        let (tx, rx) = channel();
        let mut l = Box::new(Listening::start(Some("wav".into()), wait, Box::new(Count(0, tx))).unwrap());
        for p in bytes.chunks(piece) {
            l.take(p);
        }
        l.end(whole);
        rx.recv().unwrap()
    }

    #[test]
    fn decoded_as_it_arrives() {
        let frames = 44_100 * 40;
        let song = wav(frames);
        assert!(song.len() > 3 * PIPE, "more than the pipe holds: the fetch waits for the decoder");
        assert_eq!(fed(&song, 64 << 10, true, true), (frames as u64 * 2, true), "every sample, and whole");
        let (_, whole) = fed(&song[..song.len() / 2], 64 << 10, false, true);
        assert!(!whole, "a fetch that broke off is not a measured song");
        // Dropped half way: not whole.
        let (tx, rx) = channel();
        let mut l = Listening::start(Some("wav".into()), true, Box::new(Count(0, tx))).unwrap();
        l.take(&song[..PIPE / 2]);
        drop(l);
        assert!(!rx.recv().unwrap().1);
    }

    /// A decoder or analyser that panics on a song ends its measuring, not the fetch, which waits for it
    /// with the pipe full.
    #[test]
    fn a_panic_while_measuring_lets_the_fetch_go_on() {
        struct Fails(Sender<bool>);
        impl Heard for Fails {
            fn samples(&mut self, _rate: u32, _channels: usize, _samples: &[f32]) {
                panic!("a damaged song");
            }
            fn done(self: Box<Self>, whole: bool) {
                let _ = self.0.send(whole);
            }
        }
        let song = wav(44_100 * 40);
        let ((tx, ended), (fetched, done)) = (channel(), channel());
        std::thread::spawn(move || {
            let mut l = Listening::start(Some("wav".into()), true, Box::new(Fails(tx))).unwrap();
            song.chunks(64 << 10).for_each(|p| l.take(p));
            l.end(true);
            fetched.send(())
        });
        assert_eq!(done.recv_timeout(nori_testdir::STUCK), Ok(()), "every byte fetched");
        assert_eq!(ended.recv_timeout(nori_testdir::STUCK), Ok(false), "and not a measured song");
    }

    /// The turns' clock: each reading a millisecond of work after the last.
    struct Ticking(std::cell::Cell<Instant>);

    impl Ticking {
        fn new() -> Ticking {
            Ticking(std::cell::Cell::new(Instant::now()))
        }

        /// A turn on this clock, past the last slice's gap.
        fn turn(&self, steps: &Steps) -> Option<i64> {
            self.0.set(self.0.get() + Duration::from_secs(3600));
            steps.turn_on(&|| {
                self.0.set(self.0.get() + Duration::from_millis(1));
                self.0.get()
            })
        }
    }

    /// `bytes` fed to a song decoded on turns in `piece`s, a turn after each and then until it is
    /// done: what it heard, how it ended, and the turns that found something to do.
    fn fed_on_turns(bytes: &[u8], piece: usize, whole: bool) -> ((u64, bool), u32) {
        let steps = Steps::default();
        let clock = Ticking::new();
        let (tx, rx) = channel();
        let mut l = Listening::on_turns(Some("wav".into()), Box::new(Count(0, tx)), &steps);
        let mut busy = 0;
        for p in bytes.chunks(piece) {
            l.take(p);
            busy += clock.turn(&steps).is_some() as u32;
        }
        l.end(whole);
        let mut k = 0;
        loop {
            if let Ok(heard) = rx.try_recv() {
                return (heard, busy);
            }
            k += 1;
            busy += clock.turn(&steps).is_some() as u32;
            assert!(k < 100_000, "never done");
        }
    }

    #[test]
    fn decoded_on_turns() {
        let frames = 44_100 * 40;
        let song = wav(frames);
        let (heard, _) = fed_on_turns(&song, 64 << 10, true);
        assert_eq!(heard, (frames as u64 * 2, true), "every sample, and whole");
        assert!(!fed_on_turns(&song[..song.len() / 2], 64 << 10, false).0 .1, "a fetch that broke off is not a measured song");
        // Most of a song waiting at once: decoded over turns, each a slice.
        let long = wav(44_100 * 60 * 5);
        let (heard, busy) = fed_on_turns(&long, long.len(), true);
        assert!(heard.1 && busy > 1, "{busy} slices");
    }

    #[test]
    fn decoded_on_turns_waits_for_a_header() {
        let steps = Steps::default();
        let clock = Ticking::new();
        let (tx, rx) = channel();
        let song = wav(44_100 * 60);
        let mut l = Listening::on_turns(Some("wav".into()), Box::new(Count(0, tx)), &steps);
        l.take(&song[..OPEN_AFTER - 1]);
        assert_eq!(clock.turn(&steps), None, "too little to open: waits for the fetch's wake");
        assert!(rx.try_recv().is_err());
        drop(l);
        assert_eq!(clock.turn(&steps), None);
        assert!(!rx.try_recv().unwrap().1, "dropped: not whole");
    }

    #[test]
    fn non_waiting_fetch_abandons_decoding() {
        let song = wav(44_100 * 20);
        assert!(song.len() > PIPE, "more than the pipe holds");
        let (tx, rx) = channel();
        let mut l = Box::new(Listening::start(Some("wav".into()), false, Box::new(Count(0, tx))).unwrap());
        // The pipe stays locked through the whole take: only a fetch that never waits gives up.
        l.take(&song);
        assert!(l.pipe.s.lock().overflowed, "gave up rather than wait on the decoder");
        l.end(true);
        assert!(!rx.recv().unwrap().1, "given up: not kept as measured");
    }
}
