//! Saving the queue in the core's database. The song store is nori-queue's.

use std::borrow::Borrow;
use std::collections::HashMap;
use std::sync::Arc;

use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};

use nori_model::Keyed;

use crate::previous::{Pending, PreviousRows};
use crate::{Core, PlayQueue, Song};

pub use nori_queue::measuring;
pub use nori_queue::queue::*;
pub use nori_queue::Session;
use nori_player::playlist::Playlist;
use nori_queue::playlist::Hand;

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Core {
    pub fn save_queue(&self, queue: PlayQueue) -> crate::Result<()> {
        let mut saved = self.saved_queue.lock();
        *saved = None;
        let list = QueueList {
            index: queue.index,
            position: queue.position_ms,
            origin: queue.origin,
            order: queue.order,
            repeat: queue.repeat,
            queued: queue.queued,
            auto: queue.auto,
            arranged: queue.arranged,
            ..Default::default()
        };
        self.write_queue(list, &queue.songs, None, None).map(drop)
    }

    /// Whether the saved queue has a song to resume while the app is not running. Reads no whole song.
    pub fn queue_saved(&self) -> crate::Result<bool> {
        let mut c = self.db.lock();
        let tx = c.transaction_with_behavior(TransactionBehavior::Deferred)?;
        let Some(queue) = queue_list(&tx)? else { return Ok(false) };
        let mut st = tx.prepare_cached("SELECT source FROM queue_songs WHERE server=sid() AND id>=?1 AND id<?2 AND song_id<>''")?;
        for (first, count) in queue.rows {
            let mut rows = st.query([first, first.saturating_add(count)])?;
            while let Some(row) = rows.next()? {
                if self.restores_source(row.get_ref(0)?.as_str_or_null().map_err(rusqlite::Error::from)?) {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    pub fn load_queue(&self) -> crate::Result<PlayQueue> {
        self.read_previous();
        let q = self.read_queue()?;
        let (stored, len) = (q.stored(), q.songs.len());
        let q = self.register_saved(self.restorable(q));
        if let Some((stamp, rows)) = stored.filter(|_| q.songs.len() == len) {
            self.queue_loaded(stamp, rows, &q.songs);
        }
        Ok(q)
    }
}

impl Core {
    /// Save the audible entry (list index and sequence) and its position. During a crossfade
    /// the queue can already be on the next song. Without a reading, use the queue's current entry.
    pub fn playlist_save_heard(&self, heard: Option<(usize, u64)>, position_ms: u64) -> crate::Result<()> {
        let (mut queue, position) = self.queue_taken_at(self.stored_queue_at(), heard, position_ms);
        queue.previous = self.pending_previous(queue.at);
        self.queue_save(&queue, position)
    }

    pub(crate) fn stored_queue_at(&self) -> Option<QueueAt> {
        // Android takes its snapshot on the main thread. If a save holds the lock through its
        // transaction, capture the whole queue now and let the writer check its revision later.
        self.saved_queue.try_lock().and_then(|saved| saved.as_ref().map(|s| s.at))
    }

    /// The queue as it is now. Its songs are copied only when it is not the one `stored`: a song ending, a
    /// pause or a seek then saves the place alone, however long the queue.
    pub(crate) fn queue_taken(&self, stored: Option<QueueAt>) -> QueueTaken {
        let mut queue = self.queue_taken_at(stored, None, 0).0;
        queue.previous = self.pending_previous(queue.at);
        queue
    }

    pub(crate) fn queue_taken_at(&self, stored: Option<QueueAt>, heard: Option<(usize, u64)>, position_ms: u64) -> (QueueTaken, u64) {
        self.session.playing_from(|p, origin, list, arranged| {
            let at = QueueAt::of(p);
            let current = p.current().unwrap_or(0);
            let (index, position) = match heard {
                None => (current, position_ms),
                Some((i, seq)) if p.seqs().get(i) == Some(&seq) => (i, position_ms),
                // An edit moved the entry or removed it. A replacement starts at zero.
                Some((_, seq)) => p.index_of(seq).map_or((current, 0), |i| (i, position_ms)),
            };
            let whole = (stored != Some(at)).then(|| QueueWhole {
                songs: self.session.store(|s| p.ids().iter().map(|id| s.song(id).filter(|_| !is_radio(&id.id)).cloned()).collect()),
                order: p.shuffle_order().map(|o| o.iter().map(|&i| i as u32).collect()),
                hands: (0..p.len()).map(|i| p.hand(i)).collect(),
                started: p.started_by_hand(),
                given: None,
                origin: origin.cloned(),
                list: list.cloned(),
                arranged: arranged(),
            });
            (QueueTaken { at, index: index as u32, whole, previous: None }, position)
        })
    }

    /// Saves the known songs of `queue` (radio streams dropped), its current index, its shuffle order and
    /// the songs' marks remapped to the kept songs. When it did not change since the last save only the place
    /// is written; when it did, where each song stands and the records of those the edit brought. Another
    /// app over the database that saved its own meanwhile has its queue replaced whole.
    pub(crate) fn queue_save(&self, queue: &QueueTaken, position_ms: u64) -> crate::Result<()> {
        let mut saved = self.saved_queue.lock();
        if self.rejected_queue(queue.at) {
            return Ok(());
        }
        // Stored with this queue or not at all: a restore swaps the two, and one without the other would
        // leave the same queue in both places.
        let previous = match &queue.previous {
            Some(pending) => match self.previous_rows(pending)? {
                Some(rows) => Some(rows),
                // A newer change superseded the pair before this snapshot reached the writer.
                None if saved.as_ref().is_none_or(|s| s.at != queue.at) => return Ok(()),
                None => None,
            },
            None => None,
        };
        let settled = |written| {
            if let Some(pending) = queue.previous.as_ref().filter(|_| previous.is_some()) {
                if written { self.previous_written(pending) } else { self.previous_superseded(pending, queue.at) }
            }
        };
        if let Some(s) = saved.as_ref().filter(|s| s.at == queue.at) {
            let (index, position) = s.place(queue.index, position_ms);
            let db = self.db.lock();
            let tx = db.unchecked_transaction()?;
            if save_place(&tx, index, position, &s.stamp, &s.stamp)? {
                if let Some(previous) = &previous {
                    if !previous.write(&tx)? {
                        settled(false);
                        return Ok(());
                    }
                }
                tx.commit()?;
                settled(true);
                return Ok(());
            }
        }
        let again;
        let whole = match &queue.whole {
            Some(whole) => whole,
            // Stored when it was taken, and another's now: written again only while it is still the queue.
            None => {
                again = self.queue_taken(None);
                match &again.whole {
                    Some(whole) if again.at == queue.at => whole,
                    _ => return Ok(()),
                }
            }
        };
        let mut s = SavedQueue::of(queue.at, whole);
        let (index, position) = s.place(queue.index, position_ms);
        let songs: Vec<Arc<Song>> = whole.songs.iter().flatten().cloned().collect();
        let list = whole.list(&s, index, position);
        let written = self.write_queue(list, &songs, saved.as_ref(), previous.as_ref())?;
        settled(written.is_some());
        let Some((stamp, rows)) = written else { return Ok(()) };
        (s.stamp, s.songs) = (stamp, songs.into_iter().zip(rows).collect());
        *saved = Some(s);
        Ok(())
    }

    /// Stores `list` over `songs` in one transaction: over `was`, when it is still what is stored, only the
    /// songs that differ from its. `previous`: the change to the queue played before it, with it. Returns the stamp written and the row each song has.
    fn write_queue(&self, mut list: QueueList, songs: &[impl Borrow<Song>], was: Option<&SavedQueue>, previous: Option<&PreviousRows>) -> crate::Result<Option<(String, Vec<u32>)>> {
        let mut change = RowChange::between(was.map_or(&[], |w| &w.songs), songs);
        let stamp = nori_remote::new_id();
        list.stamp = Some(stamp.clone());
        let mut data = list.pack(&change.rows)?;
        let c = self.db.lock();
        let tx = c.unchecked_transaction()?;
        // A matching stamp lets us reuse the unchanged rows even with another app open.
        let over = match was {
            Some(w) => save_place(&tx, list.index, list.position, &stamp, &w.stamp)?,
            None => false,
        };
        if !over {
            if was.is_some() {
                if previous.is_some_and(PreviousRows::depends_on_saved_queue) {
                    return Ok(None);
                }
                change = RowChange::between(&[], songs);
                data = list.pack(&change.rows)?;
            }
            tx.execute("DELETE FROM queue_songs WHERE server=sid()", [])?;
            tx.execute("INSERT OR REPLACE INTO queue_place(server, stamp, song_index, position) VALUES(sid(), ?1, ?2, ?3)", params![stamp, list.index, list.position as i64])?;
        }
        if !change.gone.is_empty() {
            let mut gone = tx.prepare_cached("DELETE FROM queue_songs WHERE server=sid() AND id=?1")?;
            for row in &change.gone {
                gone.execute([row])?;
            }
        }
        nori_db::items::put_queued(&tx, &change.fresh)?;
        nori_db::kv_put(&tx, "queue", &data)?;
        if let Some(previous) = previous {
            if !previous.write(&tx)? { return Ok(None) }
        }
        tx.commit()?;
        Ok(Some((stamp, change.rows)))
    }

    /// `q` as it can be restored: without the songs of sources since removed.
    pub(crate) fn restorable(&self, mut q: QueueList) -> Restorable {
        let songs = std::mem::take(&mut q.songs);
        q.index = q.index.min(songs.len().saturating_sub(1) as u32);
        self.without_removed(q.restorable(songs))
    }

    pub(crate) fn without_removed(&self, r: Restorable) -> Restorable {
        // A song whose row did not read has no id.
        let kept = r.queue.songs.iter().map(|s| !s.id.is_empty() && self.restores_source(s.source.as_deref())).collect();
        Restorable { queue: queue_of(r.queue, kept), ..r }
    }

    /// The saved queue of `r`, its songs registered for the queue about to be set to them.
    fn register_saved(&self, r: Restorable) -> PlayQueue {
        self.register_kept(r, false)
    }

    /// [`Core::register_saved`] for the queue played before this one, which comes back exactly as it was.
    pub(crate) fn register_restored(&self, r: Restorable) -> PlayQueue {
        self.register_kept(r, true)
    }

    fn register_kept(&self, r: Restorable, exact: bool) -> PlayQueue {
        let queue = self.kept_metadata(r, exact);
        self.session.register(queue.songs.clone());
        queue
    }

    /// Android already took its copy when it read the songs off the main thread.
    pub(crate) fn register_loaded(&self, r: Restorable) {
        self.session.register(self.kept_metadata(r, true).songs);
    }

    fn kept_metadata(&self, r: Restorable, exact: bool) -> PlayQueue {
        // Set again, the queue follows its songs list as before it was saved.
        let list = r.list.and_then(|l| l.of_queue(&r.queue.songs));
        self.session.queue_kept(&r.queue.songs, r.started, exact, list, r.given.map(|ids| ids.iter().map(|s| crate::ItemKey::from_text(s)).collect()));
        self.session.queue_read(&r.queue);
        r.queue
    }

    /// A group's member can be removed after its songs were saved: they no longer play.
    fn restores_source(&self, source: Option<&str>) -> bool {
        source.is_none_or(|id| self.still_has(id))
    }

    /// The queue as saved, at the place saved last; nothing saved, or a save that no longer parses, is an
    /// empty one. A song whose row is gone or does not parse is one with no id, in its place.
    pub(crate) fn read_queue(&self) -> crate::Result<QueueList> {
        // Keep one snapshot of the list and songs without blocking another app's saves.
        let mut c = self.db.lock();
        let tx = c.transaction_with_behavior(TransactionBehavior::Deferred)?;
        let Some(mut q) = queue_list(&tx)? else { return Ok(QueueList::default()) };
        let place = tx.prepare_cached("SELECT song_index, position FROM queue_place WHERE server=sid() AND stamp IS ?1")?
            .query_row([&q.stamp], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? as u64))).optional();
        if let Some(Some(p)) = nori_db::Undecodable::new("queue places").kept(place)? {
            (q.index, q.position) = p;
        }
        if q.rows.is_empty() {
            return Ok(q);
        }
        // Each row and where its song goes, in the order the rows are read in.
        let mut places: Vec<(u32, usize)> = q.rows.iter().flat_map(|&(first, n)| first..first.saturating_add(n)).zip(0..).collect();
        places.sort_unstable();
        q.songs.resize_with(places.len(), Song::default);
        let mut places = places.into_iter().peekable();
        nori_db::items::queued(&tx, |id, song| {
            while places.next_if(|p| p.0 < id).is_some() {}
            if let Some((_, at)) = places.next_if(|p| p.0 == id) {
                q.songs[at] = song;
            }
        })?;
        Ok(q)
    }

    /// `songs`, just loaded from `rows` as saved with `stamp` and registered, are the queue stored: the first
    /// save after a start writes what changed since, not every song.
    fn queue_loaded(&self, stamp: String, rows: Vec<u32>, songs: &[Song]) {
        let shared = self.session.shared(&songs.iter().map(Keyed::key).collect::<Vec<_>>());
        let mut saved = self.saved_queue.lock();
        if saved.as_ref().is_some_and(|s| s.stamp == stamp) {
            return;
        }
        *saved = Some(SavedQueue { at: QueueAt::LOADED, songs: shared.into_iter().zip(rows).collect(), dropped: Vec::new(), stamp });
    }
}

fn queue_list(tx: &Transaction) -> crate::Result<Option<QueueList>> {
    let Some(queue) = nori_db::kv_cached::<QueueList>(tx, "queue")? else { return Ok(None) };
    // The largest id can be arbitrarily high after edits, or itself be missing. Allow 1 MiB
    // of empty slots for recovery and count actual rows only for a larger allocation.
    const MISSING: u64 = (1 << 20) / std::mem::size_of::<Song>() as u64;
    let slots = queue.rows.iter().map(|&(_, count)| u64::from(count)).sum::<u64>();
    if slots > MISSING {
        let rows: i64 = tx.prepare_cached("SELECT count(*) FROM queue_songs WHERE server=sid()")?.query_row([], |r| r.get(0))?;
        if slots - MISSING > rows as u64 {
            return Ok(None);
        }
    }
    Ok(Some(queue))
}

/// Moves the stored place to `index` and `position_ms` under `stamp`, when the songs stored are still the
/// ones written with `was`; false when another app has written its own since.
fn save_place(c: &Connection, index: u32, position_ms: u64, stamp: &str, was: &str) -> crate::Result<bool> {
    let mut st = c.prepare_cached("UPDATE queue_place SET stamp=?1, song_index=?2, position=?3 WHERE server=sid() AND stamp=?4")?;
    Ok(st.execute(params![stamp, index, position_ms as i64, was])? > 0)
}

/// Which queue of the session's, by what a save holds of it: every change of the songs, their order,
/// marks or origin is a new revision.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct QueueAt {
    rev: u64,
    repeat: u8,
}

impl QueueAt {
    /// None of the session's: what was stored before it.
    const LOADED: QueueAt = QueueAt { rev: u64::MAX, repeat: u8::MAX };

    fn of(p: &Playlist) -> QueueAt {
        QueueAt { rev: p.rev(), repeat: p.repeat() }
    }
}

/// The queue as it was at one moment ([`Core::queue_now`]), to be saved: which one it is, its current
/// index, and what it holds unless that was stored already.
#[cfg_attr(feature = "ffi", derive(uniffi::Object))]
pub struct QueueTaken {
    pub(crate) at: QueueAt,
    index: u32,
    whole: Option<QueueWhole>,
    /// What is to be stored with it of the queue played before it (previous.rs).
    previous: Option<Arc<Pending>>,
}

impl QueueTaken {
    /// Its songs a save keeps.
    pub(crate) fn songs(&self) -> impl Iterator<Item = &Song> {
        self.whole.iter().flat_map(|w| &w.songs).flatten().map(|s| &**s)
    }

    /// Preserve the original page prefix independently of subsequent queue edits.
    pub(crate) fn follow(&mut self, follow: Option<crate::follow::Follow>) {
        if let Some(w) = &mut self.whole {
            w.given = follow.filter(|f| f.list.is_none()).map(|f| f.given.iter().map(|k| k.text().into_owned()).collect());
        }
    }

    /// It as it would be read back once stored, without writing it down.
    pub(crate) fn restorable_at(&self, position_ms: u64) -> Option<Restorable> {
        let (songs, list) = self.stored_at(position_ms)?;
        Some(list.restorable(songs.into_iter().cloned().collect()))
    }

    /// Leaves out of a save the songs that came in as `hand`.
    pub(crate) fn leave_out(&mut self, hand: Hand) {
        if let Some(w) = &mut self.whole {
            w.songs.iter_mut().zip(&w.hands).filter(|(_, h)| **h == hand).for_each(|(song, _)| *song = None);
        }
    }

    /// Saves it in `order`, which its songs had before.
    pub(crate) fn play_in(&mut self, order: Option<Vec<u32>>) {
        if let Some(w) = &mut self.whole {
            w.order = order;
            // How far the other order was arranged says nothing about this one.
            w.arranged = None;
        }
    }

    /// The songs a save keeps and their list, `position_ms` into the current entry; None for a queue taken
    /// without its songs.
    pub(crate) fn stored_at(&self, position_ms: u64) -> Option<(Vec<&Song>, QueueList)> {
        let whole = self.whole.as_ref()?;
        let kept = SavedQueue::of(self.at, whole);
        let (index, position) = kept.place(self.index, position_ms);
        Some((whole.songs.iter().flatten().map(|s| &**s).collect(), whole.list(&kept, index, position)))
    }
}

/// What a queue holds: each id's song as the session knew it (None for a radio stream or an unknown song,
/// not saved), its play order under shuffle, each song's mark and the page it came from.
struct QueueWhole {
    songs: Vec<Option<Arc<Song>>>,
    order: Option<Vec<u32>>,
    hands: Vec<Hand>,
    /// Songs added by hand to an empty queue started it; they carry no mark.
    started: bool,
    /// The rest of its page's songs were still on their way.
    given: Option<Vec<String>>,
    origin: Option<crate::PageOrigin>,
    /// The songs list it follows once shuffled.
    list: Option<crate::follow::SongList>,
    /// The list index its shuffled order is settled up to.
    arranged: Option<u32>,
}

impl QueueWhole {
    /// What is stored beside the songs `kept` keeps, at `index` and `position` among them.
    fn list(&self, kept: &SavedQueue, index: u32, position: u64) -> QueueList {
        let marked = |by: fn(Hand) -> bool| self.hands.iter().zip(0..).filter(|(&h, _)| by(h)).filter_map(|(_, i)| kept.kept_at(i)).collect();
        QueueList {
            index,
            position,
            origin: self.origin.clone(),
            list: self.list.as_ref().map(ListAsked::of),
            order: self.order.as_ref().map(|o| o.iter().filter_map(|&i| kept.kept_at(i)).collect()),
            repeat: kept.at.repeat,
            queued: marked(Hand::by_user),
            auto: marked(|h| h == Hand::Auto),
            arranged: self.order.as_ref().zip(self.arranged).and_then(|(o, last)| settled_to(o, last, |i| kept.kept_at(i))),
            started: self.started,
            given: self.given.clone(),
            ..Default::default()
        }
    }
}

/// A stored queue as it can be set again, and the songs list it follows once shuffled.
pub(crate) struct Restorable {
    pub(crate) queue: PlayQueue,
    list: Option<ListAsked>,
    started: bool,
    given: Option<Vec<String>>,
}

/// The songs list a queue follows once shuffled, as it was asked for.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct ListAsked {
    sort: String,
    reversed: bool,
    starred_only: bool,
    filter: crate::browse::LibraryFilter,
}

