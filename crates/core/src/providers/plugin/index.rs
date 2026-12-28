//! Only a complete, stable snapshot of the account may replace the searchable library.
//! Keep pages in a temporary SQLite file so no network wait holds the library lock and
//! dropping a walk (even halfway through a refresh) leaves the last snapshot intact.

use std::collections::HashSet;
use std::sync::atomic::Ordering;

use nori_plugins::wit::library_index::Snapshot;
use nori_plugins::Worker;
use parking_lot::RwLock;

use super::{album, artist, song, stopped, Client, Core, NetError, NetResult, PluginProvider};
use crate::providers::local::{SyncProgress, SyncUnit};
use crate::providers::{LibraryState, STATE_CHECKED, SYNCED_ALBUMS, SYNCED_AT, SYNCED_DATES, SYNCED_FOLDERS, SYNCED_STATE};
use crate::{db, IngestStats, SearchResult};

const SCOPE: &str = "index.plugin_scope";

#[derive(Default)]
pub(super) struct Index {
    pub scope: RwLock<Option<String>>,
    pub progress: RwLock<Option<SyncProgress>>,
    syncing: futures_util::lock::Mutex<()>,
}

struct Reporting<'a>(&'a Index);

impl Drop for Reporting<'_> {
    fn drop(&mut self) {
        *self.0.progress.write() = None;
    }
}

fn invalid() -> NetError {
    NetError::Parse { reason: "inconsistent plugin library snapshot".into() }
}

pub(super) fn state_of(s: &Snapshot) -> LibraryState {
    // The leading count lets the normal mobile-data policy decide about a first sync.
    LibraryState::At { holds: format!("{} {} {} {}", s.songs, s.albums, s.artists, s.revision), scanned: String::new() }
}

/// Retire the index on the worker before a new identity can read it, even if
/// the caller is dropped before it gets to refresh the profile's rules.
pub(super) fn account_changed(core: &Core) {
    core.forget_marks();
    if core.provider().snapshot_index() {
        if let Err(e) = bind(core, None) {
            crate::alog::info(&format!("retiring the plugin library: {e}"));
        }
    }
}

fn bind(core: &Core, scope: Option<&str>) -> crate::Result<()> {
    let mut c = core.db.lock();
    let tx = c.transaction()?;
    if db::kv_get(&tx, SCOPE)?.as_deref() == scope {
        return Ok(());
    }
    db::replace_index(&tx, std::iter::empty())?;
    for key in [SYNCED_STATE, STATE_CHECKED, SYNCED_ALBUMS, SYNCED_AT, SYNCED_DATES, SYNCED_FOLDERS] {
        db::kv_delete(&tx, key)?;
    }
    match scope {
        Some(key) => db::kv_put(&tx, SCOPE, key)?,
        None => db::kv_delete(&tx, SCOPE)?,
    }
    tx.commit()?;
    drop(c);
    core.evict_with_home("")
}

impl PluginProvider {
    pub(super) fn bind_index(&self, core: &Core) -> crate::Result<()> {
        match &self.index {
            // A cold worker has not answered yet. Keep the saved snapshot private until it does.
            Some(_) if self.rules.read().is_none() => Ok(()),
            Some(index) => bind(core, index.scope.read().as_deref()),
            // A downgrade can remove the extension.
            None if core.kv_get(SCOPE).is_some() => bind(core, None),
            None => Ok(()),
        }
    }

    pub(super) async fn snapshot(&self, client: &Client, worker: &Worker, scope: String) -> NetResult<Snapshot> {
        if client.offline() || client.offline_mode() {
            return Err(NetError::Transport { kind: crate::transport::FailureKind::Connect, detail: None });
        }
        let said = worker.call_checked(true, move |s, x| {
            let Some(index) = x.library_index() else { return Ok(None) };
            if index.call_scope(&mut *s)?.as_ref() != Some(&scope) {
                return Ok(None);
            }
            Ok(Some(index.call_state(s)?))
        }).await.flatten().ok_or_else(stopped)?;
        let state = self.heard(client, said).await?;
        if state.revision.trim().is_empty() || state.revision.contains('\n') {
            return Err(invalid());
        }
        Ok(state)
    }

