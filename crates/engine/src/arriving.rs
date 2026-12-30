//! A song decoded as its bytes arrive (AutoMix's measuring, `core::measure_as_it_comes`): the fetcher
//! (fetching ahead, a download, the next song's loader) hands each piece to a [`Listening`], read by a
//! lowest-priority decoder thread, so the network and CPU wake together.
//!
//! The decoder reads the bytes from the file the fetch writes them to ([`Written`]), where the system still holds them:
//! none are kept here, the fetch never waits for the decoder, and a song nobody needs soon can wait for its turn
//! ([`Turns`]). Where they are in no file at most [`PIPE`] of them wait: a fetch that may wait blocks for room; one that
//! must not (the player's loader) abandons the decoding. The decoder wakes per [`WAKE`] bytes. Only a song fetched whole
//! from its first byte counts as measured.
//!
//! Where there are no threads (an engine its caller drives, the web), the songs are decoded on the
//! caller's turns instead ([`Steps`]), in short slices that leave the audio most of the time.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::Arc;

use std::time::Duration;

use nori_time::Instant;
use parking_lot::{Condvar, Mutex};
use symphonia::core::io::MediaSource;

use crate::cores::Cores;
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
    /// The first bytes came: whether to decode it, once it may be. May block where the song waits in a file
    /// ([`Coming::filed`]).
    fn begin(&mut self, _song: &Coming) -> bool {
        true
    }
    /// What to do with the rest, asked on turns ([`Steps`]).
    fn rest(&self) -> Rest {
        Rest::Decode
    }
    /// Whether nobody needs what is heard soon: it is then decoded on a phone's smallest cores.
    fn may_wait(&self) -> bool {
        true
    }
    /// Decoding ended: `whole` when decoded to the end and the fetch got every byte.
    fn done(self: Box<Self>, whole: bool);
}

/// The file a song is being written to as it comes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    pub path: PathBuf,
    /// The byte of the song it begins with. All before are in the files named earlier.
    pub from: u64,
    /// How many of the song's last bytes may not have reached it yet.
    pub late: u64,
}

/// Bytes in no file that may wait for the decoder.
pub(crate) const PIPE: usize = 2 << 20;
/// A waiting decoder is woken once this many bytes wait (or the song ended).
pub(crate) const WAKE: usize = 256 << 10;
/// Bytes that may wait for decoding on turns: the fetch never waits there, and a song may come faster
/// than slices decode it.
pub(crate) const TURNS_PIPE: usize = 64 << 20;

#[derive(Default)]
struct State {
    /// The bytes that came last and are in none of `files`, up to `came`.
    bytes: VecDeque<u8>,
    /// Bytes of the song that came, that can be read from files, and that the decoder read.
    came: u64,
    filed: u64,
    read: u64,
    /// The files the decoder has yet to open, in order, each with the byte it begins with.
    files: VecDeque<(u64, File)>,
    /// Told when the decoding is abandoned: it may be waiting for its turn.
    turns: Option<Arc<Turns>>,
    /// The fetch ended, and whether whole.
    ended: Option<bool>,
    /// The decoder could not read all that came from the files. To it that is the song's end.
    lost: bool,
    /// The decoder stopped reading: incoming bytes are dropped.
    quit: bool,
    /// A non-waiting fetch found no room, or one that waited is wanted elsewhere: decoding abandoned.
    overflowed: bool,
    reader_waits: bool,
    writer_waits: bool,
    /// Bytes that may pile up before the decoder has to hurry, for a fetch that will not wait for it.
    hurry_at: Option<usize>,
    hurried: bool,
    /// Decoded on turns ([`Steps`]): a read with no bytes is `WouldBlock`, never a wait.
    on_turns: bool,
}

impl State {
    fn room(&self) -> usize {
        (if self.on_turns { TURNS_PIPE } else { PIPE }).saturating_sub(self.bytes.len())
    }