impl ListAsked {
    fn of(l: &crate::follow::SongList) -> ListAsked {
        ListAsked { sort: l.sort.clone(), reversed: l.reversed, starred_only: l.starred_only, filter: l.filter.clone() }
    }

    /// The list as told by the queue of `songs` saved with it, however that was edited since it was started.
    pub(crate) fn of_queue(self, songs: &[Song]) -> Option<crate::follow::SongList> {
        let (first, last) = (songs.first()?.key(), (songs.len() - 1, songs.last()?.key()));
        Some(crate::follow::SongList { first, last, sort: self.sort, reversed: self.reversed, starred_only: self.starred_only, filter: self.filter })
    }
}

/// The queue as it is written to the database, under `queue` in `kv`. Each run in `rows` names its first song
/// row in `queue_songs` and how many follow, in the queue's order. A queue edit writes the list and only the
/// songs it brought. A seek updates only `queue_place`.
#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct QueueList {
    /// Read from the rows, or from the list itself for the previous queue (previous.rs).
    #[serde(skip_serializing)]
    pub(crate) songs: Vec<Song>,
    rows: Vec<(u32, u32)>,
    index: u32,
    position: u64,
    #[serde(deserialize_with = "known")]
    origin: Option<crate::PageOrigin>,
    #[serde(deserialize_with = "known", skip_serializing_if = "Option::is_none")]
    list: Option<ListAsked>,
    order: Option<Vec<u32>>,
    repeat: u8,
    queued: Vec<u32>,
    auto: Vec<u32>,
    #[serde(deserialize_with = "nori_model::model::index_or_none", skip_serializing_if = "Option::is_none")]
    arranged: Option<u32>,
    /// Songs added by hand to an empty queue started it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    started: bool,
    /// The original page prefix while the rest was still on its way.
    #[serde(skip_serializing_if = "Option::is_none")]
    given: Option<Vec<String>>,
    /// When a previous queue was replaced, ms since the epoch (previous.rs).
    #[serde(skip_serializing)]
    pub(crate) at: i64,
    /// Made with each write of the songs; the place belongs to them only with the same stamp, so two
    /// apps over one database never pair one's place with the other's songs.
    #[serde(skip_serializing_if = "Option::is_none")]
    stamp: Option<String>,
}

