//! Post-download work, so playing a downloaded song does none: its lyrics looked up, its analysis read
//! back from disk when it was not measured as it arrived (an MP4, a resumed download, an outdated
//! analysis), and the beat model over its ends when wanted.
//!
//! What a song needs is the core's (`nori_core::transfers::needs`). Songs queue in one line worked by one
//! lowest-priority thread, one decode per song, living only while a song is ready. A song still being
//! measured as it arrives waits until that ends ([`Analyses::kick`]). Lyrics have a line and a thread of
//! their own, one lookup at a time, as the core times them in a lane of their own. Progress phases are
//! the core's (`transfers`).

use std::collections::VecDeque;
use std::sync::{Arc, OnceLock};

use nori_core::transfers::{self, Needs, Saved, Work};
use nori_core::{Core, ItemKey};
use parking_lot::{Condvar, Mutex};

use crate::core::{decode, listen, listens, tempo, Analyses, Decode, Decoded, Shelf};
use crate::cores::Cores;

/// Saved songs waiting to be read back, and whether a thread works through them.
#[derive(Debug, Default)]
struct Line {
    ids: VecDeque<ItemKey>,
    running: bool,
}

impl Line {
    /// Appends new `ids`; returns whether a thread should start.
    fn add(&mut self, ids: impl IntoIterator<Item = ItemKey>) -> bool {
        for id in ids {
            if !self.ids.contains(&id) {
                self.ids.push_back(id);
            }
        }
        self.start()
    }

    /// Whether a thread should start (none runs and something waits).
    fn start(&mut self) -> bool {
        if self.running || self.ids.is_empty() {
            return false;
        }
        self.running = true;
        true
    }

    /// The first song not `busy` (still measured as it arrives). None ends the thread; [`Analyses::kick`]
    /// restarts it.
    fn next(&mut self, busy: impl Fn(&ItemKey) -> bool) -> Option<ItemKey> {
        match self.ids.iter().position(|id| !busy(id)) {
            Some(i) => self.ids.remove(i),
            None => {
                self.running = false;
                None
            }
        }
    }

    fn idle(&self) -> bool {
        self.ids.is_empty() && !self.running
    }
}

/// The read-back: where downloads are read from (set once), the songs waiting for it and for their
/// lyrics, and the threads' ends.
#[derive(Default)]
pub(crate) struct ReadBack {
    shelf: OnceLock<Box<dyn Shelf>>,
    line: Mutex<Line>,
    lyrics: Mutex<Line>,
    /// Signalled when a thread ends, for [`Analyses::wait`].
    ended: Condvar,
    lyrics_ended: Condvar,
}

/// What `id` needs once saved; `measuring`: it is being measured as it arrives.
fn needs_of(core: &Core, id: &ItemKey, measuring: bool) -> (Needs, Saved) {
    let one = vec![id.clone()];
    let analysable = nori_core::queue::analysable(&id.id);
    let saved = Saved {
        analysable,
        measuring,
        analysed: analysable && core.analysis_missing(one.clone()).is_ok_and(|m| m.is_empty()),
        model_on: core.download_beats(),
        beats_done: analysable && core.analysis_neural_missing(one).is_ok_and(|m| m.is_empty()),
    };
    (transfers::needs(saved), saved)
}

impl Analyses {
    /// Sets where downloads are read back from; the first call wins.
    pub fn install(&self, shelf: Box<dyn Shelf>) {
        let _ = self.read_back.shelf.set(shelf);
    }

    /// Probes finished download `id`'s saved file through the installed shelf and persists its actual
    /// [`nori_player::types::FileQuality`] onto its `downloads` row.
    pub fn probe_download(&self, id: &ItemKey) -> Option<nori_player::types::FileQuality> {
        let client = self.client()?;
        let core = client.core();
        let whole = self.read_back.shelf.get()?.whole(id)?;
        let pieces = crate::pieces::Pieces::open(&whole.files).ok()?;
        let duration_s = core.download_duration(id);
        let fq = crate::demux::probe_file(Box::new(pieces), None, duration_s)?;
        if let Err(e) = core.download_record_quality(id.clone(), fq.clone()) {
            nori_core::alog::info(&format!("download {id}: could not record quality: {e}"));
        }
        Some(fq)
    }