    /// Whether a fetch that does not wait is getting ahead: abandoned, the song would be decoded all over again. Until
    /// less than a wake's worth waits or the last byte came.
    fn hurries(&mut self) -> bool {
        self.hurried = self.ended.is_none() && self.hurry_at.is_some_and(|at| self.bytes.len() >= if self.hurried { WAKE } else { at });
        self.hurried
    }

    fn overflow(&mut self) {
        self.overflowed = true;
        self.let_go();
    }

    fn let_go(&mut self) {
        self.bytes = VecDeque::new();
        self.files.clear();
    }

    /// Bytes the decoder has yet to read.
    fn waiting(&self) -> u64 {
        self.came - self.read
    }

    /// Nobody will need what is decoded.
    fn off(&self) -> bool {
        self.overflowed || self.ended == Some(false)
    }

    /// The bytes before `to` can be read from files: they go from here.
    fn file(&mut self, to: u64) {
        self.filed = self.filed.max(to);
        let here = self.came - self.bytes.len() as u64;
        self.bytes.drain(..self.filed.saturating_sub(here).min(self.bytes.len() as u64) as usize);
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
    /// The file the bytes went to when last asked, and the bytes since.
    written: Option<Written>,
    unasked: usize,
    /// Asks answered with no file so far.
    asked_early: u32,
}

impl Listening {
    /// Starts a decoder thread for a song (`hint`: extension or MIME type) feeding `heard`.
    pub fn start(hint: Option<String>, wait: bool, heard: Box<dyn Heard>) -> Option<Listening> {
        let pipe = Arc::new(Pipe::default());
        {
            let mut s = pipe.s.lock();
            s.hurry_at = (!wait).then_some(2 * WAKE);
        }
        let p = pipe.clone();
        std::thread::Builder::new().name("nori-measure".into()).spawn(move || decode(p, hint, heard)).ok()?;
        Some(Listening { pipe, wait, ended: false, written: None, unasked: WAKE, asked_early: 0 })
    }

    /// A song decoded on `steps`' turns instead of a thread; the fetch never waits.
    pub fn on_turns(hint: Option<String>, heard: Box<dyn Heard>, steps: &Steps) -> Listening {
        let pipe = Arc::new(Pipe::default());
        pipe.s.lock().on_turns = true;
        steps.songs.lock().push(Turned { pipe: pipe.clone(), hint, phase: Phase::Unopened, heard: Some(heard) });
        Listening { pipe, wait: false, ended: false, written: None, unasked: WAKE, asked_early: 0 }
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
        let turns = if whole { None } else { s.turns.take() };
        drop(s);
        turns.inspect(|t| t.changed());
    }
}

/// Ends a song's decoding while its fetch may be waiting for it ([`Listening::abandon`]).
pub(crate) struct Abandon(Arc<Pipe>);

impl Abandon {
    pub(crate) fn now(&self) {
        let mut s = self.0.s.lock();
        if s.ended.is_some() {
            return;
        }
        s.overflow();
        self.0.cv.notify_all();
        let turns = s.turns.take();
        drop(s);
        turns.inspect(|t| t.changed());
    }
}

/// A song on its way, as its decoder sees it before the first sample ([`Heard::begin`]).
pub struct Coming(Arc<Pipe>);

impl Coming {
    /// Its bytes wait in files: the decoder keeps nobody by waiting.
    pub(crate) fn filed(&self) -> bool {
        let s = self.0.s.lock();
        !s.on_turns && !s.files.is_empty()
    }

    pub(crate) fn wanted(&self) -> bool {
        !self.0.s.lock().off()
    }

    /// `turns` hears when it is no longer wanted.
    pub(crate) fn tell(&self, turns: &Arc<Turns>) {
        self.0.s.lock().turns = Some(turns.clone());
    }

