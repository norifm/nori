//! A queue started from a page whose songs are still coming (a provider's long playlist, a page of it per
//! request). The songs shown so far play at once; the rest join the queue once the page is whole
//! (`Client::queue_follow` reads it). A page's read marks here how far it has shown the page
//! ([`Session::page_listed`]).
//!
//! The songs list is read a page at a time as it is scrolled, so a queue started from it holds only the
//! rows read so far, neighbors in the list's order. Played in order that is enough; shuffled, the queue
//! follows the list ([`SongList`]) and songs from all of it join.

use std::collections::{HashMap, HashSet};

use nori_library::browse::LibraryFilter;
use nori_model::{ItemKey, Keyed, OriginKind, PageOrigin, Song};

use crate::playlist::QueueEdit;
use crate::Session;

/// How far a read has shown a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Listed {
    /// Its first songs; more are on their way.
    Partly,
    /// All of its songs, this many.
    Whole(usize),
}

/// A songs list as it was asked for, from its first page on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SongList {
    /// Its first page's first song and last, with that one's place: they tell a queue of its rows from
    /// any other.
    pub first: ItemKey,
    pub last: (usize, ItemKey),
    /// The list's order, by name (`song_sorts`), and whether it is turned around.
    pub sort: String,
    pub reversed: bool,
    pub starred_only: bool,
    pub filter: LibraryFilter,
}

/// Songs lists remembered: a screen or two of them, each perhaps listed again since.
const LISTS: usize = 8;

/// The page a queue was started from while its songs were still coming: the queue was `given` the
/// first of them and waits for the rest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Follow {
    pub origin: PageOrigin,
    pub given: Vec<ItemKey>,
    /// The queue it belongs to (its `origin_gen`): a queue started since follows nothing of it.
    pub(crate) queue: u32,
    /// The songs list it was started from, when it is one: songs from all of it join the shuffled queue.
    pub list: Option<SongList>,
}

/// The pages shown before all their songs came, and how far.
#[derive(Default)]
pub(crate) struct Pages {
    listed: HashMap<PageOrigin, Listed>,
    /// The songs lists shown lately, the latest last.
    lists: Vec<SongList>,
}

impl Pages {
    /// What a queue of `given` songs, numbered `queue`, follows of page `origin`: the page as shown lists
    /// only its first songs, or fewer than came since (Play pressed as the rest arrived).
    pub(crate) fn follow(&self, origin: Option<&PageOrigin>, given: &[ItemKey], queue: u32) -> Option<Follow> {
        let origin = origin?;
        let more = match self.listed.get(origin)? {
            Listed::Partly => true,
            Listed::Whole(n) => given.len() < *n,
        };
        more.then(|| Follow { origin: origin.clone(), given: given.to_vec(), queue, list: None })
    }

    /// The songs list a queue of `ids`, from page `origin`, holds the first rows of.
    pub(crate) fn list(&self, origin: Option<&PageOrigin>, ids: &[ItemKey]) -> Option<SongList> {
        origin.filter(|o| o.kind == OriginKind::Songs)?;
        self.lists.iter().rev().find(|l| ids.first() == Some(&l.first) && ids.get(l.last.0) == Some(&l.last.1)).cloned()
    }
}

/// The rest of a page's songs joining the queue ([`Session::follow_landed`]).
#[derive(Debug, Clone)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct Followed {
    /// For the player to make the same change.
    pub edit: QueueEdit,
    /// The queue's last entry in play order before they joined: a player stopped at its end plays on.
    pub after: Option<u64>,
}

impl Session {
    /// A read showed page `origin` as far as `listed`.
    pub fn page_listed(&self, origin: PageOrigin, listed: Listed) {
        self.queue.lock().pages.listed.insert(origin, listed);
    }

    /// The songs list `list` was shown, from its start.
    pub fn songs_listed(&self, list: SongList) {
        let lists = &mut self.queue.lock().pages.lists;
        lists.retain(|l| *l != list);
        if lists.len() == LISTS {
            lists.remove(0);
        }
        lists.push(list);
    }

    /// The page the queue waits on for the rest of its songs.
    pub fn follows(&self) -> Option<Follow> {
        self.queue.lock().follows.clone()
    }

    /// `follow`'s page came whole, with `songs`: those after the ones the queue was given join its end (in
    /// order, or shuffled in among the songs not played yet), unless another queue started meanwhile. None
    /// when nothing joined.
    pub fn follow_landed(&self, follow: &Follow, songs: Vec<Song>) -> Option<Followed> {
        self.follow_joined(follow, songs.into_iter().skip(follow.given.len()).collect())
    }

