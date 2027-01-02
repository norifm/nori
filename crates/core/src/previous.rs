//! The queue played before this one, kept when playing something else would have lost songs added to it by
//! hand. There is one per profile, and restoring it leaves the queue it replaces in its place.

use std::collections::HashMap;
use std::sync::Arc;

use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};

use nori_db::{now_ms, pack};
use nori_model::QueueCover;
use nori_queue::playlist::Hand;
use nori_queue::undo::UNDO_MS;

use crate::queue::{QueueAt, QueueList, QueueTaken, Restorable};
use crate::{Core, ItemKey, PlayQueue, PreviousQueue, Song};

/// How long a replaced queue is offered.
const OFFERED_MS: u64 = 24 * 60 * 60 * 1000;
/// The queue a restore just swapped out waits this long to be restored itself: the second press of a double
/// click would undo the first.
const SETTLE_MS: i64 = 500;
/// How many of its covers stand for it.
const COVERS: usize = 3;
/// Its [`Header`] in `kv`, all that is read until it is restored.
const HEADER: &str = "queue_previous";
/// Its songs, place and order in `kv`, as [`QueueList`] reads them, written with the header.
const SONGS: &str = "queue_previous_songs";

/// The profile's previous queue as this app knows it.
#[derive(Default)]
pub(crate) struct Previous {
    /// Whether the stored one was read, or another took its place.
    known: bool,
    /// Last header this window read or wrote, including a write that finished during a swap.
    stored: Option<(i64, bool)>,
    /// A rejected pair must not be retried as an unconditional active-queue save on close.
    rejected: Option<QueueAt>,
    kept: Option<Kept>,
    /// A restore left it, rather than something else played.
    swapped: bool,
    /// What the next save of the queue stores of it.
    pending: Option<Arc<Pending>>,
    /// Read by [`Core::previous_load`] for the swap that follows.
    loaded: Option<(i64, Restorable)>,
}

struct Kept {
    header: Header,
    /// Only a live entry can play on across the swap. Sequences do not survive restart.
    heard: Option<u64>,
    /// Until it is stored.
    body: Option<Arc<Replaced>>,
    /// When it was dismissed, for as long as that can be undone.
    dismissed_ms: Option<i64>,
}

/// What is offered of a queue without its songs.
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Header {
    /// When it was replaced, ms since the epoch, which names it.
    at: i64,
    /// The account it was played from (`kv`'s `server`): another one's songs would not play.
    account: Option<String>,
    /// How many of its songs each source has, so that those of a removed one are not counted.
    songs: Vec<(Option<String>, u32)>,
    covers: Vec<QueueCover>,
    dismissed: bool,
}

/// A change to what is stored, made in the transaction that stores the queue which came after it.
pub(crate) struct Pending {
    /// The queue it replaced: a save of that one was taken too early to go with it.
    replaced: Option<QueueAt>,
    /// A swap or header edit is valid only over the offer that was read.
    conditional: bool,
    header: Option<Header>,
    body: Option<Arc<Replaced>>,
}

/// Encode both records before taking the database lock.
pub(crate) struct PreviousRows {
    account: Option<String>,
    header: Option<Vec<u8>>,
    songs: Option<Vec<u8>>,
    expected: Option<(i64, bool)>,
}

struct Replaced {
    at_ms: i64,
    heard: Option<u64>,
    queue: QueueTaken,
    position_ms: u64,
}

#[derive(serde::Serialize)]
struct StoredPrevious<'a> {
    at: i64,
    songs: Vec<&'a Song>,
    #[serde(flatten)]
    list: QueueList,
}

impl Replaced {
    fn header(&self) -> Header {
        let mut songs: Vec<(Option<String>, u32)> = Vec::new();
        let mut covers: Vec<QueueCover> = Vec::new();
        for song in self.queue.songs() {
            match songs.iter_mut().find(|(source, _)| *source == song.source) {
                Some((_, n)) => *n += 1,
                None => songs.push((song.source.clone(), 1)),
            }
            if let Some(art) = song.cover_art.as_ref().filter(|a| covers.len() < COVERS && !covers.iter().any(|c| c.cover_art.as_ref() == Some(*a))) {
                covers.push(QueueCover { song: song.id.clone(), source: song.source.clone(), cover_art: Some(art.clone()) });
            }
        }
        Header { at: self.at_ms, songs, covers, ..Default::default() }
    }
}

impl PreviousRows {
    pub(crate) fn depends_on_saved_queue(&self) -> bool {
        self.expected.is_some()
    }

    /// False rolls back both queues when a different window has replaced the offer or account.
    pub(crate) fn write(&self, tx: &Connection) -> rusqlite::Result<bool> {
        if self.account != nori_db::kv_get(tx, "server")? {
            return Ok(false);
        }
        if let Some(expected) = self.expected {
            let current = nori_db::kv_cached::<Header>(tx, HEADER)?;
            if current.map(|h| (h.at, h.dismissed)) != Some(expected) {
                return Ok(false);
            }
        }
        if let Some(header) = &self.header {
            if let Some(songs) = &self.songs {
                nori_db::kv_put(tx, SONGS, songs)?;
            }
            nori_db::kv_put(tx, HEADER, header)?;
        } else {
            nori_db::kv_delete(tx, HEADER)?;
            nori_db::kv_delete(tx, SONGS)?;
        }
        Ok(true)
    }
}

// Keep the exact header bytes for conditional deletion. Decode the larger song list after releasing the lock.
fn previous_bytes(db: &Connection, key: &str) -> rusqlite::Result<Option<Vec<u8>>> {
    db.prepare_cached("SELECT value FROM kv WHERE server=sid() AND key=?1")?.query_row([key], |r| r.get(0)).optional()
}

fn offered(at_ms: i64, now: i64) -> bool {
    // A clock set back leaves the time in the future. Offer such a queue no longer than any other.
    now.abs_diff(at_ms) < OFFERED_MS
}

/// An entry whose index is not known: it is looked up.
fn by_sequence(seq: u64) -> (usize, u64) {
    (usize::MAX, seq)
}

