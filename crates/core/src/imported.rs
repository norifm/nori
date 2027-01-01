//! Playlists imported from a link, kept to be updated from it (nori-library imported.rs): the link each
//! came from and what stands for its songs, in the rows of the source that keeps the playlist. An
//! update reads the link again when asked, and at most daily as the app comes to the front.

use std::sync::Arc;

use futures_util::{StreamExt, TryStreamExt};
pub use nori_library::imported::ImportAsk;
use nori_library::imported::{self, Imported};
use rusqlite::{params, OptionalExtension};

use crate::cache_policy::{Page, Read};
use crate::client::{Client, NetResult};
use crate::m3u::{ImportList, ImportPick, LinkRead};
use crate::model::*;
use crate::sources::{NewPlaylist, PlaylistChange, PlaylistChanged};
use crate::{db, Core};

/// How often an imported playlist follows its link by itself.
const UPDATE_EVERY_MS: i64 = 24 * 60 * 60 * 1000;
/// How often such an update asks the source for the songs it did not find before.
const SEARCH_EVERY_MS: i64 = 7 * UPDATE_EVERY_MS;

/// What updating an imported playlist did ([`Client::playlist_import_update`]).
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum ImportUpdated {
    /// The playlist follows its list again: `added` and `removed` songs; `ask`, the songs it could not
    /// find that were not asked about yet, for a review ([`Client::playlist_import_answer`]). They are
    /// asked about once: a review left without an answer leaves them looked for at each update.
    Done { added: u32, removed: u32, ask: Vec<ImportAsk> },
    /// The link shows no list any more: a playlist made private or deleted.
    Unreadable,
    /// It is being updated already.
    Busy,
}

/// An imported playlist as its source's rows keep it.
struct Kept {
    link: String,
    songs: Vec<Imported>,
}

impl Core {
    fn import_kept(&self, mixed: bool, id: &str) -> crate::Result<Option<Kept>> {
        self.import_row(mixed, id, |r| Ok(Kept { link: r.get(0)?, songs: db::unpack(r, 1)? }))
    }

