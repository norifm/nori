//! Search from the index and the server. Ranking and the screen's state are nori-library's.

use crate::{browse, db, providers, Core, Keyed, Playlist, Result, SearchResult};
use rusqlite::{params, Connection};
use crate::cache_policy::{Page, Read};
use crate::client::{Client, NetResult};
use crate::transport::NetError;
use std::sync::Arc;

pub use nori_library::search::*;

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Core {
    /// The offline index's best `limit` matches of each kind; a group's are its members', as one
    /// ([`Core::members_found`]). Includes matching locally known playlists.
    pub fn local_search(&self, query: String, limit: u32) -> Result<SearchResult> {
        if self.is_group() {
            let mixed = matching_playlists(self.mixed_playlists().unwrap_or_default(), &query);
            let mut found = self.members_found(query, limit)?;
            found.playlists.splice(0..0, mixed);
            found.playlists = distinct(found.playlists, Keyed::key);
            found.playlists.truncate(limit as usize);
            return Ok(found);
        }
        let Some(mut found) = self.read_index(|c| Ok(Some(db::search(c, &query, limit)?)))? else {
            return Ok(SearchResult::default());
        };
        found.playlists = self.local_playlists(&query, limit);
        Ok(found)
    }

    pub fn search_history(&self) -> Result<Vec<String>> {
        let c = self.db.lock();
        let mut st = c.prepare_cached("SELECT query FROM searches WHERE server=sid() ORDER BY ts DESC LIMIT ?1")?;
        let rows = st.query_map([SEARCHES_KEPT], |r| r.get(0))?;
        Ok(db::decoded(rows, "searches")?)
    }

    pub fn search_forget(&self) -> Result<()> {
        self.db.lock().execute("DELETE FROM searches WHERE server=sid()", [])?;
        Ok(())
    }

    /// Forgets one recent search.
    pub fn search_forget_one(&self, query: String) -> Result<()> {
        prune_searches(&self.db.lock(), Some(&query))
    }
}

// A profile merge or an older version can leave more searches than we show. Apply the limit
// before removing a query so an older search cannot take its place on the next read.
fn prune_searches(c: &Connection, forget: Option<&str>) -> Result<()> {
    c.execute(
        "WITH recent AS (SELECT query FROM searches WHERE server=sid() ORDER BY ts DESC LIMIT ?1)
         DELETE FROM searches WHERE server=sid() AND query NOT IN (SELECT query FROM recent WHERE query IS NOT ?2)",
        params![SEARCHES_KEPT, forget],
    )?;
    Ok(())
}

impl Core {
    pub fn search_remember(&self, query: String) -> Result<()> {
        let c = self.db.lock();
        c.execute("INSERT OR REPLACE INTO searches(server, query, ts) VALUES(sid(), ?1, ?2)", params![query.trim(), db::now_ms()])?;
        prune_searches(&c, None)
    }

    pub(crate) fn local_playlists(&self, query: &str, limit: u32) -> Vec<Playlist> {
        let mut found = matching_playlists(self.cached_playlists_own(), query);
        found.truncate(limit as usize);
        found
    }

    /// Playlists known locally without network I/O: nori's own mixed playlists plus cached server or
    /// local playlists across every source of the profile.
    pub(crate) fn cached_playlists(&self) -> Vec<Playlist> {
        if self.is_group() {
            let mut out = self.mixed_playlists().unwrap_or_default();
            for (id, member) in self.others() {
                for mut p in member.core.cached_playlists_own() {
                    p.of_source(&id);
                    out.push(p);
                }
            }
            return distinct(out, Keyed::key);
        }
        self.cached_playlists_own()
    }

    /// This profile's own locally known playlists (mixed, in-memory cache, on-disk cache, or local files).
    pub(crate) fn cached_playlists_own(&self) -> Vec<Playlist> {
        if !self.rules().sections.contains(&browse::LibrarySection::Playlists) {
            return Vec::new();
        }
        let mut out = self.mixed_playlists().unwrap_or_default();
        let kept = self.kept.lock().iter().find_map(|(k, v)| match (k.starts_with("page:playlists"), &v.page) {
            (true, Page::Playlists { v }) => Some(v.clone()),
            _ => None,
        });
        if let Some(v) = kept {
            out.extend(v);
            return distinct(out, Keyed::key);
        }
        let c = self.db.lock();
        if let Ok(Some(body)) = c
            .prepare_cached("SELECT body FROM cache WHERE server=sid() AND key GLOB 'page:playlists*' ORDER BY ts DESC LIMIT 1")
            .and_then(|mut st| rusqlite::OptionalExtension::optional(st.query_row([], |r| r.get::<_, Vec<u8>>(0))))
        {
            if let Some(v) = providers::subsonic::wire::playlists(&body) {
                out.extend(v);
            }
        }
        if let Ok(local) = providers::local::reads::playlists(&c) {
            out.extend(local);
        }
        distinct(out, Keyed::key)
    }
}

/// Receives the first usable matches while a search is still running.
#[cfg_attr(feature = "ffi", uniffi::export(with_foreign))]
pub trait SearchObserver: Send + Sync {
    fn show(&self, view: SearchView);
}