impl Core {
    /// The queue is about to be replaced by something else played, at `position_ms` of the audible entry
    /// `heard` (its list index and sequence; None: the current one). It becomes the previous queue if it
    /// holds songs added by hand. Otherwise the one kept before stays, so a second wrong tap can't lose it.
    /// `handed`: the songs the new queue says were added by hand. One that has them all is this queue
    /// coming back from another device or from its last save, which loses nothing.
    /// `continues`: the player keeps the audible stream in the new queue.
    pub fn queue_replaced_at(&self, heard: Option<(usize, u64)>, position_ms: u64, handed: &[ItemKey], continues: bool) {
        if !self.session.offers_previous() {
            return;
        }
        let lost = self.session.playlist(|p| {
            let mut added = p.queued_by_user().map(|i| &p.ids()[i]).peekable();
            if handed.is_empty() || added.peek().is_none() {
                return added.next().is_some();
            }
            // A song added twice is lost if it comes back once.
            let mut back: HashMap<&ItemKey, usize> = HashMap::new();
            handed.iter().for_each(|k| *back.entry(k).or_default() += 1);
            added.any(|k| match back.get_mut(k) {
                Some(n) if *n > 0 => {
                    *n -= 1;
                    false
                }
                _ => true,
            })
        });
        if lost {
            if let Some(mut replaced) = self.replaced(heard, position_ms, now_ms()) {
                if !continues {
                    replaced.heard = None;
                }
                self.keep_previous(Some(replaced), false);
                return;
            }
        }
        // A second replacement can restart the same song while the original offer stays.
        // Playlist::set reuses its sequence even when playback starts over.
        if !continues {
            if let Some(kept) = &mut self.previous.lock().kept {
                kept.heard = None;
            }
        }
    }

    /// The queue as it would be restored. A radio station isn't saved with a queue, and the offline
    /// bridge's downloads were never part of it: the place goes to the song it parked. None without songs.
    fn replaced(&self, heard: Option<(usize, u64)>, position_ms: u64, at_ms: i64) -> Option<Replaced> {
        let (mut queue, position_ms) = self.queue_taken_at(None, heard, position_ms);
        queue.leave_out(Hand::Bridge);
        queue.follow(self.session.follows());
        if let Some(order) = self.session.order_before() {
            queue.play_in(order);
        }
        let any = queue.songs().next().is_some();
        any.then_some(Replaced { at_ms, queue, position_ms, heard: heard.map(|(_, seq)| seq) })
    }

    fn keep_previous(&self, replaced: Option<Replaced>, swapped: bool) {
        // The songs of the one before go once the lock is let go of.
        let body = replaced.map(Arc::new);
        let header = body.as_ref().map(|r| Header { account: self.queue_account.read().clone(), ..r.header() });
        let _before = {
            let mut previous = self.previous.lock();
            // The switch may have changed while we copied the queue.
            if !self.session.offers_previous() {
                return;
            }
            let stored = previous.stored;
            let pending = Pending { conditional: swapped, replaced: body.as_ref().map(|r| r.queue.at), header: header.clone(), body: body.clone() };
            let kept = header.map(|header| Kept { header, heard: body.as_ref().and_then(|b| b.heard), body, dismissed_ms: None });
            std::mem::replace(&mut *previous, Previous { known: true, stored, rejected: None, kept, swapped, pending: Some(Arc::new(pending)), loaded: None })
        };
    }

    /// Previous queue `id` is taken as the queue in this step, and the one it replaces becomes the previous
    /// queue whether or not it has songs added by hand, so a mistaken restore can be reversed. The restored
    /// queue, its songs registered; None, and nothing changed, when `id` is no longer on offer or
    /// [`Core::previous_load`] has not read it.
    pub fn previous_swap_at(&self, id: i64, heard: Option<(usize, u64)>, position_ms: u64) -> Option<PlayQueue> {
        self.swap_previous(id, heard, position_ms, now_ms())
    }

    fn swap_previous(&self, id: i64, heard: Option<(usize, u64)>, position_ms: u64, now: i64) -> Option<PlayQueue> {
        self.take_previous(id, heard, position_ms, now).map(|r| self.register_restored(r))
    }

    fn take_previous(&self, id: i64, heard: Option<(usize, u64)>, position_ms: u64, now: i64) -> Option<Restorable> {
        let (taken, continued) = {
            let mut previous = self.previous.lock();
            let settles = previous.swapped && (0..SETTLE_MS).contains(&(now - id));
            if settles || previous.offer_at(now) != Some(id) || previous.loaded.as_ref().is_none_or(|(of, _)| *of != id) {
                return None;
            }
            (previous.loaded.take()?.1, previous.continues(heard.map(|(_, seq)| seq)))
        };
        // Playlist::set can reuse a sequence when the same song is started independently.
        // Only a play that continued through this swap can continue on the reverse swap.
        let mut outgoing = self.replaced(heard, position_ms, now);
        if !continued {
            if let Some(r) = &mut outgoing { r.heard = None }
        }
        self.keep_previous(outgoing, true);
        Some(taken)
    }

    /// Which queue is on offer, by [`PreviousQueue::id`].
    pub fn previous_id(&self) -> Option<i64> {
        self.previous_summary().map(|(id, _)| id)
    }

    /// The offer without copying its covers on every check for changes.
    pub fn previous_summary(&self) -> Option<(i64, u32)> {
        let previous = self.previous.lock();
        let id = previous.offer_at(now_ms())?;
        let songs = self.available_songs(&previous.kept.as_ref()?.header)?;
        Some((id, songs))
    }

    fn available_songs(&self, header: &Header) -> Option<u32> {
        header.songs.iter().filter(|(s, _)| s.as_deref().is_none_or(|id| self.still_has(id)))
            .try_fold(0u32, |sum, (_, count)| sum.checked_add(*count)).filter(|n| *n > 0)
    }

    fn previous_at(&self, now: i64) -> Option<PreviousQueue> {
        let previous = self.previous.lock();
        let id = previous.offer_at(now)?;
        let header = &previous.kept.as_ref()?.header;
        let has = |source: &Option<String>| source.as_deref().is_none_or(|s| self.still_has(s));
        let songs = self.available_songs(header)?;
        Some(PreviousQueue { id, songs, covers: header.covers.iter().filter(|c| has(&c.source)).cloned().collect() })
    }

    /// Reads which queue is offered, unless this app knows already. Not on a thread that draws.
    pub(crate) fn read_previous(&self) {
        self.read_previous_at(now_ms());
    }

    fn read_previous_at(&self, now: i64) {
        if self.previous.lock().known {
            return;
        }
        let kept = self.stored_header(now).unwrap_or_else(|e| {
            crate::alog::info(&format!("the previous queue could not be read: {e}"));
            None
        });
        let mut previous = self.previous.lock();
        // A queue replaced while it was read is the previous one now.
        if !previous.known {
            previous.stored = kept.as_ref().map(|h| (h.at, h.dismissed));
            (previous.known, previous.kept) = (true, kept.map(|header| Kept { header, heard: None, body: None, dismissed_ms: None }));
        }
    }

    /// Discard expired, dismissed or disabled offers and those from another account.
    fn stored_header(&self, now: i64) -> crate::Result<Option<Header>> {
        let offers = self.session.offers_previous();
        let db = self.db.lock();
        let Some(stored) = previous_bytes(&db, HEADER)? else { return Ok(None) };
        let header: Header = nori_pack::from_slice(&stored).map_err(|e| nori_model::CoreError::Parse { reason: e.to_string() })?;
        if offers && offered(header.at, now) && !header.dismissed && header.account == nori_db::kv_get(&db, "server")? {
            // Another window may have signed in since this one opened.
            return Ok((header.account == *self.queue_account.read()).then_some(header));
        }
        // Only the one read: another app over the database can have stored its own since.
        db.execute(
            "DELETE FROM kv WHERE server=sid() AND key IN (?1, ?2) AND (SELECT value FROM kv WHERE server=sid() AND key=?1)=?3",
            params![HEADER, SONGS, stored],
        )?;
        Ok(None)
    }

