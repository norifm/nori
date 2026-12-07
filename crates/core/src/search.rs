//! Search from the index and the server. Result splitting is nori-library's.

use crate::{Core, Result, SearchResult};

pub use nori_library::search::*;

/// Live search state: each keystroke is answered from the index, and the server (which also knows
/// provider items) once typing pauses. An ask for a query typed over stops, and an index answer never
/// replaces the server's for the same query.
#[derive(Default)]
#[cfg_attr(feature = "ffi", derive(uniffi::Object))]
pub struct SearchSession {
    session: parking_lot::Mutex<Session>,
    /// The asks waiting on the server for the query the field holds, woken once it holds another.
    asking: parking_lot::Mutex<Vec<std::task::Waker>>,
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
            self.asking.lock().drain(..).for_each(std::task::Waker::wake);
        }
        if !same {
            s.kind = None;
        }
        if s.query().is_empty() {
            s.answer = Answer::Blank;
        } else if !same {
            s.answer = Answer::Asking(s.answer.take_split());
        }
        s.view()
    }

    /// Applies the index's answer to `query` unless stale or the server already answered.
    pub fn local(&self, core: std::sync::Arc<Core>, query: String, limit: u32) -> Result<Option<SearchView>> {
        let split = core.local_search_split(query.clone(), limit)?;
        let mut s = self.session.lock();
        if s.query() != query {
            return Ok(None);
        }
        match &mut s.answer {
            Answer::Asking(index) | Answer::Failed { index, .. } => *index = Some(split),
            Answer::Blank | Answer::Server(_) => return Ok(None),
        }
        Ok(Some(s.view()))
    }

    /// Applies the server's answer to `query`; None if stale. A server that finds nothing where the index
    /// (a copy of its library) found something did not search it (Navidrome skips one letter): the index's
    /// answer stands as the server's.
    pub fn server(&self, query: String, result: SearchResult) -> Option<SearchView> {
        let split = search_split(result, &query);
        let mut s = self.session.lock();
        if s.query() != query {
            return None;
        }
        let split = match s.answer.take_split() {
            Some(index) if found_nothing(&split.everything) && !found_nothing(&index.everything) => index,
            _ => split,
        };
        s.answer = Answer::Server(split);
        Some(s.view())
    }

    /// Asks the server and applies the answer ([`SearchSession::server`]); an error when the request fails.
    /// None as soon as the field holds another query: the request is dropped, so a provider skips it if
    /// it has not begun it.
    pub async fn ask(&self, client: std::sync::Arc<crate::client::Client>, query: String) -> crate::client::NetResult<Option<SearchView>> {
        use futures_util::future::{select, Either};
        let sizes = crate::browse::library_sizes();
        let read = crate::cache_policy::Read::Search { query: query.clone(), songs: sizes.search_songs, albums: sizes.search_albums, artists: sizes.search_artists };
        let fetch = async {
            let page = client.read_now(read).await?;
            let crate::cache_policy::Page::Found { mut v } = page else { return Ok::<_, crate::transport::NetError>(None) };
            let playlists = client.search_playlists(&query).await;
            v.playlists.extend(playlists);
            Ok(Some(v))
        };
        let found = match select(std::pin::pin!(self.typed_over(&query)), std::pin::pin!(fetch)).await {
            Either::Left(_) => return Ok(None),
            Either::Right((found, _)) => found?,
        };
        let Some(v) = found else { return Ok(None) };
        Ok(self.server(query, v))
    }

    /// The server failed for `query`: keeps the index answer and reports the fallback. None if stale, or
    /// another ask for it was answered.
    pub fn failed(&self, query: String, reason: Option<String>) -> Option<SearchView> {
        let mut s = self.session.lock();
        if s.query() != query || matches!(s.answer, Answer::Blank | Answer::Server(_)) {
            return None;
        }
        let index = s.answer.take_split();
        s.answer = Answer::Failed { index, fallback: SearchFallback { reason } };
        Some(s.view())
    }

    /// The scope chip `scope` tapped: the answer narrowed to it, or to everything again.
    pub fn narrow(&self, scope: SearchScope) -> SearchView {
        let mut s = self.session.lock();
        s.narrow(scope);
        s.view()
    }

    /// The kind chip `kind` picked, None for All: that kind's results whole, in place.
    pub fn pick(&self, kind: Option<SearchKind>) -> SearchView {
        let mut s = self.session.lock();
        s.pick(kind);
        s.view()
    }
}

impl SearchSession {
    /// The query the field holds.
    pub fn query(&self) -> String {
        self.session.lock().query().to_string()
    }

