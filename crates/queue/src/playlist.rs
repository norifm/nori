//! The app's queue (`nori_audio::playlist::Playlist`). Every change is made here first; the platform's
//! player mirrors it from the returned [`QueueChange`] / [`QueueEdit`].

use nori_automix::planner::TransitionNote;
use std::sync::Arc;

use nori_model::{ItemKey, PageOrigin, Song};
use nori_audio::playlist::{Playlist, Splice, REPEAT_ALL, REPEAT_ONE};

// Public so the uniffi scaffolding can name them.
pub use nori_audio::playlist::Hand;
pub use nori_audio::queue::Onto;

use crate::{queue, Session};

/// The queue plus the state that follows it.
#[derive(Default)]
pub(crate) struct Queue {
    pub(crate) list: Playlist,
    /// The planner's window last handed over: each entry and its song's length. Requeueing a replacement
    /// file can keep both its song id and its entry sequence.
    window: ([Option<(u64, i64)>; WINDOW_LEN + 1], bool),
    /// The page the queue was started from; kept through edits, replaced by each new queue.
    pub(crate) origin: Option<PageOrigin>,
    /// Bumped by each new queue, so pages re-check [`playlist_from`] only then.
    pub(crate) origin_gen: u32,
    /// Pending autoplay and Next belong to this queue, even when a new one keeps its current entry.
    pub(crate) refill: nori_audio::queue::Refill,
    /// When the song an undo would put back was taken out, ms (`undo.rs`).
    pub(crate) taken_at: Option<i64>,
    /// The page the queue waits on for the rest of its songs (`follow.rs`).
    pub(crate) follows: Option<crate::follow::Follow>,
    /// The songs list whose first rows the queue holds, until it follows it (`follow.rs`).
    pub(crate) from_list: Option<crate::follow::SongList>,
    /// The pages shown before all their songs came, and how far.
    pub(crate) pages: crate::follow::Pages,
    /// How far the shuffled songs are arranged (`flow.rs`).
    pub(crate) flow: crate::flow::Flow,
    /// The queue read from the store, until a queue is set: this one again, or another.
    loaded: Option<Loaded>,
    /// The list last read by [`Session::view_for`].
    sent: Option<Sent>,
    /// A kept queue about to be set again ([`Session::queue_kept`]).
    kept: Option<KeptQueue>,
    order_before: Option<OrderBefore>,
}

/// What a queue kept from before was like, besides what sets it again.
struct KeptQueue {
    first: ItemKey,
    last: (usize, ItemKey),
    /// Songs added by hand to an empty queue started it.
    started: bool,
    /// Restore the previous queue without reapplying shuffle or reloading a completed page.
    exact: bool,
    list: Option<crate::follow::SongList>,
    given: Option<Vec<ItemKey>>,
}

/// The play order of list `list_rev` before a new queue's shuffle was set on it ([`Session::replacing`]).
struct OrderBefore {
    list_rev: u64,
    order: Option<Vec<usize>>,
    /// That shuffle is still to be set: one set later is the user's own.
    coming: bool,
}

/// A saved shuffled queue and how far its order is settled ([`PlayQueue::arranged`](nori_model::PlayQueue)). The clients
/// set the queue again from its songs and order; this finds it.
struct Loaded {
    ids: Vec<ItemKey>,
    order: Vec<u32>,
    arranged: u32,
}

/// A list handed out: which one, and the entries it had.
struct Sent {
    list_rev: u64,
    records: u64,
    seqs: Arc<Vec<u64>>,
}

impl Sent {
    fn of(p: &Playlist) -> Sent {
        Sent { list_rev: p.list_rev(), records: p.records(), seqs: p.seqs().clone() }
    }

    /// How many entries at the start and at the end of `p` are this list's, records and all.
    fn shared_with(&self, p: &Playlist) -> (usize, usize) {
        if self.records != p.records() {
            return (0, 0);
        }
        if Arc::ptr_eq(&self.seqs, p.seqs()) {
            return (p.len(), 0);
        }
        let (old, new) = (&self.seqs[..], &p.seqs()[..]);
        let start = old.iter().zip(new).take_while(|(a, b)| a == b).count();
        let end = old[start..].iter().rev().zip(new[start..].iter().rev()).take_while(|(a, b)| a == b).count();
        (start, end)
    }
}

impl Queue {
    /// A guest follows the host's queue even if a song is unavailable on this device.
    pub(crate) fn follows_jam(&self) -> bool {
        self.origin.as_ref().is_some_and(|o| o.kind == nori_model::OriginKind::Jam)
    }

    /// A new queue of songs `ids`, from page `origin`: it follows the page while the rest of its songs
    /// are still coming.
    fn set_origin(&mut self, origin: Option<PageOrigin>, ids: &[ItemKey]) {
        self.origin_gen = self.origin_gen.wrapping_add(1);
        self.refill = Default::default();
        self.follows = self.pages.follow(origin.as_ref(), ids, self.origin_gen);
        self.from_list = self.pages.list(origin.as_ref(), ids);
        self.origin = origin;
        self.flow = Default::default();
        self.loaded = None;
        self.order_before = None;
    }

    /// Sets the queue in `order` from list index `start`, that order settled up to `arranged`. Where the order does not
    /// fit the songs they are shuffled anew, and `arranged` says nothing.
    fn set_in_order(&mut self, ids: Vec<ItemKey>, start: usize, order: Vec<u32>, arranged: Option<u32>) -> Option<usize> {
        let order: Vec<usize> = order.into_iter().map(|i| i as usize).collect();
        let settled = arranged.map(|last| (last, order.clone()));
        let at = self.list.set_in_order(ids, start, order, seed());
        if let Some((last, _)) = settled.filter(|(_, order)| self.list.shuffle_order() == Some(order)) {
            self.flow = crate::flow::Flow::settled(&self.list, last);
        }
        at
    }

    fn marks(&self) -> nori_model::QueueMarks {
        let marked = |by: fn(Hand) -> bool| (0..self.list.len()).filter(|&i| by(self.list.hand(i))).map(|i| i as u32).collect();
        nori_model::QueueMarks {
            origin: self.origin.clone(),
            queued: marked(Hand::by_user),
            auto: marked(|h| h == Hand::Auto),
            arranged: self.flow.settled_to(&self.list),
            started: self.list.started_by_hand(),
        }
    }

    /// The list just set is as it was if it is the one kept from before; true when nothing more is to be
    /// decided about its order.
    fn begun(&mut self) -> bool {
        let Some(kept) = self.kept.take() else { return false };
        let (at, last) = kept.last;
        let ids = self.list.ids();
        if ids.len() != at + 1 || ids[0] != kept.first || ids[at] != last {
            return false;
        }
        if kept.started {
            self.list.start_by_hand();
        }
        // Songs taken out of a page that had come whole don't join it again.
        if kept.exact {
            self.from_list = kept.list;
            self.follows = self.origin.clone().zip(kept.given).map(|(origin, given)| crate::follow::Follow {
                origin, given, queue: self.origin_gen, list: None,
            });
        } else if kept.list.is_some() {
            self.from_list = kept.list;
        }
        kept.exact
    }

    pub(crate) fn change(&self, at: Option<usize>) -> QueueChange {
        QueueChange { at: at.map(|a| a as u32), shuffled: self.list.shuffle_order().is_some(), follows: self.follows.is_some() }
    }
}