/// Live search state: each keystroke is answered from the index, and the server (which also knows
/// provider items) once typing pauses. An ask for a query typed over stops, and an index answer never
/// replaces the server's for the same query.
#[derive(Default)]
#[cfg_attr(feature = "ffi", derive(uniffi::Object))]
pub struct SearchSession {
    session: parking_lot::Mutex<Session>,
    /// The asks waiting on the server for the query the field holds, woken once it holds another.
    asking: parking_lot::Mutex<Vec<futures_channel::oneshot::Sender<()>>>,
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl SearchSession {
    #[cfg_attr(feature = "ffi", uniffi::constructor)]
    pub fn new() -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self::default())
    }

    /// The field now holds `text`; blank shows the recent searches. The same query keeps its answer and its
    /// kind chip; another starts on All.
    pub fn typed(&self, text: String) -> SearchView {
        let mut s = self.session.lock();
        let same = s.query() == text.trim();
        s.text = text;
        if !same {
            self.asking.lock().clear();
            s.query_changed();
        }
        if s.query().is_empty() {
            s.answer = Answer::Blank;
        } else if !same {
            s.answer = Answer::Asking(None);
        }
        s.view()
    }

    /// Applies the index's answer to `query` unless stale or the server already answered.
    pub fn local(&self, core: std::sync::Arc<Core>, query: String, limit: u32) -> Result<Option<SearchView>> {
        let found = core.local_search_ranked(query.clone(), limit)?;
        let mut s = self.session.lock();
        if s.query() != query {
            return Ok(None);
        }
        match &mut s.answer {
            Answer::Asking(index) | Answer::Failed { index, .. } => *index = (!found_nothing(&found)).then_some(found),
            Answer::Blank | Answer::Preview(_) | Answer::Server(_) => return Ok(None),
        }
        Ok(Some(s.view()))
    }

    /// Applies the server's answer to `query`; None if stale. A server that finds nothing where the index
    /// (a copy of its library) found something did not search it (Navidrome skips one letter): the index's
    /// answer stands as the server's.
    pub fn server(&self, query: String, result: SearchResult) -> Option<SearchView> {
        self.server_answer(&query, result, None)
    }

    /// Asks the server and applies the answer ([`SearchSession::server`]); an error when the request fails.
    /// None as soon as the field holds another query: the request is dropped, so a provider skips it if
    /// it has not begun it.
    pub async fn ask(&self, client: std::sync::Arc<crate::client::Client>, query: String) -> crate::client::NetResult<Option<SearchView>> {
        self.ask_each(client, query, |_| {}).await
    }

    /// Like [`Self::ask`], also showing what there is while the rest is still on its way: the first matches,
    /// the server's answer or its failure, and each plugin's group.
    pub async fn ask_showing(&self, client: Arc<Client>, query: String, observer: Arc<dyn SearchObserver>) -> Option<SearchView> {
        self.answer(client, query, |v| observer.show(v)).await
    }

    /// Like [`Self::more_each`], showing the loading row through `observer` first.
    pub async fn more_showing(&self, client: Arc<Client>, kind: SearchKind, observer: Arc<dyn SearchObserver>) -> Option<SearchView> {
        let sleep = |after| -> nori_tasks::Sleep {
            #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
            return nori_tasks::Tasks::sleep(&nori_tasks::Local, after);
            // A thread for a page that failed, while it waits.
            #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
            Box::pin(async move {
                if let Ok(tasks) = nori_tasks::Native::new("nori-search") {
                    nori_tasks::Tasks::sleep(&tasks, after).await;
                }
            })
        };
        self.more_each(client, kind, sleep, |v| observer.show(v)).await
    }

    /// The server failed for `query`: keeps the index answer and reports the fallback. None if stale, or
    /// another ask for it was answered.
    pub fn failed(&self, query: String, error: Option<NetError>) -> Option<SearchView> {
        let mut s = self.session.lock();
        if s.query() != query || matches!(s.answer, Answer::Blank | Answer::Server(_)) {
            return None;
        }
        let index = s.answer.take_result();
        s.answer = Answer::Failed { index, error };
        Some(s.view())
    }

    /// What plugins add to Search may have changed: the groups of those with no part in it now go (turned off
    /// since they answered). The view without them, None when none went.
    pub fn plugins_changed(&self, client: Arc<Client>) -> Option<SearchView> {
        let mut s = self.session.lock();
        if s.groups.is_empty() {
            return None;
        }
        let had = s.groups.len();
        let filling = client.search_plugins();
        s.groups.retain(|g| filling.contains(&g.plugin));
        (s.groups.len() != had).then(|| s.view())
    }

    /// Sets the Library switch without changing the order or the selected kind.
    pub fn library_only(&self, on: bool) -> SearchView {
        let mut s = self.session.lock();
        s.library_only = on;
        s.view()
    }

    /// The kind chip `kind` picked, None for All: that kind's results whole, in place.
    pub fn pick(&self, kind: Option<SearchKind>) -> SearchView {
        let mut s = self.session.lock();
        s.pick(kind);
        s.view()
    }
}

/// How long the songs, albums and artists found wait for the playlists among them.
const PLAYLISTS_WAIT: std::time::Duration = std::time::Duration::from_millis(1_000);

/// `shown` with what it lacks of `found` after each kind's own.
fn added_below(mut shown: SearchResult, found: SearchResult) -> SearchResult {
    fn add<T: crate::Keyed>(shown: &mut Vec<T>, found: Vec<T>) {
        let had: std::collections::HashSet<crate::ItemKey> = shown.iter().map(crate::Keyed::key).collect();
        shown.extend(found.into_iter().filter(|i| !had.contains(&i.key())));
    }
    add(&mut shown.artists, found.artists);
    add(&mut shown.albums, found.albums);
    add(&mut shown.songs, found.songs);
    add(&mut shown.playlists, found.playlists);
    shown
}