/// An unknown origin or filter loses just that field, leaving the queue playable.
fn known<'de, D: serde::Deserializer<'de>, T: serde::Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum Field<T> {
        Known(T),
        Unknown(serde::de::IgnoredAny),
    }
    Ok(match <Option<Field<T>> as serde::Deserialize>::deserialize(d)? {
        Some(Field::Known(value)) => Some(value),
        _ => None,
    })
}

impl QueueList {
    fn pack(&mut self, rows: &[u32]) -> rusqlite::Result<Vec<u8>> {
        self.rows = runs(rows);
        nori_db::pack(self)
    }

    /// It over `songs`, as it can be set again.
    fn restorable(self, songs: Vec<Song>) -> Restorable {
        let queue = PlayQueue {
            songs,
            index: self.index,
            position_ms: self.position,
            origin: self.origin,
            order: self.order,
            repeat: self.repeat,
            queued: self.queued,
            auto: self.auto,
            arranged: self.arranged,
        };
        Restorable { queue, list: self.list, started: self.started, given: self.given }
    }

    /// The stamp it was saved with and the row of each of its songs; None for a list saved without a stamp.
    fn stored(&self) -> Option<(String, Vec<u32>)> {
        let rows: Vec<u32> = self.rows.iter().flat_map(|&(first, n)| first..first.saturating_add(n)).collect();
        self.stamp.clone().filter(|_| !rows.is_empty() && rows.len() == self.songs.len()).map(|stamp| (stamp, rows))
    }
}