    /// Probes every finished download in `ids` whose actual file quality has not been recorded yet.
    pub fn probe_downloads(&self, ids: &[ItemKey]) {
        let Some(client) = self.client() else { return };
        let core = client.core();
        for id in ids {
            if core.download_needs_probe(id.clone()) {
                self.probe_download(id);
            }
        }
    }

    /// `song` with the actual file quality of what is playing (`playing`) or saved as its download,
    /// probing an unprobed finished download on disk on demand.
    pub fn song_shown(&self, song: nori_core::Song, playing: Option<nori_player::types::FileQuality>) -> nori_core::Song {
        if let (None, Some(client)) = (&playing, self.client()) {
            let key = nori_core::Keyed::key(&song);
            if client.core().download_needs_probe(key.clone()) {
                self.probe_download(&key);
            }
        }
        self.song_now(song, playing)
    }

    /// Like [`Analyses::song_shown`], without disk probing when `playing` is None (safe on quick status reads).
    pub fn song_now(&self, song: nori_core::Song, playing: Option<nori_player::types::FileQuality>) -> nori_core::Song {
        let Some(client) = self.client() else {
            return match playing {
                Some(fq) => song.with_file(fq),
                None => song,
            };
        };
        let core = client.core();
        // The playing stream can differ from the download. Only a disk probe may mark it probed.
        if let Some(fq) = playing { return song.with_file(fq) }
        core.song_shown(song, None)
    }

    /// `ids` just finished downloading: looks up their lyrics, marks what else each needs and queues those
    /// needing a read-back.
    pub fn saved(self: &Arc<Self>, ids: Vec<ItemKey>) {
        let Some(client) = self.client() else { return };
        let waiting: Vec<ItemKey> = ids.iter().filter(|id| client.core().transfers().with(|t| t.waits(id, Work::Lyrics))).cloned().collect();
        // A cached lyric can finish immediately. Mark analysis first so Android never sees
        // an empty batch between the two and releases the download service's CPU lock.
        self.plan(ids, true);
        if self.read_back.lyrics.lock().add(waiting) {
            self.spawn_lyrics();
        }
    }

    /// "Analyse downloaded songs" (`Core::download_unanalysed`): as [`Analyses::saved`] without lyrics.
    /// Returns how many were queued.
    pub fn analyse(self: &Arc<Self>, ids: Vec<ItemKey>) -> u32 {
        self.plan(ids, false)
    }

    fn plan(self: &Arc<Self>, ids: Vec<ItemKey>, download: bool) -> u32 {
        // Without a shelf nothing is marked, so nothing waits forever.
        let (Some(_), Some(client)) = (self.read_back.shelf.get(), self.client()) else { return 0 };
        let core = client.core();
        let mut line = Vec::new();
        for id in ids {
            let measuring = self.arrivals.lock().has(&id);
            let (needs, s) = needs_of(core, &id, measuring);
            if core.transfers().with(|t| t.plan(&id, needs, download.then_some(needs.analysis && !s.measuring))) {
                line.push(id);
            }
        }
        let n = line.len() as u32;
        if n > 0 {
            nori_core::alog::info(&format!("{n} saved songs to read back"));
            if self.read_back.line.lock().add(line) {
                self.spawn();
            }
        }
        n
    }

    /// A song's measuring as it arrived ended: resume the line.
    pub(crate) fn kick(self: &Arc<Self>) {
        if self.read_back.shelf.get().is_some() && self.read_back.line.lock().start() {
            self.spawn();
        }
    }

