//! Queued songs by key (their source and id). The platform player holds only keys; everything needing
//! song data (planner window, ReplayGain, the queue view, the saved queue) reads it here.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use nori_model::{ItemKey, Keyed, PlayQueue, Song};
use nori_player::gain::{song_gain, stereo_loudness_of_mid, GainMode as PlayerGainMode, GainPrefs, GainTags as PlayerGainTags, SongLoudness};
use nori_player::transitions::{in_album_order, WindowSong};

use crate::Session;

/// Keep entries by position, including repeated songs. If the current one is gone, start the next
/// surviving one in play order. Remap the shuffle order and marks in their original buffers.
pub fn queue_of(mut q: PlayQueue, kept: Vec<bool>) -> PlayQueue {
    if kept.iter().all(|k| *k) {
        return q;
    }
    let mut next = 0;
    let places: Vec<_> = kept.iter().map(|&keep| {
        let place = keep.then_some(next);
        next += u32::from(keep);
        place
    }).collect();
    let moved = |i: u32| places.get(i as usize).copied().flatten();
    if moved(q.index).is_none() {
        q.position_ms = 0;
    }
    q.index = match &q.order {
        Some(order) => {
            let from = order.iter().position(|&i| i == q.index).unwrap_or(0);
            order[from..].iter().chain(&order[..from]).find_map(|&i| moved(i))
        }
        None => places.iter().skip(q.index as usize).flatten().copied().next(),
    }.unwrap_or(0);
    q.arranged = q.order.as_ref().zip(q.arranged).and_then(|(o, last)| settled_to(o, last, moved));
    for marks in q.order.iter_mut().chain([&mut q.queued, &mut q.auto]) {
        marks.retain_mut(|i| match moved(*i) {
            Some(at) => { *i = at; true }
            None => false,
        });
    }
    let mut kept = kept.into_iter();
    q.songs.retain(|_| kept.next().unwrap_or(false));
    q
}

/// Last surviving song in the settled part of a shuffled queue, at its new position.
pub fn settled_to(order: &[u32], last: u32, kept: impl Fn(u32) -> Option<u32>) -> Option<u32> {
    let last = order.iter().position(|&i| i == last)?;
    order[..=last].iter().rev().find_map(|&i| kept(i))
}

/// How long a song outside the queue is kept after it was last registered.
const KEEP_MS: i64 = 60_000;
/// The least time between two looks for songs to let go: each reads the whole queue.
const PRUNE_MS: i64 = 5_000;

/// Songs by key, each with when it was registered. A song is one shared record: whoever shows or saves the
/// queue holds these, not copies.
#[derive(Default)]
pub struct Store {
    pub songs: HashMap<ItemKey, (Arc<Song>, i64)>,
    pruned: i64,
}

impl Store {
    /// The song of `id`, if it is held.
    pub fn song(&self, id: &ItemKey) -> Option<&Arc<Song>> {
        self.songs.get(id).map(|(song, _)| song)
    }

    /// Changes the record of `id`, if it is held; those already holding it keep the one they have.
    pub fn change(&mut self, id: &ItemKey, change: impl FnOnce(&mut Song)) {
        if let Some((song, _)) = self.songs.get_mut(id) {
            change(Arc::make_mut(song));
        }
    }
}

pub use nori_model::{analysable, is_radio};

/// The planner's and seek bar's view of `id` (as `song` says, when known).
pub fn window_song_of(song: Option<&Song>, id: &ItemKey) -> WindowSong {
    match song {
        Some(song) => WindowSong {
            id: id.clone(),
            title: song.title.clone(),
            duration_ms: song.duration as i64 * 1000,
            album_id: song.album_id.clone().map(|album| ItemKey { source: song.source.clone(), id: album }),
            disc: song.disc_number as i32,
            track: song.track as i32,
            tag_bpm: song.bpm as f32,
            radio: is_radio(&id.id),
        },
        None => WindowSong { id: id.clone(), title: id.to_string(), radio: is_radio(&id.id), ..Default::default() },
    }
}

pub(crate) fn window_song(s: &Store, id: &ItemKey) -> WindowSong {
    window_song_of(s.song(id).map(|s| &**s), id)
}

/// Whether `song` has no volume of its own and is leveled by what is measured of it.
pub(crate) fn untagged(song: Option<&Song>) -> bool {
    song.and_then(|s| s.replay_gain.as_ref()).is_none_or(|g| g.track_gain.is_none() && g.album_gain.is_none() && g.fallback_gain.is_none())
}

/// The measured mid-signal loudness of `id`, if any: in its source's rows of `db`.
fn measured_lufs(db: &nori_db::Profile, id: &ItemKey, expected_ms: i64) -> Option<f32> {
    let db = db.rows(&id.source)?;
    let found = nori_automix::store::loudness(&db.lock(), &id.id, expected_ms).ok().flatten();
    found
}

/// Releases already in the queue, including the songs that can change ids after a download.
#[derive(Default)]
pub struct QueuedAlbums {
    pub ids: HashSet<ItemKey>,
    tracks: HashMap<String, Vec<Arc<Song>>>,
}