impl SearchSession {
    /// Keep the query that returned the first page with its offsets. The typed query still governs
    /// ranking and whether the answer is current.
    fn server_answer(&self, query: &str, result: SearchResult, page_query: Option<String>) -> Option<SearchView> {
        let raw = PAGED_KINDS.map(|k| count_of(&result, k));
        let found = search_ranked(result, query);
        let mut s = self.session.lock();
        if s.query() != query {
            return None;
        }
        let found = match &s.answer {
            Answer::Asking(Some(index)) if found_nothing(&found) && !found_nothing(index) => index.clone(),
            _ => found,
        };
        s.answered(found, raw);
        s.page_query = page_query;
        Some(s.view())
    }

    /// A page reusing the same query needs fresh playlist matches after a write.
    pub fn playlists_changed(&self) {
        let mut s = self.session.lock();
        if matches!(&s.answer, Answer::Server(r) if !r.playlists.is_empty()) {
            s.answer = Answer::Asking(None);
            s.unpaged();
        }
    }

    /// Keep a usable index answer or the first preview stable until the full answer arrives.
    fn preview(&self, query: &str, page: Page) -> Option<SearchView> {
        let Page::Found { v } = page else { return None };
        if found_nothing(&v) {
            return None;
        }
        let mut s = self.session.lock();
        if s.query() != query || !matches!(s.answer, Answer::Asking(None)) {
            return None;
        }
        s.answer = Answer::Preview(search_ranked(v, query));
        Some(s.view())
    }

    /// What the sources that answered found, while one is late: added below what the index shows, which stays
    /// where it is.
    fn late(&self, query: &str, page: Page) -> Option<SearchView> {
        let Page::Found { v } = page else { return None };
        let mut s = self.session.lock();
        if s.query() != query || found_nothing(&v) {
            return None;
        }
        let shown = match &mut s.answer {
            Answer::Asking(shown) => shown.take(),
            // A first part of it shows already: the rest goes under it.
            Answer::Preview(shown) => Some(std::mem::take(shown)),
            _ => return None,
        };
        let found = match shown {
            Some(shown) => added_below(shown, search_ranked(v, query)),
            None => search_ranked(v, query),
        };
        s.answer = Answer::Preview(found);
        Some(s.view())
    }

    /// Asks the sources, and beside them the plugins with a group in Search. The view returned has all of
    /// it, so it may come seconds after the server's answer, which `show` has had by then; with no plugin to
    /// wait for, the server's answer is the view returned.
    pub async fn ask_each(&self, client: Arc<Client>, query: String, show: impl FnMut(SearchView)) -> NetResult<Option<SearchView>> {
        use futures_util::{future::{select, Either}, FutureExt};
        use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
        // Some clients ask again after showing the local result. An offline
        // provider must not replace its saved library with a catalog response.
        let snapshot = |c: &Client| c.core.provider().snapshot_index() && c.core.rules().indexed;
        if (snapshot(&client) || client.core.others().iter().any(|(_, c)| snapshot(c))) && (client.offline() || client.offline_mode()) {
            return Ok(self.whole(client.core.clone(), query));
        }
        let groups = client.plugin_groups(&query);
        self.plugins_changed(client.clone());
        let sizes = crate::browse::library_sizes();
        let read = Read::Search { query: query.clone(), songs: sizes.search_songs, albums: sizes.search_albums, artists: sizes.search_artists };
        let show = parking_lot::Mutex::new(show);
        let fetch = async {
            let mut part = |page| {
                if let Some(view) = self.preview(&query, page) {
                    (show.lock())(view);
                }
            };
            let mut late = |page| {
                if let Some(view) = self.late(&query, page) {
                    (show.lock())(view);
                }
            };
            let others = client.others_for(&read);
            let mut playlists = std::pin::pin!(client.search_playlists(&query));
            let (page, ready) = {
                let search = std::pin::pin!(client.read_now_merged(read, others, Some((&mut part, &mut late))));
                match select(search, playlists.as_mut()).await {
                    Either::Left((page, rest)) => (page?, rest.now_or_never()),
                    Either::Right((ready, rest)) => (rest.await?, Some(ready)),
                }
            };
            let Page::Found { mut v } = page else { return Ok::<_, crate::transport::NetError>(None) };
            let mut page_query = None;
            if let Some(plainer) = plainer(&query).filter(|_| found_nothing(&v)) {
                let read = Read::Search { query: plainer.clone(), songs: sizes.search_songs, albums: sizes.search_albums, artists: sizes.search_artists };
                let others = client.others_for(&read);
                // It answered once already: a failure now leaves that answer.
                if let Ok(Page::Found { v: again }) = client.read_now_merged(read, others, None::<(fn(Page), fn(Page))>).await {
                    v = again;
                    page_query = Some(plainer);
                }
            }
            let more = match ready {
                Some(ready) => ready,
                None => {
                    part(Page::Found { v: v.clone() });
                    // The lists of playlists are being read again: what was found does not wait for long.
                    match select(playlists.as_mut(), std::pin::pin!(crate::sources::after(PLAYLISTS_WAIT))).await {
                        Either::Left((more, _)) => more,
                        Either::Right(_) => {
                            late(Page::Found { v: v.clone() });
                            playlists.await
                        }
                    }
                }
            };
            v.playlists.extend(more);
            Ok(Some((v, page_query)))
        };
        // The answers still on their way. What the last one makes is the view returned, not shown before it.
        let left = AtomicUsize::new(groups.len() + 1);
        let last = || left.fetch_sub(1, Relaxed) == 1;
        let answer = async {
            let answer = fetch.await.map(|found| found.and_then(|(v, page_query)| self.server_answer(&query, v, page_query)));
            if !last() {
                let view = match &answer {
                    Ok(view) => view.clone(),
                    Err(e) => self.failed(query.clone(), Some(e.clone())),
                };
                view.into_iter().for_each(|v| (show.lock())(v));
            }
            answer
        };
        let plugins = async {
            use futures_util::StreamExt;
            let mut groups: futures_util::stream::FuturesUnordered<_> = groups.into_iter().collect();
            while let Some(group) = groups.next().await {
                let view = group.and_then(|g| self.group(&query, g));
                if !last() {
                    view.into_iter().for_each(|v| (show.lock())(v));
                }
            }
        };
        let answer = match select(self.typed_over(&query), std::pin::pin!(futures_util::future::join(answer, plugins))).await {
            Either::Left(_) => return Ok(None),
            Either::Right(((answer, ()), _)) => answer?,
        };
        // With what the plugins found since.
        let s = self.session.lock();
        Ok(answer.filter(|_| s.query() == query).map(|_| s.view()))
    }

