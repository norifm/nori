//! nori's own playlists, kept on this device in the profile's rows: their songs may come from any of the
//! profile's sources, so no source keeps them. Each song is kept whole, its source with it, and never
//! indexed.

use rusqlite::{params, OptionalExtension};

use crate::menus::PlaylistEdit;
use crate::{db, Core, Playlist, PlaylistDetail, Result, Song};

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Core {
    /// nori's own playlists, the one changed last first. Search asks for them with each letter: how many
    /// songs one holds, how long and its cover are worked out once per change of it.
    pub fn mixed_playlists(&self) -> Result<Vec<Playlist>> {
        let listed: Vec<(String, String, i64)> = {
            let c = self.db.lock();
            let mut st = c.prepare_cached("SELECT id, name, changed_ms FROM mixed_playlists WHERE server=sid() ORDER BY changed_ms DESC, id")?;
            let listed = crate::db::decoded(st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?, "nori's playlists")?;
            listed
        };
        let mut out = Vec::with_capacity(listed.len());
        for (id, name, changed_ms) in listed {
            let known = self.mixed.lock().get(&id).filter(|p| p.changed_ms == Some(changed_ms) && p.name == name).cloned();
            let p = match known {
                Some(p) => p,
                None => {
                    let Some(p) = self.mixed_playlist(id.clone()).ok().flatten().map(|d| d.playlist) else { continue };
                    self.mixed.lock().insert(id, p.clone());
                    p
                }
            };
            out.push(p);
        }
        Ok(out)
    }

    /// nori's own playlist `id` with its songs; None when there is none.
    pub fn mixed_playlist(&self, id: String) -> Result<Option<PlaylistDetail>> {
        let c = self.db.lock();
        let mut st = c.prepare_cached("SELECT name, changed_ms FROM mixed_playlists WHERE server=sid() AND id=?1")?;
        let Some((name, changed_ms)) = st.query_row([&id], |r| Ok((r.get(0)?, r.get(1)?))).optional()? else { return Ok(None) };
        let songs = songs_of(&c, &id)?;
        let playlist = Playlist {
            id,
            name,
            changed_ms: Some(changed_ms),
            song_count: Some(songs.len() as u32),
            duration: songs.iter().fold(0, |n, s| s.duration.saturating_add(n)),
            cover_art: songs.iter().find_map(|s| s.cover_art.clone()),
            mixed: true,
            ..Default::default()
        };
        Ok(Some(PlaylistDetail::new(playlist, songs)))
    }

    /// A new playlist of nori's own named `name`, holding `songs`.
    pub fn mixed_playlist_create(&self, name: String, songs: Vec<Song>) -> Result<Playlist> {
        // The number keeps the list's tie order within a millisecond. The suffix keeps a reused
        // number from picking up a deleted playlist's saved order, or another profile's.
        let id: String = self.db.lock().query_one(
            "INSERT INTO mixed_playlists(server, id, name, changed_ms)
             SELECT sid(), (coalesce(max(CAST(id AS INTEGER)), 0) + 1) || '-' || hex(randomblob(16)), ?1, ?2
             FROM mixed_playlists WHERE server=sid() RETURNING id",
            params![name, db::now_ms()],
            |r| r.get(0),
        )?;
        self.mixed_playlist_add(id.clone(), songs)?;
        Ok(self.mixed_playlist(id)?.map(|d| d.playlist).unwrap_or_default())
    }

    /// `songs` added at the end of nori's own playlist `id`.
    pub fn mixed_playlist_add(&self, id: String, songs: Vec<Song>) -> Result<()> {
        self.mixed_playlist_change(&id, |c| {
            let end: i64 = c.query_row("SELECT coalesce(max(at) + 1, 0) FROM mixed_playlist_songs WHERE server=sid() AND playlist=?1", [&id], |r| r.get(0))?;
            let mut add = c.prepare_cached("INSERT INTO mixed_playlist_songs(server, playlist, at, song) VALUES(sid(), ?1, ?2, ?3)")?;
            for (at, song) in (end..).zip(&songs) {
                add.execute(params![id, at, serde_json::to_string(song).unwrap_or_default()])?;
            }
            Ok(true)
        }).map(drop)
    }

    /// Row `index` of nori's own playlist `id` moved or removed ([`PlaylistEdit`]); nothing for a row the
    /// edit can't reach.
    pub fn mixed_playlist_edit(&self, id: String, index: u32, edit: PlaylistEdit) -> Result<()> {
        let to = match edit {
            PlaylistEdit::Remove => return self.mixed_playlist_row(&id, index, None, None).map(drop),
            PlaylistEdit::MoveUp => index.checked_sub(1),
            PlaylistEdit::MoveDown => index.checked_add(1),
        };
        let Some(to) = to else { return Ok(()) };
        self.mixed_playlist_move(id, index, to)
    }

    /// Row `from` of nori's own playlist `id` moved to `to`; nothing for a row past the end.
    pub fn mixed_playlist_move(&self, id: String, from: u32, to: u32) -> Result<()> {
        self.mixed_playlist_row(&id, from, Some(to), None).map(drop)
    }

    /// nori's own playlist `id` named `name`.
    pub fn mixed_playlist_rename(&self, id: String, name: String) -> Result<()> {
        self.db.lock().execute("UPDATE mixed_playlists SET name=?2, changed_ms=?3 WHERE server=sid() AND id=?1", params![id, name, db::now_ms()])?;
        Ok(())
    }

    /// nori's own playlist `id` gone, with its songs.
    pub fn mixed_playlist_delete(&self, id: String) -> Result<()> {
        let mut c = self.db.lock();
        let tx = c.transaction()?;
        tx.execute("DELETE FROM mixed_playlist_songs WHERE server=sid() AND playlist=?1", [&id])?;
        tx.execute("DELETE FROM mixed_playlists WHERE server=sid() AND id=?1", [&id])?;
        crate::imported::forget(&tx, true, &id)?;
        tx.commit()?;
        Ok(())
    }
}