pub(crate) fn seed() -> u64 {
    crate::autofill::seed_now()
}

/// Where a change landed, for the player to make the same change.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct QueueChange {
    /// The list index: the start song of a new queue, or where inserted songs went.
    pub at: Option<u32>,
    /// Shuffling: the player reads the play order with `PlaylistJni.order`.
    pub shuffled: bool,
    /// The rest of the page's songs are on their way: the player asks `Client::queue_follow` for them.
    pub follows: bool,
}

/// A change for the player: remove the flattened (from, to) pairs, last first; insert `songs` at `at`;
/// then jump to `seek`; while `shuffled`, read the play order.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct QueueEdit {
    pub remove: Vec<u32>,
    pub at: u32,
    pub songs: Vec<Song>,
    pub seek: Option<u32>,
    pub shuffled: bool,
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct BridgeState {
    pub bridging: bool,
    pub next_is_parked: bool,
    /// The song resumed once the server is back.
    pub parked: Option<ItemKey>,
    pub current: Option<ItemKey>,
}

#[cfg(feature = "ffi")]
#[uniffi::remote(Enum)]
pub enum Hand {
    No,
    Next,
    Last,
    Bridge,
    Auto,
}

#[cfg(feature = "ffi")]
#[uniffi::remote(Enum)]
pub enum Onto {
    Skip,
    Loop,
    Song,
}

/// One snapshot of the queue, with entry numbers in list order and songs shared across views.
pub struct SharedView {
    pub view: PlaylistView,
    pub songs: Option<Vec<Arc<Song>>>,
    pub seqs: Arc<Vec<u64>>,
}

/// The queue as the app lists it.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct PlaylistView {
    /// The songs the reader does not hold: the whole list is its first `held_start`, these, and its last
    /// `held_end`. Empty when it holds them all (its `list_rev` matched).
    pub songs: Vec<Song>,
    pub held_start: u32,
    pub held_end: u32,
    /// Song count, whether sent or not.
    pub len: u32,
    /// Changes only when the listed songs change.
    pub list_rev: u64,
    /// List indexes in play order.
    pub order: Vec<u32>,
    /// Indexes of songs added by hand, sorted by list index even under shuffle.
    pub queued: Vec<u32>,
    /// Current list index; -1 for none.
    pub index: i32,
    /// Shuffle shown as on.
    pub shuffle: bool,
    pub repeat: u8,
    pub bridging: bool,
    /// Changes whenever the list or its order does.
    pub rev: u64,
}

impl PlaylistView {
    fn without_songs(p: &Playlist) -> PlaylistView {
        PlaylistView {
            songs: Vec::new(),
            held_start: 0,
            held_end: 0,
            len: p.len() as u32,
            list_rev: p.list_rev(),
            order: p.play_order().map(|i| i as u32).collect(),
            queued: p.by_hand().map(|i| i as u32).collect(),
            index: p.current().map_or(-1, |c| c as i32),
            shuffle: p.lit(),
            repeat: p.repeat(),
            bridging: p.bridging(),
            rev: p.rev(),
        }
    }
}

/// A complete play order from a platform player or a plugin.
pub(crate) fn permutation(order: &[u32], len: usize) -> bool {
    if order.len() != len {
        return false;
    }
    let mut seen = vec![false; len];
    order.iter().all(|&i| seen.get_mut(i as usize).is_some_and(|s| !std::mem::replace(s, true)))
}

/// Songs in the planner window from the current one on.
const WINDOW_LEN: usize = 8;

impl Session {
    /// Lends the queue to `f`.
    pub fn playlist<R>(&self, f: impl FnOnce(&Playlist) -> R) -> R {
        f(&self.queue.lock().list)
    }

    /// Next from the song shown, which can trail the queue during a crossfade.
    /// An index from a replaced list no longer identifies that entry.
    pub fn next_after(&self, index: Option<usize>, list_rev: u64) -> Option<usize> {
        self.playlist(|p| {
            if p.list_rev() != list_rev {
                return None;
            }
            // Seek past the end is a manual skip, including when one song repeats.
            p.next_of(index?, p.walk_repeat())
        })
    }

    /// The plan out of the audible entry and, while mixing, the plan into it.
    /// The queue may have changed since the player reported the song.
    pub fn transition_notes(&self, index: Option<usize>, id: &ItemKey, mixing: bool) -> (Option<TransitionNote>, Option<TransitionNote>) {
        let seq = self.playlist(|p| {
            let i = index?;
            (p.ids().get(i) == Some(id)).then(|| p.seqs()[i])
        });
        seq.map(|s| self.planner.notes_for(s, mixing)).unwrap_or_default()
    }

    /// Lends the queue, the page it was started from, the songs list it is to follow and how far its shuffled order is
    /// settled ([`nori_model::PlayQueue::arranged`]) to `f`.
    pub fn playing_from<R>(&self, f: impl FnOnce(&Playlist, Option<&PageOrigin>, Option<&crate::follow::SongList>, &dyn Fn() -> Option<u32>) -> R) -> R {
        let q = self.queue.lock();
        f(&q.list, q.origin.as_ref(), q.to_follow(), &|| q.flow.settled_to(&q.list))
    }

    /// The saved queue `q` was read, to be set again as it is: its order is then settled as far as it was.
    pub fn queue_read(&self, q: &nori_model::PlayQueue) {
        let loaded = q.order.as_ref().zip(q.arranged).map(|(order, arranged)| Loaded { ids: q.songs.iter().map(nori_model::Keyed::key).collect(), order: order.clone(), arranged });
        self.queue.lock().loaded = loaded;
    }

    /// The page the queue was started from, if any; saved with the queue (`Core::playlist_save`).
    pub fn origin(&self) -> Option<PageOrigin> {
        self.queue.lock().origin.clone()
    }

    /// What a queue handed to another device keeps besides its songs and order.
    pub fn marks(&self) -> nori_model::QueueMarks {
        self.marked(|_, marks| marks)
    }

    /// Lends the queue with its [`Session::marks`] to `f`: they name the list indexes of that moment.
    pub fn marked<R>(&self, f: impl FnOnce(&Playlist, nori_model::QueueMarks) -> R) -> R {
        let q = self.queue.lock();
        f(&q.list, q.marks())
    }

    /// Kept queue `songs` is about to be set again. `started`: by songs added by hand, which carry no mark.
    /// On an exact restore only an unfinished page resumes, after the songs originally `given`.
    pub fn queue_kept(&self, songs: &[Song], started: bool, exact: bool, list: Option<crate::follow::SongList>, given: Option<Vec<ItemKey>>) {
        use nori_model::Keyed;
        let ends = songs.first().zip(songs.last());
        self.queue.lock().kept = ends.map(|(first, last)| KeptQueue { first: first.key(), last: (songs.len() - 1, last.key()), started, exact, list, given });
    }

    /// Whether to keep a queue replaced on this device for restoration.
    pub fn offers_previous(&self) -> bool {
        self.settings.in_effect(|p| p.offer_previous_queue)
    }

    /// The play order the queue had before [`Session::replacing`], while it is still the same list.
    pub fn order_before(&self) -> Option<Option<Vec<u32>>> {
        let q = self.queue.lock();
        let before = q.order_before.as_ref().filter(|b| b.list_rev == q.list.list_rev())?;
        Some(before.order.as_ref().map(|o| o.iter().map(|&i| i as u32).collect()))
    }