    /// Tells whether its decoder waits for bytes.
    pub(crate) fn stall(&self) -> Stall {
        let pipe = self.0.clone();
        Box::new(move || pipe.s.lock().reader_waits)
    }
}

/// When work gets its turn: at once (None), or in the order of the queue.
pub(crate) type Order = Option<usize>;

/// Whether the work that has the turn is held up by the network.
type Stall = Box<dyn Fn() -> bool + Send + Sync>;

/// Work that holds a song's samples or runs the rhythm model, one song at a time but for what is needed soon.
#[derive(Default)]
pub(crate) struct Turns {
    s: Mutex<Line>,
    cv: Condvar,
}

#[derive(Default)]
struct Line {
    next: u64,
    /// Those that have a turn.
    held: Vec<(u64, Stall)>,
    /// Those waiting for one: where in the queue their song is, and when they came. The least goes first.
    waiting: Vec<(usize, u64)>,
}

/// A turn, over when dropped.
pub(crate) struct Hold(Arc<Turns>, u64);

impl Drop for Hold {
    fn drop(&mut self) {
        self.0.s.lock().held.retain(|(n, _)| *n != self.1);
        self.0.cv.notify_all();
    }
}

/// How often one waiting looks whether the network holds up those before it, or its song is needed soon by now.
const LOOK_AGAIN: Duration = Duration::from_secs(10);

/// Songs arriving that may wait for a turn, a thread each. Any more are read back from the disk.
pub(crate) const MAY_WAIT: usize = 3;

impl Turns {
    /// Something changed that those waiting go by.
    pub(crate) fn changed(&self) {
        drop(self.s.lock());
        self.cv.notify_all();
    }

    /// A turn at once where nobody has one or it is needed `soon`; None otherwise.
    pub(crate) fn now(self: &Arc<Self>, soon: bool, stall: Stall) -> Option<Hold> {
        let mut line = self.s.lock();
        (soon || line.held.is_empty()).then(|| self.begin(&mut line, stall))
    }

    fn begin(self: &Arc<Self>, line: &mut Line, stall: Stall) -> Hold {
        line.next += 1;
        line.held.push((line.next, stall));
        Hold(self.clone(), line.next)
    }