    /// Imported playlist `id`'s link and packed songs, read by `row`; none once its deletion is queued.
    fn import_row<T>(&self, mixed: bool, id: &str, row: impl FnOnce(&rusqlite::Row) -> rusqlite::Result<T>) -> crate::Result<Option<T>> {
        use crate::providers::subsonic::server::{delete_playlist_params, DELETE_PLAYLIST};
        let pending = (!mixed && self.provider().queues_writes()).then(|| delete_playlist_params(id));
        // Read both tables in one snapshot, even if another connection finishes replay.
        let found = self.db.lock()
            .prepare_cached("SELECT link, packed FROM imported_playlists WHERE server=sid() AND mixed=?1 AND id=?2
                AND (?3 IS NULL OR NOT EXISTS (SELECT 1 FROM pending WHERE server=sid() AND endpoint=?4 AND params=?3))")?
            .query_row(params![mixed, id, pending, DELETE_PLAYLIST], row)
            .optional()?;
        Ok(found)
    }

    fn import_keep(&self, mixed: bool, id: &str, link: &str, songs: &[Imported], checked_ms: i64) -> crate::Result<()> {
        let songs = db::pack(songs)?;
        let mut c = self.db.lock();
        let tx = c.transaction()?;
        // A server can reuse a deleted playlist's ID. Invalidate replies still on
        // their way for its predecessor, even if the new list has the same link.
        if !mixed {
            tx.execute("DELETE FROM kv WHERE server=sid() AND key GLOB 'import.deleting.*' AND value=?1", [id])?;
        }
        tx.execute(
            "INSERT OR REPLACE INTO imported_playlists(server, mixed, id, link, packed, checked_ms) VALUES(sid(), ?1, ?2, ?3, ?4, ?5)",
            params![mixed, id, link, songs, checked_ms],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// An update or review can finish after the playlist was deleted. Only creation may insert a link.
    fn import_updated(&self, mixed: bool, id: &str, link: &str, songs: &[Imported]) -> crate::Result<()> {
        let songs = db::pack(songs)?;
        // A queued deletion can still be refused. Keep matches the server already accepted.
        self.db.lock().execute(
            "UPDATE imported_playlists SET packed=?4, checked_ms=?5 WHERE server=sid() AND mixed=?1 AND id=?2 AND link=?3",
            params![mixed, id, link, songs, db::now_ms()],
        )?;
        Ok(())
    }

    fn import_checked(&self, mixed: bool, id: &str) -> crate::Result<()> {
        self.db.lock().execute("UPDATE imported_playlists SET checked_ms=?3 WHERE server=sid() AND mixed=?1 AND id=?2", params![mixed, id, db::now_ms()])?;
        Ok(())
    }

    /// The imported playlists checked last before `before_ms`, as playlists of this core's source.
    fn imports_due(&self, before_ms: i64) -> crate::Result<Vec<(bool, String)>> {
        let c = self.db.lock();
        let mut st = c.prepare_cached("SELECT mixed, id FROM imported_playlists WHERE server=sid() AND checked_ms < ?1 ORDER BY checked_ms")?;
        let rows = st.query_map([before_ms], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(db::decoded(rows, "imported playlists")?)
    }
}

/// Stop following a deleted playlist, in the same transaction as its mixed playlist or queued delete.
pub(crate) fn forget(c: &rusqlite::Connection, mixed: bool, id: &str) -> crate::Result<()> {
    c.execute("DELETE FROM imported_playlists WHERE server=sid() AND mixed=?1 AND id=?2", params![mixed, id])?;
    Ok(())
}

/// Releases an imported playlist marked as being updated.
struct Updating<'a>(&'a Core, (bool, String));

impl Drop for Updating<'_> {
    fn drop(&mut self) {
        self.0.imports_updating.lock().remove(&self.1);
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    /// A playlist named `name` of the songs `picks` chose for `list`, kept where
    /// [`Client::new_playlist_in`] says. Made from a `link`, it remembers the link and what each song
    /// of the list became, to be updated from it ([`Client::playlist_import_update`]).
    pub async fn playlist_import_create(self: Arc<Self>, name: String, link: Option<String>, list: ImportList, picks: Vec<ImportPick>) -> NetResult<()> {
        let songs: Vec<Song> = picks.iter().filter_map(|p| if let ImportPick::Found { song } = p { Some(song.clone()) } else { None }).collect();
        let Some(link) = link else { return self.playlist_create(name, songs).await };
        let made = match self.new_playlist_in(songs.clone()) {
            Some(NewPlaylist::Mixed) => Some(self.core.mixed_playlist_create(name, songs)?),
            Some(NewPlaylist::InSource { source }) => {
                let c = self.in_source(&source)?;
                let before = c.listed_playlists().await?;
                c.write(crate::client::Write::CreatePlaylist { name: name.clone(), song_ids: songs.into_iter().map(|s| s.id).collect() }).await?;
                // The source names no playlist it made: it is the one of that name its list has now and
                // didn't before. A list that can't tell leaves the playlist made, and not followed.
                let after = c.listed_playlists().await.unwrap_or_default();
                let mut new = after.into_iter().filter(|p| p.name == name && before.iter().all(|b| b.id != p.id));
                match (new.next(), new.next()) {
                    (Some(mut p), None) => {
                        p.source = source;
                        Some(p)
                    }
                    _ => None,
                }
            }
            None => return Err(crate::providers::nowhere("playlist")),
        };
        if let Some(p) = made {
            let (owner, mixed) = self.import_owner(&p)?;
            owner.core.import_keep(mixed, &p.id, &link, &imported::reviewed(list.songs, &picks), db::now_ms())?;
        }
        Ok(())
    }

    /// Whether `playlist` was imported from a link it may be updated from.
    pub fn playlist_imported(self: Arc<Self>, playlist: crate::Playlist) -> bool {
        self.import_owner(&playlist).is_ok_and(|(owner, mixed)| owner.core.import_row(mixed, &playlist.id, |_| Ok(())).is_ok_and(|row| row.is_some()))
    }

    /// Imported `playlist` follows its link again, as asked ([`imported::update_plan`]): the songs new to
    /// the list found and added at its end, those gone from it taken out where the import put them; the
    /// songs not found, for a review.
    pub async fn playlist_import_update(self: Arc<Self>, playlist: crate::Playlist) -> NetResult<ImportUpdated> {
        self.import_update(playlist, true).await
    }

    /// The songs a review of an update of `playlist` asked about (`asked`) answered with `picks`, in
    /// order: those chosen are added at its end, and those left out looked for no more.
    pub async fn playlist_import_answer(self: Arc<Self>, playlist: crate::Playlist, asked: Vec<ImportAsk>, picks: Vec<ImportPick>) -> NetResult<()> {
        let (owner, mixed) = self.import_owner(&playlist)?;
        let Some(mut kept) = owner.core.import_kept(mixed, &playlist.id)? else { return Ok(()) };
        let added = imported::answered(&mut kept.songs, &asked, picks);
        if !added.is_empty() {
            self.clone().playlist_change(playlist.clone(), PlaylistChange::Add { songs: added }).await?;
        }
        owner.core.import_updated(mixed, &playlist.id, &kept.link, &kept.songs)?;
        Ok(())
    }

    /// The app came to the front: with `updateImports` on, each imported playlist not updated for a day
    /// is ([`Client::playlist_import_update`]), its songs not found left for its next update by hand. How
    /// many changed.
    pub async fn imports_update_due(self: Arc<Self>) -> u32 {
        if !self.core.session.settings.with_prefs(|p| p.update_imports).unwrap_or(false) {
            return 0;
        }
        let before = db::now_ms() - UPDATE_EVERY_MS;
        let owners = std::iter::once((None, self.clone())).chain(self.core.others().into_iter().map(|(id, c)| (Some(id), c)));
        let mut changed = 0;
        for (source, owner) in owners {
            for (mixed, id) in owner.core.imports_due(before).unwrap_or_default() {
                let playlist = crate::Playlist { id, mixed, source: (!mixed).then(|| source.clone()).flatten(), ..Default::default() };
                match nori_tasks::background(self.clone().import_update(playlist, false)).await {
                    Ok(ImportUpdated::Done { added, removed, .. }) if added + removed > 0 => changed += 1,
                    Ok(_) => {}
                    Err(e) => crate::alog::info(&format!("imported playlist not updated: {e}")),
                }
            }
        }
        changed
    }
}

impl Client {
    /// [`Client::playlist_import_update`]; `asking`: its songs not found are asked about now.
    async fn import_update(self: Arc<Self>, playlist: crate::Playlist, asking: bool) -> NetResult<ImportUpdated> {
        let (owner, mixed) = self.import_owner(&playlist)?;
        let key = (mixed, playlist.id.clone());
        if !owner.core.imports_updating.lock().insert(key.clone()) {
            return Ok(ImportUpdated::Busy);
        }
        let _updating = Updating(&owner.core, key);
        let Some(kept) = owner.core.import_kept(mixed, &playlist.id)? else { return Ok(ImportUpdated::Done { added: 0, removed: 0, ask: Vec::new() }) };
        let read = self.clone().playlist_link_read(kept.link.clone()).await;
        owner.core.import_checked(mixed, &playlist.id)?;
        let (list, whole) = match read? {
            LinkRead::List { list, cut } => (list, !cut),
            LinkRead::NotAList | LinkRead::Unreadable => return Ok(ImportUpdated::Unreadable),
        };
        let at = crate::sources::playlist_at(&playlist);
        let songs = self.clone().playlist_songs_at(playlist.id.clone(), at).await?;
        let mut plan = imported::update_plan(kept.songs, &playlist, &songs, list.songs, whole);
        // A source's playlist takes only that source's songs.
        let takes = |s: &Song| playlist.mixed || s.source == playlist.source;
        // By itself, a song missed before is looked for in the index each time, and asked of the source once a
        // week: a list with a hundred of them would keep a slow source busy as the app opens, every day.
        let searched_key = format!("import_searched:{mixed}:{}", playlist.id);
        let searched = owner.core.kv_get(&searched_key).and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
        let all = asking || db::now_ms() - searched >= SEARCH_EVERY_MS;
        let entries: Vec<(M3uEntry, bool)> = plan.look.iter().zip(&plan.new).map(|(&i, new)| (plan.kept[i].entry.clone(), all || *new)).collect();
        let at_once = if asking { crate::m3u::SEARCHES_AT_ONCE } else { 1 };
        let found: Vec<Option<Song>> = futures_util::stream::iter(entries).map(|(e, search)| self.find_imported_in(e, search)).buffered(at_once).try_collect().await?;
        let found = found.into_iter().map(|s| s.filter(takes)).collect();
        let added = imported::looked(&mut plan.kept, &plan.look, found);
        let ids = crate::sources::playlist_row_ids(&playlist, &songs);
        self.clone().playlist_rows_removed(playlist.clone(), ids, &plan.removed).await?;
        let added_n = added.len() as u32;
        if !added.is_empty() {
            if let PlaylistChanged::Refused { .. } = self.clone().playlist_change(playlist.clone(), PlaylistChange::Add { songs: added }).await? {
                return Ok(ImportUpdated::Done { added: 0, removed: plan.removed.len() as u32, ask: Vec::new() });
            }
        }
        let ask = if asking { imported::asking(&mut plan.kept) } else { Vec::new() };
        owner.core.import_updated(mixed, &playlist.id, &kept.link, &plan.kept)?;
        // Only now: songs found that could not be added are looked for again the next time.
        if all {
            owner.core.kv_put(&searched_key, &db::now_ms().to_string());
        }
        Ok(ImportUpdated::Done { added: added_n, removed: plan.removed.len() as u32, ask })
    }
}

impl Client {
    /// The client whose rows keep what `playlist`'s import remembers, and whether it is nori's own.
    fn import_owner(self: &Arc<Self>, playlist: &crate::Playlist) -> NetResult<(Arc<Client>, bool)> {
        Ok(if playlist.mixed { (self.clone(), true) } else { (self.in_source(&playlist.source)?, false) })
    }

    /// The playlists this source lists now, asked of it.
    async fn listed_playlists(&self) -> NetResult<Vec<crate::Playlist>> {
        Ok(match self.read_now(Read::PlaylistList).await? {
            Page::Playlists { v } => v,
            _ => Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::tests::{block, client, OK};
    use crate::client::NetProfile;
    use crate::history::tests::song;

    const LINK: &str = "https://open.spotify.com/playlist/37i9dQZF1DX4UtSsGT1Sbe";

    fn track(title: &str) -> String {
        format!(r#"{{"title":"{title}","subtitle":"Band","duration":200000,"entityType":"track"}}"#)
    }

    /// Spotify's embed page of the list, its songs by title.
    fn embed(titles: &[&str]) -> String {
        let tracks = titles.iter().map(|t| track(t)).collect::<Vec<_>>().join(",");
        format!(r#"<script id="__NEXT_DATA__" type="application/json">{{"props":{{"pageProps":{{"state":{{"data":{{"entity":{{"name":"Road","trackList":[{tracks}]}}}},"settings":{{"session":{{"accessToken":"anon"}}}}}}}}}}}}</script>"#)
    }

    fn playlists(ids: &[&str]) -> String {
        let v: Vec<_> = ids.iter().map(|id| serde_json::json!({ "id": id, "name": "Road", "songCount": 0 })).collect();
        serde_json::json!({ "subsonic-response": { "status": "ok", "playlists": { "playlist": v } } }).to_string()
    }

    fn playlist_songs(ids: &[&str]) -> String {
        let v: Vec<_> = ids.iter().map(|id| serde_json::json!({ "id": id, "title": id, "isDir": false })).collect();
        serde_json::json!({ "subsonic-response": { "status": "ok", "playlist": { "id": "p1", "name": "Road", "entry": v } } }).to_string()
    }

    fn entry(title: &str) -> M3uEntry {
        M3uEntry { duration_s: Some(200), artist: "Band".into(), title: title.into(), path: String::new() }
    }

    #[test]
    fn upgrading_an_import_keeps_each_decision_and_never_resets_a_damaged_list() {
        let dir = nori_testdir::TempDir::new("import-upgrade");
        let path = dir.join("nori.db").display().to_string();
        let songs = [
            Imported { entry: entry("One"), stands: imported::Stands::Song { id: "s1".into(), source: Some("a".into()) } },
            Imported { entry: entry("One"), stands: imported::Stands::LeftOut },
            Imported { entry: entry("Two"), stands: imported::Stands::Missing { asked: true } },
        ];
        {
            let c = db::open_app(&path).unwrap();
            c.execute_batch("CREATE TABLE imported_playlists(server TEXT, mixed INTEGER, id TEXT, link TEXT, songs TEXT, checked_ms INTEGER, PRIMARY KEY(server,mixed,id)) WITHOUT ROWID;").unwrap();
            c.execute("INSERT INTO imported_playlists VALUES('home', 1, 'p1', ?1, ?2, 7), ('home', 0, 'p1', ?1, '[', 8)", params![LINK, serde_json::to_string(&songs).unwrap()]).unwrap();
        }
        for _ in 0..2 {
            let core = Core::new(path.clone(), "home".into(), Default::default()).unwrap();
            let kept = core.import_kept(true, "p1").unwrap().unwrap();
            assert_eq!(kept.link, LINK);
            assert_eq!(kept.songs, songs);
            assert_eq!(core.imports_due(8).unwrap(), [(true, "p1".into())]);
            assert!(core.import_kept(false, "p1").is_err());
            let bytes: Vec<u8> = core.db.lock().query_row("SELECT unreadable FROM imported_playlists WHERE mixed=0", [], |r| r.get(0)).unwrap();
            assert_eq!(bytes, b"[");
        }
    }

    /// Made from a link, a playlist follows it: a song new to the list is added, one gone from it taken
    /// out, and one not found asked about once.
    #[test]
    fn an_imported_playlist_follows_its_link() {
        let (c, fake) = client(NetProfile { url: "http://s".into(), ..Default::default() });
        let indexed = |id: &str, title: &str| {
            let mut s = song(id, title, "Band", "", "", 0);
            s.duration = 200;
            s
        };
        db::index(&mut c.core.db.lock(), &[], &[], &[indexed("a", "A"), indexed("b", "B"), indexed("n", "New")]).unwrap();
        let list = ImportList { name: Some("Road".into()), songs: vec![entry("A"), entry("B")] };
        let picks = vec![ImportPick::Found { song: indexed("a", "A") }, ImportPick::Found { song: indexed("b", "B") }];
        for answer in [playlists(&["old"]), OK.to_string(), playlists(&["old", "p1"])] {
            fake.answer(&answer);
        }
        block(c.clone().playlist_import_create("Road".into(), Some(LINK.into()), list, picks)).unwrap();
        let p1 = crate::Playlist { id: "p1".into(), ..Default::default() };
        assert!(c.clone().playlist_imported(p1.clone()));
        assert!(!c.clone().playlist_imported(crate::Playlist { id: "old".into(), ..Default::default() }));

        // A refused deletion leaves the link and the original song matches for the next update.
        fake.answer(r#"{"subsonic-response":{"status":"failed","error":{"code":50,"message":"Forbidden"}}}"#);
        assert!(matches!(block(c.clone().playlist_change(p1.clone(), PlaylistChange::Delete)), Err(crate::transport::NetError::PlaylistReadOnly)));
        assert!(c.clone().playlist_imported(p1.clone()));

        // B left the list, New and Nowhere came; the playlist holds a song added by hand.
        for answer in [embed(&["A", "New", "Nowhere"]), playlist_songs(&["a", "mine", "b"]), r#"{"subsonic-response":{"status":"ok","searchResult3":{}}}"#.into(), r#"{"subsonic-response":{"status":"ok","searchResult3":{}}}"#.into(), playlist_songs(&["a", "mine", "b"]), OK.into(), OK.into()] {
            fake.answer(&answer);
        }
        let done = block(c.clone().playlist_import_update(p1.clone())).unwrap();
        let ImportUpdated::Done { added: 1, removed: 1, ask } = done else { panic!("{done:?}") };
        assert_eq!(ask, [ImportAsk { at: 2, entry: entry("Nowhere") }]);
        let asked = fake.asked();
        let writes: Vec<&String> = asked.iter().filter(|u| u.contains("updatePlaylist")).collect();
        assert!(writes[0].contains("songIndexToRemove=2"), "b's row: {}", writes[0]);
        assert!(writes[1].contains("songIdToAdd=n"), "{}", writes[1]);

        // Asked about once, Nowhere is asked about no more; chosen in the review, it is added.
        fake.answer(OK);
        block(c.clone().playlist_import_answer(p1.clone(), ask, vec![ImportPick::Found { song: indexed("w", "Nowhere") }])).unwrap();
        assert!(fake.asked().last().is_some_and(|u| u.contains("songIdToAdd=w")));
        for answer in [embed(&["A", "New", "Nowhere"]), playlist_songs(&["a", "mine", "n", "w"])] {
            fake.answer(&answer);
        }
        assert_eq!(block(c.clone().playlist_import_update(p1.clone())).unwrap(), ImportUpdated::Done { added: 0, removed: 0, ask: Vec::new() });

        // Deleted, it is followed no more.
        fake.answer(OK);
        block(c.clone().playlist_change(p1.clone(), PlaylistChange::Delete)).unwrap();
        assert!(!c.clone().playlist_imported(p1));
    }

    #[test]
    fn a_queued_deletion_pauses_the_import_until_the_server_answers() {
        let (c, fake) = client(NetProfile { url: "http://s".into(), ..Default::default() });
        let dir = nori_testdir::TempDir::new("queued-delete");
        c.core.session.settings.open(&dir.join("app.db").to_string_lossy()).unwrap();
        c.core.session.settings.edit_by_name("updateImports", "true").unwrap();
        let p = crate::Playlist { id: "p1".into(), ..Default::default() };
        let songs = imported::reviewed(vec![entry("A"), entry("B")], &[ImportPick::Found { song: song("a", "A", "Band", "", "", 0) }, ImportPick::Missing]);
        c.core.import_keep(false, &p.id, LINK, &songs, 0).unwrap();
        let delete = || {
            fake.fail(crate::transport::FailureKind::Connect);
            block(c.clone().playlist_change(p.clone(), PlaylistChange::Delete)).unwrap();
            assert_eq!(c.unsent().unwrap().waiting, 1);
            assert!(!c.clone().playlist_imported(p.clone()));
        };
        delete();
        let requests = fake.asked().len();
        assert_eq!(block(c.clone().imports_update_due()), 0);
        block(c.clone().playlist_import_update(p.clone())).unwrap();
        let ask = vec![ImportAsk { at: 1, entry: entry("B") }];
        let picks = vec![ImportPick::Found { song: song("b", "B", "Band", "", "", 0) }];
        block(c.clone().playlist_import_answer(p.clone(), ask, picks)).unwrap();
        assert_eq!(fake.asked().len(), requests);

        fake.answer(r#"{"subsonic-response":{"status":"failed","error":{"code":50,"message":"Forbidden"}}}"#);
        block(c.flush_pending()).unwrap();
        assert_eq!(c.unsent().unwrap().dropped, 1);
        assert!(c.clone().playlist_imported(p.clone()));
        let kept = c.core.import_kept(false, &p.id).unwrap().unwrap();
        assert_eq!((kept.link.as_str(), kept.songs), (LINK, songs));
        // Only the imported song that left the list comes out, leaving the one added by hand.
        for answer in [embed(&[]), playlist_songs(&["mine", "a"]), playlist_songs(&["mine", "a"]), OK.into()] {
            fake.answer(&answer);
        }
        assert_eq!(block(c.clone().playlist_import_update(p.clone())).unwrap(), ImportUpdated::Done { added: 0, removed: 1, ask: Vec::new() });
        assert!(fake.asked().last().unwrap().contains("songIndexToRemove=1"));

        // A temporary failure past the queue's age limit also leaves the import in place.
        delete();
        c.core.db.lock().execute("UPDATE pending SET queued_ms=0", []).unwrap();
        fake.answers.lock().push_back(Ok((502, vec![])));
        block(c.flush_pending()).unwrap();
        assert_eq!(c.unsent().unwrap().dropped, 2);
        assert!(c.clone().playlist_imported(p.clone()));

        delete();
        fake.answer(OK);
        block(c.flush_pending()).unwrap();
        assert_eq!(c.unsent().unwrap().waiting, 0);
        assert!(!c.clone().playlist_imported(p));
    }

    #[test]
    fn a_pending_delete_matches_only_its_source_and_playlist_beyond_the_first_batch() {
        let dir = nori_testdir::TempDir::new("import-owners");
        let open = |server: &str| Core::new(dir.join("nori.db").display().to_string(), server.into(), Default::default()).unwrap();
        let (a, b) = (open("a"), open("b"));
        let id = "p\"1";
        a.import_keep(false, id, LINK, &[], 0).unwrap();
        a.import_keep(true, id, LINK, &[], 0).unwrap();
        a.import_keep(false, "p", LINK, &[], 0).unwrap();
        b.import_keep(false, id, LINK, &[], 0).unwrap();
        let params = [("id".into(), id.into())];
        for _ in 0..200 {
            a.pending_add("star", &params).unwrap();
        }
        assert!(a.import_kept(false, id).unwrap().is_some());
        a.pending_add("deletePlaylist", &params).unwrap();
        assert!(a.import_kept(false, id).unwrap().is_none());
        assert!(a.import_kept(true, id).unwrap().is_some());
        assert!(a.import_kept(false, "p").unwrap().is_some());
        assert!(b.import_kept(false, id).unwrap().is_some());

        let fake = Arc::new(crate::client::tests::Fake::default());
        fake.route("/rest/", OK);
        let client = Client::new(a.clone(), fake, Default::default());
        block(client.flush_pending()).unwrap();
        assert!(!a.pending_any().unwrap());
        assert!(a.import_kept(false, id).unwrap().is_none());
        assert!(a.import_kept(true, id).unwrap().is_some());
        assert!(b.import_kept(false, id).unwrap().is_some());
    }

    #[test]
    fn a_confirmed_delete_stands_when_a_second_replay_already_dropped_the_write() {
        for (switch, replace) in [(false, false), (true, true), (false, true)] {
            let (c, fake) = client(NetProfile { url: "http://s".into(), ..Default::default() });
            let p = crate::Playlist { id: "p1".into(), ..Default::default() };
            c.core.import_keep(false, &p.id, LINK, &[], 0).unwrap();
            fake.fail(crate::transport::FailureKind::Connect);
            block(c.clone().playlist_change(p.clone(), PlaylistChange::Delete)).unwrap();

            *fake.held_route.lock() = Some("deletePlaylist".into());
            let mut replay = std::pin::pin!(c.flush_pending());
            assert!(std::future::Future::poll(replay.as_mut(), &mut std::task::Context::from_waker(std::task::Waker::noop())).is_pending());
            let other = Arc::new(crate::client::tests::Fake::default());
            let reopened = Client::new(c.core.clone(), other.clone(), Default::default());
            other.answer(r#"{"subsonic-response":{"status":"failed","error":{"code":70,"message":"Not found"}}}"#);
            block(reopened.flush_pending()).unwrap();
            assert_eq!(reopened.unsent().unwrap().dropped, 1);
            assert_eq!(c.unsent().unwrap().waiting, 0);
            if switch {
                c.core.serves("http://s|another").unwrap();
                assert!(!c.clone().playlist_imported(p.clone()), "the first replay still belongs to the old account");
            }
            if replace {
                c.core.import_keep(false, &p.id, "replacement", &[], 0).unwrap();
            }
            fake.answer(OK);
            fake.release();
            block(replay).unwrap();
            assert_eq!(c.core.import_kept(false, &p.id).unwrap().map(|k| k.link).as_deref(), replace.then_some("replacement"));
        }
    }

    #[test]
    fn a_replay_does_not_send_a_delete_another_client_already_completed() {
        let (c, fake) = client(NetProfile { url: "http://s".into(), ..Default::default() });
        c.core.import_keep(false, "p1", LINK, &[], 0).unwrap();
        c.core.pending_add("star", &[("id".into(), "song".into())]).unwrap();
        c.core.pending_add("deletePlaylist", &[("id".into(), "p1".into())]).unwrap();
        *fake.held_route.lock() = Some("/star?".into());
        let mut replay = std::pin::pin!(c.flush_pending());
        assert!(std::future::Future::poll(replay.as_mut(), &mut std::task::Context::from_waker(std::task::Waker::noop())).is_pending());
        let other = Arc::new(crate::client::tests::Fake::default());
        let reopened = Client::new(c.core.clone(), other.clone(), Default::default());
        other.answer(OK);
        other.answer(OK);
        block(reopened.flush_pending()).unwrap();
        assert_eq!(c.unsent().unwrap().waiting, 0);
        c.core.import_keep(false, "p1", "replacement", &[], 0).unwrap();
        fake.answer(OK);
        fake.answer(OK);
        fake.release();
        block(replay).unwrap();
        assert_eq!(fake.asked().len(), 1, "only the first request was still pending");
        assert_eq!(c.core.import_kept(false, "p1").unwrap().unwrap().link, "replacement");
    }

    #[test]
    fn a_login_retry_only_deletes_on_the_original_account() {
        const LOCKED: &str = r#"{"subsonic-response":{"status":"failed","type":"navidrome","error":{"code":40,"message":"Wrong username or password"}}}"#;
        for replay in [false, true] {
            for switch_at in [None, Some("deletePlaylist"), Some("getMusicFolders")] {
                let (c, fake) = client(NetProfile { url: "http://s".into(), ..Default::default() });
                let p = crate::Playlist { id: "p1".into(), ..Default::default() };
                c.core.import_keep(false, &p.id, LINK, &[], 0).unwrap();
                if replay {
                    fake.fail(crate::transport::FailureKind::Connect);
                    block(c.clone().playlist_change(p.clone(), PlaylistChange::Delete)).unwrap();
                }
                let before = fake.asked().len();
                fake.answer(LOCKED);
                fake.route("getMusicFolders", OK);
                fake.answer(OK);
                let mut request = std::pin::pin!(async {
                    if replay {
                        c.flush_pending().await
                    } else {
                        c.clone().playlist_change(p.clone(), PlaylistChange::Delete).await.map(drop)
                    }
                });
                if let Some(endpoint) = switch_at {
                    *fake.held_route.lock() = Some(endpoint.into());
                    assert!(std::future::Future::poll(request.as_mut(), &mut std::task::Context::from_waker(std::task::Waker::noop())).is_pending());
                    c.core.configure(crate::ServerConfig { url: "http://s".into(), user: "another".into(), password: "p".into(), ..Default::default() }).unwrap();
                    c.core.import_keep(false, &p.id, LINK, &[], 0).unwrap();
                    fake.release();
                }
                block(request).unwrap();
                let deletes: Vec<_> = fake.asked().into_iter().skip(before).filter(|url| url.contains("/rest/deletePlaylist?")).collect();
                assert_eq!(deletes.len(), if switch_at.is_some() { 1 } else { 2 }, "replay={replay}, switched at {switch_at:?}");
                assert!(deletes.iter().all(|url| url.contains("?u=u&")));
                assert_eq!(c.clone().playlist_imported(p.clone()), switch_at.is_some());
                assert_eq!(c.unsent().unwrap().waiting, 0);
            }
        }
    }

    #[test]
    fn a_direct_delete_does_not_hide_a_refused_import_edit() {
        use crate::transport::NetError;
        const FORBIDDEN: &str = r#"{"subsonic-response":{"status":"failed","error":{"code":50,"message":"Forbidden"}}}"#;
        let (c, fake) = client(NetProfile { url: "http://s".into(), ..Default::default() });
        let p = crate::Playlist { id: "p1".into(), ..Default::default() };
        let songs = imported::reviewed(vec![entry("A")], &[ImportPick::Found { song: song("a", "A", "Band", "", "", 0) }]);
        c.core.import_keep(false, &p.id, LINK, &songs, 0).unwrap();
        fake.route("embed", &embed(&[]));
        fake.route("getPlaylist?", &playlist_songs(&["a"]));
        fake.route("updatePlaylist", FORBIDDEN);
        fake.route("deletePlaylist", FORBIDDEN);

        // The update has read its matches and is waiting for the link when the delete starts.
        *fake.pends.lock() = true;
        let mut update = std::pin::pin!(c.clone().playlist_import_update(p.clone()));
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(std::future::Future::poll(update.as_mut(), &mut cx).is_pending());
        *fake.pends.lock() = false;
        *fake.held_route.lock() = Some("deletePlaylist".into());
        let mut delete = std::pin::pin!(c.clone().playlist_change(p.clone(), PlaylistChange::Delete));
        assert!(std::future::Future::poll(delete.as_mut(), &mut cx).is_pending());
        let edit = block(update);
        fake.release();
        assert!(matches!(block(delete), Err(NetError::PlaylistReadOnly)));
        assert_eq!(c.core.import_kept(false, &p.id).unwrap().unwrap().songs, songs);
        assert!(matches!(edit, Err(NetError::PlaylistReadOnly)));

        // The next update can still take A out.
        fake.unroute("updatePlaylist");
        fake.route("updatePlaylist", OK);
        assert!(matches!(block(c.playlist_import_update(p)).unwrap(), ImportUpdated::Done { removed: 1, .. }));
    }

    #[test]
    fn a_direct_delete_does_not_queue_another_import_behind_it() {
        let (c, fake) = client(NetProfile { url: "http://s".into(), ..Default::default() });
        let p = crate::Playlist { id: "p1".into(), ..Default::default() };
        c.core.import_keep(false, &p.id, LINK, &[], 0).unwrap();
        *fake.held_route.lock() = Some("deletePlaylist".into());
        let mut delete = std::pin::pin!(c.clone().playlist_change(p, PlaylistChange::Delete));
        assert!(std::future::Future::poll(delete.as_mut(), &mut std::task::Context::from_waker(std::task::Waker::noop())).is_pending());

        // The new playlist is visible only after the server takes createPlaylist.
        let list = ImportList { name: Some("Road".into()), songs: vec![entry("A")] };
        let picks = vec![ImportPick::Found { song: song("a", "A", "Band", "", "", 0) }];
        fake.answer(&playlists(&["p1"]));
        fake.answer(OK);
        fake.answer(&playlists(&["p1", "p2"]));
        block(c.clone().playlist_import_create("Road".into(), Some(LINK.into()), list, picks)).unwrap();
        fake.answer(OK);
        fake.release();
        block(delete).unwrap();
        let kept = c.core.import_kept(false, "p2").unwrap().expect("the second import saw its new playlist");
        assert_eq!(kept.link, LINK);
        assert_eq!(kept.songs[0].stands, imported::Stands::Song { id: "a".into(), source: None });
    }

    #[test]
    fn a_direct_delete_cannot_be_replayed_on_reopen_or_left_pending_on_cancel() {
        let dir = nori_testdir::TempDir::new("direct-delete");
        let open = || Core::new(dir.join("nori.db").display().to_string(), "a".into(), Default::default()).unwrap();
        let fake = Arc::new(crate::client::tests::Fake::default());
        let c = Client::new(open(), fake.clone(), Default::default());
        c.core.serves("http://s|u").unwrap();
        c.core.import_keep(false, "p1", LINK, &[], 0).unwrap();
        let reopened = {
            *fake.held_route.lock() = Some("deletePlaylist".into());
            let p = crate::Playlist { id: "p1".into(), ..Default::default() };
            let mut delete = std::pin::pin!(c.clone().playlist_change(p, PlaylistChange::Delete));
            assert!(std::future::Future::poll(delete.as_mut(), &mut std::task::Context::from_waker(std::task::Waker::noop())).is_pending());
            let again = open();
            assert!(!again.pending_any().unwrap());
            assert!(again.import_kept(false, "p1").unwrap().is_some());
            again
        };
        // Dropping the request releases its account-switch marker.
        reopened.serves("http://s|another").unwrap();
        assert!(reopened.import_kept(false, "p1").unwrap().is_some());
    }

    #[test]
    fn a_late_delete_reply_cannot_remove_or_age_a_star_that_reused_its_row() {
        use crate::client::{Starrable, Write};
        use crate::transport::{FailureKind, NetError};

        for (direct, refused) in [(true, true), (false, true), (false, false)] {
            let (c, fake) = client(NetProfile { url: "http://s".into(), ..Default::default() });
            let p = crate::Playlist { id: "p1".into(), ..Default::default() };
            c.core.import_keep(false, &p.id, LINK, &[], 0).unwrap();
            if !direct {
                fake.fail(FailureKind::Connect);
                block(c.clone().playlist_change(p.clone(), PlaylistChange::Delete)).unwrap();
            }
            *fake.held_route.lock() = Some("deletePlaylist".into());
            let mut request = std::pin::pin!(async {
                if direct {
                    c.clone().playlist_change(p.clone(), PlaylistChange::Delete).await.map(drop)
                } else {
                    c.flush_pending().await
                }
            });
            assert!(std::future::Future::poll(request.as_mut(), &mut std::task::Context::from_waker(std::task::Waker::noop())).is_pending());
            let original = c.core.pending_list().unwrap();

            let other = Arc::new(crate::client::tests::Fake::default());
            let reopened = Client::new(c.core.clone(), other.clone(), Default::default());
            if !direct {
                other.answer(OK);
            }
            block(reopened.flush_pending()).unwrap();
            assert_eq!(other.asked().len(), usize::from(!direct), "another client cannot replay a direct delete");
            other.fail(FailureKind::Connect);
            block(reopened.write(Write::Star { kind: Starrable::Song, id: "song".into(), on: true })).unwrap();
            let row = c.core.pending_list().unwrap()[0].row_id;
            if !direct {
                assert_eq!(row, original[0].row_id);
            }

            if refused {
                fake.answer(r#"{"subsonic-response":{"status":"failed","error":{"code":70,"message":"Not found"}}}"#);
            } else {
                fake.answers.lock().push_back(Ok((502, vec![])));
            }
            fake.release();
            if direct {
                assert!(matches!(block(request), Err(NetError::Api { code: 70, .. })));
            } else {
                block(request).unwrap();
            }
            assert_eq!(c.unsent().unwrap().waiting, 1);
            let tries: i64 = c.core.db.lock().query_row("SELECT tries FROM pending WHERE rowid=?1 AND endpoint='star'", [row], |r| r.get(0)).unwrap();
            assert_eq!(tries, 0);
            other.answer(OK);
            block(reopened.flush_pending()).unwrap();
            assert!(other.asked().last().unwrap().contains("/rest/star?"));
            assert_eq!(c.unsent().unwrap().waiting, 0);
        }
    }

    #[test]
    fn a_refused_import_delete_still_reports_the_refusal_after_an_account_switch() {
        let (c, fake) = client(NetProfile { url: "http://s".into(), ..Default::default() });
        let p = crate::Playlist { id: "p1".into(), ..Default::default() };
        c.core.import_keep(false, &p.id, LINK, &[], 0).unwrap();
        *fake.held_route.lock() = Some("deletePlaylist".into());
        let mut delete = std::pin::pin!(c.clone().playlist_change(p.clone(), PlaylistChange::Delete));
        assert!(std::future::Future::poll(delete.as_mut(), &mut std::task::Context::from_waker(std::task::Waker::noop())).is_pending());
        c.core.serves("http://s|another").unwrap();
        c.core.download_playlist(p.id.clone(), vec![song("a", "A", "Band", "", "", 0)]).unwrap();
        fake.answer(r#"{"subsonic-response":{"status":"failed","error":{"code":50,"message":"Forbidden"}}}"#);
        fake.release();
        assert!(matches!(block(delete), Err(crate::transport::NetError::PlaylistReadOnly)));
        assert_eq!(nori_transfers::kept::kept(&mut c.core.db.lock()).unwrap(), [p.id]);
        assert_eq!(c.unsent().unwrap().dropped, 0);
    }

    #[test]
    fn a_direct_delete_cannot_follow_a_profile_to_another_account() {
        for connected in [true, false] {
            for (imported, new_link) in [(true, None), (true, Some("another link")), (true, Some(LINK)), (false, Some(LINK))] {
                let (c, fake) = client(crate::client::tests::two_addresses());
                let p = crate::Playlist { id: "p1".into(), ..Default::default() };
                if imported {
                    c.core.import_keep(false, &p.id, LINK, &[], 0).unwrap();
                }
                c.core.import_keep(true, &p.id, LINK, &[], 0).unwrap();
                c.core.import_keep(false, "unrelated", LINK, &[], 0).unwrap();

                *fake.held_route.lock() = Some("deletePlaylist".into());
                let mut delete = std::pin::pin!(c.clone().playlist_change(p.clone(), PlaylistChange::Delete));
                assert!(std::future::Future::poll(delete.as_mut(), &mut std::task::Context::from_waker(std::task::Waker::noop())).is_pending());
                assert_eq!(fake.asked().len(), 1);
                c.core.serves("http://elsewhere|another").unwrap();
                assert!(!c.clone().playlist_imported(p.clone()), "the old link must not sync during the switch");
                if let Some(link) = new_link {
                    c.core.import_keep(false, &p.id, link, &[], 0).unwrap();
                }
                if connected {
                    fake.answer(OK);
                } else {
                    fake.fail(crate::transport::FailureKind::Connect);
                }
                fake.release();
                block(delete).unwrap();
                assert_eq!(fake.asked().len(), 1, "no retry through another account");
                assert_eq!(c.unsent().unwrap().waiting, 0);
                assert_eq!(c.core.import_kept(false, &p.id).unwrap().map(|kept| kept.link).as_deref(), new_link);
                assert!(c.core.import_kept(true, &p.id).unwrap().is_some());
                assert!(c.core.import_kept(false, "unrelated").unwrap().is_some());
            }
        }
    }

    #[test]
    fn a_direct_import_delete_still_tries_the_other_address() {
        let (c, fake) = client(crate::client::tests::two_addresses());
        let p = crate::Playlist { id: "p1".into(), ..Default::default() };
        c.core.import_keep(false, &p.id, LINK, &[], 0).unwrap();
        fake.fail(crate::transport::FailureKind::Connect);
        fake.fail(crate::transport::FailureKind::Timeout);
        fake.answer(OK);
        block(c.clone().playlist_change(p.clone(), PlaylistChange::Delete)).unwrap();
        assert!(fake.asked().last().unwrap().starts_with("https://wan.example/rest/deletePlaylist"));
        assert_eq!(c.unsent().unwrap().waiting, 0);
        assert!(!c.playlist_imported(p));
    }

    #[test]
    fn an_old_delete_reply_leaves_the_new_accounts_import_alone() {
        for reply in [OK, r#"{"subsonic-response":{"status":"failed","error":{"code":50,"message":"Forbidden"}}}"#] {
            let (c, fake) = client(NetProfile { url: "http://s".into(), ..Default::default() });
            let p = crate::Playlist { id: "p1".into(), ..Default::default() };
            c.core.import_keep(false, &p.id, LINK, &[], 0).unwrap();
            fake.fail(crate::transport::FailureKind::Connect);
            block(c.clone().playlist_change(p.clone(), PlaylistChange::Delete)).unwrap();
            c.core.pending_add("deletePlaylist", &[("id".into(), "p2".into())]).unwrap();

            *fake.held_route.lock() = Some("deletePlaylist".into());
            let mut replay = std::pin::pin!(c.flush_pending());
            assert!(std::future::Future::poll(replay.as_mut(), &mut std::task::Context::from_waker(std::task::Waker::noop())).is_pending());
            let requests = fake.asked().len();
            c.core.serves("http://s|another").unwrap();
            assert!(!c.clone().playlist_imported(p.clone()), "the previous account's import stays hidden");
            c.core.import_keep(false, &p.id, "another link", &[], 0).unwrap();
            c.core.import_keep(false, "p2", "second link", &[], 0).unwrap();
            // The new account can reuse the first delete's row number.
            c.core.pending_add("star", &[("id".into(), "song".into())]).unwrap();
            fake.answer(reply);
            fake.answer(OK);
            fake.release();
            block(replay).unwrap();
            assert_eq!(c.core.import_kept(false, &p.id).unwrap().unwrap().link, "another link");
            assert_eq!(c.core.import_kept(false, "p2").unwrap().unwrap().link, "second link");
            assert_eq!(fake.asked().len(), requests, "the old batch must stop before the second delete");
            assert_eq!(c.unsent().unwrap(), crate::client::Unsent { waiting: 1, dropped: 0 });
        }
    }

    #[test]
    fn a_review_finishing_during_deletion_keeps_its_match_only_if_the_playlist_survives() {
        for queued in [false, true] {
            let (c, fake) = client(NetProfile { url: "http://s".into(), ..Default::default() });
            let p = crate::Playlist { id: "p1".into(), ..Default::default() };
            let songs = imported::reviewed(vec![entry("A")], &[ImportPick::Missing]);
            c.core.import_keep(false, &p.id, LINK, &songs, 0).unwrap();
            let ask = vec![ImportAsk { at: 0, entry: entry("A") }];
            let picks = vec![ImportPick::Found { song: song("a", "A", "Band", "", "", 0) }];
            *fake.held_route.lock() = Some("updatePlaylist".into());
            let mut review = std::pin::pin!(c.clone().playlist_import_answer(p.clone(), ask, picks));
            assert!(std::future::Future::poll(review.as_mut(), &mut std::task::Context::from_waker(std::task::Waker::noop())).is_pending());
            if queued {
                fake.fail(crate::transport::FailureKind::Connect);
            } else {
                fake.answer(OK);
            }
            block(c.clone().playlist_change(p.clone(), PlaylistChange::Delete)).unwrap();
            fake.answer(OK);
            fake.release();
            block(review).unwrap();
            assert!(!c.clone().playlist_imported(p.clone()));
            if queued {
                fake.answer(r#"{"subsonic-response":{"status":"failed","error":{"code":50,"message":"Forbidden"}}}"#);
                block(c.flush_pending()).unwrap();
                let kept = c.core.import_kept(false, &p.id).unwrap().unwrap();
                assert_eq!(kept.songs[0].stands, imported::Stands::Song { id: "a".into(), source: None });
            }
        }
    }

    #[test]
    fn mixed_playlist_sync_keeps_a_manual_replacement_for_a_provider_song() {
        let (c, fake) = client(NetProfile { url: "http://s".into(), ..Default::default() });
        let from = |source: &str, id: &str, title: &str| Song { source: Some(source.into()), ..song(id, title, "Band", "", "", 0) };
        let provider = Song { is_external: true, ..from("bridge", "ext-bridge-song-1", "Ember") };
        let local = from("local", "b", "Harbor");
        let p = c.core.mixed_playlist_create("Road".into(), vec![provider.clone(), local.clone()]).unwrap();
        let kept = imported::reviewed(vec![entry("Ember"), entry("Harbor")], &[ImportPick::Found { song: provider }, ImportPick::Found { song: local }]);
        c.core.import_keep(true, &p.id, LINK, &kept, 0).unwrap();

        // Replace the provider row with the same recording from another library.
        let mine = from("local", "mine", "Ember");
        c.core.mixed_playlist_edit(p.id.clone(), 0, crate::menus::PlaylistEdit::Remove).unwrap();
        c.core.mixed_playlist_add(p.id.clone(), vec![mine.clone()]).unwrap();
        fake.answer(&embed(&[]));
        let done = block(c.clone().playlist_import_update(p.clone())).unwrap();
        assert_eq!(done, ImportUpdated::Done { added: 0, removed: 1, ask: Vec::new() });
        assert_eq!(c.core.mixed_playlist(p.id).unwrap().unwrap().songs, [mine]);
    }

    /// Many songs gone from the list leave the playlist in one request.
    #[test]
    fn songs_gone_from_the_list_are_taken_out_together() {
        let (c, fake) = client(NetProfile { url: "http://s".into(), ..Default::default() });
        let stands = |id: &str| imported::Stands::Song { id: id.into(), source: None };
        let songs: Vec<_> = ["a", "b", "c", "d"].map(|id| Imported { entry: entry(id), stands: stands(id) }).into();
        c.core.import_keep(false, "p1", LINK, &songs, 0).unwrap();
        for answer in [embed(&["b"]), playlist_songs(&["a", "b", "mine", "c", "d"]), playlist_songs(&["a", "b", "mine", "c", "d"]), OK.into(), playlist_songs(&["b", "mine"])] {
            fake.answer(&answer);
        }
        let p1 = crate::Playlist { id: "p1".into(), ..Default::default() };
        assert_eq!(block(c.clone().playlist_import_update(p1)).unwrap(), ImportUpdated::Done { added: 0, removed: 3, ask: Vec::new() });
        let asked = fake.asked();
        let writes: Vec<&String> = asked.iter().filter(|u| u.contains("updatePlaylist")).collect();
        assert_eq!(writes.len(), 1);
        assert!(writes[0].ends_with("songIndexToRemove=4&songIndexToRemove=3&songIndexToRemove=0"), "{}", writes[0]);
    }

    /// A list Spotify no longer shows is said so, and the playlist stays as it is.
    #[test]
    fn a_list_gone_private_is_said() {
        let (c, fake) = client(NetProfile { url: "http://s".into(), ..Default::default() });
        c.core.import_keep(false, "p1", LINK, &[], 0).unwrap();
        fake.answer("<html>Page not found</html>");
        let p1 = crate::Playlist { id: "p1".into(), ..Default::default() };
        assert_eq!(block(c.clone().playlist_import_update(p1)).unwrap(), ImportUpdated::Unreadable);
        assert_eq!(fake.asked().len(), 1);
    }

    /// By itself, a song missed before is looked for in the index alone until a week is over; a song new to
    /// the list is searched for at once.
    #[test]
    fn songs_missed_before_are_searched_for_weekly() {
        let (c, fake) = client(NetProfile { url: "http://s".into(), ..Default::default() });
        let missed = |title: &str| Imported { entry: entry(title), stands: imported::Stands::Missing { asked: true } };
        c.core.import_keep(false, "p1", LINK, &[missed("Gone"), missed("Lost")], 0).unwrap();
        let p1 = crate::Playlist { id: "p1".into(), ..Default::default() };
        let nothing = r#"{"subsonic-response":{"status":"ok","searchResult3":{}}}"#;
        fake.route("search3", nothing);
        let searches = |titles: &[&str]| {
            let before = fake.asked().iter().filter(|u| u.contains("search3")).count();
            fake.answer(&embed(titles));
            fake.answer(&playlist_songs(&[]));
            block(c.clone().import_update(p1.clone(), false)).unwrap();
            fake.asked().iter().filter(|u| u.contains("search3")).count() - before
        };
        assert_eq!(searches(&["Gone", "Lost"]), 4, "each by its artist and title, then its title alone");
        assert_eq!(searches(&["Gone", "Lost"]), 0, "a day later");
        assert_eq!(searches(&["Gone", "Lost", "New"]), 2);
        c.core.kv_put("import_searched:false:p1", &(db::now_ms() - SEARCH_EVERY_MS).to_string());
        assert_eq!(searches(&["Gone", "Lost", "New"]), 6, "a week later");
        // Indexed since: found without a search.
        let mut lost = song("l", "Lost", "Band", "", "", 0);
        lost.duration = 200;
        db::index(&mut c.core.db.lock(), &[], &[], &[lost]).unwrap();
        fake.route("updatePlaylist", OK);
        assert_eq!(searches(&["Gone", "Lost", "New"]), 0);
        assert!(fake.asked().iter().any(|u| u.contains("songIdToAdd=l")));
    }

    /// Coming to the front updates only what wasn't updated for a day, and nothing with the switch off.
    #[test]
    fn updates_by_themselves_at_most_daily() {
        let (c, fake) = client(NetProfile { url: "http://s".into(), ..Default::default() });
        let dir = nori_testdir::TempDir::new("imports-due");
        c.core.session.settings.open(&dir.join("app.db").to_string_lossy()).unwrap();
        c.core.import_keep(false, "fresh", LINK, &[], db::now_ms()).unwrap();
        c.core.import_keep(false, "stale", LINK, &[], db::now_ms() - UPDATE_EVERY_MS - 1).unwrap();
        c.core.session.settings.edit_by_name("updateImports", "false").unwrap();
        assert_eq!(block(c.clone().imports_update_due()), 0);
        assert!(fake.asked().is_empty(), "off, nothing is read");
        c.core.session.settings.edit_by_name("updateImports", "true").unwrap();
        fake.answer(&embed(&[]));
        fake.answer(&playlist_songs(&[]));
        assert_eq!(block(c.clone().imports_update_due()), 0, "nothing changed");
        assert_eq!(fake.asked().iter().filter(|u| u.contains("embed")).count(), 1, "only the stale one");
        assert_eq!(block(c.clone().imports_update_due()), 0);
        assert_eq!(fake.asked().iter().filter(|u| u.contains("embed")).count(), 1, "not again the same day");
    }
}