    /// Changes with every new queue (`PlaylistJni.origin`).
    pub fn origin_gen(&self) -> u32 {
        self.queue.lock().origin_gen
    }

    /// Whether the queue was started from `page` (same kind and id), not merely whether it holds its songs.
    pub fn from_page(&self, page: &nori_library::pages::PageQueue) -> bool {
        self.queue.lock().origin.as_ref() == Some(page.origin_ref())
    }

    /// A queue that may have started shuffling, landed at `at`: a plugin may order it instead. `fresh`: into an
    /// order drawn now, not one it had before.
    fn shuffled(&self, at: Option<usize>, fresh: bool) -> QueueChange {
        let theirs = self.decide_shuffle();
        let mut q = self.queue.lock();
        if fresh || theirs {
            q.flow = crate::flow::Flow::fresh(&q.list, theirs);
        }
        q.follow_list();
        q.change(at)
    }

    fn edit(&self, f: impl FnOnce(&mut Playlist) -> Option<usize>) -> QueueChange {
        let mut q = self.queue.lock();
        let at = f(&mut q.list);
        q.change(at)
    }

    /// Applies the splice `f` returns, as a [`QueueEdit`] inserting `songs`.
    pub fn edit_splice(&self, f: impl FnOnce(&mut Playlist) -> Option<Splice>, songs: Vec<Song>) -> Option<QueueEdit> {
        let mut q = self.queue.lock();
        let s = f(&mut q.list)?;
        Some(QueueEdit {
            remove: s.remove.iter().flat_map(|&(a, b)| [a as u32, b as u32]).collect(),
            at: s.at as u32,
            songs,
            seek: s.seek.map(|i| i as u32),
            shuffled: q.list.shuffle_order().is_some(),
        })
    }

    /// The server is back: drops the offline bridge's songs and resumes the parked song. None when not bridging.
    pub fn unbridge(&self) -> Option<QueueEdit> {
        self.edit_splice(|p| p.unbridge(), Vec::new())
    }

    /// The server is back after the user left the bridge: drops the bridge's songs, the song playing goes
    /// on. None when not bridging.
    pub fn leave_bridge(&self) -> Option<QueueEdit> {
        self.edit_splice(|p| p.leave_bridge(), Vec::new())
    }

    /// The server is back while a bridge song plays: the bridge's other songs go, so the parked song is
    /// next. None when there are none.
    pub fn shorten_bridge(&self) -> Option<QueueEdit> {
        self.edit_splice(|p| p.shorten_bridge(), Vec::new())
    }

    /// Whether shuffle is shown as on (`Playlist::lit`).
    pub fn shuffle_shown(&self) -> bool {
        self.playlist(|p| p.lit())
    }

    /// The play order while shuffling (list indexes), lent to `f`; None when not shuffling.
    pub fn shuffle_order<R>(&self, f: impl FnOnce(Option<&[usize]>) -> R) -> R {
        self.playlist(|p| f(p.shuffle_order()))
    }

    /// The player moved to `index` on its own (song ended, seek to another song).
    pub fn moved_to(&self, index: i32) {
        if let Ok(i) = usize::try_from(index) {
            self.queue.lock().list.moved_to(i);
        }
    }

    /// Whether arriving on `index` of `list`, the queue as the player knows it, would skip it ("skip
    /// explicit songs"); asked before the song is read.
    pub fn skips(&self, list: &Playlist, index: usize) -> bool {
        self.settings.in_effect(|p| p.skip_explicit)
            && list.ids().get(index).is_some_and(|id| self.explicit(id))
            && list.next_of(index, list.walk_repeat()).is_some()
    }

    /// Up to `n` upcoming ids in play order, the current one first.
    pub fn upcoming(&self, n: u32) -> Vec<ItemKey> {
        self.playlist(|p| p.upcoming().take(n as usize).map(|i| p.ids()[i].clone()).collect())
    }

    /// Hands the planner its window (previous song, current, then the next ones as walked, repeat
    /// included) if it changed. True when it did, so the platform asks for a new plan.
    pub fn window(&self) -> bool {
        let mut q = self.queue.lock();
        let p = &q.list;
        let mut at = [None; WINDOW_LEN + 1];
        if let Some(c) = p.current() {
            if p.repeat() == REPEAT_ONE {
                at.fill(Some(c));
            } else {
                let previous = p.previous_of(c, p.repeat());
                // Walk the order once instead of searching it for every next song.
                let wraps = (0..WINDOW_LEN).take_while(|_| p.repeat() == REPEAT_ALL).flat_map(|_| p.play_order());
                let mut entries = previous.into_iter().chain(p.upcoming().chain(wraps).take(WINDOW_LEN));
                at.fill_with(|| entries.next());
            }
        }
        let (window, songs) = self.store(|s| {
            let ms = |i: usize| s.song(&p.ids()[i]).map_or(0, |song| song.duration as i64 * 1000);
            let window = (at.map(|i| i.map(|i| (p.seqs()[i], ms(i)))), p.shuffling());
            let songs = (window != q.window).then(|| at.into_iter().flatten().map(|i| queue::window_song(s, &p.ids()[i])).collect());
            (window, songs)
        });
        let Some(songs) = songs else { return false };
        q.window = window;
        drop(q);
        // Outside the queue's lock: the planner may take the database's.
        self.planner.transition_window(songs, window.0.into_iter().flatten().map(|(seq, _)| seq).collect(), window.1);
        true
    }

    /// [`Session::gain`] for index `index` of `list`, the queue as a player last took it (its indexes name
    /// that list's songs while the live one is edited), so it can set the next song's volume ahead of time.
    pub fn gain_of(&self, list: &Playlist, index: usize, bit_perfect: bool) -> f32 {
        use nori_audio::gain::GainMode;
        if bit_perfect || index >= list.len() {
            return 1.0;
        }
        let Some(prefs) = self.settings.with_effective(|p| p.gain_prefs()).filter(|p| p.mode != GainMode::Off) else { return 1.0 };
        let (before, after) = if prefs.mode == GainMode::Auto && !list.shuffling() {
            let repeat = list.walk_repeat();
            (list.previous_of(index, repeat), list.next_of(index, repeat))
        } else {
            (None, None)
        };
        let id = |i: usize| list.ids()[i].clone();
        self.queue_gain(before.map(id), Some(id(index)), after.map(id), &prefs, bit_perfect, list.shuffling())
    }

    /// The queue view; songs are omitted when `held` equals the current `list_rev`.
    pub fn view(&self, held: u64) -> PlaylistView {
        let SharedView { mut view, songs, .. } = self.view_shared(held);
        view.songs = songs.unwrap_or_default().into_iter().map(Arc::unwrap_or_clone).collect();
        view
    }

    /// The view and its entry sequences from one snapshot. Songs are omitted when `held` matches `list_rev`.
    pub fn view_shared(&self, held: u64) -> SharedView {
        let (ids, view, seqs) = self.playlist(|p| {
            let held = p.list_rev() == held;
            let ids = (!held).then(|| p.shared_ids().clone());
            (ids, PlaylistView { held_start: if held { p.len() as u32 } else { 0 }, ..PlaylistView::without_songs(p) }, p.seqs().clone())
        });
        let songs = ids.map(|ids| self.shared(&ids));
        SharedView { view, songs, seqs }
    }

