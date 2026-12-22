//! Saving the queue in the core's database. The song store is nori-queue's.

use crate::Core;

pub use nori_queue::queue::*;
pub use nori_queue::Session;
use nori_player::playlist::Playlist;
use nori_queue::playlist::Hand;

impl Core {
    /// The queue as it is now. Its songs are copied only when it is not the one `stored`: a song ending, a
    /// pause or a seek then saves the place alone, however long the queue.
    pub(crate) fn queue_taken(&self, stored: Option<QueueAt>) -> QueueTaken {
        self.session.playing_from(|p, origin| {
            let (at, index) = (QueueAt::of(p), p.current().unwrap_or(0) as u32);
            let whole = (stored != Some(at)).then(|| QueueWhole {
                songs: self.session.store(|s| p.ids().iter().map(|id| s.song(id).filter(|_| !is_radio(&id.id)).cloned()).collect()),
                order: p.shuffle_order().map(|o| o.iter().map(|&i| i as u32).collect()),
                hands: (0..p.len()).map(|i| p.hand(i)).collect(),
                origin: origin.cloned(),
            });
            QueueTaken { at, index, whole }
        })
    }

    /// Saves the known songs of `queue` (radio streams dropped), its current index, its shuffle order and
    /// the songs' marks remapped to the kept songs. The songs are written only when it changed since the
    /// last save, or another app over the database saved its own; otherwise only the place.
    pub(crate) fn queue_save(&self, queue: &QueueTaken, position_ms: u64) -> crate::Result<()> {
        let mut saved = self.saved_queue.lock();
        if let Some(s) = saved.as_ref().filter(|s| s.at == queue.at) {
            if self.save_place(s.place(queue.index), position_ms, &s.stamp)? {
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
        let marked = |by: fn(Hand) -> bool| whole.hands.iter().zip(0..).filter(|(&h, _)| by(h)).filter_map(|(_, i)| s.kept_at(i)).collect();
        s.stamp = self.write_queue(StoredQueueRef {
            songs: whole.songs.iter().flatten().map(|s| &**s).collect(),
            index: s.place(queue.index),
            position: position_ms,
            origin: whole.origin.as_ref(),
            order: whole.order.as_ref().map(|o| o.iter().filter_map(|&i| s.kept_at(i)).collect()),
            repeat: queue.at.repeat,
            queued: marked(Hand::by_user),
            auto: marked(|h| h == Hand::Auto),
            stamp: String::new(),
        })?;
        *saved = Some(s);
        Ok(())
    }
}

/// Which queue of the session's, by what a save holds of it: every change of the songs, their order,
/// marks or origin is a new revision.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct QueueAt {
    rev: u64,
    repeat: u8,
}

impl QueueAt {
    fn of(p: &Playlist) -> QueueAt {
        QueueAt { rev: p.rev(), repeat: p.repeat() }
    }
}

/// The queue as it was at one moment ([`Core::queue_now`]), to be saved: which one it is, its current
/// index, and what it holds unless that was stored already.
#[cfg_attr(feature = "ffi", derive(uniffi::Object))]
pub struct QueueTaken {
    at: QueueAt,
    index: u32,
    whole: Option<QueueWhole>,
}

/// What a queue holds: each id's song as the session knew it (None for a radio stream or an unknown song,
/// not saved), its play order under shuffle, each song's mark and the page it came from.
struct QueueWhole {
    songs: Vec<Option<std::sync::Arc<crate::Song>>>,
    order: Option<Vec<u32>>,
    hands: Vec<Hand>,
    origin: Option<crate::PageOrigin>,
}

/// The queue as it is written to the database ([`crate::StoredQueue`] reads it).
#[derive(serde::Serialize)]
pub(crate) struct StoredQueueRef<'a> {
    pub(crate) songs: Vec<&'a crate::Song>,
    pub(crate) index: u32,
    pub(crate) position: u64,
    pub(crate) origin: Option<&'a crate::PageOrigin>,
    pub(crate) order: Option<Vec<u32>>,
    pub(crate) repeat: u8,
    pub(crate) queued: Vec<u32>,
    pub(crate) auto: Vec<u32>,
    pub(crate) stamp: String,
}

/// The queue whose songs are stored, and which of its songs were not.
pub(crate) struct SavedQueue {
    pub(crate) at: QueueAt,
    /// The list indexes of the songs left out, in order.
    dropped: Vec<u32>,
    len: u32,
    /// The stamp written with them.
    stamp: String,
}

impl SavedQueue {
    fn of(at: QueueAt, whole: &QueueWhole) -> SavedQueue {
        let dropped = whole.songs.iter().zip(0..).filter(|(s, _)| s.is_none()).map(|(_, i)| i).collect();
        SavedQueue { at, dropped, len: whole.songs.len() as u32, stamp: String::new() }
    }

    /// `index` among the kept songs.
    fn place(&self, index: u32) -> u32 {
        let before = index - self.dropped.partition_point(|&d| d < index) as u32;
        before.min((self.len - self.dropped.len() as u32).saturating_sub(1))
    }

    /// List index `i`'s place among the kept songs; None for one dropped.
    fn kept_at(&self, i: u32) -> Option<u32> {
        self.dropped.binary_search(&i).err().map(|before| i - before as u32)
    }
}
