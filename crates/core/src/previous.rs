//! The queue played before this one, kept when playing something else would have lost songs added to it by
//! hand. There is one per profile, and restoring it leaves the queue it replaces in its place.

use std::sync::Arc;

use nori_db::now_ms;
use nori_queue::playlist::Hand;

use crate::queue::{json, QueueList, QueueTaken, Restorable, StoredQueue};
use crate::{Core, ItemKey, PlayQueue, PreviousQueue, Song};

/// How long a replaced queue is offered.
const OFFERED_MS: i64 = 24 * 60 * 60 * 1000;
/// A queue replaced this recently is not restored: the second press of a double click would undo the first.
const SETTLE_MS: i64 = 500;
/// Its key in `kv`: the queue as [`StoredQueue`] reads it, its songs in the list, with when it was replaced.
const KEY: &str = "queue_previous";

/// The profile's previous queue as this app knows it.
#[derive(Default)]
pub(crate) struct Previous {
    /// Whether the stored one was read, or another took its place.
    known: bool,
    offer: Option<PreviousQueue>,
    unsaved: Option<Unsaved>,
}

/// What is still to be stored ([`Core::write_previous`]).
#[derive(Clone)]
enum Unsaved {
    Replaced(Arc<Replaced>),
    /// None is offered any more.
    Nothing,
}

impl Unsaved {
    fn is(&self, other: &Unsaved) -> bool {
        match (self, other) {
            (Unsaved::Replaced(a), Unsaved::Replaced(b)) => Arc::ptr_eq(a, b),
            (Unsaved::Nothing, Unsaved::Nothing) => true,
            _ => false,
        }
    }
}

struct Replaced {
    at_ms: i64,
    queue: QueueTaken,
    position_ms: u64,
}

#[derive(serde::Serialize)]
struct StoredPrevious<'a> {
    at: i64,
    songs: Vec<&'a Song>,
    #[serde(flatten)]
    list: QueueList<'a>,
}

impl Replaced {
    fn offer(&self) -> PreviousQueue {
        PreviousQueue { id: self.at_ms, songs: self.queue.songs() }
    }

    fn json(&self) -> crate::Result<String> {
        let Some((songs, list)) = self.queue.stored_at(self.position_ms) else { return Ok(String::new()) };
        json(&StoredPrevious { at: self.at_ms, songs, list })
    }
}

fn offered(at_ms: i64, now: i64) -> bool {
    // A clock set back leaves the time in the future. Offer such a queue no longer than any other.
    (now - at_ms).abs() < OFFERED_MS
}

impl Core {
    /// The queue is about to be replaced by something else played, at `position_ms` of the audible entry
    /// `heard` (its list index and sequence; None: the current one). It becomes the previous queue if it
    /// holds songs added by hand. Otherwise the one kept before stays, so a second wrong tap can't lose it.
    /// `handed`: the songs the new queue says were added by hand. One that has them all is this queue
    /// coming back from another device or from its last save, which loses nothing.
    pub fn queue_replaced_at(&self, heard: Option<(usize, u64)>, position_ms: u64, handed: &[ItemKey]) {
        let lost = self.session.playlist(|p| {
            let handed: std::collections::HashSet<&ItemKey> = handed.iter().collect();
            p.queued_by_user().any(|i| !handed.contains(&p.ids()[i]))
        });
        if lost {
            if let Some(replaced) = self.replaced(heard, position_ms, now_ms()) {
                self.keep_previous(Some(replaced));
            }
        }
    }

    /// The queue as it would be restored. A radio station isn't saved with a queue, and the offline
    /// bridge's downloads were never part of it: the place goes to the song it parked. None without songs.
    fn replaced(&self, heard: Option<(usize, u64)>, position_ms: u64, at_ms: i64) -> Option<Replaced> {
        let (mut queue, position_ms) = self.queue_taken_at(None, heard, position_ms);
        queue.leave_out(Hand::Bridge);
        if let Some(order) = self.session.order_before() {
            queue.play_in(order);
        }
        (queue.songs() > 0).then_some(Replaced { at_ms, queue, position_ms })
    }

    fn keep_previous(&self, replaced: Option<Replaced>) {
        let mut previous = self.previous.lock();
        previous.known = true;
        previous.offer = replaced.as_ref().map(Replaced::offer);
        previous.unsaved = Some(replaced.map_or(Unsaved::Nothing, |r| Unsaved::Replaced(Arc::new(r))));
    }

    /// [`Core::previous_swap`] with the audible entry, as [`Core::queue_replaced_at`] takes it.
    pub fn previous_swap_at(&self, id: i64, heard: Option<(usize, u64)>, position_ms: u64) -> bool {
        self.swap_previous(id, heard, position_ms, now_ms())
    }