    /// Changes whenever the list or its order does.
    pub fn rev(&self) -> u64 {
        self.playlist(|p| p.rev())
    }

    /// The ids to save as the server's play queue: its own songs, radio streams and what plays from a public link left out; empty while the
    /// profile doesn't tell its server what plays.
    pub fn to_push(&self) -> Vec<String> {
        if self.settings.in_effect(|p| p.active_server().is_some_and(|s| s.scrobble_off)) {
            return Vec::new();
        }
        self.playlist(|p| p.ids().iter().filter_map(ItemKey::own_id).filter(|id| nori_model::song_starrable(id)).map(str::to_string).collect())
    }

    /// The server write saving the play queue at `current`/`position_ms`; None when there is nothing to save.
    pub fn push_write(&self, current: Option<&ItemKey>, position_ms: i64) -> Option<nori_net::requests::Write> {
        let ids = self.to_push();
        let current = current.and_then(ItemKey::own_id).filter(|id| nori_model::song_starrable(id)).map(str::to_string);
        (!ids.is_empty()).then_some(nori_net::requests::Write::SaveQueue { ids, current, position_ms })
    }

    /// The current id and all queued ids.
    pub fn snapshot(&self) -> (Option<ItemKey>, Vec<ItemKey>) {
        self.playlist(|p| (p.current_id().cloned(), p.ids().to_vec()))
    }
}

/// The marks of a saved queue of `len` songs (`PlayQueue`): those at `queued` added by hand, those at
/// `auto` by the queue itself, the rest the list's.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn queue_saved_hands(len: u32, queued: Vec<u32>, auto: Vec<u32>) -> Vec<Hand> {
    let mut hands = vec![Hand::No; len as usize];
    for (at, hand) in queued.into_iter().map(|i| (i, Hand::Last)).chain(auto.into_iter().map(|i| (i, Hand::Auto))) {
        if let Some(h) = hands.get_mut(at as usize) {
            *h = hand;
        }
    }
    hands
}