/// What storing a queue's songs over those stored changes in `queue_songs`.
struct RowChange<'a> {
    /// The row each song has.
    rows: Vec<u32>,
    /// The rows to write, with their songs' records.
    fresh: Vec<(u32, &'a Song)>,
    gone: Vec<u32>,
}

impl<'a> RowChange<'a> {
    /// From `was`, the songs stored and their rows, to `songs`: a song that stayed or only moved keeps its
    /// row. An edit changes a stretch of the queue, so only what lies between its unchanged ends is matched up.
    fn between<T: Borrow<Song>>(was: &[(Arc<Song>, u32)], songs: &'a [T]) -> Self {
        fn key(s: &Song) -> (Option<&str>, &str) {
            (s.source.as_deref(), &s.id)
        }
        let same = |new: &T, old: &(Arc<Song>, u32)| std::ptr::eq(new.borrow(), &*old.0) || *new.borrow() == *old.0;
        let head = songs.iter().zip(was).take_while(|(n, o)| same(n, o)).count();
        let tail = songs[head..].iter().rev().zip(was[head..].iter().rev()).take_while(|(n, o)| same(n, o)).count();
        let (left, end) = (&was[head..was.len() - tail], songs.len() - tail);
        let mut gone = Vec::new();
        let mut moved: HashMap<_, &(Arc<Song>, u32)> = HashMap::with_capacity(left.len());
        // Keep one row per occurrence, without a separate allocation for songs queued once.
        let mut repeats: HashMap<_, Vec<_>> = HashMap::new();
        for old in left.iter().rev() {
            let id = key(&old.0);
            if let Some(later) = moved.insert(id, old) {
                repeats.entry(id).or_default().push(later);
            }
        }
        let mut next = was.iter().map(|old| old.1 + 1).max().unwrap_or(0);
        let mut rows = Vec::with_capacity(songs.len());
        rows.extend(was[..head].iter().map(|old| old.1));
        let mut fresh = Vec::with_capacity(songs.len().saturating_sub(was.len()));
        for song in &songs[head..end] {
            let id = key(song.borrow());
            let old = moved.remove(&id).or_else(|| repeats.get_mut(&id)?.pop());
            rows.push(match old {
                Some(old) if same(song, old) => old.1,
                _ => {
                    gone.extend(old.map(|o| o.1));
                    fresh.push((next, song.borrow()));
                    next += 1;
                    next - 1
                }
            });
        }
        gone.extend(moved.values().map(|old| old.1));
        gone.extend(repeats.into_values().flatten().map(|old| old.1));
        rows.extend(was[was.len() - tail..].iter().map(|old| old.1));
        RowChange { rows, fresh, gone }
    }
}