    fn swap_previous(&self, id: i64, heard: Option<(usize, u64)>, position_ms: u64, now: i64) -> bool {
        if self.previous_at(now).is_none_or(|p| p.id != id) || (0..SETTLE_MS).contains(&(now - id)) {
            return false;
        }
        self.keep_previous(self.replaced(heard, position_ms, now));
        true
    }

    fn previous_at(&self, now: i64) -> Option<PreviousQueue> {
        self.previous.lock().offer.filter(|p| offered(p.id, now))
    }

    /// Reads which queue is offered, unless this app knows already. Not on a thread that draws.
    pub(crate) fn read_previous(&self) {
        self.read_previous_at(now_ms());
    }

    fn read_previous_at(&self, now: i64) {
        if self.previous.lock().known {
            return;
        }
        let offer = match self.stored_previous() {
            Ok(Some((at, _))) if !offered(at, now) => {
                if let Err(e) = nori_db::kv_delete(&self.db.lock(), KEY) {
                    crate::alog::info(&format!("the previous queue was not let go: {e}"));
                }
                None
            }
            Ok(q) => q.map(|(id, q)| PreviousQueue { id, songs: q.queue.songs.len() as u32 }).filter(|p| p.songs > 0),
            Err(e) => {
                crate::alog::info(&format!("the previous queue could not be read: {e}"));
                None
            }
        };
        let mut previous = self.previous.lock();
        // A queue replaced while it was read is the previous one now.
        if !previous.known {
            (previous.known, previous.offer) = (true, offer);
        }
    }

    /// The stored queue without the songs of sources since removed, and when it was replaced.
    fn stored_previous(&self) -> crate::Result<Option<(i64, Restorable)>> {
        let Some(json) = nori_db::kv_get(&self.db.lock(), KEY)? else { return Ok(None) };
        self.previous_of(&json).map(Some)
    }

    fn previous_of(&self, json: &str) -> crate::Result<(i64, Restorable)> {
        let q: StoredQueue = serde_json::from_str(json).map_err(|e| nori_model::CoreError::Parse { reason: e.to_string() })?;
        Ok((q.at, self.restorable(q)))
    }