impl Core {
    /// The songs of nori's own playlist `id`, by key.
    pub(crate) fn mixed_playlist_keys(&self, id: &str) -> Vec<crate::ItemKey> {
        songs_of(&self.db.lock(), id).unwrap_or_default().iter().map(crate::Keyed::key).collect()
    }

    /// Check the positions shown by the client and edit them in the same transaction. A missing
    /// destination removes the row. A stale position leaves the playlist untouched.
    pub(crate) fn mixed_playlist_row(&self, id: &str, from: u32, to: Option<u32>, shown: Option<&[String]>) -> Result<bool> {
        self.mixed_playlist_change(id, |c| {
            let Some(to) = to else {
                let Some((at, _)) = rows_of(c, id, from, from, shown)?.pop() else { return Ok(false) };
                c.execute("DELETE FROM mixed_playlist_songs WHERE server=sid() AND playlist=?1 AND at=?2", params![id, at])?;
                return Ok(true);
            };
            let (first, last) = (from.min(to), from.max(to));
            let (ats, mut songs): (Vec<i64>, Vec<String>) = rows_of(c, id, first, last, shown)?.into_iter().unzip();
            if !crate::menus::move_row(&mut songs, (from - first) as usize, (to - first) as usize) {
                return Ok(false);
            }
            let mut put = c.prepare_cached("UPDATE mixed_playlist_songs SET song=?3 WHERE server=sid() AND playlist=?1 AND at=?2")?;
            for (at, song) in ats.iter().zip(&songs) {
                put.execute(params![id, at, song])?;
            }
            Ok(true)
        })
    }