    /// An artist's songs can appear among other sources' songs. Skip both the original rows
    /// (even if removed) and songs added by hand while the page was loading.
    pub fn follow_artist(&self, follow: &Follow, songs: Vec<Song>) -> Option<Followed> {
        self.follow_with(follow, |queued| {
            let known: HashSet<_> = queued.iter().chain(&follow.given).collect();
            let (had, rest) = songs.into_iter().partition(|s| known.contains(&s.key()));
            // The final page also supplies lengths for songs already shown.
            self.register(had);
            rest
        })
    }

    /// [`Session::follow_landed`] with only the songs to join, `rest`.
    pub fn follow_joined(&self, follow: &Follow, rest: Vec<Song>) -> Option<Followed> {
        self.follow_with(follow, |_| rest)
    }

    /// Check the queue before changing even the records of songs it already holds.
    fn follow_with(&self, follow: &Follow, joining: impl FnOnce(&[ItemKey]) -> Vec<Song>) -> Option<Followed> {
        let mut q = self.queue.lock();
        if q.follows.as_ref() != Some(follow) {
            return None;
        }
        q.follows = None;
        let rest = joining(q.list.ids());
        if rest.is_empty() {
            return None;
        }
        self.register(rest.clone());
        let after = q.list.play_order().next_back().map(|at| q.list.seqs()[at]);
        let at = q.list.extend(rest.iter().map(Keyed::key).collect(), crate::playlist::seed());
        let shuffled = q.list.shuffle_order().is_some();
        Some(Followed { edit: QueueEdit { remove: Vec::new(), at: at as u32, songs: rest, seek: None, shuffled }, after })
    }

    /// `follow`'s page could not be read whole: the queue keeps the songs it has.
    pub fn follow_dropped(&self, follow: &Follow) {
        let mut q = self.queue.lock();
        if q.follows.as_ref() == Some(follow) {
            q.follows = None;
        }
    }
}

impl crate::playlist::Queue {
    /// The songs list the queue is to follow once shuffled, or follows and has no songs of yet: saved with it.
    pub(crate) fn to_follow(&self) -> Option<&SongList> {
        self.from_list.as_ref().or_else(|| self.follows.as_ref()?.list.as_ref())
    }