    /// Stores what a replaced queue left to store. Called with each save of the queue, before it: until
    /// then the replaced queue is still the saved one, so a crash between loses neither. What can't be
    /// written now is kept for the next save.
    pub(crate) fn write_previous(&self) {
        let Some(unsaved) = self.previous.lock().unsaved.clone() else { return };
        let written = match &unsaved {
            Unsaved::Replaced(r) => r.json().and_then(|json| Ok(nori_db::kv_put(&self.db.lock(), KEY, &json)?)),
            Unsaved::Nothing => nori_db::kv_delete(&self.db.lock(), KEY).map_err(Into::into),
        };
        match written {
            Ok(()) => {
                let mut previous = self.previous.lock();
                previous.unsaved.take_if(|now| now.is(&unsaved));
            }
            Err(e) => crate::alog::info(&format!("the previous queue is not saved yet: {e}")),
        }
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

    /// [`Core::queue_replaced_at`] for a player that names its current entry.
    pub fn queue_replaced(&self, position_ms: u64, handed: Vec<ItemKey>) {
        self.queue_replaced_at(None, position_ms, &handed);
    }

    /// The songs, order and place of previous queue `id`, registered for the queue about to take them;
    /// None when it is no longer on offer. It changes nothing: [`Core::previous_swap`] comes with the queue.
    pub fn previous_load(&self, id: i64) -> crate::Result<Option<PlayQueue>> {
        let unsaved = {
            let previous = self.previous.lock();
            if previous.offer.is_none_or(|p| p.id != id) {
                return Ok(None);
            }
            previous.unsaved.clone()
        };
        let read = match unsaved {
            Some(Unsaved::Replaced(r)) => Some(self.previous_of(&r.json()?)?),
            Some(Unsaved::Nothing) => None,
            None => self.stored_previous()?,
        };
        // Another app over the database can have stored its own since.
        let Some((_, q)) = read.filter(|(at, q)| *at == id && !q.queue.songs.is_empty()) else {
            let mut previous = self.previous.lock();
            if previous.offer.is_some_and(|p| p.id == id) && previous.unsaved.is_none() {
                *previous = Previous::default();
            }
            drop(previous);
            self.read_previous();
            return Ok(None);
        };
        Ok(Some(self.register_restored(q)))
    }

    /// Previous queue `id` is taken as the queue in this step: the one it replaces, at `position_ms`,
    /// becomes the previous queue whether or not it has songs added by hand, so a mistaken restore can be
    /// reversed. False, and nothing changed, when `id` is no longer on offer.
    pub fn previous_swap(&self, id: i64, position_ms: u64) -> bool {
        self.previous_swap_at(id, None, position_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::playlist::tests::core;
    use crate::{OriginKind, PageOrigin};
    use nori_player::playlist::{REPEAT_ALL, REPEAT_OFF};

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
        core.queue_replaced(position_ms, Vec::new());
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
        let q = core.previous_load(id).unwrap()?;
        // Past the double click.
        assert!(core.swap_previous(id, None, position_ms, id + SETTLE_MS));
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
    }

    #[test]
    fn a_queue_coming_back_from_another_device_replaces_nothing() {
        let core = lined_up(&["x", "y"]);
        core.queue_replaced(0, keys(&["y", "x", "b1"]));
        assert_eq!(core.previous_queue(), None);
        core.queue_replaced(0, keys(&["y"]));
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
    fn a_double_click_restores_once() {
        let core = lined_up(&["x"]);
        play(&core, &["b1"], 0);
        let id = core.previous_queue().unwrap().id;
        assert!(!core.swap_previous(id, None, 0, id + SETTLE_MS - 1));
        assert!(core.swap_previous(id, None, 0, id + SETTLE_MS));
        assert!(!core.swap_previous(id, None, 0, id + 2 * SETTLE_MS), "the press named the queue already taken");
    }

    #[test]
    fn stations_and_the_offline_bridges_songs_stay_out() {
        let core = lined_up(&["x"]);
        known(&core, &["radio:1", "dl"]);
        // The server went away on the next song: downloads play until it is back.
        core.session.edit_splice(|p| p.bridge(keys(&["dl"])), vec![]);
        assert!(core.session.playlist(|p| p.bridging()));
        core.queue_replaced(45_000, Vec::new());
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
        assert_eq!(app.previous_at(id + OFFERED_MS - 1).map(|p| p.id), Some(id));
        assert_eq!(app.previous_at(id + OFFERED_MS), None);
        let late = open();
        late.read_previous_at(id + OFFERED_MS);
        assert_eq!(late.previous_queue(), None);
        assert_eq!(nori_db::kv_get(&late.db.lock(), KEY).unwrap(), None, "let go once it is too old");
    }

    #[test]
    fn what_cannot_be_read_is_not_offered() {
        let at = now_ms();
        let song = r#"{"id":"s1"}"#;
        for (stored, offered) in [
            ("{".to_string(), None),
            ("null".into(), None),
            (r#"{"songs":"s1"}"#.into(), None),
            (format!(r#"{{"at":{at},"songs":[]}}"#), None),
            (format!(r#"{{"at":{at},"songs":[{{"id":""}}]}}"#), None),
            (format!(r#"{{"songs":[{song}]}}"#), None),
            // Places outside the queue and an unknown page don't cost its songs.
            (format!(r#"{{"at":{at},"songs":[{song},{song}],"index":9,"order":[7],"queued":[5],"origin":{{"kind":"Nebula"}}}}"#), Some(2)),
        ] {
            let core = core(&["b1"], 0);
            nori_db::kv_put(&core.db.lock(), KEY, &stored).unwrap();
            assert!(core.load_queue().is_ok(), "{stored}");
            assert_eq!(core.previous_queue().map(|p| p.songs), offered, "{stored}");
            if offered.is_some() {
                assert!(restore(&core, 0).is_some());
                assert_eq!(core.session.playlist(|p| (p.len(), p.current())), (2, Some(1)));
            }
        }
    }

    #[test]
    fn another_app_over_the_database_does_not_swap_the_queue_under_a_press() {
        let dir = nori_testdir::TempDir::new("previous-queue-shared");
        let path = dir.join("nori.db").to_string_lossy().to_string();
        let app = |songs: &[&str], at: i64| {
            let core = Core::new(path.clone(), "t".into(), Arc::default()).unwrap();
            known(&core, songs);
            core.session.set(keys(songs), Some(0), false, None);
            core.keep_previous(core.replaced(None, 0, at));
            core.write_previous();
            core
        };
        let now = now_ms();
        let a = app(&["a1"], now - 2_000);
        app(&["b1", "b2"], now - 1_000);
        assert!(a.previous_load(now - 2_000).unwrap().is_none(), "not the other one's songs");
        assert_eq!(a.previous_queue(), Some(PreviousQueue { id: now - 1_000, songs: 2 }), "which is offered from then on");
    }
}