/// `rows` as runs of following ones: each its first and how many.
fn runs(rows: &[u32]) -> Vec<(u32, u32)> {
    let mut out: Vec<(u32, u32)> = Vec::new();
    for &row in rows {
        match out.last_mut() {
            Some((first, n)) if *first + *n == row => *n += 1,
            _ => out.push((row, 1)),
        }
    }
    out
}

/// The queue whose songs are stored, and which of its songs were not.
pub(crate) struct SavedQueue {
    pub(crate) at: QueueAt,
    /// The songs stored, shared with the session, and the row each has.
    songs: Vec<(Arc<Song>, u32)>,
    /// Each omitted list index and the next kept one in play order, sorted by omitted index.
    dropped: Vec<(u32, u32)>,
    /// The stamp written with them.
    stamp: String,
}

impl SavedQueue {
    fn of(at: QueueAt, whole: &QueueWhole) -> SavedQueue {
        let mut dropped = Vec::new();
        if whole.songs.iter().any(Option::is_none) {
            // Work backward so adjacent stations share a successor. Wrap as when loading without a source.
            let plays = (0..whole.songs.len()).map(|i| whole.order.as_ref().map_or(i as u32, |o| o[i]));
            let mut next = plays.clone().find(|&i| whole.songs[i as usize].is_some()).unwrap_or(0);
            for i in plays.rev() {
                if whole.songs[i as usize].is_some() {
                    next = i;
                } else {
                    dropped.push((i, next));
                }
            }
            dropped.sort_unstable();
        }
        SavedQueue { at, songs: Vec::new(), dropped, stamp: String::new() }
    }

    /// Only the entry that played can resume at its elapsed time.
    fn place(&self, index: u32, position_ms: u64) -> (u32, u64) {
        match self.dropped.binary_search_by_key(&index, |d| d.0) {
            Ok(at) => (self.kept_at(self.dropped[at].1).unwrap_or(0), 0),
            Err(before) => (index - before as u32, position_ms),
        }
    }

    /// List index `i`'s place among the kept songs; None for one dropped.
    fn kept_at(&self, i: u32) -> Option<u32> {
        self.dropped.binary_search_by_key(&i, |d| d.0).err().map(|before| i - before as u32)
    }
}