impl QueuedAlbums {
    /// An album name only narrows the search. Check the source, disc, track and credits as
    /// the album page does when a provider download changes both ids.
    pub fn overlaps(&self, songs: &[Song]) -> bool {
        // On a partially downloaded album, some rows can still carry the original album id.
        let same_album = |a: &Song, b: &Song| a.source == b.source && a.album_id == b.album_id && a.album == b.album;
        songs.chunk_by(same_album).any(|group| {
            let first = &group[0];
            first.album_id.as_ref().is_some_and(|id| self.ids.contains(&ItemKey { source: first.source.clone(), id: id.clone() }))
                || self.tracks.get(&first.album).is_some_and(|tracks| {
                    tracks.iter().any(|song| nori_library::pages::album_playing_row(songs, song, true).is_some())
                })
        })
    }
}

impl Session {
    /// Lends the store to `f`.
    pub fn store<R>(&self, f: impl FnOnce(&mut Store) -> R) -> R {
        f(&mut self.store.lock())
    }

    /// Move the songs into the store, retaining just their keys for the player.
    pub fn register_keys(&self, songs: Vec<Song>) -> Vec<ItemKey> {
        let ids = songs.iter().map(Keyed::key).collect();
        self.register(songs);
        ids
    }

    /// The queued songs' records changed here: readers holding them read them again.
    pub fn records_changed(&self) {
        self.queue.lock().list.records_changed();
    }

    /// The cover art id of queued song `id`, if known.
    pub fn cover_art(&self, id: &ItemKey) -> Option<String> {
        self.store(|s| s.song(id).and_then(|song| song.cover_art.clone()))
    }

    /// A registered song.
    pub fn song(&self, id: &ItemKey) -> Option<Song> {
        self.store(|s| s.song(id).map(|song| Song::clone(song)))
    }

    /// The songs for `ids` in order (unknown ones as id only), shared. Songs neither among them, in the queue
    /// nor put back by an undo are let go [`KEEP_MS`] after they were registered.
    pub fn shared(&self, ids: &[ItemKey]) -> Vec<Arc<Song>> {
        self.shared_at(ids, (self.clock)())
    }

    fn shared_at(&self, ids: &[ItemKey], now: i64) -> Vec<Arc<Song>> {
        // Songs come and go with the queue, so a store no longer than it holds nothing to let go.
        let len = self.playlist(|p| p.len());
        if self.store(|s| s.songs.len() > len && now - s.pruned >= PRUNE_MS) {
            self.prune(ids, now);
        }
        self.store(|s| ids.iter().map(|id| s.song(id).cloned().unwrap_or_else(|| Arc::new(Song::only_key(id.clone())))).collect())
    }

    fn prune(&self, asked: &[ItemKey], now: i64) {
        // The queue's ids are looked at in place (the playlist's lock, then the store's, as elsewhere).
        let q = self.queue.lock();
        let mut kept: HashSet<&ItemKey> = asked.iter().chain(q.list.ids()).collect();
        if q.undo_left_ms(now).is_some() {
            kept.extend(q.list.undoable());
        }
        self.store(|s| {
            s.pruned = now;
            s.songs.retain(|id, (_, at)| kept.contains(id) || now - *at < KEEP_MS);
        });
    }

    /// Each id with its length in ms (0 if unknown).
    pub fn durations(&self, ids: impl IntoIterator<Item = ItemKey>) -> Vec<(ItemKey, i64)> {
        self.store(|s| ids.into_iter().map(|id| {
            let ms = s.song(&id).map_or(0, |song| song.duration as i64 * 1000);
            (id, ms)
        }).collect())
    }

    pub(crate) fn copied_songs(&self, ids: &[ItemKey]) -> Vec<Song> {
        self.shared(ids).into_iter().map(Arc::unwrap_or_clone).collect()
    }

    /// The ReplayGain volume for `current` given its neighbours (album gain applies only inside an album
    /// in order). 1.0 for nothing, radio or bit-perfect output. Untagged songs fall back to AutoMix's
    /// measured loudness.
    pub fn queue_gain(&self, before: Option<ItemKey>, current: Option<ItemKey>, after: Option<ItemKey>, prefs: &GainPrefs, bit_perfect: bool, shuffling: bool) -> f32 {
        let Some(current) = current.filter(|id| !is_radio(&id.id)) else { return 1.0 };
        if bit_perfect || prefs.mode == PlayerGainMode::Off {
            return 1.0;
        }
        let (run, mut song, channels, duration_ms, untagged) = self.store(|s| {
            let known = s.song(&current);
            let run = prefs.mode == PlayerGainMode::Auto && !shuffling && known.is_some_and(|song| song.album_id.is_some()) && {
                let w = |id: &ItemKey| window_song(s, id);
                in_album_order(before.as_ref().map(w).as_ref(), &w(&current), after.as_ref().map(w).as_ref(), shuffling)
            };
            let rg = known.and_then(|song| song.replay_gain.as_ref());
            let tags = rg.map(|g| PlayerGainTags {
                track_gain: g.track_gain,
                album_gain: g.album_gain,
                track_peak: g.track_peak,
                album_peak: g.album_peak,
            });
            let song = SongLoudness { tags, fallback_db: rg.and_then(|g| g.fallback_gain), measured_lufs: None };
            (run, song, known.map_or(0, |s| s.channel_count), known.map_or(0, |s| s.duration as i64 * 1000), untagged(known.map(|song| &**song)))
        });
        if untagged {
            // Outside the store's lock: the database's is never taken inside it.
            song.measured_lufs = measured_lufs(&self.db, &current, duration_ms).map(|mid| stereo_loudness_of_mid(mid, channels));
        }
        self.decide_leveling(&current, song_gain(prefs, &song, run))
    }