    pub(super) async fn sync_index(&self, client: &Client, index: &Index) -> NetResult<IngestStats> {
        let _one = index.syncing.lock().await;
        let core = &client.core;
        let worker = self.calls(client);
        let account = core.account_revision.load(Ordering::Acquire);
        let scope = index.scope.read().clone().filter(|_| core.rules().indexed).ok_or_else(|| super::super::nowhere("library to sync"))?;
        let previous = {
            let c = core.db.lock();
            // The change check ran before this walk. If the future gets dropped,
            // the next resume must be allowed to check again immediately.
            db::kv_delete(&c, STATE_CHECKED)?;
            db::kv_get(&c, SYNCED_STATE)?
        };
        let state = self.snapshot(client, &worker, scope.clone()).await?;
        let limit = crate::browse::library_sizes().sync_page;
        let _reporting = Reporting(index);
        let report = |read| *index.progress.write() = Some(SyncProgress { read, of: Some(state.songs), unit: SyncUnit::Songs });
        report(0);

        let pages = rusqlite::Connection::open("")?;
        pages.execute_batch("CREATE TABLE pages(body BLOB NOT NULL)")?;
        let mut seen = HashSet::new();
        let mut cursor = None;
        let mut total = IngestStats::default();
        loop {
            let revision = state.revision.clone();
            let expected = scope.clone();
            let said = worker.call_checked(true, move |s, x| {
                let Some(i) = x.library_index() else { return Ok(None) };
                if i.call_scope(&mut *s)?.as_ref() != Some(&expected) {
                    return Ok(None);
                }
                Ok(Some(i.call_page(s, &revision, cursor.as_deref(), limit)?))
            }).await.flatten().ok_or_else(stopped)?;
            let page = self.heard(client, said).await?;
            let n = page.artists.len() + page.albums.len() + page.songs.len();
            if n > limit as usize || (n == 0 && page.next.is_some()) {
                return Err(invalid());
            }
            let add = |read: u32, more: usize, of: u32| read.checked_add(more as u32).filter(|&n| n <= of).ok_or_else(invalid);
            total.artists = add(total.artists, page.artists.len(), state.artists)?;
            total.albums = add(total.albums, page.albums.len(), state.albums)?;
            total.songs = add(total.songs, page.songs.len(), state.songs)?;
            let artists: Vec<_> = page.artists.into_iter().map(artist).collect();
            let albums: Vec<_> = page.albums.into_iter().map(album).collect();
            let songs: Vec<_> = page.songs.into_iter().map(song).collect();
            let bad = |id: &str| id.trim().is_empty() || nori_model::is_shared(id) || nori_model::is_radio(id);
            if artists.iter().any(|a| a.is_provider() || bad(&a.id)) || albums.iter().any(|a| a.is_provider() || bad(&a.id)) || songs.iter().any(|s| s.is_provider() || bad(&s.id)) {
                return Err(invalid());
            }
            let body = serde_json::to_vec(&(artists, albums, songs)).map_err(|_| invalid())?;
            pages.execute("INSERT INTO pages VALUES (?1)", [body])?;
            report(total.songs);
            let Some(next) = page.next else { break };
            if next.is_empty() || !seen.insert(next.clone()) {
                return Err(invalid());
            }
            cursor = Some(next);
        }
        if (total.artists, total.albums, total.songs) != (state.artists, state.albums, state.songs) {
            return Err(invalid());
        }
        let after = self.snapshot(client, &worker, scope.clone()).await?;
        let state = state_of(&state).text().ok_or_else(invalid)?;
        if state_of(&after).text().as_ref() != Some(&state) {
            return Err(invalid());
        }

        let mut select = pages.prepare("SELECT body FROM pages ORDER BY rowid")?;
        let rows = select.query_map([], |row| {
            let (artists, albums, songs) = serde_json::from_slice(row.get_ref(0)?.as_blob()?)
                .map_err(|e| rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Blob, Box::new(e)))?;
            Ok(SearchResult { artists, albums, songs, ..Default::default() })
        })?;
        let folders = client.folders_named();
        let mut c = core.db.lock();
        let tx = c.transaction()?;
        // A replacement core can open the same profile while the old walk is waiting.
        if account != core.account_revision.load(Ordering::Acquire) || db::kv_get(&tx, SCOPE)?.as_ref() != Some(&scope)
            || db::kv_get(&tx, "server")? != Some(format!("plugin:{}", self.id)) || db::kv_get(&tx, SYNCED_STATE)? != previous
            || !db::replace_index(&tx, rows)? {
            return Err(invalid());
        }
        db::kv_put(&tx, SYNCED_STATE, &state)?;
        db::kv_put(&tx, SYNCED_FOLDERS, &folders)?;
        db::kv_put(&tx, SYNCED_ALBUMS, "1")?;
        db::kv_put(&tx, SYNCED_DATES, "1")?;
        let now = db::now_ms().to_string();
        db::kv_put(&tx, SYNCED_AT, &now)?;
        db::kv_put(&tx, STATE_CHECKED, &now)?;
        tx.commit()?;
        Ok(total)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use nori_plugins::testing::{fixture, Quiet, FIXTURE};
    use nori_testdir::TempDir;