    /// Waits for a turn while the work is `wanted`, behind at most `behind` others; None without one.
    pub(crate) fn wait(self: &Arc<Self>, behind: usize, order: impl Fn() -> Order, wanted: impl Fn() -> bool, stall: Stall) -> Option<Hold> {
        let mut line = self.s.lock();
        if line.waiting.len() > behind {
            return None;
        }
        line.next += 1;
        let mut me = (usize::MAX, line.next);
        line.waiting.push(me);
        let mut late = false;
        let turn = loop {
            // Asked without the lock: they take others.
            let (go_on, now) = parking_lot::MutexGuard::unlocked(&mut line, || (wanted(), order()));
            if !go_on {
                break None;
            }
            let Some(place) = now else { break Some(self.begin(&mut line, stall)) };
            if place != me.0 {
                line.waiting.iter_mut().filter(|w| **w == me).for_each(|w| w.0 = place);
                me.0 = place;
                // Another may be first now.
                self.cv.notify_all();
            }
            let first = line.waiting.iter().min() == Some(&me);
            if first && (line.held.is_empty() || late && line.held.iter().all(|(_, stalled)| stalled())) {
                break Some(self.begin(&mut line, stall));
            }
            late = self.cv.wait_for(&mut line, LOOK_AGAIN).timed_out();
        };
        line.waiting.retain(|w| *w != me);
        drop(line);
        self.cv.notify_all();
        turn
    }
}

impl Listening {
    /// The song's next bytes, in order, already written to the file `to` names; None where they are in no file.
    pub fn take_written(&mut self, bytes: &[u8], to: impl FnOnce() -> Option<Written>) {
        self.unasked += bytes.len();
        // Asking may cost a call into the platform.
        if self.unasked < WAKE {
            return self.take(bytes);
        }
        let Some(w) = to() else {
            // The first bytes may not be written yet: asked again before enough came to wake the decoder, which looks
            // once whether the song is in a file.
            self.asked_early += 1;
            self.unasked = if self.asked_early < 4 { WAKE - WAKE / 4 } else { 0 };
            return self.take(bytes);
        };
        self.unasked = 0;
        // Opened now: it may be moved or dropped from the cache before the decoder gets there.
        let new = self.written.as_ref().is_none_or(|had| (&had.path, had.from) != (&w.path, w.from));
        let opened = if new { File::open(&w.path).ok() } else { None };
        let mut s = self.pipe.s.lock();
        if s.quit || s.overflowed {
            return;
        }
        // Bytes before the first file named are only here.
        if new && (opened.is_none() || self.written.is_none() && w.from > s.came - s.bytes.len() as u64) {
            drop(s);
            return self.take(bytes);
        }
        s.files.extend(opened.map(|f| (w.from, f)));
        let came = s.came + bytes.len() as u64;
        let filed = came.saturating_sub(w.late).max(w.from).min(came);
        let kept = (filed.saturating_sub(s.came) as usize).min(bytes.len());
        if kept > 0 {
            s.came += kept as u64;
            s.bytes.clear();
        }
        s.file(filed);
        self.written = Some(w);
        if s.reader_waits && s.waiting() >= WAKE as u64 {
            self.pipe.cv.notify_all();
        }
        drop(s);
        self.take(&bytes[kept..]);
    }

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
            s.came += n as u64;
            bytes = &bytes[n..];
            if s.reader_waits && s.waiting() >= WAKE as u64 {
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
    /// The files it reads, each with the byte it begins with, and where the first one's cursor is.
    files: VecDeque<(u64, File)>,
    cursor: u64,
}

impl Reader {
    fn new(pipe: Arc<Pipe>) -> Reader {
        Reader { pipe, at: 0, taken: 0, head: Vec::with_capacity(HEAD), files: VecDeque::new(), cursor: 0 }
    }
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
    /// Bytes from `at` on, before `to`, of the files that hold them.
    fn read_file(&mut self, at: u64, to: u64, buf: &mut [u8]) -> io::Result<usize> {
        while self.files.get(1).is_some_and(|(from, _)| *from <= at) {
            self.files.pop_front();
            self.cursor = 0;
        }
        let to = self.files.get(1).map_or(to, |(from, _)| to.min(*from));
        let (from, file) = self.files.front_mut().ok_or(io::ErrorKind::NotFound)?;
        if self.cursor != at - *from {
            self.cursor = file.seek(SeekFrom::Start(at - *from))?;
        }
        let want = buf.len().min((to - at) as usize);
        match file.read(&mut buf[..want])? {
            // Not what it was said to be.
            0 if want > 0 => Err(io::Error::other("the song's file is short")),
            n => {
                self.cursor += n as u64;
                Ok(n)
            }
        }
    }