    /// Song `id`'s measured integrated loudness (BS.1770, LUFS), once AutoMix measured it.
    pub fn loudness(&self, id: &ItemKey) -> Option<f32> {
        let (channels, duration_ms) = self.store(|s| s.song(id).map_or((2, 0), |song| (song.channel_count, song.duration as i64 * 1000)));
        measured_lufs(&self.db, id, duration_ms).filter(|l| *l > -70.0).map(|mid| stereo_loudness_of_mid(mid, channels))
    }

    /// Whether registered song `id` is marked explicit; false if unknown.
    pub fn explicit(&self, id: &ItemKey) -> bool {
        self.store(|s| s.song(id).is_some_and(|song| song.explicit_status == nori_model::ExplicitStatus::Explicit))
    }

    /// Album ids exclude known releases before fetching. Keep the tracks that could appear under
    /// another id too: a provider stream can become a library file while it is still queued.
    pub fn queued_albums(&self, ids: &[ItemKey], remote: bool) -> QueuedAlbums {
        self.store(|s| {
            let mut albums = QueuedAlbums::default();
            for song in ids.iter().filter_map(|id| s.song(id)) {
                if let Some(id) = song.album_id.as_ref().filter(|id| !id.is_empty()) {
                    albums.ids.insert(ItemKey { source: song.source.clone(), id: id.clone() });
                }
                if (remote || song.is_provider()) && !song.album.is_empty() {
                    albums.tracks.entry(song.album.clone()).or_default().push(song.clone());
                }
            }
            albums
        })
    }

    /// The ids that may be prefetched: no radio, no provider songs (fetching one makes the server
    /// download it).
    pub fn fetchable(&self, ids: Vec<ItemKey>) -> Vec<ItemKey> {
        self.store(|s| ids.into_iter().filter(|id| !is_radio(&id.id) && !nori_model::is_provider_id(&id.id) && !s.song(id).is_some_and(|song| song.is_provider())).collect())
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Session {
    /// Registers songs about to be queued.
    #[cfg_attr(feature = "ffi", uniffi::method(name = "queue_register"))]
    pub fn register(&self, songs: Vec<Song>) {
        let now = (self.clock)();
        self.store(|s| {
            for song in songs {
                s.songs.insert(song.key(), (Arc::new(song), now));
            }
        });
    }

    /// [`Session::shared`], copied.
    #[cfg_attr(feature = "ffi", uniffi::method(name = "queue_songs"))]
    pub fn songs(&self, ids: Vec<ItemKey>) -> Vec<Song> {
        self.copied_songs(&ids)
    }

    /// Whether registered song `id` is starred, as the server said when it was queued; false if unknown.
    pub fn queue_starred(&self, id: ItemKey) -> bool {
        self.store(|s| s.song(&id).is_some_and(|song| song.starred))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queued_songs_kept() {
        assert!(analysable("a1b2"));
        assert!(analysable("ext-deezer-1"), "measured as it plays or once downloaded");
        assert!(!analysable("radio:3"));

        // Songs lookup keeps queued songs.
        let s = Session::timed(Arc::default(), || 0);
        s.set(crate::playlist::tests::ids(&["keep1", "keep2", "keep3"]), Some(0), false, None);
        let song = |id: &str| Song { duration: 200, ..Song::only_id(id.to_string()) };
        s.register(vec![song("keep1"), song("keep2"), song("keep3"), song("taken"), song("asked"), song("gone")]);
        s.take(3, vec![ItemKey::own("taken")], vec![crate::playlist::Hand::No]);
        // Long after they were registered, the song just taken out is kept while its undo is offered.
        let later = 2 * KEEP_MS;
        s.remove_at(3, 4, later - 1_000);
        // Asking for a song outside the queue keeps it alongside the whole queue.
        assert_eq!(s.shared_at(&[ItemKey::own("asked")], later)[0].duration, 200);
        for id in ["keep1", "keep2", "keep3", "taken"] {
            assert_eq!(s.song(&ItemKey::own(id)).map(|s| s.duration), Some(200), "{id}");
        }
        assert!(s.song(&ItemKey::own("gone")).is_none());
        s.shared_at(&[ItemKey::own("keep1")], later + crate::undo::UNDO_MS);
        assert!(s.song(&ItemKey::own("asked")).is_none());
        assert!(s.song(&ItemKey::own("taken")).is_none(), "once its undo is over");
    }

}