    /// Applies a plugin's answer to `query`; None if stale.
    fn group(&self, query: &str, group: SearchGroup) -> Option<SearchView> {
        let mut s = self.session.lock();
        if s.query() != query {
            return None;
        }
        s.add_group(group);
        Some(s.view())
    }

    /// Reads the server's next page of `kind` for the answer shown ([`Session::more_to_ask`]), showing the
    /// loading row first; the view with the page added, None when there is no more to ask or the field
    /// holds another query by the time it comes. A page that fails is asked again next time, and says so only
    /// after a wait (`sleep`, for [`Session::more_wait`]).
    pub async fn more_each(&self, client: Arc<Client>, kind: SearchKind, sleep: impl FnOnce(std::time::Duration) -> nori_tasks::Sleep, mut show: impl FnMut(SearchView)) -> Option<SearchView> {
        use futures_util::future::{select, Either};
        let (query, page_query, (offset, count)) = {
            let mut s = self.session.lock();
            let asked = s.more_to_ask(kind)?;
            show(s.view());
            (s.query().to_string(), s.page_query.clone(), asked)
        };
        let read = Read::SearchMore { query: page_query.as_ref().unwrap_or(&query).clone(), kind, offset, count };
        let others = client.others_for(&read);
        let fetch = std::pin::pin!(client.read_now_merged(read, others, None::<(fn(Page), fn(Page))>));
        let page = match select(self.typed_over(&query), fetch).await {
            Either::Left(_) => return None,
            Either::Right((Ok(Page::Found { v }), _)) => Some(v),
            Either::Right(_) => None,
        };
        if page.is_none() {
            let wait = self.session.lock().more_wait();
            if let Either::Left(_) = select(self.typed_over(&query), sleep(wait)).await {
                return None;
            }
        }
        let mut s = self.session.lock();
        if s.query() != query || s.page_query != page_query {
            return None;
        }
        match page {
            Some(v) => s.more_found(kind, offset, v),
            None => s.more_failed(kind, offset),
        }
        Some(s.view())
    }

    /// The query the field holds.
    pub fn query(&self) -> String {
        self.session.lock().query().to_string()
    }

    /// Changing the query drops the sender even if the field returns to the same text before the next poll.
    fn typed_over(&self, query: &str) -> futures_channel::oneshot::Receiver<()> {
        let (cancel, changed) = futures_channel::oneshot::channel();
        let s = self.session.lock();
        if s.query() == query {
            let mut asking = self.asking.lock();
            asking.retain(|ask| !ask.is_canceled());
            asking.push(cancel);
        }
        changed
    }

    /// [`SearchSession::typed`], then the index's answer to the query at once ([`SearchSession::local`]).
    pub fn typed_with_index(&self, core: std::sync::Arc<Core>, text: String) -> SearchView {
        let view = self.typed(text);
        if view.query.is_empty() {
            return view;
        }
        let limit = crate::browse::library_sizes().local_search;
        self.local(core, view.query.clone(), limit).ok().flatten().unwrap_or(view)
    }

    /// [`SearchSession::typed`] for a session that asks no server (it works offline): the index's answer
    /// to the query is the whole answer.
    pub fn typed_offline(&self, core: std::sync::Arc<Core>, text: String) -> SearchView {
        let view = self.typed(text);
        if view.query.is_empty() {
            return view;
        }
        self.whole(core, view.query.clone()).unwrap_or(view)
    }

    /// The index's answer to `query` as the whole one, for a session that asks no server; None when stale.
    fn whole(&self, core: std::sync::Arc<Core>, query: String) -> Option<SearchView> {
        let limit = crate::browse::library_sizes().local_search;
        let Ok(found) = core.local_search_ranked(query.clone(), limit) else { return self.failed(query, None) };
        let mut s = self.session.lock();
        if s.query() != query {
            return None;
        }
        s.answer = Answer::Server(found);
        // No plugin is asked either.
        s.groups.clear();
        Some(s.view())
    }

    /// The index's answer to `query`, the whole one with `alone` (no server is asked); None when it changes
    /// nothing shown.
    pub fn indexed(&self, core: std::sync::Arc<Core>, query: String, alone: bool) -> Option<SearchView> {
        if alone {
            return self.whole(core, query);
        }
        let limit = crate::browse::library_sizes().local_search;
        self.local(core, query, limit).ok().flatten()
    }