    /// The rows of nori's own playlist `id` changed by `change`, all of it or nothing.
    fn mixed_playlist_change(&self, id: &str, change: impl FnOnce(&rusqlite::Connection) -> rusqlite::Result<bool>) -> Result<bool> {
        let mut c = self.db.lock();
        let tx = c.transaction()?;
        if !change(&tx)? {
            return Ok(false);
        }
        tx.execute("UPDATE mixed_playlists SET changed_ms=?2 WHERE server=sid() AND id=?1", params![id, db::now_ms()])?;
        tx.commit()?;
        // Two changes within one millisecond are told apart too.
        self.mixed.lock().remove(id);
        Ok(true)
    }
}

/// Songs `first` to `last` of nori's own playlist `id` as kept, or none if the positions are missing
/// or stale. Removing a song leaves a hole in `at`. A row [`songs_of`] can't read is not counted.
fn rows_of(c: &rusqlite::Connection, id: &str, first: u32, last: u32, shown: Option<&[String]>) -> rusqlite::Result<Vec<(i64, String)>> {
    let (first, last) = (first as usize, last as usize);
    // A later copy can slide into a removed song's place. Check through the last copy of
    // either endpoint, without reading the rest of the playlist for an edit near the top.
    let through = if let Some(ids) = shown {
        let Some(end) = ids.get(last) else { return Ok(Vec::new()) };
        ids.iter().rposition(|id| id == end || id == &ids[first]).unwrap_or(last)
    } else {
        last
    };
    let mut st = c.prepare_cached("SELECT at, song FROM mixed_playlist_songs WHERE server=sid() AND playlist=?1 ORDER BY at")?;
    let mut rows = st.query([id])?;
    let (mut found, mut n) = (Vec::new(), 0);
    while n <= through {
        let Some(r) = rows.next()? else { return Ok(Vec::new()) };
        let Ok(song) = r.get_ref(1)?.as_str() else { continue };
        let Ok(parsed) = serde_json::from_str::<Song>(song) else { continue };
        if let Some(ids) = shown {
            let key = crate::ItemKey { source: parsed.source, id: parsed.id };
            if key.text().as_ref() != ids[n].as_str() {
                return Ok(Vec::new());
            }
        }
        if n >= first && n <= last {
            found.push((r.get(0)?, song.to_string()));
        }
        n += 1;
    }
    Ok(found)
}

