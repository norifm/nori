//! Songs heard for the words of their lyrics (nori-core words.rs) where there are no threads and the network runs outside
//! this module, in a worker of the web's: a song the player holds whole in memory is decoded in slices between the audio's
//! turns (`arriving::Steps`), and its samples are handed to the worker, which places the words.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Weak};

use nori_core::words::{Ear, Wanted};
use nori_core::{Core, ItemKey};
use parking_lot::Mutex;
use symphonia::core::io::MediaSource;

use crate::arriving::{Heard, Rest};
use crate::core::Analyses;
use crate::demux::Decoding;

/// What the worker is handed of a song.
pub enum ForWords {
    /// Its next samples, of one channel, answered with [`Elsewhere::taken`].
    Samples { rate: u32, x: Vec<f32> },
    /// That was all of it: where in it are the words of these lyrics ([`Wanted::encoded`])? Answered with [`Elsewhere::answered`].
    Place { lyrics: Vec<u8> },
    /// The rest does not come: what came is let go.
    Dropped,
}

/// Given the songs' samples, each song under a number of its own: the worker outlives the profile whose songs it is given.
pub type Worker = Box<dyn Fn(u32, ForWords) + Send + Sync>;

/// Songs handed over so far.
static SONGS: AtomicU32 = AtomicU32::new(0);
/// Parts of a song, a second each, that may wait for the worker, which has to be loaded and may be slower than decoding.
const AHEAD: u32 = 30;

pub struct Elsewhere {
    analyses: Arc<Analyses>,
    worker: Worker,
    /// Asks for a turn.
    wake: Box<dyn Fn() + Send + Sync>,
    now: Mutex<Option<Now>>,
}

/// The song decoded, or waiting for the worker's answer.
struct Now {
    core: Arc<Core>,
    wanted: Wanted,
    song: u32,
    /// Parts the worker was given and has not taken.
    ahead: u32,
}

impl Ear for Elsewhere {
    fn listen(self: Arc<Self>) {
        (self.wake)();
    }
}

impl Drop for Elsewhere {
    fn drop(&mut self) {
        if let Some(now) = self.now.get_mut().take() {
            (self.worker)(now.song, ForWords::Dropped);
        }
    }
}

impl Elsewhere {
    /// Hears the songs of `analyses`' profile from now on, while the caller keeps what this returns.
    pub fn new(analyses: Arc<Analyses>, worker: Worker, wake: Box<dyn Fn() + Send + Sync>) -> Arc<Elsewhere> {
        let me = Arc::new(Elsewhere { analyses, worker, wake, now: Mutex::default() });
        if let Some(client) = me.analyses.client() {
            let ear: Arc<dyn Ear> = me.clone();
            client.core().heard_by(Arc::downgrade(&ear));
        }
        me
    }

    /// Takes up the next wanted song that is all there: a file of this device's, or one `held` has the bytes of.
    pub fn turn(self: &Arc<Self>, held: impl Fn(&ItemKey) -> Option<Box<dyn MediaSource>>) {
        if self.now.lock().is_some() {
            return;
        }
        let Some(client) = self.analyses.client() else { return };
        let core = client.core();
        for wanted in core.words_wanted() {
            if core.words_too_long(&wanted) {
                core.words_failed(&wanted);
                continue;
            }
            let file = client.file_of(&wanted.song).and_then(|f| f.open().ok());
            let Some(source) = file.or_else(|| held(&wanted.song)) else { continue };
            let Ok(decoding) = Decoding::open(source, None, true) else {
                core.words_failed(&wanted);
                continue;
            };
            let song = SONGS.fetch_add(1, Ordering::Relaxed);
            *self.now.lock() = Some(Now { core: core.clone(), wanted: wanted.clone(), song, ahead: 0 });
            self.analyses.decode_on_turns(decoding, Box::new(Hearing { to: Arc::downgrade(self), wanted, song, rate: 0, x: Vec::new() }));
            return;
        }
    }

    /// `f` with the song in hand if it still is `song`.
    fn with<T>(&self, song: u32, f: impl FnOnce(&mut Now) -> T) -> Option<T> {
        self.now.lock().as_mut().filter(|now| now.song == song).map(f)
    }

    fn over(&self, song: u32) -> Option<Now> {
        self.now.lock().take_if(|now| now.song == song)
    }

    /// The worker heard one part of `song`.
    pub fn taken(&self, song: u32) {
        let waited = self.with(song, |now| {
            let waited = now.ahead >= AHEAD;
            now.ahead = now.ahead.saturating_sub(1);
            waited
        });
        if waited == Some(true) {
            (self.wake)();
        }
    }

    /// The worker's answer to [`ForWords::Place`]: the lyrics with their words placed, empty when they are not what is
    /// sung, None when it broke.
    pub fn answered(&self, song: u32, placed: Option<Vec<u8>>) {
        let Some(Now { core, wanted, .. }) = self.over(song) else { return };
        match placed {
            Some(placed) => core.words_found(&wanted, placed),
            None => core.words_failed(&wanted),
        }
        (self.wake)();
    }
}

/// Hands a song's samples on, a second at a time.
struct Hearing {
    to: Weak<Elsewhere>,
    wanted: Wanted,
    song: u32,
    rate: u32,
    x: Vec<f32>,
}

impl Hearing {
    fn hand(&mut self) {
        let x = std::mem::take(&mut self.x);
        let Some(to) = self.to.upgrade().filter(|_| !x.is_empty()) else { return };
        if to.with(self.song, |now| now.ahead += 1).is_some() {
            (to.worker)(self.song, ForWords::Samples { rate: self.rate, x });
        }
    }
}

impl Heard for Hearing {
    fn samples(&mut self, rate: u32, channels: usize, samples: &[f32]) {
        self.rate = rate;
        self.x.extend(samples.chunks_exact(channels).map(|frame| frame.iter().sum::<f32>() / channels as f32));
        if self.x.len() >= rate as usize {
            self.hand();
        }
    }

    fn rest(&self) -> Rest {
        let rest = |now: &mut Now| if !now.core.words_awaited(&self.wanted) { Rest::Leave } else if now.ahead >= AHEAD { Rest::Wait } else { Rest::Decode };
        self.to.upgrade().and_then(|to| to.with(self.song, rest)).unwrap_or(Rest::Leave)
    }

    fn done(mut self: Box<Self>, whole: bool) {
        self.hand();
        let Some(to) = self.to.upgrade() else { return };
        if whole {
            if to.with(self.song, |_| ()).is_some() {
                if let Some(lyrics) = self.wanted.encoded() {
                    (to.worker)(self.song, ForWords::Place { lyrics });
                } else {
                    (to.worker)(self.song, ForWords::Dropped);
                    to.answered(self.song, None);
                }
            }
        } else if let Some(Now { core, wanted, .. }) = to.over(self.song) {
            (to.worker)(self.song, ForWords::Dropped);
            // Still wanted, it cannot be decoded.
            if core.words_awaited(&wanted) {
                core.words_failed(&wanted);
            }
            (to.wake)();
        }
    }
}