    /// Blocks until both lines are empty (scripts and tests).
    pub fn wait(&self) {
        let mut line = self.read_back.line.lock();
        while !line.idle() {
            self.read_back.ended.wait(&mut line);
        }
        drop(line);
        let mut lyrics = self.read_back.lyrics.lock();
        while !lyrics.idle() {
            self.read_back.lyrics_ended.wait(&mut lyrics);
        }
    }

    fn spawn_lyrics(self: &Arc<Self>) {
        let me = self.clone();
        if std::thread::Builder::new().name("nori-lyrics".into()).spawn(move || me.look_up_lyrics()).is_err() {
            self.read_back.lyrics.lock().running = false;
        }
    }

    /// Looks up the lyrics of the songs in line, one at a time, those that still wait for them.
    fn look_up_lyrics(&self) {
        loop {
            let next = self.read_back.lyrics.lock().next(|_| false);
            let Some(id) = next else { break };
            let Some(client) = self.client() else { continue };
            if client.core().transfers().with(|t| t.waits(&id, Work::Lyrics)) {
                nori_core::transport::block_on(client.lyrics_for_download(id));
            }
        }
        self.read_back.lyrics_ended.notify_all();
    }

    fn spawn(self: &Arc<Self>) {
        let me = self.clone();
        if std::thread::Builder::new().name("nori-process".into()).spawn(move || me.run()).is_err() {
            self.read_back.line.lock().running = false;
        }
    }

    fn run(&self) {
        crate::arriving::lower_priority();
        loop {
            let next = self.read_back.line.lock().next(|id| self.arrivals.lock().has(id));
            let Some(id) = next else { break };
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.process(&id)));
            if let Err(p) = done {
                nori_core::alog::info(&format!("reading {id} back: {}", crate::panic_words(&*p)));
                if let Some(c) = self.client() {
                    finish(c.core(), &id);
                }
            }
        }
        self.read_back.ended.notify_all();
    }

    /// Reads `id` back for its pending analysis and beat model run.
    fn process(&self, id: &ItemKey) {
        let Some(client) = self.client() else { return };
        let core = client.core();
        let tracker = core.transfers();
        let (analysis, beats) = tracker.with(|t| (t.waits(id, Work::Analysis), t.waits(id, Work::Beats)));
        if !analysis && !beats {
            return;
        }
        let one = vec![id.clone()];
        // It may have been measured elsewhere since it was saved.
        let classical = analysis && !core.analysis_missing(one.clone()).unwrap_or_default().is_empty();
        if analysis && !classical {
            tracker.with(|t| t.work_done(id, Work::Analysis));
        }
        let read = beats && (classical || !core.analysis_neural_missing(one).unwrap_or_default().is_empty());
        if beats && !read {
            tracker.with(|t| t.work_done(id, Work::Beats));
        }
        if !classical && !read {
            return;
        }
        if !classical && self.has_kept(core, id) && listens(core, read) {
            let _turn = self.turn_for(id, true);
            if let Some((measured, sounds)) = self.take_kept(core, id) {
                tracker.with(|t| t.working(id, Work::Beats));
                listen(self, core, id, sounds, measured);
                crate::arriving::give_memory_back();
                tracker.with(|t| t.work_done(id, Work::Beats));
                return self.replan();
            }
        }
        let shelf = self.read_back.shelf.get().expect("a song is lined up only once a shelf is installed");
        let Some((pieces, hint)) = shelf.whole(id).and_then(|w| Some((crate::pieces::Pieces::open(&w.files).ok()?, w.hint))) else {
            nori_core::alog::info(&format!("reading {id} back: not whole on the disk"));
            return finish(core, id);
        };
        tracker.with(|t| t.working(id, if classical { Work::Analysis } else { Work::Beats }));
        let listen_now = listens(core, read);
        if read && !listen_now {
            tracker.with(|t| t.work_done(id, Work::Beats));
            if !classical {
                return;
            }
        }
        let song = core.download_song(id);
        let expected_ms = song.as_ref().map_or(0, |s| s.duration as i64 * 1000);
        let hint = hint.or_else(|| song.map(|s| s.suffix).filter(|s| !s.is_empty()));
        let cpu = crate::arriving::thread_cpu_ms();
        // Abandoned once it no longer waits (cancelled or timed out).
        let cores = Cores::default();
        let turn = self.turn_for(id, !classical);
        let decoded = decode(id, "reading back", Box::new(pieces), hint.as_deref(), expected_ms, if listen_now { Decode::WholeAndEnds } else { Decode::Whole }, || {
            cores.choose(|| !self.needs_soon(id, !classical));
            tracker.with(|t| t.waits(id, Work::Analysis) || t.waits(id, Work::Beats))
        });
        let Some(Decoded { stream, ends }) = decoded else { return };
        let measured = stream.and_then(|s| if classical { core.analysis_finish_whole(id, s, expected_ms) } else { core.analysis_again(id, s, expected_ms) }.ok().flatten());
        nori_core::alog::info(&match &measured {
            Some(m) => format!("analysed {id} from the disk: {}", tempo(&m.track)),
            None => format!("analysed {id} from the disk: not stored"),
        });
        let stored = measured.is_some();
        let sounds = measured.as_ref().zip(ends).map(|(m, ends)| ends.listen(&m.track));
        if classical {
            tracker.with(|t| t.work_done(id, Work::Analysis));
        }
        if listen_now {
            if let Some((sounds, measured)) = sounds.zip(measured) {
                if classical {
                    tracker.with(|t| t.working(id, Work::Beats));
                }
                listen(self, core, id, sounds, measured);
                crate::arriving::give_memory_back();
            }
            tracker.with(|t| t.work_done(id, Work::Beats));
        }
        drop(turn);
        if let (Some(a), Some(b)) = (cpu, crate::arriving::thread_cpu_ms()) {
            nori_core::alog::info(&format!("reading {id} back took {} ms of CPU", b.saturating_sub(a)));
        }
        if stored {
            self.replan();
        }
    }

    /// Replans what was planned without a song just stored.
    fn replan(&self) {
        let measurers = self.arrivals.lock().measurers();
        for m in measurers {
            m.stored_elsewhere();
        }
    }
}

