//! The undo of the user's last removal from the queue, a single song or a clear, for [`UNDO_MS`].

use nori_model::{ItemKey, Song};

use crate::playlist::{Queue, QueueChange};
use crate::Session;

/// How long songs taken out of the queue can be put back.
pub const UNDO_MS: i64 = 5_000;

/// The undo on offer: the songs it would put back, in the order taken out, and how much longer it can.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueUndo {
    pub ids: Vec<ItemKey>,
    pub left_ms: u32,
}

/// A song an undo put back, at its list index as it went back.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct PutBack {
    pub at: u32,
    pub song: Song,
}

impl Queue {
    pub(crate) fn undo_left_ms(&self, now: i64) -> Option<u32> {
        let left = UNDO_MS - (now - self.taken_at?);
        (left > 0).then_some(left as u32)
    }

    /// Puts back `id`, or everything the last removal took, while its undo is offered: the list indexes
    /// in the order they went back.
    fn put_back(&mut self, id: Option<&ItemKey>, now: i64) -> Vec<usize> {
        if self.undo_left_ms(now).is_none() {
            return Vec::new();
        }
        let back = match id {
            Some(id) => self.list.restore_taken(id).into_iter().collect(),
            None => self.list.restore_all_taken(),
        };
        if !back.is_empty() {
            self.flow.restored(&self.list);
        }
        back
    }
}

impl Session {
    /// The undo on offer: the last song taken out on its own, or what the last clear took, less than
    /// [`UNDO_MS`] ago.
    pub fn undoable(&self) -> Option<QueueUndo> {
        self.undoable_at((self.clock)())
    }

    fn undoable_at(&self, now: i64) -> Option<QueueUndo> {
        let q = self.queue.lock();
        let left_ms = q.undo_left_ms(now)?;
        let ids: Vec<ItemKey> = q.list.undoable().cloned().collect();
        (!ids.is_empty()).then_some(QueueUndo { ids, left_ms })
    }

    pub(crate) fn remove_at(&self, from: u32, to: u32, now: i64) -> QueueChange {
        let mut q = self.queue.lock();
        let q = &mut *q;
        q.flow.removing(&q.list, from as usize..to as usize);
        q.list.remove_undoably(from as usize, to as usize);
        if q.list.is_empty() {
            q.follows = None;
        }
        let taken = q.list.undoable().next().is_some();
        q.taken_at = taken.then_some(now);
        let at = q.list.current();
        q.change(at)
    }

    pub(crate) fn clear_upcoming_at(&self, now: i64) -> Vec<u32> {
        let mut q = self.queue.lock();
        // Clear includes the rest of the page still on its way.
        q.follows = None;
        let q = &mut *q;
        q.flow.clearing(&q.list);
        let gone = q.list.clear_upcoming();
        let taken = q.list.undoable().next().is_some();
        q.taken_at = taken.then_some(now);
        gone.into_iter().map(|i| i as u32).collect()
    }

    /// Undo one removal or the entire clear, returning the previous length for an engine that
    /// reads the queue directly. An empty queue needs its first song loaded.
    pub fn restore_in_place(&self, id: Option<&ItemKey>) -> Option<usize> {
        let mut q = self.queue.lock();
        let before = q.list.len();
        (!q.put_back(id, (self.clock)()).is_empty()).then_some(before)
    }

    pub(crate) fn restore_all_at(&self, now: i64) -> Vec<PutBack> {
        let mut q = self.queue.lock();
        let back = q.put_back(None, now);
        let ids = q.list.shared_ids().clone();
        drop(q);
        back.into_iter().map(|at| {
            let id = &ids[at];
            PutBack { at: at as u32, song: self.song(id).unwrap_or_else(|| Song::only_key(id.clone())) }
        }).collect()
    }

    pub(crate) fn restore_at(&self, id: &ItemKey, now: i64) -> QueueChange {
        let mut q = self.queue.lock();
        let at = q.put_back(Some(id), now).first().copied();
        q.change(at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::playlist::tests::{ids, session};

    #[test]
    fn a_song_taken_out_goes_back_only_within_the_window() {
        let s = session(&["a", "b", "c"], 0);
        s.remove_at(1, 2, 1_000);
        assert_eq!(s.undoable_at(1_000 + UNDO_MS - 1), Some(QueueUndo { ids: vec![ItemKey::own("b")], left_ms: 1 }));
        assert_eq!(s.undoable_at(1_000 + UNDO_MS), None);
        assert_eq!(s.restore_at(&ItemKey::own("b"), 1_000 + UNDO_MS).at, None, "too late");
        assert_eq!(s.playlist(|p| p.len()), 2);

        s.remove_at(0, 1, 9_000);
        assert_eq!(s.undoable_at(9_000).map(|u| u.left_ms), Some(UNDO_MS as u32));
        assert_eq!(s.restore_at(&ItemKey::own("a"), 9_000 + UNDO_MS - 1).at, Some(0));
        assert_eq!(s.undoable_at(9_001), None, "once");
    }

    #[test]
    fn a_range_offers_no_undo() {
        let s = session(&["a", "b", "c"], 0);
        s.remove_at(1, 3, 0);
        assert_eq!(s.undoable_at(0), None);
    }

    #[test]
    fn a_clear_goes_back_whole_only_within_the_window() {
        let s = session(&["a", "b", "c", "d"], 1);
        assert_eq!(s.clear_upcoming_at(1_000), [3, 2]);
        assert_eq!(s.playlist(|p| p.ids().to_vec()), ids(&["a", "b"]));
        assert_eq!(s.undoable_at(1_000).map(|u| u.ids), Some(ids(&["d", "c"])));
        assert!(s.restore_all_at(1_000 + UNDO_MS).is_empty(), "too late");
        assert_eq!(s.playlist(|p| p.len()), 2);

        let s = session(&["a", "b", "c", "d"], 1);
        s.clear_upcoming_at(9_000);
        let back = s.restore_all_at(9_000 + UNDO_MS - 1);
        assert_eq!(back.iter().map(|b| (b.at, b.song.id.as_str())).collect::<Vec<_>>(), [(2, "c"), (3, "d")]);
        assert_eq!(s.playlist(|p| (p.ids().to_vec(), p.current())), (ids(&["a", "b", "c", "d"]), Some(1)));
        assert!(s.restore_all_at(9_001).is_empty(), "once");
        assert_eq!(s.undoable_at(9_001), None);
    }

    #[test]
    fn a_single_removal_goes_back_as_a_whole_too() {
        let s = session(&["a", "b", "c"], 0);
        s.remove_at(2, 3, 0);
        assert_eq!(s.restore_all_at(1).iter().map(|b| b.at).collect::<Vec<_>>(), [2]);
        assert_eq!(s.playlist(|p| p.len()), 3);
    }
}