/// The queue as it is now: its songs, and the current one's index.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct QueueNow {
    pub songs: Vec<Song>,
    pub index: u32,
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Session {
    /// The queue as it is now, for a player to take as its own: a jam guest's, the host's songs its
    /// follower queued.
    pub fn playlist_now(&self) -> QueueNow {
        let (ids, index) = self.playlist(|p| (p.shared_ids().clone(), p.current().unwrap_or(0) as u32));
        QueueNow { songs: self.copied_songs(&ids), index }
    }

    /// [`Session::from_page`].
    pub fn playlist_from(&self, page: std::sync::Arc<nori_library::pages::PageQueue>) -> bool {
        self.from_page(&page)
    }

    #[cfg_attr(feature = "ffi", uniffi::method(name = "playlist_bridge_state"))]
    pub fn bridge_state(&self) -> BridgeState {
        self.playlist(|p| BridgeState { bridging: p.bridging(), next_is_parked: p.next_is_parked(), parked: p.parked_id().cloned(), current: p.current_id().cloned() })
    }

    /// A player that sets a new queue's shuffle before its songs is about to: the queue it replaces keeps
    /// the play order it has now, to be restored in (`Core::queue_replaced`).
    #[cfg_attr(feature = "ffi", uniffi::method(name = "playlist_replacing"))]
    pub fn replacing(&self) {
        if !self.offers_previous() {
            return;
        }
        let mut q = self.queue.lock();
        let list_rev = q.list.list_rev();
        // Another queue picked before the last one's songs came: its shuffle is set already.
        if let Some(before) = q.order_before.as_mut().filter(|b| b.list_rev == list_rev) {
            before.coming = true;
            return;
        }
        let order = q.list.queued_by_user().next().is_some().then(|| q.list.shuffle_order().map(<[usize]>::to_vec));
        q.order_before = order.map(|order| OrderBefore { list_rev, order, coming: true });
    }

    /// Sets a new queue starting at `start` (None: wherever shuffle starts), from page `origin`.
    #[cfg_attr(feature = "ffi", uniffi::method(name = "playlist_set"))]
    pub fn set(&self, ids: Vec<ItemKey>, start: Option<u32>, shuffle: bool, origin: Option<PageOrigin>) -> QueueChange {
        let mut q = self.queue.lock();
        q.set_origin(origin, &ids);
        let at = q.list.set(ids, start.map(|s| s as usize), shuffle, seed());
        if q.begun() {
            q.follow_list();
            return q.change(at);
        }
        drop(q);
        self.shuffled(at, shuffle)
    }

    /// Sets a queue shuffled into `order` (list indexes: a weighted shuffle, or a saved queue's), from list
    /// index `start` (None: the order's first song). Shuffle off then plays the list in order from the song
    /// playing.
    #[cfg_attr(feature = "ffi", uniffi::method(name = "playlist_set_shuffled"))]
    pub fn set_shuffled(&self, ids: Vec<ItemKey>, order: Vec<u32>, start: Option<u32>, origin: Option<PageOrigin>) -> QueueChange {
        let mut q = self.queue.lock();
        let fresh = start.is_none();
        let arranged = q.loaded.take().filter(|l| !fresh && l.ids == ids && l.order == order).map(|l| l.arranged);
        q.set_origin(origin, &ids);
        let start = start.or(order.first().copied()).map_or(0, |i| i as usize);
        let at = q.set_in_order(ids, start, order, arranged);
        if q.begun() {
            q.follow_list();
            return q.change(at);
        }
        drop(q);
        self.shuffled(at, fresh)
    }

    /// A queue handed over from another device: from list index `index`, under `shuffle` in `order`
    /// (shuffled here, from wherever that starts, when there is none), repeating as `repeat` says. `marks`:
    /// the page it was started from there, and the songs added to it by hand or by itself.
    #[cfg_attr(feature = "ffi", uniffi::method(name = "playlist_handed"))]
    pub fn handed(&self, ids: Vec<ItemKey>, index: u32, order: Option<Vec<u32>>, shuffle: bool, repeat: u8, marks: Option<nori_model::QueueMarks>) -> QueueChange {
        let mut q = self.queue.lock();
        let marks = marks.unwrap_or_default();
        let hands = queue_saved_hands(ids.len() as u32, marks.queued, marks.auto);
        q.set_origin(marks.origin, &ids);
        q.kept = None;
        // The queue is the one handed: nothing of its page joins it here.
        q.follows = None;
        q.from_list = None;
        let at = match (shuffle, order) {
            (true, Some(order)) => q.set_in_order(ids, index as usize, order, marks.arranged),
            (true, None) => q.list.set(ids, None, true, seed()),
            (false, _) => q.list.set(ids, Some(index as usize), false, seed()),
        };
        if marks.started {
            q.list.start_by_hand();
        }
        q.list.mark(hands);
        q.list.set_repeat(repeat);
        q.change(at)
    }

    /// Inserts songs near `at`, each marked with how it was added (`hands`); `Playlist::take` picks the
    /// spot.
    #[cfg_attr(feature = "ffi", uniffi::method(name = "playlist_take"))]
    pub fn take(&self, at: u32, ids: Vec<ItemKey>, hands: Vec<Hand>) -> QueueChange {
        self.edit(|p| Some(p.take(at as usize, ids, &hands)))
    }

    /// Before a [`Session::take`] of the same songs: autofill's copies of songs added by hand leave the
    /// queue (`Playlist::drop_auto`). Returns their list indexes in the order removed, for the player to
    /// remove the same.
    #[cfg_attr(feature = "ffi", uniffi::method(name = "playlist_drop_auto"))]
    pub fn drop_auto(&self, ids: Vec<ItemKey>, hands: Vec<Hand>) -> Vec<u32> {
        let mut q = self.queue.lock();
        let q = &mut *q;
        let before = q.flow.up_to_last(&q.list);
        let gone = q.list.drop_auto(&ids, &hands);
        q.flow.dropped(&q.list, &before);
        gone.into_iter().map(|i| i as u32).collect()
    }

    /// Removes `from..to`; a single song is kept for [`Session::restore`]. Removing the current song
    /// plays the next.
    #[cfg_attr(feature = "ffi", uniffi::method(name = "playlist_remove"))]
    pub fn remove(&self, from: u32, to: u32) -> QueueChange {
        self.remove_at(from, to, (self.clock)())
    }

    /// Undo: puts back `id` if it is the last song removed on its own, less than
    /// [`crate::undo::UNDO_MS`] ago (same index, shuffle turn and hand). `at` is None when it is not;
    /// the caller then inserts it itself.
    #[cfg_attr(feature = "ffi", uniffi::method(name = "playlist_restore"))]
    pub fn restore(&self, id: ItemKey) -> QueueChange {
        self.restore_at(&id, (self.clock)())
    }

    /// Clears the queue: the songs after the current one in play order go, kept for
    /// [`Session::restore_all`]. Returns their list indexes in the order removed, for the player to
    /// remove the same.
    #[cfg_attr(feature = "ffi", uniffi::method(name = "playlist_clear_upcoming"))]
    pub fn clear_upcoming(&self) -> Vec<u32> {
        self.clear_upcoming_at((self.clock)())
    }

    /// Undo: puts back everything the last removal took out (a clear's songs, or one song) if less than
    /// [`crate::undo::UNDO_MS`] ago, each where it was. Returns them in the order put back, for the
    /// player to insert the same; empty when there is nothing to put back.
    #[cfg_attr(feature = "ffi", uniffi::method(name = "playlist_restore_all"))]
    pub fn restore_all(&self) -> Vec<crate::undo::PutBack> {
        self.restore_all_at((self.clock)())
    }

    /// True when media3 must also move the items in its list. Otherwise only play order changed.
    #[cfg_attr(feature = "ffi", uniffi::method(name = "playlist_move"))]
    pub fn move_range(&self, from: u32, to: u32, new_index: u32) -> bool {
        let mut q = self.queue.lock();
        let (before, rev, last) = (q.list.list_rev(), q.list.rev(), q.flow.last(&q.list));
        // Several songs move in the list only, not in the shuffled order.
        let moved = q.list.seqs().get(from as usize).copied().filter(|_| (to as usize).min(q.list.len()) == from as usize + 1);
        q.list.move_range(from as usize, to as usize, new_index as usize);
        let q = &mut *q;
        if let Some(moved) = moved.filter(|_| q.list.rev() != rev) {
            q.flow.moved(&q.list, last, moved);
        }
        q.list.list_rev() != before
    }

    #[cfg_attr(feature = "ffi", uniffi::method(name = "playlist_shuffle"))]
    pub fn shuffle(&self, on: bool) -> QueueChange {
        let mut q = self.queue.lock();
        let was = q.list.shuffling();
        q.list.set_shuffle(on, seed());
        let at = q.list.current();
        if was && on {
            // Turned on again, as a remote may: the order stands, with what is arranged and moved in it.
            q.follow_list();
            return q.change(at);
        }
        // Nothing of another order is settled in this one, also while a plugin still orders it.
        q.flow = Default::default();
        drop(q);
        self.shuffled(at, on)
    }

    /// Marks each song of the queue with how it came in (`hands`, one per song): a saved queue's marks
    /// ([`saved_hands`]) put back.
    #[cfg_attr(feature = "ffi", uniffi::method(name = "playlist_mark"))]
    pub fn mark(&self, hands: Vec<Hand>) {
        self.queue.lock().list.mark(hands);
    }

    /// Shows shuffle as `on` right away, before the queue change that follows.
    #[cfg_attr(feature = "ffi", uniffi::method(name = "playlist_show_shuffle"))]
    pub fn show_shuffle(&self, on: bool) {
        let mut q = self.queue.lock();
        q.list.show_shuffle(on);
        // Pressed by the user, after a new queue that never came.
        q.order_before.take_if(|b| !std::mem::take(&mut b.coming));
    }

    /// Sets repeat (media3 numbering: off 0, one 1, all 2).
    #[cfg_attr(feature = "ffi", uniffi::method(name = "playlist_repeat"))]
    pub fn repeat(&self, mode: u8) {
        self.queue.lock().list.set_repeat(mode);
    }

    /// The current song's ReplayGain volume (`Session::queue_gain`); `bit_perfect`: the output is untouched.
    #[cfg_attr(feature = "ffi", uniffi::method(name = "playlist_gain"))]
    pub fn gain(&self, bit_perfect: bool) -> f32 {
        let list = self.playlist(Playlist::to_play);
        list.current().map_or(1.0, |i| self.gain_of(&list, i, bit_perfect))
    }

    /// The queue view with the songs a page lacks that holds the list this gave it at `held`, or None unless
    /// the queue has `len` songs: while the platform player trails the core after a change, its index must
    /// not be paired with the core's songs (use [`Session::view_of`] then).
    #[cfg_attr(feature = "ffi", uniffi::method(name = "playlist_view_for"))]
    pub fn view_for(&self, held: u64, len: u32) -> Option<PlaylistView> {
        let (mut view, ids) = {
            let mut q = self.queue.lock();
            let p = &q.list;
            if p.len() != len as usize {
                return None;
            }
            let (start, end) = q.sent.as_ref().filter(|s| s.list_rev == held).map_or((0, 0), |s| s.shared_with(p));
            let view = PlaylistView { held_start: start as u32, held_end: end as u32, ..PlaylistView::without_songs(p) };
            let ids = p.shared_ids().clone();
            q.sent = Some(Sent::of(p));
            (view, ids)
        };
        view.songs = self.copied_songs(&ids[view.held_start as usize..ids.len() - view.held_end as usize]);
        Some(view)
    }

    /// A view built from the platform player's own list while it trails the core's: `ids`, `hands` and
    /// its play `order` (the list order if `order` is not a permutation). Songs are always sent;
    /// `list_rev` 0 and `rev` `u64::MAX` keep readers from mistaking it for the core's list.
    #[cfg_attr(feature = "ffi", uniffi::method(name = "playlist_view_of"))]
    pub fn view_of(&self, ids: Vec<ItemKey>, hands: Vec<Hand>, order: Vec<u32>) -> PlaylistView {
        let len = ids.len();
        let order = if permutation(&order, len) { order } else { (0..len as u32).collect() };
        let queued = (0..len as u32).filter(|&i| hands.get(i as usize).is_some_and(|h| !matches!(h, Hand::No | Hand::Auto))).collect();
        let (shuffle, repeat, bridging) = self.playlist(|p| (p.lit(), p.repeat(), p.bridging()));
        let songs = if ids.is_empty() { Vec::new() } else { self.songs(ids) };
        PlaylistView { songs, held_start: 0, held_end: 0, len: len as u32, list_rev: 0, order, queued, index: -1, shuffle, repeat, bridging, rev: u64::MAX }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use nori_model::OriginKind::{self, Album, Artist, Playlist as PlaylistKind};

    /// When a test removes and puts back songs: the undo's window stays open between them.
    const NOW: i64 = 1_000_000;

    /// A session playing `ids` from `start`.
    pub(crate) fn session(ids: &[&str], start: u32) -> Session {
        let s = Session::default();
        s.set(ids.iter().map(|s| ItemKey::own(*s)).collect(), Some(start), false, None);
        s
    }

    pub(crate) fn ids(v: &[&str]) -> Vec<ItemKey> {
        v.iter().map(|s| ItemKey::own(*s)).collect()
    }

    /// The ids of `keys`, all of the profile's own source.
    pub(crate) fn plain(keys: Vec<ItemKey>) -> Vec<String> {
        keys.into_iter().map(|k| k.id).collect()
    }

    fn window_ids(s: &Session) -> Vec<ItemKey> {
        let q = s.queue.lock();
        q.window.0.into_iter().flatten().map(|(seq, _)| q.list.ids()[q.list.index_of(seq).unwrap()].clone()).collect()
    }

    fn page(kind: OriginKind, id: &str) -> std::sync::Arc<nori_library::pages::PageQueue> {
        nori_library::pages::PageQueue::new(PageOrigin::new(kind, id))
    }

    #[test]
    fn a_page_is_sent_only_the_songs_it_lacks() {
        let s = session(&["a", "b", "c", "d", "e"], 0);
        let ids = |v: &PlaylistView| v.songs.iter().map(|s| s.id.clone()).collect::<Vec<_>>();
        // The page's list as each view leaves it, against the queue's.
        let page = std::cell::RefCell::new((0, Vec::<String>::new()));
        let look = |what: &str| {
            let v = s.view_for(page.borrow().0, s.playlist(|p| p.len()) as u32).unwrap();
            let (start, end) = (v.held_start as usize, v.held_end as usize);
            let mut p = page.borrow_mut();
            let mut list = p.1[..start].to_vec();
            list.extend(ids(&v));
            list.extend_from_slice(&p.1[p.1.len() - end..]);
            *p = (v.list_rev, list);
            assert_eq!(p.1, s.playlist(|q| q.ids().iter().map(|k| k.id.clone()).collect::<Vec<_>>()), "{what}");
            ids(&v)
        };
        assert_eq!(look("the first look"), ["a", "b", "c", "d", "e"]);
        assert!(look("nothing changed").is_empty());
        s.take(2, vec![ItemKey::own("x"), ItemKey::own("a")], vec![Hand::Next, Hand::Next]);
        assert_eq!(look("two songs in, one of them there already"), ["x", "a"]);
        s.remove_at(1, 3, NOW);
        assert!(look("two songs out").is_empty());
        s.move_range(0, 1, 4);
        assert_eq!(look("the first song moved to the end"), ["b", "c", "d", "e", "a"]);
        s.shuffle(true);
        assert!(look("shuffled").is_empty());
        s.records_changed();
        assert_eq!(look("a record changed").len(), 5);
        s.set(vec![ItemKey::own("a"), ItemKey::own("c")], Some(0), false, None);
        assert_eq!(look("a new queue with songs it had"), ["a", "c"]);
        *page.borrow_mut() = (0, Vec::new());
        assert_eq!(look("a page that holds none").len(), 2);
    }

    #[test]
    fn views() {
        let s = session(&["w1", "w2", "w3"], 1);
        s.window();
        assert!(!s.window());
        s.moved_to(2);
        assert!(s.window());
        assert_eq!(window_ids(&s), ids(&["w2", "w3"]));
        s.repeat(2);
        assert!(s.window());
        assert_eq!(window_ids(&s), ids(&["w2", "w3", "w1", "w2", "w3", "w1", "w2", "w3", "w1"]));

        s.repeat(REPEAT_ONE);
        assert!(s.window());
        assert_eq!(window_ids(&s), ids(&["w3"; WINDOW_LEN + 1]));
        let same = session(&["a", "a"], 0);
        assert!(same.window());
        same.moved_to(1);
        assert!(!same.window(), "the planner still has both entries");
        same.moved_to(0);
        same.repeat(REPEAT_ONE);
        assert!(same.window());
        same.moved_to(1);
        assert!(same.window(), "another entry of the same song");
        assert!(!same.window());

        // View resends songs only when list changed.
        let s = session(&["v1", "v2", "v3"], 0);
        let first = s.view(0);
        assert_eq!((first.songs.len(), first.len), (3, 3));
        s.shuffle(true);
        let shuffled = s.view(first.list_rev);
        assert!(shuffled.songs.is_empty());
        assert_eq!((shuffled.len, shuffled.list_rev), (3, first.list_rev));
        assert_ne!(shuffled.rev, first.rev);
        s.take(9, ids(&["v4"]), vec![Hand::Next]);
        let added = s.view(first.list_rev);
        assert_eq!((added.songs.len(), added.len), (4, 4));
        assert_ne!(added.list_rev, first.list_rev);
        assert!(s.view_for(0, 3).is_none(), "the player trails the core's list");
        assert_eq!(s.view_for(0, 4).map(|v| v.songs.len()), Some(4));

        // View of player list.
        let s = session(&["p1"], 0);
        let v = s.view_of(ids(&["p1", "p2", "p3"]), vec![Hand::No, Hand::Next, Hand::Last], vec![2, 0, 1]);
        assert_eq!((v.songs.len(), v.len, v.order.as_slice(), v.queued.as_slice()), (3, 3, &[2u32, 0, 1][..], &[1u32, 2][..]));
        assert_eq!((v.list_rev, v.rev), (0, u64::MAX));
        for bad in [vec![], vec![0, 0, 1], vec![0, 1, 3], vec![0, 1]] {
            assert_eq!(s.view_of(ids(&["p1", "p2", "p3"]), vec![], bad.clone()).order, [0, 1, 2], "{bad:?}");
        }
        assert!(s.view_of(ids(&["p1", "p2"]), vec![], vec![]).queued.is_empty());
    }

    /// A session over settings opened in a directory of its own, changed by `change`.
    pub(crate) fn opened(change: impl FnOnce(&mut nori_settings::settings::StoredPrefs)) -> (nori_testdir::TempDir, Session) {
        let dir = nori_testdir::TempDir::new("session");
        let settings = nori_settings::settings_store::Settings::new();
        let mut p = settings.open(&dir.join("app.db").to_string_lossy()).unwrap();
        change(&mut p);
        settings.put(p);
        (dir, Session::new(settings))
    }

    #[test]
    fn explicit_songs_skipped_when_asked() {
        let explicit = |id: &str| Song { explicit_status: nori_model::ExplicitStatus::Explicit, ..Song::only_id(id.to_string()) };
        let (_dir, s) = opened(|p| p.skip_explicit = true);
        s.register(vec![explicit("e1"), Song::only_id("c".into()), explicit("e2")]);
        s.set(ids(&["e1", "c", "e2"]), Some(1), false, None);
        let skips = |s: &Session, i: usize| s.skips(&s.playlist(nori_audio::playlist::Playlist::clone), i);
        assert_eq!((skips(&s, 0), skips(&s, 1), skips(&s, 2)), (true, false, false), "the last explicit song plays: nothing comes after it");
        s.repeat(nori_audio::playlist::REPEAT_ONE);
        assert!(skips(&s, 2), "repeating, the queue goes on past its end");
        let (_dir, s) = opened(|_| {});
        s.register(vec![explicit("e1"), Song::only_id("c".into())]);
        s.set(ids(&["e1", "c"]), Some(1), false, None);
        assert!(!skips(&s, 0), "the setting off");
    }

    #[test]
    fn replay_gain_by_album_order() {
        use nori_audio::policy::GainMode;
        let rg = nori_model::ReplayGain { track_gain: Some(-6.0), album_gain: Some(-2.0), track_peak: Some(0.5), album_peak: Some(0.5), ..Default::default() };
        let song = |id: &str, track: u32| Song { duration: 200, album_id: Some("GA".into()), track, disc_number: 1, replay_gain: Some(rg.clone()), ..Song::only_id(id.to_string()) };
        let db = |g: f32| (20.0 * g.log10() * 10.0).round() / 10.0;
        let (_dir, s) = opened(|p| p.replay_gain = GainMode::Auto);
        s.register(vec![song("ga1", 1), song("ga2", 2), song("ga3", 3)]);
        s.set(ids(&["ga1", "ga2", "ga3"]), Some(0), false, None);
        let list = s.playlist(nori_audio::playlist::Playlist::clone);
        assert_eq!([0, 1, 2].map(|i| db(s.gain_of(&list, i, false))), [-2.0; 3], "the album played in order");
        assert_eq!(db(s.gain(false)), -2.0, "the current song's");
        assert_eq!(s.gain(true), 1.0, "bit-perfect: untouched");
        s.set(ids(&["ga3", "ga1"]), Some(0), false, None);
        let list = s.playlist(nori_audio::playlist::Playlist::clone);
        assert_eq!([0, 1].map(|i| db(s.gain_of(&list, i, false))), [-6.0; 2], "out of order: each song's own");
        s.set(ids(&["radio:1"]), Some(0), false, None);
        assert_eq!(s.gain(false), 1.0, "a station");
        let (_dir, s) = opened(|p| p.replay_gain = GainMode::Off);
        s.register(vec![song("ga1", 1)]);
        s.set(ids(&["ga1"]), Some(0), false, None);
        assert_eq!(s.gain(false), 1.0, "off");
    }

    #[test]
    fn replay_gain_of_the_list_the_player_holds() {
        use nori_audio::policy::GainMode;
        let song = |id: &str, track_gain: f32| Song { duration: 200, replay_gain: Some(nori_model::ReplayGain { track_gain: Some(track_gain), ..Default::default() }), ..Song::only_id(id.to_string()) };
        let db = |g: f32| (20.0 * g.log10() * 10.0).round() / 10.0;
        let (_dir, s) = opened(|p| p.replay_gain = GainMode::Track);
        s.register(vec![song("a", -2.0), song("b", -6.0), song("c", -4.0)]);
        s.set(ids(&["a", "b", "c"]), Some(0), false, None);
        let held = s.playlist(nori_audio::playlist::Playlist::clone);
        // Edited before the player takes it: index 1 of the live queue is "c" now.
        s.remove(0, 1);
        assert_eq!(db(s.gain_of(&held, 1, false)), -6.0, "index 1 of the list the player holds is still \"b\"");
    }

    #[test]
    fn origin_follows_queue() {
        // A song tapped on an album page while a playlist plays makes the album's page the playing one.
        use nori_library::pages::PageQueue;
        let s = session(&[], 0);
        let (playlist, album) = (PageOrigin::new(PlaylistKind, "pl-t"), PageOrigin::new(Album, "al-t"));
        let lights = |o: &PageOrigin| s.from_page(&PageQueue::new(o.clone()));
        s.set(ids(&["p1", "t2", "p3"]), Some(1), false, Some(playlist.clone()));
        assert!(lights(&playlist) && !lights(&album));
        let gen = s.origin_gen();
        s.set(ids(&["t1", "t2", "t3"]), Some(1), false, Some(album.clone()));
        assert_ne!(s.origin_gen(), gen);
        assert!(lights(&album) && !lights(&playlist));
        s.set(ids(&["t1", "t2", "t3"]), Some(2), false, Some(album.clone()));
        assert_eq!(s.playlist(|p| p.current_id().map(|k| k.id.clone())), Some("t3".into()));
        // Edits keep the origin.
        s.take(3, ids(&["auto1", "auto2"]), vec![Hand::No; 2]);
        s.take(9, ids(&["mine"]), vec![Hand::Next]);
        s.remove(0, 1);
        s.move_range(0, 1, 2);
        s.shuffle(true);
        s.shuffle(false);
        assert!(lights(&album) && !lights(&playlist));

        // Origin survives edits.
        let s = session(&["o0"], 0);
        let (a, b, album, artist) = (page(PlaylistKind, "A"), page(PlaylistKind, "B"), page(Album, "al"), page(Artist, "ar"));
        let gen = s.origin_gen();
        s.set(ids(&["a1", "shared", "a3"]), Some(1), false, Some(a.origin()));
        assert_ne!(s.origin_gen(), gen);
        assert!(s.from_page(&a));
        assert!(!s.from_page(&b), "shares the song but did not start the queue");
        assert!(!s.from_page(&album) && !s.from_page(&artist));
        assert!(!s.from_page(&page(Album, "A")), "same id, other kind");

        s.set(ids(&["shared", "al2"]), Some(0), false, Some(album.origin()));
        assert!(s.from_page(&album) && !s.from_page(&a));

        let gen = s.origin_gen();
        s.take(9, ids(&["x"]), vec![Hand::Next]);
        s.take(9, ids(&["fill1", "fill2"]), vec![Hand::No; 2]);
        s.move_range(0, 1, 2);
        s.remove(1, 2);
        s.shuffle(true);
        s.moved_to(1);
        assert!(s.from_page(&album));
        assert_eq!(s.origin_gen(), gen);

        s.set_shuffled(ids(&["r1", "r2"]), vec![1, 0], None, Some(artist.origin()));
        assert!(s.from_page(&artist) && !s.from_page(&album));
        s.set(ids(&["radio:1"]), Some(0), false, None);
        assert_eq!(s.origin(), None);

        // Restore keeps origin and shuffle turn.
        let s = session(&["o0"], 0);
        let album = page(Album, "al");
        s.set(ids(&["s1", "s2", "s3", "s4", "s5"]), Some(0), true, Some(album.origin()));
        let gen = s.origin_gen();
        let order = s.playlist(|p| p.play_order().collect::<Vec<_>>());
        let i = order[2];
        let id = s.playlist(|p| p.ids()[i].clone());
        s.remove_at(i as u32, i as u32 + 1, NOW);
        assert_eq!(s.restore_at(&id, NOW), QueueChange { at: Some(i as u32), shuffled: true, follows: false });
        assert_eq!(s.playlist(|p| p.play_order().collect::<Vec<_>>()), order);
        assert!(s.from_page(&album));
        assert_eq!(s.origin_gen(), gen);
    }

    #[test]
    fn edits_and_restores() {
        let s = session(&["e1", "e2", "e3"], 0);
        assert_eq!(s.take(9, ids(&["n"]), vec![Hand::Next]), QueueChange { at: Some(1), shuffled: false, follows: false });
        assert_eq!(s.take(9, ids(&["i"]), vec![Hand::No]).at, Some(4), "clamped to the end");
        assert!(s.shuffle(true).shuffled);
        assert_eq!(s.playlist(|p| p.shuffle_order().unwrap()[..2].to_vec()), [0, 1], "current, then the one added by hand");
        let v = s.view(0);
        assert_eq!((v.index, v.queued.as_slice(), v.shuffle), (0, &[1u32][..], true));
        assert_eq!(v.songs[1].id, "n");

        // Removed song restores once.
        let s = session(&["u1", "u2", "u3", "u4"], 1);
        s.take(9, ids(&["mine"]), vec![Hand::Next]);
        assert_eq!(s.playlist(|p| p.ids().to_vec()), ids(&["u1", "u2", "mine", "u3", "u4"]));
        s.remove_at(2, 3, NOW);
        assert_eq!(s.restore_at(&ItemKey::own("other"), NOW).at, None);
        assert_eq!(s.restore_at(&ItemKey::own("mine"), NOW), QueueChange { at: Some(2), shuffled: false, follows: false });
        assert_eq!(s.playlist(|p| (p.ids().to_vec(), p.current(), p.hand(2))), (ids(&["u1", "u2", "mine", "u3", "u4"]), Some(1), Hand::Next));
        assert_eq!(s.restore_at(&ItemKey::own("mine"), NOW).at, None, "only once");

        // Only the last single removal.
        s.remove_at(0, 1, NOW);
        s.remove_at(1, 2, NOW);
        assert_eq!(s.restore_at(&ItemKey::own("u1"), NOW).at, None);
        assert_eq!(s.restore_at(&ItemKey::own("mine"), NOW).at, Some(1));
        s.remove_at(0, 2, NOW);
        assert_eq!(s.restore_at(&ItemKey::own("u2"), NOW).at, None, "a range is not undoable");

        // Removing the current song plays the next; restoring keeps that one current.
        s.set(ids(&["p1", "p2", "p3"]), Some(1), false, None);
        s.remove_at(1, 2, NOW);
        assert_eq!(s.playlist(|p| p.current_id().map(|k| k.id.clone())).as_deref(), Some("p3"));
        assert_eq!(s.restore_at(&ItemKey::own("p2"), NOW).at, Some(1));
        let v = s.view(0);
        assert_eq!((v.index, v.len), (2, 3));

        s.remove_at(0, 1, NOW);
        s.set(ids(&["n1", "p1"]), Some(0), false, None);
        assert_eq!(s.restore_at(&ItemKey::own("p1"), NOW).at, None, "a new queue forgets it");
    }

    #[test]
    fn next_follows_the_entry_shown_until_the_list_changes() {
        let s = session(&[], 0);
        s.set_shuffled(ids(&["a", "b", "a"]), vec![2, 0, 1], None, None);
        let rev = s.playlist(|p| p.list_rev());
        s.moved_to(0);
        assert_eq!(s.next_after(Some(2), rev), Some(0), "the two copies of a are distinct");
        s.repeat(nori_audio::playlist::REPEAT_ONE);
        assert_eq!(s.next_after(Some(1), rev), Some(2), "Next still skips on repeat one");
        s.set(ids(&["a", "b"]), Some(0), false, None);
        assert_eq!(s.next_after(Some(0), rev), None, "the old index belongs to a different list");
    }

    #[test]
    fn moving_a_shuffled_song_edits_only_play_order() {
        let s = session(&[], 0);
        s.set_shuffled(ids(&["a", "b", "a", "c", "d"]), vec![3, 2, 4, 0, 1], None, None);
        s.moved_to(2);
        let before = s.view(0);
        assert!(!s.move_range(1, 2, 4));
        let after = s.view(before.list_rev);
        assert_eq!(after.order, [3, 2, 1, 4, 0]);
        assert_eq!(after.index, 2);
        assert!(after.shuffle && after.rev != before.rev && after.list_rev == before.list_rev);
        assert_eq!(s.playlist(|p| p.next()), Some(1));
        s.move_range(1, 2, 0);
        assert_eq!(s.view(0).order, before.order);
        s.shuffle(false);
        assert_eq!(s.playlist(|p| p.ids().to_vec()), ids(&["a", "b", "a", "c", "d"]));
    }

    #[test]
    fn a_page_shuffle_turned_off_plays_the_page_in_order() {
        let s = session(&["o0"], 0);
        let names = |s: &Session| s.playlist(|p| p.play_order().map(|i| p.ids()[i].id.clone()).collect::<Vec<_>>());
        assert_eq!(s.set_shuffled(ids(&["p1", "p2", "p3", "p4"]), vec![2, 0, 3, 1], None, None).at, Some(2), "starts on the order's first");
        s.moved_to(0);
        s.shuffle(false);
        assert_eq!(s.playlist(|p| p.current_id().map(|k| k.id.clone())).as_deref(), Some("p1"), "the song playing goes on");
        assert_eq!(names(&s), ["p1", "p2", "p3", "p4"], "the page's order is back");
        s.shuffle(true);
        assert_eq!(names(&s)[0], "p1", "shuffled again around the song playing");
    }

    #[test]
    fn shuffle_shown_until_turned_off() {
        let s = session(&["s1", "s2"], 0);
        assert!(!s.shuffle_shown());
        s.show_shuffle(true);
        assert!(s.shuffle_shown());
        s.set_shuffled(ids(&["s1", "s2"]), vec![1, 0], None, None);
        assert!(s.shuffle_shown(), "a weighted shuffle stays lit");
        s.take(0, ids(&["s3"]), vec![Hand::Last]);
        assert!(s.shuffle_shown());
        s.show_shuffle(false);
        s.shuffle(false);
        assert!(!s.shuffle_shown());
    }

    /// A profile that doesn't tell its server what plays doesn't save its queue there either.
    #[test]
    fn a_profile_not_telling_its_server_saves_no_queue() {
        for off in [false, true] {
            let (_dir, s) = opened(|p| {
                p.servers = vec![nori_settings::settings::SavedServer { id: "p".into(), scrobble_off: off, ..Default::default() }];
                p.active_server_id = "p".into();
            });
            s.set(ids(&["t1"]), Some(0), false, None);
            assert_eq!(s.push_write(Some(&ItemKey::own("t1")), 0).is_some(), !off, "scrobble_off {off}");
        }
    }

    #[test]
    fn push_leaves_out_what_the_server_does_not_have() {
        let shared = nori_model::shared_song("https://music.example/share/x", "s1");
        let s = session(&["t1", "t2", "radio:9", &shared], 0);
        for (playing, saved) in [("t2", Some("t2")), ("radio:9", None), (shared.as_str(), None)] {
            match s.push_write(Some(&ItemKey::own(playing)), 7) {
                Some(nori_net::requests::Write::SaveQueue { ids: pushed, current, position_ms }) => {
                    assert_eq!((pushed, current.as_deref(), position_ms), (vec!["t1".to_string(), "t2".to_string()], saved, 7));
                }
                w => panic!("{w:?}"),
            }
        }
    }
}