    fn pull(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut s = self.pipe.s.lock();
        loop {
            if s.overflowed {
                return Err(io::Error::other("the fetch went on without the decoder"));
            }
            if s.ended == Some(false) {
                return Err(io::Error::other("the song did not all come"));
            }
            if s.read < s.filed {
                let (at, filed) = (s.read, s.filed);
                self.files.append(&mut s.files);
                drop(s);
                let got = self.read_file(at, filed, buf);
                let mut s = self.pipe.s.lock();
                match &got {
                    Ok(n) => s.read += *n as u64,
                    Err(e) => s.lost |= e.kind() != io::ErrorKind::Interrupted,
                }
                return got;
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
            while s.waiting() < WAKE as u64 && s.ended.is_none() && !s.overflowed {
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
        s.read += n as u64;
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
    {
        let mut s = pipe.s.lock();
        s.reader_waits = true;
        while s.waiting() < WAKE as u64 && s.ended.is_none() && !s.overflowed {
            pipe.cv.wait(&mut s);
        }
        s.reader_waits = false;
    }
    let reader = Reader::new(pipe.clone());
    // A decoder that panics on a damaged song ends like one that fails: the fetch waits for this side.
    let decoded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if !heard.begin(&Coming(pipe.clone())) {
            return Err("left to be read from the disk".into());
        }
        let cores = Cores::default();
        crate::demux::decode_as_it_comes(Box::new(reader), hint.as_deref(), |rate, channels, samples| {
            cores.choose(|| !pipe.s.lock().hurries() && heard.may_wait());
            heard.samples(rate, channels, samples);
            true
        })
    }))
    .unwrap_or_else(|p| Err(crate::panic_words(&*p)));
    // Drop the rest (tags after the music) and wait for the fetch's verdict.
    let whole = {
        let mut s = pipe.s.lock();
        s.quit = true;
        s.let_go();
        pipe.cv.notify_all();
        while s.ended.is_none() {
            pipe.cv.wait(&mut s);
        }
        s.ended == Some(true) && !s.lost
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
                (s.waiting() as usize, s.ended)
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
                    if !self.heard.as_mut().is_none_or(|h| h.begin(&Coming(self.pipe.clone()))) {
                        self.finished(false);
                        continue;
                    }
                    let reader = Reader::new(self.pipe.clone());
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
        s.let_go();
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

pub use nori_player::heap::give_memory_back;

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

    /// Waits for its turn before the first sample, as a song measured does.
    struct InLine(Count, Arc<Turns>, Option<Hold>);

    impl Heard for InLine {
        fn begin(&mut self, song: &Coming) -> bool {
            song.tell(&self.1);
            assert!(song.filed());
            self.2 = self.1.wait(MAY_WAIT, || Some(0), || song.wanted(), song.stall());
            self.2.is_some()
        }
        fn samples(&mut self, rate: u32, channels: usize, samples: &[f32]) {
            self.0.samples(rate, channels, samples);
        }
        fn done(self: Box<Self>, whole: bool) {
            Box::new(self.0).done(whole);
        }
    }

    /// `song` written in files that begin at `parts` and heard by `heard` as it is, the last `late` bytes not there yet.
    fn write(dir: &std::path::Path, song: &[u8], parts: &[usize], late: usize, l: &mut Listening) {
        use std::io::Write;
        let mut held: Vec<u8> = Vec::new();
        let mut files: Vec<(usize, File)> = Vec::new();
        for (k, piece) in song.chunks(48 << 10).enumerate() {
            let at = k * (48 << 10);
            held.extend_from_slice(piece);
            let came = at + piece.len();
            let mut written = came - held.len();
            let upto = came.saturating_sub(late).max(written);
            while written < upto {
                if let Some(from) = parts.iter().copied().filter(|p| *p <= written).max().filter(|p| files.last().is_none_or(|(had, _)| had != p)) {
                    files.push((from, File::create(dir.join(from.to_string())).unwrap()));
                }
                let end = parts.iter().copied().filter(|p| *p > written).min().unwrap_or(usize::MAX).min(upto);
                let bytes: Vec<u8> = held.drain(..end - written).collect();
                files.last_mut().unwrap().1.write_all(&bytes).unwrap();
                written = end;
            }
            l.take_written(piece, || files.last().map(|(from, _)| Written { path: dir.join(from.to_string()), from: *from as u64, late: late as u64 }));
        }
        files.last_mut().unwrap().1.write_all(&held).unwrap();
    }

    #[test]
    fn a_song_in_files_is_read_from_them() {
        let dir = nori_testdir::TempDir::new("arriving-files");
        let frames = 44_100 * 8;
        let song = wav(frames);
        let cases = [
            (vec![0], 0),
            (vec![0, 1 << 20], 20 << 10),
            (vec![0, 300_000, 700_000, 1_200_000], 90_000),
        ];
        for (k, (parts, late)) in cases.into_iter().enumerate() {
            let dir = dir.join(k.to_string());
            std::fs::create_dir(&dir).unwrap();
            let turns = Arc::new(Turns::default());
            let other = turns.now(false, Box::new(|| false));
            let (tx, rx) = channel();
            let mut l = Listening::start(Some("wav".into()), k == 0, Box::new(InLine(Count(0, tx), turns, None))).unwrap();
            // Nobody decodes yet: a fetch that waited for the decoder would wait for good.
            write(&dir, &song, &parts, late, &mut l);
            let kept = l.pipe.s.lock().bytes.len();
            assert!(kept <= late + WAKE + (48 << 10), "{kept} bytes kept");
            // Gone from the cache, it is still there for the one who reads it.
            std::fs::remove_dir_all(&dir).unwrap();
            l.end(true);
            assert!(rx.try_recv().is_err(), "it has no turn yet");
            drop(other);
            assert_eq!(rx.recv().unwrap(), (frames as u64 * 2, true), "every sample, and whole");
        }
    }

    #[test]
    fn a_file_without_the_song_measures_nothing() {
        let dir = nori_testdir::TempDir::new("arriving-short");
        let song = wav(44_100 * 8);
        let path = dir.join("song");
        // Ends in the first piece: a quick decoder has later bytes before they are said to be in a file.
        std::fs::write(&path, &song[..100]).unwrap();
        for (path, from, whole) in [(path.clone(), 0, false), (path, 1 << 40, true), (dir.join("none"), 0, true)] {
            let (tx, rx) = channel();
            let mut l = Listening::start(Some("wav".into()), true, Box::new(Count(0, tx))).unwrap();
            for piece in song.chunks(64 << 10) {
                // One that begins later than the first byte here is no use, nor one that is not there.
                l.take_written(piece, || Some(Written { path: path.clone(), from, late: 0 }));
            }
            l.end(true);
            assert_eq!(rx.recv().unwrap().1, whole, "from {from} of {path:?}");
        }
        // A file nobody was told of. Read once all is written: a quick decoder has those bytes before they are.
        let (tx, rx) = channel();
        let turns = Arc::new(Turns::default());
        let other = turns.now(false, Box::new(|| false));
        let mut l = Listening::start(Some("wav".into()), true, Box::new(InLine(Count(0, tx), turns, None))).unwrap();
        write(&dir, &song, &[0, 300_000, 320_000], 0, &mut l);
        l.end(true);
        drop(other);
        assert!(!rx.recv().unwrap().1);
    }

    #[test]
    fn a_song_waiting_for_its_turn_is_let_go() {
        let dir = nori_testdir::TempDir::new("arriving-let-go");
        let song = wav(44_100 * 8);
        let turns = Arc::new(Turns::default());
        let _other = turns.now(false, Box::new(|| false));
        for abandoned in [false, true] {
            let (tx, rx) = channel();
            let mut l = Listening::start(Some("wav".into()), true, Box::new(InLine(Count(0, tx), turns.clone(), None))).unwrap();
            write(&dir, &song, &[0], 0, &mut l);
            if abandoned {
                l.abandon().now();
            }
            drop(l);
            assert_eq!(rx.recv().unwrap(), (0, false));
        }
    }

    #[test]
    fn turns_go_by_the_queue() {
        let turns = Arc::new(Turns::default());
        let first = turns.now(false, Box::new(|| false)).unwrap();
        assert!(turns.now(false, Box::new(|| false)).is_none(), "one at a time");
        drop(turns.now(true, Box::new(|| false)).expect("at once"));
        let (tx, rx) = channel();
        std::thread::scope(|s| {
            for (k, order) in [3, 1, 2].into_iter().enumerate() {
                let (tx, line) = (tx.clone(), &turns);
                s.spawn(move || {
                    let turn = line.wait(k, || Some(order), || true, Box::new(|| false)).unwrap();
                    assert_eq!(line.s.lock().held.len(), 1);
                    tx.send(order).unwrap();
                    drop(turn);
                });
                while turns.s.lock().waiting.iter().filter(|w| w.0 != usize::MAX).count() <= k {
                    std::thread::yield_now();
                }
            }
            assert!(turns.wait(2, || Some(0), || true, Box::new(|| false)).is_none(), "too many wait");
            assert!(turns.wait(3, || None, || true, Box::new(|| false)).is_some(), "needed now");
            assert!(rx.try_recv().is_err());
            drop(first);
        });
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [1, 2, 3]);
        assert!(turns.s.lock().waiting.is_empty());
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