/// nori's own playlist `id`'s songs, in order.
fn songs_of(c: &rusqlite::Connection, id: &str) -> rusqlite::Result<Vec<Song>> {
    let mut st = c.prepare_cached("SELECT song FROM mixed_playlist_songs WHERE server=sid() AND playlist=?1 ORDER BY at")?;
    let songs = st.query_map([id], |r| r.get::<_, String>(0))?.filter_map(|j| serde_json::from_str::<Song>(&j.ok()?).ok()).map(Song::dressed).collect();
    Ok(songs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::tests::{block, client};
    use crate::sources::{playlist_row_ids, PlaylistChange};
    use crate::transport::NetError;

    fn song(id: &str, source: Option<&str>) -> Song {
        Song { id: id.into(), title: id.into(), duration: 10, source: source.map(String::from), ..Default::default() }
    }

    fn held(core: &Core, id: &str) -> Vec<(String, Option<String>)> {
        core.mixed_playlist(id.into()).unwrap().unwrap().songs.into_iter().map(|s| (s.id, s.source)).collect()
    }

    #[test]
    fn a_new_mixed_playlist_starts_in_its_own_order_after_deletion() {
        use crate::browse::{playlist_song_order_kept, playlist_song_order_picked, playlist_song_order_saved, playlist_songs_in_order, PlaylistSongOrder, PlaylistSongSort};

        let dir = nori_testdir::TempDir::new("mixed-order");
        let path = dir.join(db::DB_FILE).display().to_string();
        let open = || {
            let session = nori_queue::Session::default();
            let prefs = session.settings.open(&path).unwrap();
            (Core::new(path.clone(), "home".into(), session.into()).unwrap(), prefs)
        };
        let songs = || ["c", "a", "b"].into_iter().map(|id| song(id, None)).collect();
        let title = playlist_song_order_picked(PlaylistSongOrder::OWN, PlaylistSongSort::Title);
        let old = {
            let (core, mut prefs) = open();
            let old = core.mixed_playlist_create("Old".into(), songs()).unwrap();
            let kept = playlist_song_order_kept(old.clone(), title);
            prefs.list_prefs.insert(kept.key, kept.value);
            core.session.settings.put(prefs);
            core.session.settings.writer.flush();
            core.mixed_playlist_delete(old.id.clone()).unwrap();
            old
        };

        let (core, prefs) = open();
        assert_eq!(playlist_song_order_saved(prefs.list_prefs.clone(), old.clone()), title);
        let new = core.mixed_playlist_create("New".into(), songs()).unwrap();
        let detail = core.mixed_playlist(new.id).unwrap().unwrap();
        let order = playlist_song_order_saved(prefs.list_prefs, detail.playlist);
        assert_eq!(playlist_songs_in_order(&detail.songs, order).places, [0, 1, 2]);
        assert!(core.mixed_playlist(old.id).unwrap().is_none());
    }

    /// A playlist of nori's own keeps songs of any source in its order through every change, and is gone
    /// once deleted.
    #[test]
    fn a_mixed_playlist_keeps_songs_of_any_source() {
        let core = Core::new(String::new(), "home".into(), Default::default()).unwrap();
        let made = core.mixed_playlist_create("Both".into(), vec![song("a", None), song("b", Some("yt"))]).unwrap();
        assert_eq!((made.name.as_str(), made.song_count, made.duration, made.mixed), ("Both", Some(2), 20, true));
        core.mixed_playlist_add(made.id.clone(), vec![song("c", Some("nd2"))]).unwrap();
        core.mixed_playlist_edit(made.id.clone(), 2, PlaylistEdit::MoveUp).unwrap();
        core.mixed_playlist_edit(made.id.clone(), 0, PlaylistEdit::Remove).unwrap();
        core.mixed_playlist_edit(made.id.clone(), 1, PlaylistEdit::MoveDown).unwrap();
        let own = |id: &str, source: &str| (id.to_string(), Some(source.to_string()));
        assert_eq!(held(&core, &made.id), [own("c", "nd2"), own("b", "yt")], "a past the end move does nothing");
        core.mixed_playlist_add(made.id.clone(), vec![song("d", None)]).unwrap();
        core.mixed_playlist_move(made.id.clone(), 2, 0).unwrap();
        assert_eq!(held(&core, &made.id), [("d".to_string(), None), own("c", "nd2"), own("b", "yt")], "a drag over two rows");
        core.mixed_playlist_create("Other".into(), Vec::new()).unwrap();
        core.mixed_playlist_rename(made.id.clone(), "Renamed".into()).unwrap();
        assert_eq!(core.mixed_playlists().unwrap().iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Renamed", "Other"], "the one changed last first");
        core.mixed_playlist_delete(made.id.clone()).unwrap();
        assert!(core.mixed_playlist(made.id).unwrap().is_none());
        assert_eq!(core.mixed_playlists().unwrap().len(), 1);
    }

    #[test]
    fn stale_mixed_playlist_edits_leave_the_replacement_rows_alone() {
        let (c, _) = client(Default::default());
        let songs = vec![song("a", Some("yt")), song("a", Some("yt")), song("b", None), song("c", None)];
        let list = c.core.mixed_playlist_create("Both".into(), songs).unwrap();
        let change = |edit| block(c.clone().playlist_change(list.clone(), edit));
        let read = || playlist_row_ids(&list, &c.core.mixed_playlist(list.id.clone()).unwrap().unwrap().songs);
        let shown = read();
        let remove = |index| change(PlaylistChange::Edit { songs: shown.clone(), index, edit: PlaylistEdit::Remove });
        remove(0).unwrap();

        // The menu still has the old positions. The second copy now occupies row zero.
        assert!(matches!(remove(0), Err(NetError::PlaylistChanged)));
        assert!(matches!(remove(2), Err(NetError::PlaylistChanged)));
        assert!(matches!(change(PlaylistChange::Move { songs: shown, from: 2, to: 0 }), Err(NetError::PlaylistChanged)));
        let other = ("a".to_string(), Some("yt".to_string()));
        assert_eq!(held(&c.core, &list.id), [other.clone(), ("b".into(), None), ("c".into(), None)]);

        let songs = read();
        change(PlaylistChange::Move { songs: songs.clone(), from: 2, to: 0 }).unwrap();
        assert!(matches!(change(PlaylistChange::Edit { songs, index: 0, edit: PlaylistEdit::Remove }), Err(NetError::PlaylistChanged)));
        assert_eq!(held(&c.core, &list.id), [("c".into(), None), other, ("b".into(), None)]);
    }

    #[test]
    fn swapping_equal_ids_from_two_sources_invalidates_a_mixed_playlist_removal() {
        let (_dir, c, _, _) = crate::sources::tests::saved_group();
        let songs = [song("7", Some("a")), song("7", Some("b"))];
        let member = Playlist { source: Some("a".into()), ..Default::default() };
        assert_eq!(playlist_row_ids(&member, &songs[..1]), ["7"]);
        block(c.clone().playlist_create("Both".into(), songs.to_vec())).unwrap();
        let list = c.core.mixed_playlists().unwrap().pop().unwrap();
        let shown = playlist_row_ids(&list, &songs);
        let change = |edit| block(c.clone().playlist_change(list.clone(), edit));
        change(PlaylistChange::Move { songs: shown.clone(), from: 0, to: 1 }).unwrap();
        let remove = |songs| change(PlaylistChange::Edit { songs, index: 0, edit: PlaylistEdit::Remove });
        assert!(matches!(remove(shown), Err(NetError::PlaylistChanged)));
        let current = c.core.mixed_playlist(list.id.clone()).unwrap().unwrap();
        assert_eq!(current.songs, [songs[1].clone(), songs[0].clone()]);
        remove(playlist_row_ids(&list, &current.songs)).unwrap();
        assert_eq!(held(&c.core, &list.id), [("7".to_string(), Some("a".to_string()))]);
    }

    /// Every edit leaves the songs a plain list would hold, however many holes earlier ones left between the
    /// rows, and past rows this version can't read, which stay where they are. Another playlist stays as it was.
    #[test]
    fn edits_leave_what_a_plain_list_would_hold() {
        for seed in 1..=8u64 {
            let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
            let mut under = |n: usize| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state % n as u64) as usize
            };
            let core = Core::new(String::new(), "home".into(), Default::default()).unwrap();
            let other = core.mixed_playlist_create("Other".into(), (0..5).map(|i| song(&format!("o{i}"), None)).collect()).unwrap().id;
            let mut list: Vec<String> = (0..12).map(|i| format!("s{i}")).collect();
            let id = core.mixed_playlist_create("Both".into(), list.iter().map(|s| song(s, Some("yt"))).collect()).unwrap().id;
            let unreadable = [(0, ""), (5, "{"), (11, r#"{"duration":"long"}"#)];
            for (at, json) in unreadable {
                core.db.lock().execute("UPDATE mixed_playlist_songs SET at=at+100 WHERE playlist=?1 AND at>=?2", params![id, at]).unwrap();
                core.db.lock().execute("UPDATE mixed_playlist_songs SET at=at-99 WHERE playlist=?1 AND at>=100", [&id]).unwrap();
                core.db.lock().execute("INSERT INTO mixed_playlist_songs(server, playlist, at, song) VALUES(sid(), ?1, ?2, ?3)", params![id, at, json]).unwrap();
            }
            for step in 0..200 {
                // Up to two places past the end.
                let (a, b) = (under(list.len() + 2), under(list.len() + 2));
                match under(5) {
                    0 => {
                        let new: Vec<String> = (0..under(4)).map(|i| format!("{step}-{i}")).collect();
                        core.mixed_playlist_add(id.clone(), new.iter().map(|s| song(s, Some("yt"))).collect()).unwrap();
                        list.extend(new);
                    }
                    1 => {
                        core.mixed_playlist_edit(id.clone(), a as u32, PlaylistEdit::Remove).unwrap();
                        if a < list.len() {
                            list.remove(a);
                        }
                    }
                    2 => {
                        core.mixed_playlist_edit(id.clone(), a as u32, PlaylistEdit::MoveUp).unwrap();
                        if a > 0 && a < list.len() {
                            list.swap(a, a - 1);
                        }
                    }
                    3 => {
                        core.mixed_playlist_edit(id.clone(), a as u32, PlaylistEdit::MoveDown).unwrap();
                        if a + 1 < list.len() {
                            list.swap(a, a + 1);
                        }
                    }
                    _ => {
                        core.mixed_playlist_move(id.clone(), a as u32, b as u32).unwrap();
                        if a < b && b < list.len() {
                            list[a..=b].rotate_left(1);
                        } else if b < a && a < list.len() {
                            list[b..=a].rotate_right(1);
                        }
                    }
                }
                assert_eq!(held(&core, &id).into_iter().map(|(s, _)| s).collect::<Vec<_>>(), list, "seed {seed}, step {step}");
            }
            assert_eq!(held(&core, &other).into_iter().map(|(s, _)| s).collect::<Vec<_>>(), ["o0", "o1", "o2", "o3", "o4"]);
            let c = core.db.lock();
            let kept: i64 = c.query_row("SELECT count(*) FROM mixed_playlist_songs WHERE playlist=?1", [&id], |r| r.get(0)).unwrap();
            assert_eq!(kept as usize, list.len() + unreadable.len());
            for (at, json) in unreadable {
                let raw: String = c.query_row("SELECT song FROM mixed_playlist_songs WHERE playlist=?1 AND at=?2", params![id, at], |r| r.get(0)).unwrap();
                assert_eq!(raw, json, "seed {seed}, row {at}");
            }
        }
    }

    /// An edit that fails halfway, or finds the disk full, changes nothing.
    #[test]
    fn a_failed_edit_changes_nothing() {
        let core = Core::new(String::new(), "home".into(), Default::default()).unwrap();
        let id = core.mixed_playlist_create("Both".into(), ["a", "b", "c", "d"].map(|s| song(s, None)).into()).unwrap().id;
        let before = held(&core, &id);
        let sql = |sql: &str| core.db.lock().execute_batch(sql).unwrap();
        for (what, when) in [("INSERT", "new.at=5"), ("UPDATE", "new.at=2"), ("DELETE", "1")] {
            sql(&format!("CREATE TEMP TRIGGER broken_{what} AFTER {what} ON mixed_playlist_songs WHEN {when} BEGIN SELECT RAISE(ABORT, 'broken'); END"));
        }
        assert!(core.mixed_playlist_add(id.clone(), vec![song("e", None), song("f", None)]).is_err());
        assert!(core.mixed_playlist_move(id.clone(), 0, 3).is_err());
        assert!(core.mixed_playlist_edit(id.clone(), 1, PlaylistEdit::Remove).is_err());
        assert_eq!(held(&core, &id), before);
        sql("DROP TRIGGER broken_INSERT; DROP TRIGGER broken_UPDATE; DROP TRIGGER broken_DELETE");
        let pages: i64 = core.db.lock().query_row("PRAGMA page_count", [], |r| r.get(0)).unwrap();
        core.db.lock().query_row(&format!("PRAGMA max_page_count={pages}"), [], |r| r.get::<_, i64>(0)).unwrap();
        assert!(core.mixed_playlist_add(id.clone(), (0..5000).map(|i| song(&format!("n{i}"), None)).collect()).is_err());
        assert_eq!(held(&core, &id), before, "a full disk");
        core.mixed_playlist_edit(id.clone(), 0, PlaylistEdit::MoveDown).unwrap();
        assert_eq!(held(&core, &id)[0].0, "b", "and the next edit goes through");
    }
}