    /// A shuffled queue of a songs list's first rows follows the list, once: its shuffle is to reach all of it.
    pub(crate) fn follow_list(&mut self) {
        if self.follows.is_some() || self.list.shuffle_order().is_none() {
            return;
        }
        if let (Some(list), Some(origin)) = (self.from_list.take(), self.origin.clone()) {
            self.follows = Some(Follow { origin, given: Vec::new(), queue: self.origin_gen, list: Some(list) });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nori_model::OriginKind;

    fn songs(ids: &[&str]) -> Vec<Song> {
        ids.iter().map(|id| Song::only_id(id.to_string())).collect()
    }

    fn ids(v: &[&str]) -> Vec<nori_model::ItemKey> {
        v.iter().map(|s| nori_model::ItemKey::own(*s)).collect()
    }

    fn list(s: &Session) -> Vec<String> {
        s.playlist(|p| p.ids().iter().map(|k| k.id.clone()).collect())
    }

    fn page() -> PageOrigin {
        PageOrigin::new(OriginKind::Playlist, "long")
    }

    #[test]
    fn a_queue_from_a_page_still_coming_takes_the_rest_when_it_is_whole() {
        let s = Session::default();
        s.page_listed(page(), Listed::Partly);
        let change = s.set(ids(&["a", "b"]), Some(1), false, Some(page()));
        assert!(change.follows);
        let follow = s.follows().unwrap();
        assert!(!s.autofill_start(), "the rest of the page comes before any refill");

        let landed = s.follow_landed(&follow, songs(&["a", "b", "c", "d"])).unwrap();
        assert_eq!(list(&s), ["a", "b", "c", "d"]);
        assert_eq!((landed.edit.at, landed.edit.songs.len(), landed.edit.shuffled), (2, 2, false));
        assert_eq!(landed.after, Some(s.playlist(|p| p.seqs()[1])), "the end it had");
        assert_eq!(s.playlist(|p| p.next()), Some(2), "they play next, in order");
        assert!(s.follows().is_none());
        assert!(s.follow_landed(&follow, songs(&["a", "b", "c", "d", "e"])).is_none(), "once");
    }

    #[test]
    fn only_a_page_shown_in_part_is_followed() {
        let s = Session::default();
        assert!(!s.set(ids(&["a"]), Some(0), false, Some(page())).follows, "never shown in part");
        s.page_listed(page(), Listed::Whole(3));
        assert!(!s.set(ids(&["a", "b", "c"]), Some(0), false, Some(page())).follows, "shown whole");
        assert!(s.set(ids(&["a"]), Some(0), false, Some(page())).follows, "played from the part shown as the rest came");
        assert!(!s.set(ids(&["a"]), Some(0), false, Some(PageOrigin::new(OriginKind::Playlist, "other"))).follows);
        assert!(!s.set(ids(&["a"]), Some(0), false, None).follows);
    }

    #[test]
    fn a_queue_started_since_takes_nothing() {
        let s = Session::default();
        s.page_listed(page(), Listed::Partly);
        s.set(ids(&["a"]), Some(0), false, Some(page()));
        let follow = s.follows().unwrap();
        s.set(ids(&["a"]), Some(0), false, Some(page()));
        assert!(s.follow_landed(&follow, songs(&["a", "b"])).is_none(), "the same page, started again");
        assert_eq!(list(&s), ["a"]);
        s.follow_dropped(&s.follows().unwrap());
        assert!(s.follows().is_none(), "a page that could not be read whole: the queue keeps what it has");
    }

    #[test]
    fn a_cleared_queue_does_not_take_a_late_page() {
        let s = Session::default();
        s.page_listed(page(), Listed::Partly);
        let start = || {
            s.set(ids(&["a", "b"]), Some(0), false, Some(page()));
            s.follows().unwrap()
        };
        let cleared = start();
        assert_eq!(s.clear_upcoming(), [1]);
        assert!(s.follow_joined(&cleared, songs(&["c"])).is_none());
        assert_eq!(list(&s), ["a"]);

        let removed = start();
        assert!(s.remove(1, 2).follows, "removing one song leaves the rest on their way");
        assert!(!s.remove(0, 1).follows);
        assert!(s.follow_joined(&removed, songs(&["c"])).is_none());
        assert!(list(&s).is_empty());
    }

    #[test]
    fn shuffled_the_rest_joins_the_songs_not_played_yet() {
        let s = Session::default();
        s.page_listed(page(), Listed::Partly);
        s.set(ids(&["a", "b", "c"]), None, true, Some(page()));
        let playing = s.playlist(|p| p.current()).unwrap();
        let follow = s.follows().unwrap();
        let landed = s.follow_landed(&follow, songs(&["a", "b", "c", "d", "e"])).unwrap();
        assert_eq!(list(&s), ["a", "b", "c", "d", "e"]);
        assert!(landed.edit.shuffled);
        let order: Vec<usize> = s.playlist(|p| p.play_order().collect());
        assert_eq!(order[0], playing);
        let mut sorted = order.clone();
        sorted.sort();
        assert_eq!(sorted, [0, 1, 2, 3, 4]);
    }

    fn listed(s: &Session, first: &str, last: (usize, &str)) -> SongList {
        let list = SongList { first: ItemKey::own(first), last: (last.0, ItemKey::own(last.1)), sort: "ARTIST".into(), reversed: false, starred_only: false, filter: LibraryFilter::default() };
        s.songs_listed(list.clone());
        list
    }

    /// The songs list's first rows, shuffled as they start or later, wait for songs of the whole list.
    #[test]
    fn a_shuffled_queue_of_the_songs_list_follows_the_list() {
        let songs_page = || Some(PageOrigin::new(OriginKind::Songs, ""));
        let s = Session::default();
        let list_shown = listed(&s, "a", (1, "b"));
        assert!(s.set(ids(&["a", "b", "c"]), Some(1), true, songs_page()).follows, "shuffle was on");
        assert_eq!(s.follows().unwrap().list, Some(list_shown.clone()));

        assert!(!s.set(ids(&["a", "b", "c"]), Some(1), false, songs_page()).follows, "in order, its rows are enough");
        assert!(s.shuffle(true).follows, "shuffled later");
        let follow = s.follows().unwrap();
        s.follow_joined(&follow, songs(&["y", "z"])).unwrap();
        assert_eq!(list(&s), ["a", "b", "c", "y", "z"]);
        assert_eq!(s.playlist(|p| p.current()), Some(1), "the song playing stays");
        s.shuffle(false);
        assert!(!s.shuffle(true).follows, "once");

        assert!(!s.set(ids(&["b", "c"]), Some(0), true, songs_page()).follows, "rows of no list shown");
        assert!(!s.set(ids(&["a", "c"]), Some(0), true, songs_page()).follows, "another list of songs, a decade's, starting alike");
        assert!(!s.set(ids(&["a", "b"]), Some(0), true, Some(page())).follows, "another page's queue");
    }
}