    /// Keep a failed search alongside any offline and plugin results, unless the query changed.
    pub async fn answer(&self, client: Arc<Client>, query: String, show: impl FnMut(SearchView)) -> Option<SearchView> {
        match self.ask_each(client, query.clone(), show).await {
            Ok(v) => v,
            Err(e) => self.failed(query, Some(e)),
        }
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Core {
    /// Remembers `query` and returns the history; None (not remembered) when too short.
    pub fn search_remember_recent(&self, query: String) -> Result<Option<Vec<String>>> {
        if query.encode_utf16().count() < REMEMBER_MIN_UTF16 {
            return Ok(None);
        }
        self.search_remember(query)?;
        Ok(Some(self.search_history()?))
    }
}

impl crate::client::Client {
    /// Playlists matching `query` across the profile's sources and nori's own playlists: cached while
    /// fresh, else asked of the server, falling back to locally known playlists on error.
    pub(crate) async fn search_playlists(&self, query: &str) -> Vec<crate::Playlist> {
        if !self.core.rules().sections.contains(&crate::browse::LibrarySection::Playlists) {
            return Vec::new();
        }
        let all = match self.cached_or_fetched_merged(crate::cache_policy::Read::PlaylistList).await {
            Ok(Some(crate::cache_policy::Page::Playlists { v })) => {
                if self.core.others().is_empty() && !self.core.is_group() {
                    self.core.mixed_playlists().unwrap_or_default().into_iter().chain(v).collect()
                } else {
                    v
                }
            }
            _ => self.core.cached_playlists(),
        };
        matching_playlists(all, query)
    }
}

impl Core {
    /// Index search, ranked like the server's.
    pub(crate) fn local_search_ranked(&self, query: String, limit: u32) -> Result<SearchResult> {
        let found = self.local_search(query.clone(), limit)?;
        Ok(ranked(found, &query))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{Album, Artist, Song};

    fn result() -> SearchResult {
        let s = |id: &str, ext: bool| Song { id: id.into(), is_external: ext, ..Default::default() };
        let a = |id: &str, ext: bool| Album { id: id.into(), is_external: ext, ..Default::default() };
        SearchResult {
            artists: vec![Artist { id: "ar".into(), ..Default::default() }],
            albums: vec![a("al", false), a("ext-al", true), a("ext-al", true)],
            songs: vec![s("1", false), s("ext-2", true), s("1", false), s("3", false)],
            playlists: Vec::new(),
        }
    }

    #[test]
    fn empty_index_keeps_the_search_loading_until_the_server_answers() {
        let core = Core::new(String::new(), "search".into(), Default::default()).unwrap();
        let s = SearchSession::new();
        let view = s.typed_with_index(core, "Maphra".into());
        assert!(matches!(view.answer, SearchShown::Asking { index: None }));
        assert!(matches!(s.server(view.query, SearchResult::default()).unwrap().answer, SearchShown::NothingFound));
    }

    #[test]
    fn only_a_current_preview_can_fill_an_unanswered_search() {
        let s = SearchSession::new();
        let preview = || Page::Found { v: result() };
        s.typed("dogs".into());
        assert!(s.preview("cats", preview()).is_none());
        assert!(s.preview("dogs", Page::Found { v: SearchResult::default() }).is_none());
        let shown = s.preview("dogs", preview()).unwrap();
        assert!(matches!(shown.answer, SearchShown::Asking { index: Some(r) } if r.songs.len() == 3));
        let core = Core::new(String::new(), "search".into(), Default::default()).unwrap();
        assert!(s.local(core, "dogs".into(), 5).unwrap().is_none());
        let final_view = s.server("dogs".into(), SearchResult::default()).unwrap();
        assert!(matches!(final_view.answer, SearchShown::NothingFound));
        assert!(s.preview("dogs", preview()).is_none());
    }

    #[test]
    fn views_are_numbered_in_the_order_the_search_changed() {
        let s = SearchSession::new();
        let typed = s.typed("dogs".into());
        let answered = s.server("dogs".into(), result()).unwrap();
        let picked = s.pick(Some(SearchKind::Albums));
        assert!(typed.turn < answered.turn && answered.turn < picked.turn);
        assert!(SearchSession::new().typed("cats".into()).turn > picked.turn, "another profile's search is the newer");
    }

    #[test]
    fn search_session() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let s = SearchSession::new();
        let v = s.typed(" dogs ".into());
        assert_eq!(v.query, "dogs");
        assert!(matches!(v.answer, SearchShown::Asking { index: None }));
        assert!(s.local(core.clone(), "dog".into(), 30).unwrap().is_none(), "stale");
        assert!(s.local(core.clone(), "dogs".into(), 30).unwrap().is_some());
        let v = s.server("dogs".into(), result()).unwrap();
        assert!(v.library_offered);
        let SearchShown::Found { result: found } = &v.answer else { panic!("{:?}", v.answer) };
        assert_eq!(found.songs.len(), 3);
        assert!(s.local(core, "dogs".into(), 30).unwrap().is_none(), "server answer stands");
        let on = s.library_only(true);
        assert_eq!((on.answer.result().unwrap().songs.len(), on.library_only), (3, true), "the provider song stays, to be grayed");
        assert!(!s.library_only(false).library_only);
        s.library_only(true);
        assert!(s.server("cats".into(), result()).is_none());
        s.typed("cats".into());
        let failed = s.failed("cats".into(), Some(NetError::Http { status: 504 })).unwrap();
        let SearchShown::Failed { index, error } = &failed.answer else { panic!("{:?}", failed.answer) };
        assert!(matches!(error, Some(NetError::Http { status: 504 })));
        assert!(index.is_none(), "a failure must not show results for dogs under cats");
        let v = s.typed("  ".into());
        assert!(matches!(v.answer, SearchShown::Blank));
        assert!(!s.library_only(false).library_offered, "turned off, with nothing to gray");
        let none = s.typed("x".into());
        assert!(matches!(none.answer, SearchShown::Asking { .. }));
        let v = s.server("x".into(), SearchResult::default()).unwrap();
        assert!(matches!(v.answer, SearchShown::NothingFound));
        let only_playlists = SearchResult { playlists: vec![crate::Playlist { id: "yt-VLa".into(), ..Default::default() }], ..Default::default() };
        assert!(matches!(s.server("x".into(), only_playlists).unwrap().answer, SearchShown::Found { .. }));
        assert!(!s.library_only(false).library_offered, "a library playlist has no cloud to gray");
        // The index found something the server did not search for: its answer stays.
        let indexed = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        crate::db::index(&mut indexed.db.lock(), &[], &[], &[crate::Song { id: "1".into(), title: "Dogs".into(), ..Default::default() }]).unwrap();
        assert!(matches!(s.typed_with_index(indexed.clone(), "d".into()).answer, SearchShown::Asking { index: Some(_) }));
        let v = s.server("d".into(), SearchResult::default()).unwrap();
        assert_eq!(v.answer.result().map(|r| r.songs.len()), Some(1), "{:?}", v.answer);
        // Offline the index's answer is the whole answer: nothing is left asking.
        assert!(matches!(s.typed_offline(indexed.clone(), "dog".into()).answer, SearchShown::Found { result } if result.songs.len() == 1));
        assert!(matches!(s.typed_offline(indexed, "cat".into()).answer, SearchShown::NothingFound));

        // Short queries are not remembered.
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        assert_eq!(core.search_remember_recent("a".into()).unwrap(), None);
        assert!(core.search_history().unwrap().is_empty());
        // One emoji is two UTF-16 units.
        assert_eq!(core.search_remember_recent("🎵".into()).unwrap(), Some(vec!["🎵".to_string()]));
        let history = core.search_remember_recent("dogs".into()).unwrap().unwrap();
        assert_eq!(history.len(), 2);
        assert!(history.iter().any(|query| query == "dogs"));
    }

    #[test]
    fn a_failed_ask_leaves_the_server_answer_standing() {
        // Two asks for one query overlap: the first answers, the second fails.
        let s = SearchSession::new();
        s.typed("dogs".into());
        s.server("dogs".into(), result()).unwrap();
        assert!(s.failed("dogs".into(), Some(NetError::Http { status: 504 })).is_none());
        let v = s.pick(None);
        assert!(matches!(&v.answer, SearchShown::Found { result } if result.songs.len() == 3));
    }

    /// Typing over a query stops its ask at once: its request is dropped, not waited for, so a provider
    /// working one request at a time goes on to the newer query.
    #[test]
    fn a_query_typed_over_stops_its_ask() {
        use std::future::Future;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::task::{Context, Poll, Wake, Waker};
        struct Count(AtomicUsize);
        impl Wake for Count {
            fn wake(self: std::sync::Arc<Self>) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }
        let (c, net) = crate::client::tests::client(crate::client::NetProfile { url: "http://s".into(), ..Default::default() });
        *net.pends.lock() = true;
        net.answer(crate::client::tests::OK);
        let s = SearchSession::new();
        s.typed("dog".into());
        let woken = std::sync::Arc::new(Count(AtomicUsize::new(0)));
        let waker = Waker::from(woken.clone());
        let mut cx = Context::from_waker(&waker);
        let mut ask = std::pin::pin!(s.ask(c, "dog".into()));
        assert!(ask.as_mut().poll(&mut cx).is_pending(), "on its way");
        let before = woken.0.load(Ordering::Relaxed);
        s.typed("dogs".into());
        assert!(woken.0.load(Ordering::Relaxed) > before, "typing over wakes it");
        s.typed("dog".into()); // Returning to the original text starts a new request.
        assert!(matches!(ask.as_mut().poll(&mut cx), Poll::Ready(Ok(None))));
        assert_eq!(net.answers.lock().len(), 1, "its answer was never waited for");
    }

    #[test]
    fn a_kind_picked_holds_for_its_query_and_another_starts_on_all() {
        let s = SearchSession::new();
        s.typed("dogs".into());
        s.server("dogs".into(), result()).unwrap();
        assert_eq!(s.pick(Some(SearchKind::Albums)).kind, Some(SearchKind::Albums));
        assert_eq!(s.typed("dogs ".into()).kind, Some(SearchKind::Albums), "the same query");
        let v = s.typed("dogs and cats".into());
        assert_eq!(v.kind, None);
        assert_eq!(s.server("dogs and cats".into(), result()).unwrap().kind, None);
    }

    #[test]
    fn spaces_around_the_query_keep_its_answer() {
        let s = SearchSession::new();
        s.typed("dogs".into());
        s.server("dogs".into(), result()).unwrap();
        let v = s.typed("dogs ".into());
        assert_eq!(v.text, "dogs ");
        assert!(matches!(v.answer, SearchShown::Found { .. }), "the query is the same, so nothing asks it again");

        s.typed("cats".into());
        s.failed("cats".into(), None).unwrap();
        let v = s.typed(" cats".into());
        assert!(matches!(v.answer, SearchShown::Failed { .. }));
    }

    #[test]
    fn recent_searches_keep_the_newest_and_forget_one() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        // Older searches, newest last.
        let older: Vec<String> = (0..SEARCHES_KEPT + 2).map(|i| format!("query {i}")).collect();
        for (ts, q) in older.iter().enumerate() {
            core.db.lock().execute("INSERT INTO searches(server, query, ts) VALUES(sid(), ?1, ?2)", rusqlite::params![q, ts as i64]).unwrap();
        }
        // A profile that kept more before the cap still reads only the newest.
        assert_eq!(core.search_history().unwrap().len(), SEARCHES_KEPT as usize);
        core.search_remember("newest".into()).unwrap();
        let newest: Vec<String> = std::iter::once("newest".to_string()).chain(older.iter().rev().take(SEARCHES_KEPT as usize - 1).cloned()).collect();
        assert_eq!(core.search_history().unwrap(), newest);
        let stored: i64 = core.db.lock().query_row("SELECT COUNT(*) FROM searches", [], |r| r.get(0)).unwrap();
        assert_eq!(stored, SEARCHES_KEPT as i64);

        core.search_forget_one(newest[1].clone()).unwrap();
        let after = core.search_history().unwrap();
        assert_eq!(after.len(), newest.len() - 1);
        assert!(!after.contains(&newest[1]) && after.contains(&newest[0]));
    }

    #[test]
    fn forgetting_a_recent_search_after_a_profile_merge_does_not_reveal_an_older_one() {
        let dir = nori_testdir::TempDir::new("merged-searches");
        let path = dir.join("nori.db").display().to_string();
        let open = |id: &str| Core::new(path.clone(), id.into(), Default::default()).unwrap();
        let home = open("home");
        for i in 0..SEARCHES_KEPT {
            home.db.lock().execute("INSERT INTO searches(server, query, ts) VALUES(sid(), ?1, ?2)", rusqlite::params![format!("query {i}"), i]).unwrap();
        }
        open("old").search_remember("blue".into()).unwrap();
        open("separate").search_remember("blue".into()).unwrap();
        crate::db::merge_server(&mut home.db.lock(), "old", "home").unwrap();

        let shown = home.search_history().unwrap();
        assert_eq!(shown.len(), SEARCHES_KEPT as usize);
        assert_eq!(shown[0], "blue");
        home.search_forget_one("blue".into()).unwrap();
        drop(home);
        assert_eq!(open("home").search_history().unwrap(), &shown[1..]);
        assert_eq!(open("separate").search_history().unwrap(), ["blue"]);
    }

    #[test]
    fn stock_octo_previews_never_delay_or_replace_the_real_query() {
        use futures_util::FutureExt;
        for slow in ["query=Maphra", "query=nori-preview"] {
            let (client, net) = crate::client::tests::client(crate::client::NetProfile { url: "http://s".into(), ..Default::default() });
            client.core.configure_profile(crate::settings::SavedServer {
                url: "http://s".into(), user: "u".into(), password: "p".into(),
                headers: [("x-nori-search".into(), "octo-ytmusic".into())].into(), ..Default::default()
            }).unwrap();
            *net.held_route.lock() = Some(slow.into());
            net.route("query=nori-preview%3AMaphra", r#"{"subsonic-response":{"status":"ok","searchResult3":{"artist":[{"id":"early","name":"Maphra"}]}}}"#);
            net.route("query=Maphra", r#"{"subsonic-response":{"status":"ok","searchResult3":{"artist":[{"id":"final","name":"Maphra"}]}}}"#);
            net.route("getPlaylists", r#"{"subsonic-response":{"status":"ok","playlists":{}}}"#);
            *net.pends.lock() = true;
            let session = SearchSession::new();
            session.typed("Maphra".into());
            let (send, seen) = std::sync::mpsc::channel();
            let mut ask = std::pin::pin!(session.ask_each(client, "Maphra".into(), |view| send.send(view.answer).unwrap()));
            assert!(ask.as_mut().now_or_never().is_none());
            assert_eq!(net.asked().len(), 3, "full, preview and playlists all started");
            if slow == "query=Maphra" {
                assert!(ask.as_mut().now_or_never().is_none());
                assert_eq!(seen.try_recv().unwrap().result().unwrap().artists[0].id, "early");
                *net.pends.lock() = false;
                net.release();
            }
            let done = ask.as_mut().now_or_never().expect("full results never wait for suggestions");
            assert_eq!(done.unwrap().unwrap().answer.result().unwrap().artists[0].id, "final");
        }
    }

    /// A page that fails is asked for again ever more rarely, however soon the client asks, and typing on ends
    /// the wait.
    #[test]
    fn a_page_that_fails_is_asked_again_ever_more_rarely() {
        use crate::transport::FailureKind;
        use futures_util::FutureExt;
        let (c, net) = crate::client::tests::client(crate::client::NetProfile { url: "http://s".into(), ..Default::default() });
        let page = |from: i32| {
            let songs: Vec<String> = (0..page_size(SearchKind::Songs)).map(|i| format!(r#"{{"id":"s{}","title":"dogs","isDir":false}}"#, from + i)).collect();
            format!(r#"{{"subsonic-response":{{"status":"ok","searchResult3":{{"song":[{}]}}}}}}"#, songs.join(","))
        };
        net.route("getPlaylists", r#"{"subsonic-response":{"status":"ok","playlists":{}}}"#);
        net.answer(&page(0));
        let s = SearchSession::new();
        s.typed("dogs".into());
        crate::client::tests::block(s.ask(c.clone(), "dogs".into())).unwrap().unwrap();

        let waits = std::cell::RefCell::new(Vec::new());
        let more = |ready: bool| {
            let waits = &waits;
            s.more_each(c.clone(), SearchKind::Songs, move |after| {
                waits.borrow_mut().push(after.as_secs());
                if ready { Box::pin(async {}) } else { Box::pin(std::future::pending()) }
            }, |_| {})
        };
        for _ in 0..7 {
            net.fail(FailureKind::Timeout);
            let v = crate::client::tests::block(more(true)).unwrap();
            assert_eq!((v.more_to_load, v.loading_more), (vec![SearchKind::Songs], None), "asked again next time");
        }
        assert_eq!(waits.take(), [1, 2, 4, 8, 16, 30, 30]);
        net.answer(&page(page_size(SearchKind::Songs)));
        crate::client::tests::block(more(true)).unwrap();
        net.fail(FailureKind::Timeout);
        let mut waiting = std::pin::pin!(more(false));
        assert!(waiting.as_mut().now_or_never().is_none());
        assert_eq!(waits.take(), [1], "one that came starts over");
        assert_eq!(s.typed("dogs".into()).loading_more, Some(SearchKind::Songs), "still on its way");
        s.typed("cats".into());
        assert!(waiting.as_mut().now_or_never().expect("the wait ends").is_none());
    }

    #[test]
    fn search_finds_server_cached_and_mixed_playlists() {
        let (c, net) = crate::client::tests::client(crate::client::NetProfile { url: "http://s".into(), ..Default::default() });
        c.core.mixed_playlist_create("Road Artistmix".into(), Vec::new()).unwrap();
        net.answer(r#"{"subsonic-response":{"status":"ok","searchResult3":{}}}"#);
        net.answer(r#"{"subsonic-response":{"status":"ok","playlists":{"playlist":[{"id":"p1","name":"Pink Floyd Artistmixes","songCount":12},{"id":"p2","name":"Classical","songCount":5}]}}}"#);
        let s = SearchSession::new();
        s.typed("artistmix".into());
        let v = crate::client::tests::block(s.ask(c.clone(), "artistmix".into())).unwrap().unwrap();
        let SearchShown::Found { result } = &v.answer else { panic!("{:?}", v.answer) };
        let names: Vec<&str> = result.playlists.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Road Artistmix", "Pink Floyd Artistmixes"]);
        assert_eq!(v.kinds, [SearchKind::Playlists]);

        assert_eq!(net.asked().iter().filter(|url| url.contains("search3")).count(), 1, "ordinary profiles search once");
        // Subsequent keystrokes hit cached playlists offline without another getPlaylists request.
        let local = c.core.local_search("mix".into(), 10).unwrap();
        let local_names: Vec<&str> = local.playlists.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(local_names, ["Road Artistmix", "Pink Floyd Artistmixes"]);

        // A guest profile without Playlists in its rules does not ask for or return playlists.
        c.core.set_rules(crate::browse::profile_rules(true));
        assert!(c.core.local_search("mix".into(), 10).unwrap().playlists.is_empty());
        assert!(crate::client::tests::block(c.search_playlists("mix")).is_empty());
    }

    /// A server wants every word in a song's tags: with nothing found it is asked once more for the words that
    /// tell the song.
    #[test]
    fn a_server_that_finds_nothing_is_asked_for_the_song_alone() {
        let (c, net) = crate::client::tests::client(crate::client::NetProfile { url: "http://s".into(), ..Default::default() });
        net.route("query=Bohemian%20Rhapsody%20Queen&", r#"{"subsonic-response":{"status":"ok","searchResult3":{"song":[{"id":"br","title":"Bohemian Rhapsody","artist":"Queen","duration":354}]}}}"#);
        net.route("search3", r#"{"subsonic-response":{"status":"ok","searchResult3":{}}}"#);
        net.route("getPlaylists", r#"{"subsonic-response":{"status":"ok","playlists":{}}}"#);
        let found = |query: &str| {
            let s = SearchSession::new();
            s.typed(query.into());
            let before = net.asked().iter().filter(|url| url.contains("search3")).count();
            let v = crate::client::tests::block(s.ask(c.clone(), query.into())).unwrap().unwrap();
            (v.answer.result().map_or(0, |r| r.songs.len()), net.asked().iter().filter(|url| url.contains("search3")).count() - before)
        };
        assert_eq!(found("Bohemian Rhapsody by Queen (Official Video)"), (1, 2));
        assert_eq!(found("Bohemian Rhapsody Queen"), (1, 1));
        assert_eq!(found("nothing like it"), (0, 1), "no plainer way to ask");
    }

    #[test]
    fn a_search_pages_the_query_that_found_the_songs() {
        use crate::client::tests::block;
        use serde_json::json;

        let (c, net) = crate::client::tests::client(crate::client::NetProfile { url: "http://s".into(), ..Default::default() });
        let size = page_size(SearchKind::Songs);
        let songs: Vec<_> = (0..size).map(|i| json!({"id":format!("s{i}"),"title":format!("Track {i}"),"artist":"Queen"})).collect();
        net.route("getPlaylists", r#"{"subsonic-response":{"status":"ok","playlists":{}}}"#);
        net.route("query=songs%20by%20Queen&", r#"{"subsonic-response":{"status":"ok","searchResult3":{}}}"#);
        net.answer(&json!({"subsonic-response":{"status":"ok","searchResult3":{"song":songs}}}).to_string());
        net.answer(r#"{"subsonic-response":{"status":"ok","searchResult3":{"song":[{"id":"next","title":"Under Pressure","artist":"Queen"}]}}}"#);

        let s = SearchSession::new();
        let query = s.typed("songs by Queen".into()).query;
        let first = block(s.ask(c.clone(), query.clone())).unwrap().unwrap();
        assert!(first.has_more(SearchKind::Songs));
        let next = block(s.more_each(c, SearchKind::Songs, |_| panic!("page failed"), |_| {})).unwrap();
        assert_eq!(next.query, query);
        assert_eq!(next.answer.result().unwrap().songs.last().unwrap().id, "next");
        assert!(net.asked().iter().any(|url| url.contains("query=Queen&") && url.contains(&format!("songOffset={size}"))));
    }
}