    /// Ready once the field holds a query other than `query`.
    fn typed_over<'a>(&'a self, query: &'a str) -> impl std::future::Future<Output = ()> + 'a {
        std::future::poll_fn(move |cx| {
            let s = self.session.lock();
            if s.query() != query {
                return std::task::Poll::Ready(());
            }
            let mut asking = self.asking.lock();
            if !asking.iter().any(|w| w.will_wake(cx.waker())) {
                asking.push(cx.waker().clone());
            }
            std::task::Poll::Pending
        })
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
        let limit = crate::browse::library_sizes().local_search;
        let Ok(split) = core.local_search_split(view.query.clone(), limit) else { return self.failed(view.query.clone(), None).unwrap_or(view) };
        let mut s = self.session.lock();
        s.answer = Answer::Server(split);
        s.view()
    }

    /// [`SearchSession::ask`], a failure kept as the fallback `reason` words: the view to show, None when
    /// it is stale.
    pub async fn answer(&self, client: std::sync::Arc<crate::client::Client>, query: String, reason: fn(&crate::transport::NetError) -> String) -> Option<SearchView> {
        match self.ask(client, query.clone()).await {
            Ok(v) => v,
            Err(e) => self.failed(query, Some(reason(&e))),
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
    /// Index search, ranked and split like the server's.
    pub(crate) fn local_search_split(&self, query: String, limit: u32) -> Result<SearchSplit> {
        let found = self.local_search(query.clone(), limit)?;
        Ok(split(ranked(found, &query)))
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
    fn search_session() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let s = SearchSession::new();
        let v = s.typed(" dogs ".into());
        assert_eq!(v.query, "dogs");
        assert!(matches!(v.answer, SearchShown::Asking { index: None }));
        assert!(s.local(core.clone(), "dog".into(), 30).unwrap().is_none(), "stale");
        assert!(s.local(core.clone(), "dogs".into(), 30).unwrap().is_some());
        let v = s.server("dogs".into(), result()).unwrap();
        assert!(v.scopes_offered);
        let SearchShown::Found { result: found } = &v.answer else { panic!("{:?}", v.answer) };
        assert_eq!(found.songs.len(), 3);
        assert!(s.local(core, "dogs".into(), 30).unwrap().is_none(), "server answer stands");
        assert_eq!(s.narrow(SearchScope::Providers).answer.result().unwrap().songs.len(), 1);
        assert_eq!(s.narrow(SearchScope::Library).answer.result().unwrap().songs.len(), 2);
        assert_eq!(s.narrow(SearchScope::Library).scope, SearchScope::Everything, "the chip lit, tapped again, is everything");
        s.narrow(SearchScope::Library);
        assert!(s.server("cats".into(), result()).is_none());
        s.typed("cats".into());
        let failed = s.failed("cats".into(), Some("timeout".into())).unwrap();
        let SearchShown::Failed { index, fallback } = &failed.answer else { panic!("{:?}", failed.answer) };
        assert_eq!(*fallback, SearchFallback { reason: Some("timeout".into()) });
        assert!(index.is_some(), "the last answer stays");
        let v = s.typed("  ".into());
        assert!(matches!(v.answer, SearchShown::Blank));
        assert!(!s.narrow(SearchScope::Library).scopes_offered, "back to everything, with nothing to narrow");
        let none = s.typed("x".into());
        assert!(matches!(none.answer, SearchShown::Asking { .. }));
        let v = s.server("x".into(), SearchResult::default()).unwrap();
        assert!(matches!(v.answer, SearchShown::NothingFound));
        let only_playlists = SearchResult { playlists: vec![crate::Playlist { id: "yt-VLa".into(), ..Default::default() }], ..Default::default() };
        assert!(matches!(s.server("x".into(), only_playlists).unwrap().answer, SearchShown::Found { .. }));
        assert_eq!(s.narrow(SearchScope::Library).answer.result().map_or(0, |r| r.songs.len()), 0);
        // The index found something the server did not search for: its answer stays.
        s.narrow(SearchScope::Library);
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
        assert!(history.contains(&"dogs".to_string()));
    }

    #[test]
    fn a_failed_ask_leaves_the_server_answer_standing() {
        // Two asks for one query overlap: the first answers, the second fails.
        let s = SearchSession::new();
        s.typed("dogs".into());
        s.server("dogs".into(), result()).unwrap();
        assert!(s.failed("dogs".into(), Some("timeout".into())).is_none());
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

        // Subsequent keystrokes hit cached playlists offline without another getPlaylists request.
        let local = c.core.local_search("mix".into(), 10).unwrap();
        let local_names: Vec<&str> = local.playlists.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(local_names, ["Road Artistmix", "Pink Floyd Artistmixes"]);

        // A guest profile without Playlists in its rules does not ask for or return playlists.
        c.core.set_rules(crate::browse::profile_rules(true));
        assert!(c.core.local_search("mix".into(), 10).unwrap().playlists.is_empty());
        assert!(crate::client::tests::block(c.search_playlists("mix")).is_empty());
    }

}