    /// The change to the stored previous queue that goes with a save of the queue at `at`.
    pub(crate) fn pending_previous(&self, at: QueueAt) -> Option<Arc<Pending>> {
        self.previous.lock().pending.clone().filter(|p| p.replaced != Some(at))
    }

    /// `pending` as it is stored, unless a newer change took its place or it is stored already.
    pub(crate) fn previous_rows(&self, pending: &Arc<Pending>) -> crate::Result<Option<PreviousRows>> {
        let expected = {
            let previous = self.previous.lock();
            if !previous.pending.as_ref().is_some_and(|p| Arc::ptr_eq(p, pending)) {
                return Ok(None);
            }
            previous.stored.filter(|_| pending.conditional)
        };
        let songs = pending.body.as_ref().and_then(|r| {
            let (songs, list) = r.queue.stored_at(r.position_ms)?;
            Some(pack(&StoredPrevious { at: r.at_ms, songs, list }))
        });
        let account = pending.header.as_ref().map_or_else(|| self.queue_account.read().clone(), |h| h.account.clone());
        let header = pending.header.as_ref().map(pack).transpose()?;
        Ok(Some(PreviousRows { account, header, songs: songs.transpose()?, expected }))
    }

    /// `pending` was stored.
    pub(crate) fn previous_written(&self, pending: &Arc<Pending>) {
        let mut previous = self.previous.lock();
        previous.stored = pending.header.as_ref().map(|h| (h.at, h.dismissed));
        if previous.pending.take_if(|p| Arc::ptr_eq(p, pending)).is_some() {
            if let Some(kept) = &mut previous.kept {
                kept.body = None;
            }
        }
    }

    pub(crate) fn rejected_queue(&self, at: QueueAt) -> bool {
        self.previous.lock().rejected == Some(at)
    }

    /// A different window won the race to save its queue.
    pub(crate) fn previous_superseded(&self, pending: &Arc<Pending>, at: QueueAt) {
        let mut previous = self.previous.lock();
        if previous.pending.as_ref().is_some_and(|p| Arc::ptr_eq(p, pending)) {
            *previous = Previous { rejected: Some(at), ..Default::default() };
        }
    }

    /// Another account is served: the last one's queue is none of its.
    pub(crate) fn forget_previous(&self) {
        *self.previous.lock() = Previous { known: true, ..Default::default() };
    }

    /// Prepare a swap for a native host without making a second copy for the caller.
    pub fn previous_prepare(&self, id: i64) -> crate::Result<bool> {
        self.prepare_previous(id, |_| ())
            .map(|r| r.is_some())
    }

    fn prepare_previous<T>(&self, id: i64, take: impl FnOnce(&PlayQueue) -> T) -> crate::Result<Option<T>> {
        let read = match self.load_previous(id) {
            Ok(Some(r)) => r,
            failed => {
                let mut previous = self.previous.lock();
                // Another app over the database can have stored its own since: that one is offered.
                if previous.pending.is_none() && previous.kept.as_ref().is_some_and(|k| k.header.at == id && k.dismissed_ms.is_none()) {
                    *previous = Previous::default();
                }
                drop(previous);
                self.read_previous();
                // A header whose songs are gone offers nothing.
                let mut previous = self.previous.lock();
                previous.kept.take_if(|k| k.header.at == id && k.dismissed_ms.is_none() && k.body.is_none());
                return failed.map(|_| None);
            }
        };
        let result = take(&read.queue);
        let mut previous = self.previous.lock();
        if previous.offer_at(now_ms()) != Some(id) {
            return Ok(None);
        }
        let old = previous.loaded.replace((id, read));
        drop(previous);
        drop(old);
        Ok(Some(result))
    }

    fn load_previous(&self, id: i64) -> crate::Result<Option<Restorable>> {
        let (body, undoing) = {
            let previous = self.previous.lock();
            if previous.offer_at(now_ms()) != Some(id) {
                return Ok(None);
            }
            (previous.kept.as_ref().and_then(|k| k.body.clone()), previous.pending.is_some())
        };
        let read = match body {
            Some(r) => r.queue.restorable_at(r.position_ms).map(|r| self.without_removed(r)),
            None => {
                let mut db = self.db.lock();
                let tx = db.transaction_with_behavior(TransactionBehavior::Deferred)?;
                let header = nori_db::kv_cached::<Header>(&tx, HEADER)?;
                if !header.is_some_and(|h| h.at == id && h.account == *self.queue_account.read() && (!h.dismissed || undoing)) {
                    return Ok(None);
                }
                let Some(stored) = previous_bytes(&tx, SONGS)? else { return Ok(None) };
                drop(tx);
                drop(db);
                let q: QueueList = nori_pack::from_slice(&stored).map_err(|e| nori_model::CoreError::Parse { reason: e.to_string() })?;
                (q.at == id).then(|| self.restorable(q))
            }
        };
        Ok(read.filter(|r| !r.queue.songs.is_empty()))
    }
}

impl Previous {
    fn continues(&self, heard: Option<u64>) -> bool {
        heard.is_some() && self.kept.as_ref().and_then(|k| k.heard) == heard
    }

    fn offer_at(&self, now: i64) -> Option<i64> {
        self.kept.as_ref().filter(|k| k.dismissed_ms.is_none() && offered(k.header.at, now)).map(|k| k.header.at)
    }

