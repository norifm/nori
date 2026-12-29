//! Core and client calls on the queue: saving it locally and pushing it to the server. The queue is nori-queue's.

use std::sync::Arc;

use crate::client::{Client, NetResult};
use crate::Core;

pub use nori_queue::playlist::*;

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Core {
    /// Replace the saved queue that crashed a restore. Keep skipping it if the write fails.
    pub fn set_aside_queue(&self) -> crate::Result<()> {
        self.save_queue(Default::default())?;
        crate::recovery::queue_set_aside();
        Ok(())
    }

    /// Saves the queue, its shuffle order, repeat mode, the songs' marks and origin page for the next start.
    pub fn playlist_save(&self, position_ms: u64) -> crate::Result<()> {
        self.queue_keep(self.queue_now(), position_ms)
    }

    /// The queue as it is now, in one look at the session and with no database: saved later on another
    /// thread ([`Core::queue_keep`]), it is this queue whatever the session holds by then.
    pub fn queue_now(&self) -> Arc<crate::queue::QueueTaken> {
        // Android takes this snapshot on the main thread. If a save holds the lock through its
        // transaction, capture the whole queue now and let the writer check its revision later.
        let stored = self.saved_queue.try_lock().and_then(|saved| saved.as_ref().map(|s| s.at));
        Arc::new(self.queue_taken(stored))
    }

    /// Saves `queue`, taken by [`Core::queue_now`], as this profile's queue for the next start, at
    /// `position_ms` in its song.
    pub fn queue_keep(&self, queue: Arc<crate::queue::QueueTaken>, position_ms: u64) -> crate::Result<()> {
        self.queue_save(&queue, position_ms)
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    /// Saves the queue as the server's play queue ([`nori_queue::Session::to_push`]), at `current` and `position_ms`.
    pub async fn playlist_push(&self, current: Option<crate::ItemKey>, position_ms: i64) -> NetResult<()> {
        let place = current.as_ref().and_then(crate::ItemKey::own_id).map(|song| crate::library::QueuePlace { song: song.to_string(), position_ms: position_ms.max(0) as u64 });
        match self.core.session.push_write(current.as_ref(), position_ms) {
            Some(w) => {
                self.write(w).await?;
                self.remember_queue_place(crate::library::QUEUE_PUSHED, place);
                self.queue_replaced()?;
                Ok(())
            }
            None => Ok(()),
        }
    }

    /// The rest of the songs of the page the queue was started from while they were still coming
    /// ([`nori_queue::Session::follows`]), joined to the queue once the page is whole, and the change for
    /// the player to make the same. A read of the page on its way is waited for, not asked again; one
    /// that ended before the whole came is asked again. None when the queue follows no page, another
    /// queue started meanwhile, or the page could not be read.
    pub async fn queue_follow(&self) -> Option<crate::follow::Followed> {
        let follow = self.core.session.follows()?;
        if let Some(list) = &follow.list {
            return self.follow_list(&follow, list);
        }
        use crate::cache_policy::{Page, Read};
        let id = follow.origin.id.clone();
        let artist = matches!(follow.origin.kind, crate::OriginKind::Artist | crate::OriginKind::ArtistTop);
        let read = if artist { Read::ArtistById { id } } else { Read::PlaylistById { id } };
        let whole = match follow.origin.source.as_deref() {
            None => self.read_whole(read).await,
            Some(member) => match self.core.source(member) {
                Some(c) => c.read_whole(read).await.map(|p| crate::sources::stamped(p, member)),
                None => Err(crate::providers::nowhere("such source")),
            },
        };
        match whole {
            // An artist's page lists each song once, and in a group beside the other members' songs: those
            // the queue was not given and lacks join it, wherever they stand.
            Ok(Page::ArtistPage { v }) => {
                let known: std::collections::HashSet<crate::ItemKey> = self.core.session.snapshot().1.into_iter().chain(follow.given.iter().cloned()).collect();
                let (had, rest) = v.songs.into_iter().partition(|s| known.contains(&crate::Keyed::key(s)));
                // Their lengths came with the rest.
                self.core.session.register(had);
                self.core.session.follow_joined(&follow, rest)
            }
            Ok(page) => self.core.session.follow_landed(&follow, page.songs()),
            Err(_) => {
                self.core.session.follow_dropped(&follow);
                None
            }
        }
    }
}

impl Client {
    /// A shuffled queue of the songs list's first rows takes songs drawn from all of the list
    /// ([`nori_queue::follow::SongList`]), so its shuffle isn't one of neighbors in the list's order.
    fn follow_list(&self, follow: &crate::follow::Follow, list: &crate::follow::SongList) -> Option<crate::follow::Followed> {
        let queued = self.core.session.snapshot().1.into_iter().collect();
        match self.core.songs_drawn((&list.sort, list.reversed), list.starred_only, &list.filter, &queued, crate::actions::SHUFFLE_LIST, crate::autofill::seed_now()) {
            Ok(songs) => self.core.session.follow_joined(follow, songs),
            Err(e) => {
                crate::alog::info(&format!("shuffle: the songs list could not be read: {e}"));
                self.core.session.follow_dropped(follow);
                None
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::ItemKey;

    /// A core over its own queue, playing `ids` from `start`.
    pub(crate) fn core(ids: &[&str], start: u32) -> Arc<crate::Core> {
        let core = crate::Core::new(String::new(), "t".into(), Arc::default()).unwrap();
        core.session.set(ids.iter().map(|s| s.to_string()).map(ItemKey::own).collect(), Some(start), false, None);
        core
    }

    #[test]
    fn saved_queue() {
        {
            use crate::{OriginKind, PageOrigin, Song};
            let core = core(&["sv0"], 0);
            let s = &core.session;
            let song = |id: &str| Song { id: id.into(), ..Default::default() };
            s.register(vec![song("sv1"), song("sv2"), song("sv3")]);
            let from = PageOrigin::new(OriginKind::Playlist, "pl-7");
            s.set(vec![ItemKey::own("sv1"), ItemKey::own("sv2")], Some(1), false, Some(from.clone()));
            // Edits and the offline bridge keep the origin.
            s.take(9, vec![ItemKey::own("sv3")], vec![Hand::Last]);
            s.edit_splice(|p| p.bridge(vec![ItemKey::own("sv3")]), vec![]);
            s.unbridge();
            assert_eq!(s.origin(), Some(from.clone()));
            core.playlist_save(1500).unwrap();

            let q = core.load_queue().unwrap();
            assert_eq!((q.songs.len(), q.index, q.origin.as_ref()), (3, 1, Some(&from)));
            s.set(q.songs.iter().map(|s| s.id.clone()).map(ItemKey::own).collect(), Some(q.index), false, q.origin);
            assert!(s.from_page(&nori_library::pages::PageQueue::new(from)));

            // No origin, a pre-origin save, or an unknown kind: songs still restore.
            s.set(vec![ItemKey::own("sv1")], Some(0), false, None);
            core.playlist_save(0).unwrap();
            assert_eq!(core.load_queue().unwrap().origin, None);
            for origin in ["", r#","origin":{"kind":"Nebula","id":"x"}"#] {
                let json = format!(r#"{{"songs":[{{"id":"sv1"}}],"index":0,"position":0{origin}}}"#);
                nori_db::kv_put(&core.db.lock(), "queue", &json).unwrap();
                let q = core.load_queue().unwrap();
                assert_eq!((q.songs.len(), q.origin), (1, None), "{origin}");
            }
        }

        // Save drops unsaveable songs.
        {
            let core = core(&["radio:1", "rk-unknown", "rk1", "rk2"], 2);
            core.session.register(vec![crate::Song { id: "rk1".into(), ..Default::default() }, crate::Song { id: "rk2".into(), ..Default::default() }]);
            core.playlist_save(0).unwrap();
            let q = core.load_queue().unwrap();
            assert_eq!((q.songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), q.index), (vec!["rk1", "rk2"], 0), "rk1 stays current");
        }
    }

    /// A queue taken in one look is saved as it was then, though the session moved on to another queue
    /// (another profile's taken up, or none) before the save ran.
    #[test]
    fn a_queue_taken_is_saved_as_it_was_taken() {
        let core = core(&["t1", "t2"], 1);
        core.session.register(["t1", "t2", "u1"].map(|id| crate::Song { id: id.into(), ..Default::default() }).to_vec());
        // A profile switch takes the queue on the main thread while an earlier save can still be writing.
        let taken = std::thread::scope(|scope| {
            let _writing = core.saved_queue.lock();
            let (send, receive) = std::sync::mpsc::channel();
            let core = &core;
            scope.spawn(move || { let _ = send.send(core.queue_now()); });
            receive.recv_timeout(nori_testdir::STUCK).expect("a snapshot need not wait for disk")
        });
        core.session.set(vec![ItemKey::own("u1")], Some(0), false, None);
        core.queue_keep(taken, 500).unwrap();
        let q = core.load_queue().unwrap();
        assert_eq!((q.songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), q.index, q.position_ms), (vec!["t1", "t2"], 1, 500));
        core.session.set(Vec::new(), None, false, None);
        let emptied = core.queue_now();
        core.session.set(vec![ItemKey::own("u1")], Some(0), false, None);
        core.queue_keep(emptied, 0).unwrap();
        assert!(core.load_queue().unwrap().songs.is_empty(), "the queue as taken, emptied");
    }

    #[test]
    fn a_saved_queue_skips_the_station_and_resets_the_position() {
        let ids = ["radio:1", "a", "b", "radio:2"];
        let core = core(&ids, 0);
        core.session.register(ids.map(|id| crate::Song { id: id.into(), ..Default::default() }).to_vec());
        let saved = |ms| {
            core.playlist_save(ms).unwrap();
            let q = core.load_queue().unwrap();
            assert_eq!(q.songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["a", "b"]);
            (q.index, q.position_ms, q.order)
        };
        assert_eq!(saved(45_000), (0, 0, None));
        // The next song in play order is b, past both stations.
        core.session.set_shuffled(ids.map(ItemKey::own).to_vec(), vec![0, 3, 2, 1], Some(0), None);
        assert_eq!(saved(60_000), (1, 0, Some(vec![1, 0])));
        // Later saves update only the place, including when moving back to the station.
        core.session.moved_to(2);
        assert_eq!(saved(2300), (1, 2300, Some(vec![1, 0])));
        core.session.moved_to(3);
        assert_eq!(saved(91_000), (1, 0, Some(vec![1, 0])));
    }

    #[test]
    fn shuffle_repeat_and_marks_are_saved_with_the_queue() {
        let core = core(&["radio:1", "o1", "o2", "o3", "o4"], 2);
        core.session.register(["o1", "o2", "o3", "o4"].map(|id| crate::Song { id: id.into(), ..Default::default() }).to_vec());
        core.session.shuffle(true);
        core.session.repeat(nori_player::playlist::REPEAT_ALL);
        core.playlist_save(0).unwrap();
        // The radio stream (list index 0) is not saved: the order skips it and counts from the songs kept.
        let kept: Vec<u32> = core.session.shuffle_order(|o| o.unwrap().iter().filter(|&&i| i != 0).map(|&i| i as u32 - 1).collect());
        let q = core.load_queue().unwrap();
        assert_eq!((q.order, q.repeat, q.index), (Some(kept), nori_player::playlist::REPEAT_ALL, 1));

        // The songs added by hand or by autofill keep their marks, counted among the songs kept.
        core.session.take(5, vec![ItemKey::own("o1")], vec![Hand::Last]);
        core.session.take(6, vec![ItemKey::own("o2")], vec![Hand::Auto]);
        core.playlist_save(0).unwrap();
        let q = core.load_queue().unwrap();
        assert_eq!((q.queued, q.auto), (vec![2], vec![5]));

        // Shuffle or repeat changed alone, the songs the same: saved too.
        core.session.shuffle(false);
        core.session.repeat(nori_player::playlist::REPEAT_OFF);
        core.playlist_save(0).unwrap();
        let q = core.load_queue().unwrap();
        assert_eq!((q.order, q.repeat), (None, nori_player::playlist::REPEAT_OFF));
    }

    #[test]
    fn a_queue_is_saved_only_with_songs() {
        let core = core(&["qs1"], 0);
        assert!(!core.queue_saved().unwrap(), "nothing saved yet");
        core.session.register(vec![crate::Song { id: "qs1".into(), ..Default::default() }]);
        core.playlist_save(0).unwrap();
        assert!(core.queue_saved().unwrap());
        core.session.set(vec![], None, false, None);
        core.playlist_save(0).unwrap();
        assert!(!core.queue_saved().unwrap(), "an emptied queue");
        nori_db::kv_put(&core.db.lock(), "queue", r#"{"songs":"qs1"}"#).unwrap();
        assert!(!core.queue_saved().unwrap(), "a save load_queue cannot read");
        nori_db::kv_put(&core.db.lock(), "queue", r#"{"songs":[{"id":""}]}"#).unwrap();
        assert!(!core.queue_saved().unwrap(), "an old inline queue without a song id");
    }

    #[test]
    fn songs_rewritten_only_when_the_queue_changes() {
        let core = core(&["radio:1", "w1", "w2", "w3"], 1);
        core.session.register(["w1", "w2", "w3"].map(|id| crate::Song { id: id.into(), ..Default::default() }).to_vec());
        let songs = || nori_db::kv_get(&core.db.lock(), "queue").unwrap();
        core.playlist_save(0).unwrap();
        let first = songs();
        core.session.moved_to(3);
        core.playlist_save(4200).unwrap();
        assert_eq!(songs(), first, "a song change keeps the stored songs");
        let q = core.load_queue().unwrap();
        assert_eq!((q.index, q.position_ms, q.songs.len()), (2, 4200, 3));

        core.session.set(vec![ItemKey::own("w2"), ItemKey::own("w1")], Some(0), false, None);
        core.playlist_save(10).unwrap();
        let q = core.load_queue().unwrap();
        assert_eq!((q.songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), q.index, q.position_ms), (vec!["w2", "w1"], 0, 10));
    }

    #[test]
    fn a_dropped_song_saves_the_next_entry_from_its_start() {
        let core = core(&[], 0);
        core.session.register(["a", "radio:1", "b"].map(|id| crate::Song { id: id.into(), ..Default::default() }).to_vec());
        let ids = ["a", "radio:1", "b", "a", "unknown"].map(ItemKey::own);
        core.session.set_shuffled(ids.into(), vec![2, 1, 3, 0, 4], Some(1), None);
        let save = |ms| {
            core.playlist_save(ms).unwrap();
            let q = core.load_queue().unwrap();
            assert_eq!(q.order, Some(vec![1, 2, 0]));
            (q.index, q.position_ms)
        };
        assert_eq!(save(90_000), (2, 0), "the second a follows the station");
        core.session.moved_to(0);
        assert_eq!(save(750), (0, 750), "the first a keeps its position");
        core.session.moved_to(4);
        assert_eq!(save(2_000), (1, 0), "the end wraps to b on a place-only save");
    }

    #[test]
    fn two_apps_over_one_database_never_pair_a_place_with_the_other_queue() {
        let dir = nori_testdir::TempDir::new("shared-queue");
        let path = dir.join("nori.db").to_string_lossy().to_string();
        let app = |ids: &[&str], start: u32| {
            let core = crate::Core::new(path.clone(), "t".into(), Arc::default()).unwrap();
            core.session.register(ids.iter().map(|id| crate::Song { id: id.to_string(), ..Default::default() }).collect());
            core.session.set(ids.iter().map(|s| s.to_string()).map(ItemKey::own).collect(), Some(start), false, None);
            core
        };
        let restored = || {
            let q = app(&[], 0).load_queue().unwrap();
            (q.songs.iter().map(|s| s.id.clone()).collect::<Vec<_>>(), q.index, q.position_ms)
        };
        let ids = |ids: &[&str]| ids.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let (a, b) = (app(&["a1", "a2", "a3"], 0), app(&["b1", "b2"], 0));
        a.playlist_save(0).unwrap();
        b.playlist_save(0).unwrap();
        a.session.moved_to(2);
        a.playlist_save(500).unwrap();
        assert_eq!(restored(), (ids(&["a1", "a2", "a3"]), 2, 500));
        b.session.moved_to(1);
        b.playlist_save(700).unwrap();
        assert_eq!(restored(), (ids(&["b1", "b2"]), 1, 700));
        // An edit of a queue another app's replaced meanwhile stores it whole, not the songs it brought alone.
        a.session.register(vec![crate::Song { id: "a4".into(), ..Default::default() }]);
        a.session.take(1, vec![ItemKey::own("a4")], vec![Hand::Next]);
        a.playlist_save(900).unwrap();
        assert_eq!(restored(), (ids(&["a1", "a2", "a3", "a4"]), 2, 900));
    }

    /// An edit writes the songs it brought: a record changed behind the queue's back stays as it was put.
    #[test]
    fn an_edit_writes_only_the_songs_it_brought() {
        let names = ["e0", "e1", "e2", "e3", "e4", "e5"];
        let core = core(&names, 0);
        core.session.register(names.iter().chain(&["new"]).map(|id| crate::Song { id: id.to_string(), title: "as queued".into(), ..Default::default() }).collect());
        core.playlist_save(0).unwrap();
        let shown = || core.read_queue().unwrap().songs.into_iter().map(|s| format!("{}{}", s.id, if s.title == "untouched" { "" } else { "*" })).collect::<Vec<_>>();
        let touch = || core.db.lock().execute("UPDATE queue_songs SET song=json_set(song, '$.title', 'untouched')", []).unwrap();
        assert_eq!(touch(), 6);
        core.session.take(1, vec![ItemKey::own("new")], vec![Hand::Next]);
        core.playlist_save(0).unwrap();
        assert_eq!(shown(), ["e0", "new*", "e1", "e2", "e3", "e4", "e5"], "one put in");
        assert_eq!(touch(), 7);
        core.session.remove(3, 4);
        core.playlist_save(0).unwrap();
        assert_eq!((shown(), touch()), (["e0", "new", "e1", "e3", "e4", "e5"].map(String::from).to_vec(), 6), "one taken out, its record too");
        core.session.move_range(1, 3, 6);
        core.playlist_save(0).unwrap();
        assert_eq!(shown(), ["e0", "e3", "e4", "e5", "new", "e1"], "two moved");
        // A record read anew without a change is the same song's; a changed one is written.
        core.session.register(["e3", "e4"].map(|id| crate::Song { id: id.into(), title: if id == "e3" { "as queued" } else { "renamed" }.into(), ..Default::default() }).to_vec());
        core.session.records_changed();
        core.session.remove(5, 6);
        core.playlist_save(0).unwrap();
        assert_eq!(shown(), ["e0", "e3", "e4*", "e5", "new"]);

        core.session.take(5, vec![ItemKey::own("e3"), ItemKey::own("e3")], vec![Hand::No; 2]);
        core.playlist_save(0).unwrap();
        assert_eq!(touch(), 7);
        core.session.move_range(0, 1, 6);
        core.playlist_save(0).unwrap();
        assert_eq!(shown(), ["e3", "e4", "e5", "new", "e3", "e3", "e0"], "a move reuses every copy");
    }

    /// So does the first save after a start, the queue put back or edited since.
    #[test]
    fn a_queue_put_back_is_not_written_anew() {
        let dir = nori_testdir::TempDir::new("queue-put-back");
        let path = dir.join("nori.db").to_string_lossy().to_string();
        let start = || crate::Core::new(path.clone(), "t".into(), Arc::default()).unwrap();
        let touch = |core: &crate::Core, mark: &str| core.db.lock().execute("UPDATE queue_songs SET song=json_set(song, '$.path', ?1)", [mark]).unwrap();
        let written = |core: &crate::Core, mark: &str| core.read_queue().unwrap().songs.into_iter().filter(|s| s.path.as_deref() != Some(mark)).map(|s| s.id).collect::<Vec<_>>();
        let first = start();
        let names = ["p0", "p1", "p2"].map(ItemKey::own);
        first.session.register(names.iter().map(|k| crate::Song { id: k.id.clone(), title: "saved".into(), ..Default::default() }).collect());
        first.session.set(names.to_vec(), Some(1), false, None);
        first.playlist_save(0).unwrap();
        for more in 0..2 {
            let (mark, late) = (format!("start {more}"), format!("late{more}"));
            let core = start();
            let q = core.load_queue().unwrap();
            assert_eq!(touch(&core, &mark), 3 + more);
            core.session.set(q.songs.iter().map(crate::Keyed::key).collect(), Some(q.index), false, None);
            core.playlist_save(10).unwrap();
            assert_eq!(written(&core, &mark), Vec::<String>::new(), "put back as it was");
            core.session.register(vec![crate::Song { id: late.clone(), ..Default::default() }]);
            core.session.take(0, vec![ItemKey::own(&late)], vec![Hand::Next]);
            core.playlist_save(20).unwrap();
            assert_eq!(written(&core, &mark), [late]);
        }
    }

    /// Whatever the edits, what is stored over what was is the queue, and no record is left behind.
    #[test]
    fn a_queue_edited_and_saved_again_and_again_reads_back_as_it_is() {
        let ids: Vec<String> = (0..40).map(|i| format!("r{i}")).collect();
        let core = core(&ids.iter().map(String::as_str).collect::<Vec<_>>(), 0);
        core.session.register(ids.iter().map(|id| crate::Song { id: id.clone(), ..Default::default() }).collect());
        let mut seed = 0x9e37_79b9u32;
        let mut random = |below: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed % below.max(1)
        };
        for step in 0..400 {
            let len = core.session.playlist(|p| p.len()) as u32;
            let (at, many) = (random(len), 1 + random(4));
            let mut song = || ItemKey::own(&ids[random(40) as usize]);
            let (songs, few): (Vec<_>, Vec<_>) = ((0..step % 30).map(|_| song()).collect(), (0..many).map(|_| song()).collect());
            match random(6) {
                0 | 1 => drop(core.session.take(at, few, vec![Hand::Next; many as usize])),
                2 => drop(core.session.remove(at, (at + many).min(len))),
                3 => _ = core.session.move_range(at, (at + many).min(len), random(len)),
                4 => drop(core.session.shuffle(random(2) == 0)),
                _ => drop(core.session.set(songs, Some(0), false, None)),
            }
            core.playlist_save(step).unwrap();
            let (songs, order, index) = core.session.playlist(|p| (p.ids().to_vec(), p.shuffle_order().map(|o| o.iter().map(|&i| i as u32).collect::<Vec<_>>()), p.current().unwrap_or(0) as u32));
            let q = core.load_queue().unwrap();
            assert_eq!((q.songs.iter().map(crate::Keyed::key).collect::<Vec<_>>(), q.order, q.index, q.position_ms), (songs, order, index, step), "step {step}");
            let kept: u32 = core.db.lock().query_row("SELECT count(*) FROM queue_songs", [], |r| r.get(0)).unwrap();
            assert_eq!(kept as usize, q.songs.len(), "step {step}");
        }
    }

    /// The queue a nori from before `queue_songs` saved, its songs in the list itself, is read, and stored
    /// as this one does with the next save.
    #[test]
    fn a_queue_saved_with_its_songs_in_it_is_read() {
        let core = core(&["o1", "o2"], 1);
        nori_db::kv_put(&core.db.lock(), "queue", r#"{"songs":[{"id":"o1"},{"id":"o2"}],"index":0,"position":7,"queued":[1],"stamp":"x"}"#).unwrap();
        nori_db::kv_put(&core.db.lock(), "queue_place", r#"{"index":1,"position":90,"stamp":"x"}"#).unwrap();
        assert!(core.queue_saved().unwrap());
        let read = || core.load_queue().map(|q| (q.songs.into_iter().map(|s| s.id).collect::<Vec<_>>(), q.index, q.position_ms, q.queued)).unwrap();
        assert_eq!(read(), (vec!["o1".to_string(), "o2".into()], 1, 90, vec![1]));
        core.playlist_save(95).unwrap();
        assert_eq!(read(), (vec!["o1".to_string(), "o2".into()], 1, 95, vec![]));
        assert!(!nori_db::kv_get(&core.db.lock(), "queue").unwrap().unwrap().contains("o1"), "no song is in the list");
    }

    #[test]
    fn a_damaged_place_can_be_saved_again() {
        let core = core(&["p"], 0);
        core.session.register(vec![crate::Song::only_id("p".into())]);
        core.playlist_save(10).unwrap();
        nori_db::kv_put(&core.db.lock(), "queue_place", "{").unwrap();
        assert_eq!(core.load_queue().unwrap().position_ms, 10);
        core.playlist_save(40).unwrap();
        assert_eq!(core.load_queue().unwrap().position_ms, 40);
    }

    /// Songs whose records are lost or no longer parse are left out and the others keep their places; a
    /// list naming far more songs than there are is no queue. The next save stores the queue whole again.
    #[test]
    fn a_damaged_queue_keeps_the_songs_that_read() {
        let core = core(&["d0", "d1", "d2", "d3", "d4"], 3);
        core.session.register(["d0", "d1", "d2", "d3", "d4"].map(|id| crate::Song { id: id.into(), ..Default::default() }).to_vec());
        core.playlist_save(50).unwrap();
        let read = || core.load_queue().map(|q| (q.songs.into_iter().map(|s| s.id).collect::<Vec<_>>(), q.index)).unwrap();
        let sql = |sql: &str| core.db.lock().execute(sql, []).unwrap();
        sql("DELETE FROM queue_songs WHERE id=0");
        sql("UPDATE queue_songs SET song='{\"id\":' WHERE id=2");
        assert!(core.queue_saved().unwrap(), "a later song can still resume");
        assert_eq!(read(), (vec!["d1".to_string(), "d3".into(), "d4".into()], 1), "d3 stays the song playing");
        sql("DELETE FROM queue_songs WHERE id=4");
        assert_eq!(read(), (vec!["d1".to_string(), "d3".into()], 1), "a missing last row keeps the earlier songs");
        sql("UPDATE queue_songs SET id=id+10 WHERE id IN (1, 3)");
        assert!(!core.queue_saved().unwrap(), "the only readable songs are outside the saved runs");
        assert_eq!(read(), (vec![], 0));
        sql("UPDATE queue_songs SET id=id-10 WHERE id IN (11, 13)");
        assert!(core.queue_saved().unwrap());
        sql("UPDATE kv SET value=json_set(value, '$.rows', json('[[0,4000000000]]')) WHERE key='queue'");
        assert!(!core.queue_saved().unwrap(), "a rejected run cannot resume even with a readable song");
        assert_eq!(read(), (vec![], 0));
        sql("UPDATE kv SET value=json_set(value, '$.rows', json('[[0,10000]]')) WHERE key='queue'");
        sql("UPDATE queue_songs SET id=10000 WHERE id=3");
        assert_eq!(read(), (vec![], 0), "a high row id does not justify expanding a damaged run");
        // The library cleared for another account: what was stored is gone, so nothing is stored over it.
        nori_db::clear_library(&core.db.lock()).unwrap();
        assert!(!core.queue_saved().unwrap());
        core.session.remove(4, 5);
        core.playlist_save(60).unwrap();
        assert_eq!(read(), (["d0", "d1", "d2", "d3"].map(String::from).to_vec(), 3));
    }
}