/// Marks `id`'s post-download work done.
fn finish(core: &Core, id: &ItemKey) {
    core.transfers().with(|t| {
        t.work_done(id, Work::Analysis);
        t.work_done(id, Work::Beats);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use nori_core::ItemKey;

    fn ids(v: &[&str]) -> Vec<ItemKey> {
        v.iter().map(|s| ItemKey::own(*s)).collect()
    }

    #[test]
    fn line_drains_skipping_busy() {
        let mut line = Line::default();
        assert!(!line.start(), "nothing to do: no thread");
        assert!(line.add(ids(&["a", "b", "c"])), "the first songs start a thread");
        assert!(!line.add(ids(&["d", "b"])), "one is running: the songs join its line, b keeps its place");
        assert_eq!(line.ids, ids(&["a", "b", "c", "d"]));
        let arriving = |id: &ItemKey| id.id == "b";
        let mut order = Vec::new();
        while let Some(id) = line.next(arriving) {
            order.push(id);
            assert!(line.running, "one thread, one song at a time");
        }
        assert_eq!(order, ids(&["a", "c", "d"]), "b is still measured as it comes: left for later");
        assert!(!line.running, "nothing ready: the thread ends");
        assert!(!line.idle(), "b still waits");
        // Its measuring ended: the thread starts again for it.
        assert!(line.start());
        assert!(!line.start(), "not twice");
        assert_eq!(line.next(|_| false), Some(ItemKey::own("b")));
        assert_eq!(line.next(|_| false), None);
        assert!(line.idle(), "nothing lingers");
    }
}