    /// Dismissed or not, as it is stored.
    fn dismissed(&mut self, at_ms: Option<i64>) {
        let conditional = self.pending.as_ref().is_none_or(|p| p.conditional);
        let Some(kept) = &mut self.kept else { return };
        kept.dismissed_ms = at_ms;
        kept.header.dismissed = at_ms.is_some();
        let replaced = self.pending.as_ref().and_then(|p| p.replaced);
        self.pending = Some(Arc::new(Pending { conditional, replaced, header: Some(kept.header.clone()), body: kept.body.clone() }));
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Core {
    /// The queue on offer to be restored, if any. It reads no database: [`Core::load_queue`] or
    /// [`Core::previous_read`] has.
    pub fn previous_queue(&self) -> Option<PreviousQueue> {
        self.previous_at(now_ms())
    }

    /// Reads which queue is on offer for a profile opened again while its queue plays on, which loads none.
    pub fn previous_read(&self) {
        self.read_previous();
    }

    /// Disabling restore clears the offer and its dismissal undo. Returns true if the client should
    /// refresh the queue and schedule a save to remove the stored offer.
    pub fn previous_offer_changed(&self) -> bool {
        if self.session.offers_previous() {
            return false;
        }
        // Drop the songs outside the lock. A read in flight must not reinstate the old offer.
        let _gone = {
            let mut previous = self.previous.lock();
            if previous.known && previous.kept.is_none() {
                return false;
            }
            // A queue just started is saved whatever another window stored, as it would be with its offer.
            let conditional = previous.pending.as_ref().is_none_or(|p| p.conditional);
            let pending = Some(Arc::new(Pending { replaced: None, conditional, header: None, body: None }));
            let (stored, rejected) = (previous.stored, previous.rejected);
            std::mem::replace(&mut *previous, Previous { known: true, stored, rejected, pending, ..Default::default() })
        };
        true
    }

    /// [`Core::queue_replaced_at`], the audible entry named by its sequence alone (None: the current one).
    pub fn queue_replaced(&self, heard: Option<u64>, position_ms: u64, handed: Vec<ItemKey>, continues: bool) {
        self.queue_replaced_at(heard.map(by_sequence), position_ms, &handed, continues);
    }

    /// Whether the same entry has played on through every replacement since this queue was kept.
    pub fn previous_continues(&self, heard: Option<u64>) -> bool {
        self.previous.lock().continues(heard)
    }

    /// Reads the songs, order and place of previous queue `id` for [`Core::previous_swap`]; None when it is
    /// no longer on offer. It changes nothing else.
    pub fn previous_load(&self, id: i64) -> crate::Result<Option<PlayQueue>> {
        self.prepare_previous(id, PlayQueue::clone)
    }

    /// [`Core::previous_swap_at`], the audible entry named as [`Core::queue_replaced`] takes it; whether it
    /// was taken.
    pub fn previous_swap(&self, id: i64, heard: Option<u64>, position_ms: u64) -> bool {
        let Some(taken) = self.take_previous(id, heard.map(by_sequence), position_ms, now_ms()) else { return false };
        self.register_loaded(taken);
        true
    }

    /// Previous queue `id` is offered no more. [`Core::previous_put_back`] undoes it for [`UNDO_MS`].
    pub fn previous_dismiss(&self, id: i64) -> bool {
        let mut previous = self.previous.lock();
        let now = now_ms();
        let on_offer = previous.offer_at(now) == Some(id);
        if on_offer {
            previous.dismissed(Some(now));
        }
        on_offer
    }

    /// Undoes [`Core::previous_dismiss`]; false when it is too late, or something else was replaced since.
    pub fn previous_put_back(&self, id: i64) -> bool {
        let mut previous = self.previous.lock();
        let recent = previous.kept.as_ref().filter(|k| k.header.at == id).and_then(|k| k.dismissed_ms).is_some_and(|at| (0..UNDO_MS).contains(&(now_ms() - at)));
        if recent {
            previous.dismissed(None);
        }
        recent
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::playlist::tests::core;
    use crate::{OriginKind, PageOrigin};
    use nori_audio::playlist::{REPEAT_ALL, REPEAT_OFF};

    fn known(core: &Core, ids: &[&str]) {
        core.session.register(ids.iter().map(|id| Song { duration: 200, ..Song::only_id(id.to_string()) }).collect());
    }

    fn keys(ids: &[&str]) -> Vec<ItemKey> {
        ids.iter().map(|id| ItemKey::own(*id)).collect()
    }

    fn ids(q: &PlayQueue) -> Vec<&str> {
        q.songs.iter().map(|s| s.id.as_str()).collect()
    }

    /// Plays `songs` in place of the queue, as a client does.
    fn play(core: &Core, songs: &[&str], position_ms: u64) {
        core.queue_replaced_at(None, position_ms, &[], false);
        core.session.set(keys(songs), Some(0), false, None);
    }

    /// An album with `by_hand` added while its second song plays.
    fn lined_up(by_hand: &[&str]) -> Arc<Core> {
        let core = core(&["a1", "a2", "a3"], 1);
        known(&core, &["a1", "a2", "a3", "b1", "b2", "c1", "x", "y"]);
        for id in by_hand {
            core.session.take(9, keys(&[id]), vec![Hand::Last]);
        }
        core
    }

    /// Takes the previous queue back as a client does; None when it is not on offer.
    fn restore(core: &Core, position_ms: u64) -> Option<PlayQueue> {
        let id = core.previous_queue()?.id;
        core.previous_load(id).unwrap()?;
        // Past the double click.
        let q = core.swap_previous(id, None, position_ms, id + SETTLE_MS).expect("on offer");
        let ids = q.songs.iter().map(crate::Keyed::key).collect();
        match &q.order {
            Some(order) => core.session.set_shuffled(ids, order.clone(), Some(q.index), q.origin.clone()),
            None => core.session.set(ids, Some(q.index), false, q.origin.clone()),
        };
        core.session.mark(crate::playlist::queue_saved_hands(q.songs.len() as u32, q.queued.clone(), q.auto.clone()));
        core.session.repeat(q.repeat);
        Some(q)
    }

    #[test]
    fn a_replaced_queue_comes_back_whole_and_the_two_swap() {
        let from = PageOrigin::new(OriginKind::Album, "al-1");
        let core = core(&["a1", "a2", "a3"], 0);
        known(&core, &["a1", "a2", "a3", "x", "auto", "b1", "b2"]);
        core.session.set_shuffled(keys(&["a1", "a2", "a3"]), vec![2, 0, 1], Some(0), Some(from.clone()));
        core.session.repeat(REPEAT_ALL);
        core.session.take(9, keys(&["x"]), vec![Hand::Next]);
        core.session.take(9, keys(&["auto"]), vec![Hand::Auto]);
        let before = core.session.playlist(|p| (p.ids().to_vec(), p.shuffle_order().map(<[usize]>::to_vec), p.current(), (0..p.len()).map(|i| p.hand(i).by_user()).collect::<Vec<_>>()));

        play(&core, &["b1", "b2"], 61_000);
        core.session.repeat(REPEAT_OFF);
        assert_eq!(core.previous_queue().map(|p| p.songs), Some(5));
        let q = restore(&core, 9_000).unwrap();
        assert_eq!((q.position_ms, q.repeat, q.origin, q.auto.len()), (61_000, REPEAT_ALL, Some(from), 1));
        assert_eq!(core.session.playlist(|p| (p.ids().to_vec(), p.shuffle_order().map(<[usize]>::to_vec), p.current(), (0..p.len()).map(|i| p.hand(i).by_user()).collect::<Vec<_>>())), before);

        // The album it replaced had nothing added by hand, and can still be gone back to.
        let q = restore(&core, 62_000).unwrap();
        assert_eq!((ids(&q), q.position_ms, q.repeat, &q.order), (vec!["b1", "b2"], 9_000, REPEAT_OFF, &None));
        assert_eq!(restore(&core, 0).unwrap().position_ms, 62_000);
    }

    #[test]
    fn only_a_queue_with_songs_added_by_hand_is_kept() {
        let core = lined_up(&[]);
        play(&core, &["b1"], 0);
        assert_eq!(core.previous_queue(), None, "a plain album");
        core.session.take(9, keys(&["x"]), vec![Hand::Last]);
        play(&core, &["b1", "b2"], 0);
        assert_eq!(core.previous_queue().map(|p| p.songs), Some(2));
        play(&core, &["c1"], 0);
        play(&core, &["a1"], 0);
        assert_eq!(core.previous_queue().map(|p| p.songs), Some(2), "a second wrong tap loses nothing");
        core.session.take(9, keys(&["x", "y"]), vec![Hand::Next, Hand::Next]);
        play(&core, &["c1"], 0);
        assert_eq!(core.previous_queue().map(|p| p.songs), Some(3), "another hand-built queue takes its place");
    }

    /// The first songs added to an empty queue start it, unmarked. The one playing keeps its entry when it
    /// is tapped in a list, which must not make the new queue look built by hand.
    #[test]
    fn a_queue_started_by_hand_is_kept_and_not_lost_to_its_own_song() {
        let core = core(&[], 0);
        known(&core, &["x", "y", "b1"]);
        core.session.take(0, keys(&["x", "y"]), vec![Hand::Last, Hand::Last]);
        play(&core, &["x"], 30_000);
        assert_eq!(core.previous_queue().map(|p| p.songs), Some(2));
        play(&core, &["b1"], 0);
        assert_eq!(core.previous_queue().map(|p| p.songs), Some(2));

        // Restored, and restored again after a restart, it is still one built by hand.
        restore(&core, 0).unwrap();
        play(&core, &["b1"], 0);
        assert_eq!(core.previous_queue().map(|p| p.songs), Some(2));
        restore(&core, 0).unwrap();
        core.playlist_save(0).unwrap();
        core.session.set(Vec::new(), None, false, None);
        let q = core.load_queue().unwrap();
        core.session.set(q.songs.iter().map(crate::Keyed::key).collect(), Some(q.index), false, None);
        play(&core, &["b1"], 0);
        assert_eq!(core.previous_queue().map(|p| p.songs), Some(2));
    }

    #[test]
    fn a_queue_coming_back_from_another_device_replaces_nothing() {
        let core = lined_up(&["x", "y"]);
        core.queue_replaced_at(None, 0, &keys(&["y", "x", "b1"]), false);
        assert_eq!(core.previous_queue(), None);
        core.queue_replaced_at(None, 0, &keys(&["y"]), false);
        assert_eq!(core.previous_queue().map(|p| p.songs), Some(5), "one that lacks a song added here");
    }

    /// Android sets the new queue's shuffle on the old one first.
    #[test]
    fn the_order_from_before_the_new_queues_shuffle_is_kept() {
        for shuffled in [Some(vec![3, 1, 0, 2]), None] {
            let core = lined_up(&["x"]);
            if let Some(order) = &shuffled {
                core.session.set_shuffled(keys(&["a1", "a2", "a3", "x"]), order.clone(), Some(1), None);
                core.session.mark(vec![Hand::No, Hand::No, Hand::No, Hand::Last]);
            }
            core.session.replacing();
            core.session.shuffle(shuffled.is_none());
            play(&core, &["b1"], 4_000);
            let q = restore(&core, 0).unwrap();
            assert_eq!((q.order, q.index, q.position_ms), (shuffled, 1, 4_000));

            // Shuffled by the user after a play that never came: the queue is replaced as it stands.
            core.session.replacing();
            core.session.take(9, keys(&["y"]), vec![Hand::Last]);
            core.session.shuffle(false);
            play(&core, &["b1"], 0);
            assert_eq!(restore(&core, 0).unwrap().order, None);
        }
    }

    #[test]
    fn restarting_the_same_song_breaks_continuity_even_after_a_kept_play() {
        for keep_first in [false, true] {
            let core = lined_up(&["a2"]);
            let seq = core.session.playlist(|p| p.seqs()[1]);
            core.queue_replaced_at(Some((1, seq)), 42_000, &[], keep_first);
            core.session.set(keys(&["a2"]), Some(0), false, None);
            if keep_first {
                assert!(core.previous_continues(Some(seq)));
                core.queue_replaced_at(Some((0, seq)), 43_000, &[], false);
                core.session.set(keys(&["b1", "a2"]), Some(1), false, None);
            }
            let current = core.session.playlist(|p| p.seqs()[p.current().unwrap()]);
            assert_eq!(current, seq);
            assert!(!core.previous_continues(Some(current)));
            let q = restore(&core, 1_000).unwrap();
            assert_eq!((q.index, q.position_ms), (1, 42_000));
        }
    }

    #[test]
    fn a_double_click_restores_once() {
        let core = lined_up(&["x"]);
        play(&core, &["b1"], 0);
        let id = core.previous_id().unwrap();
        let press = |id: i64, now: i64| core.previous_load(id).unwrap().is_some() && core.swap_previous(id, None, 0, now).is_some();
        assert!(press(id, id + 1), "the first press counts however soon it comes");
        assert!(!press(id, id + 2), "a press that named the queue already taken");
        let left = core.previous_id().unwrap();
        assert!(!press(left, left + SETTLE_MS - 1), "one that landed on the queue swapped out");
        assert!(press(left, left + SETTLE_MS));
    }

    #[test]
    fn stations_and_the_offline_bridges_songs_stay_out() {
        let core = lined_up(&["x"]);
        known(&core, &["radio:1", "dl"]);
        // The server went away on the next song: downloads play until it is back.
        core.session.edit_splice(|p| p.bridge(keys(&["dl"])), vec![]);
        assert!(core.session.playlist(|p| p.bridging()));
        core.queue_replaced_at(None, 45_000, &[], false);
        core.session.set(keys(&["radio:1"]), Some(0), false, None);
        let q = restore(&core, 0).unwrap();
        assert_eq!(ids(&q), ["a1", "a2", "x", "a3"]);
        assert_eq!(core.previous_queue(), None, "a station alone is nothing to go back to");
    }

    #[test]
    fn it_outlives_the_app_for_a_day() {
        let dir = nori_testdir::TempDir::new("previous-queue");
        let path = dir.join("nori.db").to_string_lossy().to_string();
        let open = || Core::new(path.clone(), "t".into(), Arc::default()).unwrap();
        let app = open();
        app.session.set(keys(&["a1", "ext-1"]), Some(0), false, None);
        known(&app, &["a1", "ext-1", "b1", "c1"]);
        app.session.take(9, keys(&["ext-1"]), vec![Hand::Last]);
        app.playlist_save(1_000).unwrap();
        play(&app, &["b1"], 70_000);
        // Killed before the next save, the replaced queue is still the saved one.
        assert_eq!(ids(&open().load_queue().unwrap()), ["a1", "ext-1", "ext-1"]);
        app.playlist_save(0).unwrap();
        // A plain save later leaves it alone.
        play(&app, &["c1"], 0);
        app.playlist_save(0).unwrap();

        let app = open();
        assert_eq!(ids(&app.load_queue().unwrap()), ["c1"]);
        assert_eq!(app.previous_queue().map(|p| p.songs), Some(3));
        app.session.set(keys(&["c1"]), Some(0), false, None);
        let q = restore(&app, 5_000).unwrap();
        assert_eq!((ids(&q), q.position_ms, &q.queued), (vec!["a1", "ext-1", "ext-1"], 70_000, &vec![1]));
        app.playlist_save(70_000).unwrap();

        // Restarted after a restore, the one swapped out can still be gone back to.
        let app = open();
        assert_eq!(app.load_queue().unwrap().songs.len(), 3);
        let id = app.previous_queue().unwrap().id;
        assert_eq!(app.previous_load(id).unwrap().map(|q| q.position_ms), Some(5_000));
        assert_eq!(app.previous_at(id + OFFERED_MS as i64 - 1).map(|p| p.id), Some(id));
        assert_eq!(app.previous_at(id + OFFERED_MS as i64), None);
        let late = open();
        late.read_previous_at(id + OFFERED_MS as i64);
        assert_eq!(late.previous_queue(), None);
        assert_eq!(previous_bytes(&late.db.lock(), SONGS).unwrap(), None, "let go once it is too old");
    }

    #[test]
    fn what_cannot_be_read_is_not_offered() {
        let at = now_ms();
        use serde_json::json;
        let header = |at| pack(&json!({"at": at, "songs": [[null, 2]]})).unwrap();
        let song = json!({"id": "s1"});
        for (header, songs, offered, restored) in [
            (vec![0xc1], vec![], None, None),
            (vec![0xc0], vec![], None, None),
            (pack(&json!({"songs": [[null, 2]]})).unwrap(), vec![], None, None),
            (header(i64::MIN), vec![], None, None),
            // The header is good, its songs are not. The offer goes once it is tried.
            (header(at), vec![0xc1], Some(2), None),
            (header(at), pack(&json!({"songs": "s1"})).unwrap(), Some(2), None),
            (header(at), pack(&json!({"at": at, "songs": [{"id": ""}]})).unwrap(), Some(2), None),
            (header(at), pack(&json!({"at": 7, "songs": [song]})).unwrap(), Some(2), None),
            // Places outside the queue and an unknown page don't cost its songs.
            (header(at), pack(&json!({"at": at, "songs": [song, song], "index": 9, "order": [7], "queued": [5], "origin": {"kind": "Nebula"}})).unwrap(), Some(2), Some(2)),
        ] {
            let core = core(&["b1"], 0);
            nori_db::kv_put(&core.db.lock(), HEADER, &header).unwrap();
            nori_db::kv_put(&core.db.lock(), SONGS, &songs).unwrap();
            assert!(core.load_queue().is_ok(), "{header:?}");
            assert_eq!(core.previous_queue().map(|p| p.songs), offered, "{header:?}");
            let Some(id) = core.previous_id() else { continue };
            assert_eq!(core.previous_load(id).ok().flatten().map(|q| q.songs.len()), restored, "{songs:?}");
            assert_eq!(core.previous_id().is_some(), restored.is_some(), "{songs:?}");
            if restored.is_some() {
                assert!(restore(&core, 0).is_some());
                assert_eq!(core.session.playlist(|p| (p.len(), p.current())), (2, Some(1)));
            }
        }
    }

    /// A queue of `a1` and `x` added by hand, replaced by `b1`, all stored in `path`.
    fn replaced_in(path: &str) -> (Arc<Core>, i64) {
        let app = Core::new(path.into(), "t".into(), Arc::default()).unwrap();
        app.session.set(keys(&["a1"]), Some(0), false, None);
        known(&app, &["a1", "x", "b1"]);
        app.session.take(9, keys(&["x"]), vec![Hand::Last]);
        app.playlist_save(0).unwrap();
        play(&app, &["b1"], 0);
        app.playlist_save(0).unwrap();
        let id = app.previous_id().unwrap();
        (app, id)
    }

    /// The lengths of the queues an app opening `path` finds: the current one and the previous one.
    fn stored(path: &str) -> (usize, Option<usize>) {
        let app = Core::new(path.into(), "t".into(), Arc::default()).unwrap();
        let now = app.load_queue().unwrap();
        (now.songs.len(), app.previous_id().and_then(|id| app.previous_load(id).unwrap()).map(|q| q.songs.len()))
    }

    /// A crash or a full disk between the two halves of a swap must not leave one queue in both places.
    #[test]
    fn both_queues_of_a_swap_are_stored_together() {
        let dir = nori_testdir::TempDir::new("previous-queue-swap");
        let path = dir.join("nori.db").to_string_lossy().to_string();
        let (app, id) = replaced_in(&path);
        assert_eq!(stored(&path), (1, Some(2)));

        // Taken before the restored queue is set, saved after: still the two as they were.
        let early = app.queue_now();
        app.previous_load(id).unwrap().unwrap();
        let q = app.swap_previous(id, None, 0, id + SETTLE_MS).unwrap();
        let between = app.queue_now();
        app.session.set(q.songs.iter().map(crate::Keyed::key).collect(), Some(0), false, None);
        for taken in [early, between] {
            app.queue_keep(taken, 0).unwrap();
            assert_eq!(stored(&path), (1, Some(2)));
        }

        // A queued save overtaken by a dismissal must not write just the new current queue.
        let late = app.queue_now();
        assert!(app.previous_dismiss(id + SETTLE_MS));
        app.queue_keep(late, 0).unwrap();
        assert_eq!(stored(&path), (1, Some(2)));
        assert!(app.previous_put_back(id + SETTLE_MS));

        // When the previous queue can't be written, the current one isn't either.
        app.db.lock().execute_batch("CREATE TEMP TRIGGER full BEFORE INSERT ON kv WHEN NEW.key='queue_previous' BEGIN SELECT RAISE(ABORT, 'full'); END").unwrap();
        assert!(app.playlist_save(0).is_err());
        assert_eq!(stored(&path), (1, Some(2)));
        app.db.lock().execute_batch("DROP TRIGGER full").unwrap();
        app.playlist_save(0).unwrap();
        assert_eq!(stored(&path), (2, Some(1)));
    }

    #[test]
    fn a_dismissed_queue_is_gone_but_for_its_undo() {
        let dir = nori_testdir::TempDir::new("previous-queue-dismissed");
        let path = dir.join("nori.db").to_string_lossy().to_string();
        let (app, id) = replaced_in(&path);
        assert!(app.previous_dismiss(id) && !app.previous_dismiss(id));
        assert_eq!((app.previous_queue(), app.previous_load(id).unwrap().is_none()), (None, true));
        app.playlist_save(0).unwrap();
        assert!(app.previous_put_back(id));
        app.playlist_save(0).unwrap();
        assert_eq!(stored(&path), (1, Some(2)), "the undo is stored too");

        assert!(app.previous_dismiss(id));
        app.previous.lock().kept.as_mut().unwrap().dismissed_ms = Some(now_ms() - UNDO_MS);
        assert!(!app.previous_put_back(id), "too late");
        app.playlist_save(0).unwrap();
        assert_eq!(stored(&path), (1, None));
        assert_eq!(previous_bytes(&app.db.lock(), SONGS).unwrap(), None, "and its songs go");
    }

    #[test]
    fn disabling_restore_clears_the_offer_but_keeps_the_current_queue() {
        let dir = nori_testdir::TempDir::new("previous-queue-off");
        let path = dir.join("nori.db").to_string_lossy().to_string();
        let (app, id) = replaced_in(&path);
        app.session.settings.open(&path).unwrap();
        let switch = |on| app.session.settings.update(|p| p.offer_previous_queue = on).unwrap();
        assert!(!app.previous_offer_changed(), "still on");
        assert!(app.previous_prepare(id).unwrap());

        // Even a prepared restore becomes invalid. The next save removes both records.
        switch(false);
        assert!(app.previous_offer_changed());
        assert_eq!((app.previous_queue(), app.previous_swap(id, None, 0), app.previous_put_back(id)), (None, false, false));
        app.playlist_save(0).unwrap();
        for key in [HEADER, SONGS] {
            assert_eq!(previous_bytes(&app.db.lock(), key).unwrap(), None, "{key}");
        }
        assert!(!app.previous_offer_changed(), "nothing left to save");
        assert_eq!(stored(&path), (1, None));

        // Re-enabling restore cannot bring back a queue replaced while it was off.
        app.session.take(9, keys(&["x"]), vec![Hand::Last]);
        app.session.replacing();
        assert!(app.session.order_before().is_none());
        play(&app, &["a1"], 0);
        switch(true);
        assert!(!app.previous_offer_changed());
        assert!(app.previous_queue().is_none() && app.previous.lock().pending.is_none());
        app.session.take(9, keys(&["x"]), vec![Hand::Last]);
        play(&app, &["b1"], 0);
        assert_eq!(app.previous_queue().map(|p| p.songs), Some(2), "the next replacement is offered");
        app.playlist_save(12_000).unwrap();

        // A restart after the preference was written but before the queue save ran.
        switch(false);
        app.session.settings.writer.flush();
        let late = Core::new(path.clone(), "t".into(), Arc::default()).unwrap();
        assert!(!late.session.settings.open(&path).unwrap().offer_previous_queue);
        let resumed = late.load_queue().unwrap();
        assert_eq!((ids(&resumed), resumed.position_ms), (vec!["b1"], 12_000));
        assert_eq!(late.previous_queue(), None);
        assert_eq!(stored(&path), (1, None));
    }

    /// Another window stored its own offer since this one last read it. Switched off before the save, the
    /// queue just started here is still saved.
    #[test]
    fn disabling_restore_does_not_lose_a_queue_just_started() {
        let dir = nori_testdir::TempDir::new("previous-queue-off-shared");
        let path = dir.join("nori.db").to_string_lossy().to_string();
        let (app, _) = replaced_in(&path);
        app.session.settings.open(&path).unwrap();
        let other = Core::new(path.clone(), "t".into(), Arc::default()).unwrap();
        known(&other, &["b1", "y", "c1"]);
        other.session.set(keys(&["b1"]), Some(0), false, None);
        other.session.take(9, keys(&["y"]), vec![Hand::Last]);
        play(&other, &["c1"], 0);
        other.playlist_save(0).unwrap();

        known(&app, &["a1", "x"]);
        app.session.take(9, keys(&["x"]), vec![Hand::Last]);
        play(&app, &["a1", "x"], 0);
        app.session.settings.update(|p| p.offer_previous_queue = false).unwrap();
        assert!(app.previous_offer_changed());
        app.playlist_save(0).unwrap();
        assert_eq!(stored(&path), (2, None));
    }

    #[test]
    fn another_accounts_queue_is_not_offered() {
        let core = lined_up(&["x"]);
        core.serves("ann").unwrap();
        play(&core, &["b1"], 0);
        core.serves("ann").unwrap();
        assert!(core.previous_id().is_some());
        core.serves("ben").unwrap();
        assert_eq!(core.previous_id(), None, "nor is one not stored yet");
        core.session.take(9, keys(&["y"]), vec![Hand::Last]);
        play(&core, &["c1"], 0);
        core.playlist_save(0).unwrap();
        // An older nori changed accounts and did not know of it.
        nori_db::kv_put(&core.db.lock(), "server", "ann").unwrap();
        *core.previous.lock() = Previous::default();
        core.read_previous();
        assert_eq!(core.previous_id(), None);
    }

    /// Songs taken out of a playlist that had come whole don't come back with the queue.
    #[test]
    fn a_trimmed_playlist_comes_back_trimmed() {
        let from = PageOrigin::new(OriginKind::Playlist, "pl-1");
        let core = core(&[], 0);
        known(&core, &["p1", "p2", "p3", "p4", "x", "b1"]);
        core.session.page_listed(from.clone(), nori_queue::follow::Listed::Whole(4));
        core.session.set(keys(&["p1", "p2", "p3", "p4"]), Some(0), false, Some(from));
        core.session.remove(2, 4);
        core.session.take(9, keys(&["x"]), vec![Hand::Last]);
        play(&core, &["b1"], 0);
        restore(&core, 0).unwrap();
        assert!(core.session.follows().is_none());
        assert_eq!(core.session.playlist(|p| p.len()), 3);
    }

    #[test]
    fn a_song_added_twice_and_handed_back_once_is_a_loss() {
        let core = lined_up(&["x", "x"]);
        core.queue_replaced_at(None, 0, &keys(&["x", "x"]), false);
        assert_eq!(core.previous_id(), None);
        core.queue_replaced_at(None, 0, &keys(&["x"]), false);
        assert_eq!(core.previous_queue().map(|p| p.songs), Some(5));
    }

    #[test]
    fn it_is_shown_by_its_first_different_covers() {
        let core = core(&["a1", "a2", "a3", "a4", "a5"], 0);
        let song = |id: &str, art: Option<&str>| Song { cover_art: art.map(Into::into), ..Song::only_id(id.into()) };
        core.session.register(vec![song("a1", Some("al-1")), song("a2", Some("al-1")), song("a3", None), song("a4", Some("al-2")), song("a5", Some("al-3"))]);
        core.session.take(9, keys(&["a1"]), vec![Hand::Last]);
        play(&core, &["a1"], 0);
        let covers: Vec<_> = core.previous_queue().unwrap().covers.into_iter().filter_map(|c| c.cover_art).collect();
        assert_eq!(covers, ["al-1", "al-2", "al-3"]);
    }

    #[test]
    fn another_app_over_the_database_does_not_swap_the_queue_under_a_press() {
        let dir = nori_testdir::TempDir::new("previous-queue-shared");
        let path = dir.join("nori.db").to_string_lossy().to_string();
        let app = |songs: &[&str], at: i64| {
            let core = Core::new(path.clone(), "t".into(), Arc::default()).unwrap();
            known(&core, songs);
            core.session.set(keys(songs), Some(0), false, None);
            core.keep_previous(core.replaced(None, 0, at), false);
            core.session.set(keys(&["c1"]), Some(0), false, None);
            core.playlist_save(0).unwrap();
            core
        };
        let now = now_ms();
        let a = app(&["a1"], now - 2_000);
        app(&["b1", "b2"], now - 1_000);
        assert!(a.previous_load(now - 2_000).unwrap().is_none(), "not the other one's songs");
        assert_eq!(a.previous_queue().map(|p| (p.id, p.songs)), Some((now - 1_000, 2)), "which is offered from then on");
    }

    #[test]
    fn pairing_keeps_the_previous_queue_with_its_source() {
        let dir = nori_testdir::TempDir::new("previous-group");
        let path = dir.join("nori.db").to_string_lossy().to_string();
        let (app, id) = replaced_in(&path);
        nori_db::copy_group_queue(&app.db.lock(), "t", "group").unwrap();
        let group = Core::new(path, "group".into(), Arc::default()).unwrap();
        group.read_previous();
        let q = group.previous_load(id).unwrap().unwrap();
        assert_eq!(q.songs.len(), 2);
        assert!(q.songs.iter().all(|s| s.source.as_deref() == Some("t")));
    }

    #[test]
    fn an_old_window_cannot_dismiss_a_newer_offer() {
        let dir = nori_testdir::TempDir::new("previous-stale");
        let path = dir.join("nori.db").to_string_lossy().to_string();
        let (app, id) = replaced_in(&path);
        let other = Core::new(path.clone(), "t".into(), Arc::default()).unwrap();
        other.read_previous();
        restore(&app, 0).unwrap();
        app.playlist_save(0).unwrap();
        assert!(other.previous_dismiss(id));
        other.playlist_save(0).unwrap();
        other.playlist_save(0).unwrap();
        assert_eq!(stored(&path), (2, Some(1)));
    }

    #[test]
    fn another_windows_dismissal_wins_over_a_prepared_restore() {
        let dir = nori_testdir::TempDir::new("previous-prepared");
        let path = dir.join("nori.db").to_string_lossy().to_string();
        let (app, id) = replaced_in(&path);
        let other = Core::new(path.clone(), "t".into(), Arc::default()).unwrap();
        other.read_previous();
        other.session.set(keys(&["b1"]), Some(0), false, None);
        known(&other, &["b1"]);
        assert!(app.previous_prepare(id).unwrap());
        assert!(other.previous_dismiss(id));
        other.playlist_save(0).unwrap();
        // The player can finish installing what it already read. The writer must not overwrite
        // another window's newer decision with that pair.
        assert!(app.previous_swap(id, None, 0));
        app.session.set(keys(&["a1", "x"]), Some(0), false, None);
        app.playlist_save(0).unwrap();
        app.playlist_save(0).unwrap();
        assert_eq!(stored(&path), (1, None));
    }

    #[test]
    fn a_prepared_swap_does_not_replace_another_windows_new_album() {
        let dir = nori_testdir::TempDir::new("previous-album");
        let path = dir.join("nori.db").to_string_lossy().to_string();
        let (app, id) = replaced_in(&path);
        assert!(app.previous_prepare(id).unwrap());
        let other = Core::new(path.clone(), "t".into(), Arc::default()).unwrap();
        known(&other, &["c1", "c2", "c3"]);
        other.session.set(keys(&["c1", "c2", "c3"]), Some(0), false, None);
        other.playlist_save(0).unwrap();
        assert!(app.previous_swap(id, None, 0));
        app.session.set(keys(&["a1", "x"]), Some(0), false, None);
        app.playlist_save(0).unwrap();
        app.playlist_save(0).unwrap();
        assert_eq!(stored(&path), (3, Some(2)));
    }

    #[test]
    fn a_pending_save_cannot_cross_accounts() {
        let dir = nori_testdir::TempDir::new("previous-account");
        let path = dir.join("nori.db").to_string_lossy().to_string();
        let (app, _) = replaced_in(&path);
        app.serves("ann").unwrap();
        app.session.take(9, keys(&["x"]), vec![Hand::Last]);
        play(&app, &["a1"], 0);
        let other = Core::new(path.clone(), "t".into(), Arc::default()).unwrap();
        other.serves("ben").unwrap();
        app.playlist_save(0).unwrap();
        app.playlist_save(0).unwrap();
        assert_eq!(stored(&path), (0, None));
    }

    #[test]
    fn a_completed_songs_list_does_not_refill_when_restored() {
        let core = lined_up(&[]);
        let from = PageOrigin::new(OriginKind::Songs, "");
        let s = &core.session;
        s.songs_listed(crate::follow::SongList {
            first: ItemKey::own("a1"), last: (1, ItemKey::own("a2")), sort: "ARTIST".into(),
            reversed: false, starred_only: false, filter: Default::default(),
        });
        s.set(keys(&["a1", "a2"]), Some(1), true, Some(from));
        s.follow_joined(&s.follows().unwrap(), vec![Song::only_id("a3".into())]);
        s.remove(2, 3);
        s.take(9, keys(&["x"]), vec![Hand::Last]);
        play(&core, &["b1"], 0);
        restore(&core, 0).unwrap();
        assert!(s.follows().is_none());
    }

    #[test]
    fn a_partial_page_resumes_after_its_own_songs() {
        let from = PageOrigin::new(OriginKind::Playlist, "pl-1");
        let core = lined_up(&[]);
        core.session.page_listed(from.clone(), nori_queue::follow::Listed::Partly);
        core.session.set(keys(&["a1", "a2"]), Some(0), false, Some(from));
        core.session.take(9, keys(&["x"]), vec![Hand::Last]);
        play(&core, &["b1"], 0);
        restore(&core, 0).unwrap();
        let follow = core.session.follows().unwrap();
        assert_eq!(follow.given, keys(&["a1", "a2"]));
    }

    #[test]
    fn autofill_does_not_become_a_hand_added_song_after_restore() {
        let core = lined_up(&[]);
        core.session.set(vec![], None, false, None);
        core.session.take(0, keys(&["x"]), vec![Hand::Last]);
        core.session.take(1, keys(&["y"]), vec![Hand::Auto]);
        play(&core, &["b1"], 0);
        restore(&core, 0).unwrap();
        core.session.remove(0, 1);
        assert!(!core.session.playlist(|p| p.queued_by_user().next().is_some()));
    }
}