    use super::*;
    use crate::cache_policy::{Page, Read};
    use crate::client::tests::Fake;
    use crate::providers::Kinds;
    use crate::search::{SearchSession, SearchShown};
    use crate::settings::{SavedServer, ServerKind};
    use crate::transport::block_on;

    fn library(dir: &TempDir) -> (Arc<Kinds>, String) {
        let plugins = nori_plugins::open(dir.join("plugins"), crate::settings_store::Settings::new(), Arc::new(Quiet));
        plugins.install(&fixture("library")).unwrap();
        (Kinds::with_plugins(plugins), dir.join("nori.db").display().to_string())
    }

    fn profile(user: &str, revision: &str) -> SavedServer {
        SavedServer { id: "p".into(), name: revision.into(), user: user.into(), kind: ServerKind::Plugin { id: FIXTURE.into() }, ..Default::default() }
    }

    fn open(kinds: &Arc<Kinds>, db: &str, user: &str, offline: bool) -> Arc<Client> {
        let core = Core::new(db.into(), "p".into(), Default::default()).unwrap();
        core.use_kinds(kinds.clone());
        core.configure_profile(profile(user, "original")).unwrap();
        let net = Arc::new(Fake::default());
        *net.offline.lock() = offline;
        let client = Client::new(core, net, Default::default());
        block_on(client.rules_settled());
        client
    }

    #[test]
    fn offline_search_reopens_the_account_snapshot_without_catalog_hits() {
        let dir = TempDir::new("plugin-index");
        let (kinds, db) = library(&dir);
        let c = open(&kinds, &db, "ada", false);
        assert!(c.core.rules().indexed);
        assert!(block_on(c.sync_due()));
        let size = block_on(c.sync_automatic(false)).unwrap();
        assert_eq!((size.artists, size.albums, size.songs), (1, 1, 2));
        assert!(!block_on(c.sync_asked()));
        let search = |q: &str| Read::Search { query: q.into(), songs: 10, albums: 0, artists: 0 };
        assert!(matches!(block_on(c.read_now(search("Catalog"))).unwrap(), Page::Found { v } if v.songs[0].title == "Catalog"));
        // The device is online, but the service could not be reached.
        assert!(matches!(block_on(c.read_now(search("brook"))).unwrap(), Page::Found { v } if v.songs[0].id == "a"));
        drop(c);

        let c = open(&kinds, &db, "ada", true);
        assert!(c.core.index_whole());
        assert!(!block_on(c.sync_due()));
        let search = SearchSession::new();
        let direct = Read::Search { query: "fore".into(), songs: 10, albums: 0, artists: 0 };
        assert!(matches!(block_on(c.read_now(direct)).unwrap(), Page::Found { v } if v.songs[0].id == "b"));
        search.typed("fore".into());
        let shown = block_on(search.ask(c.clone(), "fore".into())).unwrap().unwrap();
        assert!(matches!(shown.answer, SearchShown::Found { result } if result.songs[0].id == "b"));
        let offline = |q: &str| search.typed_offline(c.core.clone(), q.into()).answer;
        assert!(matches!(offline("catalog"), SearchShown::NothingFound));
        assert!(matches!(offline("fore"), SearchShown::Found { result } if result.songs[0].id == "b"));
        assert!(matches!(offline("arden"), SearchShown::Found { result } if result.artists[0].id == "artist"));
        assert!(matches!(offline("mead"), SearchShown::Found { result } if result.albums[0].id == "album"));
        assert_eq!(block_on(c.songs_listed("title".into(), false, false, 0, 0, 0)).unwrap().songs.len(), 2);

        let g = Core::new(db.clone(), "group".into(), Default::default()).unwrap();
        g.configure_profile(SavedServer { id: "group".into(), kind: ServerKind::Group, ..Default::default() }).unwrap();
        g.source_added("p".into(), c.clone()).unwrap();
        assert!(matches!(search.typed_offline(g, "brook".into()).answer, SearchShown::Found { result } if result.songs[0].source.as_deref() == Some("p")));
        drop(c);
        let c = open(&kinds, &db, "bea", true);
        assert!(c.core.local_search("forest".into(), 5).unwrap().songs.is_empty());
        assert!(!c.core.index_whole());
    }

