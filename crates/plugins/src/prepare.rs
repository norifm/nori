//! Song preparation and AutoMix analysis: the enabled plugins exporting `preparation` or `automix`
//! hear the songs as the player reads them (the one decode), on a thread of their own. The player's
//! tap copies samples into a feed made when the song starts and never waits: what the feed can't take
//! (it is full, or the thread is taking a block from it) is dropped, and the plugin is told where the
//! samples it gets start. The thread wakes when a feed is half full and at the song's end, and sleeps
//! while no song is read. What a plugin makes is kept in memory for the last few songs: prepared data
//! goes to its sound stage, analysis data to its `refine`.

use std::collections::{BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::task::Waker;

use nori_model::{ItemKey, Keyed, Song};
use nori_player::pcm::Format;
use nori_player::stage::{Preparing, Tap};

use crate::convert::song_out;
use crate::Worker;

/// Seconds of samples a feed holds.
const FEED_S: usize = 8;
/// Songs whose data is kept.
const KEPT: usize = 4;

/// A plugin that hears songs: its instance for this work, and which of the two points it exports.
pub(crate) struct Hearer {
    pub(crate) id: String,
    pub(crate) worker: Worker,
    pub(crate) prepares: bool,
    pub(crate) analyses: bool,
}

/// What plugins made of songs: song, plugin id, data.
type Made = VecDeque<(ItemKey, String, Arc<[u8]>)>;

type Wake = Arc<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>>;

/// Finds a queued song's record (the open profile's).
pub type Songs = Arc<dyn Fn(&ItemKey) -> Option<Song> + Send + Sync>;

/// The plugins that hear songs, and what they made. Made at first need, while one is enabled.
pub struct Preparation {
    to: Mutex<mpsc::Sender<Job>>,
    /// Wakes the thread that hears the songs, for their feeds.
    hears: Waker,
    prepared: Arc<Mutex<Made>>,
    analysed: Arc<Mutex<Made>>,
    /// The song being heard, told when it is done.
    hearing: Arc<(Mutex<Option<ItemKey>>, Condvar)>,
    wake: Wake,
    songs: Songs,
}

/// A song to hear: its record, format, first frame and feed.
struct Job {
    song: Song,
    format: Format,
    from: u64,
    feed: Arc<Feed>,
}

/// Samples on their way from the player's tap to the thread.
struct Feed {
    ring: Mutex<Ring>,
    /// The ring is half full or the song ended: the thread takes what it holds. It waits without the
    /// ring, so the tap finds it taken only while a block is copied out.
    ready: AtomicBool,
    hears: Waker,
    /// No plugin wants the song: the tap copies nothing.
    unwanted: AtomicBool,
}

struct Ring {
    samples: Vec<f32>,
    len: usize,
    /// The frame of the first sample held.
    at: u64,
    end: Option<End>,
}

/// How the player's feed of a song ended.
#[derive(Clone, Copy)]
enum End {
    /// The song played to its end.
    Whole,
    /// The player let it go before.
    Cut,
}

impl Feed {
    fn new(format: Format, from: u64, hears: Waker) -> Feed {
        let ring = Ring { samples: vec![0.0; format.rate as usize * format.channels.max(1) * FEED_S], len: 0, at: from, end: None };
        Feed { ring: Mutex::new(ring), ready: AtomicBool::new(false), hears, unwanted: AtomicBool::new(false) }
    }

    /// Wakes the thread once, as the feed becomes ready: it may be waiting for a plugin's answer.
    fn wake(&self) {
        if !self.ready.swap(true, Ordering::AcqRel) {
            self.hears.wake_by_ref();
        }
    }

    /// Parks the thread until the tap wakes it.
    fn wait(&self) {
        while !self.ready.swap(false, Ordering::AcqRel) {
            std::thread::park();
        }
    }
}

/// The player's end of a feed, and the frame of the next samples it is given.
struct FeedTap {
    feed: Arc<Feed>,
    next: u64,
    channels: usize,
}

impl Tap for FeedTap {
    fn samples(&mut self, interleaved: &[f32]) {
        let at = self.next;
        self.next += (interleaved.len() / self.channels) as u64;
        if self.feed.unwanted.load(Ordering::Relaxed) {
            return;
        }
        // The thread may hold it for a moment: those samples are dropped, never waited for.
        let Ok(mut r) = self.feed.ring.try_lock() else { return };
        if r.len == 0 {
            r.at = at;
        }
        // After a gap what is held goes first; the samples start anew once it is taken.
        if r.at + (r.len / self.channels) as u64 == at && r.len + interleaved.len() <= r.samples.len() {
            let from = r.len;
            r.samples[from..from + interleaved.len()].copy_from_slice(interleaved);
            r.len += interleaved.len();
        }
        let half = r.len * 2 >= r.samples.len();
        drop(r);
        if half {
            self.feed.wake();
        }
    }

    fn end(&mut self) {
        if let Ok(mut r) = self.feed.ring.lock() {
            r.end = Some(End::Whole);
        }
        self.feed.wake();
    }
}

impl Drop for FeedTap {
    fn drop(&mut self) {
        if let Ok(mut r) = self.feed.ring.lock() {
            r.end.get_or_insert(End::Cut);
        }
        self.feed.wake();
    }
}

impl Preparation {
    /// Over `hearers`, finding songs with `songs`; None without a thread for it.
    pub(crate) fn start(hearers: Vec<Hearer>, songs: Songs) -> Option<Arc<Preparation>> {
        let (to, jobs) = mpsc::channel::<Job>();
        let (prepared, analysed, wake): (Arc<Mutex<Made>>, Arc<Mutex<Made>>, Wake) = Default::default();
        let hearing: Arc<(Mutex<Option<ItemKey>>, Condvar)> = Arc::default();
        let (p, a, w, h) = (prepared.clone(), analysed.clone(), wake.clone(), hearing.clone());
        let hears = std::thread::Builder::new()
            .name("nori-prepare".into())
            .spawn(move || {
                for job in jobs {
                    *h.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(job.song.key());
                    hear(&hearers, job, &p, &a, &w);
                    *h.0.lock().unwrap_or_else(PoisonError::into_inner) = None;
                    h.1.notify_all();
                }
            })
            .ok()?
            .thread()
            .clone();
        let hears = nori_tasks::unparks(hears);
        Some(Arc::new(Preparation { to: Mutex::new(to), hears, prepared, analysed, hearing, wake, songs }))
    }

    /// Plugin `plugin`'s AutoMix analysis data for song `id`, if it made any; while the song is still
    /// being heard, waited for at most `budget`.
    pub(crate) fn analysis(&self, id: &ItemKey, plugin: &str, budget: std::time::Duration) -> Option<Vec<u8>> {
        let (hearing, done) = &*self.hearing;
        let g = hearing.lock().unwrap_or_else(PoisonError::into_inner);
        drop(done.wait_timeout_while(g, budget, |h| h.as_ref() == Some(id)).unwrap_or_else(PoisonError::into_inner));
        self.analysed.lock().unwrap_or_else(PoisonError::into_inner).iter().find(|(s, p, _)| s == id && p == plugin).map(|(_, _, d)| d.to_vec())
    }
}

/// Keeps `data`, the newest of [`KEPT`] songs'.
fn keep(made: &Mutex<Made>, song: &ItemKey, plugin: &str, data: Vec<u8>) {
    let mut m = made.lock().unwrap_or_else(PoisonError::into_inner);
    m.retain(|(s, p, _)| !(s == song && p == plugin));
    m.push_back((song.clone(), plugin.to_string(), data.into()));
    while m.iter().map(|(s, _, _)| s).collect::<BTreeSet<_>>().len() > KEPT {
        let oldest = m.front().map(|(s, _, _)| s.clone());
        m.retain(|(s, _, _)| Some(s) != oldest.as_ref());
    }
}

/// Runs one song through the plugins that want it.
fn hear(hearers: &[Hearer], job: Job, prepared: &Mutex<Made>, analysed: &Mutex<Made>, wake: &Wake) {
    let Job { song, format, from, feed } = job;
    let (rate, channels) = (format.rate, format.channels.max(1) as u8);
    let mut wanting: Vec<(&Hearer, bool, bool)> = Vec::new();
    for h in hearers {
        let s = song_out(&song);
        let prepares = h.prepares && nori_tasks::block_on(h.worker.call(move |st, p| p.nori_plugin_preparation().call_begin(st, &s, rate, channels))).unwrap_or(false);
        let s = song_out(&song);
        // An analysis is of a whole song.
        let analyses = from == 0 && h.analyses && nori_tasks::block_on(h.worker.call(move |st, p| p.nori_plugin_automix().call_begin_analysis(st, &s, rate))).unwrap_or(false);
        if prepares || analyses {
            wanting.push((h, prepares, analyses));
        }
    }
    if wanting.is_empty() {
        feed.unwanted.store(true, Ordering::Relaxed);
        return;
    }
    let ch = channels as usize;
    let mut block = Vec::new();
    loop {
        feed.wait();
        let (at, end) = {
            let mut r = feed.ring.lock().unwrap_or_else(PoisonError::into_inner);
            // Woken again while it took the last block.
            if r.len * 2 < r.samples.len() && r.end.is_none() {
                continue;
            }
            block.clear();
            let len = r.len;
            block.extend_from_slice(&r.samples[..len]);
            let at = r.at;
            r.at += (len / ch) as u64;
            r.len = 0;
            (at, r.end)
        };
        if !block.is_empty() {
            for (h, prepares, analyses) in &wanting {
                if *prepares {
                    let b = block.clone();
                    nori_tasks::block_on(h.worker.call(move |st, p| p.nori_plugin_preparation().call_feed(st, &b, at)));
                }
                if *analyses {
                    let b = block.clone();
                    nori_tasks::block_on(h.worker.call(move |st, p| p.nori_plugin_automix().call_feed_analysis(st, &b)));
                }
            }
        }
        match end {
            Some(End::Cut) => return,
            Some(End::Whole) => break,
            None => {}
        }
    }
    let mut came = false;
    for (h, prepares, analyses) in wanting {
        if prepares {
            if let Some(data) = nori_tasks::block_on(h.worker.call(|st, p| p.nori_plugin_preparation().call_finish(st))).flatten() {
                keep(prepared, &song.key(), &h.id, data);
                came = true;
            }
        }
        if analyses {
            if let Some(data) = nori_tasks::block_on(h.worker.call(|st, p| p.nori_plugin_automix().call_finish_analysis(st))).flatten() {
                keep(analysed, &song.key(), &h.id, data);
            }
        }
    }
    let told = wake.lock().unwrap_or_else(PoisonError::into_inner).clone();
    if let (true, Some(w)) = (came, told) {
        w();
    }
}

impl Preparing for Preparation {
    fn tap(&self, id: &ItemKey, format: Format, from: u64) -> Option<Box<dyn Tap>> {
        let song = (self.songs)(id)?;
        let feed = Arc::new(Feed::new(format, from, self.hears.clone()));
        self.to.lock().unwrap_or_else(PoisonError::into_inner).send(Job { song, format, from, feed: feed.clone() }).ok()?;
        Some(Box::new(FeedTap { feed, next: from, channels: format.channels.max(1) }))
    }

    fn prepared(&self, id: &ItemKey) -> Vec<(String, Arc<[u8]>)> {
        self.prepared.lock().unwrap_or_else(PoisonError::into_inner).iter().filter(|(s, _, _)| s == id).map(|(_, p, d)| (p.clone(), d.clone())).collect()
    }

    fn on_prepared(&self, wake: Arc<dyn Fn() + Send + Sync>) {
        *self.wake.lock().unwrap_or_else(PoisonError::into_inner) = Some(wake);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    struct Count(AtomicUsize);

    impl std::task::Wake for Count {
        fn wake(self: Arc<Self>) {
            self.wake_by_ref();
        }

        fn wake_by_ref(self: &Arc<Self>) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn a_feed_wakes_its_thread_once_each_time_it_becomes_ready() {
        let woken = Arc::new(Count(AtomicUsize::new(0)));
        let format = Format { rate: 10, channels: 1, encoding: nori_player::pcm::Encoding::Float };
        let feed = Arc::new(Feed::new(format, 0, Waker::from(woken.clone())));
        let mut tap = FeedTap { feed: feed.clone(), next: 0, channels: 1 };
        let woke = || woken.0.load(Ordering::Relaxed);
        // 80 samples hold; ready at 40, then full, then each buffer refused.
        for _ in 0..30 {
            tap.samples(&[0.5; 10]);
        }
        assert_eq!(woke(), 1, "woken again by buffers after it was ready");
        feed.wait();
        feed.ring.lock().unwrap().len = 0;
        for _ in 0..4 {
            tap.samples(&[0.5; 10]);
        }
        assert_eq!(woke(), 2, "ready again once taken");
        tap.end();
        assert_eq!(woke(), 2, "its end is seen with what it holds");
    }
}