    #[test]
    fn only_a_whole_unchanged_walk_replaces_rows_and_its_marker() {
        let dir = TempDir::new("plugin-refresh");
        let (kinds, db) = library(&dir);
        let c = open(&kinds, &db, "ada", false);
        block_on(c.sync_library()).unwrap();
        let original = c.core.kv_get(SYNCED_STATE).unwrap();
        let change = |revision| c.core.configure_profile(profile("ada", revision)).unwrap();
        let hits = |q: &str| c.core.local_search(q.into(), 5).unwrap().songs.len();
        // Stop polling once the first song has arrived and before the next
        // page can be handled. Dropping the future must release the walk.
        change("held");
        let net = Arc::new(Fake::default());
        *net.held.lock() = true;
        let pending = Client::new(c.core.clone(), net.clone(), Default::default());
        {
            use std::future::{poll_fn, Future};
            use std::task::Poll;
            let mut walk = std::pin::pin!(pending.sync_library());
            block_on(poll_fn(|cx| {
                assert!(walk.as_mut().poll(cx).is_pending());
                if c.sync_progress().is_some_and(|p| p.read == 1) { Poll::Ready(()) } else { Poll::Pending }
            }));
        }
        net.release();
        assert!(!pending.syncing() && c.sync_progress().is_none());
        assert!(block_on(c.sync_due()));
        assert_eq!((hits("brook"), hits("river")), (1, 0));
        for revision in ["broken", "short", "duplicate", "external", "cycle", "moving"] {
            change(revision);
            assert!(block_on(c.sync_library()).is_err(), "{revision}");
            assert_eq!(c.core.kv_get(SYNCED_STATE).as_ref(), Some(&original));
            assert_eq!((hits("brook"), hits("forest"), hits("river"), hits("outside")), (1, 1, 0, 0));
            assert!(c.sync_progress().is_none());
        }
        change("edited");
        assert!(block_on(c.sync_asked()));
        assert_eq!(block_on(c.sync_automatic(false)).unwrap().songs, 1);
        assert_eq!((hits("brook"), hits("forest"), hits("river")), (0, 0, 1));
        assert!(!block_on(c.sync_asked()));
        change("empty");
        assert_eq!(block_on(c.sync_library()).unwrap().songs, 0);
        assert!(c.core.index_whole());
        assert_eq!(hits("river"), 0);
    }

    #[test]
    fn switching_identity_and_signing_out_retire_the_index() {
        let dir = TempDir::new("plugin-identity");
        let (kinds, db) = library(&dir);
        let c = open(&kinds, &db, "ada", false);
        block_on(c.sync_library()).unwrap();
        block_on(c.choose_identity(1)).unwrap();
        assert_eq!(c.core.index_size().unwrap().songs, 0);
        assert!(block_on(c.sync_due()));
        block_on(c.sync_library()).unwrap();
        c.sign_out();
        assert!(!c.core.rules().indexed);
        assert!(!c.core.index_synced());
        assert!(c.core.local_search("brook".into(), 5).unwrap().songs.is_empty());
        assert!(block_on(c.sync_library()).is_err());
    }
}
